use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

#[derive(Default)]
struct Credentials {
    codes: HashMap<String, Instant>,
    sessions: HashMap<String, Instant>,
}

#[derive(Clone)]
pub(super) struct Auth {
    pub host: String,
    pub origin: String,
    credentials: Arc<Mutex<Credentials>>,
}

impl Auth {
    pub fn new(host: String) -> Self {
        Self {
            origin: format!("http://{host}"),
            host,
            credentials: Default::default(),
        }
    }

    pub(super) fn pairing(&self) -> Pairing {
        let mut credentials = self.credentials.lock().unwrap();
        Pairing {
            origin: self.origin.clone(),
            code: issue(&mut credentials.codes, Duration::from_secs(60)),
            console: 1,
        }
    }
}

fn issue(tokens: &mut HashMap<String, Instant>, ttl: Duration) -> String {
    let now = Instant::now();
    tokens.retain(|_, deadline| *deadline > now);
    let token = Uuid::new_v4().simple().to_string();
    tokens.insert(token.clone(), now + ttl);
    token
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pairing {
    pub origin: String,
    pub code: String,
    pub console: u8,
}

/// Only routed on the user-private socket. Never print a pairing URL or cookie:
/// cookies for 127.0.0.1 would also go to unrelated services on other ports.
pub(super) async fn bootstrap(State(auth): State<Auth>) -> Json<Pairing> {
    Json(auth.pairing())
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
    let mut credentials = auth.credentials.lock().unwrap();
    if !credentials
        .codes
        .remove(&body.code)
        .is_some_and(|deadline| deadline > Instant::now())
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let token = issue(&mut credentials.sessions, Duration::from_secs(3600));
    Ok(Json(json!({"token": token})))
}

fn single<'a>(headers: &'a HeaderMap, key: &str) -> Result<Option<&'a str>, StatusCode> {
    let mut values = headers.get_all(key).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    first
        .map(|v| v.to_str().map_err(|_| StatusCode::BAD_REQUEST))
        .transpose()
}

#[derive(Clone, Copy)]
pub(super) struct Deadline(pub Option<Instant>);

/// The two listeners have different trust roots. No forwarded headers, CORS,
/// URL tokens, ambient CLI identity or browser-controlled actor selection.
pub(super) async fn guard(
    State(browser): State<Option<Auth>>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let headers = req.headers();
    let host = single(headers, "host")?;
    let origin = single(headers, "origin")?;
    if req.uri().authority().is_some()
        || single(headers, "sec-fetch-site")?
            .is_some_and(|site| !matches!(site, "none" | "same-origin"))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let deadline = if let Some(auth) = browser {
        if host != Some(&auth.host) || origin.is_some_and(|o| o != auth.origin) {
            return Err(StatusCode::FORBIDDEN);
        }
        match req.uri().path() {
            "/" | "/console.js" | "/console.css" => None,
            "/api/v1/session" if origin.is_some() && req.uri().query().is_none() => None,
            "/api/v1/session" => return Err(StatusCode::FORBIDDEN),
            _ => {
                let bearer = single(headers, "authorization")?
                    .and_then(|s| s.strip_prefix("Bearer "))
                    .ok_or(StatusCode::UNAUTHORIZED)?;
                let credentials = auth.credentials.lock().unwrap();
                Some(
                    *credentials
                        .sessions
                        .get(bearer)
                        .filter(|deadline| **deadline > Instant::now())
                        .ok_or(StatusCode::UNAUTHORIZED)?,
                )
            }
        }
    } else {
        if host != Some("localhost") || origin.is_some() {
            return Err(StatusCode::FORBIDDEN);
        }
        None
    };
    req.extensions_mut().insert(Deadline(deadline));
    Ok(next.run(req).await)
}

pub(super) async fn headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert(header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'".parse().unwrap());
    headers.insert(
        "cross-origin-resource-policy",
        "same-origin".parse().unwrap(),
    );
    response
}
