//! The OpenID Connect issuer `loreserver` trusts.
//!
//! Implements the capability profile Lore requires of an issuer: discovery and JWKS, the
//! device authorization grant, refresh with rotation, token exchange for repository-scoped
//! tokens, and revocation. See `.ai/designs/token-issuer.md`.

mod device;
mod grants;

pub use device::DeviceAuthorization;
pub use device::DeviceRequest;

use std::sync::Arc;

use forge_store::SqlitePool;
use forge_store::sqlx;
use serde::Deserialize;
use serde::Serialize;
use serde_json::json;

use crate::keys::JwtError;
use crate::keys::Keys;
use crate::users::User;

pub const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
pub const DEVICE_CODE: &str = "urn:ietf:params:oauth:grant-type:device_code";
pub const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
pub const API_KEY_TOKEN_TYPE: &str = "urn:lore:params:oauth:token-type:api-key";

/// Paths of the issuer's endpoints under the issuer URL.
pub mod paths {
    pub const DISCOVERY: &str = "/.well-known/openid-configuration";
    pub const JWKS: &str = "/oauth/jwks";
    pub const DEVICE_AUTHORIZATION: &str = "/oauth/device_authorization";
    pub const TOKEN: &str = "/oauth/token";
    pub const REVOCATION: &str = "/oauth/revoke";
    pub const DEVICE_VERIFICATION: &str = "/device";
}

/// What the issuer needs to know about the deployment.
#[derive(Clone, Debug)]
pub struct IssuerConfig {
    /// The issuer URL, lore-forge's canonical public URL without a trailing slash. This exact
    /// string is `loreserver`'s `jwt_issuer`.
    pub issuer: String,
    /// The `loreserver` deployment URL, without a trailing slash. It is the tokens' audience
    /// and the base of the resource template.
    pub lore_url: String,
    /// The public client ID the Lore CLI presents.
    pub client_id: String,
    /// Hosts tokens may be sent to: the `loreserver` host and lore-forge's own, which serves
    /// Lore's user directory.
    pub root_domains: Vec<String>,
    pub lifetimes: Lifetimes,
}

#[derive(Clone, Copy, Debug)]
pub struct Lifetimes {
    pub login_token_secs: i64,
    pub scoped_token_secs: i64,
    pub refresh_idle_secs: i64,
    pub refresh_max_secs: i64,
    pub device_code_secs: i64,
    pub device_interval_secs: i64,
    /// How long a rotated-out refresh token is still accepted, for a client whose refresh
    /// response was lost in transit.
    pub refresh_reuse_grace_secs: i64,
}

impl Default for Lifetimes {
    fn default() -> Self {
        Lifetimes {
            login_token_secs: 3600,
            scoped_token_secs: 300,
            refresh_idle_secs: 30 * 24 * 3600,
            refresh_max_secs: 90 * 24 * 3600,
            device_code_secs: 600,
            device_interval_secs: 5,
            refresh_reuse_grace_secs: 60,
        }
    }
}

impl IssuerConfig {
    /// Builds the configuration from the two public URLs.
    pub fn new(public_url: &url::Url, lore_url: &url::Url, client_id: &str) -> Self {
        let trim = |url: &url::Url| url.as_str().trim_end_matches('/').to_owned();
        let mut root_domains = Vec::new();
        for url in [lore_url, public_url] {
            if let Some(host) = url.host_str()
                && !root_domains.iter().any(|known| known == host)
            {
                root_domains.push(host.to_owned());
            }
        }
        IssuerConfig {
            issuer: trim(public_url),
            lore_url: trim(lore_url),
            client_id: client_id.to_owned(),
            root_domains,
            lifetimes: Lifetimes::default(),
        }
    }

    /// `loreserver`'s `resource_template`: how the CLI names a repository on exchange.
    pub fn resource_template(&self) -> String {
        format!("{}/partitions/{{id}}", self.lore_url)
    }

    fn resource_prefix(&self) -> String {
        format!("{}/partitions/", self.lore_url)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.issuer)
    }
}

/// One entry of the `resources` claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceGrant {
    pub resource_id: String,
    pub permission: Vec<String>,
}

/// The claims of every token this issuer signs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claims {
    pub iss: String,
    pub sub: String,
    pub aud: Vec<String>,
    pub exp: i64,
    pub iat: i64,
    pub jti: String,
    pub client_id: String,
    /// The identity Lore records: the stable user ID.
    pub identity: String,
    /// The CLI login this token belongs to. Absent on tokens no login backs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_username: Option<String>,
    pub root_domains: Vec<String>,
    /// Present only on repository-scoped tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Vec<ResourceGrant>>,
}

impl Claims {
    pub fn is_scoped(&self) -> bool {
        self.resources.is_some()
    }
}

/// An error answered from the token, device authorization or revocation endpoint, in the
/// RFC 6749 section 5.2 form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthError {
    pub status: u16,
    pub error: &'static str,
    pub description: Option<String>,
}

impl OAuthError {
    pub fn new(error: &'static str) -> Self {
        OAuthError { status: 400, error, description: None }
    }

    pub fn described(error: &'static str, description: impl Into<String>) -> Self {
        OAuthError { status: 400, error, description: Some(description.into()) }
    }

    pub fn server_error() -> Self {
        OAuthError { status: 500, error: "server_error", description: None }
    }

    pub fn body(&self) -> serde_json::Value {
        match &self.description {
            Some(description) => json!({ "error": self.error, "error_description": description }),
            None => json!({ "error": self.error }),
        }
    }
}

impl From<sqlx::Error> for OAuthError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!("issuer database error: {error}");
        OAuthError::server_error()
    }
}

/// The form parameters of a request to an issuer endpoint. RFC 6749 forbids repeating a
/// parameter, except where an extension allows it, as RFC 8707 does for `resource`.
pub struct Form {
    pairs: Vec<(String, String)>,
}

impl Form {
    pub fn parse(body: &[u8]) -> Self {
        Form { pairs: url::form_urlencoded::parse(body).into_owned().collect() }
    }

    /// The single value of `name`. A repeated parameter is an `invalid_request`.
    pub fn get(&self, name: &str) -> Result<Option<&str>, OAuthError> {
        let mut values = self.pairs.iter().filter(|(key, _)| key == name).map(|(_, v)| v.as_str());
        let first = values.next();
        if values.next().is_some() {
            return Err(OAuthError::described("invalid_request", format!("{name} is repeated")));
        }
        Ok(first)
    }

    pub fn require(&self, name: &str) -> Result<&str, OAuthError> {
        self.get(name)?
            .filter(|value| !value.is_empty())
            .ok_or_else(|| OAuthError::described("invalid_request", format!("{name} is missing")))
    }

    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.pairs.iter().filter(|(key, _)| key == name).map(|(_, v)| v.as_str()).collect()
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error(transparent)]
    Jwt(#[from] JwtError),
    #[error("issued by another issuer")]
    Issuer,
    #[error("meant for another audience")]
    Audience,
    #[error("expired")]
    Expired,
    #[error("the login has ended or the account is disabled")]
    LoginEnded,
    #[error("a repository-scoped token where a login token is needed")]
    Scoped,
}

/// The issuer: signing keys, configuration and the database.
pub struct Issuer {
    pool: SqlitePool,
    keys: Arc<Keys>,
    config: IssuerConfig,
}

impl Issuer {
    pub fn new(pool: SqlitePool, keys: Arc<Keys>, config: IssuerConfig) -> Self {
        Issuer { pool, keys, config }
    }

    pub fn config(&self) -> &IssuerConfig {
        &self.config
    }

    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    /// The OpenID Connect discovery document.
    pub fn discovery(&self) -> serde_json::Value {
        let url = |path| self.config.url(path);
        json!({
            "issuer": self.config.issuer,
            "jwks_uri": url(paths::JWKS),
            "token_endpoint": url(paths::TOKEN),
            "device_authorization_endpoint": url(paths::DEVICE_AUTHORIZATION),
            "revocation_endpoint": url(paths::REVOCATION),
            "grant_types_supported": [DEVICE_CODE, "refresh_token", TOKEN_EXCHANGE, "client_credentials"],
            // Public clients (the Lore CLI) send none; service accounts send their secret.
            "token_endpoint_auth_methods_supported": ["none", "client_secret_basic", "client_secret_post"],
            "revocation_endpoint_auth_methods_supported": ["none"],
            "response_types_supported": [],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": [crate::keys::ALG],
            "scopes_supported": ["openid", "profile", "offline_access"],
            "claims_supported": ["sub", "identity", "name", "preferred_username", "resources"],
        })
    }

    /// Verifies a token this issuer signed for `loreserver`: signature, issuer, audience and
    /// expiry. Does not consult the database.
    pub fn verify_token(&self, token: &str) -> Result<Claims, VerifyError> {
        let claims: Claims = self.keys.verify(token)?;
        if claims.iss != self.config.issuer {
            return Err(VerifyError::Issuer);
        }
        if !claims.aud.contains(&self.config.lore_url) {
            return Err(VerifyError::Audience);
        }
        if claims.exp <= forge_store::now() {
            return Err(VerifyError::Expired);
        }
        Ok(claims)
    }

    /// Verifies a token and checks that the login behind it is live and the account
    /// enabled. Reads, never writes, so it is safe on the exchange path.
    pub async fn verify_live(&self, token: &str) -> Result<Claims, LiveError> {
        let claims = self.verify_token(token)?;
        let live: Option<(i64,)> = match &claims.sid {
            Some(sid) => {
                sqlx::query_as(
                    "SELECT 1 FROM cli_logins l JOIN users u ON u.id = l.user_id
                      WHERE l.id = ? AND l.user_id = ? AND l.revoked_at IS NULL
                        AND l.expires_at > ? AND u.disabled = 0",
                )
                .bind(sid)
                .bind(&claims.sub)
                .bind(forge_store::now())
                .fetch_optional(&self.pool)
                .await?
            }
            None => None,
        };
        if live.is_none() {
            return Err(VerifyError::LoginEnded.into());
        }
        Ok(claims)
    }

    /// [`Issuer::verify_live`], also accepting the short-lived tokens lore-forge mints for its
    /// own calls to `loreserver` ([`Issuer::browse_token`], [`Issuer::create_token`]), which no
    /// login backs, as long as the account is enabled. For the directory and registry, which
    /// `loreserver` calls with whatever token it was given. Never for the token exchange: those
    /// tokens must not become longer-lived ones.
    pub async fn verify_caller(&self, token: &str) -> Result<Claims, LiveError> {
        let claims = self.verify_token(token)?;
        if claims.sid.is_some() {
            return self.verify_live(token).await;
        }
        let enabled: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM users WHERE id = ? AND disabled = 0")
            .bind(&claims.sub)
            .fetch_optional(&self.pool)
            .await?;
        if enabled.is_none() {
            return Err(VerifyError::LoginEnded.into());
        }
        Ok(claims)
    }

    /// Signs a token for `user`. `sid` names the CLI login behind it; tokens lore-forge mints
    /// for its own calls to `loreserver` have none.
    fn mint(&self, user: &User, sid: Option<&str>, scope: &str, exp: i64, resources: Option<Vec<ResourceGrant>>) -> String {
        let now = forge_store::now();
        let claims = Claims {
            iss: self.config.issuer.clone(),
            sub: user.id.clone(),
            aud: vec![self.config.lore_url.clone()],
            exp,
            iat: now,
            jti: crate::crypto::b64url(crate::crypto::random_bytes::<16>()),
            client_id: self.config.client_id.clone(),
            identity: user.id.clone(),
            sid: sid.map(str::to_owned),
            scope: (!scope.is_empty()).then(|| scope.to_owned()),
            name: Some(user.display_name.clone()),
            preferred_username: Some(user.username.clone()),
            root_domains: self.config.root_domains.clone(),
            resources,
        };
        self.keys.sign(&claims)
    }
}

/// A failure of [`Issuer::verify_live`].
#[derive(Debug, thiserror::Error)]
pub enum LiveError {
    #[error(transparent)]
    Invalid(#[from] VerifyError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[cfg(test)]
pub(crate) mod tests;
