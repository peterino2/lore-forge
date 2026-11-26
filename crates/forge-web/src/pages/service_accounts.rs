//! Service accounts: non-human identities for CI, owned by a person
//! (`/settings/service-accounts`) or an organisation (`/orgs/<org>/service-accounts`). They
//! log the Lore CLI in with client credentials: their name and one of their tokens.

use axum::Form;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use forge_id::api_tokens;
use forge_id::api_tokens::Scope;
use forge_id::users;
use forge_id::users::CreateUserError;
use forge_id::users::User;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use super::Done;
use super::Notice;
use super::Viewer;
use super::csrf;
use super::done;
use super::not_found_page;
use super::orgs;
use super::server_error;
use super::settings;
use super::settings::Pairs;
use crate::AppState;
use crate::pages::auth::CsrfOnly;

/// Whose service accounts a page shows.
enum Owner {
    Person,
    Org(orgs::Membership),
}

struct Place {
    owner: Owner,
    namespace: String,
    base: String,
}

impl Place {
    fn frame(&self, viewer: &Viewer, notice: Notice, body: Markup) -> Response {
        match &self.owner {
            Owner::Person => settings::layout(viewer, settings::Section::ServiceAccounts, "Service accounts", notice, body),
            Owner::Org(m) => orgs::layout(viewer, m, orgs::Tab::ServiceAccounts, notice, body),
        }
    }

    fn manages(&self) -> bool {
        match &self.owner {
            Owner::Person => true,
            Owner::Org(m) => m.manages(),
        }
    }
}

fn personal(viewer: &Viewer) -> Place {
    Place {
        owner: Owner::Person,
        namespace: viewer.session.user.username.clone(),
        base: "/settings/service-accounts".to_owned(),
    }
}

async fn org_place(state: &AppState, viewer: &Viewer, name: &str) -> Result<Place, Response> {
    match orgs::membership(state, viewer, name).await {
        Ok(Some(m)) if m.member() => Ok(Place {
            namespace: m.org.name.clone(),
            base: format!("/orgs/{}/service-accounts", m.org.name),
            owner: Owner::Org(m),
        }),
        Ok(Some(_)) => Err(super::forbidden_page(viewer, "Only members can see this.")),
        Ok(None) => Err(not_found_page(Some(viewer))),
        Err(error) => Err(server_error(error)),
    }
}

async fn list_page(state: &AppState, viewer: &Viewer, place: &Place, notice: Notice) -> Response {
    let accounts = match users::service_accounts(state.pool(), &place.namespace).await {
        Ok(accounts) => accounts,
        Err(error) => return server_error(error),
    };
    place.frame(viewer, notice, html! {
        table.list {
            thead { tr { th { "Name" } th { "Display name" } } }
            tbody {
                @for account in &accounts {
                    tr {
                        td { a href={ (place.base) "/" (account.id) } { (account.username) } }
                        td { (account.display_name) }
                    }
                }
                @if accounts.is_empty() { tr.empty { td colspan="2" { "No service accounts." } } }
            }
        }
        @if place.manages() {
            form.row method="post" action=(place.base) {
                (viewer.csrf_field())
                label { "Name" input name="name" required maxlength="39" placeholder="ci"; }
                label { "Display name" input name="display_name" maxlength="100" placeholder="Build agent"; }
                button.primary type="submit" { "Create" }
            }
            p.muted { "A service account is named " code { (place.namespace) ".<name>" } ". Grant it access on each repository's access page." }
        }
    })
}

async fn account_page(state: &AppState, viewer: &Viewer, place: &Place, account: &User, notice: Notice, secret: Option<&str>) -> Response {
    let tokens = match api_tokens::list(state.pool(), &account.id).await {
        Ok(tokens) => tokens,
        Err(error) => return server_error(error),
    };
    let base = format!("{}/{}", place.base, account.id);
    let remote = super::lore_remote(state);
    place.frame(viewer, notice, html! {
        h2 { a href=(place.base) { "Service accounts" } " / " (account.username) }
        dl.kv {
            dt { "Client ID" } dd { code { (account.username) } }
            dt { "Name" } dd { (account.display_name) }
            dt { "ID" } dd.muted { (account.id) }
        }
        @if place.manages() {
            h2 { "Secrets" }
            (settings::token_section(viewer, &tokens, &format!("{base}/tokens"), &[Scope::Lore], secret))
            pre { code { "LORE_CLIENT_SECRET=<secret> lore auth login --client-id " (account.username) " " (remote) } }
            div.rule {}
            form method="post" action={ (base) "/delete" } {
                (viewer.csrf_field())
                button.danger type="submit" { "Delete service account" }
                span.muted { "  Its secrets, logins and grants go with it." }
            }
        } @else {
            p.muted { "Only organisation owners manage its secrets." }
        }
    })
}

/// The service account `id`, if it belongs to the place.
async fn find(state: &AppState, place: &Place, id: &str) -> Result<Option<User>, forge_store::sqlx::Error> {
    let owner = users::service_account_owner(state.pool(), id).await?;
    if !owner.is_some_and(|owner| owner.eq_ignore_ascii_case(&place.namespace)) {
        return Ok(None);
    }
    users::get(state.pool(), id).await
}

// Handlers, each in a personal and an organisation form -------------------------------------

#[derive(Deserialize)]
pub struct CreateForm {
    csrf: String,
    name: String,
    #[serde(default)]
    display_name: String,
}

async fn create(state: &AppState, viewer: &Viewer, place: &Place, headers: &HeaderMap, form: CreateForm) -> Response {
    if let Err(refused) = csrf(state, headers, &form.csrf) {
        return refused;
    }
    if !place.manages() {
        return super::forbidden_page(viewer, "Only organisation owners can do this.");
    }
    let name = form.name.trim();
    let display_name = if form.display_name.trim().is_empty() { name } else { form.display_name.trim() };
    match users::create_service_account(state.pool(), &place.namespace, name, display_name, viewer.id()).await {
        Ok(account) => done(&format!("{}/{}", place.base, account.id), "created"),
        Err(CreateUserError::Database(error)) => server_error(error),
        Err(error) => list_page(state, viewer, place, Notice::err(error)).await,
    }
}

async fn show(state: &AppState, viewer: &Viewer, place: &Place, id: &str, notice: Notice) -> Response {
    match find(state, place, id).await {
        Ok(Some(account)) => account_page(state, viewer, place, &account, notice, None).await,
        Ok(None) => not_found_page(Some(viewer)),
        Err(error) => server_error(error),
    }
}

async fn create_secret(state: &AppState, viewer: &Viewer, place: &Place, id: &str, headers: &HeaderMap, form: Pairs) -> Response {
    if let Err(refused) = csrf(state, headers, form.get("csrf")) {
        return refused;
    }
    if !place.manages() {
        return super::forbidden_page(viewer, "Only organisation owners can do this.");
    }
    let account = match find(state, place, id).await {
        Ok(Some(account)) => account,
        Ok(None) => return not_found_page(Some(viewer)),
        Err(error) => return server_error(error),
    };
    let (name, _, days) = settings::token_request(&form);
    match api_tokens::create(state.pool(), &account.id, &name, &[Scope::Lore], days, viewer.id()).await {
        Ok(new) => account_page(state, viewer, place, &account, Notice::Ok("Secret created."), Some(&new.secret)).await,
        Err(api_tokens::TokenError::Database(error)) => server_error(error),
        Err(error) => account_page(state, viewer, place, &account, Notice::err(error), None).await,
    }
}

async fn revoke_secret(state: &AppState, viewer: &Viewer, place: &Place, id: &str, token: &str, headers: &HeaderMap, form: CsrfOnly) -> Response {
    if let Err(refused) = csrf(state, headers, &form.csrf) {
        return refused;
    }
    if !place.manages() {
        return super::forbidden_page(viewer, "Only organisation owners can do this.");
    }
    match find(state, place, id).await {
        Ok(Some(account)) => match api_tokens::revoke(state.pool(), &account.id, token, viewer.id()).await {
            Ok(_) => done(&format!("{}/{}", place.base, account.id), "revoked"),
            Err(error) => server_error(error),
        },
        Ok(None) => not_found_page(Some(viewer)),
        Err(error) => server_error(error),
    }
}

async fn delete(state: &AppState, viewer: &Viewer, place: &Place, id: &str, headers: &HeaderMap, form: CsrfOnly) -> Response {
    if let Err(refused) = csrf(state, headers, &form.csrf) {
        return refused;
    }
    if !place.manages() {
        return super::forbidden_page(viewer, "Only organisation owners can do this.");
    }
    match find(state, place, id).await {
        Ok(Some(account)) => match users::delete_service_account(state.pool(), &account.id, viewer.id()).await {
            Ok(()) => done(&place.base, "deleted"),
            Err(error) => server_error(error),
        },
        Ok(None) => not_found_page(Some(viewer)),
        Err(error) => server_error(error),
    }
}

pub async fn personal_list(State(state): State<AppState>, viewer: Viewer, Query(d): Query<Done>) -> Response {
    let place = personal(&viewer);
    list_page(&state, &viewer, &place, d.notice()).await
}

pub async fn personal_create(State(state): State<AppState>, viewer: Viewer, headers: HeaderMap, Form(form): Form<CreateForm>) -> Response {
    let place = personal(&viewer);
    create(&state, &viewer, &place, &headers, form).await
}

pub async fn personal_show(State(state): State<AppState>, viewer: Viewer, Path(id): Path<String>, Query(d): Query<Done>) -> Response {
    let place = personal(&viewer);
    show(&state, &viewer, &place, &id, d.notice()).await
}

pub async fn personal_secret(State(state): State<AppState>, viewer: Viewer, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let place = personal(&viewer);
    create_secret(&state, &viewer, &place, &id, &headers, Pairs::parse(&body)).await
}

pub async fn personal_revoke(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, token)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    let place = personal(&viewer);
    revoke_secret(&state, &viewer, &place, &id, &token, &headers, form).await
}

pub async fn personal_delete(State(state): State<AppState>, viewer: Viewer, Path(id): Path<String>, headers: HeaderMap, Form(form): Form<CsrfOnly>) -> Response {
    let place = personal(&viewer);
    delete(&state, &viewer, &place, &id, &headers, form).await
}

pub async fn org_list(State(state): State<AppState>, viewer: Viewer, Path(org): Path<String>, Query(d): Query<Done>) -> Response {
    match org_place(&state, &viewer, &org).await {
        Ok(place) => list_page(&state, &viewer, &place, d.notice()).await,
        Err(response) => response,
    }
}

pub async fn org_create(State(state): State<AppState>, viewer: Viewer, Path(org): Path<String>, headers: HeaderMap, Form(form): Form<CreateForm>) -> Response {
    match org_place(&state, &viewer, &org).await {
        Ok(place) => create(&state, &viewer, &place, &headers, form).await,
        Err(response) => response,
    }
}

pub async fn org_show(State(state): State<AppState>, viewer: Viewer, Path((org, id)): Path<(String, String)>, Query(d): Query<Done>) -> Response {
    match org_place(&state, &viewer, &org).await {
        Ok(place) => show(&state, &viewer, &place, &id, d.notice()).await,
        Err(response) => response,
    }
}

pub async fn org_secret(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    match org_place(&state, &viewer, &org).await {
        Ok(place) => create_secret(&state, &viewer, &place, &id, &headers, Pairs::parse(&body)).await,
        Err(response) => response,
    }
}

pub async fn org_revoke(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((org, id, token)): Path<(String, String, String)>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    match org_place(&state, &viewer, &org).await {
        Ok(place) => revoke_secret(&state, &viewer, &place, &id, &token, &headers, form).await,
        Err(response) => response,
    }
}

pub async fn org_delete(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    match org_place(&state, &viewer, &org).await {
        Ok(place) => delete(&state, &viewer, &place, &id, &headers, form).await,
        Err(response) => response,
    }
}
