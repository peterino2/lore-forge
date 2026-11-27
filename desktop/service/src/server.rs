//! The service's state and the protocol over one connection.
//!
//! Workspaces come from `desktop.toml`; everything about them comes from liblore (see
//! `lore.rs`). Requests on one connection are answered concurrently, each by id, so a slow
//! history read does not hold up a status call. Long work (sync, submit, clone, sign-in)
//! answers at once and reports through `activity` and `login` events.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

use forge_protocol::Account;
use forge_protocol::Activity;
use forge_protocol::Change;
use forge_protocol::Direction;
use forge_protocol::ChangesResult;
use forge_protocol::FileHistoryResult;
use forge_protocol::FilesResult;
use forge_protocol::HelloParams;
use forge_protocol::HelloResult;
use forge_protocol::HistoryParams;
use forge_protocol::HistoryResult;
use forge_protocol::LocksChanged;
use forge_protocol::Notice;
use forge_protocol::PathsParams;
use forge_protocol::UnlockParams;
use forge_protocol::WorkspaceSettingsParams;
use forge_protocol::Liblore;
use forge_protocol::Login;
use forge_protocol::LoginPhase;
use forge_protocol::Notification;
use forge_protocol::PROTOCOL_VERSION;
use forge_protocol::PathParams;
use forge_protocol::Phase;
use forge_protocol::Transfer;
use forge_protocol::RemoteParams;
use forge_protocol::RepositoriesResult;
use forge_protocol::Repository;
use forge_protocol::Request;
use forge_protocol::Response;
use forge_protocol::Revision;
use forge_protocol::RevisionParams;
use forge_protocol::RevisionResult;
use forge_protocol::StatusResult;
use forge_protocol::SubmitParams;
use forge_protocol::Workspace;
use forge_protocol::WorkspaceAddParams;
use forge_protocol::WorkspaceCloneParams;
use forge_protocol::WorkspaceParams;
use forge_protocol::WorkspaceState;
use forge_protocol::codes;
use forge_protocol::events;
use forge_protocol::methods;
use lore_sys::Event;
use lore_sys::Lore;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::mpsc;

use crate::config::Config;
use crate::config::WorkspaceConfig;
use crate::lore;

mod locks;
mod watch;

use watch::Watches;

/// The longest message accepted from a frontend. SUBMIT names every chosen file, about 60 bytes
/// each, so this takes over a million.
const MAX_LINE: u64 = 64 << 20;
/// How many branches `history` reads, and revisions per branch by default.
const MAX_BRANCHES: usize = 12;
const DEFAULT_HISTORY: u32 = 50;

type Failure = (i64, String);

/// One workspace: what frontends see, and what the service keeps beside it.
struct Entry {
    workspace: Workspace,
    /// The local changes at the last scan.
    changes: Vec<Change>,
    /// A sync, submit or clone is running.
    busy: bool,
    /// Extensions that count as binary, or never do, for lock-on-edit.
    binary: Vec<String>,
    text: Vec<String>,
    /// The current branch's locks by path: holder id and when taken. `None` until read.
    locks: Option<HashMap<String, (String, u64)>>,
    /// The repository's id, which notification subscriptions are shared by.
    repository: String,
    /// The current branch's id, for matching push notifications, and the remote head the
    /// last one announced: a status scan does not learn of pushes by itself.
    branch_id: String,
    pushed_head: Option<String>,
    /// Changed paths the last lock check saw, and those already warned about.
    seen: HashSet<String>,
    warned: HashSet<String>,
}

impl Entry {
    fn new(config: &WorkspaceConfig) -> Entry {
        Entry {
            workspace: workspace_from(config),
            changes: Vec::new(),
            busy: false,
            binary: config.binary.clone(),
            text: config.text.clone(),
            locks: None,
            repository: String::new(),
            branch_id: String::new(),
            pushed_head: None,
            seen: HashSet::new(),
            warned: HashSet::new(),
        }
    }
}

pub struct Service {
    started: Instant,
    config_file: PathBuf,
    lore: Result<Arc<Lore>, String>,
    workspaces: Mutex<Vec<Entry>>,
    accounts: Mutex<Vec<Account>>,
    /// User ids to names, as the remotes' user services resolved them.
    names: Mutex<HashMap<String, String>>,
    /// Usernames from sign-ins: an account's label until a working copy can resolve its name.
    signed_in_as: Mutex<HashMap<String, String>>,
    /// Notifications, already serialized, for every client past `hello`.
    events: broadcast::Sender<String>,
    shutdown: Notify,
    /// File watchers, notification subscriptions and autosync timers, by workspace.
    watches: Watches,
}

/// A workspace's id: stable for its path.
pub fn workspace_id(path: &str) -> String {
    format!("w{:016x}", forge_protocol::fnv1a(path.as_bytes()))
}

fn workspace_from(config: &WorkspaceConfig) -> Workspace {
    Workspace {
        id: workspace_id(&config.path),
        name: config.name.clone(),
        path: config.path.clone(),
        remote: config.remote.clone(),
        state: WorkspaceState::Unknown,
        autosync: config.autosync,
        interval_s: config.interval_s.max(10),
        lock_on_edit: config.lock_on_edit,
        warning: String::new(),
        branch: String::new(),
        revision: 0,
        signature: String::new(),
        changes: 0,
        ahead: false,
        behind: false,
        online: false,
        signed_in: false,
        error: String::new(),
    }
}

fn params<T: DeserializeOwned>(request: &Request) -> Result<T, Failure> {
    serde_json::from_value(request.params.clone()).map_err(|error| (codes::INVALID_PARAMS, error.to_string()))
}

fn lore_failure(operation: &str, error: lore_sys::Error) -> Failure {
    (codes::LORE_ERROR, lore::describe(operation, &error))
}

impl Service {
    pub fn new(config: Config, config_file: PathBuf, lore: Result<Arc<Lore>, String>) -> Arc<Service> {
        let mut workspaces: Vec<Entry> = Vec::new();
        for workspace in &config.workspaces {
            if !workspaces.iter().any(|entry| entry.workspace.id == workspace_id(&workspace.path)) {
                workspaces.push(Entry::new(workspace));
            }
        }
        Arc::new(Service {
            started: Instant::now(),
            config_file,
            lore,
            workspaces: Mutex::new(workspaces),
            accounts: Mutex::new(Vec::new()),
            names: Mutex::new(HashMap::new()),
            signed_in_as: Mutex::new(HashMap::new()),
            events: broadcast::channel(256).0,
            shutdown: Notify::new(),
            watches: Watches::default(),
        })
    }

    /// Reads every workspace's position and the stored sign-ins, in the background.
    pub fn start(self: &Arc<Self>) {
        if let Err(error) = &self.lore {
            tracing::warn!("liblore is not available: {error}");
            return;
        }
        let service = Arc::clone(self);
        tokio::spawn(async move {
            service.refresh_accounts().await;
            for id in service.ids() {
                service.refresh(&id).await;
                service.watch(&id);
            }
        });
    }

    /// Resolves once a client has asked the service to stop.
    pub async fn stopped(&self) {
        self.shutdown.notified().await;
    }

    fn ids(&self) -> Vec<String> {
        self.workspaces.lock().unwrap().iter().map(|entry| entry.workspace.id.clone()).collect()
    }

    fn workspaces(&self) -> Vec<Workspace> {
        self.workspaces.lock().unwrap().iter().map(|entry| entry.workspace.clone()).collect()
    }

    fn workspace(&self, id: &str) -> Result<Workspace, Failure> {
        self.workspaces
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.workspace.id == id)
            .map(|entry| entry.workspace.clone())
            .ok_or_else(|| (codes::NO_SUCH_WORKSPACE, format!("no workspace {id}")))
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut Entry)) {
        let list = {
            let mut workspaces = self.workspaces.lock().unwrap();
            if let Some(entry) = workspaces.iter_mut().find(|entry| entry.workspace.id == id) {
                change(entry);
            }
            workspaces.iter().map(|entry| entry.workspace.clone()).collect::<Vec<_>>()
        };
        self.notify(events::WORKSPACES, list);
    }

    fn notify(&self, method: &str, params: impl serde::Serialize) {
        let line = serde_json::to_string(&Notification::new(method, params)).expect("notifications serialize");
        // No receivers is fine: nobody is listening.
        let _ = self.events.send(line);
    }

    fn activity(&self, workspace: &str, kind: &str, phase: Phase, progress: Option<f32>, message: impl Into<String>) {
        self.transfer_activity(workspace, kind, phase, progress, message, None);
    }

    fn transfer_activity(
        &self,
        workspace: &str,
        kind: &str,
        phase: Phase,
        progress: Option<f32>,
        message: impl Into<String>,
        transfer: Option<Transfer>,
    ) {
        self.notify(
            events::ACTIVITY,
            Activity { workspace: workspace.into(), kind: kind.into(), phase, progress, message: message.into(), transfer },
        );
    }

    /// Tells frontends something the user should see now.
    fn notice(&self, workspace: &str, message: impl Into<String>) {
        let message = message.into();
        tracing::info!(workspace, "{message}");
        self.notify(events::NOTICE, Notice { workspace: workspace.into(), message });
    }

    fn locks_changed(&self, workspace: &str) {
        self.notify(events::LOCKS, LocksChanged { workspace: workspace.into() });
    }

    fn save_config(&self) -> Result<(), Failure> {
        let config = Config {
            workspaces: self
                .workspaces
                .lock()
                .unwrap()
                .iter()
                .map(|entry| WorkspaceConfig {
                    name: entry.workspace.name.clone(),
                    path: entry.workspace.path.clone(),
                    remote: entry.workspace.remote.clone(),
                    autosync: entry.workspace.autosync,
                    interval_s: entry.workspace.interval_s,
                    lock_on_edit: entry.workspace.lock_on_edit,
                    binary: entry.binary.clone(),
                    text: entry.text.clone(),
                })
                .collect(),
        };
        config.save(&self.config_file).map_err(|error| (codes::INTERNAL_ERROR, error))
    }

    fn lore(&self) -> Result<Arc<Lore>, Failure> {
        self.lore.clone().map_err(|error| (codes::NO_LIBLORE, format!("liblore is not available: {error}")))
    }

    /// Runs liblore work on a blocking thread.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Lore) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let lore = self.lore()?;
        tokio::task::spawn_blocking(move || work(&lore))
            .await
            .map_err(|error| (codes::INTERNAL_ERROR, format!("liblore call panicked: {error}")))?
    }

    /// Marks a workspace busy, or says why it cannot be.
    fn claim(&self, id: &str) -> Result<Workspace, Failure> {
        let list = {
            let mut workspaces = self.workspaces.lock().unwrap();
            let entry = workspaces
                .iter_mut()
                .find(|entry| entry.workspace.id == id)
                .ok_or_else(|| (codes::NO_SUCH_WORKSPACE, format!("no workspace {id}")))?;
            if entry.busy {
                return Err((codes::BUSY, format!("{} is busy", entry.workspace.name)));
            }
            entry.busy = true;
            entry.workspace.state = WorkspaceState::Syncing;
            workspaces.iter().map(|entry| entry.workspace.clone()).collect::<Vec<_>>()
        };
        self.notify(events::WORKSPACES, list);
        self.workspace(id)
    }

    fn release(&self, id: &str, error: Option<String>) {
        self.update(id, |entry| {
            entry.busy = false;
            match error {
                Some(error) => {
                    entry.workspace.state = WorkspaceState::Error;
                    entry.workspace.error = error;
                }
                None => entry.workspace.error.clear(),
            }
        });
    }

    /// Re-reads a workspace's position and local changes.
    async fn refresh(&self, id: &str) {
        let Ok(workspace) = self.workspace(id) else { return };
        let path = workspace.path.clone();
        let need_remote = workspace.remote.is_empty();
        let read = self
            .blocking(move |lore| {
                let position = lore::status(lore, &path, true).map_err(|error| lore_failure("status", error))?;
                let remote = if need_remote { lore::remote_url(lore, &path).unwrap_or_default() } else { String::new() };
                Ok((position, remote))
            })
            .await;
        let save = matches!(&read, Ok((_, remote)) if !remote.is_empty());
        let me = self.me();
        let names = self.names.lock().unwrap().clone();
        self.update(id, |entry| {
            let workspace = &mut entry.workspace;
            match read {
                Ok((position, remote)) => {
                    let status = position.status;
                    entry.changes = lore::changes(&position.files);
                    locks::annotate(&mut entry.changes, entry.locks.as_ref(), &me, &names);
                    // A push announced for another branch, or one we have reached, is done with.
                    if entry.branch_id != status.branch || entry.pushed_head == status.revision {
                        entry.pushed_head = None;
                    }
                    entry.branch_id = status.branch;
                    entry.repository = status.repository;
                    workspace.branch = status.branch_name;
                    workspace.revision = status.number;
                    workspace.signature = status.revision.unwrap_or_default();
                    workspace.changes = entry.changes.len() as u64;
                    workspace.ahead = status.local_ahead;
                    workspace.behind = status.remote_ahead || entry.pushed_head.is_some();
                    workspace.online = status.remote_available;
                    workspace.signed_in = status.remote_authorized;
                    if !remote.is_empty() {
                        workspace.remote = remote;
                    }
                    if !entry.busy {
                        workspace.state = if workspace.error.is_empty() { WorkspaceState::Idle } else { WorkspaceState::Error };
                    }
                }
                Err((_, message)) => {
                    workspace.error = message;
                    if !entry.busy {
                        workspace.state = WorkspaceState::Error;
                    }
                }
            }
        });
        if save {
            let _ = self.save_config();
        }
    }

    async fn refresh_accounts(&self) {
        let listed = self
            .blocking(|lore| {
                let mut accounts = Vec::new();
                lore.auth_list(&lore_sys::Globals::default(), |event| {
                    if let Event::Identity { auth_url, resource, user_id, expires_ms } = event {
                        // Repository-scoped tokens are listed too; the login is the one without.
                        if resource.is_empty() {
                            accounts.push(Account { auth_url, user_id, name: String::new(), expires_ms });
                        }
                    }
                })
                .map_err(|error| lore_failure("sign-ins", error))?;
                Ok(accounts)
            })
            .await;
        if let Ok(mut accounts) = listed {
            // Names are learned at sign-in; after a restart, ask through a working copy. User
            // ids come from the forge, so any of its repositories can name them.
            let unnamed: Vec<String> = accounts.iter().map(|account| account.user_id.clone()).collect();
            let path = self.workspaces().into_iter().find(|w| !w.remote.is_empty()).map(|w| w.path);
            let names = match path {
                Some(path) => self.names_for(&path, unnamed).await,
                None => self.names.lock().unwrap().clone(),
            };
            let usernames = self.signed_in_as.lock().unwrap().clone();
            for account in &mut accounts {
                account.name = names
                    .get(&account.user_id)
                    .or_else(|| usernames.get(&account.user_id))
                    .cloned()
                    .unwrap_or_default();
            }
            *self.accounts.lock().unwrap() = accounts;
        }
    }

    /// Names for user ids, asking the remote through `path` for those not known yet.
    async fn names_for(&self, path: &str, ids: Vec<String>) -> HashMap<String, String> {
        let missing: Vec<String> = {
            let names = self.names.lock().unwrap();
            let mut missing: Vec<String> = ids.iter().filter(|id| !id.is_empty() && !names.contains_key(*id)).cloned().collect();
            missing.sort();
            missing.dedup();
            missing
        };
        if !missing.is_empty() {
            let path = path.to_owned();
            let found = self
                .blocking(move |lore| {
                    let mut found = Vec::new();
                    lore.auth_user_info(&lore::globals(&path), &missing, |event| {
                        if let Event::UserInfo { id, name } = event {
                            found.push((id, name));
                        }
                    })
                    .map_err(|error| lore_failure("user names", error))?;
                    Ok(found)
                })
                .await;
            match found {
                Ok(found) => self.names.lock().unwrap().extend(found.into_iter().filter(|(_, name)| !name.is_empty())),
                Err((_, error)) => tracing::debug!("cannot resolve user names: {error}"),
            }
        }
        self.names.lock().unwrap().clone()
    }

    async fn name_authors(&self, path: &str, revisions: &mut [Revision]) {
        let names = self.names_for(path, revisions.iter().map(|r| r.author.clone()).collect()).await;
        for revision in revisions {
            if let Some(name) = names.get(&revision.author) {
                revision.author = name.clone();
            }
        }
    }

    /// Answers one request. `hello` is handled by the connection.
    async fn handle(self: Arc<Self>, request: Request) -> Result<Value, Failure> {
        match request.method.as_str() {
            methods::STATUS => Ok(json!(StatusResult {
                workspaces: self.workspaces(),
                uptime_s: self.started.elapsed().as_secs(),
                liblore: match &self.lore {
                    Ok(lore) => Liblore::Loaded { version: lore.version().to_owned() },
                    Err(error) => Liblore::Missing { error: error.clone() },
                },
                accounts: self.accounts.lock().unwrap().clone(),
            })),
            methods::REFRESH => {
                let params: WorkspaceParams = params(&request)?;
                self.workspace(&params.workspace)?;
                self.lore()?;
                self.refresh(&params.workspace).await;
                Ok(json!(self.workspace(&params.workspace)?))
            }
            methods::SYNC_NOW => {
                let params: WorkspaceParams = params(&request)?;
                self.lore()?;
                let workspace = self.claim(&params.workspace)?;
                tokio::spawn(Arc::clone(&self).sync(workspace));
                Ok(json!({}))
            }
            methods::SUBMIT => {
                let params: SubmitParams = params(&request)?;
                self.lore()?;
                let current = self.workspace(&params.workspace)?;
                if params.paths.is_empty() && !current.ahead {
                    return Err((codes::INVALID_PARAMS, "choose the files to submit".into()));
                }
                if !params.paths.is_empty() && params.message.trim().is_empty() {
                    return Err((codes::INVALID_PARAMS, "a submit needs a message".into()));
                }
                // Lore does not enforce locks on push, so the service does.
                let held = self.held_by_others(&params.workspace, &params.paths).await?;
                if !held.is_empty() {
                    return Err((codes::LOCKED, locks::describe_held(&held)));
                }
                let workspace = self.claim(&params.workspace)?;
                tokio::spawn(Arc::clone(&self).submit(workspace, params.message, params.paths, params.keep_locks));
                Ok(json!({}))
            }
            methods::CHANGES => {
                let params: WorkspaceParams = params(&request)?;
                self.workspace(&params.workspace)?;
                self.lore()?;
                self.refresh(&params.workspace).await;
                let changes = self
                    .workspaces
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|entry| entry.workspace.id == params.workspace)
                    .map(|entry| entry.changes.clone())
                    .unwrap_or_default();
                Ok(json!(ChangesResult { changes }))
            }
            methods::HISTORY => {
                let params: HistoryParams = params(&request)?;
                Ok(json!(self.history(&params.workspace, params.limit).await?))
            }
            methods::REVISION => {
                let params: RevisionParams = params(&request)?;
                Ok(json!(self.revision(&params.workspace, params.signature).await?))
            }
            methods::FILES => {
                let params: PathParams = params(&request)?;
                Ok(json!(self.files(&params.workspace, params.path).await?))
            }
            methods::FILE_HISTORY => {
                let params: PathParams = params(&request)?;
                Ok(json!(self.file_history(&params.workspace, params.path).await?))
            }
            methods::LOGIN => {
                let params: RemoteParams = params(&request)?;
                self.lore()?;
                let remote = lore::remote_base(&params.remote);
                tokio::spawn(Arc::clone(&self).login(remote));
                Ok(json!({}))
            }
            methods::REPOSITORIES => {
                let params: RemoteParams = params(&request)?;
                let remote = lore::remote_base(&params.remote);
                let url = remote.clone();
                let repositories = self
                    .blocking(move |lore| {
                        let mut repositories = Vec::new();
                        lore.repository_list(&lore_sys::Globals::default(), &url, |event| {
                            if let Event::Repository { id, name } = event {
                                repositories.push(Repository { id, name });
                            }
                        })
                        .map_err(|error| lore_failure("repositories", error))?;
                        Ok(repositories)
                    })
                    .await?;
                let mut repositories = repositories;
                repositories.sort_by(|a, b| a.name.cmp(&b.name));
                Ok(json!(RepositoriesResult { remote, repositories }))
            }
            methods::WORKSPACE_ADD => {
                let params: WorkspaceAddParams = params(&request)?;
                Ok(json!(self.workspace_add(params.path).await?))
            }
            methods::WORKSPACE_CLONE => {
                let params: WorkspaceCloneParams = params(&request)?;
                Ok(json!(self.workspace_clone(params.url, params.path)?))
            }
            methods::WORKSPACE_REMOVE => {
                let params: WorkspaceParams = params(&request)?;
                let list = {
                    let mut workspaces = self.workspaces.lock().unwrap();
                    let index = workspaces
                        .iter()
                        .position(|entry| entry.workspace.id == params.workspace)
                        .ok_or_else(|| (codes::NO_SUCH_WORKSPACE, format!("no workspace {}", params.workspace)))?;
                    if workspaces[index].busy {
                        return Err((codes::BUSY, format!("{} is busy", workspaces[index].workspace.name)));
                    }
                    workspaces.remove(index);
                    workspaces.iter().map(|entry| entry.workspace.clone()).collect::<Vec<_>>()
                };
                self.unwatch(&params.workspace).await;
                self.save_config()?;
                self.notify(events::WORKSPACES, list);
                Ok(json!({}))
            }
            methods::LOCKS => {
                let params: WorkspaceParams = params(&request)?;
                Ok(json!(self.locks(&params.workspace).await?))
            }
            methods::LOCK => {
                let params: PathsParams = params(&request)?;
                Ok(json!(self.lock(&params.workspace, params.paths).await?))
            }
            methods::UNLOCK => {
                let params: UnlockParams = params(&request)?;
                Ok(json!(self.unlock(&params.workspace, params.paths, params.force).await?))
            }
            methods::WORKSPACE_SETTINGS => {
                let params: WorkspaceSettingsParams = params(&request)?;
                self.workspace(&params.workspace)?;
                self.update(&params.workspace, |entry| {
                    if let Some(autosync) = params.autosync {
                        entry.workspace.autosync = autosync;
                    }
                    if let Some(interval) = params.interval_s {
                        entry.workspace.interval_s = interval.max(10);
                    }
                    if let Some(lock_on_edit) = params.lock_on_edit {
                        entry.workspace.lock_on_edit = lock_on_edit;
                    }
                    if entry.workspace.autosync == forge_protocol::Autosync::Off {
                        entry.workspace.warning.clear();
                    }
                });
                self.save_config()?;
                self.rewatch(&params.workspace);
                if params.lock_on_edit == Some(true) {
                    // Files already edited count as first edits now.
                    self.update(&params.workspace, |entry| entry.seen.clear());
                    let service = Arc::clone(&self);
                    let id = params.workspace.clone();
                    tokio::spawn(async move { service.after_scan(&id).await });
                }
                Ok(json!(self.workspace(&params.workspace)?))
            }
            methods::SHUTDOWN => {
                tracing::info!("shutdown requested");
                self.shutdown.notify_one();
                Ok(json!({}))
            }
            other => Err((codes::METHOD_NOT_FOUND, format!("no method {other}"))),
        }
    }

    /// Pulls remote changes, keeping local edits. True when Lore refused because local edits
    /// overlap them.
    async fn sync(self: Arc<Self>, workspace: Workspace) -> bool {
        let id = workspace.id.clone();
        self.activity(&id, "sync", Phase::Started, Some(0.0), "syncing");
        let service = Arc::clone(&self);
        let progress_id = id.clone();
        let path = workspace.path.clone();
        let meter = Arc::new(Mutex::new(Meter::new(Direction::Down)));
        let counted = Arc::clone(&meter);
        let result = self
            .blocking(move |lore| {
                let globals = lore::globals(&path);
                let mut outcome = None;
                let mut files_shown = (0, 0);
                let synced = lore.revision_sync(&globals, |event| match event {
                    Event::SyncProgress { files_done, files_total, bytes_done, bytes_total } => {
                        let mut meter = counted.lock().unwrap();
                        // Throttled, but a new file count always shows.
                        if meter.update(bytes_done, bytes_total) || files_shown != (files_done, files_total) {
                            files_shown = (files_done, files_total);
                            let fraction = fraction(bytes_done, bytes_total).or_else(|| fraction(files_done, files_total));
                            let transfer = meter.running();
                            drop(meter);
                            service.transfer_activity(
                                &progress_id,
                                "sync",
                                Phase::Running,
                                fraction,
                                format!("{files_done}/{files_total} files"),
                                transfer,
                            );
                        }
                    }
                    Event::SyncRevision { number, merge, conflict, .. } => outcome = Some((number, merge, conflict)),
                    _ => {}
                });
                let _ = lore.repository_flush(&globals);
                match synced {
                    Ok(()) => Ok(Ok(outcome)),
                    Err(error) if lore::is_overlap(&error) => Ok(Err(lore::describe("sync", &error))),
                    // Lore refuses to sync a branch that has no revision here or on the remote, as
                    // a new repository's has until its first push, with "No remote configured".
                    // There is nothing to sync, which is not an error.
                    Err(error) => match lore::status(lore, &path, false) {
                        Ok(position) if position.status.local_number == 0 && position.status.remote_number == 0 => Ok(Ok(None)),
                        _ => Err(lore_failure("sync", error)),
                    },
                }
            })
            .await;
        let (result, overlap) = match result {
            Ok(Ok(outcome)) => (Ok(outcome), false),
            Ok(Err(message)) => (Err((codes::LORE_ERROR, message)), true),
            Err(failure) => (Err(failure), false),
        };
        match result {
            Ok(outcome) => {
                let message = match outcome {
                    Some((_, _, true)) => "synced with conflicts".to_owned(),
                    Some((_, true, _)) => "synced; merge staged".to_owned(),
                    Some((number, _, _)) if number > 0 => format!("at revision {number}"),
                    _ => "up to date".to_owned(),
                };
                self.release(&id, None);
                self.clear_warning(&id);
                self.refresh(&id).await;
                let transfer = meter.lock().unwrap().finished();
                self.transfer_activity(&id, "sync", Phase::Finished, Some(1.0), message, transfer);
            }
            Err((_, message)) => {
                self.release(&id, Some(message.clone()));
                self.refresh(&id).await;
                self.activity(&id, "sync", Phase::Failed, None, message);
            }
        }
        overlap
    }

    async fn submit(self: Arc<Self>, workspace: Workspace, message: String, paths: Vec<String>, keep_locks: bool) {
        // The submitted files whose locks are ours, to release once pushed.
        let mine: Vec<String> = if keep_locks { Vec::new() } else { self.held_by_me(&workspace.id, &paths) };
        let id = workspace.id.clone();
        self.activity(&id, "submit", Phase::Started, Some(0.0), if paths.is_empty() { "pushing" } else { "staging" });
        let service = Arc::clone(&self);
        let progress_id = id.clone();
        let path = workspace.path.clone();
        let meter = Arc::new(Mutex::new(Meter::new(Direction::Up)));
        let counted = Arc::clone(&meter);
        let result = self
            .blocking(move |lore| {
                let globals = lore::globals(&path);
                let run = || -> Result<Option<u64>, Failure> {
                    let mut committed = None;
                    if !paths.is_empty() {
                        // Leave staged only what was chosen.
                        let position = lore::status(lore, &path, true).map_err(|error| lore_failure("status", error))?;
                        let chosen: std::collections::HashSet<&String> = paths.iter().collect();
                        let unwanted: Vec<String> = position
                            .files
                            .iter()
                            .filter(|file| file.staged && !chosen.contains(&file.path))
                            .map(|file| file.path.clone())
                            .collect();
                        if !unwanted.is_empty() {
                            lore.file_unstage(&globals, &unwanted, |_| {}).map_err(|error| lore_failure("unstage", error))?;
                        }
                        lore.file_stage(&globals, &paths, |_| {}).map_err(|error| lore_failure("stage", error))?;
                        service.activity(&progress_id, "submit", Phase::Running, Some(0.2), "committing");
                        lore.revision_commit(&globals, message.trim(), |event| {
                            if let Event::CommitRevision { number, .. } = event {
                                committed = Some(number);
                            }
                        })
                        .map_err(|error| lore_failure("commit", error))?;
                    }
                    service.activity(&progress_id, "submit", Phase::Running, Some(0.4), "pushing");
                    counted.lock().unwrap().restart();
                    lore.branch_push(&globals, |event| {
                        if let Event::PushProgress { bytes_done, bytes_total } = event {
                            let mut meter = counted.lock().unwrap();
                            if meter.update(bytes_done, bytes_total) {
                                let fraction = fraction(bytes_done, bytes_total).map(|f| 0.4 + 0.6 * f);
                                let transfer = meter.running();
                                drop(meter);
                                service.transfer_activity(&progress_id, "submit", Phase::Running, fraction, "pushing", transfer);
                            }
                        }
                    })
                    .map_err(|error| lore_failure("push", error))?;
                    Ok(committed)
                };
                let result = run();
                let _ = lore.repository_flush(&globals);
                result
            })
            .await;
        match result {
            Ok(committed) => {
                self.release(&id, None);
                let mut message = committed.map(|n| format!("submitted revision {n}")).unwrap_or_else(|| "pushed".into());
                if !mine.is_empty() {
                    match self.unlock(&id, mine, false).await {
                        Ok(released) if !released.released.is_empty() => {
                            message.push_str(&format!("; released {}", lore::list_paths(&released.released)));
                        }
                        Ok(_) => {}
                        Err((_, error)) => self.notice(&id, format!("submitted, but the locks stay: {error}")),
                    }
                }
                self.refresh(&id).await;
                let transfer = meter.lock().unwrap().finished();
                self.transfer_activity(&id, "submit", Phase::Finished, Some(1.0), message, transfer);
            }
            Err((_, message)) => {
                self.release(&id, Some(message.clone()));
                self.refresh(&id).await;
                self.activity(&id, "submit", Phase::Failed, None, message);
            }
        }
    }

    async fn history(&self, id: &str, limit: u32) -> Result<HistoryResult, Failure> {
        let workspace = self.workspace(id)?;
        let limit = if limit == 0 { DEFAULT_HISTORY } else { limit.min(500) };
        let path = workspace.path.clone();
        let (branches, revisions) = self
            .blocking(move |lore| {
                let globals = lore::globals(&path);
                let mut listed = Vec::new();
                lore.branch_list(&globals, |event| listed.push(event)).map_err(|error| lore_failure("branches", error))?;
                let branches = lore::branches(listed);
                let mut collector = lore::RevisionCollector::default();
                for branch in branches.iter().filter(|branch| !branch.head.is_empty()).take(MAX_BRANCHES) {
                    let read = lore.revision_history(&globals, &branch.name, "", limit, |event| collector.push(event));
                    if let Err(error) = read {
                        tracing::debug!(branch = %branch.name, "cannot read history: {error}");
                    }
                }
                Ok((branches, collector.revisions))
            })
            .await?;
        let mut revisions = lore::newest_first(revisions);
        self.name_authors(&workspace.path, &mut revisions).await;
        Ok(HistoryResult { branches, revisions })
    }

    async fn revision(&self, id: &str, signature: String) -> Result<RevisionResult, Failure> {
        let workspace = self.workspace(id)?;
        let path = workspace.path.clone();
        let (revision, changes) = self
            .blocking(move |lore| {
                let mut collector = lore::RevisionCollector::default();
                let mut changes = Vec::new();
                lore.revision_info(&lore::globals(&path), &signature, true, true, |event| match event {
                    Event::Delta { path, action, modified, file, from } => {
                        if let (true, Some(action)) = (file, lore::change_action(action, modified)) {
                            changes.push(Change {
                                path,
                                action,
                                from,
                                staged: false,
                                conflict: false,
                                lock: String::new(),
                                lock_mine: false,
                            });
                        }
                    }
                    other => collector.push(other),
                })
                .map_err(|error| lore_failure("revision", error))?;
                let revision = collector
                    .revisions
                    .pop()
                    .ok_or_else(|| (codes::LORE_ERROR, format!("no revision {signature}")))?;
                changes.sort_by(|a, b| a.path.cmp(&b.path));
                Ok((revision, changes))
            })
            .await?;
        let mut revisions = [revision];
        self.name_authors(&workspace.path, &mut revisions).await;
        let [revision] = revisions;
        Ok(RevisionResult { revision, changes })
    }

    async fn files(&self, id: &str, dir: String) -> Result<FilesResult, Failure> {
        let workspace = self.workspace(id)?;
        let dir = dir.trim_matches('/').to_owned();
        if dir.split('/').any(|part| part == ".." || part == ".") {
            return Err((codes::INVALID_PARAMS, "paths are repository-relative".into()));
        }
        let changes = self
            .workspaces
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.workspace.id == id)
            .map(|entry| entry.changes.clone())
            .unwrap_or_default();
        // Locks need the remote; a listing without them is still useful.
        let held = self.read_locks(id).await.unwrap_or_default();
        let me = self.me();
        let names = self.names.lock().unwrap().clone();
        let locks: HashMap<String, (String, bool)> = held
            .into_iter()
            .map(|(path, (owner, _))| (path, (names.get(&owner).cloned().unwrap_or_else(|| owner.clone()), me.contains(&owner))))
            .collect();
        let root = PathBuf::from(&workspace.path);
        let listing_dir = dir.clone();
        let entries = tokio::task::spawn_blocking(move || lore::list_directory(&root, &listing_dir, &changes, &locks))
            .await
            .map_err(|error| (codes::INTERNAL_ERROR, error.to_string()))?
            .map_err(|error| (codes::INVALID_PARAMS, format!("{dir}: {error}")))?;
        Ok(FilesResult { path: dir, entries })
    }

    async fn file_history(&self, id: &str, file: String) -> Result<FileHistoryResult, Failure> {
        let workspace = self.workspace(id)?;
        let path = workspace.path.clone();
        let name = file.clone();
        let revisions = self
            .blocking(move |lore| {
                let mut collector = lore::RevisionCollector::default();
                lore.file_history(&lore::globals(&path), &name, 50, |event| collector.push(event))
                    .map_err(|error| lore_failure("file history", error))?;
                Ok(collector.revisions)
            })
            .await?;
        let mut revisions = revisions;
        self.name_authors(&workspace.path, &mut revisions).await;
        Ok(FileHistoryResult { path: file, revisions })
    }

    async fn login(self: Arc<Self>, remote: String) {
        let service = Arc::clone(&self);
        let url_remote = remote.clone();
        let result = self
            .blocking(move |lore| {
                let mut user = None;
                lore.auth_login_interactive(&lore_sys::Globals::default(), &url_remote, true, |event| match event {
                    Event::AuthUrl { url, code } => service.notify(
                        events::LOGIN,
                        Login { remote: url_remote.clone(), phase: LoginPhase::Waiting, url, code, message: String::new() },
                    ),
                    Event::UserInfo { id, name } => user = Some((id, name)),
                    _ => {}
                })
                .map_err(|error| lore_failure("sign-in", error))?;
                Ok(user)
            })
            .await;
        let login = |phase, message: String| Login { remote: remote.clone(), phase, url: String::new(), code: String::new(), message };
        match result {
            Ok(user) => {
                // The sign-in reports the username; names elsewhere come from the remote's user
                // directory, which liblore gives as display names, so the username only labels
                // the account until a working copy can resolve it.
                let name = match user {
                    Some((id, name)) => {
                        self.signed_in_as.lock().unwrap().insert(id, name.clone());
                        name
                    }
                    None => String::new(),
                };
                self.refresh_accounts().await;
                self.notify(events::LOGIN, login(LoginPhase::Done, name));
                let ids: Vec<String> = self
                    .workspaces()
                    .into_iter()
                    .filter(|workspace| lore::remote_base(&workspace.remote) == remote)
                    .map(|workspace| workspace.id)
                    .collect();
                for id in ids {
                    self.refresh(&id).await;
                }
            }
            Err((_, message)) => self.notify(events::LOGIN, login(LoginPhase::Failed, message)),
        }
    }

    async fn workspace_add(self: &Arc<Self>, path: String) -> Result<Workspace, Failure> {
        let path = canonical(&path)?;
        let lore = self.lore()?;
        let check = path.clone();
        tokio::task::spawn_blocking(move || lore::status(&lore, &check, false))
            .await
            .map_err(|error| (codes::INTERNAL_ERROR, error.to_string()))?
            .map_err(|_| (codes::INVALID_PARAMS, format!("{path} is not a Lore working copy")))?;
        let id = self.insert(&path, String::new())?;
        self.refresh(&id).await;
        self.watch(&id);
        self.workspace(&id)
    }

    fn workspace_clone(self: &Arc<Self>, url: String, path: String) -> Result<Workspace, Failure> {
        self.lore()?;
        if !url.contains("://") || url.trim_end_matches('/').matches('/').count() < 4 {
            return Err((codes::INVALID_PARAMS, format!("{url} is not a repository URL (lore://host:port/owner/name)")));
        }
        let target = PathBuf::from(&path);
        if !target.is_absolute() {
            return Err((codes::INVALID_PARAMS, "the folder must be an absolute path".into()));
        }
        match std::fs::read_dir(&target).map(|mut items| items.next().is_some()) {
            Ok(true) => return Err((codes::INVALID_PARAMS, format!("{path} is not empty"))),
            Ok(false) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(&target).map_err(|error| (codes::INVALID_PARAMS, format!("{path}: {error}")))?;
            }
            Err(error) => return Err((codes::INVALID_PARAMS, format!("{path}: {error}"))),
        }
        let path = canonical(&path)?;
        let id = self.insert(&path, url.clone())?;
        let workspace = self.claim(&id)?;
        tokio::spawn(Arc::clone(self).clone_into(workspace, url));
        self.workspace(&id)
    }

    async fn clone_into(self: Arc<Self>, workspace: Workspace, url: String) {
        let id = workspace.id.clone();
        self.activity(&id, "clone", Phase::Started, Some(0.0), "cloning");
        let service = Arc::clone(&self);
        let progress_id = id.clone();
        let path = workspace.path.clone();
        let meter = Arc::new(Mutex::new(Meter::new(Direction::Down)));
        let counted = Arc::clone(&meter);
        let result = self
            .blocking(move |lore| {
                let globals = lore::globals(&path);
                let mut files_shown = (0, 0);
                let cloned = lore.repository_clone(&globals, &url, |event| {
                    if let Event::CloneProgress { files_done, files_total, bytes_done, bytes_total } = event {
                        let mut meter = counted.lock().unwrap();
                        if meter.update(bytes_done, bytes_total) || files_shown != (files_done, files_total) {
                            files_shown = (files_done, files_total);
                            let fraction = fraction(bytes_done, bytes_total).or_else(|| fraction(files_done, files_total));
                            let transfer = meter.running();
                            drop(meter);
                            service.transfer_activity(
                                &progress_id,
                                "clone",
                                Phase::Running,
                                fraction,
                                format!("{files_done}/{files_total} files"),
                                transfer,
                            );
                        }
                    }
                });
                let _ = lore.repository_flush(&globals);
                cloned.map_err(|error| lore_failure("clone", error))
            })
            .await;
        match result {
            Ok(()) => {
                self.release(&id, None);
                self.refresh(&id).await;
                self.watch(&id);
                let transfer = meter.lock().unwrap().finished();
                self.transfer_activity(&id, "clone", Phase::Finished, Some(1.0), "cloned", transfer);
            }
            Err((_, message)) => {
                // Forget the workspace; the folder and whatever arrived stay for the user.
                {
                    self.workspaces.lock().unwrap().retain(|entry| entry.workspace.id != id);
                }
                let _ = self.save_config();
                self.notify(events::WORKSPACES, self.workspaces());
                self.activity(&id, "clone", Phase::Failed, None, message);
            }
        }
    }

    /// Adds a workspace at `path` and saves the configuration.
    fn insert(&self, path: &str, remote: String) -> Result<String, Failure> {
        let id = workspace_id(path);
        let name = Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned());
        {
            let mut workspaces = self.workspaces.lock().unwrap();
            if workspaces.iter().any(|entry| entry.workspace.id == id) {
                return Err((codes::INVALID_PARAMS, format!("{path} is already a workspace")));
            }
            workspaces.push(Entry::new(&WorkspaceConfig::new(name, path.to_owned(), remote)));
        }
        self.save_config()?;
        self.notify(events::WORKSPACES, self.workspaces());
        Ok(id)
    }

    /// Serves one frontend until it disconnects.
    pub async fn serve<S>(self: Arc<Self>, stream: S)
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (read, mut write) = tokio::io::split(stream);
        let (out, mut outgoing) = mpsc::channel::<String>(64);
        let writer = tokio::spawn(async move {
            while let Some(mut line) = outgoing.recv().await {
                line.push('\n');
                if write.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        let mut reader = BufReader::new(read);
        let mut greeted = false;
        let mut forwarder = None;
        let mut handlers = tokio::task::JoinSet::new();
        loop {
            let mut buffer = Vec::new();
            let read = (&mut reader).take(MAX_LINE + 1).read_until(b'\n', &mut buffer).await;
            match read {
                Ok(0) | Err(_) => break,
                Ok(_) if buffer.last() != Some(&b'\n') && buffer.len() as u64 > MAX_LINE => {
                    let _ = out.send(reply(Response::err(Value::Null, codes::INVALID_REQUEST, "message too long"))).await;
                    break;
                }
                Ok(_) => {}
            }
            let request: Request = match serde_json::from_slice(&buffer) {
                Ok(request) => request,
                Err(error) => {
                    let _ = out.send(reply(Response::err(Value::Null, codes::PARSE_ERROR, error.to_string()))).await;
                    continue;
                }
            };
            let id = request.id.clone();
            let response = if request.jsonrpc != "2.0" {
                Response::err(id, codes::INVALID_REQUEST, "jsonrpc must be \"2.0\"")
            } else if request.method == methods::HELLO {
                match self.hello(&request) {
                    Ok(result) => {
                        if !greeted {
                            greeted = true;
                            forwarder = Some(forward_events(self.events.subscribe(), out.clone()));
                        }
                        Response::ok(id, result)
                    }
                    Err((code, message)) => Response::err(id, code, message),
                }
            } else if !greeted {
                Response::err(id, codes::HELLO_FIRST, "send hello first")
            } else {
                // Answered when done, so one slow request does not hold up the next.
                let service = Arc::clone(&self);
                let out = out.clone();
                handlers.spawn(async move {
                    let response = match service.handle(request).await {
                        Ok(result) => Response::ok(id, result),
                        Err((code, message)) => Response::err(id, code, message),
                    };
                    let _ = out.send(reply(response)).await;
                });
                continue;
            };
            if out.send(reply(response)).await.is_err() {
                break;
            }
        }
        // Answer what is in flight before closing, though the client may be gone.
        while handlers.join_next().await.is_some() {}
        if let Some(forwarder) = forwarder {
            forwarder.abort();
        }
        drop(out);
        let _ = writer.await;
    }

    fn hello(&self, request: &Request) -> Result<Value, Failure> {
        let params: HelloParams = params(request)?;
        if params.protocol != PROTOCOL_VERSION {
            return Err((
                codes::UNSUPPORTED_PROTOCOL,
                format!("this service speaks protocol {PROTOCOL_VERSION}, not {}", params.protocol),
            ));
        }
        tracing::info!(client = %params.client, "client connected");
        Ok(json!(HelloResult {
            protocol: PROTOCOL_VERSION,
            service: format!("forge-service {}", env!("CARGO_PKG_VERSION")),
            pid: std::process::id(),
        }))
    }
}

fn fraction(done: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0))
}

/// Measures a transfer from liblore's running byte counts: its speed over the last few seconds,
/// and when to tell the frontends, so tens of thousands of progress events become a few a second.
struct Meter {
    direction: Direction,
    started: Instant,
    /// Recent (time, bytes done), oldest first, spanning about [`Meter::WINDOW`].
    samples: std::collections::VecDeque<(Instant, u64)>,
    done: u64,
    total: u64,
    sent: Option<Instant>,
}

impl Meter {
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(3);
    const EVERY: std::time::Duration = std::time::Duration::from_millis(250);
    /// Shorter than this, a rate is mostly noise.
    const SHORTEST: std::time::Duration = std::time::Duration::from_millis(500);

    fn new(direction: Direction) -> Self {
        Self { direction, started: Instant::now(), samples: Default::default(), done: 0, total: 0, sent: None }
    }

    /// Starts timing again, for a transfer that follows other work (a push after staging).
    fn restart(&mut self) {
        *self = Self::new(self.direction);
    }

    /// Records a count; true when it is time to tell the frontends.
    fn update(&mut self, done: u64, total: u64) -> bool {
        self.update_at(Instant::now(), done, total)
    }

    fn update_at(&mut self, now: Instant, done: u64, total: u64) -> bool {
        self.done = done;
        self.total = total;
        self.samples.push_back((now, done));
        // Keep one sample older than the window, so the rate always spans the whole of it.
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= Self::WINDOW {
            self.samples.pop_front();
        }
        let due = self.sent.is_none_or(|sent| now.duration_since(sent) >= Self::EVERY);
        if due {
            self.sent = Some(now);
        }
        due
    }

    fn rate(&self) -> Option<f64> {
        let (&(first, from), &(last, to)) = (self.samples.front()?, self.samples.back()?);
        let span = last.duration_since(first);
        (span >= Self::SHORTEST).then(|| to.saturating_sub(from) as f64 / span.as_secs_f64())
    }

    fn running(&self) -> Option<Transfer> {
        self.transfer(self.rate(), Instant::now())
    }

    /// The whole transfer, with its average rate; none when no bytes moved.
    fn finished(&self) -> Option<Transfer> {
        self.finished_at(Instant::now())
    }

    fn finished_at(&self, now: Instant) -> Option<Transfer> {
        if self.done == 0 {
            return None;
        }
        let elapsed = now.duration_since(self.started).as_secs_f64();
        self.transfer((elapsed > 0.0).then(|| self.done as f64 / elapsed), now)
    }

    fn transfer(&self, rate: Option<f64>, now: Instant) -> Option<Transfer> {
        (self.done > 0 || self.total > 0).then(|| Transfer {
            direction: self.direction,
            bytes_done: self.done,
            bytes_total: self.total,
            rate,
            elapsed_ms: now.duration_since(self.started).as_millis() as u64,
        })
    }
}

fn canonical(path: &str) -> Result<String, Failure> {
    std::fs::canonicalize(path)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| (codes::INVALID_PARAMS, format!("{path}: {error}")))
}

fn reply(response: Response) -> String {
    serde_json::to_string(&response).expect("responses serialize")
}

fn forward_events(mut events: broadcast::Receiver<String>, out: mpsc::Sender<String>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(line) => {
                    if out.send(line).await.is_err() {
                        break;
                    }
                }
                // A client too slow to keep up misses events; the next `workspaces` event
                // or a `status` call brings it back in line.
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "a client fell behind on events");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::DuplexStream;
    use tokio::io::Lines;

    use super::*;

    #[test]
    fn meter_measures_the_last_few_seconds_and_throttles() {
        let mut meter = Meter::new(Direction::Up);
        let start = meter.started;
        let at = |ms| start + Duration::from_millis(ms);
        assert!(meter.update_at(at(0), 0, 1000));
        assert!(!meter.update_at(at(100), 10, 1000), "within 250 ms of the last report");
        assert_eq!(meter.rate(), None, "too short to measure");
        // 10 bytes a second for 4 s, then 100 a second: the window sees only the fast part.
        for s in 1..=4 {
            meter.update_at(at(s * 1000), s * 10, 1000);
        }
        for s in 1..=4 {
            meter.update_at(at(4000 + s * 1000), 40 + s * 100, 1000);
        }
        let rate = meter.rate().unwrap();
        assert!((rate - 100.0).abs() < 1e-9, "{rate}");
        assert!(meter.update_at(at(8300), 440, 1000), "a report is due again");
        let done = meter.finished_at(at(10_000)).unwrap();
        assert_eq!((done.direction, done.bytes_done, done.bytes_total, done.elapsed_ms), (Direction::Up, 440, 1000, 10_000));
        assert!((done.rate.unwrap() - 44.0).abs() < 1e-9, "the average over the whole transfer");
        assert_eq!(Meter::new(Direction::Down).finished(), None, "nothing moved");
    }

    struct Client {
        lines: Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
        write: tokio::io::WriteHalf<DuplexStream>,
        next_id: u64,
    }

    impl Client {
        fn connect(service: &Arc<Service>) -> Client {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            tokio::spawn(Arc::clone(service).serve(theirs));
            let (read, write) = tokio::io::split(ours);
            Client { lines: BufReader::new(read).lines(), write, next_id: 1 }
        }

        async fn send(&mut self, method: &str, params: Value) -> u64 {
            let id = self.next_id;
            self.next_id += 1;
            let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
            self.write.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            id
        }

        async fn next(&mut self) -> Value {
            let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
                .await
                .expect("a message within 5 s")
                .unwrap()
                .expect("the connection stays open");
            serde_json::from_str(&line).unwrap()
        }

        /// The response to `id`, skipping notifications.
        async fn response(&mut self, id: u64) -> Value {
            loop {
                let message = self.next().await;
                if message["id"] == json!(id) {
                    return message;
                }
            }
        }

        async fn call(&mut self, method: &str, params: Value) -> Value {
            let id = self.send(method, params).await;
            self.response(id).await
        }

        async fn hello(&mut self) -> Value {
            self.call(methods::HELLO, json!({"protocol": PROTOCOL_VERSION, "client": "test"})).await
        }
    }

    /// A service without liblore, over a configuration file in `dir`.
    fn service(dir: &Path) -> Arc<Service> {
        let config = Config {
            workspaces: vec![WorkspaceConfig::new("game".into(), "/w/game".into(), "lore://h/me/game".into())],
        };
        Service::new(config, dir.join("desktop.toml"), Err("not in tests".into()))
    }

    #[tokio::test]
    async fn hello_comes_first_and_checks_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let mut client = Client::connect(&service);
        let early = client.call(methods::STATUS, json!({})).await;
        assert_eq!(early["error"]["code"], json!(codes::HELLO_FIRST));

        let wrong = client.call(methods::HELLO, json!({"protocol": 999, "client": "test"})).await;
        assert_eq!(wrong["error"]["code"], json!(codes::UNSUPPORTED_PROTOCOL));

        let hello = client.hello().await;
        assert_eq!(hello["result"]["protocol"], json!(PROTOCOL_VERSION));
        let status = client.call(methods::STATUS, json!({})).await;
        let workspace = &status["result"]["workspaces"][0];
        assert_eq!(workspace["name"], "game");
        assert_eq!(workspace["state"], "unknown");
        assert_eq!(workspace["id"], json!(workspace_id("/w/game")));
        assert_eq!(status["result"]["liblore"]["missing"]["error"], "not in tests");
    }

    #[tokio::test]
    async fn bad_lines_get_errors_and_the_connection_survives() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let mut client = Client::connect(&service);
        client.write.write_all(b"not json\n").await.unwrap();
        assert_eq!(client.next().await["error"]["code"], json!(codes::PARSE_ERROR));
        client.hello().await;
        let unknown = client.call("frobnicate", json!({})).await;
        assert_eq!(unknown["error"]["code"], json!(codes::METHOD_NOT_FOUND));
        let bad = client.call(methods::SYNC_NOW, json!({"nope": 1})).await;
        assert_eq!(bad["error"]["code"], json!(codes::INVALID_PARAMS));
    }

    #[tokio::test]
    async fn lore_work_without_liblore_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let mut client = Client::connect(&service);
        client.hello().await;
        let id = workspace_id("/w/game");
        let missing = client.call(methods::SYNC_NOW, json!({"workspace": "nope"})).await;
        assert_eq!(missing["error"]["code"], json!(codes::NO_LIBLORE));
        for (method, params) in [
            (methods::SYNC_NOW, json!({"workspace": id})),
            (methods::HISTORY, json!({"workspace": id})),
            (methods::LOGIN, json!({"remote": "lore://h"})),
            (methods::WORKSPACE_CLONE, json!({"url": "lore://h/a/b", "path": "/x"})),
        ] {
            let answer = client.call(method, params).await;
            assert_eq!(answer["error"]["code"], json!(codes::NO_LIBLORE), "{method}: {answer}");
        }
        let unknown = client.call(methods::HISTORY, json!({"workspace": "nope"})).await;
        assert_eq!(unknown["error"]["code"], json!(codes::NO_SUCH_WORKSPACE));
    }

    #[tokio::test]
    async fn removing_a_workspace_saves_the_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let mut client = Client::connect(&service);
        client.hello().await;
        let id = workspace_id("/w/game");
        let removed = client.call(methods::WORKSPACE_REMOVE, json!({"workspace": id})).await;
        assert!(removed["result"].is_object(), "{removed}");
        assert!(Config::load(&dir.path().join("desktop.toml")).unwrap().workspaces.is_empty());
        let again = client.call(methods::WORKSPACE_REMOVE, json!({"workspace": id})).await;
        assert_eq!(again["error"]["code"], json!(codes::NO_SUCH_WORKSPACE));
    }

    #[tokio::test]
    async fn a_busy_workspace_refuses_more_work() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let id = workspace_id("/w/game");
        service.claim(&id).unwrap();
        assert_eq!(service.claim(&id).unwrap_err().0, codes::BUSY);
        service.release(&id, Some("boom".into()));
        let workspace = service.workspace(&id).unwrap();
        assert_eq!((workspace.state, workspace.error.as_str()), (WorkspaceState::Error, "boom"));
        service.claim(&id).unwrap();
    }

    #[tokio::test]
    async fn shutdown_wakes_the_service() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let mut client = Client::connect(&service);
        client.hello().await;
        let stopped = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.stopped().await }
        });
        tokio::task::yield_now().await;
        client.call(methods::SHUTDOWN, json!({})).await;
        tokio::time::timeout(Duration::from_secs(5), stopped).await.unwrap().unwrap();
    }
}
