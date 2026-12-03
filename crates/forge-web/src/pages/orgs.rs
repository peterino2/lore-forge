//! Owners' pages: `/<owner>` for users and organisations, and an organisation's members,
//! teams and settings under `/orgs/<org>`.

use axum::Form;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::Response;
use forge_access::Namespace;
use forge_access::Preset;
use forge_access::orgs;
use forge_access::orgs::Org;
use forge_access::orgs::OrgError;
use forge_access::orgs::OrgRole;
use forge_id::instance;
use forge_id::instance::OrgCreation;
use forge_id::users;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use super::Done;
use super::Nav;
use super::Notice;
use super::Viewer;
use super::csrf;
use super::done;
use super::forbidden_page;
use super::not_found_page;
use super::page;
use super::server_error;
use crate::AppState;
use crate::pages::auth::CsrfOnly;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Repos,
    Members,
    Teams,
    ServiceAccounts,
    Settings,
}

/// What the viewer may do in an organisation.
pub struct Membership {
    pub org: Org,
    pub role: Option<OrgRole>,
    /// Instance admins manage every organisation.
    pub admin: bool,
}

impl Membership {
    pub fn member(&self) -> bool {
        self.role.is_some() || self.admin
    }

    pub fn manages(&self) -> bool {
        self.role == Some(OrgRole::Owner) || self.admin
    }
}

pub async fn membership(state: &AppState, viewer: &Viewer, name: &str) -> Result<Option<Membership>, forge_store::sqlx::Error> {
    let Some(org) = orgs::find(state.pool(), name).await? else {
        return Ok(None);
    };
    let role = orgs::role_of(state.pool(), &org.id, viewer.id()).await?;
    Ok(Some(Membership { org, role, admin: viewer.is_admin() }))
}

/// The organisation frame: a header and tabs over the content.
pub fn layout(viewer: &Viewer, m: &Membership, tab: Tab, notice: Notice, body: Markup) -> Response {
    let name = &m.org.name;
    let item = |t: Tab, href: String, label: &str| {
        html! { a href=(href) class=[(t == tab).then_some("on")] { (label) } }
    };
    page(notice.status(), &m.org.name, viewer.chrome(Nav::Orgs), html! {
        div.crumbs {
            a href={ "/" (name) } { (name) }
            @if m.org.display_name != *name { span.muted { "  " (m.org.display_name) } }
        }
        nav.tabs {
            (item(Tab::Repos, format!("/{name}"), "Repos"))
            @if m.member() {
                (item(Tab::Members, format!("/orgs/{name}/members"), "Members"))
                (item(Tab::Teams, format!("/orgs/{name}/teams"), "Teams"))
                (item(Tab::ServiceAccounts, format!("/orgs/{name}/service-accounts"), "Service accounts"))
            }
            @if m.manages() { (item(Tab::Settings, format!("/orgs/{name}/settings"), "Settings")) }
        }
        section.panel {
            (notice.render())
            (body)
        }
    })
}

/// Loads the organisation and checks the viewer may see a members-only tab, or manage it.
async fn load(state: &AppState, viewer: &Viewer, name: &str, manage: bool) -> Result<Membership, Response> {
    match membership(state, viewer, name).await {
        Ok(Some(m)) if (manage && m.manages()) || (!manage && m.member()) => Ok(m),
        Ok(Some(_)) => Err(forbidden_page(viewer, if manage { "Only organisation owners can do this." } else { "Only members can see this." })),
        Ok(None) => Err(not_found_page(Some(viewer))),
        Err(error) => Err(server_error(error)),
    }
}

// /orgs -------------------------------------------------------------------------------------

async fn may_create(state: &AppState, viewer: &Viewer) -> Result<bool, forge_store::sqlx::Error> {
    Ok(viewer.is_admin() || instance::org_creation(state.pool()).await? == OrgCreation::Everyone)
}

async fn orgs_page(state: &AppState, viewer: &Viewer, notice: Notice, name: &str, display_name: &str) -> Response {
    let (mine, can_create) = match tokio::try_join!(orgs::list_for_user(state.pool(), viewer.id()), may_create(state, viewer)) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    page(notice.status(), "Organisations", viewer.chrome(Nav::Orgs), html! {
        h1 { "Organisations" }
        (notice.render())
        table.list {
            thead { tr { th { "Name" } th { "Display name" } th { "Your role" } } }
            tbody {
                @for (org, role) in &mine {
                    tr {
                        td { a href={ "/" (org.name) } { (org.name) } }
                        td { (org.display_name) }
                        td { span class={ "tag " (if *role == OrgRole::Owner { "forge" } else { "dim" }) } { (role.as_str()) } }
                    }
                }
                @if mine.is_empty() { tr.empty { td colspan="3" { "You are not in any organisation." } } }
            }
        }
        @if can_create {
            (super::panel("New organisation", html! {
                form.row method="post" action="/orgs" {
                    (viewer.csrf_field())
                    label { "Name" input name="name" required maxlength="39" placeholder="studio" value=(name); }
                    label { "Display name" input name="display_name" required maxlength="100" placeholder="Studio" value=(display_name); }
                    button.primary type="submit" { "Create" }
                }
                p.muted { "Names: lowercase letters, digits and single hyphens. They are fixed once created." }
            }))
        }
    })
}

pub async fn list(State(state): State<AppState>, viewer: Viewer, Query(done): Query<Done>) -> Response {
    orgs_page(&state, &viewer, done.notice(), "", "").await
}

#[derive(Deserialize)]
pub struct CreateForm {
    csrf: String,
    name: String,
    display_name: String,
}

pub async fn create(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<CreateForm>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    match may_create(&state, &viewer).await {
        Ok(true) => {}
        Ok(false) => return forbidden_page(&viewer, "Only instance admins can create organisations here."),
        Err(error) => return server_error(error),
    }
    let name = form.name.trim().to_owned();
    let display_name = if form.display_name.trim().is_empty() { name.clone() } else { form.display_name.trim().to_owned() };
    match orgs::create(state.pool(), &name, &display_name, viewer.id()).await {
        Ok(_) => done(&format!("/{name}"), "created"),
        Err(OrgError::Database(error)) => server_error(error),
        Err(error) => orgs_page(&state, &viewer, Notice::err(error), &form.name, &form.display_name).await,
    }
}

// /<owner> ----------------------------------------------------------------------------------

pub async fn owner(State(state): State<AppState>, viewer: Viewer, Path(name): Path<String>, Query(done): Query<Done>) -> Response {
    let namespace = match forge_access::namespace(state.pool(), &name).await {
        Ok(Some(namespace)) => namespace,
        Ok(None) => return not_found_page(Some(&viewer)),
        Err(error) => return server_error(error),
    };
    let repos = match forge_access::repos::list_in_namespace(state.pool(), namespace.name(), viewer.id()).await {
        Ok(repos) => repos,
        Err(error) => return server_error(error),
    };
    let remote = super::lore_remote(&state);
    match namespace {
        Namespace::User { name, user_id } => {
            let user = match users::get(state.pool(), &user_id).await {
                Ok(Some(user)) => user,
                Ok(None) => return not_found_page(Some(&viewer)),
                Err(error) => return server_error(error),
            };
            let own = user_id == viewer.id();
            page(StatusCode::OK, &name, viewer.chrome(if own { Nav::Repos } else { Nav::None }), html! {
                div.crumbs { (name) span.muted { "  " (user.display_name) } }
                (done.notice().render())
                (super::home::repo_table(&repos, if own { "No repositories yet." } else { "No repositories you can see." }))
                @if own {
                    div.actions { a.btn.primary href="/new" { "New repository" } }
                    p.muted { "Or from the CLI: " code { "lore repository create " (remote) "/" (name) "/<name>" } }
                }
            })
        }
        Namespace::Org { name, .. } => {
            // Non-members see this tab too, with the repositories they can reach.
            let m = match membership(&state, &viewer, &name).await {
                Ok(Some(m)) => m,
                Ok(None) => return not_found_page(Some(&viewer)),
                Err(error) => return server_error(error),
            };
            let can_create = m.manages() || (m.role.is_some() && m.org.members_can_create_repos);
            layout(&viewer, &m, Tab::Repos, done.notice(), html! {
                (super::home::repo_table(&repos, "No repositories you can see."))
                @if can_create {
                    div.actions { a.btn.primary href={ "/new?owner=" (name) } { "New repository" } }
                    p.muted { "Or from the CLI: " code { "lore repository create " (remote) "/" (name) "/<name>" } }
                }
            })
        }
    }
}

// Members -----------------------------------------------------------------------------------

async fn members_page(state: &AppState, viewer: &Viewer, m: &Membership, notice: Notice) -> Response {
    let members = match orgs::members(state.pool(), &m.org.id).await {
        Ok(members) => members,
        Err(error) => return server_error(error),
    };
    let base = format!("/orgs/{}/members", m.org.name);
    layout(viewer, m, Tab::Members, notice, html! {
        table.list {
            thead { tr { th { "Username" } th { "Name" } th { "Role" } th {} } }
            tbody {
                @for member in &members {
                    tr {
                        td { a href={ "/" (member.username) } { (member.username) } }
                        td { (member.display_name) }
                        td { span class={ "tag " (if member.role == "owner" { "forge" } else { "dim" }) } { (member.role) } }
                        td.act {
                            @if m.manages() {
                                form method="post" action={ (base) "/" (member.user_id) } {
                                    (viewer.csrf_field())
                                    @if member.role == "owner" {
                                        button.small type="submit" name="action" value="member" { "Make member" }
                                    } @else {
                                        button.small type="submit" name="action" value="owner" { "Make owner" }
                                    }
                                    " "
                                    button.small.danger type="submit" name="action" value="remove" { "Remove" }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if m.manages() {
            form.row method="post" action=(base) {
                (viewer.csrf_field())
                label { "Username" input name="username" required; }
                label { "Role"
                    select name="role" { option value="member" { "member" } option value="owner" { "owner" } }
                }
                button.primary type="submit" { "Add member" }
            }
            p.muted { "Owners manage the organisation and hold Owner on all its repositories." }
        }
    })
}

pub async fn members(State(state): State<AppState>, viewer: Viewer, Path(name): Path<String>, Query(done): Query<Done>) -> Response {
    match load(&state, &viewer, &name, false).await {
        Ok(m) => members_page(&state, &viewer, &m, done.notice()).await,
        Err(response) => response,
    }
}

#[derive(Deserialize)]
pub struct AddMemberForm {
    csrf: String,
    username: String,
    role: String,
}

pub async fn add_member(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<AddMemberForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let user = match users::find_by_username(state.pool(), form.username.trim()).await {
        Ok(Some(user)) if !user.service => user,
        Ok(_) => return members_page(&state, &viewer, &m, Notice::err(format!("No user is named '{}'.", form.username.trim()))).await,
        Err(error) => return server_error(error),
    };
    let role = OrgRole::parse(&form.role).unwrap_or(OrgRole::Member);
    match orgs::add_member(state.pool(), &m.org.id, &user.id, role).await {
        Ok(()) => {
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "org.member.add", &m.org.name, &user.username).await;
            done(&format!("/orgs/{name}/members"), "added")
        }
        Err(error) => members_page(&state, &viewer, &m, Notice::err(error)).await,
    }
}

#[derive(Deserialize)]
pub struct MemberActionForm {
    csrf: String,
    action: String,
}

pub async fn member_action(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((name, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<MemberActionForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let pool = state.pool();
    let (result, code) = match form.action.as_str() {
        "remove" => (orgs::remove_member(pool, &m.org.id, &user_id).await, "removed"),
        role => match OrgRole::parse(role) {
            Some(role) => (orgs::set_member_role(pool, &m.org.id, &user_id, role).await, "saved"),
            None => return members_page(&state, &viewer, &m, Notice::err("Unknown action.")).await,
        },
    };
    match result {
        Ok(()) => {
            let _ = forge_store::audit(pool, Some(viewer.id()), &format!("org.member.{}", form.action), &m.org.name, &user_id).await;
            done(&format!("/orgs/{name}/members"), code)
        }
        Err(OrgError::Database(error)) => server_error(error),
        Err(error) => members_page(&state, &viewer, &m, Notice::err(error)).await,
    }
}

// Teams -------------------------------------------------------------------------------------

async fn teams_page(state: &AppState, viewer: &Viewer, m: &Membership, notice: Notice) -> Response {
    let teams = match orgs::teams(state.pool(), &m.org.id).await {
        Ok(teams) => teams,
        Err(error) => return server_error(error),
    };
    let base = format!("/orgs/{}/teams", m.org.name);
    layout(viewer, m, Tab::Teams, notice, html! {
        table.list {
            thead { tr { th { "Team" } th.num { "Members" } } }
            tbody {
                @for team in &teams {
                    tr {
                        td { a href={ (base) "/" (team.name) } { (team.name) } }
                        td.num { (team.members) }
                    }
                }
                @if teams.is_empty() { tr.empty { td colspan="2" { "No teams." } } }
            }
        }
        @if m.manages() {
            form.row method="post" action=(base) {
                (viewer.csrf_field())
                label { "Name" input name="name" required maxlength="39" placeholder="artists"; }
                button.primary type="submit" { "Create team" }
            }
            p.muted { "Teams are granted access per repository, on the repository's access page." }
        }
    })
}

pub async fn teams(State(state): State<AppState>, viewer: Viewer, Path(name): Path<String>, Query(done): Query<Done>) -> Response {
    match load(&state, &viewer, &name, false).await {
        Ok(m) => teams_page(&state, &viewer, &m, done.notice()).await,
        Err(response) => response,
    }
}

#[derive(Deserialize)]
pub struct NameForm {
    csrf: String,
    name: String,
}

pub async fn create_team(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<NameForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let team = form.name.trim();
    match orgs::create_team(state.pool(), &m.org.id, team).await {
        Ok(_) => {
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "org.team.create", &m.org.name, team).await;
            done(&format!("/orgs/{name}/teams/{team}"), "created")
        }
        Err(OrgError::Database(error)) => server_error(error),
        Err(error) => teams_page(&state, &viewer, &m, Notice::err(error)).await,
    }
}

async fn team_page(state: &AppState, viewer: &Viewer, m: &Membership, team: &str, notice: Notice) -> Response {
    let team = match orgs::find_team(state.pool(), &m.org.id, team).await {
        Ok(Some(team)) => team,
        Ok(None) => return not_found_page(Some(viewer)),
        Err(error) => return server_error(error),
    };
    let members = match orgs::team_members(state.pool(), &team.id).await {
        Ok(members) => members,
        Err(error) => return server_error(error),
    };
    let base = format!("/orgs/{}/teams/{}", m.org.name, team.name);
    layout(viewer, m, Tab::Teams, notice, html! {
        h2 { a href={ "/orgs/" (m.org.name) "/teams" } { "Teams" } " / " (team.name) }
        table.list {
            thead { tr { th { "Username" } th { "Name" } th {} } }
            tbody {
                @for member in &members {
                    tr {
                        td { a href={ "/" (member.username) } { (member.username) } }
                        td { (member.display_name) }
                        td.act {
                            @if m.manages() {
                                form method="post" action={ (base) "/members/" (member.user_id) "/remove" } {
                                    (viewer.csrf_field())
                                    button.small.danger type="submit" { "Remove" }
                                }
                            }
                        }
                    }
                }
                @if members.is_empty() { tr.empty { td colspan="3" { "No members." } } }
            }
        }
        @if m.manages() {
            form.row method="post" action={ (base) "/members" } {
                (viewer.csrf_field())
                label { "Username" input name="name" required; }
                button.primary type="submit" { "Add to team" }
            }
            div.rule {}
            form method="post" action={ (base) "/delete" } {
                (viewer.csrf_field())
                button.danger type="submit" { "Delete team" }
                span.muted { "  Its repository grants are removed with it." }
            }
        }
    })
}

pub async fn team(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((name, team)): Path<(String, String)>,
    Query(done): Query<Done>,
) -> Response {
    match load(&state, &viewer, &name, false).await {
        Ok(m) => team_page(&state, &viewer, &m, &team, done.notice()).await,
        Err(response) => response,
    }
}

pub async fn add_team_member(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((name, team_name)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<NameForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let (team, user) = match tokio::try_join!(
        orgs::find_team(state.pool(), &m.org.id, &team_name),
        users::find_by_username(state.pool(), form.name.trim()),
    ) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    let Some(team) = team else {
        return not_found_page(Some(&viewer));
    };
    let Some(user) = user else {
        return team_page(&state, &viewer, &m, &team_name, Notice::err(format!("No user is named '{}'.", form.name.trim()))).await;
    };
    match orgs::add_team_member(state.pool(), &team.id, &user.id).await {
        Ok(()) => {
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "org.team.add", &team.name, &user.username).await;
            done(&format!("/orgs/{name}/teams/{team_name}"), "added")
        }
        Err(OrgError::Database(error)) => server_error(error),
        Err(error) => team_page(&state, &viewer, &m, &team_name, Notice::err(error)).await,
    }
}

pub async fn remove_team_member(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((name, team_name, user_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let team = match orgs::find_team(state.pool(), &m.org.id, &team_name).await {
        Ok(Some(team)) => team,
        Ok(None) => return not_found_page(Some(&viewer)),
        Err(error) => return server_error(error),
    };
    match orgs::remove_team_member(state.pool(), &team.id, &user_id).await {
        Ok(()) => {
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "org.team.remove", &team.name, &user_id).await;
            done(&format!("/orgs/{name}/teams/{team_name}"), "removed")
        }
        Err(error) => server_error(error),
    }
}

pub async fn delete_team(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((name, team_name)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let team = match orgs::find_team(state.pool(), &m.org.id, &team_name).await {
        Ok(Some(team)) => team,
        Ok(None) => return not_found_page(Some(&viewer)),
        Err(error) => return server_error(error),
    };
    match orgs::delete_team(state.pool(), &team.id).await {
        Ok(()) => {
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "org.team.delete", &m.org.name, &team.name).await;
            done(&format!("/orgs/{name}/teams"), "deleted")
        }
        Err(error) => server_error(error),
    }
}

// Settings ----------------------------------------------------------------------------------

async fn settings_page(viewer: &Viewer, m: &Membership, notice: Notice) -> Response {
    let org = &m.org;
    layout(viewer, m, Tab::Settings, notice, html! {
        form.stack method="post" action={ "/orgs/" (org.name) "/settings" } {
            (viewer.csrf_field())
            label { "Display name" input name="display_name" required maxlength="100" value=(org.display_name); }
            label { "Base permission"
                select name="base_preset" {
                    option value="" selected[org.base_preset.is_none()] { "none" }
                    @for preset in Preset::ALL.into_iter().filter(|p| *p != Preset::Owner) {
                        option value=(preset.as_str()) selected[org.base_preset == Some(preset)] { (preset.as_str()) }
                    }
                }
            }
            p.muted { "Every member holds the base permission on every repository of the organisation." }
            label.check { input type="checkbox" name="members_can_create_repos" value="on" checked[org.members_can_create_repos]; "Members may create repositories" }
            button.primary type="submit" { "Save" }
        }
    })
}

pub async fn settings(State(state): State<AppState>, viewer: Viewer, Path(name): Path<String>, Query(done): Query<Done>) -> Response {
    match load(&state, &viewer, &name, true).await {
        Ok(m) => settings_page(&viewer, &m, done.notice()).await,
        Err(response) => response,
    }
}

#[derive(Deserialize)]
pub struct SettingsForm {
    csrf: String,
    display_name: String,
    base_preset: String,
    #[serde(default)]
    members_can_create_repos: Option<String>,
}

pub async fn save_settings(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<SettingsForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let m = match load(&state, &viewer, &name, true).await {
        Ok(m) => m,
        Err(response) => return response,
    };
    let preset = Preset::parse(&form.base_preset);
    let can_create = form.members_can_create_repos.is_some();
    match orgs::update(state.pool(), &m.org.id, &form.display_name, preset, can_create).await {
        Ok(()) => {
            let detail = format!("base={} members_create={can_create}", form.base_preset);
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "org.settings", &m.org.name, &detail).await;
            done(&format!("/orgs/{name}/settings"), "saved")
        }
        Err(OrgError::Database(error)) => server_error(error),
        Err(error) => settings_page(&viewer, &m, Notice::err(error)).await,
    }
}

/// `/orgs/<org>` goes to the organisation's page.
pub async fn org_root(Path(name): Path<String>) -> Response {
    axum::response::IntoResponse::into_response(axum::response::Redirect::to(&format!("/{name}")))
}
