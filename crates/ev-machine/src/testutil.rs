use crate::{Error, fsutil};
use ev_protocol::machine::{Create, Event, State, Storage, Transition};
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) fn fixture() -> &'static Path {
    static FIXTURE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &FIXTURE
        .get_or_init(|| {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("firecracker");
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/firecracker.rs");
            let result = std::process::Command::new("rustc")
                .args(["--edition=2024", "-o"])
                .arg(&path)
                .arg(source)
                .status()
                .unwrap();
            assert!(result.success(), "Rust fixture compilation failed");
            (directory, path)
        })
        .1
}
pub(crate) fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("ev-pr410-test-")
        .tempdir_in("/tmp")
        .unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}
pub(crate) fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
pub(crate) fn apply(state: &State, transition: Transition) -> State {
    state
        .apply(&Event {
            seq: state.seq() + 1,
            time_ms: 1,
            transition,
        })
        .unwrap()
}
pub(crate) fn creation(root: &Path, data: &Path) -> Create {
    Create {
        operation: "1".repeat(32),
        id: "2".repeat(32),
        store_id: "3".repeat(32),
        name: "fixture".into(),
        image: "a".repeat(64),
        root_disk: root.to_str().unwrap().into(),
        data_disk: data.to_str().unwrap().into(),
        cpus: 1,
        memory_mib: 128,
        build: "fixture-v1".into(),
        api: 1,
    }
}
pub(crate) fn storage(c: &Create) -> Storage {
    Storage {
        machine: c.id.clone(),
        operation: c.operation.clone(),
        root: fsutil::identity(&File::open(&c.root_disk).unwrap()).unwrap(),
        data: fsutil::identity(&File::open(&c.data_disk).unwrap()).unwrap(),
    }
}
pub(crate) fn prepared(c: Create) -> State {
    let storage = storage(&c);
    let state = apply(&State::default(), Transition::Create(c));
    apply(&state, Transition::Storage(storage))
}
pub(crate) fn io_error(message: &'static str) -> Error {
    Error::Io(std::io::Error::other(message))
}
