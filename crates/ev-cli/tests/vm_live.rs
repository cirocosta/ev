//! opt-in real-KVM journey. Creates only private task-owned VMs; never uses a model.
#![cfg(target_os = "linux")]

use ev_client::{Client, Create, Endpoint};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

struct Guest {
    child: Child,
    binary: PathBuf,
    state: PathBuf,
    log: PathBuf,
}

impl Guest {
    fn start(binary: &Path, state: &Path, cache: &Path, log: &Path) -> Self {
        let output = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)
            .unwrap();
        let child = Command::new(binary)
            .args(["vm", "up", "--state"])
            .arg(state)
            .arg("--cache")
            .arg(cache)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        Self {
            child,
            binary: binary.to_owned(),
            state: state.to_owned(),
            log: log.to_owned(),
        }
    }

    fn cli(&self, action: &str) {
        let output = Command::new(&self.binary)
            .args(["vm", action, "--state"])
            .arg(&self.state)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn client(&mut self) -> Client {
        let client = Client::new(
            Endpoint::Socket(self.state.join("client.sock")),
            "vm-live-test",
        );
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            if client.info_with_timeout(Duration::from_secs(2)).is_ok() {
                let record = ev_vm::Manager::read(&self.state).unwrap();
                let console =
                    fs::read_to_string(self.state.join(format!("vmm-{}.log", record.generation)))
                        .unwrap();
                assert!(
                    console.contains("EV_GUEST_BASH_READY"),
                    "guest did not execute its Bash runtime self-check"
                );
                return client;
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "VM startup failed: {}",
                fs::read_to_string(&self.log).unwrap()
            );
            assert!(
                Instant::now() < deadline,
                "VM startup timed out; retained log {}",
                self.log.display()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "VM did not terminate; log {}",
                self.log.display()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn graceful(&mut self) {
        self.cli("shutdown");
        assert!(
            self.wait().success(),
            "guest shutdown failed: {}",
            fs::read_to_string(&self.log).unwrap()
        );
        println!("PASS synchronized guest shutdown: {}", self.state.display());
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        // Terminate even an orphan VMM after a failed assertion, using its checked identity.
        if self.state.join("state.json").exists() {
            let _ = Command::new(&self.binary)
                .args(["vm", "stop", "--state"])
                .arg(&self.state)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        if self.child.try_wait().is_ok_and(|status| status.is_some()) {
            return;
        }
        if let Some(pid) = i32::try_from(self.child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::INT);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn session(client: &Client, marker: &str) -> String {
    let session = client
        .create(&Create {
            id: ev_client::new_input_id(),
            cwd: "/etc".into(),
            permissions: "full-access".into(),
            ..Create::default()
        })
        .unwrap();
    assert_eq!(
        client
            .file(&session.id, "alpine-release")
            .unwrap()
            .content
            .trim(),
        "3.24.2"
    );
    let mut file = client.file(&session.id, "motd").unwrap();
    file.content = marker.into();
    client.save_file(&session.id, &file).unwrap();
    session.id
}

fn persisted(client: &Client, id: &str, marker: &str) {
    assert!(
        client
            .list()
            .unwrap()
            .iter()
            .any(|session| session.id == id)
    );
    assert_eq!(client.file(id, "motd").unwrap().content, marker);
}

fn shell_runtime(client: &Client) {
    let session = client
        .create(&Create {
            id: ev_client::new_input_id(),
            cwd: "/bin".into(),
            permissions: "full-access".into(),
            ..Create::default()
        })
        .unwrap();
    assert!(
        client
            .files(&session.id, "")
            .unwrap()
            .entries
            .iter()
            .any(|file| file.name == "bash" && !file.directory),
        "guest image lacks the Bash runtime required by the native shell tool"
    );
    println!("PASS guest image includes the native Bash tool runtime");
}

fn missing_disk_is_fenced(binary: &Path, state: &Path, cache: &Path) {
    let disk = state.join("rootfs.ext4");
    let retained = state.join("rootfs-retained.ext4");
    fs::rename(&disk, &retained).unwrap();
    let result = Command::new(binary)
        .args(["vm", "up", "--state"])
        .arg(state)
        .arg("--cache")
        .arg(cache)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("private VM disk is missing"));
    assert!(
        !disk.exists(),
        "missing persistent disk was silently recreated"
    );
    fs::rename(retained, disk).unwrap();
    println!("PASS missing persistent disk is fenced, not replaced");
}

fn raw_events(client: &Client, id: &str) {
    let mut seen = false;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                client.follow_raw(id, 0, CancellationToken::new(), |event| {
                    let result = if event["seq"].as_u64().unwrap_or(0) > 0 {
                        seen = true;
                        std::ops::ControlFlow::Break(())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    };
                    std::future::ready(Ok(result))
                }),
            )
            .await
            .unwrap()
            .unwrap();
        });
    assert!(seen, "guest did not deliver a durable raw event");
    println!("PASS production raw event client through guest vsock");
}

#[test]
#[ignore = "requires KVM, EV_VM_LIVE_DIR (new), EV_VM_LIVE_CACHE, and optional EV_VM_TEST_BINARY"]
fn vm_live_journey() {
    let binary = std::env::var_os("EV_VM_TEST_BINARY")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ev")), PathBuf::from);
    let root =
        PathBuf::from(std::env::var_os("EV_VM_LIVE_DIR").expect("set a NEW evidence directory"));
    let source_cache =
        PathBuf::from(std::env::var_os("EV_VM_LIVE_CACHE").expect("set a private asset cache"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .expect("evidence directory must be new");
    println!("retaining real-KVM evidence at {}", root.display());
    let cache = root.join("cache");
    fs::DirBuilder::new().mode(0o700).create(&cache).unwrap();
    for name in ["firecracker.tgz", "vmlinux", "alpine.tar.gz"] {
        let source = source_cache.join(name);
        if source.is_file() {
            fs::copy(source, cache.join(name)).unwrap();
        }
    }
    let one = root.join("one");
    let two = root.join("two");
    let log = root.join("one.log");
    let mut first = Guest::start(&binary, &one, &cache, &log);
    let client = first.client();
    let domain = client.info().unwrap().owner_domain.unwrap();
    let id = session(&client, "vm-live-one\n");
    raw_events(&client, &id);
    shell_runtime(&client);
    let mut second = Guest::start(&binary, &two, &cache, &root.join("two.log"));
    let other = second.client();
    assert_ne!(
        domain.server_id,
        other.info().unwrap().owner_domain.unwrap().server_id
    );
    let other_id = session(&other, "vm-live-two\n");
    persisted(&client, &id, "vm-live-one\n");
    persisted(&other, &other_id, "vm-live-two\n");
    println!("PASS two live guests have independent identities and writes");
    // Only this suite's cache is moved; never mutate the caller's cache.
    fs::rename(&cache, root.join("cache-retained")).unwrap();
    second.graceful();
    first.graceful();

    let mut first = Guest::start(&binary, &one, &cache, &log);
    let client = first.client();
    assert_eq!(client.info().unwrap().owner_domain, Some(domain.clone()));
    persisted(&client, &id, "vm-live-one\n");
    println!("PASS identity, session journal and guest file survive graceful restart");
    assert!(
        !cache.exists(),
        "restart unexpectedly recreated an evicted cache"
    );
    println!("PASS persistent VM restarts without its source image cache");
    first.cli("stop");
    assert!(!first.wait().success());
    let mut first = Guest::start(&binary, &one, &cache, &log);
    let client = first.client();
    assert_eq!(client.info().unwrap().owner_domain, Some(domain.clone()));
    persisted(&client, &id, "vm-live-one\n");
    println!("PASS restart after forced VMM termination");

    first.child.kill().unwrap();
    first.child.wait().unwrap();
    let refused = Command::new(&binary)
        .args(["vm", "up", "--state"])
        .arg(&one)
        .arg("--cache")
        .arg(&cache)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unresolved"));
    first.cli("stop");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match ev_vm::Manager::open(&one).and_then(|manager| manager.recover()) {
            Ok(record) => {
                assert_eq!(record.phase, ev_vm::Phase::Recovered);
                break;
            }
            Err(error)
                if error.to_string().contains("still alive") && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("orphan recovery failed: {error}"),
        }
    }
    println!("PASS supervisor crash fences reuse and explicit orphan recovery succeeds");
    let mut first = Guest::start(&binary, &one, &cache, &log);
    let client = first.client();
    assert_eq!(client.info().unwrap().owner_domain, Some(domain));
    persisted(&client, &id, "vm-live-one\n");
    first.graceful();
    assert_eq!(ev_vm::Manager::read(&one).unwrap().exit_code, Some(0));
    missing_disk_is_fenced(&binary, &one, &cache);
    // keep journals, private disks and all console/supervisor logs for inspection.
    File::create(root.join("passed")).unwrap();
}
