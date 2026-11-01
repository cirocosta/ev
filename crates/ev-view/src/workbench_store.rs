//! Private, single-writer storage for references and local UI state, never transcripts.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

const VERSION: u32 = 1;
const INLINE: usize = 64 * 1024;
const RECORD_LIMIT: u64 = 4 * 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Draft {
    Inline(String),
    Recovery(PathBuf),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Restored<T> {
    pub state: T,
    pub drafts: BTreeMap<String, Draft>,
}

#[derive(Serialize, Deserialize)]
struct Record<T> {
    version: u32,
    content: Restored<T>,
}

#[derive(Serialize, Deserialize)]
struct Recovery {
    session: String,
    text: String,
}

type Snapshot<T> = (T, BTreeMap<String, String>);
struct Pending<T> {
    latest: Option<Snapshot<T>>,
    claims: BTreeMap<String, OwnedRecovery>,
    barriers: Vec<mpsc::Sender<Result<(), String>>>,
    closed: bool,
}
type Queue<T> = Arc<(Mutex<Pending<T>>, Condvar)>;

pub struct Store<T> {
    directory: PathBuf,
    #[cfg(test)]
    primary: bool,
    queue: Queue<T>,
    results: Arc<Mutex<Option<Result<(), String>>>>,
}

impl<T: Serialize + DeserializeOwned + Send + 'static> Store<T> {
    /// Opening and loading are disk operations: run them outside the UI owner.
    pub fn open(directory: PathBuf) -> io::Result<Self> {
        private_dir(&directory)?;
        private_dir(&directory.join("recovery"))?;
        let lease = private_options()
            .create(true)
            .truncate(false)
            .open(directory.join("lease"))?;
        let primary = match lease.try_lock() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => false,
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        };
        let queue = Arc::new((
            Mutex::new(Pending {
                latest: None,
                claims: BTreeMap::new(),
                barriers: Vec::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        let results = Arc::new(Mutex::new(None));
        let send = Arc::clone(&results);
        let worker_queue = Arc::clone(&queue);
        let worker_dir = directory.clone();
        std::thread::Builder::new()
            .name("workbench-store".into())
            .spawn(move || {
                // the descriptor, not a PID file, owns the lease through the last write.
                let _lease = lease;
                worker(&worker_dir, primary, &worker_queue, &send);
            })?;
        Ok(Self {
            directory,
            #[cfg(test)]
            primary,
            queue,
            results,
        })
    }

    #[cfg(test)]
    pub fn primary(&self) -> bool {
        self.primary
    }

    pub fn load(&self) -> io::Result<Option<Restored<T>>> {
        let path = self.directory.join("workbench.json");
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(RECORD_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > RECORD_LIMIT {
            return Err(invalid(
                "workbench record exceeds 4 MiB; recover drafts before resetting it",
            ));
        }
        let record: Record<T> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if record.version != VERSION {
            return Err(invalid(
                "unsupported workbench version; preserve the record and upgrade the viewer",
            ));
        }
        Ok(Some(record.content))
    }

    /// Coalesces pending snapshots; serialization and all disk work stay on the worker.
    pub fn save(&self, state: T, drafts: BTreeMap<String, String>) -> io::Result<()> {
        let mut pending = self
            .queue
            .0
            .lock()
            .map_err(|_| invalid("workbench writer failed"))?;
        pending.latest = Some((state, drafts));
        self.queue.1.notify_one();
        Ok(())
    }

    pub fn poll(&self) -> Option<Result<(), String>> {
        self.results.lock().ok()?.take()
    }

    /// Blocking barrier for orderly quit, not a UI-thread operation.
    pub fn flush(&self) -> io::Result<()> {
        let (send, receive) = mpsc::channel();
        self.queue
            .0
            .lock()
            .map_err(|_| invalid("workbench writer failed"))?
            .barriers
            .push(send);
        self.queue.1.notify_one();
        receive
            .recv()
            .map_err(io::Error::other)?
            .map_err(io::Error::other)
    }

    pub fn recovery_files(&self) -> io::Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(self.directory.join("recovery"))? {
            let path = entry?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    pub fn read_recovery(&self, path: &Path) -> io::Result<(String, String)> {
        self.check_recovery(path)?;
        let draft: Recovery =
            serde_json::from_reader(File::open(path)?).map_err(io::Error::other)?;
        Ok((draft.session, draft.text))
    }

    /// Transfer an explicitly recovered version to this writer, without UI disk work.
    pub fn claim_recovery(&self, session: String, text: String, path: PathBuf) {
        if path.parent() != Some(self.directory.join("recovery").as_path()) {
            return;
        }
        if let Ok(mut pending) = self.queue.0.lock() {
            pending.claims.insert(session, OwnedRecovery { text, path });
            self.queue.1.notify_one();
        }
    }

    pub fn remove_recovery(&self, path: &Path) -> io::Result<()> {
        self.check_recovery(path)?;
        fs::remove_file(path)
    }

    fn check_recovery(&self, path: &Path) -> io::Result<()> {
        if path.parent() != Some(self.directory.join("recovery").as_path())
            || fs::symlink_metadata(path)?.file_type().is_symlink()
        {
            return Err(invalid("recovery path is outside private draft storage"));
        }
        Ok(())
    }
}

impl<T> Drop for Store<T> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.queue.0.lock() {
            pending.closed = true;
        }
        self.queue.1.notify_one();
    }
}

fn worker<T: Serialize>(
    directory: &Path,
    primary: bool,
    queue: &Queue<T>,
    results: &Mutex<Option<Result<(), String>>>,
) {
    let mut last = Ok(());
    let mut owned = BTreeMap::new();
    loop {
        let (snapshot, claims, barriers, closed) = {
            let mut pending = queue.0.lock().expect("workbench queue poisoned");
            while pending.latest.is_none()
                && pending.claims.is_empty()
                && pending.barriers.is_empty()
                && !pending.closed
            {
                pending = queue.1.wait(pending).expect("workbench queue poisoned");
            }
            (
                pending.latest.take(),
                std::mem::take(&mut pending.claims),
                std::mem::take(&mut pending.barriers),
                pending.closed,
            )
        };
        owned.extend(claims);
        if let Some((state, drafts)) = snapshot {
            last = persist(directory, primary, state, &drafts, &mut owned)
                .map_err(|error| error.to_string());
            *results.lock().expect("workbench result poisoned") = Some(last.clone());
        }
        for barrier in barriers {
            let _ = barrier.send(last.clone());
        }
        if closed {
            return;
        }
    }
}

// only this writer's versions can be retired; absent sessions may be genuine orphans.
#[derive(Clone)]
struct OwnedRecovery {
    text: String,
    path: PathBuf,
}

fn recovery_version(
    directory: &Path,
    session: &str,
    text: &str,
    owned: &mut BTreeMap<String, OwnedRecovery>,
) -> io::Result<PathBuf> {
    if let Some(previous) = owned.get(session)
        && previous.text == text
        && previous.path.try_exists()?
    {
        return Ok(previous.path.clone());
    }
    let path = unique(&directory.join("recovery"), "draft", "json");
    atomic_json(
        &path,
        &Recovery {
            session: session.into(),
            text: text.into(),
        },
        None,
    )?;
    owned.insert(
        session.into(),
        OwnedRecovery {
            text: text.into(),
            path: path.clone(),
        },
    );
    Ok(path)
}

fn prepare_drafts(
    directory: &Path,
    primary: bool,
    drafts: &BTreeMap<String, String>,
    owned: &mut BTreeMap<String, OwnedRecovery>,
) -> io::Result<BTreeMap<String, Draft>> {
    let mut saved = BTreeMap::new();
    for (session, text) in drafts {
        if text.is_empty() {
            owned.remove(session);
            continue;
        }
        let draft = if primary && text.len() <= INLINE {
            owned.remove(session);
            Draft::Inline(text.clone())
        } else {
            Draft::Recovery(recovery_version(directory, session, text, owned)?)
        };
        saved.insert(session.clone(), draft);
    }
    Ok(saved)
}

fn persist<T: Serialize>(
    directory: &Path,
    primary: bool,
    state: T,
    drafts: &BTreeMap<String, String>,
    owned: &mut BTreeMap<String, OwnedRecovery>,
) -> io::Result<()> {
    let previous = owned.clone();
    let saved = prepare_drafts(directory, primary, drafts, owned)?;
    if primary {
        let record = Record {
            version: VERSION,
            content: Restored {
                state,
                drafts: saved,
            },
        };
        if let Err(error) = atomic_json(
            &directory.join("workbench.json"),
            &record,
            Some(RECORD_LIMIT),
        ) {
            // a rejected topology must not also lose otherwise small composer drafts.
            for (session, text) in drafts {
                if !text.is_empty() {
                    recovery_version(directory, session, text, owned)?;
                }
            }
            return Err(error);
        }
    }
    for (session, old) in previous {
        if owned
            .get(&session)
            .is_none_or(|current| current.path != old.path)
        {
            match fs::remove_file(old.path) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn unique(directory: &Path, prefix: &str, extension: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    directory.join(format!(
        "{prefix}-{}-{stamp}-{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        extension
    ))
}

pub(crate) fn atomic_json(
    path: &Path,
    value: &impl Serialize,
    limit: Option<u64>,
) -> io::Result<()> {
    atomic_json_with_sync(path, value, limit, &|parent| File::open(parent)?.sync_all())
}

pub(crate) fn atomic_json_with_sync(
    path: &Path,
    value: &impl Serialize,
    limit: Option<u64>,
    sync_directory: &impl Fn(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if limit.is_some_and(|max| bytes.len() as u64 > max) {
        return Err(invalid(
            "workbench exceeds 4 MiB; reduce local state; drafts remain recoverable",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing store directory"))?;
    let temporary = unique(parent, "write", "tmp");
    let result = (|| {
        let mut file = private_options().create_new(true).open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        sync_directory(parent)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub(crate) fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(invalid("private store directory must not be a symlink"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn directory() -> PathBuf {
        unique(&std::env::temp_dir(), "ev-workbench-test", "store")
    }
    #[test]
    fn repeated_recovery_saves_are_bounded_and_clear_removes_only_owned_drafts() {
        for secondary in [false, true] {
            let dir = directory();
            let primary = Store::<u32>::open(dir.clone()).unwrap();
            let other = secondary.then(|| Store::<u32>::open(dir).unwrap());
            let store = other.as_ref().unwrap_or(&primary);
            let text = "x".repeat(INLINE + 1);
            let orphan = unique(&store.directory.join("recovery"), "orphan", "json");
            atomic_json(
                &orphan,
                &Recovery {
                    session: "orphan".into(),
                    text: "keep".into(),
                },
                None,
            )
            .unwrap();
            for topology in 0..5 {
                store
                    .save(topology, BTreeMap::from([("session".into(), text.clone())]))
                    .unwrap();
                store.flush().unwrap();
                assert_eq!(store.recovery_files().unwrap().len(), 2);
            }
            store
                .save(
                    5,
                    BTreeMap::from([("session".into(), format!("{text}changed"))]),
                )
                .unwrap();
            store.flush().unwrap();
            assert_eq!(
                store.recovery_files().unwrap().len(),
                2,
                "new versions retire old owned content"
            );
            store.save(6, BTreeMap::new()).unwrap();
            store.flush().unwrap();
            assert_eq!(
                store.recovery_files().unwrap().len(),
                2,
                "missing session is not a discard"
            );
            store
                .save(7, BTreeMap::from([("session".into(), String::new())]))
                .unwrap();
            store.flush().unwrap();
            assert_eq!(store.recovery_files().unwrap(), vec![orphan]);
        }
    }

    #[test]
    fn explicitly_recovered_orphan_is_retired_after_composer_clear() {
        let store = Store::<u32>::open(directory()).unwrap();
        let path = unique(&store.directory.join("recovery"), "orphan", "json");
        atomic_json(
            &path,
            &Recovery {
                session: "session".into(),
                text: "recovered".into(),
            },
            None,
        )
        .unwrap();
        let (session, text) = store.read_recovery(&path).unwrap();
        store.claim_recovery(session, text, path);
        store
            .save(1, BTreeMap::from([("session".into(), String::new())]))
            .unwrap();
        store.flush().unwrap();
        assert_eq!(store.recovery_files().unwrap().len(), 0);
    }

    #[test]
    fn roundtrip_and_oversized_recovery() {
        let dir = directory();
        let store = Store::<u32>::open(dir.clone()).unwrap();
        let text = "long draft\n".repeat(INLINE);
        store
            .save(7, BTreeMap::from([("remote/session".into(), text.clone())]))
            .unwrap();
        store.flush().unwrap();
        let restored = store.load().unwrap().unwrap();
        assert_eq!(restored.state, 7);
        let Draft::Recovery(path) = &restored.drafts["remote/session"] else {
            panic!("expected recovery")
        };
        assert_eq!(
            store.read_recovery(path).unwrap(),
            ("remote/session".into(), text)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(dir.join("workbench.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[test]
    fn secondary_cannot_replace_primary_and_keeps_drafts() {
        let dir = directory();
        let first = Store::<u32>::open(dir.clone()).unwrap();
        let second = Store::<u32>::open(dir).unwrap();
        assert!(first.primary());
        assert!(!second.primary());
        first.save(1, BTreeMap::new()).unwrap();
        first.flush().unwrap();
        second
            .save(2, BTreeMap::from([("session".into(), "private".into())]))
            .unwrap();
        second.flush().unwrap();
        assert_eq!(first.load().unwrap().unwrap().state, 1);
        let paths = second.recovery_files().unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(second.read_recovery(&paths[0]).unwrap().1, "private");
    }
    #[test]
    fn corruption_and_version_are_not_silently_reset() {
        let dir = directory();
        let store = Store::<u32>::open(dir.clone()).unwrap();
        let path = dir.join("workbench.json");
        for bytes in [
            b"broken".as_slice(),
            br#"{"version":999,"content":{"state":1,"drafts":{}}}"#,
        ] {
            fs::write(&path, bytes).unwrap();
            assert!(store.load().is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
    #[test]
    fn newest_write_wins_and_flush_reports_errors() {
        let store = Store::<String>::open(directory()).unwrap();
        for i in 0..100 {
            store.save(i.to_string(), BTreeMap::new()).unwrap();
        }
        store.flush().unwrap();
        assert_eq!(store.load().unwrap().unwrap().state, "99");
        store
            .save(
                "x".repeat(usize::try_from(RECORD_LIMIT).unwrap()),
                BTreeMap::new(),
            )
            .unwrap();
        assert!(store.flush().is_err());
        assert_eq!(store.load().unwrap().unwrap().state, "99");
    }
}
