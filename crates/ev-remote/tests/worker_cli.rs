//! Installed-bundle verification runs without Go or executing foreign workers.
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;

#[test]
fn verification_checks_every_bound_worker_and_its_executable_mode() {
    let temporary = tempfile::tempdir().unwrap();
    let source = temporary.path().join("worker");
    fs::write(&source, b"fixture bytes, never executed").unwrap();
    let artifacts = ["linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64"]
        .map(|target| (target.to_owned(), source.clone()))
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let bin = temporary.path().join("bin with spaces");
    let id = ev_remote::bundle::publish(&bin, &artifacts).unwrap();
    let verify = || {
        Command::new(env!("CARGO_BIN_EXE_ev-worker-bundle"))
            .arg("--verify")
            .arg(&bin)
            .arg(&id)
            .output()
            .unwrap()
    };
    let result = verify();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        format!("verified bundle {id}\n")
    );
    let worker = bin.join("ev-workers").join(&id).join("darwin-arm64/ev");
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o444)).unwrap();
    let result = verify();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("not an executable regular file"));
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(worker, b"changed").unwrap();
    let result = verify();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("worker digest mismatch"));
}
