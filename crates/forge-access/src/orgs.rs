//! Organisations, their members and teams, and repository grants.

use forge_store::SqlitePool;
use forge_store::sqlx;

use crate::ActionSet;
use crate::Preset;
use crate::names;
use crate::names::NameError;

#[derive(Debug, thiserror::Error)]
pub enum OrgError {
    #[error(transparent)]
    InvalidName(#[from] NameError),
    #[error("the name '{0}' is taken")]
    NameTaken(String),
    #[error("a team can only be granted access to its own organisation's repositories")]
    TeamOutsideOrg,
    #[error("no such repository, team or organisation")]
    NotFound,
    #[error("an organisation must keep at least one owner")]
    LastOwner,
    #[error("display names must be 1 to 100 characters")]
    InvalidDisplayName,
    #[error("the base permission cannot be Owner")]
    OwnerBase,
    #[error("only members of the organisation can join its teams")]
    NotAMember,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrgRole {
    Owner,
    Member,
}

impl OrgRole {
    pub fn as_str(self) -> &'static str {
        match self {
            OrgRole::Owner => "owner",
            OrgRole::Member => "member",
        }
    }

    pub fn parse(text: &str) -> Option<OrgRole> {
        match text {
            "owner" => Some(OrgRole::Owner),
            "member" => Some(OrgRole::Member),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Org {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub base_preset: Option<Preset>,
    pub members_can_create_repos: bool,
}

#[derive(sqlx::FromRow)]
struct OrgRow {
    id: String,
    name: String,
    display_name: String,
    base_preset: Option<String>,
    members_can_create_repos: bool,
}

impl From<OrgRow> for Org {
    fn from(row: OrgRow) -> Self {
        Org {
            id: row.id,
            name: row.name,
            display_name: row.display_name,
            base_preset: row.base_preset.as_deref().and_then(Preset::parse),
            members_can_create_repos: row.members_can_create_repos,
        }
    }
}

macro_rules! select_org {
    ($tail:literal) => {
        concat!(
            "SELECT o.id, n.name, o.display_name, o.base_preset, o.members_can_create_repos
               FROM orgs o JOIN namespaces n ON n.org_id = o.id ",
            $tail
        )
    };
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Member {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub members: i64,
}

#[derive(Clone, Debug)]
pub struct GrantRow {
    pub subject: GrantSubject,
    pub preset: Option<Preset>,
    pub extra: ActionSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantSubject {
    User { id: String, username: String },
    Team { id: String, name: String },
}

pub async fn find(pool: &SqlitePool, name: &str) -> Result<Option<Org>, sqlx::Error> {
    let row: Option<OrgRow> = sqlx::query_as(select_org!("WHERE n.name = ?"))
        .bind(name)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Org::from))
}

pub async fn list_all(pool: &SqlitePool) -> Result<Vec<Org>, sqlx::Error> {
    let rows: Vec<OrgRow> = sqlx::query_as(select_org!("ORDER BY n.name")).fetch_all(pool).await?;
    Ok(rows.into_iter().map(Org::from).collect())
}

/// The organisations `user_id` belongs to, with their role in each.
pub async fn list_for_user(pool: &SqlitePool, user_id: &str) -> Result<Vec<(Org, OrgRole)>, sqlx::Error> {
    let rows: Vec<OrgRow> = sqlx::query_as(select_org!(
        "JOIN org_members m ON m.org_id = o.id WHERE m.user_id = ? ORDER BY n.name"
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut listed = Vec::with_capacity(rows.len());
    for row in rows {
        let org = Org::from(row);
        if let Some(role) = role_of(pool, &org.id, user_id).await? {
            listed.push((org, role));
        }
    }
    Ok(listed)
}

pub async fn role_of(pool: &SqlitePool, org_id: &str, user_id: &str) -> Result<Option<OrgRole>, sqlx::Error> {
    let row: Option<(String,)> = sqlx::query_as("SELECT role FROM org_members WHERE org_id = ? AND user_id = ?")
        .bind(org_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|(role,)| OrgRole::parse(&role)))
}

pub async fn members(pool: &SqlitePool, org_id: &str) -> Result<Vec<Member>, sqlx::Error> {
    sqlx::query_as(
        "SELECT u.id AS user_id, u.username, u.display_name, m.role
           FROM org_members m JOIN users u ON u.id = m.user_id
          WHERE m.org_id = ? ORDER BY m.role DESC, u.username",
    )
    .bind(org_id)
    .fetch_all(pool)
    .await
}

async fn other_owners(pool: &SqlitePool, org_id: &str, user_id: &str) -> Result<i64, sqlx::Error> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM org_members WHERE org_id = ? AND role = 'owner' AND user_id != ?",
    )
    .bind(org_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Changes a member's role. An organisation always keeps one owner.
pub async fn set_member_role(pool: &SqlitePool, org_id: &str, user_id: &str, role: OrgRole) -> Result<(), OrgError> {
    if role != OrgRole::Owner && other_owners(pool, org_id, user_id).await? == 0 {
        return Err(OrgError::LastOwner);
    }
    sqlx::query("UPDATE org_members SET role = ? WHERE org_id = ? AND user_id = ?")
        .bind(role.as_str())
        .bind(org_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Removes a member from the organisation and its teams. An organisation always keeps one
/// owner.
pub async fn remove_member(pool: &SqlitePool, org_id: &str, user_id: &str) -> Result<(), OrgError> {
    if other_owners(pool, org_id, user_id).await? == 0 {
        return Err(OrgError::LastOwner);
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM team_members WHERE user_id = ? AND team_id IN (SELECT id FROM teams WHERE org_id = ?)",
    )
    .bind(user_id)
    .bind(org_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM org_members WHERE org_id = ? AND user_id = ?")
        .bind(org_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn update(
    pool: &SqlitePool,
    org_id: &str,
    display_name: &str,
    base_preset: Option<Preset>,
    members_can_create_repos: bool,
) -> Result<(), OrgError> {
    let display_name = display_name.trim();
    if display_name.is_empty() || display_name.chars().count() > 100 {
        return Err(OrgError::InvalidDisplayName);
    }
    if base_preset == Some(Preset::Owner) {
        return Err(OrgError::OwnerBase);
    }
    sqlx::query(
        "UPDATE orgs SET display_name = ?, base_preset = ?, members_can_create_repos = ? WHERE id = ?",
    )
    .bind(display_name)
    .bind(base_preset.map(Preset::as_str))
    .bind(members_can_create_repos)
    .bind(org_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn teams(pool: &SqlitePool, org_id: &str) -> Result<Vec<Team>, sqlx::Error> {
    sqlx::query_as(
        "SELECT t.id, t.name, (SELECT count(*) FROM team_members m WHERE m.team_id = t.id) AS members
           FROM teams t WHERE t.org_id = ? ORDER BY t.name",
    )
    .bind(org_id)
    .fetch_all(pool)
    .await
}

pub async fn find_team(pool: &SqlitePool, org_id: &str, name: &str) -> Result<Option<Team>, sqlx::Error> {
    sqlx::query_as(
        "SELECT t.id, t.name, (SELECT count(*) FROM team_members m WHERE m.team_id = t.id) AS members
           FROM teams t WHERE t.org_id = ? AND t.name = ?",
    )
    .bind(org_id)
    .bind(name)
    .fetch_optional(pool)
    .await
}

pub async fn team_members(pool: &SqlitePool, team_id: &str) -> Result<Vec<Member>, sqlx::Error> {
    sqlx::query_as(
        "SELECT u.id AS user_id, u.username, u.display_name, '' AS role
           FROM team_members m JOIN users u ON u.id = m.user_id
          WHERE m.team_id = ? ORDER BY u.username",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await
}

pub async fn remove_team_member(pool: &SqlitePool, team_id: &str, user_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM team_members WHERE team_id = ? AND user_id = ?")
        .bind(team_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deletes a team and its grants.
pub async fn delete_team(pool: &SqlitePool, team_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM grants WHERE subject_kind = 'team' AND subject_id = ?")
        .bind(team_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM teams WHERE id = ?").bind(team_id).execute(&mut *tx).await?;
    tx.commit().await
}

/// Every grant on a repository, users first.
pub async fn grants(pool: &SqlitePool, repo_id: &str) -> Result<Vec<GrantRow>, sqlx::Error> {
    let rows: Vec<(String, String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT g.subject_kind, g.subject_id, coalesce(u.username, t.name, '?'), g.preset, g.extra_actions
           FROM grants g
           LEFT JOIN users u ON g.subject_kind = 'user' AND u.id = g.subject_id
           LEFT JOIN teams t ON g.subject_kind = 'team' AND t.id = g.subject_id
          WHERE g.repo_id = ?
          ORDER BY g.subject_kind DESC, 3",
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(kind, id, label, preset, extra)| GrantRow {
            subject: if kind == "team" {
                GrantSubject::Team { id, name: label }
            } else {
                GrantSubject::User { id, username: label }
            },
            preset: preset.as_deref().and_then(Preset::parse),
            extra: ActionSet::parse_lenient(&extra),
        })
        .collect())
}

/// Who a grant is for.
#[derive(Clone, Copy, Debug)]
pub enum Subject<'a> {
    User(&'a str),
    Team(&'a str),
}

/// Creates an organisation named `name` with `creator_id` as its first owner. Returns the
/// organisation ID.
pub async fn create(
    pool: &SqlitePool,
    name: &str,
    display_name: &str,
    creator_id: &str,
) -> Result<String, OrgError> {
    names::check_namespace(name)?;
    let id = uuid::Uuid::new_v4().to_string();
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO orgs (id, display_name, created_at) VALUES (?, ?, ?)")
        .bind(&id)
        .bind(display_name)
        .bind(forge_store::now())
        .execute(&mut *tx)
        .await?;
    let named = sqlx::query("INSERT INTO namespaces (name, kind, org_id) VALUES (?, 'org', ?)")
        .bind(name)
        .bind(&id)
        .execute(&mut *tx)
        .await;
    match named {
        Ok(_) => {}
        Err(error) if forge_store::is_unique_violation(&error) => {
            return Err(OrgError::NameTaken(name.to_owned()));
        }
        Err(error) => return Err(error.into()),
    }
    sqlx::query("INSERT INTO org_members (org_id, user_id, role) VALUES (?, ?, 'owner')")
        .bind(&id)
        .bind(creator_id)
        .execute(&mut *tx)
        .await?;
    forge_store::audit(&mut *tx, Some(creator_id), "org.create", name, &id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Adds `user_id` to the organisation, or changes their role if already a member.
pub async fn add_member(
    pool: &SqlitePool,
    org_id: &str,
    user_id: &str,
    role: OrgRole,
) -> Result<(), OrgError> {
    sqlx::query(
        "INSERT INTO org_members (org_id, user_id, role) VALUES (?, ?, ?)
         ON CONFLICT (org_id, user_id) DO UPDATE SET role = excluded.role",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(role.as_str())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_base_preset(
    pool: &SqlitePool,
    org_id: &str,
    preset: Option<Preset>,
) -> Result<(), OrgError> {
    if preset == Some(Preset::Owner) {
        // Owner on every repository would let every member delete them.
        return Err(OrgError::OwnerBase);
    }
    sqlx::query("UPDATE orgs SET base_preset = ? WHERE id = ?")
        .bind(preset.map(Preset::as_str))
        .bind(org_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn create_team(pool: &SqlitePool, org_id: &str, name: &str) -> Result<String, OrgError> {
    names::check_namespace(name)?;
    let id = uuid::Uuid::new_v4().to_string();
    let created = sqlx::query("INSERT INTO teams (id, org_id, name) VALUES (?, ?, ?)")
        .bind(&id)
        .bind(org_id)
        .bind(name)
        .execute(pool)
        .await;
    match created {
        Ok(_) => Ok(id),
        Err(error) if forge_store::is_unique_violation(&error) => {
            Err(OrgError::NameTaken(name.to_owned()))
        }
        Err(error) => Err(error.into()),
    }
}

pub async fn add_team_member(pool: &SqlitePool, team_id: &str, user_id: &str) -> Result<(), OrgError> {
    let member: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM teams t JOIN org_members m ON m.org_id = t.org_id WHERE t.id = ? AND m.user_id = ?",
    )
    .bind(team_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    if member.is_none() {
        return Err(OrgError::NotAMember);
    }
    sqlx::query("INSERT OR IGNORE INTO team_members (team_id, user_id) VALUES (?, ?)")
        .bind(team_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Sets a subject's grant on a repository, replacing any earlier one. A grant with no preset
/// and no extra actions removes it.
pub async fn set_grant(
    pool: &SqlitePool,
    repo_id: &str,
    subject: Subject<'_>,
    preset: Option<Preset>,
    extra: ActionSet,
) -> Result<(), OrgError> {
    let (kind, subject_id) = match subject {
        Subject::User(id) => ("user", id),
        Subject::Team(id) => ("team", id),
    };
    if let Subject::Team(team_id) = subject {
        let same_org: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM teams t
               JOIN namespaces n ON n.org_id = t.org_id
               JOIN repos r ON r.namespace = n.name
              WHERE t.id = ? AND r.id = ?",
        )
        .bind(team_id)
        .bind(repo_id)
        .fetch_optional(pool)
        .await?;
        if same_org.is_none() {
            return Err(OrgError::TeamOutsideOrg);
        }
    }
    if preset.is_none() && extra.is_empty() {
        sqlx::query("DELETE FROM grants WHERE repo_id = ? AND subject_kind = ? AND subject_id = ?")
            .bind(repo_id)
            .bind(kind)
            .bind(subject_id)
            .execute(pool)
            .await?;
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO grants (repo_id, subject_kind, subject_id, preset, extra_actions)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (repo_id, subject_kind, subject_id)
         DO UPDATE SET preset = excluded.preset, extra_actions = excluded.extra_actions",
    )
    .bind(repo_id)
    .bind(kind)
    .bind(subject_id)
    .bind(preset.map(Preset::as_str))
    .bind(extra.to_stored())
    .execute(pool)
    .await?;
    Ok(())
}
