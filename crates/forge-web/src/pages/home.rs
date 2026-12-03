//! The dashboard: the signed-in person's repositories and organisations.

use axum::extract::Query;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Redirect;
use axum::response::Response;
use forge_access::ActionSet;
use forge_access::repos::Repo;
use maud::Markup;
use maud::html;

use super::Done;
use super::Nav;
use super::Viewer;
use super::lore_remote;
use super::page;
use super::server_error;
use crate::AppState;

/// The strongest preset-like label for a set of actions, for lists.
pub fn access_tag(actions: ActionSet) -> Markup {
    use forge_access::Action;
    let (label, class) = if actions.contains(Action::Owner) {
        ("owner", "forge")
    } else if actions.contains(Action::Admin) {
        ("admin", "spark")
    } else if actions.contains(Action::SetProtected) {
        ("maintain", "green")
    } else if actions.contains(Action::Write) {
        ("write", "green")
    } else {
        ("read", "dim")
    };
    html! { span class={ "tag " (class) } { (label) } }
}

pub fn repo_table(repos: &[(Repo, ActionSet)], empty: &str) -> Markup {
    html! {
        table.list {
            thead { tr { th { "Repository" } th { "Access" } th { "Actions" } } }
            tbody {
                @for (repo, actions) in repos {
                    tr {
                        td { a href={ "/" (repo.namespace) "/" (repo.name) } { (repo.full_name()) } }
                        td { (access_tag(*actions)) }
                        td.muted { (actions.names().join(" ")) }
                    }
                }
                @if repos.is_empty() { tr.empty { td colspan="3" { (empty) } } }
            }
        }
    }
}

pub async fn home(State(state): State<AppState>, viewer: Result<Viewer, Response>, Query(done): Query<Done>) -> Response {
    match super::auth::needs_setup(&state).await {
        Ok(true) => return Redirect::to("/setup").into_response(),
        Ok(false) => {}
        Err(error) => return server_error(error),
    }
    let viewer = match viewer {
        Ok(viewer) => viewer,
        Err(redirect) => return redirect,
    };
    let pool = state.pool();
    let (repos, orgs) = match tokio::try_join!(
        forge_access::repos::list_for_user(pool, viewer.id()),
        forge_access::orgs::list_for_user(pool, viewer.id()),
    ) {
        Ok(found) => found,
        Err(error) => return server_error(error),
    };
    let remote = lore_remote(&state);
    let username = &viewer.session.user.username;
    page(StatusCode::OK, "Repositories", viewer.chrome(Nav::Repos), html! {
        h1 { "Your repositories" }
        (done.notice().render())
        div.split {
            div {
                nav.side {
                    div.label { "Namespaces" }
                    a href={ "/" (username) } { (username) }
                    @for (org, _) in &orgs { a href={ "/" (org.name) } { (org.name) } }
                    a href="/orgs" { span.muted { "+ organisation" } }
                }
            }
            div {
                (repo_table(&repos, "No repositories yet."))
                div.actions { a.btn.primary href="/new" { "New repository" } }
                (super::panel("Lore CLI", html! {
                    p.muted { "Sign the CLI in through this site, then clone a repository, or create one here or with the CLI." }
                    pre { code {
                        "lore auth login " (remote) "\n"
                        "lore repository create " (remote) "/" (username) "/my-game\n"
                        "lore clone " (remote) "/" (username) "/my-game"
                    } }
                }))
                (super::panel("Desktop client", html! {
                    p.muted {
                        "A tray app that keeps workspaces in sync. "
                        a href="/download" { "Download it for Linux or Windows" } "."
                    }
                }))
            }
        }
    })
}
