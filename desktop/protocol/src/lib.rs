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
pub const PROTOCOL_VERSION: u32 = 1;

/// Overrides the directory holding the socket, configuration and log, for tests and for
/// running more than one service.
pub const DIR_ENV: &str = "LORE_FORGE_DESKTOP_DIR";

pub mod methods {
    pub const HELLO: &str = "hello";
    pub const STATUS: &str = "status";
    pub const SYNC_NOW: &str = "sync_now";
    pub const SHUTDOWN: &str = "shutdown";
}

pub mod events {
    /// Progress of something the service is doing: [`super::Activity`].
    pub const ACTIVITY: &str = "activity";
    /// The workspace list changed: [`super::StatusResult`]'s `workspaces`.
    pub const WORKSPACES: &str = "workspaces";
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
}

/// A working copy the service looks after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Stable for the service's lifetime; frontends address the workspace by it.
    pub id: String,
    pub name: String,
    pub path: String,
    pub remote: String,
    pub state: WorkspaceState,
    pub autosync: Autosync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceState {
    /// Not checked yet.
    Unknown,
    Idle,
    Syncing,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autosync {
    #[default]
    Off,
    Interval,
    OnChange,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceParams {
    pub workspace: String,
}

/// Progress of one piece of work.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub workspace: String,
    /// What is being done, such as `sync`.
    pub kind: String,
    pub phase: Phase,
    /// 0 to 1 while running, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    pub message: String,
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
    fn fnv1a_matches_reference() {
        // Reference values for FNV-1a 64.
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
    }
}
