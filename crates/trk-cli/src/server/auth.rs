use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;
use trk_app::operations::Principal;
use uuid::Uuid;

use super::Mode;
use super::drain::DRAINING_HEADER;
use super::reads::Service;

pub(super) const CONSOLE_VERSION: u8 = 10;

const PAIRED_IDLE_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const MANAGED_SESSION_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
struct Credentials {
    codes: HashMap<String, Instant>,
    sessions: HashMap<String, Arc<Session>>,
}

pub(super) struct Session {
    pub principal: Principal,
    delegation: Option<Uuid>,
    // One lock for the deadline and revocation: neither can race renewal.
    deadline: watch::Sender<Option<Instant>>,
}

impl Session {
    pub(super) fn active(&self) -> bool {
        self.deadline
            .borrow()
            .is_some_and(|end| Instant::now() < end)
    }

    pub(super) fn record_activity(&self) -> Result<(), StatusCode> {
        if self.delegation.is_some() {
            return Err(StatusCode::FORBIDDEN);
        }
        let renewed = self.deadline.send_if_modified(|deadline| {
            let now = Instant::now();
            if deadline.is_some_and(|end| now < end) {
                *deadline = Some(now + PAIRED_IDLE_TIMEOUT);
                true
            } else {
                false
            }
        });
        renewed.then_some(()).ok_or(StatusCode::UNAUTHORIZED)
    }

    pub(super) async fn ended(&self) {
        let mut deadline = self.deadline.subscribe();
        loop {
            let end = *deadline.borrow_and_update();
            let Some(end) = end.filter(|end| Instant::now() < *end) else {
                return;
            };
            // Re-read the deadline even if the timer races a renewal.
            let _ = tokio::time::timeout_at(end, deadline.changed()).await;
        }
    }
}

// A bare private socket is still sufficient for legacy reads, never writes.
#[derive(Clone)]
pub(super) struct Access(pub Option<Arc<Session>>);

impl Credentials {
    fn exchange(&mut self, code: &str, principal: Principal) -> Result<String, StatusCode> {
        if self
            .codes
            .remove(code)
            .is_none_or(|deadline| deadline <= Instant::now())
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(self.issue(principal, None))
    }

    fn issue(&mut self, principal: Principal, delegation: Option<Uuid>) -> String {
        self.sessions.retain(|_, session| session.active());
        let token = Uuid::new_v4().simple().to_string();
        let ttl = if delegation.is_some() {
            MANAGED_SESSION_TTL
        } else {
            PAIRED_IDLE_TIMEOUT
        };
        self.sessions.insert(
            token.clone(),
            Arc::new(Session {
                principal,
                delegation,
                deadline: watch::Sender::new(Some(Instant::now() + ttl)),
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
                session.deadline.send_replace(None);
                false
            } else {
                true
            }
        });
    }
}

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
    pub(super) fn new(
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
            credentials: Arc::default(),
            grants: super::tracking::Grants::default(),
        }
    }

    fn credentials(lock: &Mutex<Credentials>) -> std::sync::MutexGuard<'_, Credentials> {
        lock.lock().unwrap_or_else(|poisoned| {
            // A partially completed exchange or revocation is not trustworthy.
            // Invalidate existing streams as well as unconsumed pairing codes.
            let mut credentials = poisoned.into_inner();
            credentials.codes.clear();
            credentials.revoke(|_| true);
            lock.clear_poison();
            credentials
        })
    }

    pub(super) fn pairing(&self) -> Pairing {
        let mut credentials = Self::credentials(&self.credentials);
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
        let session = Self::credentials(&self.credentials).resolve(token)?;
        match session.principal {
            Principal::Human { .. } => Ok(session),
            _ => Err(StatusCode::FORBIDDEN),
        }
    }

    pub(super) fn delegate(&self, principal: trk_core::operation::Managed, id: Uuid) -> String {
        Self::credentials(&self.credentials).issue(Principal::Managed(principal), Some(id))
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
    let token = Auth::credentials(&auth.credentials).exchange(&body.code, auth.paired)?;
    Ok(Json(json!({"token": token})))
}

pub(super) async fn identity(Extension(session): Extension<Arc<Session>>) -> Json<Value> {
    Json(json!(session.principal))
}

pub(super) async fn activity(
    Extension(session): Extension<Arc<Session>>,
    body: axum::body::Bytes,
) -> Result<StatusCode, StatusCode> {
    if !body.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    session.record_activity()?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn logout(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
) -> StatusCode {
    Auth::credentials(&auth.credentials).revoke(|s| Arc::ptr_eq(s, &session));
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
            Auth::credentials(&auth.credentials).revoke(|s| s.delegation == Some(id));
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
    let stop = !browser
        && auth.mode == Mode::Local
        && matches!(path, super::drain::STOP | super::drain::FORCE);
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
        let session = Auth::credentials(&auth.credentials).resolve(token)?;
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
        let draining = response.headers_mut().remove(DRAINING_HEADER);
        response = (status, Json(json!({"error":{"code":code}}))).into_response();
        if let Some(draining) = draining {
            response.headers_mut().insert(DRAINING_HEADER, draining);
        }
    }
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Only the dedicated decoder worker can compile WebAssembly. Neither
    // context permits JS evaluation, inline scripts or third-party imports.
    let policy = if terminal_worker {
        "default-src 'none'; script-src 'wasm-unsafe-eval'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    } else {
        "default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    };
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn pairing_code_is_single_use_and_expires_at_sixty_seconds() {
        let mut credentials = Credentials::default();
        let end = Instant::now() + Duration::from_secs(60);
        credentials.codes.insert("first".into(), end);
        credentials.codes.insert("second".into(), end);
        tokio::time::advance(Duration::from_secs(59)).await;
        assert!(credentials.exchange("first", Principal::Reader).is_ok());
        assert_eq!(
            credentials.exchange("first", Principal::Reader),
            Err(StatusCode::UNAUTHORIZED)
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(
            credentials.exchange("second", Principal::Reader),
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn connected_paired_sessions_expire_only_after_a_full_day_idle() {
        let mut credentials = Credentials::default();
        let human = credentials.issue(
            Principal::Human {
                actor: "human:fixture@example.org".into(),
            },
            None,
        );
        let reader = credentials.issue(Principal::Reader, None);
        let human_session = credentials.resolve(&human).unwrap();
        let reader_session = credentials.resolve(&reader).unwrap();
        let (human_stream, reader_stream) = (human_session.ended(), reader_session.ended());
        tokio::pin!(human_stream, reader_stream);
        assert!(human_stream.as_mut().now_or_never().is_none());
        assert!(reader_stream.as_mut().now_or_never().is_none());

        let hour = Duration::from_secs(3600);
        let second = Duration::from_secs(1);
        let day = Duration::from_secs(86400);
        tokio::time::advance(2 * hour).await;
        assert!(credentials.resolve(&reader).is_ok());
        assert!(credentials.resolve(&human).is_ok());
        tokio::time::advance(day.checked_sub(2 * hour + second).unwrap()).await;
        assert!(credentials.resolve(&reader).is_ok());
        let renewed_until = Instant::now() + day;
        assert!(human_session.record_activity().is_ok());

        // An open connection and authenticated reads did not renew the reader.
        tokio::time::advance(second).await;
        assert!(credentials.resolve(&reader).is_err());
        assert_eq!(
            reader_session.record_activity(),
            Err(StatusCode::UNAUTHORIZED)
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(reader_stream.now_or_never().is_some());
        assert!(credentials.resolve(&human).is_ok());
        assert!(human_stream.as_mut().now_or_never().is_none());

        tokio::time::advance(
            (renewed_until - Instant::now())
                .checked_sub(second)
                .unwrap(),
        )
        .await;
        assert!(credentials.resolve(&human).is_ok());
        assert!(human_stream.as_mut().now_or_never().is_none());
        tokio::time::advance(second).await;
        assert_eq!(
            human_session.record_activity(),
            Err(StatusCode::UNAUTHORIZED)
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(human_stream.now_or_never().is_some());
        assert!(credentials.resolve(&human).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn logout_ends_a_renewed_session_and_managed_bearers_cannot_renew() {
        let mut credentials = Credentials::default();
        let paired = credentials.issue(Principal::Reader, None);
        let managed = credentials.issue(
            Principal::Managed(trk_core::operation::Managed {
                actor: "agent:omp:fixture".into(),
                run_id: "run".to_owned().try_into().unwrap(),
                generation: trk_core::identity::AuthorityGeneration::INITIAL,
                claim: 1,
                role: "implementer".into(),
                issue: "issue".to_owned().try_into().unwrap(),
                repository: None,
            }),
            Some(Uuid::new_v4()),
        );
        let session = credentials.resolve(&paired).unwrap();
        let delegate = credentials.resolve(&managed).unwrap();
        let (watcher, managed_watcher) = (session.ended(), delegate.ended());
        tokio::pin!(watcher, managed_watcher);
        assert!(watcher.as_mut().now_or_never().is_none());
        assert!(managed_watcher.as_mut().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(3599)).await;
        assert!(session.record_activity().is_ok());
        assert_eq!(delegate.record_activity(), Err(StatusCode::FORBIDDEN));
        assert!(credentials.resolve(&managed).is_ok());
        credentials.revoke(|s| Arc::ptr_eq(s, &session));
        assert!(watcher.now_or_never().is_some());
        assert_eq!(session.record_activity(), Err(StatusCode::UNAUTHORIZED));
        assert!(credentials.resolve(&paired).is_err());

        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(credentials.resolve(&managed).is_err());
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(managed_watcher.now_or_never().is_some());
    }
}
