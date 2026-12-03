//! The read-only repository browser: FILES, GRAPH and TREE, as in the desktop explorer, and
//! one revision with its changes.
//!
//! Everything is read from `loreserver` as the viewer, with a one-minute read-only token the
//! issuer mints per page view. Where a page is pinned is in its query: `b` (a branch name),
//! `rev` (a revision signature in hex) and `path`.

use std::collections::HashMap;
use std::collections::HashSet;

use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use forge_lore::reader;
use forge_lore::reader::At;
use forge_lore::reader::Branch;
use forge_lore::reader::Change;
use forge_lore::reader::Entry;
use forge_lore::reader::Kind;
use forge_lore::reader::ReadError;
use forge_lore::reader::Revision;
use maud::Markup;
use maud::html;
use serde::Deserialize;

use super::Viewer;
use super::date;
use super::graph;
use super::not_found_page;
use super::repos;
use super::repos::Loaded;
use super::repos::Tab;
use super::server_error;
use crate::AppState;

/// Files larger than this show only their start.
const TEXT_LIMIT: u64 = 512 * 1024;
/// Lines shown of one file.
const MAX_LINES: usize = 10_000;
/// Diffs are drawn for files up to this size, and for this many files of a revision.
const DIFF_LIMIT: u64 = 256 * 1024;
const DIFF_FILES: usize = 30;
/// GRAPH reads this many branches, and this many revisions of each.
const GRAPH_BRANCHES: usize = 12;
const GRAPH_PER_BRANCH: usize = 50;
/// TREE lists this many revisions of the open branch.
const TREE_REVISIONS: usize = 50;

/// Where a page is pinned.
#[derive(Default, Deserialize)]
pub struct Where {
    b: Option<String>,
    rev: Option<String>,
    path: Option<String>,
    /// Set by [`super::done`], as after creating the repository.
    #[serde(flatten)]
    done: super::Done,
}

impl Where {
    fn path(&self) -> &str {
        self.path.as_deref().unwrap_or("").trim_matches('/')
    }

    fn revision(&self) -> Option<Vec<u8>> {
        self.rev.as_deref().and_then(reader::unhex).filter(|sig| sig.len() == 32)
    }
}

/// An open repository: its frame, a reader, its branches (the default first) and the branch
/// the page is on.
struct Browse {
    loaded: Loaded,
    reader: reader::Repo,
    branches: Vec<Branch>,
    current: Option<usize>,
}

impl Browse {
    fn branch(&self) -> Option<&Branch> {
        self.current.map(|i| &self.branches[i])
    }

    /// A link to `page` ("" for FILES) keeping the branch, with `rev` and `path` when given.
    fn link(&self, page: &str, rev: Option<&[u8]>, path: &str) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(branch) = self.branch()
            && self.current != Some(0)
        {
            query.append_pair("b", &branch.name);
        }
        if let Some(rev) = rev {
            query.append_pair("rev", &reader::hex(rev));
        }
        if !path.is_empty() {
            query.append_pair("path", path);
        }
        let query = query.finish();
        let base = self.loaded.base();
        let page = if page.is_empty() { String::new() } else { format!("/{page}") };
        if query.is_empty() { format!("{base}{page}") } else { format!("{base}{page}?{query}") }
    }

    fn branch_link(&self, page: &str, index: usize) -> String {
        let base = self.loaded.base();
        let page = if page.is_empty() { String::new() } else { format!("/{page}") };
        if index == 0 {
            format!("{base}{page}")
        } else {
            let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("b", &self.branches[index].name).finish();
            format!("{base}{page}?{query}")
        }
    }

    fn revision_link(&self, signature: &[u8]) -> String {
        format!("{}/revision/{}", self.loaded.base(), reader::hex(signature))
    }

    fn branch_name(&self, id: &[u8]) -> Option<&str> {
        self.branches.iter().find(|branch| branch.id == id).map(|branch| branch.name.as_str())
    }

    fn colour(&self, branch_id: &[u8]) -> Option<usize> {
        self.branches.iter().position(|branch| branch.id == branch_id)
    }
}

/// Opens the repository for the viewer, or answers the page that says why not.
async fn open(state: &AppState, viewer: &Viewer, owner: &str, name: &str, tab: Tab, wanted: Option<&str>) -> Result<Browse, Response> {
    let loaded = repos::load(state, viewer, owner, name).await?;
    let token = match state.issuer().browse_token(&viewer.session.user, &loaded.repo.id).await {
        Ok(Some(token)) => token,
        Ok(None) => return Err(not_found_page(Some(viewer))),
        Err(error) => return Err(server_error(error)),
    };
    let Some(reader) = state.lore().repo(&loaded.repo.id, token) else {
        return Err(server_error(format!("repository ID {} is not 16 bytes of hex", loaded.repo.id)));
    };
    let (mut branches, default) = match tokio::try_join!(reader.branches(), reader.default_branch()) {
        Ok(found) => found,
        Err(error) => return Err(failed(viewer, &loaded, tab, error)),
    };
    // The default branch first: it takes the first colour and needs no `b` in links.
    let first = default
        .and_then(|id| branches.iter().position(|branch| branch.id == id))
        .or_else(|| branches.iter().position(|branch| branch.name == "main"));
    if let Some(first) = first {
        let branch = branches.remove(first);
        branches.insert(0, branch);
    }
    let current = match wanted {
        Some(name) => match branches.iter().position(|branch| branch.name == name) {
            Some(found) => Some(found),
            None => return Err(repos::layout_with(viewer, &loaded, tab, StatusCode::NOT_FOUND, html! {}, html! { p { "No branch named " code { (name) } "." } })),
        },
        None => (!branches.is_empty()).then_some(0),
    };
    Ok(Browse { loaded, reader, branches, current })
}

/// The page for a failed read.
fn failed(viewer: &Viewer, loaded: &Loaded, tab: Tab, error: ReadError) -> Response {
    let (status, message) = match &error {
        ReadError::NotFound => (StatusCode::NOT_FOUND, "No such revision or path.".to_owned()),
        _ => {
            tracing::error!("reading {} from loreserver: {error}", loaded.repo.full_name());
            (StatusCode::BAD_GATEWAY, format!("Could not read the repository from the Lore server: {error}"))
        }
    };
    repos::layout_with(viewer, loaded, tab, status, html! { div.notice.err { (message) } }, html! {})
}

/// User IDs to usernames, for the given revisions' authors.
async fn names<'a>(state: &AppState, revisions: impl Iterator<Item = &'a Revision>) -> HashMap<String, String> {
    let ids: Vec<String> = revisions.map(|r| r.committed_by.clone()).collect::<HashSet<_>>().into_iter().collect();
    match forge_id::users::get_many(state.pool(), &ids).await {
        Ok(users) => users.into_iter().map(|user| (user.id, user.username)).collect(),
        Err(error) => {
            tracing::error!("looking up revision authors: {error}");
            HashMap::new()
        }
    }
}

fn author(names: &HashMap<String, String>, id: &str) -> Markup {
    match names.get(id) {
        Some(name) => html! { a href={ "/" (name) } { (name) } },
        None => html! { span.dim { (short_text(id, 12)) } },
    }
}

fn when(revision: &Revision) -> String {
    date((revision.timestamp_ms / 1000) as i64)
}

fn short(signature: &[u8]) -> String {
    reader::hex(&signature[..signature.len().min(5)])
}

fn first_line(message: &str) -> &str {
    // A merge made by `lore branch merge` has no message.
    message.lines().find(|line| !line.trim().is_empty()).unwrap_or("(no message)")
}

fn short_text(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_owned(),
    }
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The bar above each tab: branch choice, the pinned revision, the clone command.
fn bar(state: &AppState, browse: &Browse, page: &str, pinned: Option<&[u8]>) -> Markup {
    let action = if page.is_empty() { browse.loaded.base() } else { format!("{}/{page}", browse.loaded.base()) };
    html! {
        div.repobar {
            @if !browse.branches.is_empty() {
                form method="get" action=(action) {
                    label.field { "Branch "
                        select name="b" {
                            @for (i, branch) in browse.branches.iter().enumerate() {
                                option value=(branch.name) selected[browse.current == Some(i)] { (branch.name) }
                            }
                        }
                    }
                    button.small type="submit" { "Go" }
                }
            }
            @if let Some(pinned) = pinned {
                span.rev { "at revision " a href=(browse.revision_link(pinned)) { code { (short(pinned)) } } }
                a href=(browse.link(page, None, "")) { "back to the branch tip" }
            }
            span.dim { "lore clone " (super::lore_remote(state)) "/" (browse.loaded.repo.full_name()) }
        }
    }
}

/// The page for a repository with no revisions yet, where a new repository is shown.
fn empty(state: &AppState, viewer: &Viewer, browse: &Browse, tab: Tab, at: &Where) -> Response {
    let remote = super::lore_remote(state);
    let full = browse.loaded.repo.full_name();
    repos::layout(viewer, &browse.loaded, tab, at.done.notice(), html! {
        h2 { "Nothing pushed yet" }
        p { "Commit and push from a workspace:" }
        pre { code { "lore clone " (remote) "/" (full) "\ncd " (browse.loaded.repo.name) "\nlore commit -m \"First revision\"\nlore push" } }
    })
}

// FILES ---------------------------------------------------------------------------------------

pub async fn files(State(state): State<AppState>, viewer: Viewer, Path((owner, name)): Path<(String, String)>, Query(at): Query<Where>) -> Response {
    let browse = match open(&state, &viewer, &owner, &name, Tab::Files, at.b.as_deref()).await {
        Ok(browse) => browse,
        Err(response) => return response,
    };
    let pinned = at.revision();
    let revision = match (&pinned, browse.branch()) {
        (Some(signature), _) => signature.clone(),
        (None, Some(branch)) if !branch.is_empty() => branch.latest.clone(),
        _ => return empty(&state, &viewer, &browse, Tab::Files, &at),
    };
    let path = at.path();
    let read = At::Revision(revision.clone());

    // A path is either a directory to list or a file to show; its parent's listing says which.
    let mut target: Option<Entry> = None;
    if !path.is_empty() {
        match browse.reader.tree(&read, parent_of(path), 1, true).await {
            Ok(tree) => target = tree.entries.into_iter().find(|entry| entry.path == path),
            Err(error) => return failed(&viewer, &browse.loaded, Tab::Files, error),
        }
        if target.is_none() {
            return failed(&viewer, &browse.loaded, Tab::Files, ReadError::NotFound);
        }
    }
    let body = match target {
        Some(entry) if entry.kind != Kind::Directory => file_view(&state, &browse, &entry).await,
        _ => match browse.reader.tree(&read, path, 1, true).await {
            Ok(tree) => {
                let names = names(&state, tree.entries.iter().filter_map(|entry| entry.last.as_ref())).await;
                listing(&browse, path, tree.entries, pinned.as_deref(), &names)
            }
            Err(error) => return failed(&viewer, &browse.loaded, Tab::Files, error),
        },
    };
    repos::layout(&viewer, &browse.loaded, Tab::Files, super::Notice::None, html! {
        (bar(&state, &browse, "", pinned.as_deref()))
        (crumbs(&browse, path, pinned.as_deref()))
        (body)
    })
}

fn crumbs(browse: &Browse, path: &str, pinned: Option<&[u8]>) -> Markup {
    // Each part with the path up to it.
    let parts: Vec<(&str, &str)> = path.match_indices('/').map(|(i, _)| i).chain([path.len()]).filter(|_| !path.is_empty()).map(|end| {
        let start = path[..end].rfind('/').map_or(0, |i| i + 1);
        (&path[start..end], &path[..end])
    }).collect();
    html! {
        div.path {
            a href=(browse.link("", pinned, "")) { (browse.loaded.repo.name) }
            @for (part, upto) in parts {
                span.sep { "/" }
                a href=(browse.link("", pinned, upto)) { (part) }
            }
        }
    }
}

fn listing(browse: &Browse, path: &str, mut entries: Vec<Entry>, pinned: Option<&[u8]>, names: &HashMap<String, String>) -> Markup {
    entries.sort_by(|a, b| (a.kind != Kind::Directory).cmp(&(b.kind != Kind::Directory)).then_with(|| a.name().to_lowercase().cmp(&b.name().to_lowercase())));
    html! {
        table.list {
            thead { tr { th { "Name" } th.num { "Size" } th { "Last change" } th { "By" } th { "When" } } }
            tbody {
                @if !path.is_empty() {
                    tr { td.name colspan="5" { span.icon.dir {} a href=(browse.link("", pinned, parent_of(path))) { ".." } } }
                }
                @if entries.is_empty() {
                    tr.empty { td colspan="5" { "Empty directory." } }
                }
                @for entry in &entries {
                    tr {
                        td.name {
                            span class={ "icon " (match entry.kind { Kind::Directory => "dir", Kind::Link => "link", Kind::File => "file" }) } {}
                            a href=(browse.link("", pinned, &entry.path)) { (entry.name()) }
                        }
                        td.num.dim { @if entry.kind == Kind::File { (size(entry.size)) } }
                        @match &entry.last {
                            Some(last) => {
                                td { a href=(browse.revision_link(&last.signature)) { (short_text(first_line(&last.message), 60)) } }
                                td { (author(names, &last.committed_by)) }
                                td.dim { (when(last)) }
                            }
                            None => { td.dim {} td {} td {} }
                        }
                    }
                }
            }
        }
    }
}

async fn file_view(state: &AppState, browse: &Browse, entry: &Entry) -> Markup {
    let names = names(state, entry.last.iter()).await;
    let content = match (&entry.address, entry.linked, entry.kind) {
        (_, true, _) | (_, _, Kind::Link) => html! { p.muted { "This entry is in a linked repository." } },
        (None, _, _) => html! { p.muted { "Empty file." } },
        (Some(address), _, _) => match browse.reader.content(address, TEXT_LIMIT).await {
            Ok(content) => match text(&content.bytes) {
                Some(text) => html! {
                    @if content.truncated() { p.muted { "Showing the first " (size(content.bytes.len() as u64)) " of " (size(content.size)) "." } }
                    (code(text))
                },
                None => html! { p.muted { "Binary file, " (size(content.size)) ". Not shown." } },
            },
            Err(error) => html! { div.notice.err { "Could not read the file: " (error) } },
        },
    };
    html! {
        dl.kv {
            dt { "Size" } dd { (size(entry.size)) }
            @if let Some(last) = &entry.last {
                dt { "Last change" }
                dd { a href=(browse.revision_link(&last.signature)) { (short_text(first_line(&last.message), 80)) } " " span.dim { (when(last)) } }
                dt { "By" } dd { (author(&names, &last.committed_by)) }
            }
        }
        @if let Some(last) = &entry.last {
            p { a href=(browse.link("", Some(&last.signature), &entry.path)) { "This file at its last change" } }
        }
        (content)
    }
}

/// The text of `bytes`, or `None` for binary content. A cut-off last character is allowed.
fn text(bytes: &[u8]) -> Option<&str> {
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) if error.error_len().is_none() => std::str::from_utf8(&bytes[..error.valid_up_to()]).ok(),
        Err(_) => None,
    }
}

fn code(text: &str) -> Markup {
    let lines: Vec<&str> = text.lines().collect();
    html! {
        div.codewrap {
            table.code {
                tbody {
                    @for (n, line) in lines.iter().take(MAX_LINES).enumerate() {
                        tr { td.ln { (n + 1) } td.text { (line) } }
                    }
                }
            }
        }
        @if lines.len() > MAX_LINES { p.muted { "Showing " (MAX_LINES) " of " (lines.len()) " lines." } }
    }
}

// GRAPH ---------------------------------------------------------------------------------------

pub async fn graph_page(State(state): State<AppState>, viewer: Viewer, Path((owner, name)): Path<(String, String)>, Query(at): Query<Where>) -> Response {
    let browse = match open(&state, &viewer, &owner, &name, Tab::Graph, at.b.as_deref()).await {
        Ok(browse) => browse,
        Err(response) => return response,
    };
    if browse.branches.iter().all(Branch::is_empty) {
        return empty(&state, &viewer, &browse, Tab::Graph, &at);
    }
    let mut signatures = Vec::new();
    let mut seen = HashSet::new();
    for branch in browse.branches.iter().filter(|branch| !branch.is_empty()).take(GRAPH_BRANCHES) {
        let page = match browse.reader.history(&At::Revision(branch.latest.clone())).await {
            Ok(page) => page,
            Err(error) => return failed(&viewer, &browse.loaded, Tab::Graph, error),
        };
        for (_, signature) in page.items.into_iter().take(GRAPH_PER_BRANCH) {
            if seen.insert(signature.clone()) {
                signatures.push(signature);
            }
        }
    }
    let revisions = match browse.reader.revisions(&signatures).await {
        Ok(revisions) => newest_first(revisions),
        Err(error) => return failed(&viewer, &browse.loaded, Tab::Graph, error),
    };
    let names = names(&state, revisions.iter()).await;
    let heads: HashMap<&[u8], Vec<(usize, &str)>> = browse.branches.iter().enumerate().fold(HashMap::new(), |mut heads, (i, branch)| {
        heads.entry(branch.latest.as_slice()).or_default().push((i, branch.name.as_str()));
        heads
    });
    let ids: Vec<(String, Vec<String>)> =
        revisions.iter().map(|r| (reader::hex(&r.signature), r.parents.iter().map(|p| reader::hex(p)).collect())).collect();
    let nodes: Vec<graph::Node> = revisions
        .iter()
        .zip(&ids)
        .map(|(r, (id, parents))| graph::Node { id, parents: parents.iter().map(String::as_str).collect(), colour: browse.colour(&r.branch_id) })
        .collect();
    let colours: HashMap<&str, &'static str> = nodes.iter().map(|node| (node.id, graph::class(node.colour))).collect();
    let colour_of = |id: &str| colours.get(id).copied().unwrap_or("bm");
    let (rows, widest) = graph::layout(&nodes);
    let selected = at.revision();
    repos::layout(&viewer, &browse.loaded, Tab::Graph, super::Notice::None, html! {
        div.repobar {
            @for (i, branch) in browse.branches.iter().enumerate().take(GRAPH_BRANCHES) {
                span { span class={ "swatch " (graph::class(Some(i))) } {} a href=(browse.branch_link("", i)) { (branch.name) } }
            }
            span.dim { "Newest " (GRAPH_PER_BRANCH) " revisions of each branch." }
        }
        table.list {
            thead { tr { th { "Rev" } th { "Revision" } th { "Message" } th { "By" } th { "When" } } }
            tbody {
                @for (i, revision) in revisions.iter().enumerate() {
                    tr.rev class=[(selected.as_deref() == Some(revision.signature.as_slice())).then_some("on")] {
                        td.graph { (graph::draw(&rows, &nodes, i, widest, &colour_of)) }
                        td { a href=(browse.revision_link(&revision.signature)) { code { (short(&revision.signature)) } } }
                        td {
                            @if let Some(names) = heads.get(revision.signature.as_slice()) {
                                @for (i, name) in names {
                                    span class={ "tag head " (graph::class(Some(*i))) } { (name) } " "
                                }
                            }
                            (short_text(first_line(&revision.message), 80))
                        }
                        td { (author(&names, &revision.committed_by)) }
                        td.dim { (when(revision)) }
                    }
                }
            }
        }
    })
}

/// Orders revisions so every revision comes before its parents, newest first among those
/// ready, so the graph's lanes run downwards even when clocks disagree.
fn newest_first(revisions: Vec<Revision>) -> Vec<Revision> {
    let index: HashMap<&[u8], usize> = revisions.iter().enumerate().map(|(i, r)| (r.signature.as_slice(), i)).collect();
    let mut children = vec![0usize; revisions.len()];
    for revision in &revisions {
        for parent in &revision.parents {
            if let Some(&p) = index.get(parent.as_slice()) {
                children[p] += 1;
            }
        }
    }
    let mut done = vec![false; revisions.len()];
    let mut order = Vec::with_capacity(revisions.len());
    for _ in 0..revisions.len() {
        let next = (0..revisions.len())
            .filter(|&i| !done[i] && children[i] == 0)
            .max_by_key(|&i| (revisions[i].timestamp_ms, revisions[i].number))
            // A cycle cannot happen in a revision graph; take the newest left if it did.
            .or_else(|| (0..revisions.len()).filter(|&i| !done[i]).max_by_key(|&i| revisions[i].timestamp_ms));
        let Some(next) = next else { break };
        done[next] = true;
        for parent in &revisions[next].parents {
            if let Some(&p) = index.get(parent.as_slice()) {
                children[p] = children[p].saturating_sub(1);
            }
        }
        order.push(next);
    }
    let mut slots: Vec<Option<Revision>> = revisions.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

// TREE ----------------------------------------------------------------------------------------

pub async fn tree_page(State(state): State<AppState>, viewer: Viewer, Path((owner, name)): Path<(String, String)>, Query(at): Query<Where>) -> Response {
    let browse = match open(&state, &viewer, &owner, &name, Tab::Tree, at.b.as_deref()).await {
        Ok(browse) => browse,
        Err(response) => return response,
    };
    let open_revision = at.revision();
    let mut revisions = Vec::new();
    if let Some(branch) = browse.branch().filter(|branch| !branch.is_empty()) {
        let page = match browse.reader.history(&At::Revision(branch.latest.clone())).await {
            Ok(page) => page,
            Err(error) => return failed(&viewer, &browse.loaded, Tab::Tree, error),
        };
        let signatures: Vec<_> = page.items.into_iter().take(TREE_REVISIONS).map(|(_, signature)| signature).collect();
        revisions = match browse.reader.revisions(&signatures).await {
            Ok(revisions) => revisions,
            Err(error) => return failed(&viewer, &browse.loaded, Tab::Tree, error),
        };
    }
    let changes = match open_revision.as_ref().and_then(|sig| revisions.iter().find(|r| &r.signature == sig)) {
        Some(revision) => match browse.reader.diff(revision.parents.first().map(Vec::as_slice), &revision.signature).await {
            Ok(changes) => Some(changes),
            Err(error) => return failed(&viewer, &browse.loaded, Tab::Tree, error),
        },
        None => None,
    };
    let names = names(&state, revisions.iter()).await;
    repos::layout(&viewer, &browse.loaded, Tab::Tree, super::Notice::None, html! {
        div.tree {
            @if browse.branches.is_empty() { p.muted { "No branches." } }
            @for (i, branch) in browse.branches.iter().enumerate() {
                @let is_open = browse.current == Some(i);
                a.node.branch class=[is_open.then_some("open")] href=(browse.branch_link("tree", i)) {
                    span class={ "swatch " (graph::class(Some(i))) } {}
                    (branch.name)
                    @if branch.is_empty() { span.dim { " (no revisions)" } }
                }
                @if is_open && !revisions.is_empty() {
                    div.children {
                        @for revision in &revisions {
                            @let open_here = open_revision.as_deref() == Some(revision.signature.as_slice());
                            a.node.revision class=[open_here.then_some("open")] href=(if open_here { browse.link("tree", None, "") } else { browse.link("tree", Some(&revision.signature), "") }) {
                                span.dim { "#" (revision.number) " " }
                                (short_text(first_line(&revision.message), 70))
                                span.dim { " " (names.get(&revision.committed_by).map_or("", String::as_str)) " " (when(revision)) }
                            }
                            @if open_here {
                                @if let Some(changes) = &changes {
                                    ul.changes {
                                        @if changes.is_empty() { li.dim { "No changes." } }
                                        @for change in changes {
                                            li { (change_line(&browse, change, &revision.signature)) }
                                        }
                                        li { a href=(browse.revision_link(&revision.signature)) { "Open the revision" } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn change_tag(change: &Change) -> Markup {
    match change.action {
        reader::Action::Add => html! { span.tag.green { "A" } },
        reader::Action::Delete => html! { span.tag.red { "D" } },
        reader::Action::Move => html! { span.tag.blue { "R" } },
        reader::Action::Copy => html! { span.tag.blue { "C" } },
        reader::Action::Modify => html! { span.tag.spark { "M" } },
    }
}

fn change_line(browse: &Browse, change: &Change, revision: &[u8]) -> Markup {
    html! {
        (change_tag(change))
        @if change.action == reader::Action::Delete {
            span.dim { (change.path) }
        } @else {
            a href=(browse.link("", Some(revision), &change.path)) { (change.path) }
        }
        @if let Some(from) = &change.path_from { span.dim { " from " (from) } }
    }
}

// One revision --------------------------------------------------------------------------------

pub async fn revision_page(State(state): State<AppState>, viewer: Viewer, Path((owner, name, signature)): Path<(String, String, String)>) -> Response {
    let browse = match open(&state, &viewer, &owner, &name, Tab::Graph, None).await {
        Ok(browse) => browse,
        Err(response) => return response,
    };
    let Some(signature) = reader::unhex(&signature).filter(|sig| sig.len() == 32) else {
        return failed(&viewer, &browse.loaded, Tab::Graph, ReadError::NotFound);
    };
    let revision = match browse.reader.revision(&At::Revision(signature.clone())).await {
        Ok(revision) => revision,
        Err(error) => return failed(&viewer, &browse.loaded, Tab::Graph, error),
    };
    let changes = match browse.reader.diff(revision.parents.first().map(Vec::as_slice), &signature).await {
        Ok(changes) => changes,
        Err(error) => return failed(&viewer, &browse.loaded, Tab::Graph, error),
    };
    let names = names(&state, std::iter::once(&revision)).await;
    let mut diffs = Vec::new();
    for change in changes.iter().filter(|c| c.kind == Kind::File && !c.linked).take(DIFF_FILES) {
        diffs.push(file_diff(&browse, change, &signature).await);
    }
    let message = revision.message.trim();
    repos::layout(&viewer, &browse.loaded, Tab::Graph, super::Notice::None, html! {
        h2 { (first_line(message)) }
        @if message.lines().count() > 1 { pre { (message) } }
        dl.kv {
            dt { "Revision" }
            dd {
                "#" (revision.number)
                @if let Some(branch) = browse.branch_name(&revision.branch_id) { " on " span.tag.dim { (branch) } }
            }
            dt { "Signature" } dd { code { (reader::hex(&revision.signature)) } }
            dt { "By" } dd { (author(&names, &revision.committed_by)) }
            dt { "When" } dd { (when(&revision)) }
            dt { "Parents" }
            dd {
                @if revision.parents.is_empty() { span.dim { "none: the first revision" } }
                @for parent in &revision.parents { a href=(browse.revision_link(parent)) { code { (short(parent)) } } " " }
            }
        }
        p { a href=(browse.link("", Some(&signature), "")) { "Browse files at this revision" } }
        h2 { "Changes" }
        @if changes.is_empty() { p.muted { "No changes." } }
        ul.changes.flat { @for change in &changes { li { (change_line(&browse, change, &signature)) } } }
        @for diff in diffs { (diff) }
        @if changes.iter().filter(|c| c.kind == Kind::File).count() > DIFF_FILES {
            p.muted { "Diffs are shown for the first " (DIFF_FILES) " files." }
        }
    })
}

async fn file_diff(browse: &Browse, change: &Change, revision: &[u8]) -> Markup {
    let old = if change.action == reader::Action::Add { Ok(None) } else { read(browse, change.from.as_ref()).await };
    let new = if change.action == reader::Action::Delete { Ok(None) } else { read(browse, change.to.as_ref()).await };
    let body = match (old, new) {
        (Err(error), _) | (_, Err(error)) => html! { div.notice.err { "Could not read the file: " (error) } },
        (Ok(old), Ok(new)) => {
            let too_big = [&old, &new].iter().any(|c| c.as_ref().is_some_and(|c| c.truncated()));
            let old_text = old.as_ref().map_or(Some(""), |c| text(&c.bytes));
            let new_text = new.as_ref().map_or(Some(""), |c| text(&c.bytes));
            match (too_big, old_text, new_text) {
                (true, _, _) => html! { p.muted { "Too large to show." } },
                (false, Some(old), Some(new)) => unified(old, new),
                _ => html! { p.muted { "Binary file." } },
            }
        }
    };
    html! {
        div.change {
            h3 {
                (change_tag(change))
                @if change.action == reader::Action::Delete { (change.path) }
                @else { a href=(browse.link("", Some(revision), &change.path)) { (change.path) } }
            }
            (body)
        }
    }
}

async fn read(browse: &Browse, address: Option<&reader::Address>) -> Result<Option<reader::Content>, ReadError> {
    match address {
        None => Ok(None),
        Some(address) => browse.reader.content(address, DIFF_LIMIT).await.map(Some),
    }
}

/// A hunk's `start,length` in unified diff form: 1-based, or `n,0` for an empty side.
fn hunk_range(start: usize, end: usize) -> String {
    if end == start { format!("{start},0") } else { format!("{},{}", start + 1, end - start) }
}

/// A unified diff with three lines of context, as table rows with both line numbers.
fn unified(old: &str, new: &str) -> Markup {
    use similar::ChangeTag;
    let diff = similar::TextDiff::from_lines(old, new);
    let groups = diff.grouped_ops(3);
    if groups.is_empty() {
        return html! { p.muted { "No text changes." } };
    }
    html! {
        div.codewrap {
            table.code.diff {
                tbody {
                    @for group in &groups {
                        @if let (Some(first), Some(last)) = (group.first(), group.last()) {
                            tr.hunk {
                                td.ln {} td.ln {}
                                td.text {
                                    "@@ -" (hunk_range(first.old_range().start, last.old_range().end))
                                    " +" (hunk_range(first.new_range().start, last.new_range().end)) " @@"
                                }
                            }
                        }
                        @for op in group {
                            @for line in diff.iter_changes(op) {
                                @let (class, sign) = match line.tag() {
                                    ChangeTag::Delete => ("del", "-"),
                                    ChangeTag::Insert => ("add", "+"),
                                    ChangeTag::Equal => ("same", " "),
                                };
                                tr class=(class) {
                                    td.ln { @if let Some(n) = line.old_index() { (n + 1) } }
                                    td.ln { @if let Some(n) = line.new_index() { (n + 1) } }
                                    td.text { (sign) (line.value().trim_end_matches(['\n', '\r'])) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision(sig: u8, parents: &[u8], timestamp_ms: u64) -> Revision {
        Revision {
            signature: vec![sig; 32],
            branch_id: vec![0; 16],
            number: sig as u64,
            message: String::new(),
            timestamp_ms,
            created_by: String::new(),
            committed_by: String::new(),
            parents: parents.iter().map(|p| vec![*p; 32]).collect(),
        }
    }

    #[test]
    fn children_come_before_parents_even_with_odd_clocks() {
        // 2's clock is behind its parent 1's.
        let ordered = newest_first(vec![revision(1, &[], 500), revision(2, &[1], 100), revision(3, &[2], 900)]);
        let order: Vec<u8> = ordered.iter().map(|r| r.signature[0]).collect();
        assert_eq!(order, vec![3, 2, 1]);
    }

    #[test]
    fn text_is_told_from_binary() {
        assert_eq!(text(b"hello\n"), Some("hello\n"));
        assert_eq!(text(b"a\0b"), None);
        // A multi-byte character cut by the size limit.
        assert_eq!(text(&[b'a', 0xc3]), Some("a"));
        assert_eq!(text(&[0xff, 0xfe, b'a']), None);
    }

    #[test]
    fn diffs_number_both_sides() {
        let html = unified("a\nb\nc\n", "a\nB\nc\n").into_string();
        assert!(html.contains("@@ -1,3 +1,3 @@"), "{html}");
        assert!(unified("", "new\n").into_string().contains("@@ -0,0 +1,1 @@"));
        assert!(html.contains("<tr class=\"del\">"), "{html}");
        assert!(html.contains("<tr class=\"add\">"), "{html}");
        assert!(!html.contains("style="));
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(12), "12 B");
        assert_eq!(size(2048), "2.0 KiB");
        assert_eq!(size(5 * 1024 * 1024), "5.0 MiB");
    }
}
