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

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "requires systemd, bubblewrap, KVM and an offline image serving vsock port 8000"]
fn pool_launches_a_sandboxed_firecracker_guest() {
    use ev_vm::pool::Pool;
    use std::io::{Read as _, Write as _};
    use std::num::NonZeroUsize;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    let config_path =
        PathBuf::from(std::env::var_os("EV_VM_SMOKE_CONFIG").expect("set EV_VM_SMOKE_CONFIG"));
    let config: ev_vm::Config =
        serde_json::from_reader(fs::File::open(config_path).unwrap()).unwrap();
    let scratch = tempfile::Builder::new()
        .prefix("ev-kvm-")
        .tempdir()
        .unwrap();
    let pool = Pool::open(&scratch.path().join("pool"), NonZeroUsize::MIN).unwrap();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(90);
    let launch = pool.launch_vm(&config, 2 << 30, &|| Instant::now() >= deadline);
    let owned = pool.generations().unwrap();
    let result = launch.and_then(|generation| {
        println!("launch submitted in {:?}", start.elapsed());
        let socket = pool.vsock_path(&generation);
        loop {
            let attempt = (|| -> ev_vm::Result<()> {
                let mut stream = UnixStream::connect(&socket)?;
                stream.set_read_timeout(Some(Duration::from_millis(300)))?;
                stream.set_write_timeout(Some(Duration::from_millis(300)))?;
                stream.write_all(b"CONNECT 8000\n")?;
                let mut reply = [0; 3];
                stream.read_exact(&mut reply)?;
                if &reply != b"OK " {
                    return Err("unexpected Firecracker vsock reply".into());
                }
                Ok(())
            })();
            match attempt {
                Ok(()) => break Ok(()),
                Err(error) if Instant::now() >= deadline => break Err(error),
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
    });
    let ready = start.elapsed();
    for generation in owned {
        pool.reap(&generation).unwrap();
    }
    result.unwrap();
    println!("guest vsock ready in {ready:?}");
    assert_eq!(pool.generations().unwrap(), []);
}
