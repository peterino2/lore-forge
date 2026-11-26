//! A repository's frame (header and tabs) and, for its admins, who has access. The FILES,
//! GRAPH and TREE tabs are in [`super::browse`].

use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use forge_access::Action;
use forge_access::ActionSet;
use forge_access::Namespace;
use forge_access::Preset;
use forge_access::orgs;
use forge_access::orgs::GrantSubject;
use forge_access::orgs::OrgError;
use forge_access::orgs::Subject;
use forge_access::repos::Repo;
use forge_id::users;
use maud::Markup;
use maud::html;

use super::Done;
use super::Nav;
use super::Notice;
use super::Viewer;
use super::csrf;
use super::done;
use super::not_found_page;
use super::page;
use super::server_error;
use super::settings::Pairs;
use crate::AppState;

/// The actions granted only individually, in the advanced view.
const ADVANCED: [Action; 4] = [Action::PushProtected, Action::Obliterate, Action::Presign, Action::Migrate];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Files,
    Graph,
    Tree,
    Access,
}

pub struct Loaded {
    pub repo: Repo,
    pub actions: ActionSet,
}

impl Loaded {
    pub fn base(&self) -> String {
        format!("/{}/{}", self.repo.namespace, self.repo.name)
    }

    fn manages(&self) -> bool {
        self.actions.contains(Action::Admin) || self.actions.contains(Action::Owner)
    }
}

/// The repository, if it exists and the viewer holds any action on it. Others get a 404, so
/// private repositories do not show they exist.
pub async fn load(state: &AppState, viewer: &Viewer, owner: &str, name: &str) -> Result<Loaded, Response> {
    let repo = match forge_access::repos::find_by_name(state.pool(), owner, name).await {
        Ok(Some(repo)) => repo,
        Ok(None) => return Err(not_found_page(Some(viewer))),
        Err(error) => return Err(server_error(error)),
    };
    let actions = match forge_access::resolve(state.pool(), viewer.id(), &repo.id).await {
        Ok(actions) => actions,
        Err(error) => return Err(server_error(error)),
    };
    if actions.is_empty() {
        return Err(not_found_page(Some(viewer)));
    }
    Ok(Loaded { repo, actions })
}

pub fn layout(viewer: &Viewer, loaded: &Loaded, tab: Tab, notice: Notice, body: Markup) -> Response {
    layout_with(viewer, loaded, tab, notice.status(), notice.render(), body)
}

/// [`layout`] with any status, for pages that report a Lore failure.
pub fn layout_with(viewer: &Viewer, loaded: &Loaded, tab: Tab, status: axum::http::StatusCode, notice: Markup, body: Markup) -> Response {
    let repo = &loaded.repo;
    let base = loaded.base();
    let item = |t: Tab, href: String, label: &str| {
        html! { a href=(href) class=[(t == tab).then_some("on")] { (label) } }
    };
    page(status, &repo.full_name(), viewer.chrome(Nav::Repos), html! {
        div.crumbs {
            a href={ "/" (repo.namespace) } { (repo.namespace) }
            span.sep { "/" }
            a href=(base) { (repo.name) }
        }
        nav.tabs {
            (item(Tab::Files, base.clone(), "Files"))
            (item(Tab::Graph, format!("{base}/graph"), "Graph"))
            (item(Tab::Tree, format!("{base}/tree"), "Tree"))
            @if loaded.manages() { (item(Tab::Access, format!("{base}/access"), "Access")) }
        }
        section.panel {
            (notice)
            (body)
        }
    })
}

// Access ------------------------------------------------------------------------------------

fn subject_label(subject: &GrantSubject) -> Markup {
    match subject {
        GrantSubject::User { username, .. } => html! { span.tag.dim { "user" } a href={ "/" (username) } { (username) } },
        GrantSubject::Team { name, .. } => html! { span.tag.blue { "team" } (name) },
    }
}

async fn access_page(state: &AppState, viewer: &Viewer, loaded: &Loaded, notice: Notice) -> Response {
    let repo = &loaded.repo;
    let grants = match orgs::grants(state.pool(), &repo.id).await {
        Ok(grants) => grants,
        Err(error) => return server_error(error),
    };
    let namespace = forge_access::namespace(state.pool(), &repo.namespace).await.ok().flatten();
    let (org, teams) = match &namespace {
        Some(Namespace::Org { org_id, .. }) => {
            let org = orgs::find(state.pool(), &repo.namespace).await.ok().flatten();
            (org, orgs::teams(state.pool(), org_id).await.unwrap_or_default())
        }
        _ => (None, Vec::new()),
    };
    let base = format!("/{}/{}/access", repo.namespace, repo.name);
    layout(viewer, loaded, Tab::Access, notice, html! {
        h2 { "Implicit" }
        ul {
            @match &namespace {
                Some(Namespace::User { name, .. }) => li { a href={ "/" (name) } { (name) } " owns its personal namespace: " span.tag.forge { "owner" } }
                Some(Namespace::Org { name, .. }) => {
                    li { "Owners of " a href={ "/" (name) } { (name) } ": " span.tag.forge { "owner" } }
                    li { "Members of " (name) ": "
                        @match org.as_ref().and_then(|o| o.base_preset) {
                            Some(preset) => span.tag { (preset.as_str()) }
                            None => span.muted { "nothing (no base permission)" }
                        }
                    }
                }
                None => {}
            }
        }
        h2 { "Grants" }
        table.list {
            thead { tr { th { "Who" } th { "Preset" } th { "Extra actions" } th {} } }
            tbody {
                @for grant in &grants {
                    @let (kind, id) = match &grant.subject {
                        GrantSubject::User { id, .. } => ("user", id),
                        GrantSubject::Team { id, .. } => ("team", id),
                    };
                    tr {
                        td { (subject_label(&grant.subject)) }
                        td { @if let Some(p) = grant.preset { span.tag { (p.as_str()) } } @else { span.muted { "none" } } }
                        td { @for a in grant.extra.to_vec() { span.tag.spark { (a.as_str()) } } }
                        td.act {
                            form method="post" action=(base) {
                                (viewer.csrf_field())
                                input type="hidden" name="kind" value=(kind);
                                input type="hidden" name="id" value=(id);
                                input type="hidden" name="preset" value="";
                                button.small.danger type="submit" { "Remove" }
                            }
                        }
                    }
                }
                @if grants.is_empty() { tr.empty { td colspan="4" { "No grants." } } }
            }
        }
        h2 { "Grant access" }
        form method="post" action=(base) {
            (viewer.csrf_field())
            div.row.actions {
                label.field { "Who"
                    select name="kind" {
                        option value="user" { "user or service account" }
                        @if !teams.is_empty() { option value="team" { "team" } }
                    }
                }
                label.field { "Name"
                    input name="name" required list="teams" placeholder="username or team";
                }
                label.field { "Preset"
                    select name="preset" {
                        option value="" { "none" }
                        @for preset in Preset::ALL {
                            option value=(preset.as_str()) selected[preset == Preset::Writer] { (preset.as_str()) }
                        }
                    }
                }
            }
            @if !teams.is_empty() {
                datalist #teams { @for team in &teams { option value=(team.name) {} } }
            }
            fieldset {
                legend { "Advanced: extra actions" }
                div.checks {
                    @for action in ADVANCED {
                        label { input type="checkbox" name="extra" value=(action.as_str()); (action.as_str()) }
                    }
                }
            }
            div.actions { button.primary type="submit" { "Grant" } }
        }
        h2 { "Presets" }
        table.list {
            thead { tr { th { "Preset" } th { "Lore actions" } th { "For" } } }
            tbody {
                tr { td { "reader" } td { "read" } td.muted { "clone and browse" } }
                tr { td { "writer" } td { "write" } td.muted { "push to unprotected branches, take locks" } }
                tr { td { "maintainer" } td { "write set-protected" } td.muted { "also protect branches" } }
                tr { td { "admin" } td { "write admin" } td.muted { "also release others' locks, manage access" } }
                tr { td { "owner" } td { "write owner" } td.muted { "also delete the repository" } }
            }
        }
        p.muted { code { "push-protected" } " bypasses review on protected branches; give it only to CI service accounts that need it." }
        p.muted { "Changes reach Lore clients within five minutes." }
    })
}

pub async fn access(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((owner, name)): Path<(String, String)>,
    Query(done): Query<Done>,
) -> Response {
    let loaded = match load(&state, &viewer, &owner, &name).await {
        Ok(loaded) if loaded.manages() => loaded,
        Ok(_) => return super::forbidden_page(&viewer, "Only repository admins can manage access."),
        Err(response) => return response,
    };
    access_page(&state, &viewer, &loaded, done.notice()).await
}

/// Adds, changes or removes a grant. The form names the subject by `name` (a username or a
/// team of the repository's organisation) or, from a row's remove button, by `id`.
pub async fn set_access(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((owner, name)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let form = Pairs::parse(&body);
    if let Err(refused) = csrf(&state, &headers, form.get("csrf")) {
        return refused;
    }
    let loaded = match load(&state, &viewer, &owner, &name).await {
        Ok(loaded) if loaded.manages() => loaded,
        Ok(_) => return super::forbidden_page(&viewer, "Only repository admins can manage access."),
        Err(response) => return response,
    };
    let repo = &loaded.repo;
    let preset = Preset::parse(form.get("preset"));
    let extra = form
        .all("extra")
        .into_iter()
        .filter_map(|name| ADVANCED.into_iter().find(|a| a.as_str() == name))
        .fold(ActionSet::EMPTY, ActionSet::with);
    let kind = form.get("kind");
    let target = form.get("name").trim().to_owned();
    let subject_id = if !form.get("id").is_empty() {
        form.get("id").to_owned()
    } else if kind == "team" {
        let org = match orgs::find(state.pool(), &repo.namespace).await {
            Ok(org) => org,
            Err(error) => return server_error(error),
        };
        let team = match org {
            Some(org) => orgs::find_team(state.pool(), &org.id, &target).await,
            None => Ok(None),
        };
        match team {
            Ok(Some(team)) => team.id,
            Ok(None) => return access_page(&state, &viewer, &loaded, Notice::err(format!("No team is named '{target}'."))).await,
            Err(error) => return server_error(error),
        }
    } else {
        match users::find_by_username(state.pool(), &target).await {
            Ok(Some(user)) => user.id,
            Ok(None) => return access_page(&state, &viewer, &loaded, Notice::err(format!("No user is named '{target}'."))).await,
            Err(error) => return server_error(error),
        }
    };
    // Only an Owner may hand out Owner, which includes deleting the repository.
    if preset == Some(Preset::Owner) && !loaded.actions.contains(Action::Owner) {
        return access_page(&state, &viewer, &loaded, Notice::err("Only owners can grant Owner.")).await;
    }
    let subject = if kind == "team" { Subject::Team(&subject_id) } else { Subject::User(&subject_id) };
    match orgs::set_grant(state.pool(), &repo.id, subject, preset, extra).await {
        Ok(()) => {
            let detail = format!("{kind} {subject_id} {} {}", preset.map_or("none", Preset::as_str), extra.names().join(","));
            let _ = forge_store::audit(state.pool(), Some(viewer.id()), "grant.set", &repo.full_name(), &detail).await;
            let removed = preset.is_none() && extra.is_empty();
            done(&format!("/{}/{}/access", repo.namespace, repo.name), if removed { "removed" } else { "saved" })
        }
        Err(OrgError::Database(error)) => server_error(error),
        Err(error) => access_page(&state, &viewer, &loaded, Notice::err(error)).await,
    }
}
