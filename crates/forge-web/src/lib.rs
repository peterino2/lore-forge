//! lore-forge's HTTP server: the issuer's endpoints, the server-rendered UI and the JSON API.
//!
//! Security rules from `.ai/designs/web-ui.md` apply throughout: no inline script or style,
//! a strict content security policy, server-side sessions, CSRF protection on every unsafe
//! method, and URLs derived from the configured canonical URL, never from request headers.

// Handlers return a ready page as their error, which is how axum is meant to be used.
#![allow(clippy::result_large_err)]

mod api;
mod issuer_routes;
mod limiter;
mod pages;
mod security;

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::get;
use axum::routing::post;
use forge_id::Issuer;
use forge_id::oauth::OAuth;
use forge_store::SqlitePool;

/// Shared state for every handler.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    pool: SqlitePool,
    issuer: Arc<Issuer>,
    oauth: OAuth,
    lore: forge_lore::reader::Lore,
    limiter: limiter::Limiter,
    /// The remote Lore clients use, for instructions.
    lore_remote: String,
    /// `scheme://host[:port]` of the canonical URL, for checking `Origin`.
    public_origin: String,
    secure_cookies: bool,
    /// The desktop client archives offered at `/download`, if any.
    downloads: Option<PathBuf>,
}

impl AppState {
    pub fn new(
        pool: SqlitePool,
        issuer: Arc<Issuer>,
        oauth: OAuth,
        lore: forge_lore::reader::Lore,
        lore_remote: String,
    ) -> Self {
        let public = url::Url::parse(&issuer.config().issuer).expect("issuer URL is a URL");
        let public_origin = public.origin().ascii_serialization();
        let secure_cookies = public.scheme() == "https";
        AppState {
            inner: Arc::new(Inner {
                pool,
                issuer,
                oauth,
                lore,
                lore_remote,
                limiter: limiter::Limiter::default(),
                public_origin,
                secure_cookies,
                downloads: None,
            }),
        }
    }

    fn configure(mut self, change: impl FnOnce(&mut Inner)) -> Self {
        change(Arc::get_mut(&mut self.inner).expect("configured before the state is shared"));
        self
    }

    /// Offers the desktop client archives in `dir` at `/download`.
    pub fn with_downloads(self, dir: Option<PathBuf>) -> Self {
        self.configure(|inner| inner.downloads = dir)
    }

    fn downloads(&self) -> Option<&Path> {
        self.inner.downloads.as_deref()
    }

    fn pool(&self) -> &SqlitePool {
        &self.inner.pool
    }

    /// `scheme://host[:port]` of the canonical URL.
    fn public_origin(&self) -> &str {
        &self.inner.public_origin
    }

    fn issuer(&self) -> &Issuer {
        &self.inner.issuer
    }

    fn oauth(&self) -> &OAuth {
        &self.inner.oauth
    }

    fn lore(&self) -> &forge_lore::reader::Lore {
        &self.inner.lore
    }

    fn limiter(&self) -> &limiter::Limiter {
        &self.inner.limiter
    }

    /// The remote Lore clients use, such as `lores://lore.example.com:41337`.
    fn lore_remote(&self) -> &str {
        &self.inner.lore_remote
    }
}

/// The Lore remote for a deployment whose Lore URL is `lore_url`: its host and any port under
/// `lores://`, which checks the server's certificate, or `lore://` for a loopback host, where
/// `loreserver` makes its own certificate.
pub fn default_lore_remote(lore_url: &str) -> String {
    let Ok(url) = url::Url::parse(lore_url) else { return lore_url.to_owned() };
    let Some(host) = url.host_str() else { return lore_url.to_owned() };
    let scheme = if matches!(host, "localhost" | "127.0.0.1" | "[::1]") { "lore" } else { "lores" };
    match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

/// The routes this crate serves: the issuer's endpoints, the UI and the API.
pub fn router(state: AppState) -> Router {
    use forge_id::issuer::paths;
    use pages::admin;
    use pages::auth;
    use pages::browse;
    use pages::downloads;
    use pages::new_repo;
    use pages::orgs;
    use pages::repos;
    use pages::service_accounts as sa;
    use pages::settings;

    let issuer = Router::new()
        .route(paths::DISCOVERY, get(issuer_routes::discovery))
        .route(paths::JWKS, get(issuer_routes::jwks))
        .route(paths::DEVICE_AUTHORIZATION, post(issuer_routes::device_authorization))
        .route(paths::TOKEN, post(issuer_routes::token))
        .route(paths::REVOCATION, post(issuer_routes::revoke));

    let api = Router::new()
        .route("/api/v1/user", get(api::user))
        .route("/api/v1/repos", get(api::repos))
        .route("/api/{*rest}", get(api::not_found).post(api::not_found));

    let ui = Router::new()
        .route("/", get(pages::home::home))
        .route("/static/app.css", get(pages::stylesheet))
        .route("/static/vga-8x16.ttf", get(pages::font))
        .route("/licenses", get(pages::licences))
        .route("/download", get(downloads::page_handler))
        .route("/downloads/{file}", get(downloads::file))
        // Getting in.
        .route("/setup", get(auth::setup_form).post(auth::setup))
        .route("/login", get(auth::login_form).post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/signup", get(auth::signup_form).post(auth::signup))
        .route("/signup/{key}", get(auth::signup_invite_form).post(auth::signup_invite))
        .route("/oauth/{provider}/start", get(auth::oauth_start_get).post(auth::oauth_start))
        .route("/oauth/{provider}/callback", get(auth::oauth_callback))
        .route(paths::DEVICE_VERIFICATION, get(auth::device_form).post(auth::device_decide))
        // Settings.
        .route("/settings", get(settings::profile).post(settings::save_profile))
        .route("/settings/password", post(settings::change_password))
        .route("/settings/sessions", get(settings::sessions_page))
        .route("/settings/sessions/revoke-others", post(settings::revoke_other_sessions))
        .route("/settings/sessions/{id}/revoke", post(settings::revoke_session))
        .route("/settings/logins/{id}/revoke", post(settings::revoke_login))
        .route("/settings/providers", get(settings::providers))
        .route("/settings/providers/{provider}/link", post(settings::link_provider))
        .route("/settings/providers/{provider}/unlink", post(settings::unlink_provider))
        .route("/settings/tokens", get(settings::tokens).post(settings::create_token))
        .route("/settings/tokens/{id}/revoke", post(settings::revoke_token))
        .route("/settings/service-accounts", get(sa::personal_list).post(sa::personal_create))
        .route("/settings/service-accounts/{id}", get(sa::personal_show))
        .route("/settings/service-accounts/{id}/tokens", post(sa::personal_secret))
        .route("/settings/service-accounts/{id}/tokens/{token}/revoke", post(sa::personal_revoke))
        .route("/settings/service-accounts/{id}/delete", post(sa::personal_delete))
        // Admin.
        .route("/admin", get(admin::users))
        .route("/admin/users", post(admin::create_user))
        .route("/admin/users/{id}", post(admin::user_action))
        .route("/admin/invites", get(admin::invites).post(admin::create_invite))
        .route("/admin/invites/{id}", post(admin::invite_action))
        .route("/admin/repos", get(admin::repos))
        .route("/admin/audit", get(admin::audit))
        .route("/admin/settings", get(admin::instance).post(admin::save_instance))
        .route("/admin/keys/rotate", post(admin::rotate_key))
        .route("/admin/providers", get(admin::providers))
        .route("/admin/providers/{provider}", post(admin::save_provider))
        // Repositories.
        .route("/new", get(new_repo::form).post(new_repo::create))
        // Organisations.
        .route("/orgs", get(orgs::list).post(orgs::create))
        .route("/orgs/{org}", get(orgs::org_root))
        .route("/orgs/{org}/members", get(orgs::members).post(orgs::add_member))
        .route("/orgs/{org}/members/{user}", post(orgs::member_action))
        .route("/orgs/{org}/teams", get(orgs::teams).post(orgs::create_team))
        .route("/orgs/{org}/teams/{team}", get(orgs::team))
        .route("/orgs/{org}/teams/{team}/members", post(orgs::add_team_member))
        .route("/orgs/{org}/teams/{team}/members/{user}/remove", post(orgs::remove_team_member))
        .route("/orgs/{org}/teams/{team}/delete", post(orgs::delete_team))
        .route("/orgs/{org}/settings", get(orgs::settings).post(orgs::save_settings))
        .route("/orgs/{org}/service-accounts", get(sa::org_list).post(sa::org_create))
        .route("/orgs/{org}/service-accounts/{id}", get(sa::org_show))
        .route("/orgs/{org}/service-accounts/{id}/tokens", post(sa::org_secret))
        .route("/orgs/{org}/service-accounts/{id}/tokens/{token}/revoke", post(sa::org_revoke))
        .route("/orgs/{org}/service-accounts/{id}/delete", post(sa::org_delete))
        // Owners and repositories occupy the rest of the top level; reserved names keep them
        // clear of the routes above.
        .route("/{owner}", get(orgs::owner))
        .route("/{owner}/{repo}", get(browse::files))
        .route("/{owner}/{repo}/graph", get(browse::graph_page))
        .route("/{owner}/{repo}/tree", get(browse::tree_page))
        .route("/{owner}/{repo}/revision/{signature}", get(browse::revision_page))
        .route("/{owner}/{repo}/access", get(repos::access).post(repos::set_access))
        .layer(axum::middleware::from_fn_with_state(state.clone(), security::csrf_cookie));

    Router::new()
        .merge(issuer)
        .merge(api)
        .merge(ui)
        .fallback(pages::not_found)
        .layer(axum::middleware::from_fn(security::headers))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(state)
}

#[cfg(test)]
mod fake_lore;
#[cfg(test)]
mod tests;
