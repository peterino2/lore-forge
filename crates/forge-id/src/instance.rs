//! Instance settings the owner controls: who may sign up and who may create organisations.

use forge_store::SqlitePool;
use forge_store::sqlx;

const SIGNUP: &str = "signup.mode";
const ORG_CREATION: &str = "orgs.create";

/// Who may create an account without an admin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignupMode {
    /// Only admins create accounts.
    Closed,
    /// Anyone with a valid invite key.
    Invite,
    /// Anyone.
    Open,
}

impl SignupMode {
    pub const ALL: [SignupMode; 3] = [SignupMode::Closed, SignupMode::Invite, SignupMode::Open];

    pub fn as_str(self) -> &'static str {
        match self {
            SignupMode::Closed => "closed",
            SignupMode::Invite => "invite",
            SignupMode::Open => "open",
        }
    }

    pub fn parse(text: &str) -> Option<SignupMode> {
        SignupMode::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// Who may create organisations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrgCreation {
    Admins,
    Everyone,
}

impl OrgCreation {
    pub const ALL: [OrgCreation; 2] = [OrgCreation::Admins, OrgCreation::Everyone];

    pub fn as_str(self) -> &'static str {
        match self {
            OrgCreation::Admins => "admins",
            OrgCreation::Everyone => "everyone",
        }
    }

    pub fn parse(text: &str) -> Option<OrgCreation> {
        OrgCreation::ALL.into_iter().find(|policy| policy.as_str() == text)
    }
}

pub async fn signup_mode(pool: &SqlitePool) -> Result<SignupMode, sqlx::Error> {
    let stored = forge_store::setting(pool, SIGNUP).await?;
    Ok(stored.as_deref().and_then(SignupMode::parse).unwrap_or(SignupMode::Closed))
}

pub async fn org_creation(pool: &SqlitePool) -> Result<OrgCreation, sqlx::Error> {
    let stored = forge_store::setting(pool, ORG_CREATION).await?;
    Ok(stored.as_deref().and_then(OrgCreation::parse).unwrap_or(OrgCreation::Admins))
}

pub async fn set(
    pool: &SqlitePool,
    signup: SignupMode,
    orgs: OrgCreation,
    actor_id: &str,
) -> Result<(), sqlx::Error> {
    forge_store::set_setting(pool, SIGNUP, signup.as_str()).await?;
    forge_store::set_setting(pool, ORG_CREATION, orgs.as_str()).await?;
    let detail = format!("signup={} orgs={}", signup.as_str(), orgs.as_str());
    forge_store::audit(pool, Some(actor_id), "instance.settings", "", &detail).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn defaults_and_round_trip() {
        let store = forge_store::testing::store().await;
        let pool = store.pool();
        assert_eq!(signup_mode(pool).await.unwrap(), SignupMode::Closed);
        assert_eq!(org_creation(pool).await.unwrap(), OrgCreation::Admins);
        set(pool, SignupMode::Invite, OrgCreation::Everyone, "x").await.unwrap();
        assert_eq!(signup_mode(pool).await.unwrap(), SignupMode::Invite);
        assert_eq!(org_creation(pool).await.unwrap(), OrgCreation::Everyone);
    }
}
