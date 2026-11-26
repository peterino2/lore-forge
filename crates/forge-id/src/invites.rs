//! Signup invite keys, as in piki: a named key with a maximum number of uses and an active
//! flag, recording who used it.

use forge_store::SqlitePool;
use forge_store::sqlx;

use crate::crypto;
use crate::users;
use crate::users::CreateUserError;
use crate::users::NewUser;
use crate::users::User;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Invite {
    pub id: String,
    pub invite_key: String,
    pub name: String,
    pub max_uses: i64,
    pub active: bool,
    pub created_at: i64,
    pub uses: i64,
}

impl Invite {
    pub fn usable(&self) -> bool {
        self.active && self.uses < self.max_uses
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InviteError {
    #[error("names must be 1 to 100 characters")]
    InvalidName,
    #[error("an invite needs between 1 and 10000 uses")]
    InvalidUses,
    #[error("this invite is not valid any more")]
    Unusable,
    #[error(transparent)]
    User(#[from] CreateUserError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

macro_rules! select_invite {
    ($tail:literal) => {
        concat!(
            "SELECT k.id, k.invite_key, k.name, k.max_uses, k.active, k.created_at,
                    (SELECT count(*) FROM invite_key_uses u WHERE u.invite_key_id = k.id) AS uses
               FROM invite_keys k ",
            $tail
        )
    };
}

pub async fn create(pool: &SqlitePool, name: &str, max_uses: i64, actor_id: &str) -> Result<Invite, InviteError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(InviteError::InvalidName);
    }
    if !(1..=10_000).contains(&max_uses) {
        return Err(InviteError::InvalidUses);
    }
    let invite = Invite {
        id: uuid::Uuid::new_v4().to_string(),
        invite_key: crypto::random_token(),
        name: name.to_owned(),
        max_uses,
        active: true,
        created_at: forge_store::now(),
        uses: 0,
    };
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO invite_keys (id, invite_key, name, max_uses, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&invite.id)
    .bind(&invite.invite_key)
    .bind(&invite.name)
    .bind(invite.max_uses)
    .bind(actor_id)
    .bind(invite.created_at)
    .execute(&mut *tx)
    .await?;
    forge_store::audit(&mut *tx, Some(actor_id), "invite.create", &invite.id, &invite.name).await?;
    tx.commit().await?;
    Ok(invite)
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<Invite>, sqlx::Error> {
    sqlx::query_as(select_invite!("ORDER BY k.created_at DESC")).fetch_all(pool).await
}

pub async fn find(pool: &SqlitePool, key: &str) -> Result<Option<Invite>, sqlx::Error> {
    sqlx::query_as(select_invite!("WHERE k.invite_key = ?")).bind(key).fetch_optional(pool).await
}

/// Who used an invite: usernames and when.
pub async fn uses(pool: &SqlitePool, id: &str) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT u.username, x.used_at FROM invite_key_uses x JOIN users u ON u.id = x.user_id
          WHERE x.invite_key_id = ? ORDER BY x.used_at",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

pub async fn set_active(pool: &SqlitePool, id: &str, active: bool, actor_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE invite_keys SET active = ? WHERE id = ?")
        .bind(active)
        .bind(id)
        .execute(pool)
        .await?;
    let action = if active { "invite.enable" } else { "invite.disable" };
    forge_store::audit(pool, Some(actor_id), action, id, "").await
}

/// Creates an account with an invite key, in one transaction: the account exists only if the
/// key was usable, and a key is never used more often than it allows.
pub async fn sign_up(pool: &SqlitePool, key: &str, new: NewUser<'_>) -> Result<User, InviteError> {
    let mut tx = pool.begin().await?;
    let user = users::create_in(&mut tx, new).await?;
    let used = sqlx::query(
        "INSERT INTO invite_key_uses (invite_key_id, user_id, used_at)
         SELECT k.id, ?, ? FROM invite_keys k
          WHERE k.invite_key = ? AND k.active = 1
            AND (SELECT count(*) FROM invite_key_uses u WHERE u.invite_key_id = k.id) < k.max_uses",
    )
    .bind(&user.id)
    .bind(forge_store::now())
    .bind(key)
    .execute(&mut *tx)
    .await?;
    if used.rows_affected() != 1 {
        return Err(InviteError::Unusable);
    }
    tx.commit().await?;
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::InstanceRole;

    fn person(username: &str) -> NewUser<'_> {
        NewUser { username, display_name: username, password: Some("long enough password"), role: InstanceRole::Member }
    }

    async fn admin(pool: &SqlitePool) -> String {
        users::create(pool, NewUser { role: InstanceRole::Owner, ..person("boss") }).await.unwrap().id
    }

    #[tokio::test]
    async fn uses_are_capped_and_recorded() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let admin = admin(pool).await;
        let invite = create(pool, "artists", 1, &admin).await.unwrap();
        let user = sign_up(pool, &invite.invite_key, person("dana")).await.unwrap();
        assert!(matches!(sign_up(pool, &invite.invite_key, person("erin")).await, Err(InviteError::Unusable)));
        // The refused signup left no account behind.
        assert!(users::find_by_username(pool, "erin").await.unwrap().is_none());
        let found = find(pool, &invite.invite_key).await.unwrap().unwrap();
        assert_eq!(found.uses, 1);
        assert!(!found.usable());
        assert_eq!(uses(pool, &invite.id).await.unwrap()[0].0, user.username);
    }

    #[tokio::test]
    async fn disabled_and_unknown_keys_are_refused() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let admin = admin(pool).await;
        let invite = create(pool, "team", 5, &admin).await.unwrap();
        set_active(pool, &invite.id, false, &admin).await.unwrap();
        assert!(matches!(sign_up(pool, &invite.invite_key, person("dana")).await, Err(InviteError::Unusable)));
        assert!(matches!(sign_up(pool, "nope", person("dana")).await, Err(InviteError::Unusable)));
        assert!(matches!(create(pool, "", 1, &admin).await, Err(InviteError::InvalidName)));
        assert!(matches!(create(pool, "x", 0, &admin).await, Err(InviteError::InvalidUses)));
    }
}
