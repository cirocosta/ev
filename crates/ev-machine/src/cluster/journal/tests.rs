use super::*;
use ev_protocol::machine::{
    Create, Failure, FileIdentity, Phase, Run, Start, Stop, Stopped, Storage,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

fn private_directory() -> TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn creation() -> Create {
    Create {
        id: "a".repeat(32),
        store_id: "b".repeat(32),
        operation: "c".repeat(32),
        name: "worker-1".into(),
        image: "d".repeat(64),
        root_disk: "/owned/root".into(),
        data_disk: "/owned/data".into(),
        cpus: 2,
        memory_mib: 256,
        build: "test".into(),
        api: 7,
    }
}
fn storage() -> Transition {
    Transition::Storage(Storage {
        machine: creation().id,
        operation: creation().operation,
        root: FileIdentity {
            device: 1,
            inode: 2,
            size: 4096,
        },
        data: FileIdentity {
            device: 1,
            inode: 3,
            size: 8192,
        },
    })
}
fn failure(run: Option<Run>) -> Transition {
    Transition::Failure(Failure {
        run,
        operation: creation().operation,
        message: "prepare failed; retry".into(),
    })
}
fn new_journal() -> (TempDir, Journal, std::path::PathBuf) {
    let dir = private_directory();
    let path = dir.path().join("machine.jsonl");
    let journal = Journal::create(&path, creation()).unwrap();
    (dir, journal, path)
}
fn append_bytes(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

#[test]
fn roundtrip_durable_fold_and_exclusive_lock() {
    let (_dir, mut j, path) = new_journal();
    j.append(storage()).unwrap();
    let want = j.state().clone();
    assert_eq!(read_state(&path).unwrap(), want);
    assert!(matches!(Journal::recover(&path), Err(Error::Locked)));
    j.close().unwrap();
    let mut j = Journal::recover(&path).unwrap();
    assert_eq!(j.state(), &want);
    j.append(failure(None)).unwrap();
    assert_eq!(read_state(&path).unwrap(), *j.state());
}

#[test]
fn read_only_status_does_not_repair_lock_create_or_sync() {
    let (dir, j, path) = new_journal();
    let want = j.state().clone();
    j.close().unwrap();
    append_bytes(&path, b"{\"seq\":2,\"transition\":");
    let before = fs::read(&path).unwrap();
    assert_eq!(read_state(&path).unwrap(), want);
    assert_eq!(fs::read(&path).unwrap(), before);
    let j = Journal::recover(&path).unwrap();
    assert_eq!(*j.state(), want);
    assert_eq!(read_state(&path).unwrap(), want);
    assert!(fs::metadata(&path).unwrap().len() < before.len() as u64);
    assert!(
        matches!(read_state(&dir.path().join("missing")), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound)
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn rejects_complete_corruption_before_any_torn_tail_repair() {
    let failure = serde_json::to_string(&Event {
        seq: 2,
        time_ms: 1,
        transition: failure(None),
    })
    .unwrap();
    for tail in [
        "{broken}".into(),
        String::new(),
        "{} {}".into(),
        failure.replace("\"failure\"", "\"future\""),
        failure.replacen("\"seq\":2", "\"seq\":2,\"seq\":2", 1),
        failure.replacen("\"seq\":2", "\"seq\":2,\"SEQ\":2", 1),
        failure.replace("\"message\":", "\"extra\":1,\"message\":"),
        failure.replace("\"message\":", "\"message\":\"first\",\"message\":"),
        failure.replace("\"seq\":2", "\"seq\":3"),
        format!("{failure} {{}}"),
    ] {
        let (_dir, j, path) = new_journal();
        j.close().unwrap();
        append_bytes(&path, format!("{tail}\ntorn").as_bytes());
        let before = fs::read(&path).unwrap();
        assert!(Journal::recover(&path).is_err(), "accepted {tail}");
        assert!(read_state(&path).is_err(), "status accepted {tail}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn invalid_fold_has_no_physical_effect_and_does_not_poison() {
    let (_dir, mut j, path) = new_journal();
    let before = fs::read(&path).unwrap();
    let state = j.state().clone();
    assert!(j.append(Transition::Create(creation())).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(*j.state(), state);
    assert!(!j.is_poisoned());
    j.append(storage()).unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    Short,
    Write,
    Sync,
    Directory,
}
struct FaultWriter {
    inner: Box<dyn platform::Persistence + Send>,
    fault: Fault,
    writes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl platform::Persistence for FaultWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match self.fault {
            Fault::Short => self.inner.write(&data[..data.len() / 2]),
            Fault::Write => {
                self.inner.write(&data[..data.len() / 2])?;
                Err(std::io::Error::other("injected write"))
            }
            _ => self.inner.write(data),
        }
    }
    fn sync(&mut self) -> std::io::Result<()> {
        if matches!(self.fault, Fault::Sync) {
            Err(std::io::Error::other("injected sync"))
        } else {
            self.inner.sync()
        }
    }
    fn unlock(&self) -> std::io::Result<()> {
        self.inner.unlock()
    }
    fn sync_directory(&mut self) -> std::io::Result<()> {
        if matches!(self.fault, Fault::Directory) {
            Err(std::io::Error::other("injected directory sync"))
        } else {
            self.inner.sync_directory()
        }
    }
}
struct NoWriter;
impl platform::Persistence for NoWriter {
    fn unlock(&self) -> std::io::Result<()> {
        Ok(())
    }
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        panic!("unexpected write")
    }
    fn sync(&mut self) -> std::io::Result<()> {
        panic!("unexpected sync")
    }
    fn sync_directory(&mut self) -> std::io::Result<()> {
        panic!("unexpected directory sync")
    }
}

#[test]
fn uncertain_write_short_write_file_sync_and_directory_sync_fence_writer() {
    for fault in [Fault::Short, Fault::Write, Fault::Sync, Fault::Directory] {
        let (_dir, mut j, path) = new_journal();
        let want = j.state().clone();
        let writes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let inner = std::mem::replace(&mut j.writer, Box::new(NoWriter));
        j.writer = Box::new(FaultWriter {
            inner,
            fault,
            writes: writes.clone(),
        });
        assert!(
            matches!(j.append(storage()), Err(Error::Io(_))),
            "{fault:?}"
        );
        assert_eq!(*j.state(), want);
        assert!(j.is_poisoned());
        assert!(matches!(j.append(storage()), Err(Error::Poisoned)));
        assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(j.close(), Err(Error::Poisoned)));
        let j = Journal::recover(&path).unwrap();
        // replay, not a lost acknowledgement, decides which intent is durable.
        let expected_seq = if matches!(fault, Fault::Short | Fault::Write) {
            1
        } else {
            2
        };
        assert_eq!(j.state().seq(), expected_seq, "{fault:?}");
    }
}

#[test]
fn bounds_reject_oversize_events_logs_and_tails_without_publication() {
    let dir = private_directory();
    let path = dir.path().join("large");
    let mut c = creation();
    c.root_disk = format!(
        "/{}",
        "x".repeat(usize::try_from(MAX_RECORD_BYTES).unwrap())
    );
    assert!(Journal::create(&path, c).is_err());
    assert!(!path.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(fold(&vec![b' '; usize::try_from(MAX_TOTAL_BYTES).unwrap() + 1]).is_err());
    let (_dir, j, path) = new_journal();
    j.close().unwrap();
    let before = fs::read(&path).unwrap();
    append_bytes(
        &path,
        &vec![b' '; usize::try_from(MAX_RECORD_BYTES).unwrap() + 1],
    );
    assert!(Journal::recover(&path).is_err());
    assert!(fs::metadata(&path).unwrap().len() > before.len() as u64);
    append_bytes(&path, b"\n");
    assert!(read_state(&path).is_err());
    assert!(Journal::recover(&path).is_err());
}

#[test]
fn ordinary_records_cannot_consume_emergency_headroom() {
    let (_dir, journal, path) = new_journal();
    let mut data = fs::read(&path).unwrap();
    let mut seq = journal.state().seq();
    journal.close().unwrap();
    let limit = usize::try_from(MAX_LOG_BYTES).unwrap();
    while data.len() < limit {
        seq += 1;
        let line = encode(&Event {
            seq,
            time_ms: 1,
            transition: failure(None),
        })
        .unwrap();
        data.extend_from_slice(&line[..line.len() - 1]);
        let padding =
            (usize::try_from(MAX_RECORD_BYTES).unwrap() - line.len()).min(limit - data.len() - 1);
        data.extend(std::iter::repeat_n(b' ', padding));
        data.push(b'\n');
    }
    fs::write(&path, &data).unwrap();
    let mut journal = Journal::recover(&path).unwrap();
    let before = journal.state().clone();
    assert!(matches!(journal.append(storage()), Err(Error::Full)));
    assert_eq!(*journal.state(), before);
    assert_eq!(fs::read(&path).unwrap(), data);
    assert!(!journal.is_poisoned());
    journal.append(failure(None)).unwrap();
    assert_eq!(journal.state().seq(), seq + 1);
}

#[test]
fn historical_go_records_are_not_automatically_adopted() {
    let dir = private_directory();
    let path = dir.path().join("go-journal");
    let bytes = b"{\"seq\":1,\"time\":\"2026-01-01T00:00:00Z\",\"type\":\"machine.create\",\"create\":{}}\n";
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(read_state(&path).is_err());
    assert!(Journal::recover(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn failure_cannot_exhaust_stop_and_stopped_reserve() {
    let (_dir, mut j, path) = new_journal();
    j.append(storage()).unwrap();
    let id = ev_protocol::machine::runtime_id(&creation().id, 1);
    let run = Run {
        generation: 1,
        id: id.clone(),
    };
    j.append(Transition::Start(Start {
        run: run.clone(),
        operation: creation().operation,
        directory: format!("/owned/run/{id}"),
        config: "e".repeat(64),
    }))
    .unwrap();
    let mut data = fs::read(&path).unwrap();
    let mut seq = j.state().seq();
    j.close().unwrap();
    let limit = append_limit(&failure(Some(run.clone())));
    while (data.len() as u64) < limit {
        seq += 1;
        let line = encode(&Event {
            seq,
            time_ms: 1,
            transition: failure(Some(run.clone())),
        })
        .unwrap();
        data.extend_from_slice(&line[..line.len() - 1]);
        let padding = (usize::try_from(MAX_RECORD_BYTES).unwrap() - line.len())
            .min(usize::try_from(limit).unwrap() - data.len() - 1);
        data.extend(std::iter::repeat_n(b' ', padding));
        data.push(b'\n');
    }
    fs::write(&path, data).unwrap();
    let mut j = Journal::recover(&path).unwrap();
    assert!(matches!(
        j.append(failure(Some(run.clone()))),
        Err(Error::Full)
    ));
    // ordinary records cannot consume any emergency space either.
    assert_eq!(append_limit(&storage()), MAX_LOG_BYTES);
    j.append(Transition::Stop(Stop {
        run: run.clone(),
        operation: "f".repeat(32),
    }))
    .unwrap();
    j.append(Transition::Stopped(Stopped {
        run,
        operation: "f".repeat(32),
        clean: true,
    }))
    .unwrap();
    assert_eq!(j.state().phase(), Some(Phase::Stopped));
}

#[test]
fn exclusive_concurrent_publication_keeps_one_locked_complete_intent() {
    let dir = private_directory();
    let path = dir.path().join("machine");
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || Journal::create(&path, creation()))
        })
        .collect();
    let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(matches!(Journal::recover(&path), Err(Error::Locked)));
    assert_eq!(read_state(&path).unwrap().creation(), Some(&creation()));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn refuses_symlinks_nonregular_public_empty_and_oversize_files() {
    for kind in [
        "symlink",
        "directory",
        "fifo",
        "public",
        "empty",
        "oversize",
    ] {
        let dir = private_directory();
        let path = dir.path().join("journal");
        match kind {
            "symlink" => std::os::unix::fs::symlink("target", &path).unwrap(),
            "directory" => fs::create_dir(&path).unwrap(),
            "fifo" => rustix::fs::mknodat(
                rustix::fs::CWD,
                &path,
                rustix::fs::FileType::Fifo,
                rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
                0,
            )
            .unwrap(),
            _ => {
                let f = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&path)
                    .unwrap();
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(if kind == "public" { 0o644 } else { 0o600 }),
                )
                .unwrap();
                if kind == "oversize" {
                    f.set_len(MAX_TOTAL_BYTES + 1).unwrap();
                }
            }
        }
        assert!(Journal::recover(&path).is_err(), "recover accepted {kind}");
        assert!(read_state(&path).is_err(), "read accepted {kind}");
        assert!(
            Journal::create(&path, creation()).is_err(),
            "create replaced {kind}"
        );
    }
}
