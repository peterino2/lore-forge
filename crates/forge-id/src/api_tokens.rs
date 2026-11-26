//! API tokens, as in piki: named, stored hashed, with scopes and an optional expiry.
//!
//! A token with the `lore` scope signs the Lore CLI in without a browser: through token
//! exchange with the API-key subject type, or as a service account's client secret. One
//! with `api` reads lore-forge's JSON API.

use forge_store::SqlitePool;
use forge_store::sqlx;

use crate::crypto;
use crate::users;
use crate::users::User;

/// Every token starts with this, so secret scanners can recognise one.
pub const PREFIX: &str = "lf_";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Lore,
    Api,
}

impl Scope {
    pub const ALL: [Scope; 2] = [Scope::Lore, Scope::Api];

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Lore => "lore",
            Scope::Api => "api",
        }
    }

    pub fn parse(text: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|scope| scope.as_str() == text)
    }
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct ApiToken {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub scopes: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

impl ApiToken {
    pub fn has(&self, scope: Scope) -> bool {
        self.scopes.split(' ').any(|s| s == scope.as_str())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("names must be 1 to 100 characters")]
    InvalidName,
    #[error("choose at least one scope")]
    NoScopes,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// A token as created: the secret is shown once and never again.
pub struct NewToken {
    pub token: ApiToken,
    pub secret: String,
}

pub async fn create(
    pool: &SqlitePool,
    user_id: &str,
    name: &str,
    scopes: &[Scope],
    lifetime_days: Option<i64>,
    actor_id: &str,
) -> Result<NewToken, TokenError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(TokenError::InvalidName);
    }
    if scopes.is_empty() {
        return Err(TokenError::NoScopes);
    }
    let now = forge_store::now();
    let secret = format!("{PREFIX}{}", crypto::random_token());
    let scopes: Vec<&str> = Scope::ALL.iter().filter(|s| scopes.contains(s)).map(|s| s.as_str()).collect();
    let token = ApiToken {
        id: uuid::Uuid::new_v4().to_string(),
        user_id: user_id.to_owned(),
        name: name.to_owned(),
        scopes: scopes.join(" "),
        created_at: now,
        expires_at: lifetime_days.map(|days| now + days * 24 * 3600),
        last_used_at: None,
    };
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO api_tokens (id, token_hash, user_id, name, scopes, created_by, created_at,
                                 expires_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&token.id)
    .bind(crypto::hash_token(&secret))
    .bind(&token.user_id)
    .bind(&token.name)
    .bind(&token.scopes)
    .bind(actor_id)
    .bind(now)
    .bind(token.expires_at)
    .execute(&mut *tx)
    .await?;
    forge_store::audit(&mut *tx, Some(actor_id), "api_token.create", &token.id, &token.name).await?;
    tx.commit().await?;
    Ok(NewToken { token, secret })
}

/// The live tokens of a user or service account, newest first.
pub async fn list(pool: &SqlitePool, user_id: &str) -> Result<Vec<ApiToken>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, user_id, name, scopes, created_at, expires_at, last_used_at FROM api_tokens
          WHERE user_id = ? AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?)
          ORDER BY created_at DESC",
    )
    .bind(user_id)
    .bind(forge_store::now())
    .fetch_all(pool)
    .await
}

/// Revokes a token of `user_id`, ending the CLI logins it started. Returns whether one was
/// revoked.
pub async fn revoke(pool: &SqlitePool, user_id: &str, id: &str, actor_id: &str) -> Result<bool, sqlx::Error> {
    let now = forge_store::now();
    let mut tx = pool.begin().await?;
    let revoked = sqlx::query(
        "UPDATE api_tokens SET revoked_at = ? WHERE id = ? AND user_id = ? AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(id)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    if revoked.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("UPDATE cli_logins SET revoked_at = ? WHERE api_token_id = ? AND revoked_at IS NULL")
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    forge_store::audit(&mut *tx, Some(actor_id), "api_token.revoke", id, "").await?;
    tx.commit().await?;
    Ok(true)
}

/// The token and its enabled owner for a presented secret holding `scope`. Records the use.
pub async fn authenticate(
    pool: &SqlitePool,
    secret: &str,
    scope: Scope,
) -> Result<Option<(ApiToken, User)>, sqlx::Error> {
    if !secret.starts_with(PREFIX) {
        return Ok(None);
    }
    let now = forge_store::now();
    let token: Option<ApiToken> = sqlx::query_as(
        "SELECT id, user_id, name, scopes, created_at, expires_at, last_used_at FROM api_tokens
          WHERE token_hash = ? AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?)",
    )
    .bind(crypto::hash_token(secret))
    .bind(now)
    .fetch_optional(pool)
    .await?;
    let Some(token) = token.filter(|token| token.has(scope)) else {
        return Ok(None);
    };
    let Some(user) = users::get(pool, &token.user_id).await?.filter(|user| !user.disabled) else {
        return Ok(None);
    };
    // At most one write a minute per token, so a busy API client does not hammer the writer.
    if token.last_used_at.is_none_or(|at| now - at >= 60) {
        sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?")
            .bind(now)
            .bind(&token.id)
            .execute(pool)
            .await?;
    }
    Ok(Some((token, user)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::InstanceRole;
    use crate::users::NewUser;

    #[tokio::test]
    async fn create_authenticate_revoke() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let user = users::create(
            pool,
            NewUser { username: "ci", display_name: "CI", password: None, role: InstanceRole::Member },
        )
        .await
        .unwrap();
        let new = create(pool, &user.id, "build", &[Scope::Lore], Some(30), &user.id).await.unwrap();
        assert!(new.secret.starts_with(PREFIX));
        let (token, owner) = authenticate(pool, &new.secret, Scope::Lore).await.unwrap().unwrap();
        assert_eq!(token.id, new.token.id);
        assert_eq!(owner.id, user.id);
        assert!(authenticate(pool, &new.secret, Scope::Api).await.unwrap().is_none());
        assert!(authenticate(pool, "lf_nope", Scope::Lore).await.unwrap().is_none());
        assert_eq!(list(pool, &user.id).await.unwrap().len(), 1);
        assert!(revoke(pool, &user.id, &new.token.id, &user.id).await.unwrap());
        assert!(authenticate(pool, &new.secret, Scope::Lore).await.unwrap().is_none());
        assert!(list(pool, &user.id).await.unwrap().is_empty());
        assert!(matches!(create(pool, &user.id, "x", &[], None, &user.id).await, Err(TokenError::NoScopes)));
    }
}
