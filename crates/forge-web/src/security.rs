//! Cookies, sessions, CSRF protection and security headers.

use axum::extract::FromRequestParts;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::header;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use forge_id::crypto;
use forge_id::sessions;
use forge_id::sessions::Session;

use crate::AppState;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; \
                   form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

/// Security headers for every response.
pub async fn headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

/// Cookie names. On https the `__Host-` prefix pins cookies to this exact host and path, so a
/// sibling subdomain cannot plant or overwrite them.
fn cookie_name(state: &AppState, base: &str) -> String {
    if state.inner.secure_cookies { format!("__Host-{base}") } else { base.to_owned() }
}

pub fn session_cookie_name(state: &AppState) -> String {
    cookie_name(state, "lf_session")
}

fn csrf_cookie_name(state: &AppState) -> String {
    cookie_name(state, "lf_csrf")
}

/// The value of cookie `name` in a request.
pub fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
}

/// A `Set-Cookie` value. `max_age` of `None` makes a cookie that ends with the browser
/// session; `Some(0)` clears it.
pub fn set_cookie(state: &AppState, name: &str, value: &str, max_age: Option<i64>) -> HeaderValue {
    let mut cookie = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax");
    if state.inner.secure_cookies {
        cookie.push_str("; Secure");
    }
    if let Some(seconds) = max_age {
        cookie.push_str(&format!("; Max-Age={seconds}"));
    }
    HeaderValue::from_str(&cookie).expect("cookie values are base64url")
}

/// The CSRF token for this browser, to embed in forms.
#[derive(Clone)]
pub struct CsrfToken(pub String);

/// Ensures every browser has a CSRF cookie and hands its value to handlers. Forms embed the
/// value; [`check_csrf`] compares the two (the double-submit pattern), and also checks
/// `Origin`.
pub async fn csrf_cookie(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let name = csrf_cookie_name(&state);
    let existing = read_cookie(request.headers(), &name)
        .filter(|value| value.len() >= 32 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    let (token, fresh) = match existing {
        Some(token) => (token, false),
        None => (crypto::random_token(), true),
    };
    request.extensions_mut().insert(CsrfToken(token.clone()));
    let mut response = next.run(request).await;
    if fresh {
        response.headers_mut().append(header::SET_COOKIE, set_cookie(&state, &name, &token, None));
    }
    response
}

/// Why an unsafe request was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum CsrfRejected {
    /// The browser says the form came from another origin. Usually lore-forge was opened at
    /// an address other than its public URL, such as `127.0.0.1` for `localhost`.
    WrongOrigin,
    /// The form's token is missing, stale, or does not match the cookie.
    BadToken,
}

/// Checks an unsafe request: the form's token must equal the cookie's, and a present
/// `Origin` must be the canonical origin.
pub fn check_csrf(state: &AppState, headers: &HeaderMap, submitted: &str) -> Result<(), CsrfRejected> {
    if let Some(origin) = headers.get(header::ORIGIN)
        && origin.to_str().ok() != Some(state.inner.public_origin.as_str())
    {
        tracing::warn!(
            origin = ?origin,
            expected = %state.inner.public_origin,
            "refused a form post from another origin",
        );
        return Err(CsrfRejected::WrongOrigin);
    }
    let cookie = read_cookie(headers, &csrf_cookie_name(state)).ok_or(CsrfRejected::BadToken)?;
    if crypto::constant_time_eq(cookie.as_bytes(), submitted.as_bytes()) {
        Ok(())
    } else {
        Err(CsrfRejected::BadToken)
    }
}

/// The signed-in user's session, if any.
pub struct MaybeSession(pub Option<Session>);

impl FromRequestParts<AppState> for MaybeSession {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let Some(token) = read_cookie(&parts.headers, &session_cookie_name(state)) else {
            return Ok(MaybeSession(None));
        };
        match sessions::lookup(state.pool(), &token).await {
            Ok(session) => Ok(MaybeSession(session)),
            Err(error) => {
                tracing::error!("session lookup failed: {error}");
                Ok(MaybeSession(None))
            }
        }
    }
}
