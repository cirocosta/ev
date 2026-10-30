//! explicit real-KVM lane, separate from process fixture tests.
#![cfg(target_os = "linux")]

use std::fs;
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires accessible KVM and EV_VM_SMOKE_CONFIG pointing to pinned boot assets"]
fn firecracker_boots_and_exits_a_supplied_guest() {
    let path = std::env::var_os("EV_VM_SMOKE_CONFIG")
        .expect("set EV_VM_SMOKE_CONFIG to an absolute configuration path");
    let config: ev_vm::Config = serde_json::from_reader(fs::File::open(path).unwrap()).unwrap();
    let root = std::path::PathBuf::from(
        std::env::var_os("EV_VM_SMOKE_STATE")
            .expect("set EV_VM_SMOKE_STATE to a new private state directory"),
    );
    assert!(
        !root.exists(),
        "smoke state must be new; evidence is retained"
    );
    println!("retaining smoke evidence at {}", root.display());
    let manager = ev_vm::Manager::open(&root).unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    let record = manager
        .run(&config, &|| Instant::now() >= deadline)
        .unwrap();
    let log = fs::read_to_string(root.join(format!("vmm-{}.log", record.generation))).unwrap();
    println!("{log}");
    assert_eq!(record.phase, ev_vm::Phase::Exited);
    assert_eq!(record.exit_code, Some(0), "VMM failed or timed out");
    assert!(
        log.contains("EV_VM_SMOKE_READY"),
        "guest did not report its smoke marker"
    );
    assert_eq!(ev_vm::Manager::read(&root).unwrap().exit_code, Some(0));
}
