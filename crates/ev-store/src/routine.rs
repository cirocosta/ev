//! Durable results for background observations.

use crate::{Error, Result, fs, invalid};
use ev_protocol::Time;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunResult {
    pub routine: String,
    pub target: String,
    pub marker: String,
    pub time: Time,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}
const RESULT_LIMIT: usize = 4 << 20;

/// How many of one routine's latest written targets `changes` recalls.
const RECALLED: usize = 256;
struct Results {
    cache: HashMap<(String, String), Option<RunResult>>,
    /// By routine: how many results were written, and the latest targets.
    writes: HashMap<String, (u64, VecDeque<String>)>,
}
pub struct Store {
    directory: PathBuf,
    // writes and cold reads share the disk lane; only take committed second.
    disk: Mutex<()>,
    committed: Mutex<Results>,
}
impl Store {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            disk: Mutex::new(()),
            committed: Mutex::new(Results {
                cache: HashMap::new(),
                writes: HashMap::new(),
            }),
        }
    }
    fn lock_disk(&self) -> Result<MutexGuard<'_, ()>> {
        self.disk
            .lock()
            .map_err(|_| invalid("routine store owner failed"))
    }
    fn lock_committed(&self) -> Result<MutexGuard<'_, Results>> {
        self.committed
            .lock()
            .map_err(|_| invalid("routine store owner failed"))
    }
    fn path(&self, routine: &str, target: &str) -> Result<PathBuf> {
        if !component(routine) || !component(target) {
            return Err(invalid("invalid routine result path"));
        }
        Ok(self.directory.join(routine).join(format!("{target}.json")))
    }
    /// Note the `targets` with no result of `routine` from one listing of
    /// its directory, rather than an open of each in `get`: most sessions
    /// have none. Results present are still read by `get`.
    pub fn prime<'a>(
        &self,
        routine: &str,
        targets: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        if !component(routine) {
            return Err(invalid("invalid routine result path"));
        }
        // keep writes out until the observed absences are cached.
        let _disk = self.lock_disk()?;
        let present: HashSet<OsString> = match std::fs::read_dir(self.directory.join(routine)) {
            Ok(entries) => entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<_>>()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashSet::new(),
            Err(error) => return Err(error.into()),
        };
        let mut inner = self.lock_committed()?;
        for target in targets {
            if component(target) && !present.contains(&OsString::from(format!("{target}.json"))) {
                inner
                    .cache
                    .entry((routine.to_owned(), target.to_owned()))
                    .or_insert(None);
            }
        }
        Ok(())
    }
    pub fn get(&self, routine: &str, target: &str) -> Result<Option<RunResult>> {
        let path = self.path(routine, target)?;
        let key = (routine.to_owned(), target.to_owned());
        if let Some(result) = self.lock_committed()?.cache.get(&key) {
            return Ok(result.clone());
        }
        // a writer or another cold read may have filled the cache while we waited.
        let _disk = self.lock_disk()?;
        if let Some(result) = self.lock_committed()?.cache.get(&key) {
            return Ok(result.clone());
        }
        let result = read_result(&path)?;
        self.lock_committed()?.cache.insert(key, result.clone());
        Ok(result)
    }
    pub fn put(&self, result: RunResult) -> Result<()> {
        let path = self.path(&result.routine, &result.target)?;
        let bytes = serde_json::to_vec(&result)?;
        if bytes.len() > RESULT_LIMIT {
            return Err(invalid("routine result exceeds 4 MiB"));
        }
        fs::private_dir(&self.directory)?;
        fs::private_dir(
            path.parent()
                .ok_or_else(|| invalid("routine result has no parent"))?,
        )?;
        let _disk = self.lock_disk()?;
        let key = (result.routine.clone(), result.target.clone());
        let (parent, previous) = fs::rename_replacement(&path, &bytes)?;
        if let Err(error) = fs::sync(parent) {
            let cold = !self.lock_committed()?.cache.contains_key(&key);
            if cold {
                // the retained descriptor still refers to the old inode, not the
                // renamed result. cache absence if the old result is unusable.
                let result = previous.and_then(|file| {
                    let bytes = fs::read_from_file(file, RESULT_LIMIT as u64).ok()?;
                    serde_json::from_slice(&bytes).ok()
                });
                self.lock_committed()?.cache.insert(key, result);
            }
            return Err(error);
        }
        // publish the result and its generation together, after directory sync.
        let mut inner = self.lock_committed()?;
        let (count, latest) = inner.writes.entry(result.routine.clone()).or_default();
        *count += 1;
        if latest.len() == RECALLED {
            latest.pop_front();
        }
        latest.push_back(result.target.clone());
        inner.cache.insert(key, Some(result));
        Ok(())
    }
    /// How many results of `routine` were written, and the targets of
    /// those written after `since` such a count. `None` when there is no
    /// count to compare, or its targets are no longer recalled: whatever
    /// was derived from the results then must be derived again.
    pub fn changes(
        &self,
        routine: &str,
        since: Option<u64>,
    ) -> Result<(u64, Option<HashSet<String>>)> {
        let inner = self.lock_committed()?;
        let none = VecDeque::new();
        let (count, latest) = inner
            .writes
            .get(routine)
            .map_or((0, &none), |(count, latest)| (*count, latest));
        let changed = since.and_then(|since| {
            let after = usize::try_from(count.checked_sub(since)?).ok()?;
            (after <= latest.len()).then(|| latest.iter().rev().take(after).cloned().collect())
        });
        Ok((count, changed))
    }
}
fn read_result(path: &Path) -> Result<Option<RunResult>> {
    match fs::read(path, RESULT_LIMIT as u64) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn component(component: &str) -> bool {
    !component.is_empty()
        && component != "."
        && component != ".."
        && component
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, sync::mpsc, time::Duration};

    fn jev(marker: &str) -> RunResult {
        RunResult {
            routine: "jev".into(),
            target: "a".into(),
            marker: marker.into(),
            ..RunResult::default()
        }
    }

    #[test]
    fn failed_replacement_keeps_the_committed_result_and_history() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("results");
        let store = Store::new(&directory);
        store.put(jev("old")).unwrap();
        let path = directory.join("jev/a.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(store.put(jev("failed")).is_err());
        assert_eq!(store.get("jev", "a").unwrap().unwrap().marker, "old");
        assert_eq!(store.changes("jev", Some(1)).unwrap(), (1, Some([].into())));
    }

    #[test]
    fn failed_directory_sync_does_not_publish_the_replacement() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("results");
        let store = Store::new(&directory);
        store.put(jev("old")).unwrap();
        let moved = directory.join("moved");
        fs::before_next_replace_sync({
            let parent = directory.join("jev");
            let moved = moved.clone();
            move || std::fs::rename(parent, moved).unwrap()
        });
        assert!(store.put(jev("not synced")).is_err());
        let renamed: RunResult =
            serde_json::from_slice(&std::fs::read(moved.join("a.json")).unwrap()).unwrap();
        assert_eq!(renamed.marker, "not synced");
        assert_eq!(store.get("jev", "a").unwrap().unwrap().marker, "old");
        assert_eq!(store.changes("jev", Some(1)).unwrap(), (1, Some([].into())));
    }

    #[test]
    fn failed_directory_sync_preserves_cold_result_and_history() {
        let old = serde_json::to_vec(&jev("old")).unwrap();
        for (previous, expected) in [
            (None, None),
            (Some(old.as_slice()), Some("old")),
            (Some(b"not JSON".as_slice()), None),
        ] {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("results");
            let parent = directory.join("jev");
            let path = parent.join("a.json");
            if let Some(bytes) = previous {
                fs::private_dir(&parent).unwrap();
                fs::replace(&path, bytes).unwrap();
            }
            let store = Store::new(&directory);
            let moved = directory.join("moved");
            fs::before_next_replace_sync({
                let parent = parent.clone();
                let moved = moved.clone();
                move || std::fs::rename(parent, moved).unwrap()
            });
            assert!(matches!(
                store.put(jev("not synced")),
                Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound
            ));
            std::fs::rename(moved, parent).unwrap();
            assert_eq!(read_result(&path).unwrap().unwrap().marker, "not synced");

            assert_eq!(store.changes("jev", Some(0)).unwrap(), (0, Some([].into())));
            let result = store.get("jev", "a").unwrap();
            assert_eq!(
                result.as_ref().map(|result| result.marker.as_str()),
                expected
            );

            store.put(jev("retry")).unwrap();
            assert_eq!(store.get("jev", "a").unwrap().unwrap().marker, "retry");
            assert_eq!(
                store.changes("jev", Some(0)).unwrap(),
                (1, Some(["a".into()].into()))
            );
        }
    }

    #[test]
    fn cold_read_waits_for_same_key_write_to_publish() {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(root.path().join("results")));
        let (renamed, at_sync) = mpsc::channel();
        let (release, resume) = mpsc::channel::<()>();
        let writer = std::thread::spawn({
            let store = Arc::clone(&store);
            move || {
                fs::before_next_replace_sync(move || {
                    renamed.send(()).unwrap();
                    let _ = resume.recv();
                });
                store.put(jev("new")).unwrap();
            }
        });
        let bound = Duration::from_secs(5);
        at_sync.recv_timeout(bound).unwrap();

        // nothing has primed this key; the renamed file is not yet committed.
        let (starting, started) = mpsc::channel();
        let (done, observed) = mpsc::channel();
        let reader = std::thread::spawn({
            let store = Arc::clone(&store);
            move || {
                starting.send(()).unwrap();
                let marker = store.get("jev", "a").unwrap().unwrap().marker;
                let changes = store.changes("jev", Some(0)).unwrap();
                done.send((marker, changes)).unwrap();
            }
        });
        started.recv_timeout(bound).unwrap();
        let before_sync = observed.recv_timeout(Duration::from_millis(250));
        drop(release);
        assert_eq!(before_sync, Err(mpsc::RecvTimeoutError::Timeout));
        assert_eq!(
            observed.recv_timeout(bound).unwrap(),
            ("new".into(), (1, Some(["a".into()].into())))
        );
        writer.join().unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn same_key_writes_publish_in_disk_order() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("results");
        let store = Arc::new(Store::new(&directory));
        store.put(jev("old")).unwrap();
        let start_writer = |marker| {
            let store = Arc::clone(&store);
            let (renamed, at_sync) = mpsc::channel();
            let (release, resume) = mpsc::channel::<()>();
            let writer = std::thread::spawn(move || {
                fs::before_next_replace_sync(move || {
                    renamed.send(()).unwrap();
                    let _ = resume.recv();
                });
                store.put(jev(marker)).unwrap();
            });
            (at_sync, release, writer)
        };
        let bound = Duration::from_secs(5);
        let published = || {
            let (done, observed) = mpsc::channel();
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                let marker = store.get("jev", "a").unwrap().unwrap().marker;
                let changes = store.changes("jev", Some(1)).unwrap();
                let _ = done.send((marker, changes));
            });
            // on timeout, unwinding drops the release channels and frees the writers.
            observed
                .recv_timeout(bound)
                .expect("committed state is readable before sync")
        };
        let (first_sync, first_release, first) = start_writer("first");
        first_sync.recv_timeout(bound).unwrap();
        let (second_sync, second_release, second) = start_writer("second");
        assert!(matches!(
            store.disk.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        assert_eq!(published(), ("old".into(), (1, Some([].into()))));
        drop(first_release);
        second_sync.recv_timeout(bound).unwrap();
        assert_eq!(
            published(),
            ("first".into(), (2, Some(["a".into()].into())))
        );
        drop(second_release);
        first.join().unwrap();
        second.join().unwrap();
        assert_eq!(store.get("jev", "a").unwrap().unwrap().marker, "second");
        assert_eq!(
            store.changes("jev", Some(2)).unwrap(),
            (3, Some(["a".into()].into()))
        );
        let reopened = Store::new(&directory);
        assert_eq!(reopened.get("jev", "a").unwrap().unwrap().marker, "second");
    }
}
