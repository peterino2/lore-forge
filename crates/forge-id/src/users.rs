//! Local accounts.

use forge_access::names;
use forge_access::names::NameError;
use forge_store::SqlitePool;
use forge_store::sqlx;

use crate::password;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstanceRole {
    Owner,
    Admin,
    Member,
}

impl InstanceRole {
    pub fn as_str(self) -> &'static str {
        match self {
            InstanceRole::Owner => "owner",
            InstanceRole::Admin => "admin",
            InstanceRole::Member => "member",
        }
    }

    pub fn parse(text: &str) -> InstanceRole {
        match text {
            "owner" => InstanceRole::Owner,
            "admin" => InstanceRole::Admin,
            _ => InstanceRole::Member,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    /// Stable internal ID, and the identity Lore records.
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: InstanceRole,
    pub disabled: bool,
    /// A service account: no password, no namespace, signs in only with client credentials.
    pub service: bool,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    username: String,
    display_name: String,
    instance_role: String,
    disabled: bool,
    kind: String,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        User {
            id: row.id,
            username: row.username,
            display_name: row.display_name,
            role: InstanceRole::parse(&row.instance_role),
            disabled: row.disabled,
            service: row.kind == "service",
        }
    }
}

/// A static query selecting a [`UserRow`], followed by `$tail`.
macro_rules! select_user {
    ($tail:literal) => {
        concat!("SELECT id, username, display_name, instance_role, disabled, kind FROM users ", $tail)
    };
}

#[derive(Debug, thiserror::Error)]
pub enum CreateUserError {
    #[error("username: {0}")]
    InvalidUsername(#[from] NameError),
    #[error("that username is taken")]
    UsernameTaken,
    #[error("display names must be 1 to 100 characters")]
    InvalidDisplayName,
    #[error("passwords must be {} to {} characters", password::MIN_LENGTH, password::MAX_LENGTH)]
    InvalidPassword,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub struct NewUser<'a> {
    pub username: &'a str,
    pub display_name: &'a str,
    pub password: Option<&'a str>,
    pub role: InstanceRole,
}

/// Creates an account and its personal namespace.
pub async fn create(pool: &SqlitePool, new: NewUser<'_>) -> Result<User, CreateUserError> {
    let mut tx = pool.begin().await?;
    let user = create_in(&mut tx, new).await?;
    tx.commit().await?;
    Ok(user)
}

fn check_display_name(display_name: &str) -> Result<String, CreateUserError> {
    let display_name = display_name.trim();
    if display_name.is_empty() || display_name.chars().count() > 100 {
        return Err(CreateUserError::InvalidDisplayName);
    }
    Ok(display_name.to_owned())
}

fn check_password(password: &str) -> Result<String, CreateUserError> {
    let length = password.chars().count();
    if !(password::MIN_LENGTH..=password::MAX_LENGTH).contains(&length) {
        return Err(CreateUserError::InvalidPassword);
    }
    Ok(password::hash(password))
}

/// [`create`] inside the caller's transaction, so signup can redeem an invite atomically.
pub async fn create_in(
    tx: &mut sqlx::SqliteConnection,
    new: NewUser<'_>,
) -> Result<User, CreateUserError> {
    names::check_namespace(new.username)?;
    let display_name = check_display_name(new.display_name)?;
    let password_hash = new.password.map(check_password).transpose()?;
    let user = User {
        id: uuid::Uuid::new_v4().to_string(),
        username: new.username.to_owned(),
        display_name,
        role: new.role,
        disabled: false,
        service: false,
    };
    let inserted = sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, instance_role, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&user.id)
    .bind(&user.username)
    .bind(&user.display_name)
    .bind(password_hash)
    .bind(user.role.as_str())
    .bind(forge_store::now())
    .execute(&mut *tx)
    .await;
    let taken = |error: &sqlx::Error| forge_store::is_unique_violation(error);
    match inserted {
        Err(error) if taken(&error) => return Err(CreateUserError::UsernameTaken),
        other => other?,
    };
    match forge_access::create_user_namespace(&mut *tx, &user.username, &user.id).await {
        // An organisation holds the name.
        Err(error) if taken(&error) => return Err(CreateUserError::UsernameTaken),
        other => other?,
    }
    forge_store::audit(&mut *tx, Some(&user.id), "user.create", &user.username, user.role.as_str())
        .await?;
    Ok(user)
}

/// Creates a service account named `<owner>.<name>` under the namespace `owner`.
pub async fn create_service_account(
    pool: &SqlitePool,
    owner: &str,
    name: &str,
    display_name: &str,
    actor_id: &str,
) -> Result<User, CreateUserError> {
    names::check_namespace(name)?;
    let display_name = check_display_name(display_name)?;
    let user = User {
        id: uuid::Uuid::new_v4().to_string(),
        username: format!("{owner}.{name}"),
        display_name,
        role: InstanceRole::Member,
        disabled: false,
        service: true,
    };
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO users (id, username, display_name, instance_role, kind, owner_namespace,
                            created_at)
         VALUES (?, ?, ?, 'member', 'service', ?, ?)",
    )
    .bind(&user.id)
    .bind(&user.username)
    .bind(&user.display_name)
    .bind(owner)
    .bind(forge_store::now())
    .execute(&mut *tx)
    .await;
    match inserted {
        Err(error) if forge_store::is_unique_violation(&error) => {
            return Err(CreateUserError::UsernameTaken);
        }
        other => other?,
    };
    forge_store::audit(&mut *tx, Some(actor_id), "service_account.create", &user.username, "").await?;
    tx.commit().await?;
    Ok(user)
}

/// The service accounts owned by a namespace.
pub async fn service_accounts(pool: &SqlitePool, owner: &str) -> Result<Vec<User>, sqlx::Error> {
    let rows: Vec<UserRow> =
        sqlx::query_as(select_user!("WHERE kind = 'service' AND owner_namespace = ? ORDER BY username"))
            .bind(owner)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(User::from).collect())
}

/// The namespace that owns a service account.
pub async fn service_account_owner(pool: &SqlitePool, id: &str) -> Result<Option<String>, sqlx::Error> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT owner_namespace FROM users WHERE id = ? AND kind = 'service'")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(row.and_then(|(owner,)| owner))
}

/// Deletes a service account, its tokens, logins and grants.
pub async fn delete_service_account(pool: &SqlitePool, id: &str, actor_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM grants WHERE subject_kind = 'user' AND subject_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let deleted = sqlx::query("DELETE FROM users WHERE id = ? AND kind = 'service'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 1 {
        forge_store::audit(&mut *tx, Some(actor_id), "service_account.delete", id, "").await?;
    }
    tx.commit().await
}

/// How many people have accounts. Service accounts are not counted.
pub async fn count(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM users WHERE kind = 'person'").fetch_one(pool).await?;
    Ok(count)
}

/// Every person's account, by username.
pub async fn list(pool: &SqlitePool) -> Result<Vec<User>, sqlx::Error> {
    let rows: Vec<UserRow> = sqlx::query_as(select_user!("WHERE kind = 'person' ORDER BY username"))
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(User::from).collect())
}

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("the instance must keep at least one enabled owner")]
    LastOwner,
    #[error("the current password is wrong")]
    WrongPassword,
    #[error(transparent)]
    Invalid(#[from] CreateUserError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Whether changing `user_id` would leave no enabled owner.
async fn is_last_owner(pool: &SqlitePool, user_id: &str) -> Result<bool, sqlx::Error> {
    let (others,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM users
          WHERE instance_role = 'owner' AND disabled = 0 AND kind = 'person' AND id != ?",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(others == 0)
}

pub async fn set_role(
    pool: &SqlitePool,
    user_id: &str,
    role: InstanceRole,
    actor_id: &str,
) -> Result<(), AccountError> {
    if role != InstanceRole::Owner && is_last_owner(pool, user_id).await? {
        return Err(AccountError::LastOwner);
    }
    sqlx::query("UPDATE users SET instance_role = ? WHERE id = ? AND kind = 'person'")
        .bind(role.as_str())
        .bind(user_id)
        .execute(pool)
        .await?;
    forge_store::audit(pool, Some(actor_id), "user.role", user_id, role.as_str()).await?;
    Ok(())
}

/// Disables or enables an account. Disabling ends its sessions and CLI logins.
pub async fn set_disabled(
    pool: &SqlitePool,
    user_id: &str,
    disabled: bool,
    actor_id: &str,
) -> Result<(), AccountError> {
    if disabled && is_last_owner(pool, user_id).await? {
        return Err(AccountError::LastOwner);
    }
    let now = forge_store::now();
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE users SET disabled = ? WHERE id = ?")
        .bind(disabled)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    if disabled {
        sqlx::query("UPDATE sessions SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
            .bind(now)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE cli_logins SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
            .bind(now)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
    }
    let action = if disabled { "user.disable" } else { "user.enable" };
    forge_store::audit(&mut *tx, Some(actor_id), action, user_id, "").await?;
    tx.commit().await?;
    Ok(())
}

pub async fn set_display_name(pool: &SqlitePool, user_id: &str, display_name: &str) -> Result<(), AccountError> {
    let display_name = check_display_name(display_name)?;
    sqlx::query("UPDATE users SET display_name = ? WHERE id = ?")
        .bind(display_name)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Whether the account has a password it can sign in with.
pub async fn has_password(pool: &SqlitePool, user_id: &str) -> Result<bool, sqlx::Error> {
    let row: Option<(Option<String>,)> = sqlx::query_as("SELECT password_hash FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(matches!(row, Some((Some(_),))))
}

/// Changes a password. `current` must match when the account has one. Other sessions of the
/// account are ended; `keep_session` is the one the change was made from.
pub async fn change_password(
    pool: &SqlitePool,
    user_id: &str,
    current: &str,
    new: &str,
    keep_session: &str,
) -> Result<(), AccountError> {
    let row: Option<(Option<String>,)> = sqlx::query_as("SELECT password_hash FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    if let Some((Some(stored),)) = &row
        && !password::verify(stored, current)
    {
        return Err(AccountError::WrongPassword);
    }
    let hash = check_password(new)?;
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(hash)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE sessions SET revoked_at = ? WHERE user_id = ? AND id != ? AND revoked_at IS NULL")
        .bind(forge_store::now())
        .bind(user_id)
        .bind(keep_session)
        .execute(&mut *tx)
        .await?;
    forge_store::audit(&mut *tx, Some(user_id), "user.password", user_id, "").await?;
    tx.commit().await?;
    Ok(())
}

pub async fn get(pool: &SqlitePool, id: &str) -> Result<Option<User>, sqlx::Error> {
    let row: Option<UserRow> = sqlx::query_as(select_user!("WHERE id = ?"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(User::from))
}

pub async fn find_by_username(pool: &SqlitePool, username: &str) -> Result<Option<User>, sqlx::Error> {
    let row: Option<UserRow> =
        sqlx::query_as(select_user!("WHERE username = ?"))
            .bind(username)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(User::from))
}

pub async fn find_by_display_name(
    pool: &SqlitePool,
    display_name: &str,
) -> Result<Vec<User>, sqlx::Error> {
    let rows: Vec<UserRow> =
        sqlx::query_as(select_user!("WHERE display_name = ? LIMIT 100"))
            .bind(display_name)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(User::from).collect())
}

/// The users with the given IDs, skipping unknown ones.
pub async fn get_many(pool: &SqlitePool, ids: &[String]) -> Result<Vec<User>, sqlx::Error> {
    let mut users = Vec::with_capacity(ids.len());
    for id in ids.iter().take(1000) {
        if let Some(user) = get(pool, id).await? {
            users.push(user);
        }
    }
    Ok(users)
}

/// Checks a username and password. `None` for an unknown user, a wrong password, an account
/// without a password, or a disabled account; the caller cannot tell which.
pub async fn authenticate(
    pool: &SqlitePool,
    username: &str,
    password: &str,
) -> Result<Option<User>, sqlx::Error> {
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE username = ? AND kind = 'person'")
            .bind(username)
            .fetch_optional(pool)
            .await?;
    let Some((id, Some(stored))) = row else {
        password::verify_dummy(password);
        return Ok(None);
    };
    if !password::verify(&stored, password) {
        return Ok(None);
    }
    Ok(get(pool, &id).await?.filter(|user| !user.disabled))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alice<'a>() -> NewUser<'a> {
        NewUser {
            username: "alice",
            display_name: "Alice",
            password: Some("long enough password"),
            role: InstanceRole::Owner,
        }
    }

    #[tokio::test]
    async fn create_and_authenticate() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let user = create(pool, alice()).await.unwrap();
        assert!(forge_access::namespace_taken(pool, "alice").await.unwrap());
        assert_eq!(authenticate(pool, "alice", "long enough password").await.unwrap(), Some(user.clone()));
        assert_eq!(authenticate(pool, "ALICE", "long enough password").await.unwrap(), Some(user));
        assert_eq!(authenticate(pool, "alice", "wrong").await.unwrap(), None);
        assert_eq!(authenticate(pool, "nobody", "x").await.unwrap(), None);
    }

    #[tokio::test]
    async fn rejects_bad_input_and_duplicates() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        create(pool, alice()).await.unwrap();
        assert!(matches!(create(pool, alice()).await, Err(CreateUserError::UsernameTaken)));
        let short = NewUser { username: "bob", password: Some("short"), ..alice() };
        assert!(matches!(create(pool, short).await, Err(CreateUserError::InvalidPassword)));
        let reserved = NewUser { username: "settings", ..alice() };
        assert!(matches!(create(pool, reserved).await, Err(CreateUserError::InvalidUsername(_))));
    }

    #[tokio::test]
    async fn usernames_cannot_take_an_organisation_name() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let owner = create(pool, alice()).await.unwrap();
        forge_access::orgs::create(pool, "studio", "Studio", &owner.id).await.unwrap();
        let clash = NewUser { username: "studio", ..alice() };
        assert!(matches!(create(pool, clash).await, Err(CreateUserError::UsernameTaken)));
        assert!(find_by_username(pool, "studio").await.unwrap().is_none());
    }
}
