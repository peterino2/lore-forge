//! Repositories as the registry sees them: registering, unregistering and listing.
//!
//! `loreserver` calls these through `lore.user.v1.RepositoryRegistryService` before it
//! creates or deletes a repository, so they are where namespaces are enforced.

use forge_store::SqlitePool;
use forge_store::sqlx;

use crate::Action;
use crate::ActionSet;
use crate::names;
use crate::names::NameError;

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error(transparent)]
    InvalidName(#[from] NameError),
    #[error("repository IDs are 16 bytes")]
    InvalidId,
    #[error("no user or organisation is named '{0}'")]
    NamespaceNotFound(String),
    #[error("you may not do this in '{0}'")]
    PermissionDenied(String),
    #[error("the repository ID or name is already registered")]
    AlreadyExists,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Repo {
    pub id: String,
    pub namespace: String,
    pub name: String,
}

impl Repo {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
}

/// A Lore repository ID in the form lore-forge stores and tokens carry: 32 lowercase hex
/// digits. `None` unless `bytes` is exactly 16 bytes.
pub fn id_from_bytes(bytes: &[u8]) -> Option<String> {
    (bytes.len() == 16).then(|| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether `id` is a stored-form repository ID.
pub fn is_valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(sqlx::FromRow)]
struct NamespaceRow {
    name: String,
    kind: String,
    user_id: Option<String>,
    org_id: Option<String>,
}

/// Whether `user_id` may create repositories in `namespace`.
async fn may_create_in(
    pool: &SqlitePool,
    user_id: &str,
    namespace: &NamespaceRow,
) -> Result<bool, sqlx::Error> {
    match namespace.kind.as_str() {
        "user" => Ok(namespace.user_id.as_deref() == Some(user_id)),
        "org" => {
            let row: Option<(String, bool)> = sqlx::query_as(
                "SELECT m.role, o.members_can_create_repos
                   FROM org_members m JOIN orgs o ON o.id = m.org_id
                  WHERE m.org_id = ? AND m.user_id = ?",
            )
            .bind(&namespace.org_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(matches!(row, Some((role, members_may)) if role == "owner" || members_may))
        }
        _ => Ok(false),
    }
}

/// Registers the repository `loreserver` is about to create. Registering the same ID under
/// the same name again succeeds, so a retried create does too.
pub async fn register(
    pool: &SqlitePool,
    user_id: &str,
    id: &[u8],
    full_name: &str,
) -> Result<Repo, RegistryError> {
    let id = id_from_bytes(id).ok_or(RegistryError::InvalidId)?;
    let (owner, name) = names::split_repository_name(full_name)?;
    let namespace: NamespaceRow =
        sqlx::query_as("SELECT name, kind, user_id, org_id FROM namespaces WHERE name = ?")
            .bind(owner)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| RegistryError::NamespaceNotFound(owner.to_owned()))?;
    if !may_create_in(pool, user_id, &namespace).await? {
        return Err(RegistryError::PermissionDenied(namespace.name));
    }
    let existing: Option<Repo> =
        sqlx::query_as("SELECT id, namespace, name FROM repos WHERE id = ?")
            .bind(&id)
            .fetch_optional(pool)
            .await?;
    if let Some(existing) = existing {
        let same = existing.namespace.eq_ignore_ascii_case(&namespace.name)
            && existing.name.eq_ignore_ascii_case(name);
        return if same { Ok(existing) } else { Err(RegistryError::AlreadyExists) };
    }
    let repo = Repo { id, namespace: namespace.name, name: name.to_owned() };
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO repos (id, namespace, name, created_by, created_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&repo.id)
    .bind(&repo.namespace)
    .bind(&repo.name)
    .bind(user_id)
    .bind(forge_store::now())
    .execute(&mut *tx)
    .await;
    match inserted {
        Ok(_) => {}
        Err(error) if forge_store::is_unique_violation(&error) => {
            return Err(RegistryError::AlreadyExists);
        }
        Err(error) => return Err(error.into()),
    }
    forge_store::audit(&mut *tx, Some(user_id), "repo.create", &repo.full_name(), &repo.id).await?;
    tx.commit().await?;
    Ok(repo)
}

/// Unregisters a repository `loreserver` is about to delete. Only an Owner may. A
/// repository that is not registered unregisters successfully.
pub async fn unregister(pool: &SqlitePool, user_id: &str, id: &[u8]) -> Result<(), RegistryError> {
    let id = id_from_bytes(id).ok_or(RegistryError::InvalidId)?;
    let Some(repo) = get(pool, &id).await? else {
        return Ok(());
    };
    if !crate::resolve(pool, user_id, &id).await?.contains(Action::Owner) {
        return Err(RegistryError::PermissionDenied(repo.full_name()));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM repos WHERE id = ?").bind(&id).execute(&mut *tx).await?;
    forge_store::audit(&mut *tx, Some(user_id), "repo.delete", &repo.full_name(), &id).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn get(pool: &SqlitePool, id: &str) -> Result<Option<Repo>, sqlx::Error> {
    sqlx::query_as("SELECT id, namespace, name FROM repos WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn find_by_name(
    pool: &SqlitePool,
    namespace: &str,
    name: &str,
) -> Result<Option<Repo>, sqlx::Error> {
    sqlx::query_as("SELECT id, namespace, name FROM repos WHERE namespace = ? AND name = ?")
        .bind(namespace)
        .bind(name)
        .fetch_optional(pool)
        .await
}

/// Every repository `user_id` holds any action on, with those actions, ordered by name.
pub async fn list_for_user(
    pool: &SqlitePool,
    user_id: &str,
) -> Result<Vec<(Repo, ActionSet)>, sqlx::Error> {
    let candidates: Vec<Repo> = sqlx::query_as(
        "SELECT r.id, r.namespace, r.name FROM repos r WHERE r.id IN (
             SELECT r.id FROM repos r JOIN namespaces n ON n.name = r.namespace
              WHERE n.kind = 'user' AND n.user_id = ?1
             UNION
             SELECT r.id FROM repos r
               JOIN namespaces n ON n.name = r.namespace
               JOIN orgs o ON o.id = n.org_id
               JOIN org_members m ON m.org_id = o.id AND m.user_id = ?1
              WHERE m.role = 'owner' OR o.base_preset IS NOT NULL
             UNION
             SELECT g.repo_id FROM grants g
               JOIN team_members t ON g.subject_kind = 'team' AND g.subject_id = t.team_id
              WHERE t.user_id = ?1
             UNION
             SELECT g.repo_id FROM grants g WHERE g.subject_kind = 'user' AND g.subject_id = ?1
         ) ORDER BY r.namespace, r.name",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut listed = Vec::with_capacity(candidates.len());
    for repo in candidates {
        let actions = crate::resolve(pool, user_id, &repo.id).await?;
        if !actions.is_empty() {
            listed.push((repo, actions));
        }
    }
    Ok(listed)
}

/// The repositories of one namespace that `viewer_id` holds any action on, with those actions.
pub async fn list_in_namespace(
    pool: &SqlitePool,
    namespace: &str,
    viewer_id: &str,
) -> Result<Vec<(Repo, ActionSet)>, sqlx::Error> {
    let repos: Vec<Repo> =
        sqlx::query_as("SELECT id, namespace, name FROM repos WHERE namespace = ? ORDER BY name")
            .bind(namespace)
            .fetch_all(pool)
            .await?;
    let mut listed = Vec::with_capacity(repos.len());
    for repo in repos {
        let actions = crate::resolve(pool, viewer_id, &repo.id).await?;
        if !actions.is_empty() {
            listed.push((repo, actions));
        }
    }
    Ok(listed)
}

/// Every registered repository, for instance admins.
pub async fn list_all(pool: &SqlitePool) -> Result<Vec<Repo>, sqlx::Error> {
    sqlx::query_as("SELECT id, namespace, name FROM repos ORDER BY namespace, name").fetch_all(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::orgs;
    use crate::Preset;

    fn id(n: u8) -> Vec<u8> {
        vec![n; 16]
    }

    #[tokio::test]
    async fn personal_namespace_is_owned_by_its_user_only() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let alice = fixtures::user(pool, "alice").await;
        let bob = fixtures::user(pool, "bob").await;

        let repo = register(pool, &alice, &id(1), "alice/game").await.unwrap();
        assert_eq!(repo.full_name(), "alice/game");
        assert_eq!(crate::resolve(pool, &alice, &repo.id).await.unwrap(), Preset::Owner.actions());
        assert!(crate::resolve(pool, &bob, &repo.id).await.unwrap().is_empty());

        assert!(matches!(
            register(pool, &bob, &id(2), "alice/other").await,
            Err(RegistryError::PermissionDenied(_))
        ));
        assert!(matches!(
            unregister(pool, &bob, &id(1)).await,
            Err(RegistryError::PermissionDenied(_))
        ));
    }

    #[tokio::test]
    async fn register_is_idempotent_but_rejects_conflicts() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let alice = fixtures::user(pool, "alice").await;
        register(pool, &alice, &id(1), "alice/game").await.unwrap();
        register(pool, &alice, &id(1), "alice/game").await.unwrap();
        assert!(matches!(
            register(pool, &alice, &id(1), "alice/renamed").await,
            Err(RegistryError::AlreadyExists)
        ));
        assert!(matches!(
            register(pool, &alice, &id(2), "alice/GAME").await,
            Err(RegistryError::AlreadyExists)
        ));
        assert!(matches!(
            register(pool, &alice, &id(3), "nobody/game").await,
            Err(RegistryError::NamespaceNotFound(_))
        ));
        assert!(matches!(
            register(pool, &alice, &id(3), "game").await,
            Err(RegistryError::InvalidName(_))
        ));
        assert!(matches!(
            register(pool, &alice, &[1, 2], "alice/x").await,
            Err(RegistryError::InvalidId)
        ));
    }

    #[tokio::test]
    async fn unregister_removes_and_tolerates_unknown() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let alice = fixtures::user(pool, "alice").await;
        register(pool, &alice, &id(1), "alice/game").await.unwrap();
        unregister(pool, &alice, &id(1)).await.unwrap();
        assert!(get(pool, &fixtures::repo_id(1)).await.unwrap().is_none());
        unregister(pool, &alice, &id(1)).await.unwrap();
    }

    #[tokio::test]
    async fn organisation_access_combines_sources() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let owner = fixtures::user(pool, "owner").await;
        let member = fixtures::user(pool, "member").await;
        let outsider = fixtures::user(pool, "outsider").await;
        let org = orgs::create(pool, "studio", "Studio", &owner).await.unwrap();
        orgs::add_member(pool, &org, &member, orgs::OrgRole::Member).await.unwrap();

        // Members may not create repositories by default; owners may.
        assert!(matches!(
            register(pool, &member, &id(1), "studio/game").await,
            Err(RegistryError::PermissionDenied(_))
        ));
        let repo = register(pool, &owner, &id(1), "studio/game").await.unwrap();
        assert_eq!(crate::resolve(pool, &owner, &repo.id).await.unwrap(), Preset::Owner.actions());
        assert!(crate::resolve(pool, &member, &repo.id).await.unwrap().is_empty());
        assert!(list_for_user(pool, &member).await.unwrap().is_empty());

        // Base permission.
        orgs::set_base_preset(pool, &org, Some(Preset::Reader)).await.unwrap();
        assert_eq!(crate::resolve(pool, &member, &repo.id).await.unwrap(), Preset::Reader.actions());

        // Team grant adds on top.
        let team = orgs::create_team(pool, &org, "artists").await.unwrap();
        orgs::add_team_member(pool, &team, &member).await.unwrap();
        orgs::set_grant(pool, &repo.id, orgs::Subject::Team(&team), Some(Preset::Writer), ActionSet::EMPTY)
            .await
            .unwrap();
        assert_eq!(crate::resolve(pool, &member, &repo.id).await.unwrap(), Preset::Writer.actions());

        // Direct grant with an extra action.
        orgs::set_grant(
            pool,
            &repo.id,
            orgs::Subject::User(&outsider),
            Some(Preset::Reader),
            ActionSet::of(&[Action::Presign]),
        )
        .await
        .unwrap();
        let outsider_actions = crate::resolve(pool, &outsider, &repo.id).await.unwrap();
        assert_eq!(outsider_actions.names(), ["read", "presign"]);
        let listed = list_for_user(pool, &outsider).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.full_name(), "studio/game");

        // Only the owner may delete.
        assert!(unregister(pool, &member, &id(1)).await.is_err());
        unregister(pool, &owner, &id(1)).await.unwrap();
    }

    #[tokio::test]
    async fn team_grants_stay_inside_their_organisation() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        let alice = fixtures::user(pool, "alice").await;
        let org = orgs::create(pool, "studio", "Studio", &alice).await.unwrap();
        let team = orgs::create_team(pool, &org, "artists").await.unwrap();
        let personal = register(pool, &alice, &id(9), "alice/own").await.unwrap();
        assert!(
            orgs::set_grant(pool, &personal.id, orgs::Subject::Team(&team), Some(Preset::Reader), ActionSet::EMPTY)
                .await
                .is_err()
        );
    }
}
