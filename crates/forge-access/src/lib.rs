//! Namespaces, organisations, teams, grants and their resolution into Lore actions.
//!
//! Resolution runs on every token exchange, so [`resolve`] answers from a few indexed reads
//! and never writes.

pub mod actions;
pub mod names;
pub mod orgs;
pub mod repos;

pub use actions::Action;
pub use actions::ActionSet;
pub use actions::Preset;

use forge_store::SqlitePool;
use forge_store::sqlx;

/// The actions `user_id` holds on the repository `repo_id`: the union of their personal
/// namespace, organisation role and base permission, team grants and direct grants.
/// Empty when they hold nothing, including when the repository is unknown.
pub async fn resolve(
    pool: &SqlitePool,
    user_id: &str,
    repo_id: &str,
) -> Result<ActionSet, sqlx::Error> {
    let rows: Vec<(Option<String>, String)> = sqlx::query_as(
        "SELECT 'owner', ''
           FROM repos r JOIN namespaces n ON n.name = r.namespace
          WHERE r.id = ?1 AND n.kind = 'user' AND n.user_id = ?2
         UNION ALL
         SELECT CASE WHEN m.role = 'owner' THEN 'owner' ELSE o.base_preset END, ''
           FROM repos r
           JOIN namespaces n ON n.name = r.namespace
           JOIN orgs o ON o.id = n.org_id
           JOIN org_members m ON m.org_id = o.id AND m.user_id = ?2
          WHERE r.id = ?1
         UNION ALL
         SELECT g.preset, g.extra_actions
           FROM grants g
           JOIN team_members t ON g.subject_kind = 'team' AND g.subject_id = t.team_id
          WHERE g.repo_id = ?1 AND t.user_id = ?2
         UNION ALL
         SELECT g.preset, g.extra_actions
           FROM grants g
          WHERE g.repo_id = ?1 AND g.subject_kind = 'user' AND g.subject_id = ?2",
    )
    .bind(repo_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().fold(ActionSet::EMPTY, |set, (preset, extra)| {
        let preset = preset
            .as_deref()
            .and_then(Preset::parse)
            .map_or(ActionSet::EMPTY, Preset::actions);
        set.union(preset).union(ActionSet::parse_lenient(&extra))
    }))
}

/// Creates the personal namespace for a new user, inside the caller's transaction.
pub async fn create_user_namespace(
    conn: &mut sqlx::SqliteConnection,
    username: &str,
    user_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO namespaces (name, kind, user_id) VALUES (?, 'user', ?)")
        .bind(username)
        .bind(user_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// What a top-level name refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Namespace {
    User { name: String, user_id: String },
    Org { name: String, org_id: String },
}

impl Namespace {
    pub fn name(&self) -> &str {
        match self {
            Namespace::User { name, .. } | Namespace::Org { name, .. } => name,
        }
    }
}

pub async fn namespace(pool: &SqlitePool, name: &str) -> Result<Option<Namespace>, sqlx::Error> {
    let row: Option<(String, String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT name, kind, user_id, org_id FROM namespaces WHERE name = ?")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    Ok(row.and_then(|(name, kind, user_id, org_id)| match (kind.as_str(), user_id, org_id) {
        ("user", Some(user_id), _) => Some(Namespace::User { name, user_id }),
        ("org", _, Some(org_id)) => Some(Namespace::Org { name, org_id }),
        _ => None,
    }))
}

/// Whether a user or organisation already holds `name`.
pub async fn namespace_taken(pool: &SqlitePool, name: &str) -> Result<bool, sqlx::Error> {
    let found: Option<(String,)> = sqlx::query_as("SELECT name FROM namespaces WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    Ok(found.is_some())
}

/// Test fixtures shared by this crate's tests.
#[cfg(test)]
pub(crate) mod fixtures {
    use forge_store::sqlx;

    pub async fn user(pool: &forge_store::SqlitePool, name: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, display_name, instance_role, created_at)
             VALUES (?, ?, ?, 'member', 0)",
        )
        .bind(&id)
        .bind(name)
        .bind(name)
        .execute(&mut *tx)
        .await
        .unwrap();
        super::create_user_namespace(&mut tx, name, &id).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    pub fn repo_id(n: u8) -> String {
        format!("{n:02x}").repeat(16)
    }
}
