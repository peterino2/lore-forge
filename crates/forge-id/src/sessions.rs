//! Browser sessions, as in piki: a random token in an `HttpOnly` cookie, stored only as a
//! hash.

use forge_store::SqlitePool;
use forge_store::sqlx;

use crate::crypto;
use crate::users;
use crate::users::User;

/// A "stay signed in" session lasts this long after its last use...
pub const PERSISTENT_IDLE_SECS: i64 = 30 * 24 * 3600;
/// ...and never longer than this after it was created.
pub const PERSISTENT_MAX_SECS: i64 = 90 * 24 * 3600;
/// A session without "stay signed in" lasts this long, and its cookie ends with the browser.
pub const TRANSIENT_SECS: i64 = 12 * 3600;
/// Sliding expiry is written at most this often per session.
const TOUCH_INTERVAL_SECS: i64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMethod {
    Password,
    Provider,
    Passkey,
}

impl AuthMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthMethod::Password => "password",
            AuthMethod::Provider => "provider",
            AuthMethod::Passkey => "passkey",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub user: User,
    pub persistent: bool,
    pub expires_at: i64,
}

pub struct NewSession {
    /// The cookie value. Only its hash is stored.
    pub token: String,
    pub session: Session,
}

pub async fn create(
    pool: &SqlitePool,
    user: &User,
    method: AuthMethod,
    user_agent: &str,
    persistent: bool,
) -> Result<NewSession, sqlx::Error> {
    let now = forge_store::now();
    let token = crypto::random_token();
    let id = uuid::Uuid::new_v4().to_string();
    let expires_at = now + if persistent { PERSISTENT_IDLE_SECS } else { TRANSIENT_SECS };
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO sessions (id, token_hash, user_id, auth_method, user_agent, persistent,
                               created_at, last_seen_at, expires_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(crypto::hash_token(&token))
    .bind(&user.id)
    .bind(method.as_str())
    .bind(truncate(user_agent, 300))
    .bind(persistent)
    .bind(now)
    .bind(now)
    .bind(expires_at)
    .execute(&mut *tx)
    .await?;
    forge_store::audit(&mut *tx, Some(&user.id), "session.create", &id, method.as_str()).await?;
    tx.commit().await?;
    Ok(NewSession {
        token,
        session: Session { id, user: user.clone(), persistent, expires_at },
    })
}

/// The live session for a cookie value, sliding a persistent session's expiry forward.
pub async fn lookup(pool: &SqlitePool, token: &str) -> Result<Option<Session>, sqlx::Error> {
    let now = forge_store::now();
    let row: Option<(String, String, bool, i64, i64, i64)> = sqlx::query_as(
        "SELECT id, user_id, persistent, created_at, last_seen_at, expires_at FROM sessions
          WHERE token_hash = ? AND revoked_at IS NULL AND expires_at > ?",
    )
    .bind(crypto::hash_token(token))
    .bind(now)
    .fetch_optional(pool)
    .await?;
    let Some((id, user_id, persistent, created_at, last_seen_at, mut expires_at)) = row else {
        return Ok(None);
    };
    let Some(user) = users::get(pool, &user_id).await?.filter(|user| !user.disabled) else {
        return Ok(None);
    };
    if persistent && now - last_seen_at >= TOUCH_INTERVAL_SECS {
        expires_at = (now + PERSISTENT_IDLE_SECS).min(created_at + PERSISTENT_MAX_SECS);
        sqlx::query("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?")
            .bind(now)
            .bind(expires_at)
            .bind(&id)
            .execute(pool)
            .await?;
    }
    Ok(Some(Session { id, user, persistent, expires_at }))
}

/// Ends the session a cookie value belongs to.
pub async fn revoke_token(pool: &SqlitePool, token: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE sessions SET revoked_at = ? WHERE token_hash = ? AND revoked_at IS NULL")
        .bind(forge_store::now())
        .bind(crypto::hash_token(token))
        .execute(pool)
        .await?;
    Ok(())
}

/// A live browser session, as the session list shows it.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct SessionInfo {
    pub id: String,
    pub auth_method: String,
    pub user_agent: String,
    pub created_at: i64,
    pub last_seen_at: i64,
}

/// A live Lore CLI login, as the session list shows it.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct CliLogin {
    pub id: String,
    pub description: String,
    pub created_at: i64,
    pub last_used_at: i64,
    pub expires_at: i64,
    /// The API token it was started with, if any.
    pub token_name: Option<String>,
}

pub async fn list(pool: &SqlitePool, user_id: &str) -> Result<Vec<SessionInfo>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, auth_method, user_agent, created_at, last_seen_at FROM sessions
          WHERE user_id = ? AND revoked_at IS NULL AND expires_at > ?
          ORDER BY last_seen_at DESC",
    )
    .bind(user_id)
    .bind(forge_store::now())
    .fetch_all(pool)
    .await
}

/// Ends one of `user_id`'s sessions.
pub async fn revoke(pool: &SqlitePool, user_id: &str, id: &str) -> Result<bool, sqlx::Error> {
    let ended = sqlx::query(
        "UPDATE sessions SET revoked_at = ? WHERE id = ? AND user_id = ? AND revoked_at IS NULL",
    )
    .bind(forge_store::now())
    .bind(id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(ended.rows_affected() == 1)
}

/// Ends every session of `user_id` except `keep`.
pub async fn revoke_others(pool: &SqlitePool, user_id: &str, keep: &str) -> Result<u64, sqlx::Error> {
    let ended = sqlx::query(
        "UPDATE sessions SET revoked_at = ? WHERE user_id = ? AND id != ? AND revoked_at IS NULL",
    )
    .bind(forge_store::now())
    .bind(user_id)
    .bind(keep)
    .execute(pool)
    .await?;
    Ok(ended.rows_affected())
}

pub async fn cli_logins(pool: &SqlitePool, user_id: &str) -> Result<Vec<CliLogin>, sqlx::Error> {
    sqlx::query_as(
        "SELECT l.id, l.description, l.created_at, l.last_used_at, l.expires_at,
                t.name AS token_name
           FROM cli_logins l LEFT JOIN api_tokens t ON t.id = l.api_token_id
          WHERE l.user_id = ? AND l.revoked_at IS NULL AND l.expires_at > ?
          ORDER BY l.last_used_at DESC",
    )
    .bind(user_id)
    .bind(forge_store::now())
    .fetch_all(pool)
    .await
}

/// Ends one of `user_id`'s CLI logins. Its tokens stop working within five minutes, when
/// the current repository token expires.
pub async fn revoke_cli_login(pool: &SqlitePool, user_id: &str, id: &str) -> Result<bool, sqlx::Error> {
    let ended = sqlx::query(
        "UPDATE cli_logins SET revoked_at = ? WHERE id = ? AND user_id = ? AND revoked_at IS NULL",
    )
    .bind(forge_store::now())
    .bind(id)
    .bind(user_id)
    .execute(pool)
    .await?;
    if ended.rows_affected() == 1 {
        forge_store::audit(pool, Some(user_id), "cli_login.revoke", id, "").await?;
    }
    Ok(ended.rows_affected() == 1)
}

fn truncate(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::InstanceRole;
    use crate::users::NewUser;

    #[tokio::test]
    async fn create_lookup_revoke() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let user = users::create(
            pool,
            NewUser { username: "alice", display_name: "Alice", password: None, role: InstanceRole::Member },
        )
        .await
        .unwrap();
        let new = create(pool, &user, AuthMethod::Password, "test", true).await.unwrap();
        let found = lookup(pool, &new.token).await.unwrap().unwrap();
        assert_eq!(found.user, user);
        assert!(lookup(pool, "not a token").await.unwrap().is_none());
        revoke_token(pool, &new.token).await.unwrap();
        assert!(lookup(pool, &new.token).await.unwrap().is_none());
    }
}
