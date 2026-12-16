use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;
use trk_app::operations::Principal;
use uuid::Uuid;

use super::Mode;
use super::reads::Service;

pub(super) const CONSOLE_VERSION: u8 = 8;

#[derive(Default)]
struct Credentials {
    codes: HashMap<String, Instant>,
    sessions: HashMap<String, Arc<Session>>,
}

pub(super) struct Session {
    pub principal: Principal,
    delegation: Option<Uuid>,
    deadline: Instant,
    revoked: watch::Sender<bool>,
}

impl Session {
    pub fn active(&self) -> bool {
        Instant::now() < self.deadline && !*self.revoked.borrow()
    }

    pub async fn ended(&self) {
        let mut revoked = self.revoked.subscribe();
        let _ = tokio::time::timeout_at(self.deadline, revoked.wait_for(|value| *value)).await;
    }
}

// A bare private socket is still sufficient for legacy reads, never writes.
#[derive(Clone)]
pub(super) struct Access(pub Option<Arc<Session>>);

impl Credentials {
    fn exchange(&mut self, code: &str, principal: Principal) -> Result<String, StatusCode> {
        if !self
            .codes
            .remove(code)
            .is_some_and(|deadline| deadline > Instant::now())
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(self.issue(principal, None, SESSION_TTL))
    }

    fn issue(&mut self, principal: Principal, delegation: Option<Uuid>, ttl: Duration) -> String {
        self.sessions.retain(|_, session| session.active());
        let token = Uuid::new_v4().simple().to_string();
        self.sessions.insert(
            token.clone(),
            Arc::new(Session {
                principal,
                delegation,
                deadline: Instant::now() + ttl,
                revoked: watch::Sender::new(false),
            }),
        );
        token
    }

    fn resolve(&self, token: &str) -> Result<Arc<Session>, StatusCode> {
        self.sessions
            .get(token)
            .filter(|s| s.active())
            .cloned()
            .ok_or(StatusCode::UNAUTHORIZED)
    }

    fn revoke(&mut self, matches: impl Fn(&Arc<Session>) -> bool) {
        self.sessions.retain(|_, session| {
            if matches(session) {
                session.revoked.send_replace(true);
                false
            } else {
                true
            }
        });
    }
}

const SESSION_TTL: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub(super) struct Auth {
    pub host: String,
    pub origin: String,
    pub service: Service,
    pub mode: Mode,
    instance: String,
    paired: Principal,
    credentials: Arc<Mutex<Credentials>>,
    pub grants: super::tracking::Grants,
}

impl Auth {
    pub fn new(
        host: String,
        mode: Mode,
        paired: Principal,
        service: Service,
        instance: String,
    ) -> Self {
        // Never derive the principal or scheme from client or proxy headers.
        let scheme = match mode {
            Mode::Local => "http",
            Mode::Tailscale => "https",
        };
        Self {
            origin: format!("{scheme}://{host}"),
            host,
            mode,
            instance,
            paired,
            service,
            credentials: Default::default(),
            grants: Default::default(),
        }
    }

    pub(super) fn pairing(&self) -> Pairing {
        let mut credentials = self.credentials.lock().unwrap();
        let now = Instant::now();
        credentials.codes.retain(|_, deadline| *deadline > now);
        let code = Uuid::new_v4().simple().to_string();
        credentials
            .codes
            .insert(code.clone(), now + Duration::from_secs(60));
        Pairing {
            origin: self.origin.clone(),
            code,
            console: self.mode.console_version(),
            tailnet_actor: self.mode.tailnet_actor(&self.paired).map(str::to_owned),
        }
    }

    pub(super) fn operator(&self, token: &str) -> Result<Arc<Session>, StatusCode> {
        let session = self.credentials.lock().unwrap().resolve(token)?;
        match session.principal {
            Principal::Human { .. } => Ok(session),
            _ => Err(StatusCode::FORBIDDEN),
        }
    }

    pub fn delegate(&self, principal: trk_core::operation::Managed, id: Uuid) -> String {
        self.credentials
            .lock()
            .unwrap()
            .issue(Principal::Managed(principal), Some(id), SESSION_TTL)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pairing {
    pub origin: String,
    pub code: String,
    pub console: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet_actor: Option<String>,
}

/// Only routed on the user-private socket. Never print a pairing URL or cookie:
/// cookies for 127.0.0.1 would also go to unrelated services on other ports.
pub(super) async fn bootstrap(
    State(auth): State<Auth>,
    body: axum::body::Bytes,
) -> Result<Json<Pairing>, StatusCode> {
    if !body.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(auth.pairing()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    code: String,
}

pub(super) async fn exchange(
    State(auth): State<Auth>,
    Json(body): Json<Exchange>,
) -> Result<Json<Value>, StatusCode> {
    let token = auth
        .credentials
        .lock()
        .unwrap()
        .exchange(&body.code, auth.paired)?;
    Ok(Json(json!({"token": token})))
}

pub(super) async fn identity(Extension(session): Extension<Arc<Session>>) -> Json<Value> {
    Json(json!(session.principal))
}

pub(super) async fn logout(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
) -> StatusCode {
    auth.credentials
        .lock()
        .unwrap()
        .revoke(|s| Arc::ptr_eq(s, &session));
    StatusCode::NO_CONTENT
}

pub(super) async fn revoke(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    if !matches!(session.principal, Principal::Human { .. }) {
        return Err(StatusCode::FORBIDDEN);
    }
    let id = Uuid::parse_str(&id).map_err(|_| StatusCode::BAD_REQUEST)?;
    auth.service
        .revoke(move || {
            auth.credentials
                .lock()
                .unwrap()
                .revoke(|s| s.delegation == Some(id));
        })
        .await
        .map_err(|e| e.0)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn single<'a>(headers: &'a HeaderMap, key: &str) -> Result<Option<&'a str>, StatusCode> {
    let mut values = headers.get_all(key).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    first
        .map(|v| v.to_str().map_err(|_| StatusCode::BAD_REQUEST))
        .transpose()
}

/// No forwarded authority, cookies, URL tokens, CORS or actor selection.
pub(super) async fn guard(
    State((auth, browser)): State<(Auth, bool)>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let headers = req.headers();
    let host = single(headers, "host")?;
    let origin = single(headers, "origin")?;
    let write = !req.method().is_safe();
    let path = req.uri().path();
    if req.uri().authority().is_some()
        || single(headers, "sec-fetch-site")?
            .is_some_and(|site| site != "same-origin" && (write || site != "none"))
        || (write && req.uri().query().is_some())
        || if browser {
            host != Some(&auth.host) || (write || origin.is_some()) && origin != Some(&auth.origin)
        } else {
            host != Some("localhost") || origin.is_some()
        }
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let authorization = single(headers, "authorization")?;
    // Browser WebSockets cannot set Authorization. Only this upgrade may
    // authenticate in its first frame, before any target is looked up.
    if browser && path == super::reads::terminal::PATH {
        if req.method() != Method::GET
            || origin != Some(&auth.origin)
            || req.uri().query().is_some()
            || authorization.is_some()
            || single(headers, "sec-websocket-protocol")? != Some(super::reads::terminal::PROTOCOL)
        {
            return Err(StatusCode::FORBIDDEN);
        }
        return Ok(next.run(req).await);
    }
    // Only the OS user's private socket may establish CLI attribution.
    // An ordinary paired bearer (including a delegated agent) never works.
    if !browser
        && auth.mode == Mode::Local
        && req.method() == Method::POST
        && path.starts_with("/api/v1/tracking/")
    {
        if single(headers, "if-match")? != Some(format!("\"{}\"", auth.instance).as_str()) {
            return Err(StatusCode::PRECONDITION_FAILED);
        }
        if path == "/api/v1/tracking/session" {
            if authorization.is_some() {
                return Err(StatusCode::FORBIDDEN);
            }
        } else {
            let caller = auth.grants.take(authorization)?;
            req.extensions_mut().insert(caller);
        }
        return Ok(next.run(req).await);
    }
    let stop = !browser && auth.mode == Mode::Local && path == "/api/v1/server/stop";
    let bootstrap = !browser && path == "/api/v1/bootstrap";
    let private_control = req.method() == Method::POST && (bootstrap || stop);
    if private_control {
        let expected = single(headers, "if-match")?;
        if (stop || expected.is_some())
            && expected != Some(format!("\"{}\"", auth.instance).as_str())
        {
            return Err(StatusCode::PRECONDITION_FAILED);
        }
    }
    let pairing = private_control || (req.method() == Method::POST && path == "/api/v1/session");
    let asset = browser
        && !write
        && matches!(
            path,
            "/" | "/console.js" | "/console.css" | "/terminal-worker.js" | "/ghostty-vt.wasm"
        );
    if pairing && authorization.is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    let session = if pairing || asset {
        None
    } else if let Some(header) = authorization {
        let token = header
            .strip_prefix("Bearer ")
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let session = auth.credentials.lock().unwrap().resolve(token)?;
        if !write {
            auth.service.validate(&session).await?;
        }
        req.extensions_mut().insert(session.clone());
        Some(session)
    } else if browser || write || path == "/api/v1/session" {
        return Err(StatusCode::UNAUTHORIZED);
    } else {
        None
    };
    req.extensions_mut().insert(Access(session));
    Ok(next.run(req).await)
}

pub(super) struct Failure(pub StatusCode, pub &'static str);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Extension(self.1)).into_response()
    }
}

pub(super) async fn headers(req: Request, next: Next) -> Response {
    let terminal_worker = req.uri().path() == "/terminal-worker.js";
    let mut response = next.run(req).await;
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        // Extractor diagnostics may contain raw input, including a pairing
        // code. Never forward them, SQL details, or launcher diagnostics.
        let code = response
            .extensions()
            .get::<&'static str>()
            .copied()
            .unwrap_or(match status {
                StatusCode::UNAUTHORIZED => "unauthenticated",
                StatusCode::FORBIDDEN => "not_permitted",
                StatusCode::NOT_FOUND => "not_found",
                StatusCode::SERVICE_UNAVAILABLE => "busy",
                s if s.is_client_error() => "bad_args",
                _ => "internal",
            });
        response = (status, Json(json!({"error":{"code":code}}))).into_response();
    }
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    // Only the dedicated decoder worker can compile WebAssembly. Neither
    // context permits JS evaluation, inline scripts or third-party imports.
    let policy = if terminal_worker {
        "default-src 'none'; script-src 'wasm-unsafe-eval'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    } else {
        "default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    };
    headers.insert(header::CONTENT_SECURITY_POLICY, policy.parse().unwrap());
    headers.insert(
        "cross-origin-resource-policy",
        "same-origin".parse().unwrap(),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_pairing_cannot_start_a_session() {
        let mut credentials = Credentials::default();
        credentials.codes.insert("expired".into(), Instant::now());
        assert_eq!(
            credentials.exchange("expired", Principal::Reader),
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[test]
    fn expired_session_is_not_a_credential() {
        let mut credentials = Credentials::default();
        let token = credentials.issue(Principal::Reader, None, Duration::ZERO);
        assert!(matches!(
            credentials.resolve(&token),
            Err(StatusCode::UNAUTHORIZED)
        ));
    }

    #[tokio::test]
    async fn paired_human_expiry_interrupts_streams_without_another_request() {
        let mut credentials = Credentials::default();
        let token = credentials.issue(
            Principal::Human {
                actor: "human:fixture@example.org".into(),
            },
            None,
            Duration::from_millis(20),
        );
        let session = credentials.sessions[&token].clone();
        tokio::time::timeout(Duration::from_secs(1), session.ended())
            .await
            .unwrap();
        assert!(!session.active());
        assert!(matches!(
            credentials.resolve(&token),
            Err(StatusCode::UNAUTHORIZED)
        ));
    }
}
