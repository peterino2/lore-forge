//! The service's Lore work: liblore calls run on blocking threads, and their events become
//! protocol values. The pure parts (ordering history, merging a listing with local state) are
//! here too, so they are tested without liblore.

use std::collections::BinaryHeap;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use forge_protocol::Branch;
use forge_protocol::Change;
use forge_protocol::ChangeAction;
use forge_protocol::FileEntry;
use forge_protocol::Revision;
use lore_sys::Action;
use lore_sys::Event;
use lore_sys::Globals;
use lore_sys::Lore;
use lore_sys::StatusFile;
use lore_sys::Value;

/// Where to find liblore: `LORE_FORGE_LIBLORE`, else beside this executable.
pub const LIBLORE_ENV: &str = "LORE_FORGE_LIBLORE";

pub fn locate() -> PathBuf {
    if let Some(path) = std::env::var_os(LIBLORE_ENV).filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)).unwrap_or_default();
    dir.join(lore_sys::LIBRARY_FILE)
}

pub fn load() -> Result<Arc<Lore>, String> {
    Lore::load(&locate()).map(Arc::new)
}

pub fn globals(path: &str) -> Globals {
    Globals { repository_path: path.to_owned(), ..Globals::default() }
}

/// What `repository_status` reported.
#[derive(Debug, Default)]
pub struct Position {
    pub status: lore_sys::Status,
    pub files: Vec<StatusFile>,
}

pub fn status(lore: &Lore, path: &str, scan: bool) -> Result<Position, lore_sys::Error> {
    let mut position = Position::default();
    lore.repository_status(&globals(path), scan, |event| match event {
        Event::Status(status) => position.status = status,
        Event::StatusFile(file) => position.files.push(file),
        _ => {}
    })?;
    Ok(position)
}

pub fn remote_url(lore: &Lore, path: &str) -> Result<String, lore_sys::Error> {
    let mut url = String::new();
    lore.repository_config_get(&globals(path), "remote_url", |event| {
        if let Event::Config { value, .. } = event {
            url = value;
        }
    })?;
    Ok(url)
}

/// The local changes in a status report: files only, as the commit list shows them.
pub fn changes(files: &[StatusFile]) -> Vec<Change> {
    let mut changes: Vec<Change> = files
        .iter()
        .filter(|file| file.kind != lore_sys::NodeKind::Directory)
        .filter_map(|file| {
            let action = change_action(file.action, file.dirty || file.staged)?;
            Some(Change {
                path: file.path.clone(),
                action,
                from: file.from.clone(),
                staged: file.staged,
                conflict: file.conflict_unresolved,
                lock: String::new(),
                lock_mine: false,
            })
        })
        .collect();
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes.dedup_by(|a, b| a.path == b.path);
    changes
}

/// liblore reports a modification as "keep" with a changed flag.
pub fn change_action(action: Action, changed: bool) -> Option<ChangeAction> {
    match action {
        Action::Add => Some(ChangeAction::Add),
        Action::Delete => Some(ChangeAction::Delete),
        Action::Move => Some(ChangeAction::Move),
        Action::Copy => Some(ChangeAction::Copy),
        Action::Keep if changed => Some(ChangeAction::Modify),
        Action::Keep => None,
    }
}

/// The repository's base, `lore://host:port`, from a repository URL.
pub fn remote_base(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_owned() };
    let host = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{host}")
}

/// Branches as `branch_list` reports them, once each: the local copy where there is one.
pub fn branches(events: Vec<Event>) -> Vec<Branch> {
    let mut out: Vec<Branch> = Vec::new();
    for event in events {
        let Event::Branch { id, name, latest, remote, current, archived } = event else { continue };
        if archived {
            continue;
        }
        let branch = Branch { id: id.clone(), name, head: latest.unwrap_or_default(), current, remote_only: remote };
        match out.iter_mut().find(|known| known.id == id) {
            Some(known) if known.remote_only && !remote => *known = branch,
            Some(_) => {}
            None => out.push(branch),
        }
    }
    // The current branch first, then by name.
    out.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Collects revisions from a history or file-history stream: each entry is followed by its
/// metadata.
#[derive(Default)]
pub struct RevisionCollector {
    pub revisions: Vec<Revision>,
    /// The file-history action of each revision, alongside `revisions`.
    pub actions: Vec<Action>,
}

impl RevisionCollector {
    pub fn push(&mut self, event: Event) {
        match event {
            Event::HistoryEntry { signature, number, parents } | Event::RevisionInfo { signature, number, parents } => {
                self.start(signature, number, parents, Action::Keep);
            }
            Event::FileHistory { signature, number, action, .. } => {
                self.start(signature, number, Vec::new(), action);
            }
            Event::Metadata { key, value } => {
                let Some(revision) = self.revisions.last_mut() else { return };
                match (key.as_str(), value) {
                    ("message", Value::Text(text)) => revision.message = text,
                    ("created-by", Value::Text(text)) => revision.author = text,
                    ("timestamp", Value::Number(ms)) => revision.timestamp_ms = ms,
                    ("branch", Value::Hex(id)) => revision.branch = id,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, signature: String, number: u64, parents: Vec<String>, action: Action) {
        self.revisions.push(Revision {
            signature,
            number,
            parents,
            branch: String::new(),
            message: String::new(),
            author: String::new(),
            timestamp_ms: 0,
        });
        self.actions.push(action);
    }
}

/// Orders revisions newest first with every child before its parents: of the revisions whose
/// children are all placed, the newest goes next. Duplicates are dropped.
pub fn newest_first(revisions: Vec<Revision>) -> Vec<Revision> {
    let mut by_signature: HashMap<String, Revision> = HashMap::new();
    for revision in revisions {
        by_signature.entry(revision.signature.clone()).or_insert(revision);
    }
    let mut children: HashMap<&str, usize> = HashMap::new();
    for revision in by_signature.values() {
        for parent in &revision.parents {
            if by_signature.contains_key(parent) {
                *children.entry(parent.as_str()).or_default() += 1;
            }
        }
    }
    let mut ready: BinaryHeap<(u64, u64, &str)> = by_signature
        .values()
        .filter(|revision| !children.contains_key(revision.signature.as_str()))
        .map(|revision| (revision.timestamp_ms, revision.number, revision.signature.as_str()))
        .collect();
    let mut order: Vec<String> = Vec::with_capacity(by_signature.len());
    while let Some((_, _, signature)) = ready.pop() {
        order.push(signature.to_owned());
        for parent in &by_signature[signature].parents {
            if let Some(count) = children.get_mut(parent.as_str()) {
                *count -= 1;
                if *count == 0 {
                    let parent = &by_signature[parent.as_str()];
                    ready.push((parent.timestamp_ms, parent.number, parent.signature.as_str()));
                }
            }
        }
    }
    order.into_iter().filter_map(|signature| by_signature.remove(&signature)).collect()
}

/// A directory of the working copy as the explorer lists it: what is on disk, the local change
/// of each entry (deleted files included, though they are gone), and locks.
pub fn list_directory(
    root: &Path,
    dir: &str,
    changes: &[Change],
    locks: &HashMap<String, (String, bool)>,
) -> std::io::Result<Vec<FileEntry>> {
    let full = if dir.is_empty() { root.to_path_buf() } else { root.join(dir) };
    let join = |name: &str| if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") };
    let mut entries = Vec::new();
    for item in std::fs::read_dir(&full)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        // The working copy's own state.
        if dir.is_empty() && (name == ".lore" || name == ".urc") {
            continue;
        }
        let meta = item.metadata()?;
        let path = join(&name);
        let change = changes.iter().find(|change| change.path == path).map(|change| change.action);
        let (lock, lock_mine) = locks.get(&path).cloned().unwrap_or_default();
        entries.push(FileEntry {
            name,
            path,
            dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            change,
            lock,
            lock_mine,
        });
    }
    // Files deleted locally are gone from disk but still part of the listing.
    for change in changes.iter().filter(|change| change.action == ChangeAction::Delete) {
        let parent = change.path.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("");
        if parent == dir && !entries.iter().any(|entry| entry.path == change.path) {
            let name = change.path.rsplit('/').next().unwrap_or(&change.path).to_owned();
            entries.push(FileEntry {
                name,
                path: change.path.clone(),
                dir: false,
                size: 0,
                change: Some(ChangeAction::Delete),
                lock: String::new(),
                lock_mine: false,
            });
        }
    }
    // A directory holding changes is marked modified, so they can be found from the root.
    for entry in entries.iter_mut().filter(|entry| entry.dir && entry.change.is_none()) {
        let prefix = format!("{}/", entry.path);
        if changes.iter().any(|change| change.path.starts_with(&prefix)) {
            entry.change = Some(ChangeAction::Modify);
        }
    }
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}

/// A user-facing message for a liblore failure.
pub fn describe(operation: &str, error: &lore_sys::Error) -> String {
    match error.code {
        // "Local modifications prevent synchronization".
        44 => format!("{operation}: local edits to files changed on the remote; submit or revert them first"),
        40 => format!("{operation}: nothing to commit"),
        // "Node not found": locking a path that is not in the working copy.
        83 => format!("{operation}: no such file"),
        _ if error.message.contains("resource already locked") => format!("{operation}: someone else holds the lock"),
        _ if error.message.contains("locked by somebody else") => {
            format!("{operation}: someone else holds the lock, and only a repository admin may release it")
        }
        _ => format!("{operation}: {error}"),
    }
}

/// Whether Lore refused a sync because local edits overlap remote changes.
pub fn is_overlap(error: &lore_sys::Error) -> bool {
    error.code == 44
}

/// Whether the file at `path` in `root` counts as binary for locking: by its extension when
/// `binary` or `text` lists it, else by a NUL byte in its first 8 KB, as git decides.
pub fn is_binary(root: &Path, path: &str, binary: &[String], text: &[String]) -> bool {
    let extension = Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let listed = |list: &[String]| list.iter().any(|item| item.trim_start_matches('.').eq_ignore_ascii_case(&extension));
    if !extension.is_empty() && listed(text) {
        return false;
    }
    if !extension.is_empty() && listed(binary) {
        return true;
    }
    let Ok(mut file) = std::fs::File::open(root.join(path)) else { return false };
    let mut head = [0u8; 8192];
    let mut filled = 0;
    while filled < head.len() {
        match std::io::Read::read(&mut file, &mut head[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
    }
    head[..filled].contains(&0)
}

/// Files changed on the remote branch since `signature` that are also changed locally.
/// `head` is the remote branch's newest revision when known (from a push notification);
/// otherwise the branch list says.
pub fn overlap(
    lore: &Lore,
    path: &str,
    branch: &str,
    signature: &str,
    head: Option<String>,
    local: &[String],
) -> Result<Vec<String>, lore_sys::Error> {
    let globals = globals(path);
    let mut head = head;
    if head.is_none() {
        lore.branch_list(&globals, |event| {
            if let Event::Branch { name, latest, remote: true, .. } = event {
                if name == branch {
                    head = latest;
                }
            }
        })?;
    }
    let Some(head) = head.filter(|head| head != signature) else { return Ok(Vec::new()) };
    let mut remote = Vec::new();
    lore.revision_diff(&globals, signature, &head, |event| {
        if let Event::DiffFile { path, file: true, .. } = event {
            remote.push(path.trim_start_matches('/').to_owned());
        }
    })?;
    let mut both: Vec<String> = local.iter().filter(|path| remote.contains(path)).cloned().collect();
    both.sort();
    both.dedup();
    Ok(both)
}

/// "a.png", "a.png and b.png", "a.png, b.png and 3 more".
pub fn list_paths(paths: &[String]) -> String {
    match paths {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, three] => format!("{one}, {two} and {three}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision(signature: &str, number: u64, timestamp_ms: u64, parents: &[&str]) -> Revision {
        Revision {
            signature: signature.into(),
            number,
            parents: parents.iter().map(|p| p.to_string()).collect(),
            branch: String::new(),
            message: String::new(),
            author: String::new(),
            timestamp_ms,
        }
    }

    #[test]
    fn history_is_newest_first_with_children_before_parents() {
        // main: r1 - r2 - r4(merge of r2 and f3); feature: f3 off r2, committed before r2's
        // child r4 but after... and a stale clock on f3 must not put it below its parent.
        let ordered = newest_first(vec![
            revision("r1", 1, 10, &[]),
            revision("r2", 2, 20, &["r1"]),
            revision("f3", 3, 5, &["r2"]),
            revision("r4", 4, 40, &["r2", "f3"]),
            revision("r2", 2, 20, &["r1"]),
        ]);
        let order: Vec<&str> = ordered.iter().map(|r| r.signature.as_str()).collect();
        assert_eq!(order, ["r4", "f3", "r2", "r1"]);
    }

    #[test]
    fn metadata_fills_the_revision_before_it() {
        let mut collector = RevisionCollector::default();
        collector.push(Event::HistoryEntry { signature: "a".into(), number: 2, parents: vec!["b".into()] });
        collector.push(Event::Metadata { key: "message".into(), value: Value::Text("Fix".into()) });
        collector.push(Event::Metadata { key: "created-by".into(), value: Value::Text("u1".into()) });
        collector.push(Event::Metadata { key: "timestamp".into(), value: Value::Number(7) });
        collector.push(Event::Metadata { key: "branch".into(), value: Value::Hex("br".into()) });
        collector.push(Event::HistoryEntry { signature: "b".into(), number: 1, parents: vec![] });
        assert_eq!(collector.revisions.len(), 2);
        let first = &collector.revisions[0];
        assert_eq!((first.message.as_str(), first.author.as_str(), first.timestamp_ms), ("Fix", "u1", 7));
        assert_eq!(first.branch, "br");
        assert_eq!(collector.revisions[1].message, "");
    }

    #[test]
    fn a_modification_is_keep_with_a_flag() {
        assert_eq!(change_action(Action::Keep, true), Some(ChangeAction::Modify));
        assert_eq!(change_action(Action::Keep, false), None);
        assert_eq!(change_action(Action::Delete, true), Some(ChangeAction::Delete));
    }

    #[test]
    fn branches_prefer_the_local_copy() {
        let branch = |id: &str, name: &str, latest: &str, remote, current| Event::Branch {
            id: id.into(),
            name: name.into(),
            latest: Some(latest.into()),
            remote,
            current,
            archived: false,
        };
        let list = branches(vec![
            branch("2", "feature", "f-remote", true, false),
            branch("1", "main", "m-local", false, true),
            branch("2", "feature", "f-local", false, false),
            branch("1", "main", "m-remote", true, false),
            branch("3", "other", "o", true, false),
        ]);
        let names: Vec<(&str, &str, bool)> =
            list.iter().map(|b| (b.name.as_str(), b.head.as_str(), b.remote_only)).collect();
        assert_eq!(names, [("main", "m-local", false), ("feature", "f-local", false), ("other", "o", true)]);
    }

    #[test]
    fn remote_base_drops_the_repository() {
        assert_eq!(remote_base("lore://host:41337/alice/demo"), "lore://host:41337");
        assert_eq!(remote_base("lore://host:41337"), "lore://host:41337");
    }

    #[test]
    fn listings_merge_disk_changes_and_locks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".lore")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("a.txt"), "one").unwrap();
        std::fs::write(root.join("src/b.rs"), "two").unwrap();
        let change = |path: &str, action| Change {
            path: path.into(),
            action,
            from: String::new(),
            staged: false,
            conflict: false,
            lock: String::new(),
            lock_mine: false,
        };
        let changes = vec![change("a.txt", ChangeAction::Modify), change("gone.txt", ChangeAction::Delete), change("src/b.rs", ChangeAction::Add)];
        let locks = HashMap::from([("a.txt".to_owned(), ("bob".to_owned(), false))]);

        let top = list_directory(root, "", &changes, &locks).unwrap();
        let summary: Vec<(&str, bool, Option<ChangeAction>, &str)> =
            top.iter().map(|e| (e.name.as_str(), e.dir, e.change, e.lock.as_str())).collect();
        assert_eq!(
            summary,
            [
                ("src", true, Some(ChangeAction::Modify), ""),
                ("a.txt", false, Some(ChangeAction::Modify), "bob"),
                ("gone.txt", false, Some(ChangeAction::Delete), ""),
            ]
        );
        assert_eq!(top[1].size, 3);

        let sub = list_directory(root, "src", &changes, &locks).unwrap();
        assert_eq!(sub[0].path, "src/b.rs");
        assert_eq!(sub[0].change, Some(ChangeAction::Add));
    }

    #[test]
    fn binary_files_by_content_and_by_extension() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.png"), [0x89, b'P', b'N', b'G', 0, 0, 0, 13]).unwrap();
        std::fs::write(root.join("notes.txt"), "plain text").unwrap();
        std::fs::write(root.join("mesh.fbx"), "; ASCII FBX").unwrap();
        std::fs::write(root.join("icon.svg"), [b'<', 0, b'>']).unwrap();
        let none: &[String] = &[];
        assert!(is_binary(root, "a.png", none, none));
        assert!(!is_binary(root, "notes.txt", none, none));
        assert!(!is_binary(root, "mesh.fbx", none, none));
        assert!(is_binary(root, "mesh.fbx", &[".FBX".into()], none));
        assert!(!is_binary(root, "icon.svg", none, &["svg".into()]));
        assert!(!is_binary(root, "missing.bin", none, none));
    }

    #[test]
    fn path_lists_stay_short() {
        let paths: Vec<String> = ["a", "b", "c", "d"].iter().map(|p| p.to_string()).collect();
        assert_eq!(list_paths(&paths[..1]), "a");
        assert_eq!(list_paths(&paths[..2]), "a and b");
        assert_eq!(list_paths(&paths[..3]), "a, b and c");
        assert_eq!(list_paths(&paths), "a, b and 2 more");
    }
}
