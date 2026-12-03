use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use forge_id::Issuer;
use forge_id::IssuerConfig;
use forge_id::crypto::SecretKey;
use forge_id::keys::Keys;
use tower::ServiceExt;

const ORIGIN: &str = "http://forge.test:8080";

struct App {
    router: Router,
    store: forge_store::testing::TestStore,
}

async fn app() -> App {
    app_with(None).await
}

/// An app whose sign-in providers live under `provider_base`, reading the fake loreserver.
async fn app_with(provider_base: Option<&str>) -> App {
    let (grpc, content, registry) = crate::fake_lore::start("author-id").await;
    build_with(provider_base, forge_lore::reader::Lore::new(&grpc, &content).unwrap(), Some(registry), |state| state).await
}

/// An app reading `lore`, which is not the fake.
async fn build(provider_base: Option<&str>, lore: forge_lore::reader::Lore) -> App {
    build_with(provider_base, lore, None, |state| state).await
}

/// An app whose state `configure` adjusts, such as to offer downloads.
async fn app_configured(configure: impl FnOnce(super::AppState) -> super::AppState) -> App {
    let (grpc, content, registry) = crate::fake_lore::start("author-id").await;
    build_with(None, forge_lore::reader::Lore::new(&grpc, &content).unwrap(), Some(registry), configure).await
}

/// `registry`, when given, is the fake loreserver's, which is pointed at this app's registry.
async fn build_with(
    provider_base: Option<&str>,
    lore: forge_lore::reader::Lore,
    registry: Option<crate::fake_lore::Registry>,
    configure: impl FnOnce(super::AppState) -> super::AppState,
) -> App {
    let store = forge_store::testing::store().await;
    let pool = store.pool().clone();
    let secret = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
    let keys = Arc::new(Keys::load_or_create(pool.clone(), secret.clone()).await.unwrap());
    let config = IssuerConfig::new(
        &ORIGIN.parse().unwrap(),
        &"http://lore.test:41337".parse().unwrap(),
        "lore-cli",
    );
    let issuer = Arc::new(Issuer::new(pool.clone(), keys, config));
    if let Some(registry) = registry {
        assert!(registry.set(forge_lore::Directory::new(pool.clone(), issuer.clone())).is_ok());
    }
    let mut oauth = forge_id::oauth::OAuth::new(pool.clone(), secret);
    if let Some(base) = provider_base {
        oauth = oauth.with_test_base(base);
    }
    let remote = super::default_lore_remote(&issuer.config().lore_url);
    App { router: super::router(configure(super::AppState::new(pool, issuer, oauth, lore, remote))), store }
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap()
    }

    /// The value of a cookie this response sets.
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|value| value.strip_prefix(&format!("{name}=")))
            .map(|rest| rest.split(';').next().unwrap().to_owned())
    }

    fn location(&self) -> &str {
        self.headers.get(header::LOCATION).unwrap().to_str().unwrap()
    }
}

impl App {
    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Reply { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn get(&self, path: &str, cookies: &str) -> Reply {
        self.send(Request::get(path).header(header::COOKIE, cookies).body(Body::empty()).unwrap()).await
    }

    async fn post_form(&self, path: &str, cookies: &str, pairs: &[(&str, &str)]) -> Reply {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
        self.send(
            Request::post(path)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::COOKIE, cookies)
                .header(header::ORIGIN, ORIGIN)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    /// Runs first-run setup and returns the browser's cookies.
    async fn set_up(&self) -> String {
        let csrf = self.get("/setup", "").await.cookie("lf_csrf").unwrap();
        let cookies = format!("lf_csrf={csrf}");
        let reply = self
            .post_form("/setup", &cookies, &[
                ("csrf", &csrf),
                ("username", "alice"),
                ("display_name", "Alice"),
                ("password", "a long password"),
                ("password_confirm", "a long password"),
            ])
            .await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
        let session = reply.cookie("lf_session").unwrap();
        format!("lf_csrf={csrf}; lf_session={session}")
    }
}

fn csrf_of(cookies: &str) -> String {
    cookies.split("; ").find_map(|c| c.strip_prefix("lf_csrf=")).unwrap().to_owned()
}

#[tokio::test]
async fn discovery_and_jwks() {
    let app = app().await;
    let discovery = app.get("/.well-known/openid-configuration", "").await;
    assert_eq!(discovery.status, StatusCode::OK);
    let document = discovery.json();
    assert_eq!(document["issuer"], ORIGIN);
    assert_eq!(document["token_endpoint"], format!("{ORIGIN}/oauth/token"));
    assert_eq!(document["device_authorization_endpoint"], format!("{ORIGIN}/oauth/device_authorization"));
    let jwks = app.get("/oauth/jwks", "").await.json();
    assert_eq!(jwks["keys"][0]["alg"], "ES256");
    assert_eq!(jwks["keys"][0]["kty"], "EC");
    assert!(discovery.headers.get(header::CONTENT_SECURITY_POLICY).is_some());
}

#[tokio::test]
async fn first_run_goes_to_setup_and_setup_closes() {
    let app = app().await;
    assert_eq!(app.get("/", "").await.location(), "/setup");
    let cookies = app.set_up().await;
    let home = app.get("/", &cookies).await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(home.body.contains("Your repositories"));
    assert!(!home.body.contains("<script"), "pages carry no inline script");
    assert_eq!(app.get("/setup", "").await.location(), "/login");
}

#[tokio::test]
async fn forms_refuse_missing_tokens_and_foreign_origins() {
    let app = app().await;
    app.set_up().await;
    let csrf = app.get("/login", "").await.cookie("lf_csrf").unwrap();
    let pairs = [("csrf", csrf.as_str()), ("username", "alice"), ("password", "a long password")];

    let no_cookie = app.post_form("/login", "", &pairs).await;
    assert_eq!(no_cookie.status, StatusCode::FORBIDDEN);
    assert!(no_cookie.body.contains("The form had expired"), "{}", no_cookie.body);

    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
    let foreign = app
        .send(
            Request::post("/login")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::COOKIE, format!("lf_csrf={csrf}"))
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    // The refusal names the address to use, since the usual cause is opening lore-forge at
    // another address for the same machine.
    assert!(foreign.body.contains("Wrong address"), "{}", foreign.body);
    assert!(foreign.body.contains(&format!("href=\"{ORIGIN}\"")), "{}", foreign.body);

    let ok = app.post_form("/login", &format!("lf_csrf={csrf}"), &pairs).await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
    assert!(ok.cookie("lf_session").is_some());

    let wrong = app
        .post_form("/login", &format!("lf_csrf={csrf}"), &[("csrf", &csrf), ("username", "alice"), ("password", "nope")])
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sign_in_redirects_only_to_local_paths() {
    let app = app().await;
    app.set_up().await;
    let csrf = app.get("/login", "").await.cookie("lf_csrf").unwrap();
    let cookies = format!("lf_csrf={csrf}");
    for (next, expected) in [("/device?user_code=X", "/device?user_code=X"), ("//evil.example", "/"), ("https://evil.example", "/")] {
        let reply = app
            .post_form("/login", &cookies, &[
                ("csrf", &csrf),
                ("username", "alice"),
                ("password", "a long password"),
                ("next", next),
            ])
            .await;
        assert_eq!(reply.location(), expected);
    }
}

#[tokio::test]
async fn cli_login_through_the_device_page() {
    let app = app().await;
    let cookies = app.set_up().await;
    let csrf = csrf_of(&cookies);

    let start = app.post_form("/oauth/device_authorization", "", &[("client_id", "lore-cli"), ("scope", "openid offline_access")]).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.body);
    assert_eq!(start.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    let start = start.json();
    let user_code = start["user_code"].as_str().unwrap();
    let device_code = start["device_code"].as_str().unwrap();
    let complete = start["verification_uri_complete"].as_str().unwrap();
    let path = complete.strip_prefix(ORIGIN).unwrap();

    // Signed out, the page sends the person to sign in and back.
    let signed_out = app.get(path, "").await;
    assert!(signed_out.location().starts_with("/login?next=%2Fdevice%3Fuser_code%3D"));

    let page = app.get(path, &cookies).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(user_code));

    let poll = [("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", device_code), ("client_id", "lore-cli")];
    let pending = app.post_form("/oauth/token", "", &poll).await;
    assert_eq!(pending.status, StatusCode::BAD_REQUEST);
    assert_eq!(pending.json()["error"], "authorization_pending");

    let approved = app
        .post_form("/device", &cookies, &[("csrf", &csrf), ("user_code", user_code), ("decision", "approve")])
        .await;
    assert!(approved.body.contains("Client signed in"), "{}", approved.body);

    let tokens = app.post_form("/oauth/token", "", &poll).await;
    assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
    let tokens = tokens.json();
    assert_eq!(tokens["token_type"], "Bearer");
    assert!(tokens["refresh_token"].is_string());

    let revoked = app
        .post_form("/oauth/revoke", "", &[("token", tokens["refresh_token"].as_str().unwrap()), ("client_id", "lore-cli")])
        .await;
    assert_eq!(revoked.status, StatusCode::OK);
}

#[tokio::test]
async fn token_endpoint_wants_form_bodies() {
    let app = app().await;
    let reply = app
        .send(
            Request::post("/oauth/token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.json()["error"], "invalid_request");
    let unsupported = app.post_form("/oauth/token", "", &[("grant_type", "password")]).await;
    assert_eq!(unsupported.json()["error"], "unsupported_grant_type");
}

impl App {
    fn pool(&self) -> &forge_store::SqlitePool {
        self.store.pool()
    }

    /// Signs `username` in with a password and returns the browser's cookies.
    async fn sign_in(&self, username: &str, password: &str) -> String {
        let csrf = self.get("/login", "").await.cookie("lf_csrf").unwrap();
        let reply = self
            .post_form("/login", &format!("lf_csrf={csrf}"), &[("csrf", &csrf), ("username", username), ("password", password)])
            .await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
        format!("lf_csrf={csrf}; lf_session={}", reply.cookie("lf_session").unwrap())
    }

    /// Posts a form as the browser with `cookies`, adding its CSRF token.
    async fn post(&self, path: &str, cookies: &str, pairs: &[(&str, &str)]) -> Reply {
        let csrf = csrf_of(cookies);
        let mut all = vec![("csrf", csrf.as_str())];
        all.extend_from_slice(pairs);
        self.post_form(path, cookies, &all).await
    }

    async fn create_user(&self, owner: &str, username: &str) {
        let reply = self
            .post("/admin/users", owner, &[("username", username), ("display_name", username), ("password", "a long password")])
            .await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    }
}

#[tokio::test]
async fn every_page_renders_without_inline_script_or_style() {
    let app = app().await;
    let owner = app.set_up().await;
    let reply = app.post("/orgs", &owner, &[("name", "studio"), ("display_name", "Studio")]).await;
    assert_eq!(reply.location(), "/studio?ok=created");
    forge_access::repos::register(app.pool(), &alice_id(&app).await, &crate::fake_lore::REPO, "studio/game").await.unwrap();
    for path in [
        "/", "/new", "/new?owner=studio", "/alice", "/studio", "/studio/game", "/studio/game/access", "/orgs", "/orgs/studio/members",
        "/orgs/studio/teams", "/orgs/studio/settings", "/orgs/studio/service-accounts", "/settings",
        "/settings/sessions", "/settings/providers", "/settings/tokens", "/settings/service-accounts", "/admin",
        "/admin/invites", "/admin/repos", "/admin/audit", "/admin/settings", "/admin/providers", "/licenses", "/device",
    ] {
        let reply = app.get(path, &owner).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.body);
        assert!(!reply.body.contains("<script"), "{path} has a script");
        assert!(!reply.body.contains(" style="), "{path} has an inline style");
    }
    assert_eq!(app.get("/nobody", &owner).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/studio/nothing", &owner).await.status, StatusCode::NOT_FOUND);
    let font = app.get("/static/vga-8x16.ttf", "").await;
    assert_eq!(font.headers.get(header::CONTENT_TYPE).unwrap(), "font/ttf");
}

async fn alice_id(app: &App) -> String {
    forge_id::users::find_by_username(app.pool(), "alice").await.unwrap().unwrap().id
}

#[tokio::test]
async fn repositories_are_created_from_the_web_ui_through_the_registry() {
    use forge_access::repos;
    let app = app().await;
    let owner = app.set_up().await;
    app.create_user(&owner, "bob").await;
    app.post("/orgs", &owner, &[("name", "studio"), ("display_name", "Studio")]).await;
    app.post("/orgs/studio/members", &owner, &[("username", "bob"), ("role", "member")]).await;
    let alice = alice_id(&app).await;

    let form = app.get("/new?owner=studio", &owner).await;
    assert_eq!(form.status, StatusCode::OK);
    assert!(form.body.contains(r#"<option value="alice">"#), "{}", form.body);
    assert!(form.body.contains(r#"<option value="studio" selected>"#), "{}", form.body);

    // Only the fake loreserver's call to the registry records the repository, so this shows
    // the registry took the token lore-forge minted for the create.
    let made = app.post("/new", &owner, &[("owner", "alice"), ("name", "demo"), ("branch", "")]).await;
    assert_eq!(made.location(), "/alice/demo?ok=created", "{}", made.body);
    let demo = repos::find_by_name(app.pool(), "alice", "demo").await.unwrap().unwrap();
    assert_eq!(forge_access::resolve(app.pool(), &alice, &demo.id).await.unwrap(), forge_access::Preset::Owner.actions());
    let made = app.post("/new", &owner, &[("owner", "studio"), ("name", "Game_2"), ("branch", "trunk")]).await;
    assert_eq!(made.location(), "/studio/Game_2?ok=created", "{}", made.body);

    let refusals: [(&[(&str, &str)], &str); 5] = [
        (&[("owner", "alice"), ("name", "DEMO"), ("branch", "main")], "alice/DEMO already exists"),
        (&[("owner", "alice"), ("name", ".hidden"), ("branch", "main")], "may not start with"),
        (&[("owner", "alice"), ("name", "x"), ("branch", "a b")], "branch names"),
        (&[("owner", "nobody"), ("name", "x"), ("branch", "main")], "no user or organisation"),
        (&[("owner", "alice"), ("name", "broken"), ("branch", "main")], "could not create alice/broken"),
    ];
    for (pairs, expected) in refusals {
        let reply = app.post("/new", &owner, pairs).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{pairs:?}");
        assert!(reply.body.contains(expected), "{pairs:?}: {}", reply.body);
    }
    // loreserver failed after the registry recorded it, so the name is free again.
    assert!(repos::find_by_name(app.pool(), "alice", "broken").await.unwrap().is_none());

    // Bob may create only in his own namespace: studio's members may not by default.
    let bob = app.sign_in("bob", "a long password").await;
    let form = app.get("/new", &bob).await;
    assert!(form.body.contains(r#"<option value="bob""#) && !form.body.contains(r#"value="studio""#), "{}", form.body);
    for owner in ["alice", "studio"] {
        let reply = app.post("/new", &bob, &[("owner", owner), ("name", "mine"), ("branch", "main")]).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(reply.body.contains("you may not do this"), "{}", reply.body);
    }
    let made = app.post("/new", &bob, &[("owner", "bob"), ("name", "mine"), ("branch", "main")]).await;
    assert_eq!(made.location(), "/bob/mine?ok=created", "{}", made.body);

    // The form needs its CSRF token.
    let forged = app.post_form("/new", &bob, &[("owner", "bob"), ("name", "forged")]).await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn members_cannot_reach_admin_pages_or_others_repositories() {
    let app = app().await;
    let owner = app.set_up().await;
    app.create_user(&owner, "bob").await;
    forge_access::repos::register(app.pool(), &alice_id(&app).await, &[4; 16], "alice/secret").await.unwrap();
    let bob = app.sign_in("bob", "a long password").await;
    assert_eq!(app.get("/admin", &bob).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get("/admin/providers", &bob).await.status, StatusCode::FORBIDDEN);
    // A repository bob cannot reach does not show it exists.
    assert_eq!(app.get("/alice/secret", &bob).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/alice/secret/access", &bob).await.status, StatusCode::NOT_FOUND);
    // Signed out, pages send people to sign in and back.
    assert_eq!(app.get("/settings/tokens", "").await.location(), "/login?next=%2Fsettings%2Ftokens");
}

#[tokio::test]
async fn invite_links_open_signup_a_limited_number_of_times() {
    let app = app().await;
    let owner = app.set_up().await;
    let fresh = app.get("/signup", "").await;
    assert_eq!(fresh.status, StatusCode::FORBIDDEN);
    app.post("/admin/settings", &owner, &[("signup", "invite"), ("orgs", "admins")]).await;
    app.post("/admin/invites", &owner, &[("name", "artists"), ("max_uses", "1")]).await;
    let invite = forge_id::invites::list(app.pool()).await.unwrap().remove(0);
    let path = format!("/signup/{}", invite.invite_key);

    let csrf = app.get(&path, "").await.cookie("lf_csrf").unwrap();
    let cookies = format!("lf_csrf={csrf}");
    let form = |username: &'static str| {
        vec![
            ("csrf", csrf.clone()),
            ("username", username.to_owned()),
            ("display_name", username.to_owned()),
            ("password", "a long password".to_owned()),
            ("password_confirm", "a long password".to_owned()),
        ]
    };
    let pairs: Vec<(&str, String)> = form("dana");
    let pairs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let made = app.post_form(&path, &cookies, &pairs).await;
    assert_eq!(made.status, StatusCode::SEE_OTHER, "{}", made.body);
    assert!(made.cookie("lf_session").is_some());

    let pairs: Vec<(&str, String)> = form("erin");
    let pairs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let again = app.post_form(&path, &cookies, &pairs).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN);
    assert!(forge_id::users::find_by_username(app.pool(), "erin").await.unwrap().is_none());
    // Open signup needs the open mode.
    assert_eq!(app.get("/signup", "").await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn organisation_teams_and_grants_reach_tokens() {
    let app = app().await;
    let owner = app.set_up().await;
    app.create_user(&owner, "bob").await;
    app.post("/orgs", &owner, &[("name", "studio"), ("display_name", "Studio")]).await;
    let repo = forge_access::repos::register(app.pool(), &alice_id(&app).await, &crate::fake_lore::REPO, "studio/game").await.unwrap();
    let bob_id = forge_id::users::find_by_username(app.pool(), "bob").await.unwrap().unwrap().id;

    let added = app.post("/orgs/studio/members", &owner, &[("username", "bob"), ("role", "member")]).await;
    assert_eq!(added.location(), "/orgs/studio/members?ok=added");
    let team = app.post("/orgs/studio/teams", &owner, &[("name", "artists")]).await;
    assert_eq!(team.location(), "/orgs/studio/teams/artists?ok=created");
    app.post("/orgs/studio/teams/artists/members", &owner, &[("name", "bob")]).await;
    assert!(forge_access::resolve(app.pool(), &bob_id, &repo.id).await.unwrap().is_empty());

    let granted = app
        .post("/studio/game/access", &owner, &[("kind", "team"), ("name", "artists"), ("preset", "writer"), ("extra", "presign")])
        .await;
    assert_eq!(granted.location(), "/studio/game/access?ok=saved");
    let actions = forge_access::resolve(app.pool(), &bob_id, &repo.id).await.unwrap();
    assert_eq!(actions.names(), ["read", "write", "presign"]);

    // Bob can now see the repository, but not manage its access.
    let bob = app.sign_in("bob", "a long password").await;
    assert_eq!(app.get("/studio/game", &bob).await.status, StatusCode::OK);
    assert_eq!(app.get("/studio/game/access", &bob).await.status, StatusCode::FORBIDDEN);
    let refused = app.post("/studio/game/access", &bob, &[("kind", "user"), ("name", "bob"), ("preset", "owner")]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // The last owner cannot leave or be demoted.
    let alice = alice_id(&app).await;
    let demote = app.post(&format!("/orgs/studio/members/{alice}"), &owner, &[("action", "member")]).await;
    assert_eq!(demote.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(demote.body.contains("at least one owner"), "{}", demote.body);

    // Removing the team's grant takes the access away again.
    let team_id = forge_access::orgs::find(app.pool(), "studio").await.unwrap().unwrap();
    let team_id = forge_access::orgs::find_team(app.pool(), &team_id.id, "artists").await.unwrap().unwrap().id;
    let removed = app.post("/studio/game/access", &owner, &[("kind", "team"), ("id", &team_id), ("preset", "")]).await;
    assert_eq!(removed.location(), "/studio/game/access?ok=removed");
    assert!(forge_access::resolve(app.pool(), &bob_id, &repo.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn api_tokens_are_shown_once_and_read_the_api() {
    let app = app().await;
    let owner = app.set_up().await;
    let created = app.post("/settings/tokens", &owner, &[("name", "script"), ("scope", "api"), ("days", "30")]).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let start = created.body.find("lf_").expect("the new token is shown");
    let secret: String = created.body[start..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    let listed = app.get("/settings/tokens", &owner).await;
    assert!(!listed.body.contains(&secret), "the secret is shown only once");

    let call = |token: String| {
        Request::get("/api/v1/user").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()
    };
    let me = app.send(call(secret.clone())).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.json()["username"], "alice");
    assert_eq!(app.send(call("lf_wrong".into())).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(app.get("/api/v1/repos", "").await.status, StatusCode::UNAUTHORIZED);

    let id = forge_id::api_tokens::list(app.pool(), &alice_id(&app).await).await.unwrap().remove(0).id;
    app.post(&format!("/settings/tokens/{id}/revoke"), &owner, &[]).await;
    assert_eq!(app.send(call(secret)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn repeated_wrong_passwords_lock_sign_in_for_a_while() {
    let app = app().await;
    app.set_up().await;
    let csrf = app.get("/login", "").await.cookie("lf_csrf").unwrap();
    let cookies = format!("lf_csrf={csrf}");
    for _ in 0..10 {
        let wrong = app.post_form("/login", &cookies, &[("csrf", &csrf), ("username", "alice"), ("password", "wrong")]).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    }
    let right = app.post_form("/login", &cookies, &[("csrf", &csrf), ("username", "alice"), ("password", "a long password")]).await;
    assert_eq!(right.status, StatusCode::UNAUTHORIZED);
    assert!(right.body.contains("Too many failed attempts"), "{}", right.body);
}

#[tokio::test]
async fn disabling_an_account_ends_its_sessions() {
    let app = app().await;
    let owner = app.set_up().await;
    app.create_user(&owner, "bob").await;
    let bob = app.sign_in("bob", "a long password").await;
    let bob_id = forge_id::users::find_by_username(app.pool(), "bob").await.unwrap().unwrap().id;
    let disabled = app.post(&format!("/admin/users/{bob_id}"), &owner, &[("action", "disable")]).await;
    assert_eq!(disabled.location(), "/admin?ok=saved");
    assert!(app.get("/settings", &bob).await.location().starts_with("/login"));
    let csrf = app.get("/login", "").await.cookie("lf_csrf").unwrap();
    let again = app
        .post_form("/login", &format!("lf_csrf={csrf}"), &[("csrf", &csrf), ("username", "bob"), ("password", "a long password")])
        .await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
}

/// A fake GitHub: the token endpoint, the user endpoint and token revocation.
async fn fake_github(subject: u64, login: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    use axum::routing::delete;
    use axum::routing::get;
    use axum::routing::post;
    let router = axum::Router::new()
        .route(
            "/github/token",
            post(|body: String| async move {
                if body.contains("code=good") && body.contains("code_verifier=") && body.contains("client_secret=shh") {
                    axum::Json(serde_json::json!({ "access_token": "gho_fake", "token_type": "bearer" }))
                } else {
                    axum::Json(serde_json::json!({ "error": "bad_verification_code" }))
                }
            }),
        )
        .route(
            "/github/user",
            get(move |headers: axum::http::HeaderMap| async move {
                assert_eq!(headers.get("authorization").unwrap(), "Bearer gho_fake");
                axum::Json(serde_json::json!({ "id": subject, "login": login, "name": "Alice A" }))
            }),
        )
        .route("/github/applications/{client}/token", delete(|| async { StatusCode::NO_CONTENT }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, server)
}

/// The `state` parameter of a provider authorisation URL.
fn state_of(location: &str) -> String {
    let url = url::Url::parse(location).unwrap();
    url.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned()
}

#[tokio::test]
async fn github_links_explicitly_then_signs_in() {
    let (base, _server) = fake_github(4242, "alice-gh").await;
    let app = app_with(Some(&base)).await;
    let owner = app.set_up().await;
    let saved = app.post("/admin/providers/github", &owner, &[("client_id", "cid"), ("client_secret", "shh"), ("enabled", "on")]).await;
    assert_eq!(saved.location(), "/admin/providers?ok=saved");
    assert!(app.get("/login", "").await.body.contains("Sign in with GitHub"));

    // Signing in before linking finds no account: links are never made by matching.
    let csrf = app.get("/login", "").await.cookie("lf_csrf").unwrap();
    let anon = format!("lf_csrf={csrf}");
    let start = app.post_form("/oauth/github/start", &anon, &[("csrf", &csrf), ("stay_signed_in", "on")]).await;
    assert!(start.location().starts_with(&format!("{base}/github/authorize?")), "{}", start.location());
    let state = state_of(start.location());
    let unlinked = app.get(&format!("/oauth/github/callback?code=good&state={state}"), &anon).await;
    assert_eq!(unlinked.status, StatusCode::UNAUTHORIZED);
    assert!(unlinked.body.contains("No account is linked"), "{}", unlinked.body);

    // Link from settings.
    let link = app.post("/settings/providers/github/link", &owner, &[]).await;
    let state = state_of(link.location());
    // The flow is bound to the session that started it.
    let elsewhere = app.get(&format!("/oauth/github/callback?code=good&state={state}"), &anon).await;
    assert!(elsewhere.body.contains("another session"), "{}", elsewhere.body);
    let link = app.post("/settings/providers/github/link", &owner, &[]).await;
    let state = state_of(link.location());
    let linked = app.get(&format!("/oauth/github/callback?code=good&state={state}"), &owner).await;
    assert_eq!(linked.location(), "/settings/providers?ok=linked");
    assert!(app.get("/settings/providers", &owner).await.body.contains("alice-gh"));
    // A flow's state works once.
    let replay = app.get(&format!("/oauth/github/callback?code=good&state={state}"), &owner).await;
    assert!(replay.body.contains("expired or was already used"), "{}", replay.body);

    // Now GitHub signs alice in.
    let start = app.post_form("/oauth/github/start", &anon, &[("csrf", &csrf), ("stay_signed_in", "on")]).await;
    let state = state_of(start.location());
    let signed_in = app.get(&format!("/oauth/github/callback?code=good&state={state}"), &anon).await;
    assert_eq!(signed_in.location(), "/");
    let session = signed_in.cookie("lf_session").unwrap();
    let home = app.get("/", &format!("{anon}; lf_session={session}")).await;
    assert!(home.body.contains("Your repositories"));

    // A refused code is reported, not a crash.
    let start = app.post_form("/oauth/github/start", &anon, &[("csrf", &csrf)]).await;
    let state = state_of(start.location());
    let bad = app.get(&format!("/oauth/github/callback?code=bad&state={state}"), &anon).await;
    assert!(bad.body.contains("bad_verification_code"), "{}", bad.body);
}

#[tokio::test]
async fn the_browser_reads_files_history_and_diffs_as_the_viewer() {
    use crate::fake_lore::R1;
    use crate::fake_lore::R2;
    use forge_lore::reader::hex;

    let app = app().await;
    let owner = app.set_up().await;
    forge_access::repos::register(app.pool(), &alice_id(&app).await, &crate::fake_lore::REPO, "alice/game").await.unwrap();
    let ok = |reply: &Reply, path: &str| {
        assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.body);
        assert!(!reply.body.contains(" style="), "{path} has an inline style");
    };

    // FILES: the default branch first, whatever order the server lists branches in.
    let root = app.get("/alice/game", &owner).await;
    ok(&root, "root");
    assert!(root.body.contains(">README.md<") && root.body.contains(">src<"), "{}", root.body);
    assert!(root.body.contains("Edit the readme"), "attribution: {}", root.body);
    assert!(root.body.contains("<option value=\"main\" selected>"), "{}", root.body);
    let readme = app.get("/alice/game?path=README.md", &owner).await;
    ok(&readme, "readme");
    assert!(readme.body.contains("<td class=\"text\">world</td>"), "{}", readme.body);
    let src = app.get("/alice/game?path=src", &owner).await;
    assert!(src.body.contains(">main.rs<") && src.body.contains(">..<"), "{}", src.body);
    let logo = app.get("/alice/game?b=feature&path=art%2Flogo.png", &owner).await;
    ok(&logo, "logo");
    assert!(logo.body.contains("Binary file"), "{}", logo.body);
    // The first revision, before the readme changed.
    let old = app.get(&format!("/alice/game?rev={}&path=README.md", hex(&R1)), &owner).await;
    assert!(old.body.contains("hello") && !old.body.contains(">world<"), "{}", old.body);
    assert_eq!(app.get("/alice/game?path=nothing", &owner).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/alice/game?b=nope", &owner).await.status, StatusCode::NOT_FOUND);

    // GRAPH: both branches, every revision once, drawn as SVG.
    let graph = app.get("/alice/game/graph", &owner).await;
    ok(&graph, "graph");
    for text in ["First revision", "Edit the readme", "Add the logo", ">main<", ">feature<", "<svg class=\"graph\""] {
        assert!(graph.body.contains(text), "graph lacks {text}: {}", graph.body);
    }
    assert_eq!(graph.body.matches("First revision").count(), 1);

    // TREE: the open branch's revisions, and the open revision's changes.
    let tree = app.get(&format!("/alice/game/tree?rev={}", hex(&R2)), &owner).await;
    ok(&tree, "tree");
    assert!(tree.body.contains("Edit the readme") && tree.body.contains(">M</span>"), "{}", tree.body);

    // One revision: a diff computed here, since loreserver does not diff content.
    let revision = app.get(&format!("/alice/game/revision/{}", hex(&R2)), &owner).await;
    ok(&revision, "revision");
    assert!(revision.body.contains("@@ -1,1 +1,2 @@"), "{}", revision.body);
    assert!(revision.body.contains("<tr class=\"add\">") && revision.body.contains("+world"), "{}", revision.body);
    let first = app.get(&format!("/alice/game/revision/{}", hex(&R1)), &owner).await;
    assert!(first.body.contains("the first revision") && first.body.contains("+fn main() {}"), "{}", first.body);
    assert_eq!(app.get("/alice/game/revision/00", &owner).await.status, StatusCode::NOT_FOUND);

    // Someone without access sees nothing, not even that it exists.
    app.create_user(&owner, "bob").await;
    let bob = app.sign_in("bob", "a long password").await;
    for path in ["/alice/game", "/alice/game/graph", "/alice/game/tree", &format!("/alice/game/revision/{}", hex(&R2))] {
        assert_eq!(app.get(path, &bob).await.status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn the_browser_reports_an_unreachable_lore_server() {
    let app = build(None, forge_lore::reader::Lore::new("http://127.0.0.1:9", "http://127.0.0.1:9").unwrap()).await;
    let owner = app.set_up().await;
    forge_access::repos::register(app.pool(), &alice_id(&app).await, &crate::fake_lore::REPO, "alice/game").await.unwrap();
    let reply = app.get("/alice/game", &owner).await;
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert!(reply.body.contains("Could not read the repository from the Lore server"), "{}", reply.body);
}

#[test]
fn lore_remote_checks_certificates_except_on_loopback() {
    use super::default_lore_remote as remote;
    assert_eq!(remote("https://lore.example.com"), "lores://lore.example.com");
    assert_eq!(remote("https://lore.example.com:41337"), "lores://lore.example.com:41337");
    assert_eq!(remote("https://localhost"), "lore://localhost");
    assert_eq!(remote("https://127.0.0.1:42337"), "lore://127.0.0.1:42337");
}

#[tokio::test]
async fn downloads_need_a_session_and_serve_only_offered_files() {
    // The offered directory sits inside the temporary one, so a file beside it can stand for
    // what a path escaping the directory would reach.
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("offered")).unwrap();
    std::fs::write(root.path().join("outside.zip"), b"outside").unwrap();
    let dir = root.path().join("offered");
    let linux = "lore-forge-desktop-linux-x86_64.tar.gz";
    let hash = "ab".repeat(32);
    std::fs::write(dir.join(linux), b"linux archive").unwrap();
    std::fs::write(dir.join("lore-forge-desktop-windows-x86_64.zip"), b"windows archive").unwrap();
    std::fs::write(dir.join("SHA256SUMS"), format!("{hash}  {linux}\n")).unwrap();
    std::fs::write(dir.join("BUILD"), "lore-forge abc1234, Lore v0.14.0, built 2026-11-27T01:19Z\n").unwrap();
    std::fs::write(dir.join(".lore-forge-desktop-linux-x86_64.tar.gz.new"), b"half written").unwrap();
    std::fs::write(dir.join("notes.txt"), b"not offered").unwrap();
    let offered = dir.clone();
    let app = app_configured(move |state| state.with_downloads(Some(offered))).await;
    let cookies = app.set_up().await;

    // Signed out, both the page and the files send the visitor to sign in.
    let page = app.get("/download", "").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(page.location(), "/login?next=%2Fdownload");
    let file = app.get(&format!("/downloads/{linux}"), "").await;
    assert_eq!(file.status, StatusCode::SEE_OTHER);
    assert!(file.location().starts_with("/login?next="), "{}", file.location());

    let page = app.get("/download", &cookies).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&format!("href=\"/downloads/{linux}\"")), "{}", page.body);
    assert!(page.body.contains("lore-forge-desktop-windows-x86_64.zip"), "{}", page.body);
    assert!(page.body.contains(&hash), "the checksum is shown");
    assert!(page.body.contains("Lore v0.14.0, built"), "the build line is shown");
    assert!(page.body.contains("Experimental"), "the Windows build is marked");
    assert!(!page.body.contains(".new") && !page.body.contains("notes.txt"), "{}", page.body);

    let file = app.get(&format!("/downloads/{linux}"), &cookies).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.body, "linux archive");
    assert_eq!(file.headers[header::CONTENT_TYPE], "application/gzip");
    assert_eq!(file.headers[header::CONTENT_LENGTH], "13");
    assert_eq!(file.headers[header::CONTENT_DISPOSITION], format!("attachment; filename=\"{linux}\""));
    assert_eq!(file.headers[header::CACHE_CONTROL], "private, no-cache");
    let sums = app.get("/downloads/SHA256SUMS", &cookies).await;
    assert_eq!(sums.status, StatusCode::OK);
    assert!(sums.body.contains(linux));

    for refused in [
        "/downloads/BUILD",
        "/downloads/notes.txt",
        "/downloads/.lore-forge-desktop-linux-x86_64.tar.gz.new",
        "/downloads/..%2Foutside.zip",
        "/downloads/%2E%2E%2Foutside.zip",
        "/downloads/missing.zip",
    ] {
        assert_eq!(app.get(refused, &cookies).await.status, StatusCode::NOT_FOUND, "{refused}");
    }
}

#[tokio::test]
async fn downloads_page_without_builds() {
    let app = app().await;
    let cookies = app.set_up().await;
    let page = app.get("/download", &cookies).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("No desktop builds are published"), "{}", page.body);
    assert!(page.body.contains(r#"href="https://git.peterino.com/peterino/lore-forge""#), "{}", page.body);
    assert_eq!(app.get("/downloads/x.zip", &cookies).await.status, StatusCode::NOT_FOUND);
    // The nav and the home page lead to it.
    assert!(page.body.contains("href=\"/download\""));
    assert!(app.get("/", &cookies).await.body.contains("href=\"/download\""));
}
