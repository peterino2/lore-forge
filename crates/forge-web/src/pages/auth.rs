//! Getting in: first-run setup, sign-in by password or provider, signup, sign-out, and the
//! device approval page `lore auth login` opens.

use axum::Extension;
use axum::Form;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Redirect;
use axum::response::Response;
use forge_id::instance;
use forge_id::instance::SignupMode;
use forge_id::invites;
use forge_id::invites::InviteError;
use forge_id::oauth::Intent;
use forge_id::oauth::Provider;
use forge_id::sessions;
use forge_id::sessions::AuthMethod;
use forge_id::users;
use forge_id::users::CreateUserError;
use forge_id::users::InstanceRole;
use forge_id::users::NewUser;
use forge_id::users::User;
use forge_store::sqlx;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use super::Notice;
use super::Viewer;
use super::ago;
use super::csrf;
use super::csrf_field;
use super::local_path;
use super::login_redirect;
use super::narrow;
use super::panel;
use super::public;
use super::server_error;
use crate::AppState;
use crate::security::CsrfToken;
use crate::security::MaybeSession;
use crate::security::session_cookie_name;
use crate::security::set_cookie;

/// The settings key that marks first-run setup as done. Its primary key makes concurrent
/// setups race safely: only one insert wins.
const SETUP_DONE: &str = "setup.completed";

pub async fn needs_setup(state: &AppState) -> Result<bool, sqlx::Error> {
    Ok(users::count(state.pool()).await? == 0)
}

fn user_agent(headers: &HeaderMap) -> &str {
    headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("")
}

/// Creates a session for `user` and answers a redirect to `next` that sets its cookie.
async fn sign_in(
    state: &AppState,
    user: &User,
    method: AuthMethod,
    headers: &HeaderMap,
    persistent: bool,
    next: &str,
) -> Response {
    match sessions::create(state.pool(), user, method, user_agent(headers), persistent).await {
        Ok(new) => {
            let mut response = Redirect::to(next).into_response();
            let max_age = persistent.then_some(sessions::PERSISTENT_IDLE_SECS);
            response
                .headers_mut()
                .append(header::SET_COOKIE, set_cookie(state, &session_cookie_name(state), &new.token, max_age));
            response
        }
        Err(error) => server_error(error),
    }
}

fn account_fields(username: &str, display_name: &str) -> Markup {
    html! {
        label { "Username" input name="username" required autocomplete="username" maxlength="39" value=(username); }
        label { "Display name" input name="display_name" required maxlength="100" value=(display_name); }
        label { "Password" input type="password" name="password" required minlength=(forge_id::password::MIN_LENGTH) autocomplete="new-password"; }
        label { "Confirm password" input type="password" name="password_confirm" required autocomplete="new-password"; }
    }
}

// First-run setup ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct AccountForm {
    csrf: String,
    username: String,
    display_name: String,
    password: String,
    password_confirm: String,
}

fn setup_page(csrf: &CsrfToken, notice: Notice, username: &str, display_name: &str) -> Response {
    public(notice.status(), "Set up", csrf, panel("Set up lore-forge", html! {
        p.muted { "Create the owner account. Available until the first account exists." }
        (notice.render())
        form.stack method="post" action="/setup" {
            (csrf_field(csrf))
            (account_fields(username, display_name))
            button.primary type="submit" { "Create owner" }
        }
    }))
}

pub async fn setup_form(State(state): State<AppState>, Extension(csrf): Extension<CsrfToken>) -> Response {
    match needs_setup(&state).await {
        Ok(true) => setup_page(&csrf, Notice::None, "", ""),
        Ok(false) => Redirect::to("/login").into_response(),
        Err(error) => server_error(error),
    }
}

pub async fn setup(
    State(state): State<AppState>,
    Extension(csrf_token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<AccountForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    if form.password != form.password_confirm {
        return setup_page(&csrf_token, Notice::err("The passwords do not match."), &form.username, &form.display_name);
    }
    let claimed = sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?)")
        .bind(SETUP_DONE)
        .bind(forge_store::now().to_string())
        .execute(state.pool())
        .await;
    match claimed {
        Ok(_) => {}
        Err(error) if forge_store::is_unique_violation(&error) => return Redirect::to("/login").into_response(),
        Err(error) => return server_error(error),
    }
    let created = users::create(state.pool(), NewUser {
        username: form.username.trim(),
        display_name: &form.display_name,
        password: Some(&form.password),
        role: InstanceRole::Owner,
    })
    .await;
    match created {
        Ok(user) => sign_in(&state, &user, AuthMethod::Password, &headers, true, "/").await,
        Err(error) => {
            // Let setup be retried.
            let _ = sqlx::query("DELETE FROM settings WHERE key = ?").bind(SETUP_DONE).execute(state.pool()).await;
            match error {
                CreateUserError::Database(error) => server_error(error),
                other => setup_page(&csrf_token, Notice::err(other), &form.username, &form.display_name),
            }
        }
    }
}

// Sign-in -----------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct NextQuery {
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    csrf: String,
    username: String,
    password: String,
    #[serde(default)]
    stay_signed_in: Option<String>,
    #[serde(default)]
    next: Option<String>,
}

async fn login_page(state: &AppState, csrf: &CsrfToken, next: &str, notice: Notice, username: &str) -> Response {
    let status = if matches!(notice, Notice::Err(_)) { StatusCode::UNAUTHORIZED } else { StatusCode::OK };
    let providers = match state.oauth().enabled().await {
        Ok(providers) => providers,
        Err(error) => return server_error(error),
    };
    let signup = instance::signup_mode(state.pool()).await.unwrap_or(SignupMode::Closed);
    public(status, "Sign in", csrf, panel("Sign in", html! {
        (notice.render())
        form.stack method="post" action="/login" {
            // Enter in a field submits the first button: make that the password sign-in.
            button.visually-hidden type="submit" tabindex="-1" aria-hidden="true" { "Sign in" }
            (csrf_field(csrf))
            input type="hidden" name="next" value=(next);
            label { "Username" input name="username" required autocomplete="username" value=(username); }
            label { "Password" input type="password" name="password" required autocomplete="current-password"; }
            label.check { input type="checkbox" name="stay_signed_in" value="on" checked; "Stay signed in" }
            button.primary type="submit" { "Sign in" }
            @if !providers.is_empty() {
                div.rule {}
                div.providers {
                    @for provider in &providers {
                        button class=(provider.as_str()) type="submit" formnovalidate
                            formaction={ "/oauth/" (provider.as_str()) "/start" } {
                            "Sign in with " (provider.label())
                        }
                    }
                }
            }
        }
        @if signup == SignupMode::Open {
            div.rule {}
            p { "No account? " a href="/signup" { "Sign up" } }
        }
    }))
}

pub async fn login_form(
    State(state): State<AppState>,
    MaybeSession(session): MaybeSession,
    Extension(csrf): Extension<CsrfToken>,
    Query(query): Query<NextQuery>,
) -> Response {
    match needs_setup(&state).await {
        Ok(true) => return Redirect::to("/setup").into_response(),
        Ok(false) => {}
        Err(error) => return server_error(error),
    }
    let next = local_path(query.next.as_deref());
    if session.is_some() {
        return Redirect::to(next).into_response();
    }
    login_page(&state, &csrf, next, Notice::None, "").await
}

pub async fn login(
    State(state): State<AppState>,
    Extension(csrf_token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let next = local_path(form.next.as_deref()).to_owned();
    let username = form.username.trim();
    if let Some(wait) = state.limiter().blocked(username) {
        let message = format!("Too many failed attempts. Try again in {} minutes.", (wait + 59) / 60);
        return login_page(&state, &csrf_token, &next, Notice::Err(message), username).await;
    }
    let user = match users::authenticate(state.pool(), username, &form.password).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            state.limiter().failed(username);
            let _ = forge_store::audit(state.pool(), None, "session.failed", username, "password").await;
            return login_page(&state, &csrf_token, &next, Notice::err("Wrong username or password."), username).await;
        }
        Err(error) => return server_error(error),
    };
    state.limiter().succeeded(username);
    sign_in(&state, &user, AuthMethod::Password, &headers, form.stay_signed_in.is_some(), &next).await
}

#[derive(Deserialize)]
pub struct CsrfOnly {
    pub csrf: String,
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap, Form(form): Form<CsrfOnly>) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let name = session_cookie_name(&state);
    if let Some(token) = crate::security::read_cookie(&headers, &name)
        && let Err(error) = sessions::revoke_token(state.pool(), &token).await
    {
        return server_error(error);
    }
    let mut response = Redirect::to("/login").into_response();
    response.headers_mut().append(header::SET_COOKIE, set_cookie(&state, &name, "", Some(0)));
    response
}

// Signup ------------------------------------------------------------------------------------

fn signup_page(csrf: &CsrfToken, action: &str, notice: Notice, username: &str, display_name: &str) -> Response {
    public(notice.status(), "Sign up", csrf, panel("Create an account", html! {
        (notice.render())
        form.stack method="post" action=(action) {
            (csrf_field(csrf))
            (account_fields(username, display_name))
            button.primary type="submit" { "Create account" }
        }
        div.rule {}
        p { "Have an account? " a href="/login" { "Sign in" } }
    }))
}

fn signup_closed(csrf: &CsrfToken, text: &str) -> Response {
    public(StatusCode::FORBIDDEN, "Sign up", csrf, panel("Sign up", html! {
        p { (text) }
        p { a href="/login" { "Sign in" } }
    }))
}

/// Whether the key opens signup: the instance must not be closed, and the key usable.
async fn usable_invite(state: &AppState, key: &str) -> Result<bool, sqlx::Error> {
    if instance::signup_mode(state.pool()).await? == SignupMode::Closed {
        return Ok(false);
    }
    Ok(invites::find(state.pool(), key).await?.is_some_and(|invite| invite.usable()))
}

pub async fn signup_form(State(state): State<AppState>, Extension(csrf): Extension<CsrfToken>) -> Response {
    match instance::signup_mode(state.pool()).await {
        Ok(SignupMode::Open) => signup_page(&csrf, "/signup", Notice::None, "", ""),
        Ok(SignupMode::Invite) => signup_closed(&csrf, "Signup needs an invite link. Ask an admin for one."),
        Ok(SignupMode::Closed) => signup_closed(&csrf, "Signup is closed. Ask an admin for an account."),
        Err(error) => server_error(error),
    }
}

pub async fn signup_invite_form(
    State(state): State<AppState>,
    Extension(csrf): Extension<CsrfToken>,
    Path(key): Path<String>,
) -> Response {
    match usable_invite(&state, &key).await {
        Ok(true) => signup_page(&csrf, &format!("/signup/{key}"), Notice::None, "", ""),
        Ok(false) => signup_closed(&csrf, "This invite is not valid any more."),
        Err(error) => server_error(error),
    }
}

async fn create_account(
    state: &AppState,
    csrf_token: &CsrfToken,
    headers: &HeaderMap,
    form: AccountForm,
    key: Option<&str>,
) -> Response {
    if let Err(refused) = csrf(state, headers, &form.csrf) {
        return refused;
    }
    let action = key.map_or_else(|| "/signup".to_owned(), |key| format!("/signup/{key}"));
    let again = |notice: Notice| signup_page(csrf_token, &action, notice, &form.username, &form.display_name);
    if form.password != form.password_confirm {
        return again(Notice::err("The passwords do not match."));
    }
    let new = NewUser {
        username: form.username.trim(),
        display_name: &form.display_name,
        password: Some(&form.password),
        role: InstanceRole::Member,
    };
    let created = match key {
        Some(key) => {
            if !matches!(usable_invite(state, key).await, Ok(true)) {
                return signup_closed(csrf_token, "This invite is not valid any more.");
            }
            invites::sign_up(state.pool(), key, new).await
        }
        None => match instance::signup_mode(state.pool()).await {
            Ok(SignupMode::Open) => users::create(state.pool(), new).await.map_err(InviteError::from),
            Ok(_) => return signup_closed(csrf_token, "Signup is closed."),
            Err(error) => return server_error(error),
        },
    };
    match created {
        Ok(user) => sign_in(state, &user, AuthMethod::Password, headers, true, "/").await,
        Err(InviteError::Database(error) | InviteError::User(CreateUserError::Database(error))) => server_error(error),
        Err(InviteError::Unusable) => signup_closed(csrf_token, "This invite is not valid any more."),
        Err(other) => again(Notice::err(other)),
    }
}

pub async fn signup(
    State(state): State<AppState>,
    Extension(csrf_token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<AccountForm>,
) -> Response {
    create_account(&state, &csrf_token, &headers, form, None).await
}

pub async fn signup_invite(
    State(state): State<AppState>,
    Extension(csrf_token): Extension<CsrfToken>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Form(form): Form<AccountForm>,
) -> Response {
    create_account(&state, &csrf_token, &headers, form, Some(&key)).await
}

// Provider sign-in --------------------------------------------------------------------------

pub fn callback_url(state: &AppState, provider: Provider) -> String {
    state.issuer().config().url(&format!("/oauth/{}/callback", provider.as_str()))
}

#[derive(Deserialize)]
pub struct StartForm {
    csrf: String,
    #[serde(default)]
    stay_signed_in: Option<String>,
    #[serde(default)]
    next: Option<String>,
}

/// A start must be a POST from the sign-in form; anything else goes back to it.
pub async fn oauth_start_get() -> Response {
    Redirect::to("/login").into_response()
}

pub async fn oauth_start(
    State(state): State<AppState>,
    Extension(csrf_token): Extension<CsrfToken>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Form(form): Form<StartForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let next = local_path(form.next.as_deref()).to_owned();
    let Some(provider) = Provider::parse(&provider) else {
        return login_page(&state, &csrf_token, &next, Notice::err("Unknown sign-in provider."), "").await;
    };
    let redirect_uri = callback_url(&state, provider);
    let persistent = form.stay_signed_in.is_some();
    match state.oauth().start(provider, Intent::SignIn, None, None, &next, persistent, &redirect_uri).await {
        Ok(url) => Redirect::to(&url).into_response(),
        Err(error) => login_page(&state, &csrf_token, &next, Notice::err(error), "").await,
    }
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub async fn oauth_callback(
    State(state): State<AppState>,
    MaybeSession(session): MaybeSession,
    Extension(csrf_token): Extension<CsrfToken>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let Some(provider) = Provider::parse(&provider) else {
        return super::not_found_page(None);
    };
    let failed = |message: String| async {
        // A link attempt from settings goes back there; a sign-in to the sign-in page.
        match &session {
            Some(session) => {
                let viewer = Viewer { session: session.clone(), csrf: csrf_token.clone() };
                super::settings::providers_page(&state, &viewer, Notice::Err(message)).await
            }
            None => login_page(&state, &csrf_token, "/", Notice::Err(message), "").await,
        }
    };
    if query.error.is_some() {
        return failed(format!("{} sign-in was cancelled.", provider.label())).await;
    }
    let (Some(code), Some(flow_state)) = (query.code, query.state) else {
        return failed("The provider's answer was incomplete.".to_owned()).await;
    };
    let finished = match state.oauth().finish(provider, &flow_state, &code, &callback_url(&state, provider)).await {
        Ok(finished) => finished,
        Err(forge_id::oauth::OAuthError::Database(error)) => return server_error(error),
        Err(error) => return failed(error.to_string()).await,
    };
    match finished.intent {
        Intent::SignIn => {
            let user_id = match state.oauth().linked_user(&finished.identity).await {
                Ok(user_id) => user_id,
                Err(error) => return server_error(error),
            };
            let user = match user_id {
                Some(id) => users::get(state.pool(), &id).await,
                None => Ok(None),
            };
            match user {
                Ok(Some(user)) if !user.disabled && !user.service => {
                    let next = local_path(Some(&finished.next)).to_owned();
                    sign_in(&state, &user, AuthMethod::Provider, &headers, finished.persistent, &next).await
                }
                Ok(_) => {
                    let message = format!(
                        "No account is linked to that {} account. Sign in with your password, then link it in Settings.",
                        provider.label()
                    );
                    login_page(&state, &csrf_token, "/", Notice::Err(message), "").await
                }
                Err(error) => server_error(error),
            }
        }
        Intent::Link => {
            // Only the session that started the link may finish it, so a link started by
            // someone else cannot attach their provider account to this one.
            let Some(session) = session.as_ref().filter(|s| {
                Some(&s.id) == finished.session_id.as_ref() && Some(&s.user.id) == finished.user_id.as_ref()
            }) else {
                return failed("This link was started in another session. Start again from Settings.".to_owned()).await;
            };
            match state.oauth().link(&session.user.id, &finished.identity).await {
                Ok(()) => super::done("/settings/providers", "linked"),
                Err(forge_id::oauth::OAuthError::Database(error)) => server_error(error),
                Err(error) => failed(error.to_string()).await,
            }
        }
    }
}

// Device approval ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DeviceQuery {
    user_code: Option<String>,
}

#[derive(Deserialize)]
pub struct DeviceForm {
    csrf: String,
    user_code: String,
    decision: String,
}

pub async fn device_form(
    State(state): State<AppState>,
    MaybeSession(session): MaybeSession,
    Extension(csrf_token): Extension<CsrfToken>,
    Query(query): Query<DeviceQuery>,
) -> Response {
    let code = query.user_code.as_deref().map(str::trim).filter(|code| !code.is_empty());
    let Some(session) = session else {
        let next = match code {
            Some(code) => {
                let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("user_code", code).finish();
                format!("/device?{query}")
            }
            None => "/device".to_owned(),
        };
        return login_redirect(&next);
    };
    let viewer = Viewer { session, csrf: csrf_token };
    let chrome = || viewer.chrome(super::Nav::None);
    let Some(code) = code else {
        return narrow(StatusCode::OK, "Sign in a device", chrome(), panel("Sign in a Lore client", html! {
            p { "Enter the code your terminal shows." }
            form.stack method="get" action="/device" {
                label { "Code" input name="user_code" required autocomplete="off" placeholder="XXXX-XXXX"; }
                button.primary type="submit" { "Continue" }
            }
        }));
    };
    let request = match state.issuer().pending_device_request(code).await {
        Ok(request) => request,
        Err(error) => return server_error(error),
    };
    let Some(request) = request else {
        return narrow(StatusCode::NOT_FOUND, "Unknown code", chrome(), panel("Unknown code", html! {
            p { "The code expired or was already used. Run " code { "lore auth login" } " again." }
        }));
    };
    narrow(StatusCode::OK, "Approve sign-in", chrome(), panel("Approve sign-in", html! {
        p { "Sign a Lore client in as " strong { (viewer.session.user.username) } "?" }
        p.muted { "Check that your terminal shows:" }
        p.big { (request.user_code) }
        dl.kv {
            dt { "Client" } dd { (request.requested_by) }
            dt { "Requested" } dd { (ago(request.created_at)) }
        }
        p.warn { "The client gets your access to every repository until you sign it out. Deny if you did not just run lore auth login." }
        form.actions method="post" action="/device" {
            (viewer.csrf_field())
            input type="hidden" name="user_code" value=(request.user_code);
            button.primary type="submit" name="decision" value="approve" { "Approve" }
            button.danger type="submit" name="decision" value="deny" { "Deny" }
        }
    }))
}

pub async fn device_decide(
    State(state): State<AppState>,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<DeviceForm>,
) -> Response {
    if let Err(refused) = csrf(&state, &headers, &form.csrf) {
        return refused;
    }
    let approve = form.decision == "approve";
    let decided = match state.issuer().decide_device_request(&form.user_code, viewer.id(), approve).await {
        Ok(decided) => decided,
        Err(error) => return server_error(error),
    };
    let body = match (decided, approve) {
        (false, _) => panel("Code expired", html! { p { "Run " code { "lore auth login" } " again." } }),
        (true, true) => panel("Client signed in", html! { p { "Return to your terminal." } }),
        (true, false) => panel("Sign-in denied", html! { p { "The client was not signed in." } }),
    };
    narrow(StatusCode::OK, "Device sign-in", viewer.chrome(super::Nav::None), body)
}
