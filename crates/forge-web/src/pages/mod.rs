//! Server-rendered pages, and what they share: the layout, the signed-in extractor, notices
//! and formatting.

pub mod admin;
pub mod auth;
pub mod browse;
pub mod graph;
pub mod home;
pub mod orgs;
pub mod repos;
pub mod service_accounts;
pub mod settings;

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header;
use axum::http::request::Parts;
use axum::response::IntoResponse;
use axum::response::Redirect;
use axum::response::Response;
use forge_id::sessions::Session;
use forge_id::users::InstanceRole;
use maud::DOCTYPE;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use crate::AppState;
use crate::security::CsrfRejected;
use crate::security::CsrfToken;
use crate::security::MaybeSession;
use crate::security::check_csrf;

const STYLESHEET: &str = include_str!("../../assets/app.css");
const FONT: &[u8] = include_bytes!("../../assets/vga-8x16.ttf");
const FONT_LICENCE: &str = include_str!("../../assets/vga-8x16-LICENSE.txt");

/// Which top-bar tab a page belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    None,
    Repos,
    Orgs,
    Settings,
    Admin,
}

/// Who is looking at a page: their session, if any, and the CSRF token for its forms.
pub struct Chrome<'a> {
    pub session: Option<&'a Session>,
    pub csrf: &'a CsrfToken,
    pub nav: Nav,
}

/// A signed-in visitor. Extracting it sends anyone else to sign in and back.
pub struct Viewer {
    pub session: Session,
    pub csrf: CsrfToken,
}

impl Viewer {
    pub fn chrome(&self, nav: Nav) -> Chrome<'_> {
        Chrome { session: Some(&self.session), csrf: &self.csrf, nav }
    }

    pub fn id(&self) -> &str {
        &self.session.user.id
    }

    pub fn is_admin(&self) -> bool {
        matches!(self.session.user.role, InstanceRole::Owner | InstanceRole::Admin)
    }

    pub fn is_owner(&self) -> bool {
        self.session.user.role == InstanceRole::Owner
    }

    /// The hidden CSRF field every form carries.
    pub fn csrf_field(&self) -> Markup {
        csrf_field(&self.csrf)
    }
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let csrf = parts.extensions.get::<CsrfToken>().cloned().expect("the CSRF layer runs first");
        let MaybeSession(session) = MaybeSession::from_request_parts(parts, state).await.unwrap_or(MaybeSession(None));
        match session {
            Some(session) => Ok(Viewer { session, csrf }),
            None => {
                let next = parts.uri.path_and_query().map_or("/", |p| p.as_str());
                // Unsafe requests come back to the page, not to the form target.
                let next = if parts.method == axum::http::Method::GET { next } else { "/" };
                Err(login_redirect(next))
            }
        }
    }
}

pub fn csrf_field(csrf: &CsrfToken) -> Markup {
    html! { input type="hidden" name="csrf" value=(csrf.0); }
}

fn layout(title: &str, chrome: &Chrome<'_>, narrow: bool, body: Markup) -> Markup {
    let tab = |nav: Nav, href: &str, label: &str| {
        html! { a href=(href) class=[(chrome.nav == nav).then_some("on")] { (label) } }
    };
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " - lore-forge" }
                link rel="stylesheet" href="/static/app.css";
            }
            body {
                header.bar {
                    a.brand href="/" { "LORE-FORGE" }
                    nav.top {
                        @if let Some(session) = chrome.session {
                            (tab(Nav::Repos, "/", "Repos"))
                            (tab(Nav::Orgs, "/orgs", "Orgs"))
                            (tab(Nav::Settings, "/settings", "Settings"))
                            @if matches!(session.user.role, InstanceRole::Owner | InstanceRole::Admin) {
                                (tab(Nav::Admin, "/admin", "Admin"))
                            }
                        }
                    }
                    @if let Some(session) = chrome.session {
                        div.who {
                            span.led.on {}
                            a href={ "/" (session.user.username) } { (session.user.username) }
                            form.inline method="post" action="/logout" {
                                (csrf_field(chrome.csrf))
                                button.small type="submit" { "Sign out" }
                            }
                        }
                    }
                }
                main class=[narrow.then_some("narrow")] { (body) }
                footer.foot {
                    span { "lore-forge " (env!("CARGO_PKG_VERSION")) }
                    a href="/licenses" { "licences" }
                }
            }
        }
    }
}

fn finish(status: StatusCode, markup: Markup) -> Response {
    let mut response = (status, markup).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// A page in the full layout.
pub fn page(status: StatusCode, title: &str, chrome: Chrome<'_>, body: Markup) -> Response {
    finish(status, layout(title, &chrome, false, body))
}

/// A page with a single narrow column, for sign-in and short answers.
pub fn narrow(status: StatusCode, title: &str, chrome: Chrome<'_>, body: Markup) -> Response {
    finish(status, layout(title, &chrome, true, body))
}

/// A narrow page for someone not signed in.
pub fn public(status: StatusCode, title: &str, csrf: &CsrfToken, body: Markup) -> Response {
    narrow(status, title, Chrome { session: None, csrf, nav: Nav::None }, body)
}

/// A panel with a title bar.
pub fn panel(title: &str, body: Markup) -> Markup {
    html! { section.panel { div.head { (title) } (body) } }
}

pub fn server_error(error: impl std::fmt::Display) -> Response {
    tracing::error!("page error: {error}");
    let csrf = CsrfToken(String::new());
    public(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Error",
        &csrf,
        panel("Error", html! { p { "Something failed on the server. It has been logged." } }),
    )
}

pub fn not_found_page(viewer: Option<&Viewer>) -> Response {
    let csrf = CsrfToken(String::new());
    let chrome = match viewer {
        Some(viewer) => viewer.chrome(Nav::None),
        None => Chrome { session: None, csrf: &csrf, nav: Nav::None },
    };
    narrow(StatusCode::NOT_FOUND, "Not found", chrome, panel("404", html! { p { "Nothing here." } }))
}

pub fn forbidden_page(viewer: &Viewer, what: &str) -> Response {
    narrow(StatusCode::FORBIDDEN, "Not allowed", viewer.chrome(Nav::None), panel("403", html! { p { (what) } }))
}

pub fn csrf_refused(state: &AppState, rejected: CsrfRejected) -> Response {
    let public_origin = state.public_origin();
    let body = match rejected {
        CsrfRejected::WrongOrigin => panel("Wrong address", html! {
            p {
                "The form was sent from another address, so it was refused. lore-forge is at "
                a href=(public_origin) { (public_origin) } "."
            }
        }),
        CsrfRejected::BadToken => panel("Refused", html! {
            p { "The form had expired. Go back, reload and try again." }
        }),
    };
    let csrf = CsrfToken(String::new());
    public(StatusCode::FORBIDDEN, "Refused", &csrf, body)
}

/// Checks an unsafe request's CSRF token and origin.
pub fn csrf(state: &AppState, headers: &HeaderMap, submitted: &str) -> Result<(), Response> {
    check_csrf(state, headers, submitted).map_err(|rejected| csrf_refused(state, rejected))
}

/// `next` only when it is a path on this site, so sign-in cannot redirect elsewhere.
pub fn local_path(next: Option<&str>) -> &str {
    match next {
        Some(path) if path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') => path,
        _ => "/",
    }
}

pub fn login_redirect(next: &str) -> Response {
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("next", next).finish();
    Redirect::to(&format!("/login?{query}")).into_response()
}

// Notices ------------------------------------------------------------------------------------

/// The message a page shows above its content.
pub enum Notice {
    None,
    Ok(&'static str),
    Err(String),
}

impl Notice {
    pub fn err(message: impl std::fmt::Display) -> Notice {
        Notice::Err(message.to_string())
    }

    pub fn render(&self) -> Markup {
        match self {
            Notice::None => html! {},
            Notice::Ok(text) => html! { p.notice.ok role="status" { (text) } },
            Notice::Err(text) => html! { p.notice.err role="alert" { (text) } },
        }
    }

    pub fn status(&self) -> StatusCode {
        if matches!(self, Notice::Err(_)) { StatusCode::UNPROCESSABLE_ENTITY } else { StatusCode::OK }
    }
}

/// `?ok=<code>`, set by [`done`] after a successful form.
#[derive(Deserialize, Default)]
pub struct Done {
    ok: Option<String>,
}

impl Done {
    pub fn notice(&self) -> Notice {
        let text = match self.ok.as_deref() {
            Some("saved") => "Saved.",
            Some("created") => "Created.",
            Some("added") => "Added.",
            Some("removed") => "Removed.",
            Some("revoked") => "Revoked.",
            Some("deleted") => "Deleted.",
            Some("linked") => "Linked.",
            Some("unlinked") => "Unlinked.",
            Some("ended") => "Signed out everywhere else.",
            Some("password") => "Password changed. Other sessions were signed out.",
            _ => return Notice::None,
        };
        Notice::Ok(text)
    }
}

/// Redirects back to a page after a successful form, so a reload does not resend it.
pub fn done(path: &str, code: &str) -> Response {
    let separator = if path.contains('?') { '&' } else { '?' };
    Redirect::to(&format!("{path}{separator}ok={code}")).into_response()
}

// Formatting --------------------------------------------------------------------------------

/// A Unix time as `YYYY-MM-DD HH:MM` UTC.
pub fn date(at: i64) -> String {
    let days = at.div_euclid(86_400);
    let seconds = at.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

/// How long ago a Unix time was, briefly.
pub fn ago(at: i64) -> String {
    let seconds = (forge_store::now() - at).max(0);
    match seconds {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86_399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// A short description of a browser from its user agent.
pub fn browser(user_agent: &str) -> String {
    let browser = ["Firefox", "Edg", "Chrome", "Safari", "curl"]
        .into_iter()
        .find(|name| user_agent.contains(name))
        .map(|name| if name == "Edg" { "Edge" } else { name });
    let os = ["Windows", "Mac OS X", "Linux", "Android", "iPhone"]
        .into_iter()
        .find(|name| user_agent.contains(name))
        .map(|name| if name == "Mac OS X" { "macOS" } else { name });
    match (browser, os) {
        (Some(b), Some(o)) => format!("{b} on {o}"),
        (Some(b), None) => b.to_owned(),
        (None, Some(o)) => o.to_owned(),
        (None, None) if user_agent.is_empty() => "unknown".to_owned(),
        (None, None) => user_agent.chars().take(40).collect(),
    }
}

/// The `lore://` remote of the configured Lore server.
pub fn lore_remote(state: &AppState) -> String {
    let lore = &state.issuer().config().lore_url;
    match url::Url::parse(lore) {
        Ok(url) => match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("lore://{host}:{port}"),
            (Some(host), None) => format!("lore://{host}"),
            _ => lore.clone(),
        },
        Err(_) => lore.clone(),
    }
}

// Static files ------------------------------------------------------------------------------

fn asset(body: impl IntoResponse, content_type: &'static str) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600"));
    response
}

pub async fn stylesheet() -> Response {
    asset(STYLESHEET, "text/css; charset=utf-8")
}

pub async fn font() -> Response {
    asset(FONT, "font/ttf")
}

pub async fn licences(MaybeSession(session): MaybeSession, axum::Extension(csrf): axum::Extension<CsrfToken>) -> Response {
    let chrome = Chrome { session: session.as_ref(), csrf: &csrf, nav: Nav::None };
    page(StatusCode::OK, "Licences", chrome, html! {
        h1 { "Licences" }
        (panel("lore-forge", html! { p { "MIT licence." } }))
        (panel("IBM VGA 8x16 font", html! {
            p {
                "From The Ultimate Oldschool PC Font Pack by VileR, "
                a href="https://int10h.org/oldschool-pc-fonts/" { "int10h.org" }
                ". Licensed under CC BY-SA 4.0:"
            }
            pre.licence { (FONT_LICENCE) }
        }))
    })
}

pub async fn not_found(MaybeSession(session): MaybeSession, csrf: Option<axum::Extension<CsrfToken>>) -> Response {
    let csrf = csrf.map(|axum::Extension(c)| c).unwrap_or(CsrfToken(String::new()));
    let viewer = session.map(|session| Viewer { session, csrf });
    not_found_page(viewer.as_ref())
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::date(0), "1970-01-01 00:00");
        assert_eq!(super::date(1_764_085_200), "2025-11-25 15:40");
        assert_eq!(super::date(951_782_400), "2000-02-29 00:00");
    }
}
