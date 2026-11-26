//! A person's own settings: profile and password, sessions and CLI logins, linked sign-in
//! providers, API tokens.

use axum::Form;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::response::Redirect;
use axum::response::Response;
use forge_id::api_tokens;
use forge_id::api_tokens::Scope;
use forge_id::oauth::Intent;
use forge_id::oauth::Provider;
use forge_id::sessions;
use forge_id::users;
use forge_id::users::AccountError;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use super::Done;
use super::Nav;
use super::Notice;
use super::Viewer;
use super::ago;
use super::browser;
use super::csrf;
use super::date;
use super::done;
use super::page;
use super::server_error;
use crate::AppState;
use crate::pages::auth::CsrfOnly;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Profile,
    Sessions,
    Providers,
    Tokens,
    ServiceAccounts,
}

pub fn layout(viewer: &Viewer, section: Section, title: &str, notice: Notice, body: Markup) -> Response {
    let item = |s: Section, href: &str, label: &str| {
        html! { a href=(href) class=[(s == section).then_some("on")] { (label) } }
    };
    page(notice.status(), title, viewer.chrome(Nav::Settings), html! {
        h1 { "Settings" }
        div.split {
            nav.side {
                div.label { (viewer.session.user.username) }
                (item(Section::Profile, "/settings", "Profile"))
                (item(Section::Sessions, "/settings/sessions", "Sessions"))
                (item(Section::Providers, "/settings/providers", "Sign-in providers"))
                (item(Section::Tokens, "/settings/tokens", "API tokens"))
                (item(Section::ServiceAccounts, "/settings/service-accounts", "Service accounts"))
            }
            div {
                (notice.render())
                (body)
            }
        }
    })
}

// Profile -----------------------------------------------------------------------------------

async fn profile_page(state: &AppState, viewer: &Viewer, notice: Notice) -> Response {
    let has_password = match users::has_password(state.pool(), viewer.id()).await {
        Ok(has) => has,
        Err(error) => return server_error(error),
    };
    let user = &viewer.session.user;
    layout(viewer, Section::Profile, "Profile", notice, html! {
        (super::panel("Profile", html! {
            dl.kv {
                dt { "Username" } dd { (user.username) }
                dt { "Role" } dd { span.tag { (user.role.as_str()) } }
                dt { "ID" } dd.muted { (user.id) }
            }
            form.stack method="post" action="/settings" {
                (viewer.csrf_field())
                label { "Display name" input name="display_name" required maxlength="100" value=(user.display_name); }
                button.primary type="submit" { "Save" }
            }
        }))
        (super::panel("Password", html! {
            form.stack method="post" action="/settings/password" {
                (viewer.csrf_field())
                @if has_password {
                    label { "Current password" input type="password" name="current" required autocomplete="current-password"; }
                } @else {
                    p.muted { "This account has no password yet." }
                    input type="hidden" name="current" value="";
                }
                label { "New password" input type="password" name="new" required minlength=(forge_id::password::MIN_LENGTH) autocomplete="new-password"; }
                label { "Confirm" input type="password" name="confirm" required autocomplete="new-password"; }
                button.primary type="submit" { "Change password" }
            }
        }))
    })
}

pub async fn profile(State(state): State<AppState>, viewer: Viewer, Query(done): Query<Done>) -> Response {
    profile_page(&state, &viewer, done.notice()).await
}

#[derive(Deserialize)]
pub struct ProfileForm {
    csrf: String,
    display_name: String,
}

pub async fn save_profile(
    State(state): State<AppState>,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<ProfileForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    match users::set_display_name(state.pool(), viewer.id(), &form.display_name).await {
        Ok(()) => done("/settings", "saved"),
        Err(AccountError::Database(error)) => server_error(error),
        Err(error) => profile_page(&state, &viewer, Notice::err(error)).await,
    }
}

#[derive(Deserialize)]
pub struct PasswordForm {
    csrf: String,
    current: String,
    new: String,
    confirm: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<PasswordForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    if form.new != form.confirm {
        return profile_page(&state, &viewer, Notice::err("The new passwords do not match.")).await;
    }
    match users::change_password(state.pool(), viewer.id(), &form.current, &form.new, &viewer.session.id).await {
        Ok(()) => done("/settings", "password"),
        Err(AccountError::Database(error)) => server_error(error),
        Err(error) => profile_page(&state, &viewer, Notice::err(error)).await,
    }
}

// Sessions ----------------------------------------------------------------------------------

pub async fn sessions_page(State(state): State<AppState>, viewer: Viewer, Query(done): Query<Done>) -> Response {
    let pool = state.pool();
    let (browsers, logins) = match tokio::try_join!(sessions::list(pool, viewer.id()), sessions::cli_logins(pool, viewer.id())) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    layout(&viewer, Section::Sessions, "Sessions", done.notice(), html! {
        (super::panel("Browser sessions", html! {
            table.list {
                thead { tr { th { "Browser" } th { "Via" } th { "Signed in" } th { "Last seen" } th {} } }
                tbody {
                    @for s in &browsers {
                        tr {
                            td { (browser(&s.user_agent)) }
                            td { span.tag.dim { (s.auth_method) } }
                            td.muted { (date(s.created_at)) }
                            td { (ago(s.last_seen_at)) }
                            td.act {
                                @if s.id == viewer.session.id {
                                    span.tag.green { "this one" }
                                } @else {
                                    form method="post" action={ "/settings/sessions/" (s.id) "/revoke" } {
                                        (viewer.csrf_field())
                                        button.small.danger type="submit" { "Sign out" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            @if browsers.len() > 1 {
                form method="post" action="/settings/sessions/revoke-others" {
                    (viewer.csrf_field())
                    button.danger type="submit" { "Sign out all others" }
                }
            }
        }))
        (super::panel("Lore CLI logins", html! {
            table.list {
                thead { tr { th { "Client" } th { "Started" } th { "Last used" } th { "Ends" } th {} } }
                tbody {
                    @for l in &logins {
                        tr {
                            td { (if l.description.is_empty() { "lore" } else { &l.description }) }
                            td.muted { (date(l.created_at)) }
                            td { (ago(l.last_used_at)) }
                            td.muted { (date(l.expires_at)) }
                            td.act {
                                form method="post" action={ "/settings/logins/" (l.id) "/revoke" } {
                                    (viewer.csrf_field())
                                    button.small.danger type="submit" { "Sign out" }
                                }
                            }
                        }
                    }
                    @if logins.is_empty() { tr.empty { td colspan="5" { "None. " code { "lore auth login" } " adds one." } } }
                }
            }
            p.muted { "A signed-out client loses repository access within five minutes." }
        }))
    })
}

pub async fn revoke_session(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    match sessions::revoke(state.pool(), viewer.id(), &id).await {
        Ok(_) => done("/settings/sessions", "revoked"),
        Err(error) => server_error(error),
    }
}

pub async fn revoke_other_sessions(
    State(state): State<AppState>,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    match sessions::revoke_others(state.pool(), viewer.id(), &viewer.session.id).await {
        Ok(_) => done("/settings/sessions", "ended"),
        Err(error) => server_error(error),
    }
}

pub async fn revoke_login(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    match sessions::revoke_cli_login(state.pool(), viewer.id(), &id).await {
        Ok(_) => done("/settings/sessions", "revoked"),
        Err(error) => server_error(error),
    }
}

// Providers ---------------------------------------------------------------------------------

pub async fn providers_page(state: &AppState, viewer: &Viewer, notice: Notice) -> Response {
    let oauth = state.oauth();
    let (enabled, linked) = match tokio::try_join!(oauth.enabled(), oauth.linked(viewer.id())) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    layout(viewer, Section::Providers, "Sign-in providers", notice, html! {
        (super::panel("Sign-in providers", html! {
            p.muted { "A linked account signs you in to this one. Accounts are matched only by this link, never by email." }
            table.list {
                thead { tr { th { "Provider" } th { "Account" } th { "Linked" } th { "Last used" } th {} } }
                tbody {
                    @for provider in Provider::ALL {
                        @let link = linked.iter().find(|l| l.provider == provider);
                        @if link.is_some() || enabled.contains(&provider) {
                            tr {
                                td { (provider.label()) }
                                @if let Some(link) = link {
                                    td { (link.username) }
                                    td.muted { (date(link.created_at)) }
                                    td { (ago(link.last_used_at)) }
                                    td.act {
                                        form method="post" action={ "/settings/providers/" (provider.as_str()) "/unlink" } {
                                            (viewer.csrf_field())
                                            button.small.danger type="submit" { "Unlink" }
                                        }
                                    }
                                } @else {
                                    td.muted colspan="3" { "not linked" }
                                    td.act {
                                        form method="post" action={ "/settings/providers/" (provider.as_str()) "/link" } {
                                            (viewer.csrf_field())
                                            button.small.primary type="submit" { "Link" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    @if enabled.is_empty() && linked.is_empty() {
                        tr.empty { td colspan="5" { "No providers are set up on this instance." } }
                    }
                }
            }
        }))
    })
}

pub async fn providers(State(state): State<AppState>, viewer: Viewer, Query(done): Query<Done>) -> Response {
    providers_page(&state, &viewer, done.notice()).await
}

pub async fn link_provider(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let Some(provider) = Provider::parse(&provider) else {
        return super::not_found_page(Some(&viewer));
    };
    let redirect_uri = super::auth::callback_url(&state, provider);
    let started = state
        .oauth()
        .start(provider, Intent::Link, Some(viewer.id()), Some(&viewer.session.id), "/settings/providers", false, &redirect_uri)
        .await;
    match started {
        Ok(url) => Redirect::to(&url).into_response(),
        Err(error) => providers_page(&state, &viewer, Notice::err(error)).await,
    }
}

pub async fn unlink_provider(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let Some(provider) = Provider::parse(&provider) else {
        return super::not_found_page(Some(&viewer));
    };
    match state.oauth().unlink(viewer.id(), provider).await {
        Ok(()) => done("/settings/providers", "unlinked"),
        Err(forge_id::oauth::OAuthError::Database(error)) => server_error(error),
        Err(error) => providers_page(&state, &viewer, Notice::err(error)).await,
    }
}

// API tokens --------------------------------------------------------------------------------

/// The token table and the form for a new one, shared with service accounts.
pub fn token_section(
    viewer: &Viewer,
    tokens: &[api_tokens::ApiToken],
    action: &str,
    scopes: &[Scope],
    new_secret: Option<&str>,
) -> Markup {
    html! {
        @if let Some(secret) = new_secret {
            p.notice.info { "Copy the token now. It is not shown again." }
            code.secret { (secret) }
        }
        table.list {
            thead { tr { th { "Name" } th { "Scopes" } th { "Created" } th { "Expires" } th { "Last used" } th {} } }
            tbody {
                @for t in tokens {
                    tr {
                        td { (t.name) }
                        td { @for scope in t.scopes.split(' ') { span.tag.dim { (scope) } } }
                        td.muted { (date(t.created_at)) }
                        td.muted { @if let Some(at) = t.expires_at { (date(at)) } @else { "never" } }
                        td { @if let Some(at) = t.last_used_at { (ago(at)) } @else { span.muted { "never" } } }
                        td.act {
                            form method="post" action={ (action) "/" (t.id) "/revoke" } {
                                (viewer.csrf_field())
                                button.small.danger type="submit" { "Revoke" }
                            }
                        }
                    }
                }
                @if tokens.is_empty() { tr.empty { td colspan="6" { "No tokens." } } }
            }
        }
        form.row method="post" action=(action) {
            (viewer.csrf_field())
            label { "Name" input name="name" required maxlength="100" placeholder="build agent"; }
            @if scopes.len() > 1 {
                @for scope in scopes {
                    label.check { input type="checkbox" name="scope" value=(scope.as_str()) checked[*scope == Scope::Lore]; (scope.as_str()) }
                }
            } @else {
                @for scope in scopes { input type="hidden" name="scope" value=(scope.as_str()); }
            }
            label { "Expires"
                select name="days" {
                    option value="30" { "30 days" }
                    option value="90" selected { "90 days" }
                    option value="365" { "1 year" }
                    option value="0" { "never" }
                }
            }
            button.primary type="submit" { "Create token" }
        }
    }
}

async fn tokens_page(state: &AppState, viewer: &Viewer, notice: Notice, new_secret: Option<&str>) -> Response {
    let tokens = match api_tokens::list(state.pool(), viewer.id()).await {
        Ok(tokens) => tokens,
        Err(error) => return server_error(error),
    };
    let remote = super::lore_remote(state);
    layout(viewer, Section::Tokens, "API tokens", notice, html! {
        (super::panel("API tokens", html! {
            (token_section(viewer, &tokens, "/settings/tokens", &Scope::ALL, new_secret))
            p.muted { span.tag.dim { "lore" } " signs the Lore CLI in without a browser. " span.tag.dim { "api" } " reads the JSON API under /api/v1." }
            pre { code { "LORE_TOKEN=<token> lore auth login --token-type api-key " (remote) } }
        }))
    })
}

pub async fn tokens(State(state): State<AppState>, viewer: Viewer, Query(done): Query<Done>) -> Response {
    tokens_page(&state, &viewer, done.notice(), None).await
}

/// A form with repeated fields, which `axum::Form` cannot read into a struct.
pub struct Pairs(pub Vec<(String, String)>);

impl Pairs {
    pub fn parse(body: &[u8]) -> Pairs {
        Pairs(url::form_urlencoded::parse(body).into_owned().collect())
    }

    pub fn get(&self, key: &str) -> &str {
        self.0.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str())
    }

    pub fn all(&self, key: &str) -> Vec<&str> {
        self.0.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect()
    }
}

/// Reads a new-token form: name, scopes and lifetime in days (0 for none).
pub fn token_request(form: &Pairs) -> (String, Vec<Scope>, Option<i64>) {
    let scopes = form.all("scope").into_iter().filter_map(Scope::parse).collect();
    let days = form.get("days").parse::<i64>().ok().filter(|d| (1..=3650).contains(d));
    (form.get("name").to_owned(), scopes, days)
}

pub async fn create_token(
    State(state): State<AppState>,
    viewer: Viewer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let form = Pairs::parse(&body);
    if let Err(refused) = csrf(&state, &headers, form.get("csrf")) {
        return refused;
    }
    let (name, scopes, days) = token_request(&form);
    match api_tokens::create(state.pool(), viewer.id(), &name, &scopes, days, viewer.id()).await {
        // Shown once, on this response: a redirect would have to carry the secret.
        Ok(new) => tokens_page(&state, &viewer, Notice::Ok("Token created."), Some(&new.secret)).await,
        Err(api_tokens::TokenError::Database(error)) => server_error(error),
        Err(error) => tokens_page(&state, &viewer, Notice::err(error), None).await,
    }
}

pub async fn revoke_token(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    match api_tokens::revoke(state.pool(), viewer.id(), &id, viewer.id()).await {
        Ok(_) => done("/settings/tokens", "revoked"),
        Err(error) => server_error(error),
    }
}
