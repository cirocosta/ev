//! Installed-bundle verification runs without executing foreign workers.
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;

fn fixture(target: &str) -> Vec<u8> {
    if target.starts_with("linux-") {
        let mut bytes = vec![0_u8; 120];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&2_u16.to_le_bytes());
        let machine = if target.ends_with("amd64") {
            62_u16
        } else {
            183
        };
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes[20..24].copy_from_slice(&1_u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&0x0040_0078_u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&64_u64.to_le_bytes());
        bytes[52..54].copy_from_slice(&64_u16.to_le_bytes());
        bytes[54..56].copy_from_slice(&56_u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&1_u16.to_le_bytes());
        bytes[64..68].copy_from_slice(&1_u32.to_le_bytes());
        bytes
    } else {
        let mut bytes = vec![0_u8; 56];
        bytes[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
        let cpu = if target.ends_with("amd64") {
            0x0100_0007_u32
        } else {
            0x0100_000c
        };
        bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
        bytes[12..16].copy_from_slice(&2_u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&1_u32.to_le_bytes());
        bytes[20..24].copy_from_slice(&24_u32.to_le_bytes());
        bytes[32..36].copy_from_slice(&0x32_u32.to_le_bytes());
        bytes[36..40].copy_from_slice(&24_u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&1_u32.to_le_bytes());
        bytes[44..48].copy_from_slice(&(13_u32 << 16).to_le_bytes());
        bytes
    }
}

#[test]
fn verification_checks_every_bound_worker_and_its_executable_mode() {
    let temporary = tempfile::tempdir().unwrap();
    let artifacts = ["linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64"]
        .map(|target| {
            let path = temporary.path().join(target);
            fs::write(&path, fixture(target)).unwrap();
            (target.to_owned(), path)
        })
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

#[test]
fn publisher_rejects_a_native_executable_labeled_as_a_foreign_worker() {
    let temporary = tempfile::tempdir().unwrap();
    let worker = temporary.path().join("worker");
    fs::write(&worker, fixture("linux-amd64")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ev-worker-bundle"))
        .arg(temporary.path().join("bin"))
        .arg(format!("linux-arm64={}", worker.display()))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("architecture does not match"));
    assert!(!temporary.path().join("bin").exists());
}
