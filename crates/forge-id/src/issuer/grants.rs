//! The token endpoint's grants and the revocation endpoint.

use forge_access::repos;
use forge_store::sqlx;
use serde_json::json;

use super::ACCESS_TOKEN_TYPE;
use super::API_KEY_TOKEN_TYPE;
use super::DEVICE_CODE;
use super::Form;
use super::Issuer;
use super::LiveError;
use super::OAuthError;
use super::ResourceGrant;
use super::TOKEN_EXCHANGE;
use crate::api_tokens;
use crate::api_tokens::Scope;
use crate::crypto;
use crate::users;
use crate::users::User;

/// Lifetime of [`Issuer::browse_token`] and [`Issuer::create_token`] tokens. Each page view
/// or create mints its own.
const BROWSE_TOKEN_SECS: i64 = 60;

const JWT_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:jwt";
const CLIENT_CREDENTIALS: &str = "client_credentials";

/// The client ID and secret of an HTTP Basic `Authorization` header, each form-urlencoded
/// as RFC 6749 section 2.3.1 requires.
fn basic_credentials(header: &str) -> Option<(String, String)> {
    use base64::Engine;
    let encoded = header.strip_prefix("Basic ").or_else(|| header.strip_prefix("basic "))?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (id, secret) = text.split_once(':')?;
    let unescape = |part: &str| -> String {
        url::form_urlencoded::parse(format!("x={part}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default()
    };
    Some((unescape(id), unescape(secret)))
}

#[derive(sqlx::FromRow)]
struct RefreshRow {
    login_id: String,
    superseded_at: Option<i64>,
    user_id: String,
    scope: String,
    last_used_at: i64,
    expires_at: i64,
    revoked_at: Option<i64>,
}

impl Issuer {
    /// Answers a request to the token endpoint. `authorization` is the request's
    /// `Authorization` header, which carries a confidential client's credentials.
    pub async fn token(&self, form: &Form, authorization: Option<&str>) -> Result<serde_json::Value, OAuthError> {
        match form.require("grant_type")? {
            DEVICE_CODE => self.device_code_grant(form).await,
            "refresh_token" => self.refresh_grant(form).await,
            TOKEN_EXCHANGE => self.exchange_grant(form).await,
            CLIENT_CREDENTIALS => self.client_credentials_grant(form, authorization).await,
            _ => Err(OAuthError::new("unsupported_grant_type")),
        }
    }

    /// `grant_type=client_credentials`: a service account logs in with its name as the client
    /// ID and one of its `lore` API tokens as the secret, sent as HTTP Basic or in the form.
    /// The answer has no refresh token; the client logs in again when it expires.
    async fn client_credentials_grant(
        &self,
        form: &Form,
        authorization: Option<&str>,
    ) -> Result<serde_json::Value, OAuthError> {
        let unauthorised = || OAuthError { status: 401, ..OAuthError::new("invalid_client") };
        let (client_id, secret) = match authorization {
            Some(header) => basic_credentials(header).ok_or_else(unauthorised)?,
            None => match (form.get("client_id")?, form.get("client_secret")?) {
                (Some(id), Some(secret)) => (id.to_owned(), secret.to_owned()),
                _ => return Err(unauthorised()),
            },
        };
        let Some((token, user)) = api_tokens::authenticate(&self.pool, &secret, Scope::Lore).await? else {
            return Err(unauthorised());
        };
        if !user.service || !user.username.eq_ignore_ascii_case(&client_id) {
            return Err(unauthorised());
        }
        let now = forge_store::now();
        let lifetime = self.config.lifetimes.login_token_secs;
        let expires = token.expires_at.map_or(now + lifetime, |end| end.min(now + lifetime));
        let login_id = uuid::Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await?;
        // Logins of earlier runs that have long expired.
        sqlx::query("DELETE FROM cli_logins WHERE api_token_id = ? AND expires_at < ?")
            .bind(&token.id)
            .bind(now - 24 * 3600)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO cli_logins (id, user_id, client_id, description, created_at, last_used_at,
                                     expires_at, api_token_id)
             VALUES (?, ?, ?, 'client credentials', ?, ?, ?, ?)",
        )
        .bind(&login_id)
        .bind(&user.id)
        .bind(&client_id)
        .bind(now)
        .bind(now)
        .bind(expires)
        .bind(&token.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let scope = form.get("scope")?.unwrap_or_default();
        let access_token = self.mint(&user, Some(&login_id), scope, expires, None);
        Ok(json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": expires - now,
        }))
    }

    /// Token exchange with an API token as the subject: a CLI login for the token's owner,
    /// answered like the device grant. Revoking the token ends the login.
    async fn api_key_login(&self, form: &Form) -> Result<serde_json::Value, OAuthError> {
        let secret = form.require("subject_token")?;
        let Some((token, user)) = api_tokens::authenticate(&self.pool, secret, Scope::Lore).await? else {
            return Err(OAuthError::new("invalid_grant"));
        };
        let description = format!("API token {}", token.name);
        self.start_login(&user, "", &description, Some(&token.id)).await
    }

    /// Creates a CLI login for `user` and answers with its first tokens.
    pub(super) async fn start_login(
        &self,
        user: &User,
        scope: &str,
        description: &str,
        api_token_id: Option<&str>,
    ) -> Result<serde_json::Value, OAuthError> {
        let now = forge_store::now();
        let lifetimes = self.config.lifetimes;
        let login_id = uuid::Uuid::new_v4().to_string();
        let refresh_token = crypto::random_token();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO cli_logins (id, user_id, client_id, scope, description, created_at,
                                     last_used_at, expires_at, api_token_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&login_id)
        .bind(&user.id)
        .bind(&self.config.client_id)
        .bind(scope)
        .bind(description)
        .bind(now)
        .bind(now)
        .bind(now + lifetimes.refresh_max_secs)
        .bind(api_token_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO refresh_tokens (token_hash, login_id, created_at) VALUES (?, ?, ?)")
            .bind(crypto::hash_token(&refresh_token))
            .bind(&login_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        forge_store::audit(&mut *tx, Some(&user.id), "cli_login.create", &login_id, description)
            .await?;
        tx.commit().await?;
        let refresh_expires = (now + lifetimes.refresh_idle_secs).min(now + lifetimes.refresh_max_secs);
        Ok(self.login_response(user, &login_id, scope, &refresh_token, refresh_expires))
    }

    fn login_response(
        &self,
        user: &User,
        login_id: &str,
        scope: &str,
        refresh_token: &str,
        refresh_expires_at: i64,
    ) -> serde_json::Value {
        let now = forge_store::now();
        let lifetime = self.config.lifetimes.login_token_secs;
        let access_token = self.mint(user, Some(login_id), scope, now + lifetime, None);
        let mut response = json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": lifetime,
            "refresh_token": refresh_token,
            "refresh_token_expires_in": refresh_expires_at - now,
        });
        if !scope.is_empty() {
            response["scope"] = json!(scope);
        }
        response
    }

    /// `grant_type=refresh_token`: a new login token, and the refresh token rotated.
    async fn refresh_grant(&self, form: &Form) -> Result<serde_json::Value, OAuthError> {
        let presented = form.require("refresh_token")?;
        if form.get("client_id")? != Some(self.config.client_id.as_str()) {
            return Err(OAuthError::new("invalid_client"));
        }
        let now = forge_store::now();
        let lifetimes = self.config.lifetimes;
        let mut tx = self.pool.begin().await?;
        let row: Option<RefreshRow> = sqlx::query_as(
            "SELECT l.id AS login_id, t.superseded_at, l.user_id, l.scope, l.last_used_at,
                    l.expires_at, l.revoked_at
               FROM refresh_tokens t JOIN cli_logins l ON l.id = t.login_id
              WHERE t.token_hash = ?",
        )
        .bind(crypto::hash_token(presented))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(RefreshRow {
            login_id,
            superseded_at,
            user_id,
            scope,
            last_used_at: last_used,
            expires_at,
            revoked_at: revoked,
        }) = row
        else {
            return Err(OAuthError::new("invalid_grant"));
        };
        let ended = revoked.is_some()
            || expires_at <= now
            || last_used + lifetimes.refresh_idle_secs <= now;
        if ended {
            return Err(OAuthError::new("invalid_grant"));
        }
        if let Some(superseded_at) = superseded_at
            && now - superseded_at > lifetimes.refresh_reuse_grace_secs
        {
            // A refresh token used after it was rotated out was most likely copied. End the
            // login, so neither copy works any more (RFC 9700 section 4.14.2).
            sqlx::query("UPDATE cli_logins SET revoked_at = ? WHERE id = ?")
                .bind(now)
                .bind(&login_id)
                .execute(&mut *tx)
                .await?;
            forge_store::audit(&mut *tx, Some(&user_id), "cli_login.refresh_reuse", &login_id, "")
                .await?;
            tx.commit().await?;
            tracing::warn!(login = %login_id, "rotated-out refresh token reused; login ended");
            return Err(OAuthError::new("invalid_grant"));
        }
        let Some(user) = users::get(&self.pool, &user_id).await?.filter(|user| !user.disabled)
        else {
            return Err(OAuthError::new("invalid_grant"));
        };
        let next = crypto::random_token();
        sqlx::query(
            "UPDATE refresh_tokens SET superseded_at = ? WHERE login_id = ? AND superseded_at IS NULL",
        )
        .bind(now)
        .bind(&login_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO refresh_tokens (token_hash, login_id, created_at) VALUES (?, ?, ?)")
            .bind(crypto::hash_token(&next))
            .bind(&login_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM refresh_tokens WHERE login_id = ? AND superseded_at < ?")
            .bind(&login_id)
            .bind(now - lifetimes.refresh_reuse_grace_secs.max(3600))
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE cli_logins SET last_used_at = ? WHERE id = ?")
            .bind(now)
            .bind(&login_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let refresh_expires = (now + lifetimes.refresh_idle_secs).min(expires_at);
        Ok(self.login_response(&user, &login_id, &scope, &next, refresh_expires))
    }

    /// `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`.
    ///
    /// With an access token as the subject and one `resource` naming a repository, answers a
    /// token scoped to that repository carrying the caller's actions on it. This runs for
    /// every repository every active client uses, about every five minutes, so it only reads.
    async fn exchange_grant(&self, form: &Form) -> Result<serde_json::Value, OAuthError> {
        if form.get("client_id")? != Some(self.config.client_id.as_str()) {
            return Err(OAuthError::new("invalid_client"));
        }
        if let Some(requested) = form.get("requested_token_type")?
            && requested != ACCESS_TOKEN_TYPE
            && requested != JWT_TOKEN_TYPE
        {
            return Err(OAuthError::described("invalid_request", "requested_token_type"));
        }
        match form.require("subject_token_type")? {
            ACCESS_TOKEN_TYPE => {}
            // `lore auth login --token-type` sends its argument verbatim.
            API_KEY_TOKEN_TYPE | "api-key" => return self.api_key_login(form).await,
            _ => return Err(OAuthError::described("invalid_request", "subject_token_type")),
        }
        let subject = match self.verify_live(form.require("subject_token")?).await {
            Ok(claims) if !claims.is_scoped() => claims,
            Ok(_) => return Err(OAuthError::described("invalid_grant", "subject is already scoped")),
            Err(LiveError::Invalid(error)) => {
                tracing::debug!("exchange refused the subject token: {error}");
                return Err(OAuthError::new("invalid_grant"));
            }
            Err(LiveError::Database(error)) => return Err(error.into()),
        };
        let resources = form.get_all("resource");
        let prefix = self.config.resource_prefix();
        let repo_id = match resources.as_slice() {
            [resource] => resource.strip_prefix(prefix.as_str()).filter(|id| repos::is_valid_id(id)),
            _ => None,
        };
        let Some(repo_id) = repo_id else {
            return Err(OAuthError::described("invalid_target", "one repository resource"));
        };
        let actions = forge_access::resolve(&self.pool, &subject.sub, repo_id).await?;
        if actions.is_empty() {
            return Err(OAuthError::described("invalid_target", "no access to the repository"));
        }
        let now = forge_store::now();
        // Lore reads `exp` as whole seconds, and a scoped token never outlives its login token.
        let expires = subject.exp.min(now + self.config.lifetimes.scoped_token_secs);
        let user = User {
            id: subject.sub.clone(),
            username: subject.preferred_username.clone().unwrap_or_default(),
            display_name: subject.name.clone().unwrap_or_default(),
            role: users::InstanceRole::Member,
            disabled: false,
            service: false,
        };
        let resources = vec![ResourceGrant {
            resource_id: format!("urc-{repo_id}"),
            permission: actions.names().into_iter().map(str::to_owned).collect(),
        }];
        let scope = subject.scope.as_deref().unwrap_or_default();
        let token = self.mint(&user, subject.sid.as_deref(), scope, expires, Some(resources));
        Ok(json!({
            "access_token": token,
            "issued_token_type": ACCESS_TOKEN_TYPE,
            "token_type": "Bearer",
            "expires_in": expires - now,
        }))
    }

    /// A token for lore-forge's own pages to read repository `repo_id` from `loreserver` as
    /// `user`: scoped to that repository, carrying only `read`, and valid for a minute. `None`
    /// when the user cannot read it. No CLI login backs it, so it cannot be refreshed or
    /// exchanged.
    pub async fn browse_token(&self, user: &User, repo_id: &str) -> Result<Option<String>, sqlx::Error> {
        if !forge_access::resolve(&self.pool, &user.id, repo_id).await?.contains(forge_access::Action::Read) {
            return Ok(None);
        }
        let resources = vec![ResourceGrant { resource_id: format!("urc-{repo_id}"), permission: vec!["read".to_owned()] }];
        Ok(Some(self.mint(user, None, "", forge_store::now() + BROWSE_TOKEN_SECS, Some(resources))))
    }

    /// A token for lore-forge's own pages to create a repository in `loreserver` as `user`:
    /// a login token, as the CLI sends for `lore repository create`, valid for a minute.
    /// `loreserver` forwards it to the registry, which decides whether the user may create the
    /// repository. No CLI login backs it, so it cannot be refreshed or exchanged.
    pub fn create_token(&self, user: &User) -> String {
        self.mint(user, None, "", forge_store::now() + BROWSE_TOKEN_SECS, None)
    }

    /// The revocation endpoint (RFC 7009). Revoking a refresh token, or any token of a login,
    /// ends that login. Answers success for unknown tokens, as the RFC requires.
    pub async fn revoke(&self, form: &Form) -> Result<(), OAuthError> {
        let token = form.require("token")?;
        if form.get("client_id")? != Some(self.config.client_id.as_str()) {
            return Err(OAuthError { status: 401, ..OAuthError::new("invalid_client") });
        }
        let now = forge_store::now();
        let login_id: Option<String> = if token.matches('.').count() == 2 {
            // An access token: end its login even if the token itself has expired.
            self.keys
                .verify::<super::Claims>(token)
                .ok()
                .filter(|claims| claims.iss == self.config.issuer)
                .and_then(|claims| claims.sid)
        } else {
            sqlx::query_as::<_, (String,)>("SELECT login_id FROM refresh_tokens WHERE token_hash = ?")
                .bind(crypto::hash_token(token))
                .fetch_optional(&self.pool)
                .await?
                .map(|(id,)| id)
        };
        if let Some(login_id) = login_id {
            let mut tx = self.pool.begin().await?;
            let ended = sqlx::query(
                "UPDATE cli_logins SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
            )
            .bind(now)
            .bind(&login_id)
            .execute(&mut *tx)
            .await?;
            if ended.rows_affected() == 1 {
                forge_store::audit(&mut *tx, None, "cli_login.revoke", &login_id, "").await?;
            }
            tx.commit().await?;
        }
        Ok(())
    }
}
