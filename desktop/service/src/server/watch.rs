//! What runs beside each workspace while the service is up:
//!
//! - a file watcher: an edit rescans the working copy (debounced), then runs the lock checks;
//! - a notification subscription on its own thread: pushes and lock changes from the server.
//!   liblore keeps one subscription per repository in a process (a second replaces the first,
//!   and unsubscribing ends both), so working copies of one repository share it;
//! - the autosync timer.
//!
//! Autosync only pulls; SUBMIT pushes. When local edits overlap what the remote changed, it
//! holds back and warns rather than let Lore refuse the sync or anything be overwritten.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;
use std::time::Instant;

use forge_protocol::Autosync;
use lore_sys::Event;
use lore_sys::Lore;
use notify::RecursiveMode;
use notify::Watcher;
use tokio::sync::Notify;
use tokio::sync::mpsc;

use super::Service;
use crate::lore;

/// How long the working copy must be quiet before a rescan.
const SETTLE: Duration = Duration::from_millis(800);
/// Resubscription backoff after a subscription ends or fails.
const BACKOFF_MIN: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// The running watches by workspace id, and the notification subscriptions by repository id.
#[derive(Default)]
pub struct Watches {
    workspaces: Mutex<HashMap<String, Watch>>,
    repositories: Mutex<HashMap<String, Subscription>>,
}

struct Watch {
    /// The repository whose subscription this workspace shares, if any.
    repository: String,
    _files: Option<notify::RecommendedWatcher>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// Wakes the autosync timer when the settings change.
    wake: Arc<Notify>,
}

/// One repository's subscription, and the workspaces its events go to.
struct Subscription {
    /// The working copy the subscription was made through.
    path: String,
    members: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    /// Dropped to wake the subscriber from its backoff.
    stop_tx: Option<std_mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    task: tokio::task::JoinHandle<()>,
}

/// Whether a changed path is Lore's own bookkeeping rather than the user's files.
fn ignored(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else { return true };
    match relative.components().next() {
        Some(first) => {
            let first = first.as_os_str().to_string_lossy();
            first == ".lore" || first.starts_with(".urc")
        }
        None => true,
    }
}

/// Ends a subscription, waiting briefly for its thread. liblore must not shut down while a
/// call is running.
fn end(mut subscription: Subscription, lore: &Lore) {
    subscription.stop.store(true, Ordering::SeqCst);
    subscription.stop_tx = None;
    subscription.task.abort();
    let Some(thread) = subscription.thread.take() else { return };
    let globals = lore::globals(&subscription.path);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !thread.is_finished() && Instant::now() < deadline {
        // A subscription still connecting ignores this, so keep asking until it ends.
        let _ = lore.notification_unsubscribe(&globals, |_| {});
        std::thread::sleep(Duration::from_millis(50));
    }
    if thread.is_finished() {
        let _ = thread.join();
    } else {
        tracing::warn!(path = subscription.path, "notification subscription did not end");
    }
}

/// Subscribes through the working copy at `path`, resubscribing with backoff whenever the
/// subscription ends, and hands every event to each member workspace.
fn subscribe(service: &Arc<Service>, lore: Arc<Lore>, path: String, members: Arc<Mutex<Vec<String>>>) -> Subscription {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<Event>();
    let (stop_tx, stop_rx) = std_mpsc::channel::<()>();
    let thread = {
        let stop_flag = Arc::clone(&stop_flag);
        let path = path.clone();
        std::thread::Builder::new()
            .name("lore-notifications".into())
            .spawn(move || {
                let mut backoff = BACKOFF_MIN;
                while !stop_flag.load(Ordering::SeqCst) {
                    let started = Instant::now();
                    let result = lore.notification_subscribe(&lore::globals(&path), |event| {
                        let _ = events_tx.send(event);
                    });
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    tracing::debug!(path, "notification subscription ended: {result:?}");
                    if started.elapsed() > BACKOFF_MAX {
                        backoff = BACKOFF_MIN;
                    }
                    match stop_rx.recv_timeout(backoff) {
                        Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                }
            })
            .map_err(|error| tracing::warn!("cannot start the notification thread: {error}"))
            .ok()
    };
    let task = {
        let service = Arc::clone(service);
        let members = Arc::clone(&members);
        tokio::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                let ids = members.lock().unwrap().clone();
                for id in ids {
                    service.on_notification(&id, event.clone()).await;
                }
            }
        })
    };
    Subscription { path, members, stop: stop_flag, stop_tx: Some(stop_tx), thread, task }
}

impl Service {
    /// Starts watching a workspace, if liblore is there and it is not watched yet.
    pub(super) fn watch(self: &Arc<Self>, id: &str) {
        let Ok(lore) = self.lore() else { return };
        let Ok(workspace) = self.workspace(id) else { return };
        let repository = self.with_entry(id, |entry| entry.repository.clone()).unwrap_or_default();
        let mut watches = self.watches.workspaces.lock().unwrap();
        if watches.contains_key(id) {
            return;
        }
        let path = workspace.path.clone();
        let wake = Arc::new(Notify::new());
        let mut tasks = Vec::new();

        // Notifications: shared by the repository's working copies.
        if !repository.is_empty() {
            let mut subscriptions = self.watches.repositories.lock().unwrap();
            match subscriptions.get(&repository) {
                Some(subscription) => subscription.members.lock().unwrap().push(id.to_owned()),
                None => {
                    let members = Arc::new(Mutex::new(vec![id.to_owned()]));
                    subscriptions.insert(repository.clone(), subscribe(self, lore, path.clone(), members));
                }
            }
        }

        // Files: rescans once the working copy has been quiet for a moment.
        let (files_tx, mut files_rx) = mpsc::unbounded_channel::<()>();
        let root = PathBuf::from(&path);
        let files = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else { return };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            if event.paths.iter().all(|changed| ignored(&root, changed)) {
                return;
            }
            let _ = files_tx.send(());
        })
        .and_then(|mut watcher| watcher.watch(Path::new(&path), RecursiveMode::Recursive).map(|()| watcher))
        .map_err(|error| tracing::warn!(path, "cannot watch the working copy: {error}"))
        .ok();
        {
            let service = Arc::clone(self);
            let id = id.to_owned();
            tasks.push(tokio::spawn(async move {
                while files_rx.recv().await.is_some() {
                    loop {
                        tokio::time::sleep(SETTLE).await;
                        let mut more = false;
                        while files_rx.try_recv().is_ok() {
                            more = true;
                        }
                        if !more {
                            break;
                        }
                    }
                    if service.with_entry(&id, |entry| entry.busy) != Some(false) {
                        continue;
                    }
                    service.refresh(&id).await;
                    service.after_scan(&id).await;
                }
            }));
        }

        // Autosync.
        {
            let service = Arc::clone(self);
            let id = id.to_owned();
            let wake = Arc::clone(&wake);
            tasks.push(tokio::spawn(async move {
                // The first check comes after the start-up refresh and lock checks.
                service.after_scan(&id).await;
                let mut woken = false;
                while let Some((autosync, interval)) =
                    service.with_entry(&id, |entry| (entry.workspace.autosync, entry.workspace.interval_s))
                {
                    if woken && autosync != Autosync::Off {
                        service.autosync(&id, None).await;
                    }
                    let wait = if autosync == Autosync::Off { 3600 } else { interval };
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(wait)) => {
                            woken = false;
                            if autosync != Autosync::Off {
                                service.autosync(&id, None).await;
                            }
                        }
                        () = wake.notified() => woken = true,
                    }
                }
            }));
        }

        watches.insert(id.to_owned(), Watch { repository, _files: files, tasks, wake });
    }

    /// The workspace's settings changed: the autosync timer starts over, syncing now if on.
    pub(super) fn rewatch(&self, id: &str) {
        if let Some(watch) = self.watches.workspaces.lock().unwrap().get(id) {
            watch.wake.notify_one();
        }
    }

    /// Stops watching a workspace. Its repository's subscription ends with its last member; if
    /// it was made through this working copy, it is made again through another.
    pub(super) async fn unwatch(self: &Arc<Self>, id: &str) {
        let Some(watch) = self.watches.workspaces.lock().unwrap().remove(id) else { return };
        for task in &watch.tasks {
            task.abort();
        }
        let Ok(lore) = self.lore() else { return };
        let ending = {
            let mut subscriptions = self.watches.repositories.lock().unwrap();
            let Some(subscription) = subscriptions.get(&watch.repository) else { return };
            let remaining: Vec<String> = {
                let mut members = subscription.members.lock().unwrap();
                members.retain(|member| member != id);
                members.clone()
            };
            let through_this = self.with_entry(id, |entry| entry.workspace.path.clone()).as_ref() == Some(&subscription.path)
                || !remaining.iter().any(|member| {
                    self.with_entry(member, |entry| entry.workspace.path.clone()).as_ref() == Some(&subscription.path)
                });
            if remaining.is_empty() || through_this {
                subscriptions.remove(&watch.repository).map(|subscription| (subscription, remaining))
            } else {
                None
            }
        };
        let Some((subscription, remaining)) = ending else { return };
        let ended = Arc::clone(&lore);
        let _ = tokio::task::spawn_blocking(move || end(subscription, &ended)).await;
        if let Some(path) = remaining.first().and_then(|member| self.with_entry(member, |entry| entry.workspace.path.clone())) {
            let members = Arc::new(Mutex::new(remaining));
            let renewed = subscribe(self, lore, path, members);
            self.watches.repositories.lock().unwrap().insert(watch.repository, renewed);
        }
    }

    /// Stops every watch and subscription. Called once the service has stopped serving,
    /// before liblore shuts down.
    pub fn stop_watching(&self) {
        for (_, watch) in self.watches.workspaces.lock().unwrap().drain() {
            for task in &watch.tasks {
                task.abort();
            }
        }
        let subscriptions: Vec<Subscription> =
            self.watches.repositories.lock().unwrap().drain().map(|(_, subscription)| subscription).collect();
        let Ok(lore) = self.lore() else { return };
        for subscription in subscriptions {
            end(subscription, &lore);
        }
    }

    async fn on_notification(self: &Arc<Self>, id: &str, event: Event) {
        tracing::debug!(workspace = id, "notification: {event:?}");
        match event {
            Event::Subscribed { .. } => tracing::debug!(workspace = id, "subscribed to notifications"),
            Event::ResourcesLocked { paths, user_id, .. } if !paths.is_empty() => {
                let _ = self.read_locks(id).await;
                self.locks_changed(id);
                if !self.me().contains(&user_id) {
                    let edited: Vec<String> = self
                        .with_entry(id, |entry| {
                            entry.changes.iter().filter(|change| paths.contains(&change.path)).map(|change| change.path.clone()).collect()
                        })
                        .unwrap_or_default();
                    if !edited.is_empty() {
                        let names = self.names.lock().unwrap().clone();
                        let who = names.get(&user_id).cloned().unwrap_or(user_id);
                        let verb = if edited.len() == 1 { "which you have" } else { "which you have all" };
                        self.notice(id, format!("{who} locked {}, {verb} edited", lore::list_paths(&edited)));
                        self.update(id, |entry| entry.warned.extend(edited));
                    }
                }
            }
            Event::ResourcesUnlocked { paths, .. } if !paths.is_empty() => {
                let _ = self.read_locks(id).await;
                self.locks_changed(id);
            }
            Event::BranchPushed { branch, signature, .. } => {
                // A status scan does not learn of the push; the notification says what moved.
                let ours = self.with_entry(id, |entry| entry.branch_id == branch && entry.workspace.signature != signature);
                tracing::debug!(workspace = id, ?ours, "push to {branch}");
                if ours == Some(true) {
                    let head = signature.clone();
                    self.update(id, |entry| {
                        entry.pushed_head = Some(head);
                        entry.workspace.behind = true;
                    });
                    if self.with_entry(id, |entry| entry.workspace.autosync) == Some(Autosync::OnChange) {
                        self.autosync(id, Some(signature)).await;
                    }
                }
            }
            Event::BranchCreated { .. } | Event::BranchDeleted { .. } => self.refresh(id).await,
            _ => {}
        }
    }

    /// Pulls if the remote moved and nothing local would be overwritten; otherwise warns.
    /// `head` is the remote branch's new revision, when a push notification said; without it
    /// (the interval) the sync itself finds out, and is quietly up to date when nothing moved.
    pub(super) async fn autosync(self: &Arc<Self>, id: &str, head: Option<String>) {
        match self.with_entry(id, |entry| (entry.busy, entry.workspace.autosync)) {
            Some((false, autosync)) if autosync != Autosync::Off => {}
            _ => return,
        }
        self.refresh(id).await;
        let Ok(workspace) = self.workspace(id) else { return };
        tracing::debug!(workspace = id, ?head, online = workspace.online, signed_in = workspace.signed_in, "autosync");
        if !workspace.online || !workspace.signed_in {
            return;
        }
        if head.as_deref() == Some(workspace.signature.as_str()) {
            self.clear_warning(id);
            return;
        }
        let local: Vec<String> =
            self.with_entry(id, |entry| entry.changes.iter().map(|change| change.path.clone()).collect()).unwrap_or_default();
        if !local.is_empty() {
            let path = workspace.path.clone();
            let branch = workspace.branch.clone();
            let signature = workspace.signature.clone();
            let overlap = self
                .blocking(move |lore| {
                    lore::overlap(lore, &path, &branch, &signature, head, &local)
                        .map_err(|error| super::lore_failure("autosync", error))
                })
                .await;
            match overlap {
                Ok(paths) if !paths.is_empty() => {
                    self.warn(id, overlap_warning(&paths));
                    return;
                }
                Ok(_) => {}
                Err((_, error)) => tracing::debug!(workspace = id, "cannot compare with the remote: {error}"),
            }
        }
        let Ok(workspace) = self.claim(id) else { return };
        if Arc::clone(self).sync(workspace).await {
            // Lore refused after all: the remote moved again since the comparison.
            self.warn(id, "autosync held back: local edits overlap remote changes; submit or revert them".into());
        }
    }

    /// Sets a workspace's warning, telling frontends once per new warning.
    fn warn(&self, id: &str, message: String) {
        if self.with_entry(id, |entry| entry.workspace.warning == message) == Some(true) {
            return;
        }
        let shown = message.clone();
        self.update(id, |entry| entry.workspace.warning = message);
        self.notice(id, shown);
    }

    pub(super) fn clear_warning(&self, id: &str) {
        if self.with_entry(id, |entry| !entry.workspace.warning.is_empty()) == Some(true) {
            self.update(id, |entry| entry.workspace.warning.clear());
        }
    }
}

fn overlap_warning(paths: &[String]) -> String {
    format!("autosync held back: local edits to {} overlap remote changes; submit or revert them", lore::list_paths(paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lore_bookkeeping_is_ignored() {
        let root = Path::new("/w/game");
        assert!(ignored(root, Path::new("/w/game/.lore/index")));
        assert!(ignored(root, Path::new("/w/game/.urc-tmp/x")));
        assert!(ignored(root, Path::new("/elsewhere/a.png")));
        assert!(!ignored(root, Path::new("/w/game/art/a.png")));
        assert!(!ignored(root, Path::new("/w/game/.lorekeep")));
    }

    #[test]
    fn overlap_warning_names_the_files() {
        assert_eq!(
            overlap_warning(&["a.png".into(), "b.png".into()]),
            "autosync held back: local edits to a.png and b.png overlap remote changes; submit or revert them"
        );
    }
}
