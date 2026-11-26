//! Sign-in through GitHub, Discord and Google, as in piki.
//!
//! - A provider signs a person in only to an account that linked it while signed in. Links
//!   are keyed by `(provider, subject id)` and never matched by email or username.
//! - Each attempt is a single-use flow row with a hashed state, a PKCE verifier and, for
//!   Google, a nonce. Flows expire after ten minutes.
//! - Provider tokens are used once to read the identity, then revoked (GitHub, Discord) or
//!   discarded (Google, whose revocation would end the whole grant).
//! - Client secrets are stored sealed under the [`SecretKey`].

use std::time::Duration;

use forge_store::SqlitePool;
use forge_store::sqlx;
use serde::Deserialize;
use sha2::Digest;

use crate::crypto;
use crate::crypto::SecretKey;

const FLOW_SECS: i64 = 600;
const MAX_RESPONSE_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    GitHub,
    Discord,
    Google,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::GitHub, Provider::Discord, Provider::Google];

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::Discord => "discord",
            Provider::Google => "google",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::GitHub => "GitHub",
            Provider::Discord => "Discord",
            Provider::Google => "Google",
        }
    }

    pub fn parse(text: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.as_str() == text)
    }

    /// Where the provider's developer settings are, for the settings page.
    pub fn console_url(self) -> &'static str {
        match self {
            Provider::GitHub => "https://github.com/settings/developers",
            Provider::Discord => "https://discord.com/developers/applications",
            Provider::Google => "https://console.cloud.google.com/apis/credentials",
        }
    }
}

/// A provider's endpoints. Real ones in production; tests point them at a fake provider.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub authorize: String,
    pub token: String,
    /// GitHub and Discord: the current-user endpoint.
    pub identity: String,
    /// GitHub: the base under which `/applications/{client_id}/token` revokes. Discord: the
    /// revocation endpoint. Google: unused.
    pub revoke: String,
    /// Google: the accepted `iss` values of ID tokens.
    pub issuers: Vec<String>,
}

impl Endpoints {
    pub fn real(provider: Provider) -> Endpoints {
        let s = str::to_owned;
        match provider {
            Provider::GitHub => Endpoints {
                authorize: s("https://github.com/login/oauth/authorize"),
                token: s("https://github.com/login/oauth/access_token"),
                identity: s("https://api.github.com/user"),
                revoke: s("https://api.github.com"),
                issuers: vec![],
            },
            Provider::Discord => Endpoints {
                authorize: s("https://discord.com/oauth2/authorize"),
                token: s("https://discord.com/api/oauth2/token"),
                identity: s("https://discord.com/api/v10/users/@me"),
                revoke: s("https://discord.com/api/oauth2/token/revoke"),
                issuers: vec![],
            },
            Provider::Google => Endpoints {
                authorize: s("https://accounts.google.com/o/oauth2/v2/auth"),
                token: s("https://oauth2.googleapis.com/token"),
                identity: String::new(),
                revoke: String::new(),
                issuers: vec![s("https://accounts.google.com"), s("accounts.google.com")],
            },
        }
    }

    /// Endpoints under `base`, for a fake provider in tests: `{base}/{provider}/authorize`
    /// and so on.
    pub fn under(base: &str, provider: Provider) -> Endpoints {
        let at = |path: &str| format!("{base}/{}/{path}", provider.as_str());
        Endpoints {
            authorize: at("authorize"),
            token: at("token"),
            identity: at("user"),
            revoke: if provider == Provider::Discord { at("revoke") } else { format!("{base}/github") },
            issuers: vec![base.to_owned()],
        }
    }
}

/// What the settings page shows of a provider's configuration. Never the secret.
#[derive(Clone, Debug)]
pub struct ConfigSummary {
    pub provider: Provider,
    pub client_id: String,
    pub has_secret: bool,
    pub enabled: bool,
}

struct Config {
    client_id: String,
    client_secret: String,
}

/// A provider account as the provider describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub provider: Provider,
    pub subject_id: String,
    pub username: String,
    pub display_name: String,
}

/// A provider account linked to a lore-forge account.
#[derive(Clone, Debug)]
pub struct Linked {
    pub provider: Provider,
    pub username: String,
    pub created_at: i64,
    pub last_used_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    SignIn,
    Link,
}

impl Intent {
    fn as_str(self) -> &'static str {
        match self {
            Intent::SignIn => "signin",
            Intent::Link => "link",
        }
    }
}

/// A completed flow, for the web layer to act on.
#[derive(Debug)]
pub struct Finished {
    pub intent: Intent,
    pub user_id: Option<String>,
    pub session_id: Option<String>,
    pub next: String,
    pub persistent: bool,
    pub identity: Identity,
}

#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    #[error("{0} sign-in is not set up")]
    NotConfigured(&'static str),
    #[error("this sign-in attempt expired or was already used; start again")]
    BadState,
    #[error("the provider refused: {0}")]
    Provider(String),
    #[error("that {0} account is already linked to another account")]
    LinkedElsewhere(&'static str),
    #[error("this account already has a {0} account linked")]
    AlreadyLinked(&'static str),
    #[error("this is the account's only way to sign in; set a password first")]
    LastMethod,
    #[error("the stored client secret cannot be decrypted with the configured secret key")]
    Undecryptable,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Provider configuration, flows and links.
pub struct OAuth {
    pool: SqlitePool,
    secret: SecretKey,
    http: reqwest::Client,
    test_base: Option<String>,
}

impl OAuth {
    pub fn new(pool: SqlitePool, secret: SecretKey) -> OAuth {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("lore-forge")
            .build()
            .expect("HTTP client");
        OAuth { pool, secret, http, test_base: None }
    }

    /// Sends every provider request under `base` instead, for tests.
    pub fn with_test_base(mut self, base: &str) -> OAuth {
        self.test_base = Some(base.trim_end_matches('/').to_owned());
        self
    }

    fn endpoints(&self, provider: Provider) -> Endpoints {
        match &self.test_base {
            Some(base) => Endpoints::under(base, provider),
            None => Endpoints::real(provider),
        }
    }

    fn context(provider: Provider) -> String {
        format!("oauth.{}", provider.as_str())
    }

    pub async fn summaries(&self) -> Result<Vec<ConfigSummary>, sqlx::Error> {
        let rows: Vec<(String, String, Option<Vec<u8>>, bool)> =
            sqlx::query_as("SELECT provider, client_id, client_secret, enabled FROM oauth_provider_configs")
                .fetch_all(&self.pool)
                .await?;
        Ok(Provider::ALL
            .into_iter()
            .map(|provider| {
                let row = rows.iter().find(|row| row.0 == provider.as_str());
                ConfigSummary {
                    provider,
                    client_id: row.map(|row| row.1.clone()).unwrap_or_default(),
                    has_secret: row.is_some_and(|row| row.2.is_some()),
                    enabled: row.is_some_and(|row| row.3),
                }
            })
            .collect())
    }

    /// The providers people can sign in with.
    pub async fn enabled(&self) -> Result<Vec<Provider>, sqlx::Error> {
        Ok(self
            .summaries()
            .await?
            .into_iter()
            .filter(|s| s.enabled && s.has_secret && !s.client_id.is_empty())
            .map(|s| s.provider)
            .collect())
    }

    /// Saves a provider's configuration. An empty `client_secret` keeps the stored one.
    pub async fn save(
        &self,
        provider: Provider,
        client_id: &str,
        client_secret: &str,
        enabled: bool,
        actor_id: &str,
    ) -> Result<(), sqlx::Error> {
        let client_id = client_id.trim();
        let sealed = (!client_secret.trim().is_empty())
            .then(|| self.secret.seal(&Self::context(provider), client_secret.trim().as_bytes()));
        sqlx::query(
            "INSERT INTO oauth_provider_configs (provider, client_id, client_secret, enabled, updated_by,
                                                 updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (provider) DO UPDATE SET
                client_id = excluded.client_id,
                client_secret = coalesce(?3, oauth_provider_configs.client_secret),
                enabled = excluded.enabled, updated_by = excluded.updated_by,
                updated_at = excluded.updated_at",
        )
        .bind(provider.as_str())
        .bind(client_id)
        .bind(sealed)
        .bind(enabled)
        .bind(actor_id)
        .bind(forge_store::now())
        .execute(&self.pool)
        .await?;
        let detail = format!("enabled={enabled}");
        forge_store::audit(&self.pool, Some(actor_id), "oauth.configure", provider.as_str(), &detail).await
    }

    async fn config(&self, provider: Provider) -> Result<Config, OAuthError> {
        let row: Option<(String, Option<Vec<u8>>, bool)> = sqlx::query_as(
            "SELECT client_id, client_secret, enabled FROM oauth_provider_configs WHERE provider = ?",
        )
        .bind(provider.as_str())
        .fetch_optional(&self.pool)
        .await?;
        let Some((client_id, Some(sealed), true)) = row.filter(|row| !row.0.is_empty()) else {
            return Err(OAuthError::NotConfigured(provider.label()));
        };
        let secret = self.secret.open(&Self::context(provider), &sealed).map_err(|_| OAuthError::Undecryptable)?;
        let client_secret = String::from_utf8(secret).map_err(|_| OAuthError::Undecryptable)?;
        Ok(Config { client_id, client_secret })
    }

    /// Starts a flow and answers the provider URL to send the browser to.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        &self,
        provider: Provider,
        intent: Intent,
        user_id: Option<&str>,
        session_id: Option<&str>,
        next: &str,
        persistent: bool,
        redirect_uri: &str,
    ) -> Result<String, OAuthError> {
        let config = self.config(provider).await?;
        let now = forge_store::now();
        let state = crypto::random_token();
        let verifier = crypto::random_token();
        let nonce = if provider == Provider::Google { crypto::random_token() } else { String::new() };
        // Expired flows are cleared here rather than by a background task.
        sqlx::query("DELETE FROM oauth_flows WHERE expires_at < ?").bind(now).execute(&self.pool).await?;
        sqlx::query(
            "INSERT INTO oauth_flows (state_hash, provider, intent, user_id, session_id, next_path,
                                      pkce_verifier, nonce, persistent, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(crypto::hash_token(&state))
        .bind(provider.as_str())
        .bind(intent.as_str())
        .bind(user_id)
        .bind(session_id)
        .bind(next)
        .bind(&verifier)
        .bind(&nonce)
        .bind(persistent)
        .bind(now)
        .bind(now + FLOW_SECS)
        .execute(&self.pool)
        .await?;
        let challenge = crypto::b64url(sha2::Sha256::digest(verifier.as_bytes()));
        let mut pairs: Vec<(&str, &str)> = vec![
            ("client_id", &config.client_id),
            ("redirect_uri", redirect_uri),
            ("state", &state),
        ];
        match provider {
            Provider::GitHub => pairs.extend([
                ("scope", "read:user"),
                ("allow_signup", "false"),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ]),
            // As in piki, Discord's flow uses no PKCE.
            Provider::Discord => pairs.extend([("response_type", "code"), ("scope", "identify")]),
            Provider::Google => pairs.extend([
                ("response_type", "code"),
                ("scope", "openid email profile"),
                ("nonce", &nonce),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("prompt", "select_account"),
            ]),
        }
        let query = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
        Ok(format!("{}?{query}", self.endpoints(provider).authorize))
    }

    /// Completes a flow: consumes its state, exchanges the code and reads the identity.
    pub async fn finish(
        &self,
        provider: Provider,
        state: &str,
        code: &str,
        redirect_uri: &str,
    ) -> Result<Finished, OAuthError> {
        let now = forge_store::now();
        let row: Option<FlowRow> = sqlx::query_as(
            "UPDATE oauth_flows SET used_at = ?1
              WHERE state_hash = ?2 AND provider = ?3 AND used_at IS NULL AND expires_at > ?1
             RETURNING intent, user_id, session_id, next_path, pkce_verifier, nonce, persistent",
        )
        .bind(now)
        .bind(crypto::hash_token(state))
        .bind(provider.as_str())
        .fetch_optional(&self.pool)
        .await?;
        let Some((intent, user_id, session_id, next, verifier, nonce, persistent)) = row else {
            return Err(OAuthError::BadState);
        };
        let config = self.config(provider).await?;
        let identity = self.identify(provider, &config, code, redirect_uri, &verifier, &nonce).await?;
        Ok(Finished {
            intent: if intent == "link" { Intent::Link } else { Intent::SignIn },
            user_id,
            session_id,
            next,
            persistent,
            identity,
        })
    }

    async fn identify(
        &self,
        provider: Provider,
        config: &Config,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
        nonce: &str,
    ) -> Result<Identity, OAuthError> {
        let endpoints = self.endpoints(provider);
        let mut form = vec![("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect_uri)];
        if provider != Provider::Discord {
            form.push(("code_verifier", verifier));
        }
        let request = self.http.post(&endpoints.token).header("Accept", "application/json");
        let request = match provider {
            // Discord takes client authentication only as HTTP Basic.
            Provider::Discord => request.basic_auth(&config.client_id, Some(&config.client_secret)),
            _ => {
                form.push(("client_id", &config.client_id));
                form.push(("client_secret", &config.client_secret));
                request
            }
        };
        let token: TokenResponse = read_json(request.form(&form)).await?;
        if let Some(error) = token.error {
            return Err(OAuthError::Provider(error));
        }
        match provider {
            Provider::Google => {
                let id_token = token.id_token.ok_or_else(|| OAuthError::Provider("no ID token".into()))?;
                google_identity(&id_token, &config.client_id, nonce, &endpoints.issuers)
            }
            Provider::GitHub | Provider::Discord => {
                let access = token.access_token.ok_or_else(|| OAuthError::Provider("no access token".into()))?;
                let identity = self.user_identity(provider, &endpoints, &access).await;
                self.revoke(provider, &endpoints, config, &access).await;
                identity
            }
        }
    }

    async fn user_identity(&self, provider: Provider, endpoints: &Endpoints, access: &str) -> Result<Identity, OAuthError> {
        let request = self.http.get(&endpoints.identity).bearer_auth(access);
        if provider == Provider::GitHub {
            let request = request
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
            let user: GitHubUser = read_json(request).await?;
            if user.login.is_empty() {
                return Err(OAuthError::Provider("incomplete identity".into()));
            }
            Ok(Identity {
                provider,
                subject_id: user.id.to_string(),
                username: user.login,
                display_name: user.name.unwrap_or_default(),
            })
        } else {
            let user: DiscordUser = read_json(request).await?;
            if user.id.is_empty() || user.username.is_empty() {
                return Err(OAuthError::Provider("incomplete identity".into()));
            }
            Ok(Identity {
                provider,
                subject_id: user.id,
                username: user.username,
                display_name: user.global_name.unwrap_or_default(),
            })
        }
    }

    /// Revokes a provider access token once the identity is read. Failure is logged, not
    /// fatal: the token was only ever good for reading the identity.
    async fn revoke(&self, provider: Provider, endpoints: &Endpoints, config: &Config, access: &str) {
        let request = match provider {
            Provider::GitHub => self
                .http
                .delete(format!("{}/applications/{}/token", endpoints.revoke, config.client_id))
                .basic_auth(&config.client_id, Some(&config.client_secret))
                .header("Accept", "application/vnd.github+json")
                .json(&serde_json::json!({ "access_token": access })),
            Provider::Discord => self
                .http
                .post(&endpoints.revoke)
                .basic_auth(&config.client_id, Some(&config.client_secret))
                .form(&[("token", access), ("token_type_hint", "access_token")]),
            Provider::Google => return,
        };
        match request.send().await {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => tracing::warn!(provider = provider.as_str(), status = %response.status(), "token revocation refused"),
            Err(error) => tracing::warn!(provider = provider.as_str(), "token revocation failed: {error}"),
        }
    }

    /// The account a provider identity is linked to, recording the sign-in.
    pub async fn linked_user(&self, identity: &Identity) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String,)> = sqlx::query_as(
            "UPDATE oauth_identities SET last_used_at = ?, provider_username = ?, provider_display_name = ?
              WHERE provider = ? AND subject_id = ? RETURNING user_id",
        )
        .bind(forge_store::now())
        .bind(&identity.username)
        .bind(&identity.display_name)
        .bind(identity.provider.as_str())
        .bind(&identity.subject_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(id,)| id))
    }

    pub async fn link(&self, user_id: &str, identity: &Identity) -> Result<(), OAuthError> {
        let label = identity.provider.label();
        let elsewhere: Option<(String,)> =
            sqlx::query_as("SELECT user_id FROM oauth_identities WHERE provider = ? AND subject_id = ?")
                .bind(identity.provider.as_str())
                .bind(&identity.subject_id)
                .fetch_optional(&self.pool)
                .await?;
        match elsewhere {
            Some((owner,)) if owner == user_id => return Ok(()),
            Some(_) => return Err(OAuthError::LinkedElsewhere(label)),
            None => {}
        }
        let now = forge_store::now();
        let inserted = sqlx::query(
            "INSERT INTO oauth_identities (provider, subject_id, user_id, provider_username,
                                           provider_display_name, created_at, last_used_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(identity.provider.as_str())
        .bind(&identity.subject_id)
        .bind(user_id)
        .bind(&identity.username)
        .bind(&identity.display_name)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await;
        match inserted {
            Ok(_) => {}
            Err(error) if forge_store::is_unique_violation(&error) => {
                return Err(OAuthError::AlreadyLinked(label));
            }
            Err(error) => return Err(error.into()),
        }
        let detail = format!("{} {}", identity.username, identity.subject_id);
        forge_store::audit(&self.pool, Some(user_id), "oauth.link", identity.provider.as_str(), &detail).await?;
        Ok(())
    }

    pub async fn linked(&self, user_id: &str) -> Result<Vec<Linked>, sqlx::Error> {
        let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT provider, provider_username, created_at, last_used_at FROM oauth_identities
              WHERE user_id = ? ORDER BY provider",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(provider, username, created_at, last_used_at)| {
                Some(Linked { provider: Provider::parse(&provider)?, username, created_at, last_used_at })
            })
            .collect())
    }

    /// Unlinks a provider, unless it is the account's only way to sign in.
    pub async fn unlink(&self, user_id: &str, provider: Provider) -> Result<(), OAuthError> {
        let linked = self.linked(user_id).await?;
        if linked.len() <= 1 && !crate::users::has_password(&self.pool, user_id).await? {
            return Err(OAuthError::LastMethod);
        }
        sqlx::query("DELETE FROM oauth_identities WHERE user_id = ? AND provider = ?")
            .bind(user_id)
            .bind(provider.as_str())
            .execute(&self.pool)
            .await?;
        forge_store::audit(&self.pool, Some(user_id), "oauth.unlink", provider.as_str(), "").await?;
        Ok(())
    }
}

/// A consumed flow: intent, user, session, next path, PKCE verifier, nonce, persistent.
type FlowRow = (String, Option<String>, Option<String>, String, String, String, bool);

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    id_token: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct GitHubUser {
    id: u64,
    #[serde(default)]
    login: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct DiscordUser {
    #[serde(default)]
    id: String,
    #[serde(default)]
    username: String,
    global_name: Option<String>,
}

async fn read_json<T: serde::de::DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T, OAuthError> {
    let response = request.send().await.map_err(|error| OAuthError::Provider(error.without_url().to_string()))?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|error| OAuthError::Provider(error.to_string()))?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(OAuthError::Provider("response too large".into()));
    }
    if !status.is_success() {
        // A token endpoint answers OAuth errors with 400 and a JSON body.
        if let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let Some(error) = body.get("error").and_then(|e| e.as_str())
        {
            return Err(OAuthError::Provider(error.to_owned()));
        }
        return Err(OAuthError::Provider(format!("status {status}")));
    }
    serde_json::from_slice(&bytes).map_err(|error| OAuthError::Provider(format!("unreadable response: {error}")))
}

#[derive(Deserialize)]
struct GoogleClaims {
    iss: String,
    aud: Audience,
    azp: Option<String>,
    sub: String,
    exp: i64,
    iat: Option<i64>,
    nonce: Option<String>,
    email: Option<String>,
    #[serde(default)]
    email_verified: serde_json::Value,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

/// The identity in a Google ID token. Its claims are checked without a signature check,
/// which OIDC Core 3.1.3.7 (6) allows only because the token came straight from Google's
/// token endpoint over TLS, in answer to this client's authenticated request. Never call
/// this with a token from anywhere else.
fn google_identity(id_token: &str, client_id: &str, nonce: &str, issuers: &[String]) -> Result<Identity, OAuthError> {
    let bad = |what: &str| OAuthError::Provider(format!("ID token {what}"));
    let payload = id_token.split('.').nth(1).ok_or_else(|| bad("is malformed"))?;
    let payload = crypto::b64url_decode(payload.trim_end_matches('=')).ok_or_else(|| bad("is malformed"))?;
    let claims: GoogleClaims = serde_json::from_slice(&payload).map_err(|_| bad("is malformed"))?;
    if !issuers.contains(&claims.iss) {
        return Err(bad("has the wrong issuer"));
    }
    let audiences = match &claims.aud {
        Audience::One(one) => vec![one.as_str()],
        Audience::Many(many) => many.iter().map(String::as_str).collect(),
    };
    if !audiences.contains(&client_id) {
        return Err(bad("is for another client"));
    }
    if (audiences.len() > 1 || claims.azp.is_some()) && claims.azp.as_deref() != Some(client_id) {
        return Err(bad("is for another client"));
    }
    let now = forge_store::now();
    if claims.exp + 60 <= now {
        return Err(bad("expired"));
    }
    if claims.iat.is_some_and(|iat| iat > now + 300) {
        return Err(bad("was issued in the future"));
    }
    let nonce_ok = !nonce.is_empty()
        && claims.nonce.as_deref().is_some_and(|got| crypto::constant_time_eq(got.as_bytes(), nonce.as_bytes()));
    if !nonce_ok {
        return Err(bad("nonce does not match"));
    }
    let subject = claims.sub.trim();
    if subject.is_empty() {
        return Err(bad("has no subject"));
    }
    let verified = matches!(claims.email_verified, serde_json::Value::Bool(true))
        || claims.email_verified.as_str() == Some("true");
    let name = claims.name.unwrap_or_default().trim().to_owned();
    // The email is only a label for the settings page, never used to match accounts.
    let username = match claims.email {
        Some(email) if verified && !email.trim().is_empty() => email.trim().to_owned(),
        _ if !name.is_empty() => name.clone(),
        _ => subject.to_owned(),
    };
    Ok(Identity { provider: Provider::Google, subject_id: subject.to_owned(), username, display_name: name })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(claims: serde_json::Value) -> String {
        format!("e30.{}.sig", crypto::b64url(claims.to_string()))
    }

    fn claims() -> serde_json::Value {
        serde_json::json!({
            "iss": "https://accounts.google.com", "aud": "client", "sub": "123",
            "exp": forge_store::now() + 600, "iat": forge_store::now(), "nonce": "n",
            "email": "a@example.com", "email_verified": true, "name": "A",
        })
    }

    #[test]
    fn google_claims_are_checked() {
        let issuers = Endpoints::real(Provider::Google).issuers;
        let identity = google_identity(&token(claims()), "client", "n", &issuers).unwrap();
        assert_eq!(identity.subject_id, "123");
        assert_eq!(identity.username, "a@example.com");
        let mut wrong = claims();
        wrong["nonce"] = "m".into();
        assert!(google_identity(&token(wrong), "client", "n", &issuers).is_err());
        let mut wrong = claims();
        wrong["aud"] = "other".into();
        assert!(google_identity(&token(wrong), "client", "n", &issuers).is_err());
        let mut wrong = claims();
        wrong["iss"] = "https://evil.example".into();
        assert!(google_identity(&token(wrong), "client", "n", &issuers).is_err());
        let mut wrong = claims();
        wrong["exp"] = (forge_store::now() - 120).into();
        assert!(google_identity(&token(wrong), "client", "n", &issuers).is_err());
        assert!(google_identity(&token(claims()), "client", "", &issuers).is_err());
    }
}
