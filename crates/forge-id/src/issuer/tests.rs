use std::sync::Arc;

use forge_store::sqlx;

use super::*;
use crate::crypto::SecretKey;
use crate::users;
use crate::users::InstanceRole;
use crate::users::NewUser;

pub(crate) struct Fixture {
    pub issuer: Issuer,
    pub alice: User,
    pub _store: forge_store::testing::TestStore,
}

pub(crate) async fn fixture() -> Fixture {
    let store = forge_store::testing::store().await;
    let pool = store.pool().clone();
    let secret = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
    let keys = Arc::new(Keys::load_or_create(pool.clone(), secret).await.unwrap());
    let config = IssuerConfig::new(
        &"https://forge.example.com/".parse().unwrap(),
        &"https://lore.example.com".parse().unwrap(),
        "lore-cli",
    );
    let alice = users::create(
        &pool,
        NewUser { username: "alice", display_name: "Alice", password: None, role: InstanceRole::Owner },
    )
    .await
    .unwrap();
    Fixture { issuer: Issuer::new(pool, keys, config), alice, _store: store }
}

fn form(pairs: &[(&str, &str)]) -> Form {
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
    Form::parse(body.as_bytes())
}

impl Fixture {
    /// Runs a device login for alice through to its tokens.
    pub(crate) async fn login(&self) -> serde_json::Value {
        let auth = self
            .issuer
            .device_authorize(Some("lore-cli"), Some("openid offline_access"), "lore/test")
            .await
            .unwrap();
        assert!(self.issuer.decide_device_request(&auth.user_code, &self.alice.id, true).await.unwrap());
        self.issuer
            .token(&form(&[
                ("grant_type", DEVICE_CODE),
                ("device_code", &auth.device_code),
                ("client_id", "lore-cli"),
            ]), None)
            .await
            .unwrap()
    }

    async fn exchange(&self, token: &str, resources: &[&str]) -> Result<serde_json::Value, OAuthError> {
        let mut pairs = vec![
            ("grant_type", TOKEN_EXCHANGE),
            ("client_id", "lore-cli"),
            ("subject_token", token),
            ("subject_token_type", ACCESS_TOKEN_TYPE),
            ("requested_token_type", ACCESS_TOKEN_TYPE),
        ];
        pairs.extend(resources.iter().map(|resource| ("resource", *resource)));
        self.issuer.token(&form(&pairs), None).await
    }

    async fn refresh(&self, refresh_token: &str) -> Result<serde_json::Value, OAuthError> {
        self.issuer
            .token(&form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
                ("client_id", "lore-cli"),
            ]), None)
            .await
    }

    fn pool(&self) -> &forge_store::SqlitePool {
        &self.issuer.pool
    }
}

fn resource(id: &str) -> String {
    format!("https://lore.example.com/partitions/{id}")
}

#[test]
fn config_derives_urls_and_domains() {
    let config = IssuerConfig::new(
        &"https://forge.example.com/".parse().unwrap(),
        &"https://lore.example.com:8443/".parse().unwrap(),
        "lore-cli",
    );
    assert_eq!(config.issuer, "https://forge.example.com");
    assert_eq!(config.lore_url, "https://lore.example.com:8443");
    assert_eq!(config.root_domains, ["lore.example.com", "forge.example.com"]);
    assert_eq!(config.resource_template(), "https://lore.example.com:8443/partitions/{id}");
}

#[tokio::test]
async fn device_login_issues_a_login_token_lore_accepts() {
    let fx = fixture().await;
    let tokens = fx.login().await;
    assert_eq!(tokens["token_type"], "Bearer");
    assert!(tokens["refresh_token"].as_str().is_some());
    let claims = fx.issuer.verify_live(tokens["access_token"].as_str().unwrap()).await.unwrap();
    assert_eq!(claims.sub, fx.alice.id);
    assert_eq!(claims.identity, fx.alice.id);
    assert_eq!(claims.aud, ["https://lore.example.com"]);
    assert_eq!(claims.root_domains, ["lore.example.com", "forge.example.com"]);
    assert_eq!(claims.preferred_username.as_deref(), Some("alice"));
    assert!(!claims.is_scoped());
}

#[tokio::test]
async fn device_polling_follows_rfc_8628() {
    let fx = fixture().await;
    let auth = fx.issuer.device_authorize(Some("lore-cli"), None, "").await.unwrap();
    assert!(auth.verification_uri_complete.starts_with("https://forge.example.com/device?user_code="));
    let grant = form(&[
        ("grant_type", DEVICE_CODE),
        ("device_code", &auth.device_code),
        ("client_id", "lore-cli"),
    ]);
    let poll = || fx.issuer.token(&grant, None);
    assert_eq!(poll().await.unwrap_err().error, "authorization_pending");
    assert_eq!(poll().await.unwrap_err().error, "slow_down");

    assert!(fx.issuer.pending_device_request(&auth.user_code).await.unwrap().is_some());
    fx.issuer.decide_device_request(&auth.user_code, &fx.alice.id, false).await.unwrap();
    assert_eq!(poll().await.unwrap_err().error, "access_denied");

    let unknown = fx
        .issuer
        .token(&form(&[("grant_type", DEVICE_CODE), ("device_code", "nope"), ("client_id", "lore-cli")]), None)
        .await;
    assert_eq!(unknown.unwrap_err().error, "invalid_grant");
}

#[tokio::test]
async fn device_codes_are_single_use_and_expire() {
    let fx = fixture().await;
    let auth = fx.issuer.device_authorize(Some("lore-cli"), None, "").await.unwrap();
    fx.issuer.decide_device_request(&auth.user_code, &fx.alice.id, true).await.unwrap();
    let grant = form(&[("grant_type", DEVICE_CODE), ("device_code", &auth.device_code), ("client_id", "lore-cli")]);
    fx.issuer.token(&grant, None).await.unwrap();
    assert_eq!(fx.issuer.token(&grant, None).await.unwrap_err().error, "invalid_grant");

    let late = fx.issuer.device_authorize(Some("lore-cli"), None, "").await.unwrap();
    sqlx::query("UPDATE device_codes SET expires_at = 0 WHERE user_code = ?")
        .bind(&late.user_code)
        .execute(fx.pool())
        .await
        .unwrap();
    assert!(!fx.issuer.decide_device_request(&late.user_code, &fx.alice.id, true).await.unwrap());
    let poll = form(&[("grant_type", DEVICE_CODE), ("device_code", &late.device_code), ("client_id", "lore-cli")]);
    assert_eq!(fx.issuer.token(&poll, None).await.unwrap_err().error, "expired_token");
}

#[tokio::test]
async fn device_authorization_requires_the_lore_client() {
    let fx = fixture().await;
    assert_eq!(fx.issuer.device_authorize(Some("other"), None, "").await.unwrap_err().error, "invalid_client");
}

#[tokio::test]
async fn refresh_rotates_and_detects_reuse() {
    let fx = fixture().await;
    let first = fx.login().await;
    let first_refresh = first["refresh_token"].as_str().unwrap();

    let second = fx.refresh(first_refresh).await.unwrap();
    let second_refresh = second["refresh_token"].as_str().unwrap();
    assert_ne!(first_refresh, second_refresh);
    fx.issuer.verify_live(second["access_token"].as_str().unwrap()).await.unwrap();

    // Within the grace period the old token still works (a lost response is retried).
    let third = fx.refresh(first_refresh).await.unwrap();

    // Past it, reusing a rotated-out token ends the whole login.
    sqlx::query("UPDATE refresh_tokens SET superseded_at = superseded_at - 3600 WHERE superseded_at IS NOT NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    assert_eq!(fx.refresh(second_refresh).await.unwrap_err().error, "invalid_grant");
    assert_eq!(fx.refresh(third["refresh_token"].as_str().unwrap()).await.unwrap_err().error, "invalid_grant");
    assert!(fx.issuer.verify_live(third["access_token"].as_str().unwrap()).await.is_err());
}

#[tokio::test]
async fn exchange_scopes_a_token_to_one_repository() {
    let fx = fixture().await;
    let repo = forge_access::repos::register(fx.pool(), &fx.alice.id, &[7; 16], "alice/game").await.unwrap();
    let login = fx.login().await;
    let login_token = login["access_token"].as_str().unwrap();

    let scoped = fx.exchange(login_token, &[&resource(&repo.id)]).await.unwrap();
    assert_eq!(scoped["issued_token_type"], ACCESS_TOKEN_TYPE);
    assert!(scoped["expires_in"].as_i64().unwrap() <= 300);
    let claims = fx.issuer.verify_token(scoped["access_token"].as_str().unwrap()).unwrap();
    assert_eq!(claims.identity, fx.alice.id);
    let grants = claims.resources.unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].resource_id, format!("urc-{}", repo.id));
    assert_eq!(grants[0].permission, ["read", "write", "owner"]);

    // A scoped token cannot be exchanged again.
    let again = fx.exchange(scoped["access_token"].as_str().unwrap(), &[&resource(&repo.id)]).await;
    assert_eq!(again.unwrap_err().error, "invalid_grant");
}

#[tokio::test]
async fn exchange_refuses_what_it_should() {
    let fx = fixture().await;
    let bob = users::create(
        fx.pool(),
        NewUser { username: "bob", display_name: "Bob", password: None, role: InstanceRole::Member },
    )
    .await
    .unwrap();
    let repo = forge_access::repos::register(fx.pool(), &bob.id, &[8; 16], "bob/secret").await.unwrap();
    let login = fx.login().await;
    let token = login["access_token"].as_str().unwrap();

    let error = |result: Result<serde_json::Value, OAuthError>| result.unwrap_err().error;
    assert_eq!(error(fx.exchange(token, &[&resource(&repo.id)]).await), "invalid_target");
    assert_eq!(error(fx.exchange(token, &[]).await), "invalid_target");
    assert_eq!(error(fx.exchange(token, &[&resource("zz")]).await), "invalid_target");
    assert_eq!(
        error(fx.exchange(token, &[&format!("https://elsewhere/partitions/{}", repo.id)]).await),
        "invalid_target"
    );
    assert_eq!(error(fx.exchange(token, &[&resource(&repo.id), &resource(&repo.id)]).await), "invalid_target");
    assert_eq!(error(fx.exchange("not.a.token", &[&resource(&repo.id)]).await), "invalid_grant");
}

#[tokio::test]
async fn revocation_and_disabling_stop_new_tokens() {
    let fx = fixture().await;
    let repo = forge_access::repos::register(fx.pool(), &fx.alice.id, &[9; 16], "alice/game").await.unwrap();

    let login = fx.login().await;
    let token = login["access_token"].as_str().unwrap().to_owned();
    fx.issuer
        .revoke(&form(&[
            ("token", login["refresh_token"].as_str().unwrap()),
            ("token_type_hint", "refresh_token"),
            ("client_id", "lore-cli"),
        ]))
        .await
        .unwrap();
    assert_eq!(fx.exchange(&token, &[&resource(&repo.id)]).await.unwrap_err().error, "invalid_grant");
    assert_eq!(
        fx.refresh(login["refresh_token"].as_str().unwrap()).await.unwrap_err().error,
        "invalid_grant"
    );
    // Unknown tokens revoke successfully.
    fx.issuer.revoke(&form(&[("token", "unknown"), ("client_id", "lore-cli")])).await.unwrap();

    let other = fx.login().await;
    sqlx::query("UPDATE users SET disabled = 1 WHERE id = ?").bind(&fx.alice.id).execute(fx.pool()).await.unwrap();
    let other_token = other["access_token"].as_str().unwrap();
    assert_eq!(fx.exchange(other_token, &[&resource(&repo.id)]).await.unwrap_err().error, "invalid_grant");
}

#[tokio::test]
async fn tokens_for_another_audience_or_issuer_do_not_verify() {
    let fx = fixture().await;
    let login = fx.login().await;
    let token = login["access_token"].as_str().unwrap();
    let mut claims = fx.issuer.verify_token(token).unwrap();
    claims.aud = vec!["https://other.example.com".into()];
    let foreign = fx.issuer.keys.sign(&claims);
    assert_eq!(fx.issuer.verify_token(&foreign).unwrap_err(), VerifyError::Audience);
    claims.aud = vec!["https://lore.example.com".into()];
    claims.exp = 1;
    assert_eq!(fx.issuer.verify_token(&fx.issuer.keys.sign(&claims)).unwrap_err(), VerifyError::Expired);
}

#[tokio::test]
async fn repeated_parameters_are_invalid() {
    let fx = fixture().await;
    let result = fx
        .issuer
        .token(&form(&[("grant_type", "refresh_token"), ("grant_type", "refresh_token")]), None)
        .await;
    assert_eq!(result.unwrap_err().error, "invalid_request");
}

#[tokio::test]
async fn an_api_token_logs_the_cli_in_until_revoked() {
    use crate::api_tokens;
    let fx = fixture().await;
    let repo = forge_access::repos::register(fx.pool(), &fx.alice.id, &[8; 16], "alice/ci").await.unwrap();
    let new = api_tokens::create(fx.pool(), &fx.alice.id, "ci", &[api_tokens::Scope::Lore], None, &fx.alice.id)
        .await
        .unwrap();
    // `lore auth login --token-type api-key` sends the type verbatim; the URN works too.
    for token_type in ["api-key", API_KEY_TOKEN_TYPE] {
        let login = fx
            .issuer
            .token(&form(&[
                ("grant_type", TOKEN_EXCHANGE),
                ("client_id", "lore-cli"),
                ("subject_token", &new.secret),
                ("subject_token_type", token_type),
                ("requested_token_type", ACCESS_TOKEN_TYPE),
            ]), None)
            .await
            .unwrap();
        assert!(login["refresh_token"].is_string());
        let access = login["access_token"].as_str().unwrap();
        fx.exchange(access, &[&resource(&repo.id)]).await.unwrap();
    }
    let wrong = form(&[
        ("grant_type", TOKEN_EXCHANGE),
        ("client_id", "lore-cli"),
        ("subject_token", "lf_wrong"),
        ("subject_token_type", "api-key"),
    ]);
    assert_eq!(fx.issuer.token(&wrong, None).await.unwrap_err().error, "invalid_grant");

    let login = fx
        .issuer
        .token(&form(&[
            ("grant_type", TOKEN_EXCHANGE),
            ("client_id", "lore-cli"),
            ("subject_token", &new.secret),
            ("subject_token_type", "api-key"),
        ]), None)
        .await
        .unwrap();
    api_tokens::revoke(fx.pool(), &fx.alice.id, &new.token.id, &fx.alice.id).await.unwrap();
    let access = login["access_token"].as_str().unwrap();
    assert_eq!(fx.exchange(access, &[&resource(&repo.id)]).await.unwrap_err().error, "invalid_grant");
}

#[tokio::test]
async fn a_service_account_logs_in_with_client_credentials() {
    use base64::Engine;
    use crate::api_tokens;
    let fx = fixture().await;
    let repo = forge_access::repos::register(fx.pool(), &fx.alice.id, &[9; 16], "alice/game").await.unwrap();
    let ci = users::create_service_account(fx.pool(), "alice", "ci", "CI", &fx.alice.id).await.unwrap();
    assert_eq!(ci.username, "alice.ci");
    forge_access::orgs::set_grant(
        fx.pool(),
        &repo.id,
        forge_access::orgs::Subject::User(&ci.id),
        Some(forge_access::Preset::Writer),
        forge_access::ActionSet::of(&[forge_access::Action::PushProtected]),
    )
    .await
    .unwrap();
    let new = api_tokens::create(fx.pool(), &ci.id, "build", &[api_tokens::Scope::Lore], None, &fx.alice.id)
        .await
        .unwrap();
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("alice.ci:{}", new.secret))
    );
    let grant = form(&[("grant_type", "client_credentials")]);
    let login = fx.issuer.token(&grant, Some(&basic)).await.unwrap();
    assert!(login.get("refresh_token").is_none());
    let access = login["access_token"].as_str().unwrap();
    let scoped = fx.exchange(access, &[&resource(&repo.id)]).await.unwrap();
    let claims = fx.issuer.verify_token(scoped["access_token"].as_str().unwrap()).unwrap();
    assert_eq!(claims.identity, ci.id);
    assert_eq!(claims.resources.unwrap()[0].permission, ["read", "write", "push-protected"]);

    // client_secret_post works too; a wrong name or a person's token does not.
    let post = form(&[("grant_type", "client_credentials"), ("client_id", "alice.ci"), ("client_secret", &new.secret)]);
    fx.issuer.token(&post, None).await.unwrap();
    let wrong = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("alice.cd:{}", new.secret)));
    assert_eq!(fx.issuer.token(&grant, Some(&wrong)).await.unwrap_err().error, "invalid_client");
    let personal = api_tokens::create(fx.pool(), &fx.alice.id, "me", &[api_tokens::Scope::Lore], None, &fx.alice.id)
        .await
        .unwrap();
    let person = form(&[("grant_type", "client_credentials"), ("client_id", "alice"), ("client_secret", &personal.secret)]);
    assert_eq!(fx.issuer.token(&person, None).await.unwrap_err().error, "invalid_client");

    // Revoking the secret ends the login.
    api_tokens::revoke(fx.pool(), &ci.id, &new.token.id, &fx.alice.id).await.unwrap();
    assert_eq!(fx.exchange(access, &[&resource(&repo.id)]).await.unwrap_err().error, "invalid_grant");
}

#[tokio::test]
async fn create_tokens_reach_the_registry_but_not_the_exchange() {
    let fx = fixture().await;
    let repo = forge_access::repos::register(fx.pool(), &fx.alice.id, &[7; 16], "alice/game").await.unwrap();
    let token = fx.issuer.create_token(&fx.alice);
    let claims = fx.issuer.verify_token(&token).unwrap();
    assert_eq!(claims.identity, fx.alice.id);
    assert!(claims.sid.is_none() && !claims.is_scoped());
    assert!(claims.exp - claims.iat <= 60);

    // The directory takes it; nothing that needs a live login does.
    assert_eq!(fx.issuer.verify_caller(&token).await.unwrap().sub, fx.alice.id);
    assert!(fx.issuer.verify_live(&token).await.is_err());
    assert_eq!(fx.exchange(&token, &[&resource(&repo.id)]).await.unwrap_err().error, "invalid_grant");

    // A login token still passes, and a disabled account's tokens do not.
    let login = fx.login().await;
    let login_token = login["access_token"].as_str().unwrap();
    fx.issuer.verify_caller(login_token).await.unwrap();
    sqlx::query("UPDATE users SET disabled = 1 WHERE id = ?").bind(&fx.alice.id).execute(fx.pool()).await.unwrap();
    assert!(fx.issuer.verify_caller(&token).await.is_err());
    assert!(fx.issuer.verify_caller(login_token).await.is_err());
}
