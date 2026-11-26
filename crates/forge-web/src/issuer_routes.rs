//! HTTP handlers for the issuer's endpoints. The logic lives in `forge_id::issuer`.

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use forge_id::issuer::Form;
use forge_id::issuer::OAuthError;

use crate::AppState;

/// A JSON answer that must not be cached (RFC 6749 section 5.1).
fn no_store(status: StatusCode, body: serde_json::Value) -> Response {
    let mut response = (status, Json(body)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

fn oauth_error(error: OAuthError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST);
    no_store(status, error.body())
}

/// Parses a form-encoded body, refusing other content types.
fn form(headers: &HeaderMap, body: &Bytes) -> Result<Form, OAuthError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let essence = content_type.split(';').next().unwrap_or("").trim();
    if !essence.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return Err(OAuthError::described(
            "invalid_request",
            "the body must be application/x-www-form-urlencoded",
        ));
    }
    Ok(Form::parse(body))
}

pub async fn discovery(State(state): State<AppState>) -> Response {
    let mut response = Json(state.issuer().discovery()).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"));
    response
}

pub async fn jwks(State(state): State<AppState>) -> Response {
    let mut response = Json(state.issuer().keys().jwks()).into_response();
    // Short, so a rotated key reaches verifiers quickly.
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=60"));
    response
}

pub async fn device_authorization(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let result = async {
        let form = form(&headers, &body)?;
        let user_agent = headers
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("an unidentified client");
        state
            .issuer()
            .device_authorize(form.get("client_id")?, form.get("scope")?, user_agent)
            .await
    }
    .await;
    match result {
        Ok(authorization) => no_store(
            StatusCode::OK,
            serde_json::to_value(authorization).expect("device authorization serialises"),
        ),
        Err(error) => oauth_error(error),
    }
}

pub async fn token(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    let result = async { state.issuer().token(&form(&headers, &body)?, authorization).await }.await;
    match result {
        Ok(tokens) => no_store(StatusCode::OK, tokens),
        Err(error) => oauth_error(error),
    }
}

pub async fn revoke(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let result = async { state.issuer().revoke(&form(&headers, &body)?).await }.await;
    match result {
        Ok(()) => no_store(StatusCode::OK, serde_json::json!({})),
        Err(error) => oauth_error(error),
    }
}
