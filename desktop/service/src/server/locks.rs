//! File locks: reading them, taking and releasing them, and the checks after each scan.
//!
//! Lore's locks are advisory: a push that changes a file someone else has locked is accepted
//! (checked against v0.14.0), so the service refuses such submits itself. Pushing does not
//! release a lock either; a submit releases the submitter's own locks unless asked not to.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use forge_protocol::Change;
use forge_protocol::ChangeAction;
use forge_protocol::Lock;
use forge_protocol::LockResult;
use forge_protocol::LocksResult;
use forge_protocol::UnlockResult;
use forge_protocol::codes;
use lore_sys::Event;

use super::Failure;
use super::Service;
use super::lore_failure;
use crate::lore;

/// Locks by path: the holder's user id and when they took it.
pub type Held = HashMap<String, (String, u64)>;

/// Marks each change with who holds its lock.
pub fn annotate(changes: &mut [Change], locks: Option<&Held>, me: &[String], names: &HashMap<String, String>) {
    for change in changes {
        match locks.and_then(|locks| locks.get(&change.path)) {
            Some((owner, _)) => {
                change.lock = names.get(owner).cloned().unwrap_or_else(|| owner.clone());
                change.lock_mine = me.contains(owner);
            }
            None => {
                change.lock.clear();
                change.lock_mine = false;
            }
        }
    }
}

/// "a.png is locked by bob", for a submit or lock refused over other people's locks.
pub fn describe_held(held: &[(String, String)]) -> String {
    let mut by_owner: Vec<(String, Vec<String>)> = Vec::new();
    for (path, owner) in held {
        match by_owner.iter_mut().find(|(name, _)| name == owner) {
            Some((_, paths)) => paths.push(path.clone()),
            None => by_owner.push((owner.clone(), vec![path.clone()])),
        }
    }
    let parts: Vec<String> = by_owner
        .into_iter()
        .map(|(owner, paths)| {
            let verb = if paths.len() == 1 { "is" } else { "are" };
            format!("{} {verb} locked by {owner}", lore::list_paths(&paths))
        })
        .collect();
    parts.join("; ")
}

fn relative(paths: &[String]) -> Result<Vec<String>, Failure> {
    let mut out = Vec::new();
    for path in paths {
        let path = path.trim_matches('/');
        if path.is_empty() || path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
            return Err((codes::INVALID_PARAMS, format!("{path:?} is not a repository-relative path")));
        }
        out.push(path.to_owned());
    }
    if out.is_empty() {
        return Err((codes::INVALID_PARAMS, "choose the files".into()));
    }
    Ok(out)
}

impl Service {
    /// The signed-in users' ids.
    pub(super) fn me(&self) -> Vec<String> {
        self.accounts.lock().unwrap().iter().map(|account| account.user_id.clone()).collect()
    }

    /// Reads the current branch's locks, keeps them, and marks the local changes. On failure
    /// (offline, say) the last locks read stay.
    pub(super) async fn read_locks(&self, id: &str) -> Result<Held, Failure> {
        let workspace = self.workspace(id)?;
        let path = workspace.path.clone();
        let branch = workspace.branch.clone();
        let read = self
            .blocking(move |lore| {
                let mut held = Held::new();
                lore.lock_file_query(&lore::globals(&path), &branch, |event| {
                    if let Event::Lock { path, owner, locked_at, .. } = event {
                        held.insert(path.trim_start_matches('/').to_owned(), (owner, locked_at));
                    }
                })
                .map_err(|error| lore_failure("locks", error))?;
                Ok(held)
            })
            .await;
        let held = match read {
            Ok(held) => held,
            Err(error) => {
                let kept = self.with_entry(id, |entry| entry.locks.clone()).flatten();
                return kept.ok_or(error);
            }
        };
        let names = self.names_for(&workspace.path, held.values().map(|(owner, _)| owner.clone()).collect()).await;
        let me = self.me();
        let stored = held.clone();
        self.update(id, |entry| {
            annotate(&mut entry.changes, Some(&stored), &me, &names);
            entry.locks = Some(stored);
        });
        Ok(held)
    }

    /// Runs `read` on a workspace's entry, if it is still there.
    pub(super) fn with_entry<T>(&self, id: &str, read: impl FnOnce(&super::Entry) -> T) -> Option<T> {
        self.workspaces.lock().unwrap().iter().find(|entry| entry.workspace.id == id).map(read)
    }

    /// Paths among `paths` someone else holds, with the holder's name, from fresh locks.
    pub(super) async fn held_by_others(&self, id: &str, paths: &[String]) -> Result<Vec<(String, String)>, Failure> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let held = match self.read_locks(id).await {
            Ok(held) => held,
            // No locks readable and none known: nothing to refuse on.
            Err(_) => return Ok(Vec::new()),
        };
        let me = self.me();
        let names = self.names.lock().unwrap().clone();
        Ok(paths
            .iter()
            .filter_map(|path| {
                let (owner, _) = held.get(path)?;
                (!me.contains(owner)).then(|| (path.clone(), names.get(owner).cloned().unwrap_or_else(|| owner.clone())))
            })
            .collect())
    }

    /// Paths among `paths` whose locks are ours, from the locks last read.
    pub(super) fn held_by_me(&self, id: &str, paths: &[String]) -> Vec<String> {
        let me = self.me();
        self.with_entry(id, |entry| {
            let Some(locks) = &entry.locks else { return Vec::new() };
            paths.iter().filter(|path| locks.get(*path).is_some_and(|(owner, _)| me.contains(owner))).cloned().collect()
        })
        .unwrap_or_default()
    }

    pub(super) async fn locks(&self, id: &str) -> Result<LocksResult, Failure> {
        self.lore()?;
        let held = self.read_locks(id).await?;
        let workspace = self.workspace(id)?;
        let me = self.me();
        let names = self.names.lock().unwrap().clone();
        let mut locks: Vec<Lock> = held
            .into_iter()
            .map(|(path, (owner_id, locked_at))| Lock {
                path,
                owner: names.get(&owner_id).cloned().unwrap_or_else(|| owner_id.clone()),
                mine: me.contains(&owner_id),
                owner_id,
                locked_at_ms: locked_at,
            })
            .collect();
        locks.sort_by(|a, b| b.mine.cmp(&a.mine).then_with(|| a.path.cmp(&b.path)));
        Ok(LocksResult { branch: workspace.branch, locks })
    }

    pub(super) async fn lock(&self, id: &str, paths: Vec<String>) -> Result<LockResult, Failure> {
        let paths = relative(&paths)?;
        let workspace = self.workspace(id)?;
        let held = self.held_by_others(id, &paths).await?;
        if !held.is_empty() {
            return Err((codes::LOCKED, describe_held(&held)));
        }
        let path = workspace.path.clone();
        let result = self
            .blocking(move |lore| {
                let mut result = LockResult::default();
                let mut ignored = false;
                lore.lock_file_acquire(&lore::globals(&path), &paths, "", |event| match event {
                    Event::LockAcquireBegin { ignored: flag } => ignored = flag,
                    Event::LockAcquired { path } => {
                        let path = path.trim_start_matches('/').to_owned();
                        if ignored { result.already.push(path) } else { result.locked.push(path) }
                    }
                    _ => {}
                })
                .map_err(|error| lore_failure("lock", error))?;
                Ok(result)
            })
            .await;
        // Whatever happened, the locks may have changed.
        let _ = self.read_locks(id).await;
        self.locks_changed(id);
        result
    }

    /// Releases our locks on `paths`; with `force`, other people's too.
    pub(super) async fn unlock(&self, id: &str, paths: Vec<String>, force: bool) -> Result<UnlockResult, Failure> {
        let paths = relative(&paths)?;
        let workspace = self.workspace(id)?;
        let held = self.read_locks(id).await?;
        let me = self.me();
        let mut own = Vec::new();
        let mut others: HashMap<String, Vec<String>> = HashMap::new();
        for path in &paths {
            match held.get(path) {
                Some((owner, _)) if !me.contains(owner) => others.entry(owner.clone()).or_default().push(path.clone()),
                _ => own.push(path.clone()),
            }
        }
        if !force && !others.is_empty() {
            let names = self.names.lock().unwrap().clone();
            let list: Vec<(String, String)> = others
                .iter()
                .flat_map(|(owner, paths)| {
                    let name = names.get(owner).cloned().unwrap_or_else(|| owner.clone());
                    paths.iter().map(move |path| (path.clone(), name.clone()))
                })
                .collect();
            return Err((codes::LOCKED, format!("{}; FORCE UNLOCK releases other people's locks", describe_held(&list))));
        }
        let path = workspace.path.clone();
        let result = self
            .blocking(move |lore| {
                let globals = lore::globals(&path);
                let mut released = Vec::new();
                let mut groups: Vec<(String, Vec<String>)> = others.into_iter().collect();
                if !own.is_empty() {
                    groups.insert(0, (String::new(), own));
                }
                for (owner_id, paths) in groups {
                    lore.lock_file_release(&globals, &paths, "", "", &owner_id, |event| {
                        if let Event::LockReleased { path } = event {
                            released.push(path.trim_start_matches('/').to_owned());
                        }
                    })
                    .map_err(|error| lore_failure("unlock", error))?;
                }
                released.sort();
                Ok(UnlockResult { released })
            })
            .await;
        let _ = self.read_locks(id).await;
        self.locks_changed(id);
        result
    }

    /// After a scan: warns about edits to files someone else holds, once per file, and with
    /// lock-on-edit takes the locks of binary files edited for the first time.
    pub(super) async fn after_scan(self: &Arc<Self>, id: &str) {
        let Some(busy) = self.with_entry(id, |entry| entry.busy) else { return };
        if busy || self.lore.is_err() {
            return;
        }
        if self.with_entry(id, |entry| entry.locks.is_none()) == Some(true) && self.read_locks(id).await.is_err() {
            return;
        }
        let me = self.me();
        let names = self.names.lock().unwrap().clone();
        let Some((fresh, held, lock_on_edit, root, binary, text)) = self.with_entry(id, |entry| {
            let fresh: Vec<Change> = entry.changes.iter().filter(|change| !entry.seen.contains(&change.path)).cloned().collect();
            (
                fresh,
                entry.locks.clone().unwrap_or_default(),
                entry.workspace.lock_on_edit,
                PathBuf::from(&entry.workspace.path),
                entry.binary.clone(),
                entry.text.clone(),
            )
        }) else {
            return;
        };
        let mut warn = Vec::new();
        let mut candidates = Vec::new();
        for change in &fresh {
            match held.get(&change.path) {
                Some((owner, _)) if !me.contains(owner) => {
                    warn.push((change.path.clone(), names.get(owner).cloned().unwrap_or_else(|| owner.clone())));
                }
                Some(_) => {}
                None if lock_on_edit && change.action == ChangeAction::Modify => candidates.push(change.path.clone()),
                None => {}
            }
        }
        let to_lock = tokio::task::spawn_blocking(move || {
            candidates.into_iter().filter(|path| lore::is_binary(&root, path, &binary, &text)).collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let warned_before = self.with_entry(id, |entry| entry.warned.clone()).unwrap_or_default();
        let warn: Vec<(String, String)> = warn.into_iter().filter(|(path, _)| !warned_before.contains(path)).collect();
        self.update(id, |entry| {
            let current: std::collections::HashSet<String> = entry.changes.iter().map(|change| change.path.clone()).collect();
            entry.warned.retain(|path| current.contains(path));
            entry.warned.extend(warn.iter().map(|(path, _)| path.clone()));
            entry.seen = current;
        });
        if !warn.is_empty() {
            self.notice(id, format!("{}; your edits stay local until the lock is released", describe_held(&warn)));
        }
        if !to_lock.is_empty() {
            match self.lock(id, to_lock.clone()).await {
                Ok(result) if !result.locked.is_empty() => {
                    tracing::info!(workspace = id, "locked on edit: {}", lore::list_paths(&result.locked));
                }
                Ok(_) => {}
                Err((_, error)) => self.notice(id, format!("could not lock {}: {error}", lore::list_paths(&to_lock))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str) -> Change {
        Change {
            path: path.into(),
            action: ChangeAction::Modify,
            from: String::new(),
            staged: false,
            conflict: false,
            lock: String::new(),
            lock_mine: false,
        }
    }

    #[test]
    fn annotates_changes_with_holders() {
        let mut changes = vec![change("a.png"), change("b.png"), change("c.txt")];
        let held: Held = [("a.png".to_owned(), ("u-me".to_owned(), 1)), ("b.png".to_owned(), ("u-bob".to_owned(), 2))].into();
        let names: HashMap<String, String> = [("u-bob".to_owned(), "bob".to_owned())].into();
        annotate(&mut changes, Some(&held), &["u-me".to_owned()], &names);
        assert_eq!((changes[0].lock.as_str(), changes[0].lock_mine), ("u-me", true));
        assert_eq!((changes[1].lock.as_str(), changes[1].lock_mine), ("bob", false));
        assert_eq!((changes[2].lock.as_str(), changes[2].lock_mine), ("", false));
    }

    #[test]
    fn describes_held_files_by_holder() {
        let held = vec![
            ("a.png".to_owned(), "bob".to_owned()),
            ("b.png".to_owned(), "bob".to_owned()),
            ("c.png".to_owned(), "eve".to_owned()),
        ];
        assert_eq!(describe_held(&held), "a.png and b.png are locked by bob; c.png is locked by eve");
    }

    #[test]
    fn lock_paths_must_be_relative() {
        assert_eq!(relative(&["/a/b.png".into()]).unwrap(), vec!["a/b.png"]);
        assert!(relative(&["../x".into()]).is_err());
        assert!(relative(&[]).is_err());
    }
}
