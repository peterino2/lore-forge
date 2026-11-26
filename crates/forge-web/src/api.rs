//! The JSON API under `/api/v1`, authenticated by API tokens with the `api` scope. It calls
//! the same services as the pages.

use axum::Json;
use axum::extract::FromRequestParts;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header;
use axum::http::request::Parts;
use axum::response::IntoResponse;
use axum::response::Response;
use forge_id::api_tokens;
use forge_id::api_tokens::Scope;
use forge_id::users::User;
use serde_json::json;

use crate::AppState;

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// The caller of an API request, from `Authorization: Bearer lf_...`.
pub struct Caller(pub User);

impl FromRequestParts<AppState> for Caller {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let unauthorised = || {
            let mut response = error(StatusCode::UNAUTHORIZED, "an API token with the api scope is required");
            response.headers_mut().insert(header::WWW_AUTHENTICATE, header::HeaderValue::from_static("Bearer"));
            response
        };
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or_else(unauthorised)?;
        match api_tokens::authenticate(state.pool(), token.trim(), Scope::Api).await {
            Ok(Some((_, user))) => Ok(Caller(user)),
            Ok(None) => Err(unauthorised()),
            Err(e) => {
                tracing::error!("API token lookup failed: {e}");
                Err(error(StatusCode::INTERNAL_SERVER_ERROR, "server error"))
            }
        }
    }
}

pub async fn user(Caller(user): Caller) -> Response {
    Json(json!({
        "id": user.id,
        "username": user.username,
        "display_name": user.display_name,
        "role": user.role.as_str(),
        "service_account": user.service,
    }))
    .into_response()
}

pub async fn repos(State(state): State<AppState>, Caller(user): Caller) -> Response {
    match forge_access::repos::list_for_user(state.pool(), &user.id).await {
        Ok(repos) => Json(json!({
            "repositories": repos.iter().map(|(repo, actions)| json!({
                "id": repo.id,
                "name": repo.full_name(),
                "actions": actions.names(),
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(e) => {
            tracing::error!("API repository list failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "server error")
        }
    }
}

pub async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "no such endpoint")
}
