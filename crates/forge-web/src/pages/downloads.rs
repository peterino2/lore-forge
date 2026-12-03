//! The desktop client's downloads: `/download` lists the archives in the configured downloads
//! directory, and `/downloads/{file}` serves them. Both need a session.
//!
//! The directory is written by `scripts/build-desktop-dist.sh`: one archive per platform, a
//! `SHA256SUMS` in `sha256sum`'s format and a one-line `BUILD`. Only plain file names with a
//! known type are served, so nothing else that lands in the directory is exposed.

use std::collections::HashMap;
use std::path::Path;

use axum::body::Body;
use axum::extract::Path as UrlPath;
use axum::extract::State;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use maud::Markup;
use maud::html;

use super::Nav;
use super::Viewer;
use super::not_found_page;
use super::page;
use super::panel;
use super::server_error;
use crate::AppState;

const CHECKSUMS: &str = "SHA256SUMS";
const BUILD: &str = "BUILD";

/// The type a file is served as, for the names that may be served.
fn content_type(name: &str) -> Option<&'static str> {
    if name.ends_with(".tar.gz") {
        Some("application/gzip")
    } else if name.ends_with(".zip") {
        Some("application/zip")
    } else if name == CHECKSUMS {
        Some("text/plain; charset=utf-8")
    } else {
        None
    }
}

/// Whether `name` may be served: a plain, visible file name of a known type. It cannot name a
/// path: no separators, and a leading `.` (which `..` has) is refused.
fn servable(name: &str) -> bool {
    !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && content_type(name).is_some()
}

fn is_archive(name: &str) -> bool {
    servable(name) && name != CHECKSUMS
}

/// The platform an archive is for, from its name, and what to know before downloading it.
fn platform(name: &str) -> (&'static str, &'static str) {
    if name.contains("linux") {
        ("Linux x86-64", "glibc 2.39 or newer (Ubuntu 24.04, Fedora 40 or later) and a Wayland session. Experimental: the window has not yet been tried on Linux.")
    } else if name.contains("windows") {
        ("Windows x86-64", "Windows 10 or later. Experimental: cross-compiled, and not yet run on Windows.")
    } else if name.contains("macos") || name.contains("darwin") {
        ("macOS", "")
    } else {
        ("Other", "")
    }
}

struct Archive {
    name: String,
    size: u64,
    sha256: Option<String>,
}

struct Listing {
    archives: Vec<Archive>,
    build: Option<String>,
    has_checksums: bool,
}

/// `sha256sum` output: `<hash>  <name>`, or `<hash> *<name>` for binary mode.
fn parse_checksums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (hash, name) = line.split_once(char::is_whitespace)?;
            let name = name.trim_start().trim_start_matches('*');
            (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| (name.to_owned(), hash.to_ascii_lowercase()))
        })
        .collect()
}

async fn list(dir: &Path) -> std::io::Result<Listing> {
    let checksums = tokio::fs::read_to_string(dir.join(CHECKSUMS)).await.ok();
    let sums = checksums.as_deref().map(parse_checksums).unwrap_or_default();
    let build = tokio::fs::read_to_string(dir.join(BUILD)).await.ok().map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());

    let mut archives = Vec::new();
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        // Not built yet: the page says so.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Listing { archives, build: None, has_checksums: false });
        }
        Err(error) => return Err(error),
    };
    while let Some(entry) = entries.next_entry().await? {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !is_archive(&name) {
            continue;
        }
        let metadata = tokio::fs::metadata(entry.path()).await?;
        if metadata.is_file() {
            let sha256 = sums.get(&name).cloned();
            archives.push(Archive { name, size: metadata.len(), sha256 });
        }
    }
    archives.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Listing { archives, build, has_checksums: checksums.is_some() })
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_024 => format!("{bytes} B"),
        1_024..1_048_576 => format!("{:.0} KiB", bytes as f64 / 1_024.0),
        _ => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
    }
}

/// Where the desktop client's source lives, linked from its page.
const SOURCE_URL: &str = "https://git.peterino.com/peterino/lore-forge";

pub async fn page_handler(State(state): State<AppState>, viewer: Viewer) -> Response {
    let listing = match state.downloads() {
        Some(dir) => match list(dir).await {
            Ok(listing) => Some(listing),
            Err(error) => return server_error(format!("listing {}: {error}", dir.display())),
        },
        None => None,
    };
    let remote = super::lore_remote(&state);
    page(StatusCode::OK, "Desktop client", viewer.chrome(Nav::Desktop), html! {
        h1 { "Desktop client" }
        p.muted {
            "A tray application for working in Lore repositories. Each archive holds "
            code { "forge-desktop" } ", the " code { "forge-service" } " it starts, and the Lore "
            "library the service loads. Unpack it, keep the files together and run "
            code { "forge-desktop" } "."
        }
        @match &listing {
            Some(listing) if !listing.archives.is_empty() => (table(listing)),
            _ => (panel("Not published", html! {
                p { "No desktop builds are published on this server yet." }
                @if viewer.is_admin() {
                    p.muted {
                        "Build them with " code { "scripts/build-desktop-dist.sh" } " and set "
                        code { "LORE_FORGE_DOWNLOADS_DIR" } " to the directory it writes."
                    }
                }
            })),
        }
        (panel("Workspaces", html! {
            p.muted { "A workspace's remote names this server's Lore endpoint and the repository:" }
            pre { code { (remote) "/" (viewer.session.user.username) "/my-game" } }
        }))
        (panel("Source", html! {
            p.muted { "The desktop client is part of lore-forge. Its source, issues and build instructions:" }
            div.actions { a.btn href=(SOURCE_URL) rel="noopener" { "lore-forge on git.peterino.com" } }
        }))
    })
}

fn table(listing: &Listing) -> Markup {
    html! {
        table.list {
            thead { tr { th { "Platform" } th { "Download" } th { "Size" } th { "SHA-256" } } }
            tbody {
                @for archive in &listing.archives {
                    @let (label, note) = platform(&archive.name);
                    tr {
                        td {
                            (label)
                            @if !note.is_empty() { br; span.muted { (note) } }
                        }
                        td { a href={ "/downloads/" (archive.name) } download { (archive.name) } }
                        td { (size(archive.size)) }
                        td { code { (archive.sha256.as_deref().unwrap_or("-")) } }
                    }
                }
            }
        }
        p.muted {
            @if let Some(build) = &listing.build { (build) ". " }
            @if listing.has_checksums {
                "Check a download with " code { "sha256sum -c" } " against "
                a href={ "/downloads/" (CHECKSUMS) } { (CHECKSUMS) } "."
            }
        }
    }
}

pub async fn file(State(state): State<AppState>, viewer: Viewer, UrlPath(name): UrlPath<String>) -> Response {
    let (Some(dir), Some(content_type)) = (state.downloads(), content_type(&name)) else {
        return not_found_page(Some(&viewer));
    };
    if !servable(&name) {
        return not_found_page(Some(&viewer));
    }
    let path = dir.join(&name);
    let opened = async {
        let file = tokio::fs::File::open(&path).await?;
        let metadata = file.metadata().await?;
        Ok::<_, std::io::Error>((file, metadata))
    };
    let (file, metadata) = match opened.await {
        Ok((file, metadata)) if metadata.is_file() => (file, metadata),
        Ok(_) => return not_found_page(Some(&viewer)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return not_found_page(Some(&viewer)),
        Err(error) => return server_error(format!("opening {}: {error}", path.display())),
    };
    let mut response = Body::from_stream(tokio_util::io::ReaderStream::new(file)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(metadata.len()));
    // The name is plain ASCII without quotes (see servable), so it needs no escaping.
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    // Behind a session: no shared caches.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    response
}

#[cfg(test)]
mod tests {
    use super::parse_checksums;
    use super::servable;

    #[test]
    fn only_plain_names_of_known_types_are_served() {
        assert!(servable("lore-forge-desktop-linux-x86_64.tar.gz"));
        assert!(servable("lore-forge-desktop-windows-x86_64.zip"));
        assert!(servable("SHA256SUMS"));
        for name in ["BUILD", "../secret.tar.gz", "..", ".hidden.zip", "a/b.zip", "a\\b.zip", "x.exe", "", "a b.zip", "a\".zip"] {
            assert!(!servable(name), "{name}");
        }
    }

    #[test]
    fn checksums_in_both_sha256sum_modes() {
        let hash = "a".repeat(64);
        let sums = parse_checksums(&format!("{hash}  one.tar.gz\n{hash} *two.zip\nnot a line\n"));
        assert_eq!(sums.get("one.tar.gz"), Some(&hash));
        assert_eq!(sums.get("two.zip"), Some(&hash));
        assert_eq!(sums.len(), 2);
    }
}
