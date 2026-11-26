//! liblore, Lore's C API, loaded at run time.
//!
//! [`bindings`] is generated from the pinned release's `lore.h` by `lore-sys-gen`. The rest is
//! a small safe layer over the operations the client service uses: [`Lore::load`] opens the
//! library, and each operation runs one asynchronous liblore call, handing its events to a
//! closure as owned [`Event`]s until the call ends. Calls block the calling thread, so run
//! them on a blocking thread (`tokio::task::spawn_blocking`).
//!
//! See `.ai/designs/desktop-client.md`, "liblore".

// lore.h asks for every structure to be zeroed, then the fields a call uses set: `default()`
// and assignments say exactly that.
#![allow(clippy::field_reassign_with_default)]

pub mod bindings;

use std::path::Path;
use std::sync::mpsc;

use bindings as b;

/// The interface version these bindings were generated from.
pub const INTERFACE_VERSION: &str = "0.14.0";

/// The library's file name on this platform.
pub const LIBRARY_FILE: &str = if cfg!(windows) {
    "lore.dll"
} else if cfg!(target_os = "macos") {
    "liblore.dylib"
} else {
    "liblore.so"
};

pub struct Lore {
    lib: b::LoreLib,
    version: String,
}

/// Arguments every operation takes. Empty strings select liblore's defaults.
#[derive(Clone, Debug, Default)]
pub struct Globals {
    /// The working copy, or the directory to clone into.
    pub repository_path: String,
    /// Use only local data.
    pub local: bool,
    /// Do not connect to the server.
    pub offline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// liblore's error code; -1 for an internal error. 0 here means the call never reported
    /// completion.
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            write!(f, "liblore error {}", self.code)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for Error {}

/// What happened to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Keep,
    Add,
    Delete,
    Move,
    Copy,
}

impl Action {
    fn from_raw(raw: u32) -> Action {
        match raw {
            b::LORE_FILE_ACTION_ADD => Action::Add,
            b::LORE_FILE_ACTION_DELETE => Action::Delete,
            b::LORE_FILE_ACTION_MOVE => Action::Move,
            b::LORE_FILE_ACTION_COPY => Action::Copy,
            _ => Action::Keep,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File,
    Link,
}

/// A metadata value, as revision metadata carries them.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(u64),
    Bool(bool),
    /// A hash, context or address, as lowercase hex.
    Hex(String),
    Binary(Vec<u8>),
}

/// An event from a liblore call, copied out of the callback.
///
/// Signatures, branch and repository ids are lowercase hex. A zero hash is `None` or empty.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A non-fatal error during the call.
    Error { code: u32, message: String },
    /// A login wants the user to open `url`, entering or confirming `code`.
    AuthUrl { url: String, code: String },
    /// A login is still waiting for approval.
    AuthPending { elapsed_s: u64, remaining_s: u64 },
    UserInfo { id: String, name: String },
    Identity { auth_url: String, resource: String, user_id: String, expires_ms: u64 },
    Branch { id: String, name: String, latest: Option<String>, remote: bool, current: bool, archived: bool },
    HistoryEntry { signature: String, number: u64, parents: Vec<String> },
    RevisionInfo { signature: String, number: u64, parents: Vec<String> },
    /// A file changed by a revision, against its first parent.
    Delta { path: String, action: Action, modified: bool, file: bool, from: String },
    Metadata { key: String, value: Value },
    Status(Status),
    StatusFile(StatusFile),
    SyncProgress { files_done: u64, files_total: u64, bytes_done: u64, bytes_total: u64 },
    SyncRevision { signature: String, number: u64, merge: bool, conflict: bool },
    CommitRevision { signature: String, number: u64 },
    PushProgress { bytes_done: u64, bytes_total: u64 },
    CloneProgress { files_done: u64, files_total: u64, bytes_done: u64, bytes_total: u64 },
    DiffFile { path: String, action: Action, file: bool, from: String },
    FileHistory { signature: String, number: u64, action: Action, size: u64, from: String },
    Lock { branch: String, path: String, owner: String, locked_at: u64 },
    /// The acquire entries that follow were newly locked, or `ignored` (already ours).
    LockAcquireBegin { ignored: bool },
    LockAcquired { path: String },
    /// The release entries that follow; `not_found` when there was no such lock.
    LockReleaseBegin { not_found: bool },
    LockReleased { path: String },
    /// A path's lock holder (empty: unlocked).
    LockStatus { path: String, owner: String, locked_at: u64 },
    /// A notification subscription is live for `repository`.
    Subscribed { repository: String },
    Unsubscribed { repository: String },
    BranchCreated { branch: String },
    BranchDeleted { branch: String },
    /// Someone pushed `signature` to `branch`.
    BranchPushed { branch: String, signature: String, number: u64, user_id: String },
    ResourcesLocked { branch: String, user_id: String, paths: Vec<String> },
    ResourcesUnlocked { branch: String, user_id: String, paths: Vec<String> },
    Repository { id: String, name: String },
    /// A repository configuration value.
    Config { key: String, value: String },
    /// Any other event, by tag.
    Other(u32),
}

/// A working copy's position, from `repository_status`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub repository: String,
    pub branch: String,
    pub branch_name: String,
    pub revision: Option<String>,
    pub number: u64,
    pub staged: Option<String>,
    pub merging: Option<String>,
    pub local: Option<String>,
    pub local_number: u64,
    pub remote: Option<String>,
    pub remote_number: u64,
    pub local_ahead: bool,
    pub remote_ahead: bool,
    pub remote_available: bool,
    pub remote_authorized: bool,
}

/// A file with local changes, from `repository_status`.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusFile {
    pub path: String,
    pub size: u64,
    pub action: Action,
    pub kind: NodeKind,
    pub staged: bool,
    pub dirty: bool,
    pub conflict: bool,
    pub conflict_unresolved: bool,
    pub from: String,
}

impl Lore {
    /// Opens liblore at `path` and checks it is the interface version these bindings expect.
    pub fn load(path: &Path) -> Result<Lore, String> {
        // SAFETY: loading runs the library's initialisers; liblore is a plain Rust cdylib.
        let lib = unsafe { b::LoreLib::new(path) }.map_err(|error| format!("{}: {error}", path.display()))?;
        // SAFETY: lore_version returns a static NUL-terminated string.
        let version = unsafe { std::ffi::CStr::from_ptr(lib.lore_version()) }.to_string_lossy().into_owned();
        let interface = version.split('+').next().unwrap_or_default();
        if interface != INTERFACE_VERSION {
            return Err(format!(
                "{} is liblore {version}; this build needs interface {INTERFACE_VERSION}",
                path.display()
            ));
        }
        Ok(Lore { lib, version })
    }

    /// The library's version: the interface version, `+`, and the build name.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Runs one asynchronous call. `start` makes the call with the callback configuration;
    /// events other than completion go to `on` on this thread, until the call ends.
    fn call(&self, start: impl FnOnce(b::lore_event_callback_config_t), mut on: impl FnMut(Event)) -> Result<(), Error> {
        let (tx, rx) = mpsc::channel::<Raw>();
        let context = Box::into_raw(Box::new(tx)) as u64;
        start(b::lore_event_callback_config_t { user_context: context, func: Some(callback) });
        let mut result = Err(Error { code: 0, message: "liblore ended the call without completing it".into() });
        for raw in rx {
            match raw {
                Raw::Event(event) => on(event),
                Raw::Complete(status, message) => {
                    result = if status == 0 { Ok(()) } else { Err(Error { code: status, message }) }
                }
            }
        }
        result
    }

    pub fn auth_login_interactive(
        &self,
        globals: &Globals,
        remote_url: &str,
        reuse_session: bool,
        on: impl FnMut(Event),
    ) -> Result<(), Error> {
        let mut args = b::lore_auth_login_interactive_args_t::default();
        args.remote_url = s(remote_url);
        args.no_browser = 1;
        args.reuse_session = reuse_session.into();
        with_globals(globals, |g| {
            // SAFETY: `g` and `args` outlive the call, and liblore copies them before it returns.
            self.call(|cb| unsafe { self.lib.lore_auth_login_interactive_async(g, &args, cb) }, on)
        })
    }

    /// Stored logins, as [`Event::Identity`].
    pub fn auth_list(&self, globals: &Globals, on: impl FnMut(Event)) -> Result<(), Error> {
        let args = b::lore_auth_list_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_auth_list_async(g, &args, cb) }, on))
    }

    /// Display names for user ids, as [`Event::UserInfo`]. No ids resolves the current user.
    pub fn auth_user_info(&self, globals: &Globals, ids: &[String], on: impl FnMut(Event)) -> Result<(), Error> {
        let ids = strings(ids);
        let mut args = b::lore_auth_user_info_args_t::default();
        args.user_ids = array(&ids);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_auth_user_info_async(g, &args, cb) }, on))
    }

    /// The repositories at a remote, as [`Event::Repository`].
    pub fn repository_list(&self, globals: &Globals, url: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_repository_list_args_t::default();
        args.url = s(url);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_repository_list_async(g, &args, cb) }, on))
    }

    /// Clones `url` (a remote and repository name) into `globals.repository_path`.
    pub fn repository_clone(&self, globals: &Globals, url: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_repository_clone_args_t::default();
        args.repository_url = s(url);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_repository_clone_async(g, &args, cb) }, on))
    }

    /// A working copy's configuration value: `remote_url` or `identity`.
    pub fn repository_config_get(&self, globals: &Globals, key: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_repository_config_get_args_t::default();
        args.key = s(key);
        with_globals(globals, |g| {
            self.call(|cb| unsafe { self.lib.lore_repository_config_get_async(g, &args, cb) }, on)
        })
    }

    /// Waits for the working copy's outstanding background writes, so other processes (the
    /// CLI) see what the last call did.
    pub fn repository_flush(&self, globals: &Globals) -> Result<(), Error> {
        let args = b::lore_repository_flush_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_repository_flush_async(g, &args, cb) }, |_| {}))
    }

    /// The working copy's position and its changed files. `scan` walks the file system
    /// first, so edits made outside Lore are seen.
    pub fn repository_status(&self, globals: &Globals, scan: bool, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_repository_status_args_t::default();
        args.staged = 1;
        args.scan = scan.into();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_repository_status_async(g, &args, cb) }, on))
    }

    pub fn branch_list(&self, globals: &Globals, on: impl FnMut(Event)) -> Result<(), Error> {
        let args = b::lore_branch_list_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_branch_list_async(g, &args, cb) }, on))
    }

    pub fn branch_switch(&self, globals: &Globals, branch: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_branch_switch_args_t::default();
        args.branch = s(branch);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_branch_switch_async(g, &args, cb) }, on))
    }

    /// Up to `length` revisions back from `revision` (or the branch tip), first parents
    /// first, as [`Event::HistoryEntry`].
    pub fn revision_history(
        &self,
        globals: &Globals,
        branch: &str,
        revision: &str,
        length: u32,
        on: impl FnMut(Event),
    ) -> Result<(), Error> {
        let mut args = b::lore_revision_history_args_t::default();
        args.branch = s(branch);
        args.revision = s(revision);
        args.length = length;
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_revision_history_async(g, &args, cb) }, on))
    }

    /// A revision's record; `delta` adds its changed files, `metadata` its message and
    /// authors.
    pub fn revision_info(
        &self,
        globals: &Globals,
        revision: &str,
        delta: bool,
        metadata: bool,
        on: impl FnMut(Event),
    ) -> Result<(), Error> {
        let mut args = b::lore_revision_info_args_t::default();
        args.revision = s(revision);
        args.delta = delta.into();
        args.metadata = metadata.into();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_revision_info_async(g, &args, cb) }, on))
    }

    pub fn revision_diff(&self, globals: &Globals, from: &str, to: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_revision_diff_args_t::default();
        args.revision_source = s(from);
        args.revision_target = s(to);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_revision_diff_async(g, &args, cb) }, on))
    }

    /// Brings the working copy to the branch tip, keeping local changes.
    pub fn revision_sync(&self, globals: &Globals, on: impl FnMut(Event)) -> Result<(), Error> {
        let args = b::lore_revision_sync_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_revision_sync_async(g, &args, cb) }, on))
    }

    pub fn file_stage(&self, globals: &Globals, paths: &[String], on: impl FnMut(Event)) -> Result<(), Error> {
        let paths = strings(paths);
        let mut args = b::lore_file_stage_args_t::default();
        args.paths = array(&paths);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_file_stage_async(g, &args, cb) }, on))
    }

    pub fn file_unstage(&self, globals: &Globals, paths: &[String], on: impl FnMut(Event)) -> Result<(), Error> {
        let paths = strings(paths);
        let mut args = b::lore_file_unstage_args_t::default();
        args.paths = array(&paths);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_file_unstage_async(g, &args, cb) }, on))
    }

    pub fn revision_commit(&self, globals: &Globals, message: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_revision_commit_args_t::default();
        args.message = s(message);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_revision_commit_async(g, &args, cb) }, on))
    }

    /// Pushes the current branch.
    pub fn branch_push(&self, globals: &Globals, on: impl FnMut(Event)) -> Result<(), Error> {
        let args = b::lore_branch_push_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_branch_push_async(g, &args, cb) }, on))
    }

    /// Locks on `branch` (empty: every branch), as [`Event::Lock`].
    pub fn lock_file_query(&self, globals: &Globals, branch: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_lock_file_query_args_t::default();
        args.branch = s(branch);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_lock_file_query_async(g, &args, cb) }, on))
    }

    /// Locks `paths` on `branch`, as [`Event::LockAcquireBegin`] and [`Event::LockAcquired`].
    pub fn lock_file_acquire(&self, globals: &Globals, paths: &[String], branch: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let paths = strings(paths);
        let mut args = b::lore_lock_file_acquire_args_t::default();
        args.paths = array(&paths);
        args.branch = s(branch);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_lock_file_acquire_async(g, &args, cb) }, on))
    }

    /// Releases locks on `paths`, as [`Event::LockReleaseBegin`] and [`Event::LockReleased`].
    /// `owner` and `owner_id` name whose locks; empty for the caller's own.
    pub fn lock_file_release(
        &self,
        globals: &Globals,
        paths: &[String],
        branch: &str,
        owner: &str,
        owner_id: &str,
        on: impl FnMut(Event),
    ) -> Result<(), Error> {
        let paths = strings(paths);
        let mut args = b::lore_lock_file_release_args_t::default();
        args.paths = array(&paths);
        args.branch = s(branch);
        args.owner = s(owner);
        args.owner_id = s(owner_id);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_lock_file_release_async(g, &args, cb) }, on))
    }

    /// Who holds the locks on `paths`, as [`Event::LockStatus`].
    pub fn lock_file_status(&self, globals: &Globals, paths: &[String], branch: &str, on: impl FnMut(Event)) -> Result<(), Error> {
        let paths = strings(paths);
        let mut args = b::lore_lock_file_status_args_t::default();
        args.paths = array(&paths);
        args.branch = s(branch);
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_lock_file_status_async(g, &args, cb) }, on))
    }

    /// Subscribes to the working copy's repository's notifications. Events arrive until the
    /// subscription ends.
    pub fn notification_subscribe(&self, globals: &Globals, on: impl FnMut(Event)) -> Result<(), Error> {
        let args = b::lore_notification_subscribe_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_notification_subscribe_async(g, &args, cb) }, on))
    }

    pub fn notification_unsubscribe(&self, globals: &Globals, on: impl FnMut(Event)) -> Result<(), Error> {
        let args = b::lore_notification_unsubscribe_args_t::default();
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_notification_unsubscribe_async(g, &args, cb) }, on))
    }

    /// The revisions that changed `path`, newest first, as [`Event::FileHistory`].
    pub fn file_history(&self, globals: &Globals, path: &str, length: u32, on: impl FnMut(Event)) -> Result<(), Error> {
        let mut args = b::lore_file_history_args_t::default();
        args.path = s(path);
        args.length = length;
        with_globals(globals, |g| self.call(|cb| unsafe { self.lib.lore_file_history_async(g, &args, cb) }, on))
    }
}

impl Drop for Lore {
    /// Shuts liblore down, which flushes what its stores hold in memory. Every call has
    /// completed by now: each operation waits for its END.
    fn drop(&mut self) {
        // SAFETY: no call is in flight, as above.
        let status = unsafe { self.lib.lore_shutdown() };
        if status != 0 {
            eprintln!("liblore shutdown returned {status}");
        }
    }
}

/// What the callback hands back to [`Lore::call`].
enum Raw {
    Event(Event),
    Complete(i32, String),
}

/// liblore's callback. `context` is the boxed sender [`Lore::call`] made; END frees it.
unsafe extern "C" fn callback(event: *const b::lore_event_t, context: u64) {
    let sender = context as *mut mpsc::Sender<Raw>;
    // SAFETY: liblore passes a valid event for the duration of the callback.
    let event = unsafe { &*event };
    match event.tag {
        b::LORE_EVENT_END => {
            // SAFETY: END is the last event of the call, so nothing uses the sender after this.
            drop(unsafe { Box::from_raw(sender) });
        }
        b::LORE_EVENT_LOG | b::LORE_EVENT_PROGRESS => {}
        _ => {
            // SAFETY: the sender lives until END, and events of one call arrive one at a time.
            let sender = unsafe { &*sender };
            let raw = if event.tag == b::LORE_EVENT_COMPLETE {
                // SAFETY: the tag says which union member is set.
                let complete = unsafe { &event.__bindgen_anon_1.complete };
                Raw::Complete(complete.status, text(&complete.error.message))
            } else {
                // SAFETY: as above; decode reads only the member the tag names.
                Raw::Event(unsafe { decode(event) })
            };
            // The receiver is gone only if the caller panicked; nothing to do then.
            let _ = sender.send(raw);
        }
    }
}

/// Copies an event's data out.
///
/// # Safety
/// `event.tag` must name the union member that is set, as liblore guarantees.
unsafe fn decode(event: &b::lore_event_t) -> Event {
    let data = &event.__bindgen_anon_1;
    unsafe {
        match event.tag {
            b::LORE_EVENT_ERROR => {
                let e = &data.error;
                Event::Error { code: e.error_type, message: text(&e.error_inner) }
            }
            b::LORE_EVENT_AUTH_URL => {
                let e = &data.auth_url;
                Event::AuthUrl { url: text(&e.url), code: text(&e.user_code) }
            }
            b::LORE_EVENT_AUTH_PENDING => {
                let e = &data.auth_pending;
                Event::AuthPending { elapsed_s: e.elapsed_secs, remaining_s: e.remaining_secs }
            }
            b::LORE_EVENT_AUTH_USER_INFO => {
                let e = &data.auth_user_info;
                Event::UserInfo { id: text(&e.id), name: text(&e.name) }
            }
            b::LORE_EVENT_AUTH_IDENTITY => {
                let e = &data.auth_identity;
                Event::Identity {
                    auth_url: text(&e.auth_url),
                    resource: text(&e.resource),
                    user_id: text(&e.user_id),
                    expires_ms: e.expires,
                }
            }
            b::LORE_EVENT_BRANCH_LIST_ENTRY => {
                let e = &data.branch_list_entry;
                Event::Branch {
                    id: hex(&e.id.data),
                    name: text(&e.name),
                    latest: hash(&e.latest),
                    remote: e.location == b::LORE_BRANCH_LOCATION_REMOTE,
                    current: e.is_current != 0,
                    archived: e.archived != 0,
                }
            }
            b::LORE_EVENT_REVISION_HISTORY_ENTRY => {
                let e = &data.revision_history_entry;
                Event::HistoryEntry {
                    signature: hex(&e.revision.data),
                    number: e.revision_number,
                    parents: e.parent.iter().filter_map(hash).collect(),
                }
            }
            b::LORE_EVENT_REVISION_INFO => {
                let e = &data.revision_info;
                Event::RevisionInfo {
                    signature: hex(&e.revision.data),
                    number: e.revision_number,
                    parents: e.parent.iter().filter_map(hash).collect(),
                }
            }
            b::LORE_EVENT_REVISION_INFO_DELTA => {
                let e = &data.revision_info_delta;
                Event::Delta {
                    path: text(&e.path),
                    action: Action::from_raw(e.action),
                    modified: e.flag_modify != 0,
                    file: e.flag_file != 0,
                    from: text(&e.from_path),
                }
            }
            b::LORE_EVENT_METADATA => {
                let e = &data.metadata;
                Event::Metadata { key: text(&e.key), value: metadata(&e.value) }
            }
            b::LORE_EVENT_REPOSITORY_STATUS_REVISION => {
                let e = &data.repository_status_revision;
                Event::Status(Status {
                    repository: hex(&e.repository.data),
                    branch: hex(&e.branch.data),
                    branch_name: text(&e.branch_name),
                    revision: hash(&e.revision),
                    number: e.revision_number,
                    staged: hash(&e.revision_staged),
                    merging: hash(&e.revision_merged),
                    local: hash(&e.revision_local),
                    local_number: e.revision_local_number,
                    remote: hash(&e.revision_remote),
                    remote_number: e.revision_remote_number,
                    local_ahead: e.is_local_ahead != 0,
                    remote_ahead: e.is_remote_ahead != 0,
                    remote_available: e.remote_available != 0,
                    remote_authorized: e.remote_authorized != 0,
                })
            }
            b::LORE_EVENT_REPOSITORY_STATUS_FILE => {
                let e = &data.repository_status_file;
                Event::StatusFile(StatusFile {
                    path: text(&e.path),
                    size: e.size,
                    action: Action::from_raw(e.action),
                    kind: match e.type_ {
                        b::LORE_NODE_TYPE_DIRECTORY => NodeKind::Directory,
                        b::LORE_NODE_TYPE_LINK => NodeKind::Link,
                        _ => NodeKind::File,
                    },
                    staged: e.flag_staged != 0,
                    dirty: e.flag_dirty != 0,
                    conflict: e.flag_conflict != 0,
                    conflict_unresolved: e.flag_conflict_unresolved != 0,
                    from: text(&e.from_path),
                })
            }
            b::LORE_EVENT_REVISION_SYNC_PROGRESS => {
                let e = &data.revision_sync_progress;
                Event::SyncProgress {
                    files_done: (e.file_update + e.file_delete) as u64,
                    files_total: (e.file_update_total + e.file_delete_total) as u64,
                    bytes_done: e.bytes_update,
                    bytes_total: e.bytes_update_total,
                }
            }
            b::LORE_EVENT_REVISION_SYNC_REVISION => {
                let e = &data.revision_sync_revision;
                Event::SyncRevision {
                    signature: hex(&e.revision.data),
                    number: e.revision_number,
                    merge: e.flag_merge != 0,
                    conflict: e.flag_conflict != 0,
                }
            }
            b::LORE_EVENT_REVISION_COMMIT_REVISION => {
                let e = &data.revision_commit_revision;
                Event::CommitRevision { signature: hex(&e.revision.data), number: e.revision_number }
            }
            b::LORE_EVENT_BRANCH_PUSH_FRAGMENT_PROGRESS => {
                let e = &data.branch_push_fragment_progress;
                Event::PushProgress { bytes_done: e.bytes_transferred, bytes_total: e.bytes_total }
            }
            b::LORE_EVENT_REPOSITORY_CLONE_PROGRESS => {
                let c = &data.repository_clone_progress.count;
                Event::CloneProgress {
                    files_done: c.file_complete,
                    files_total: c.file_count,
                    bytes_done: c.bytes_transferred,
                    bytes_total: c.bytes_total,
                }
            }
            b::LORE_EVENT_REVISION_DIFF_FILE => {
                let e = &data.revision_diff_file;
                Event::DiffFile {
                    path: text(&e.path),
                    action: Action::from_raw(e.action),
                    file: e.new_is_file != 0 || e.old_is_file != 0,
                    from: text(&e.from_path),
                }
            }
            b::LORE_EVENT_FILE_HISTORY => {
                let e = &data.file_history;
                Event::FileHistory {
                    signature: hex(&e.revision.data),
                    number: e.revision_number,
                    action: Action::from_raw(e.action),
                    size: e.size,
                    from: text(&e.from_path),
                }
            }
            b::LORE_EVENT_LOCK_FILE_QUERY => {
                let e = &data.lock_file_query;
                Event::Lock {
                    branch: hex(&e.branch.data),
                    path: text(&e.path),
                    owner: text(&e.owner),
                    locked_at: e.locked_at,
                }
            }
            b::LORE_EVENT_LOCK_FILE_ACQUIRE_BEGIN => {
                Event::LockAcquireBegin { ignored: data.lock_file_acquire_begin.ignored != 0 }
            }
            b::LORE_EVENT_LOCK_FILE_ACQUIRE => Event::LockAcquired { path: text(&data.lock_file_acquire.path) },
            b::LORE_EVENT_LOCK_FILE_RELEASE_BEGIN => {
                Event::LockReleaseBegin { not_found: data.lock_file_release_begin.not_found != 0 }
            }
            b::LORE_EVENT_LOCK_FILE_RELEASE => Event::LockReleased { path: text(&data.lock_file_release.path) },
            b::LORE_EVENT_LOCK_FILE_STATUS => {
                let e = &data.lock_file_status;
                Event::LockStatus { path: text(&e.path), owner: text(&e.owner), locked_at: e.locked_at }
            }
            b::LORE_EVENT_NOTIFICATION_SUBSCRIBED => {
                Event::Subscribed { repository: hex(&data.notification_subscribed.repository.data) }
            }
            b::LORE_EVENT_NOTIFICATION_UNSUBSCRIBED => {
                Event::Unsubscribed { repository: hex(&data.notification_unsubscribed.repository.data) }
            }
            b::LORE_EVENT_NOTIFICATION_BRANCH_CREATED => {
                Event::BranchCreated { branch: hex(&data.notification_branch_created.branch.data) }
            }
            b::LORE_EVENT_NOTIFICATION_BRANCH_DELETED => {
                Event::BranchDeleted { branch: hex(&data.notification_branch_deleted.branch.data) }
            }
            b::LORE_EVENT_NOTIFICATION_BRANCH_PUSHED => {
                let e = &data.notification_branch_pushed;
                Event::BranchPushed {
                    branch: hex(&e.branch.data),
                    signature: hex(&e.revision.data),
                    number: e.revision_number,
                    user_id: text(&e.user_id),
                }
            }
            b::LORE_EVENT_NOTIFICATION_RESOURCE_LOCKED => {
                let e = &data.notification_resource_locked;
                Event::ResourcesLocked { branch: hex(&e.branch.data), user_id: text(&e.user_id), paths: texts(&e.paths) }
            }
            b::LORE_EVENT_NOTIFICATION_RESOURCE_UNLOCKED => {
                let e = &data.notification_resource_unlocked;
                Event::ResourcesUnlocked { branch: hex(&e.branch.data), user_id: text(&e.user_id), paths: texts(&e.paths) }
            }
            b::LORE_EVENT_REPOSITORY_LIST_ENTRY => {
                let e = &data.repository_list_entry;
                Event::Repository { id: hex(&e.id.data), name: text(&e.name) }
            }
            b::LORE_EVENT_REPOSITORY_CONFIG_GET => {
                let e = &data.repository_config_get;
                Event::Config { key: text(&e.key), value: text(&e.value) }
            }
            other => Event::Other(other),
        }
    }
}

/// # Safety
/// `value.tag` must name the union member that is set.
unsafe fn metadata(value: &b::lore_metadata_t) -> Value {
    let data = &value.__bindgen_anon_1;
    unsafe {
        match value.tag {
            b::LORE_METADATA_TYPE_STRING => Value::Text(text(&data.string)),
            b::LORE_METADATA_TYPE_NUMERIC => Value::Number(data.numeric),
            b::LORE_METADATA_TYPE_BOOLEAN => Value::Bool(data.boolean != 0),
            b::LORE_METADATA_TYPE_HASH => Value::Hex(hex(&data.hash.data)),
            b::LORE_METADATA_TYPE_CONTEXT => Value::Hex(hex(&data.context.data)),
            b::LORE_METADATA_TYPE_ADDRESS => {
                Value::Hex(format!("{}-{}", hex(&data.address.hash.data), hex(&data.address.context.data)))
            }
            _ => {
                let binary = &data.binary;
                if binary.payload.is_null() || binary.length == 0 {
                    Value::Binary(Vec::new())
                } else {
                    Value::Binary(std::slice::from_raw_parts(binary.payload.cast::<u8>(), binary.length).to_vec())
                }
            }
        }
    }
}

/// Builds the globals structure, borrowing `globals`' strings for the call.
fn with_globals<R>(globals: &Globals, f: impl FnOnce(&b::lore_global_args_t) -> R) -> R {
    let mut g = b::lore_global_args_t::default();
    g.repository_path = s(&globals.repository_path);
    // Relative paths (file arguments, and the scan's root) resolve against the working copy
    // rather than the service's own directory.
    g.working_directory = s(&globals.repository_path);
    g.local = globals.local.into();
    g.offline = globals.offline.into();
    f(&g)
}

/// Borrows `text` as a liblore string. liblore copies it before the call returns.
fn s(text: &str) -> b::lore_string_t {
    if text.is_empty() {
        b::lore_string_t { string: std::ptr::null(), length: 0 }
    } else {
        b::lore_string_t { string: text.as_ptr().cast(), length: text.len() }
    }
}

fn strings(items: &[String]) -> Vec<b::lore_string_t> {
    items.iter().map(|item| s(item)).collect()
}

fn array(items: &[b::lore_string_t]) -> b::lore_string_array_t {
    b::lore_string_array_t { ptr: if items.is_empty() { std::ptr::null() } else { items.as_ptr() }, count: items.len() }
}

/// Copies a liblore string; invalid UTF-8 is replaced.
fn text(value: &b::lore_string_t) -> String {
    if value.length == 0 || value.string.is_null() {
        return String::new();
    }
    // SAFETY: liblore guarantees `length` bytes at `string` for the callback's duration.
    let bytes = unsafe { std::slice::from_raw_parts(value.string.cast::<u8>(), value.length) };
    String::from_utf8_lossy(bytes).into_owned()
}

/// Copies a liblore string array.
fn texts(value: &b::lore_string_array_t) -> Vec<String> {
    if value.count == 0 || value.ptr.is_null() {
        return Vec::new();
    }
    // SAFETY: liblore guarantees `count` strings at `ptr` for the callback's duration.
    unsafe { std::slice::from_raw_parts(value.ptr, value.count) }.iter().map(text).collect()
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 15)] as char);
    }
    out
}

fn hash(value: &b::lore_hash_t) -> Option<String> {
    value.data.iter().any(|byte| *byte != 0).then(|| hex(&value.data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_borrow_and_copy() {
        let empty = s("");
        assert!(empty.string.is_null());
        assert_eq!(text(&empty), "");
        let owned = String::from("héllo");
        assert_eq!(text(&s(&owned)), "héllo");
    }

    #[test]
    fn zero_hashes_are_none() {
        assert_eq!(hash(&b::lore_hash_t { data: [0; 32] }), None);
        let mut data = [0; 32];
        data[31] = 0xab;
        assert_eq!(hash(&b::lore_hash_t { data }).unwrap(), format!("{}ab", "0".repeat(62)));
    }

    #[test]
    fn a_missing_library_is_reported() {
        let error = Lore::load(Path::new("/nonexistent/liblore")).err().unwrap();
        assert!(error.contains("/nonexistent/liblore"), "{error}");
    }

    /// Runs against a real liblore when `LORE_FORGE_LIBLORE` names one.
    #[test]
    fn loads_the_pinned_library_when_present() {
        let Some(path) = std::env::var_os("LORE_FORGE_LIBLORE") else { return };
        let lore = Lore::load(Path::new(&path)).unwrap();
        assert!(lore.version().starts_with(INTERFACE_VERSION));
        let mut identities = 0;
        let dir = tempfile_dir();
        let globals = Globals { repository_path: dir.clone(), ..Globals::default() };
        // A directory that is not a working copy fails cleanly rather than hanging.
        let result = lore.repository_status(&globals, false, |_| identities += 1);
        assert!(result.is_err(), "{result:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn tempfile_dir() -> String {
        let dir = std::env::temp_dir().join(format!("lore-sys-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }
}
