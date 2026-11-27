//! The protocol between the client service and its frontends (the desktop GUI and the TUI).
//!
//! JSON-RPC 2.0, one message per line, over a local socket private to the user. A client's
//! first request is [`methods::HELLO`]; after it the service also sends notifications
//! ([`events`]) to that client. The C++ GUI implements the same messages by hand, so this
//! crate is the reference: change both together and bump [`PROTOCOL_VERSION`] when an older
//! peer would misread a message.
//!
//! See `.ai/designs/desktop-client.md`.

use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = 3;

/// Overrides the directory holding the socket, configuration and log, for tests and for
/// running more than one service.
pub const DIR_ENV: &str = "LORE_FORGE_DESKTOP_DIR";

pub mod methods {
    pub const HELLO: &str = "hello";
    pub const STATUS: &str = "status";
    /// Re-reads a workspace's position and scans it for local changes.
    pub const REFRESH: &str = "refresh";
    /// Pulls the branch tip into a workspace, keeping local edits.
    pub const SYNC_NOW: &str = "sync_now";
    /// Stages the given files, commits them and pushes: [`SubmitParams`].
    pub const SUBMIT: &str = "submit";
    pub const CHANGES: &str = "changes";
    pub const HISTORY: &str = "history";
    pub const REVISION: &str = "revision";
    pub const FILES: &str = "files";
    pub const FILE_HISTORY: &str = "file_history";
    /// Starts a sign-in to a remote; progress follows as [`super::events::LOGIN`].
    pub const LOGIN: &str = "login";
    pub const REPOSITORIES: &str = "repositories";
    pub const WORKSPACE_ADD: &str = "workspace_add";
    pub const WORKSPACE_CLONE: &str = "workspace_clone";
    pub const WORKSPACE_REMOVE: &str = "workspace_remove";
    pub const SHUTDOWN: &str = "shutdown";
    /// `{workspace}` -> [`LocksResult`](crate::LocksResult): the current branch's locks.
    pub const LOCKS: &str = "locks";
    /// [`PathsParams`](crate::PathsParams) -> [`LockResult`](crate::LockResult).
    pub const LOCK: &str = "lock";
    /// [`UnlockParams`](crate::UnlockParams) -> [`UnlockResult`](crate::UnlockResult).
    pub const UNLOCK: &str = "unlock";
    /// [`WorkspaceSettingsParams`](crate::WorkspaceSettingsParams) -> the workspace.
    pub const WORKSPACE_SETTINGS: &str = "workspace_settings";
}

pub mod events {
    /// Progress of something the service is doing: [`super::Activity`].
    pub const ACTIVITY: &str = "activity";
    /// The workspace list changed: [`super::StatusResult`]'s `workspaces`.
    pub const WORKSPACES: &str = "workspaces";
    /// A sign-in moved on: [`super::Login`].
    pub const LOGIN: &str = "login";
    /// [`LocksChanged`](crate::LocksChanged): a workspace's locks changed; ask `locks` again.
    pub const LOCKS: &str = "locks";
    /// [`Notice`](crate::Notice): something the user should hear about now.
    pub const NOTICE: &str = "notice";
}

/// JSON-RPC error codes. The standard ones, then ours from -32000.
pub mod codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// A request other than `hello` arrived before `hello`.
    pub const HELLO_FIRST: i64 = -32000;
    /// The client speaks a protocol version the service does not.
    pub const UNSUPPORTED_PROTOCOL: i64 = -32001;
    /// No workspace has the given id.
    pub const NO_SUCH_WORKSPACE: i64 = -32002;
    /// The workspace is already doing something that conflicts.
    pub const BUSY: i64 = -32003;
    /// liblore could not be loaded; the message says where the service looked.
    pub const NO_LIBLORE: i64 = -32004;
    /// liblore refused or failed the operation; the message is liblore's.
    pub const LORE_ERROR: i64 = -32005;
    /// A submit included files someone else has locked.
    pub const LOCKED: i64 = -32006;
}

/// A request from a frontend.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// A reply to one request: `result` or `error`, never both.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: Value, result: Value) -> Self {
        Response { jsonrpc: "2.0".into(), id, result: Some(result), error: None }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Response { jsonrpc: "2.0".into(), id, result: None, error: Some(RpcError { code, message: message.into() }) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// A message from the service that answers nothing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    pub params: Value,
}

impl Notification {
    pub fn new(method: &str, params: impl Serialize) -> Self {
        Notification {
            jsonrpc: "2.0".into(),
            method: method.into(),
            params: serde_json::to_value(params).expect("protocol types serialize"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol: u32,
    /// The frontend's name and version, for the service's log.
    pub client: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelloResult {
    pub protocol: u32,
    /// The service's name and version.
    pub service: String,
    pub pid: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StatusResult {
    pub workspaces: Vec<Workspace>,
    pub uptime_s: u64,
    /// liblore's version, or why it could not be loaded.
    pub liblore: Liblore,
    /// The stored sign-ins.
    pub accounts: Vec<Account>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Liblore {
    Loaded { version: String },
    Missing { error: String },
}

/// A stored sign-in: one per auth service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The auth service, such as `oidc+https://forge.example.com`.
    pub auth_url: String,
    pub user_id: String,
    /// The user's name, when known.
    pub name: String,
    pub expires_ms: u64,
}

/// A working copy the service looks after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Derived from the path, so it stays the same across restarts.
    pub id: String,
    pub name: String,
    pub path: String,
    /// The repository's URL, `lore://host:port/owner/name`.
    pub remote: String,
    pub state: WorkspaceState,
    pub autosync: Autosync,
    /// The current branch's name; empty until read.
    #[serde(default)]
    pub branch: String,
    /// The current revision's number and signature.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub signature: String,
    /// Files changed in the working copy, at the last scan.
    #[serde(default)]
    pub changes: u64,
    /// Local revisions the remote does not have.
    #[serde(default)]
    pub ahead: bool,
    /// Remote revisions not synced here.
    #[serde(default)]
    pub behind: bool,
    /// Whether the remote answered, and accepted our sign-in.
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub signed_in: bool,
    /// The last failure, until the next success.
    #[serde(default)]
    pub error: String,
    /// Seconds between autosyncs; also the fallback check for `on_change`.
    #[serde(default = "default_interval")]
    pub interval_s: u64,
    /// Lock binary files when they are first edited.
    #[serde(default)]
    pub lock_on_edit: bool,
    /// Why autosync is holding back, until it can go on.
    #[serde(default)]
    pub warning: String,
}

pub const DEFAULT_INTERVAL_S: u64 = 300;

fn default_interval() -> u64 {
    DEFAULT_INTERVAL_S
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceState {
    /// Not checked yet.
    Unknown,
    Idle,
    /// Busy with a sync, submit or clone.
    Syncing,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autosync {
    #[default]
    Off,
    /// Every `interval_s`.
    Interval,
    /// As soon as someone pushes to the branch, and every `interval_s` as a fallback.
    OnChange,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceParams {
    pub workspace: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmitParams {
    pub workspace: String,
    pub message: String,
    /// Repository-relative paths to commit; other local changes stay local.
    pub paths: Vec<String>,
    /// Keep your locks on the submitted files; by default the submit releases them.
    #[serde(default)]
    pub keep_locks: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PathsParams {
    pub workspace: String,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnlockParams {
    pub workspace: String,
    pub paths: Vec<String>,
    /// Release other people's locks too, which Lore allows repository admins.
    #[serde(default)]
    pub force: bool,
}

/// Changes to a workspace's policies; absent fields stay as they are.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceSettingsParams {
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autosync: Option<Autosync>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_on_edit: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryParams {
    pub workspace: String,
    /// Revisions to read per branch, newest first. 0 means 50.
    #[serde(default)]
    pub limit: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevisionParams {
    pub workspace: String,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PathParams {
    pub workspace: String,
    /// Repository-relative, `/`-separated; empty for the root.
    #[serde(default)]
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteParams {
    /// A remote, `lore://host:port`, or a repository URL on it.
    pub remote: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceAddParams {
    /// An existing working copy.
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceCloneParams {
    /// The repository's URL, `lore://host:port/owner/name`.
    pub url: String,
    /// The directory to clone into; created if missing, and must be empty.
    pub path: String,
}

/// A local change, from `changes`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub action: ChangeAction,
    /// The old path of a move or copy.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default)]
    pub staged: bool,
    #[serde(default)]
    pub conflict: bool,
    /// Who holds the file's lock; empty when nobody does.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lock: String,
    #[serde(default)]
    pub lock_mine: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    Add,
    Modify,
    Delete,
    Move,
    Copy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangesResult {
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub id: String,
    pub name: String,
    /// The tip's signature; empty for a branch with no revisions.
    pub head: String,
    pub current: bool,
    /// Known only on the remote.
    #[serde(default)]
    pub remote_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub signature: String,
    pub number: u64,
    /// First parent first.
    pub parents: Vec<String>,
    /// The id of the branch it was committed on.
    pub branch: String,
    pub message: String,
    /// The creator's name, or their user id when the name is unknown.
    pub author: String,
    pub timestamp_ms: u64,
}

/// `history`: every branch, and their revisions in one list, newest first with every child
/// before its parents, as the graph's lane layout needs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryResult {
    pub branches: Vec<Branch>,
    pub revisions: Vec<Revision>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevisionResult {
    pub revision: Revision,
    pub changes: Vec<Change>,
}

/// One entry of a directory listing: the working copy on disk, with local state and locks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
    /// The local change, if any. A deleted file is listed though it is not on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<ChangeAction>,
    /// Who holds a lock on it: a name, or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lock: String,
    /// Whether the lock is the signed-in user's.
    #[serde(default)]
    pub lock_mine: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilesResult {
    pub path: String,
    /// Directories first, then by name.
    pub entries: Vec<FileEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileHistoryResult {
    pub path: String,
    pub revisions: Vec<Revision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub id: String,
    /// `owner/name`.
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepositoriesResult {
    pub remote: String,
    pub repositories: Vec<Repository>,
}

/// A lock on the current branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    pub path: String,
    /// The holder's name, or their id when the name is unknown.
    pub owner: String,
    pub owner_id: String,
    pub mine: bool,
    pub locked_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocksResult {
    pub branch: String,
    /// Yours first, then by path.
    pub locks: Vec<Lock>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LockResult {
    /// Newly locked.
    pub locked: Vec<String>,
    /// Already yours.
    pub already: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UnlockResult {
    pub released: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocksChanged {
    pub workspace: String,
}

/// A warning for the user: autosync held back, an edit to a file someone else locked, a lock
/// that could not be taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub workspace: String,
    pub message: String,
}

/// A sign-in's progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub remote: String,
    pub phase: LoginPhase,
    /// Where to approve it, and the code to enter or confirm there.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    /// The signed-in user's name, once done; the failure, once failed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginPhase {
    /// Waiting for the user to approve at `url`.
    Waiting,
    Done,
    Failed,
}

/// Progress of one piece of work.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub workspace: String,
    /// What is being done: `sync`, `submit` or `clone`.
    pub kind: String,
    pub phase: Phase,
    /// 0 to 1 while running, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    pub message: String,
    /// Bytes moving to or from the server, once liblore has counted any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Transfer>,
}

/// A sync's, submit's or clone's bytes so far. On `finished`, the whole transfer: `rate` is then
/// its average.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transfer {
    pub direction: Direction,
    pub bytes_done: u64,
    /// 0 while liblore is still finding the work to do.
    pub bytes_total: u64,
    /// Bytes per second over the last few seconds; absent until there is enough to measure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// To the server: a submit's push.
    Up,
    /// From the server: a sync or a clone. A sync counts the bytes of the files it writes, some
    /// of which may come from the local cache rather than the network.
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Started,
    Running,
    Finished,
    Failed,
}

/// Where the service keeps its socket, configuration and log.
///
/// - macOS: `~/Library/Application Support/lore-forge`
/// - Linux: `$XDG_RUNTIME_DIR/lore-forge` for the socket, `$XDG_CONFIG_HOME/lore-forge` (or
///   `~/.config/lore-forge`) for the rest
/// - Windows: `%APPDATA%\lore-forge`; the socket is a named pipe
///
/// [`DIR_ENV`] puts everything in one directory instead.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config_dir: PathBuf,
    /// The socket's directory on Unix. Unused on Windows.
    pub runtime_dir: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self, String> {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        if let Some(dir) = var(DIR_ENV) {
            return Ok(Paths { config_dir: dir.clone(), runtime_dir: dir });
        }
        let home = || var("HOME").ok_or_else(|| "HOME is not set".to_owned());
        if cfg!(target_os = "macos") {
            let dir = home()?.join("Library/Application Support/lore-forge");
            Ok(Paths { config_dir: dir.clone(), runtime_dir: dir })
        } else if cfg!(windows) {
            let dir = var("APPDATA").ok_or("APPDATA is not set")?.join("lore-forge");
            Ok(Paths { config_dir: dir.clone(), runtime_dir: dir })
        } else {
            let config = match var("XDG_CONFIG_HOME") {
                Some(dir) => dir,
                None => home()?.join(".config"),
            }
            .join("lore-forge");
            let runtime = match var("XDG_RUNTIME_DIR") {
                Some(dir) => dir.join("lore-forge"),
                None => home()?.join(".local/state/lore-forge"),
            };
            Ok(Paths { config_dir: config, runtime_dir: runtime })
        }
    }

    /// The Unix socket's path.
    pub fn socket(&self) -> PathBuf {
        self.runtime_dir.join("service.sock")
    }

    /// The Windows named pipe's name. Per user, and per [`DIR_ENV`] directory when that is
    /// set, so test services do not collide with the real one.
    pub fn pipe_name(&self) -> String {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        let mut name = format!(r"\\.\pipe\lore-forge-service-{}", sanitize(&user));
        if std::env::var_os(DIR_ENV).is_some() {
            name.push('-');
            name.push_str(&format!("{:016x}", fnv1a(self.runtime_dir.to_string_lossy().as_bytes())));
        }
        name
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("desktop.toml")
    }

    pub fn log_file(&self) -> PathBuf {
        self.config_dir.join("service.log")
    }
}

fn sanitize(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// FNV-1a, so the GUI can derive the same pipe name without a hashing library.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_carry_result_or_error() {
        let ok = serde_json::to_string(&Response::ok(1.into(), serde_json::json!({}))).unwrap();
        assert_eq!(ok, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        let err = serde_json::to_string(&Response::err(2.into(), codes::BUSY, "busy")).unwrap();
        assert_eq!(err, r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32003,"message":"busy"}}"#);
    }

    #[test]
    fn enums_are_snake_case() {
        assert_eq!(serde_json::to_string(&Autosync::OnChange).unwrap(), r#""on_change""#);
        assert_eq!(serde_json::to_string(&WorkspaceState::Syncing).unwrap(), r#""syncing""#);
    }

    #[test]
    fn workspaces_without_lore_fields_still_parse() {
        let workspace: Workspace = serde_json::from_value(serde_json::json!({
            "id": "w", "name": "n", "path": "/p", "remote": "", "state": "idle", "autosync": "off"
        }))
        .unwrap();
        assert_eq!(workspace.branch, "");
        assert!(!workspace.signed_in);
    }

    #[test]
    fn fnv1a_matches_reference() {
        // Reference values for FNV-1a 64.
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
    }
}
