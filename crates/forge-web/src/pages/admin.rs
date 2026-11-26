//! Instance administration: users, invites, repositories and the audit log for admins;
//! instance settings and sign-in providers for the owner.

use axum::Form;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use forge_id::instance;
use forge_id::instance::OrgCreation;
use forge_id::instance::SignupMode;
use forge_id::invites;
use forge_id::oauth::Provider;
use forge_id::users;
use forge_id::users::AccountError;
use forge_id::users::CreateUserError;
use forge_id::users::InstanceRole;
use forge_id::users::NewUser;
use forge_store::sqlx;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use super::Done;
use super::Nav;
use super::Notice;
use super::Viewer;
use super::ago;
use super::csrf;
use super::date;
use super::done;
use super::forbidden_page;
use super::page;
use super::server_error;
use crate::AppState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Users,
    Invites,
    Repos,
    Audit,
    Instance,
    Providers,
}

fn layout(viewer: &Viewer, section: Section, title: &str, notice: Notice, body: Markup) -> Response {
    let item = |s: Section, href: &str, label: &str| {
        html! { a href=(href) class=[(s == section).then_some("on")] { (label) } }
    };
    page(notice.status(), title, viewer.chrome(Nav::Admin), html! {
        h1 { "Admin" }
        div.split {
            nav.side {
                div.label { "Instance" }
                (item(Section::Users, "/admin", "Users"))
                (item(Section::Invites, "/admin/invites", "Invites"))
                (item(Section::Repos, "/admin/repos", "Repositories"))
                (item(Section::Audit, "/admin/audit", "Audit log"))
                @if viewer.is_owner() {
                    div.label { "Owner" }
                    (item(Section::Instance, "/admin/settings", "Settings"))
                    (item(Section::Providers, "/admin/providers", "Sign-in providers"))
                }
            }
            div { (notice.render()) (body) }
        }
    })
}

fn require_admin(viewer: &Viewer) -> Result<(), Response> {
    if viewer.is_admin() { Ok(()) } else { Err(forbidden_page(viewer, "Only instance admins can see this.")) }
}

fn require_owner(viewer: &Viewer) -> Result<(), Response> {
    if viewer.is_owner() { Ok(()) } else { Err(forbidden_page(viewer, "Only the instance owner can see this.")) }
}

fn role_tag(role: InstanceRole) -> Markup {
    let class = match role {
        InstanceRole::Owner => "forge",
        InstanceRole::Admin => "spark",
        InstanceRole::Member => "dim",
    };
    html! { span class={ "tag " (class) } { (role.as_str()) } }
}

// Users -------------------------------------------------------------------------------------

async fn users_page(state: &AppState, viewer: &Viewer, notice: Notice) -> Response {
    let list = match users::list(state.pool()).await {
        Ok(list) => list,
        Err(error) => return server_error(error),
    };
    layout(viewer, Section::Users, "Users", notice, html! {
        table.list {
            thead { tr { th { "Username" } th { "Name" } th { "Role" } th { "State" } th {} } }
            tbody {
                @for user in &list {
                    tr {
                        td { a href={ "/" (user.username) } { (user.username) } }
                        td { (user.display_name) }
                        td { (role_tag(user.role)) }
                        td { @if user.disabled { span.tag.red { "disabled" } } @else { span.tag.green { "active" } } }
                        td.act {
                            @if user.id != viewer.id() && (viewer.is_owner() || user.role != InstanceRole::Owner) {
                                form method="post" action={ "/admin/users/" (user.id) } {
                                    (viewer.csrf_field())
                                    select name="role" {
                                        @for role in [InstanceRole::Member, InstanceRole::Admin, InstanceRole::Owner] {
                                            @if viewer.is_owner() || role != InstanceRole::Owner {
                                                option value=(role.as_str()) selected[role == user.role] { (role.as_str()) }
                                            }
                                        }
                                    }
                                    " "
                                    button.small type="submit" name="action" value="role" { "Set" }
                                    " "
                                    @if user.disabled {
                                        button.small type="submit" name="action" value="enable" { "Enable" }
                                    } @else {
                                        button.small.danger type="submit" name="action" value="disable" { "Disable" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (super::panel("New user", html! {
            form.row method="post" action="/admin/users" {
                (viewer.csrf_field())
                label { "Username" input name="username" required maxlength="39"; }
                label { "Display name" input name="display_name" required maxlength="100"; }
                label { "Password" input type="password" name="password" required minlength=(forge_id::password::MIN_LENGTH) autocomplete="new-password"; }
                button.primary type="submit" { "Create" }
            }
            p.muted { "Or send an invite link: Invites." }
        }))
    })
}

pub async fn users(State(state): State<AppState>, viewer: Viewer, Query(d): Query<Done>) -> Response {
    if let Err(refused) = require_admin(&viewer) {
        return refused;
    }
    users_page(&state, &viewer, d.notice()).await
}

#[derive(Deserialize)]
pub struct NewUserForm {
    csrf: String,
    username: String,
    display_name: String,
    password: String,
}

pub async fn create_user(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<NewUserForm>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_admin(&viewer)) {
        return refused;
    }
    let created = users::create(state.pool(), NewUser {
        username: form.username.trim(),
        display_name: &form.display_name,
        password: Some(&form.password),
        role: InstanceRole::Member,
    })
    .await;
    match created {
        Ok(_) => done("/admin", "created"),
        Err(CreateUserError::Database(error)) => server_error(error),
        Err(error) => users_page(&state, &viewer, Notice::err(error)).await,
    }
}

#[derive(Deserialize)]
pub struct UserActionForm {
    csrf: String,
    action: String,
    #[serde(default)]
    role: String,
}

pub async fn user_action(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<UserActionForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_admin(&viewer)) {
        return refused;
    }
    let target = match users::get(state.pool(), &id).await {
        Ok(Some(user)) if !user.service => user,
        Ok(_) => return super::not_found_page(Some(&viewer)),
        Err(error) => return server_error(error),
    };
    // Admins manage members and admins; only the owner touches owners or makes new ones.
    let role = InstanceRole::parse(&form.role);
    if !viewer.is_owner() && (target.role == InstanceRole::Owner || (form.action == "role" && role == InstanceRole::Owner)) {
        return forbidden_page(&viewer, "Only the instance owner can change owners.");
    }
    if target.id == viewer.id() {
        return users_page(&state, &viewer, Notice::err("Use another admin account to change your own.")).await;
    }
    let pool = state.pool();
    let result = match form.action.as_str() {
        "role" => users::set_role(pool, &target.id, role, viewer.id()).await,
        "disable" => users::set_disabled(pool, &target.id, true, viewer.id()).await,
        "enable" => users::set_disabled(pool, &target.id, false, viewer.id()).await,
        _ => return users_page(&state, &viewer, Notice::err("Unknown action.")).await,
    };
    match result {
        Ok(()) => done("/admin", "saved"),
        Err(AccountError::Database(error)) => server_error(error),
        Err(error) => users_page(&state, &viewer, Notice::err(error)).await,
    }
}

// Invites -----------------------------------------------------------------------------------

async fn invites_page(state: &AppState, viewer: &Viewer, notice: Notice) -> Response {
    let (list, mode) = match tokio::try_join!(invites::list(state.pool()), instance::signup_mode(state.pool())) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    layout(viewer, Section::Invites, "Invites", notice, html! {
        @if mode == SignupMode::Closed {
            p.notice.info { "Signup is closed, so invite links do not work. The owner can change this in Settings." }
        }
        table.list {
            thead { tr { th { "Name" } th.num { "Used" } th { "Link" } th { "Created" } th {} } }
            tbody {
                @for invite in &list {
                    tr {
                        td { (invite.name) " " @if !invite.active { span.tag.red { "off" } } @else if !invite.usable() { span.tag.dim { "used up" } } }
                        td.num { (invite.uses) "/" (invite.max_uses) }
                        td { @if invite.usable() { code { (state.issuer().config().url(&format!("/signup/{}", invite.invite_key))) } } }
                        td.muted { (date(invite.created_at)) }
                        td.act {
                            form method="post" action={ "/admin/invites/" (invite.id) } {
                                (viewer.csrf_field())
                                @if invite.active {
                                    button.small.danger type="submit" name="active" value="0" { "Disable" }
                                } @else {
                                    button.small type="submit" name="active" value="1" { "Enable" }
                                }
                            }
                        }
                    }
                }
                @if list.is_empty() { tr.empty { td colspan="5" { "No invites." } } }
            }
        }
        form.row method="post" action="/admin/invites" {
            (viewer.csrf_field())
            label { "Name" input name="name" required maxlength="100" placeholder="art team"; }
            label { "Uses" input type="number" name="max_uses" required min="1" max="10000" value="1"; }
            button.primary type="submit" { "Create invite" }
        }
    })
}

pub async fn invites(State(state): State<AppState>, viewer: Viewer, Query(d): Query<Done>) -> Response {
    if let Err(refused) = require_admin(&viewer) {
        return refused;
    }
    invites_page(&state, &viewer, d.notice()).await
}

#[derive(Deserialize)]
pub struct InviteForm {
    csrf: String,
    name: String,
    max_uses: i64,
}

pub async fn create_invite(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<InviteForm>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_admin(&viewer)) {
        return refused;
    }
    match invites::create(state.pool(), &form.name, form.max_uses, viewer.id()).await {
        Ok(_) => done("/admin/invites", "created"),
        Err(invites::InviteError::Database(error)) => server_error(error),
        Err(error) => invites_page(&state, &viewer, Notice::err(error)).await,
    }
}

#[derive(Deserialize)]
pub struct InviteActionForm {
    csrf: String,
    active: String,
}

pub async fn invite_action(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<InviteActionForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_admin(&viewer)) {
        return refused;
    }
    match invites::set_active(state.pool(), &id, form.active == "1", viewer.id()).await {
        Ok(()) => done("/admin/invites", "saved"),
        Err(error) => server_error(error),
    }
}

// Repositories and audit log ----------------------------------------------------------------

pub async fn repos(State(state): State<AppState>, viewer: Viewer) -> Response {
    if let Err(refused) = require_admin(&viewer) {
        return refused;
    }
    let list = match forge_access::repos::list_all(state.pool()).await {
        Ok(list) => list,
        Err(error) => return server_error(error),
    };
    layout(&viewer, Section::Repos, "Repositories", Notice::None, html! {
        table.list {
            thead { tr { th { "Repository" } th { "Lore ID" } } }
            tbody {
                @for repo in &list {
                    tr { td { (repo.full_name()) } td.muted { (repo.id) } }
                }
                @if list.is_empty() { tr.empty { td colspan="2" { "No repositories." } } }
            }
        }
        p.muted { "Repositories are created and deleted through Lore, which asks lore-forge first." }
    })
}

/// An audit entry: when, who, action, target, detail.
type AuditRow = (i64, Option<String>, String, String, String);

pub async fn audit(State(state): State<AppState>, viewer: Viewer) -> Response {
    if let Err(refused) = require_admin(&viewer) {
        return refused;
    }
    let rows: Vec<AuditRow> = match sqlx::query_as(
        "SELECT a.at, coalesce(u.username, a.actor_id) AS actor, a.action, a.target, a.detail
           FROM audit_log a LEFT JOIN users u ON u.id = a.actor_id
          ORDER BY a.id DESC LIMIT 200",
    )
    .fetch_all(state.pool())
    .await
    {
        Ok(rows) => rows,
        Err(error) => return server_error(error),
    };
    layout(&viewer, Section::Audit, "Audit log", Notice::None, html! {
        table.list {
            thead { tr { th { "When" } th { "Who" } th { "Action" } th { "Target" } th { "Detail" } } }
            tbody {
                @for (at, actor, action, target, detail) in &rows {
                    tr {
                        td.muted title=(date(*at)) { (ago(*at)) }
                        td { (actor.as_deref().unwrap_or("-")) }
                        td { span.tag.dim { (action) } }
                        td { (target) }
                        td.muted { (detail) }
                    }
                }
            }
        }
        p.muted { "The latest 200 entries." }
    })
}

// Instance settings (owner) -----------------------------------------------------------------

async fn instance_page(state: &AppState, viewer: &Viewer, notice: Notice) -> Response {
    let (signup, orgs, key) = match tokio::try_join!(
        instance::signup_mode(state.pool()),
        instance::org_creation(state.pool()),
        state.issuer().keys().current(),
    ) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    layout(viewer, Section::Instance, "Settings", notice, html! {
        form.stack method="post" action="/admin/settings" {
            (viewer.csrf_field())
            fieldset {
                legend { "Signup" }
                @for (mode, text) in [
                    (SignupMode::Closed, "Closed: admins create accounts"),
                    (SignupMode::Invite, "Invite links only"),
                    (SignupMode::Open, "Open to anyone who can reach this site"),
                ] {
                    label.check { input type="radio" name="signup" value=(mode.as_str()) checked[mode == signup]; (text) }
                }
            }
            fieldset {
                legend { "Who may create organisations" }
                @for (policy, text) in [(OrgCreation::Admins, "Instance admins"), (OrgCreation::Everyone, "Everyone")] {
                    label.check { input type="radio" name="orgs" value=(policy.as_str()) checked[policy == orgs]; (text) }
                }
            }
            button.primary type="submit" { "Save" }
        }
        h2 { "Addresses" }
        dl.kv {
            dt { "Public URL" } dd { (state.issuer().config().issuer) }
            dt { "Lore server" } dd { (state.issuer().config().lore_url) }
        }
        p.muted { "Set with LORE_FORGE_PUBLIC_URL and LORE_FORGE_LORE_URL." }
        h2 { "Token signing key" }
        @if let Some((kid, created)) = &key {
            dl.kv { dt { "Current" } dd { code { (kid) } } dt { "Since" } dd { (date(*created)) } }
        }
        form method="post" action="/admin/keys/rotate" {
            (viewer.csrf_field())
            button.danger type="submit" { "Rotate key" }
        }
        p.muted { "The previous key keeps verifying, so tokens signed just before stay valid. Rotating twice in a row ends tokens signed with the oldest key." }
    })
}

pub async fn instance(State(state): State<AppState>, viewer: Viewer, Query(d): Query<Done>) -> Response {
    if let Err(refused) = require_owner(&viewer) {
        return refused;
    }
    instance_page(&state, &viewer, d.notice()).await
}

#[derive(Deserialize)]
pub struct InstanceForm {
    csrf: String,
    signup: String,
    orgs: String,
}

pub async fn save_instance(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<InstanceForm>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_owner(&viewer)) {
        return refused;
    }
    let (Some(signup), Some(orgs)) = (SignupMode::parse(&form.signup), OrgCreation::parse(&form.orgs)) else {
        return instance_page(&state, &viewer, Notice::err("Choose a setting for each.")).await;
    };
    match instance::set(state.pool(), signup, orgs, viewer.id()).await {
        Ok(()) => done("/admin/settings", "saved"),
        Err(error) => server_error(error),
    }
}

pub async fn rotate_key(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<super::auth::CsrfOnly>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_owner(&viewer)) {
        return refused;
    }
    match state.issuer().keys().rotate().await {
        Ok(()) => {
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "keys.rotate.request", "", "").await;
            done("/admin/settings", "saved")
        }
        Err(error) => server_error(error),
    }
}

// Sign-in providers (owner) -----------------------------------------------------------------

async fn providers_page(state: &AppState, viewer: &Viewer, notice: Notice) -> Response {
    let summaries = match state.oauth().summaries().await {
        Ok(summaries) => summaries,
        Err(error) => return server_error(error),
    };
    layout(viewer, Section::Providers, "Sign-in providers", notice, html! {
        p.muted { "People link a provider from their own settings; it then signs them in. It never creates accounts." }
        @for s in &summaries {
            (super::panel(s.provider.label(), html! {
                dl.kv {
                    dt { "Callback URL" } dd { code { (super::auth::callback_url(state, s.provider)) } }
                    dt { "Register at" } dd { a href=(s.provider.console_url()) { (s.provider.console_url()) } }
                    dt { "State" } dd {
                        @if s.enabled && s.has_secret && !s.client_id.is_empty() { span.tag.green { "on" } }
                        @else if s.enabled { span.tag.spark { "incomplete" } }
                        @else { span.tag.dim { "off" } }
                    }
                }
                form.row method="post" action={ "/admin/providers/" (s.provider.as_str()) } {
                    (viewer.csrf_field())
                    label { "Client ID" input name="client_id" value=(s.client_id) autocomplete="off"; }
                    label { "Client secret"
                        input type="password" name="client_secret" autocomplete="off"
                            placeholder=(if s.has_secret { "unchanged" } else { "" });
                    }
                    label.check { input type="checkbox" name="enabled" value="on" checked[s.enabled]; "Enabled" }
                    button.primary type="submit" { "Save" }
                }
            }))
        }
        p.muted { "Secrets are stored encrypted with LORE_FORGE_SECRET_KEY." }
    })
}

pub async fn providers(State(state): State<AppState>, viewer: Viewer, Query(d): Query<Done>) -> Response {
    if let Err(refused) = require_owner(&viewer) {
        return refused;
    }
    providers_page(&state, &viewer, d.notice()).await
}

#[derive(Deserialize)]
pub struct ProviderForm {
    csrf: String,
    client_id: String,
    #[serde(default)]
    client_secret: String,
    #[serde(default)]
    enabled: Option<String>,
}

pub async fn save_provider(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ProviderForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf).and_then(|()| require_owner(&viewer)) {
        return refused;
    }
    let Some(provider) = Provider::parse(&provider) else {
        return super::not_found_page(Some(&viewer));
    };
    match state.oauth().save(provider, &form.client_id, &form.client_secret, form.enabled.is_some(), viewer.id()).await {
        Ok(()) => done("/admin/providers", "saved"),
        Err(error) => server_error(error),
    }
}
