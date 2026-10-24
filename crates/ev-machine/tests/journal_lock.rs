//! Kept in a separate test process: fork temporarily inherits even CLOEXEC fds
//! until exec, and must not transiently retain parallel unit tests' writer locks.
#![cfg(unix)]

use ev_machine::{Error, cluster::journal::Journal};
use ev_protocol::machine::Create;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn writer_lock_is_enforced_across_processes() {
    const KEY: &str = "EV_MACHINE_JOURNAL_LOCK_FIXTURE";
    const WANT: &str = "EV_MACHINE_JOURNAL_LOCK_WANT";
    if let Some(path) = std::env::var_os(KEY) {
        let result = Journal::recover(Path::new(&path));
        if std::env::var(WANT).unwrap() == "locked" {
            assert!(matches!(result, Err(Error::Locked)));
        } else {
            result.unwrap().close().unwrap();
        }
        return;
    }
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = dir.path().join("machine");
    let creation = Create {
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
    };
    let journal = Journal::create(&path, creation).unwrap();
    let check = |want| {
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "writer_lock_is_enforced_across_processes",
                    "--nocapture"
                ])
                .env(KEY, &path)
                .env(WANT, want)
                .status()
                .unwrap()
                .success()
        );
    };
    check("locked");
    journal.close().unwrap();
    check("unlocked");
}
