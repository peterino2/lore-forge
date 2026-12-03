//! Creating a repository from the web UI, at `/new`.
//!
//! lore-forge asks `loreserver` to create the repository as the signed-in user, with a
//! minute-long login token from [`forge_id::Issuer::create_token`]. `loreserver` asks the
//! registry before it stores anything, as for `lore repository create`, so the namespace
//! rules are applied in one place; the checks here only answer the form sooner.

use axum::Form;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use forge_access::names;
use forge_access::repos;
use forge_access::repos::RegistryError;
use forge_lore::reader::CreateError;
use maud::html;
use serde::Deserialize;

use super::Nav;
use super::Notice;
use super::Viewer;
use super::csrf;
use super::done;
use super::page;
use super::server_error;
use crate::AppState;

/// The default branch offered when the form has none.
const DEFAULT_BRANCH: &str = "main";

#[derive(Deserialize, Default)]
pub struct NewQuery {
    owner: Option<String>,
}

#[derive(Deserialize)]
pub struct NewForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    branch: String,
}

/// What the form shows: the values last entered.
struct Values<'a> {
    owner: &'a str,
    name: &'a str,
    branch: &'a str,
}

async fn new_page(state: &AppState, viewer: &Viewer, notice: Notice, values: Values<'_>) -> Response {
    let owners = match repos::creatable_namespaces(state.pool(), viewer.id()).await {
        Ok(owners) => owners,
        Err(error) => return server_error(error),
    };
    let remote = super::lore_remote(state);
    let username = &viewer.session.user.username;
    page(notice.status(), "New repository", viewer.chrome(Nav::Repos), html! {
        h1 { "New repository" }
        (notice.render())
        (super::panel("Repository", html! {
            form.stack method="post" action="/new" {
                (viewer.csrf_field())
                label { "Owner"
                    select name="owner" required {
                        @for owner in &owners {
                            option value=(owner) selected[owner.eq_ignore_ascii_case(values.owner)] { (owner) }
                        }
                    }
                }
                label { "Name"
                    input name="name" required maxlength="100" autofocus placeholder="my-game" value=(values.name);
                }
                label { "Default branch"
                    input name="branch" required maxlength="100" value=(values.branch);
                }
                div.actions { button.primary type="submit" { "Create repository" } }
            }
            p.muted { "Names may contain letters, digits, '-', '_' and '.', and may not start with '.'. The name and the default branch are fixed once created." }
        }))
        (super::panel("Lore CLI", html! {
            p.muted { "The same, from the command line:" }
            pre { code { "lore repository create " (remote) "/" (username) "/my-game" } }
        }))
    })
}

pub async fn form(State(state): State<AppState>, viewer: Viewer, Query(query): Query<NewQuery>) -> Response {
    let owner = query.owner.unwrap_or_default();
    new_page(&state, &viewer, Notice::None, Values { owner: &owner, name: "", branch: DEFAULT_BRANCH }).await
}

pub async fn create(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<NewForm>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let owner = form.owner.trim();
    let name = form.name.trim();
    let branch = match form.branch.trim() {
        "" => DEFAULT_BRANCH,
        branch => branch,
    };
    let values = Values { owner, name, branch };
    let full_name = format!("{owner}/{name}");
    if let Err(error) = names::check_branch_name(branch) {
        return new_page(&state, &viewer, Notice::err(error), values).await;
    }
    match repos::check_create(state.pool(), viewer.id(), &full_name).await {
        Ok(()) => {}
        Err(RegistryError::Database(error)) => return server_error(error),
        Err(RegistryError::AlreadyExists) => {
            let notice = Notice::err(format!("{full_name} already exists."));
            return new_page(&state, &viewer, notice, values).await;
        }
        Err(error) => return new_page(&state, &viewer, Notice::err(error), values).await,
    }

    let id = forge_lore::random_id();
    let id_hex = repos::id_from_bytes(&id).expect("16 bytes");
    let token = state.issuer().create_token(&viewer.session.user);
    if let Err(error) = state.lore().create_repository(&token, id, &full_name, branch).await {
        tracing::warn!(repo = %full_name, user = %viewer.id(), "web create refused: {error}");
        // The registry may have recorded the repository before loreserver failed. When
        // loreserver answered that it did not make it, free the name again.
        if error.is_definite()
            && let Err(abandon_error) = repos::abandon(state.pool(), viewer.id(), &id_hex).await
        {
            return server_error(abandon_error);
        }
        let message = match error {
            CreateError::Unavailable(_) => format!(
                "The Lore server did not answer, so {full_name} may or may not have been created. Look for it in your repositories before trying again."
            ),
            CreateError::AlreadyExists(_) => format!("{full_name} already exists."),
            CreateError::Refused(reason) => format!("The Lore server refused to create {full_name}: {reason}"),
            CreateError::Other(reason) => format!("The Lore server could not create {full_name}: {reason}"),
        };
        return new_page(&state, &viewer, Notice::Err(message), values).await;
    }
    // loreserver registered it through the registry, under the namespace's own spelling.
    match repos::get(state.pool(), &id_hex).await {
        Ok(Some(repo)) => done(&format!("/{}/{}", repo.namespace, repo.name), "created"),
        Ok(None) => {
            tracing::error!(repo = %full_name, "loreserver created a repository without registering it");
            let notice = Notice::err(format!(
                "The Lore server created {full_name} without asking lore-forge's registry, so lore-forge does not know it. Check that loreserver's user_url points at lore-forge."
            ));
            new_page(&state, &viewer, notice, values).await
        }
        Err(error) => server_error(error),
    }
}
