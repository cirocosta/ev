use ev_machine::runtime::Config;
use ev_protocol::machine::FileIdentity;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub struct Inputs {
    pub vmm: PathBuf,
    pub kernel: PathBuf,
    pub root: PathBuf,
}
pub fn inputs() -> Inputs {
    let assets = PathBuf::from(
        std::env::var_os("EV_MICROVM_ASSETS").expect("explicit EV_MICROVM_ASSETS required"),
    );
    let root = PathBuf::from(
        std::env::var_os("EV_MICROVM_ROOTFS").expect("explicit EV_MICROVM_ROOTFS required"),
    );
    assert!(Path::new("/dev/kvm").exists());
    for (name, want) in [
        (
            "firecracker.tgz",
            "06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558",
        ),
        (
            "release-v1.17.0-x86_64/firecracker-v1.17.0-x86_64",
            "99ad0f5cd0514a88aad0e9ae8cfdb3cc3b4ab9d190e1194602406c786b5de7a5",
        ),
        (
            "vmlinux",
            "946e164b5a50675341a5d0a6ac2b516711806267ed0c73e17c6289c97aad81ea",
        ),
    ] {
        let mut file = File::open(assets.join(name)).unwrap();
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 65536];
        loop {
            let n = file.read(&mut buffer).unwrap();
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        assert_eq!(
            format!("{:x}", hash.finalize()),
            want,
            "unverified live input {name}"
        );
    }
    Inputs {
        vmm: assets.join("release-v1.17.0-x86_64/firecracker-v1.17.0-x86_64"),
        kernel: assets.join("vmlinux"),
        root,
    }
}
pub fn private() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("ev-pr410-live-")
        .tempdir_in("/tmp")
        .unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}
pub fn identity(path: &Path) -> FileIdentity {
    file_identity(&File::open(path).unwrap())
}
pub fn config(input: &Inputs, dir: &Path, id: &str) -> Config {
    fs::copy(&input.root, dir.join("root.ext4")).unwrap();
    fs::set_permissions(dir.join("root.ext4"), fs::Permissions::from_mode(0o600)).unwrap();
    let data = File::create(dir.join("data.ext4")).unwrap();
    data.set_len(64 << 20).unwrap();
    fs::set_permissions(dir.join("data.ext4"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        Command::new("mkfs.ext4")
            .args(["-q", "-F", "-O", "^metadata_csum_seed,^orphan_file"])
            .arg(dir.join("data.ext4"))
            .status()
            .unwrap()
            .success()
    );
    retained_config(input, dir, id)
}
pub fn retained_config(input: &Inputs, dir: &Path, id: &str) -> Config {
    Config {
        id: id.repeat(32),
        executable: input.vmm.clone(),
        kernel: input.kernel.clone(),
        root_disk: dir.join("root.ext4"),
        data_disk: dir.join("data.ext4"),
        directory: dir.join("run"),
        cpus: 1,
        memory_mib: 128,
        log: Some(
            File::options()
                .create(true)
                .append(true)
                .open(dir.join("log"))
                .unwrap(),
        ),
    }
}
pub async fn ready(dir: &Path, count: u64) {
    ready_log(&dir.join("log"), count).await;
}
pub async fn ready_log(log: &Path, count: u64) {
    ready_log_with_timeout(log, count, Duration::from_secs(20)).await;
}
pub async fn ready_log_with_timeout(log: &Path, count: u64, timeout: Duration) {
    tokio::time::timeout(timeout, async {
        loop {
            let text = fs::read_to_string(log).unwrap_or_default();
            if text.contains(&format!("EV_MICROVM_READY {count}"))
                && text.contains("EV_MICROVM_WRITE")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "guest did not reach synthetic readiness: {}",
            fs::read_to_string(log).unwrap_or_default()
        )
    });
}

pub fn file_identity(file: &File) -> FileIdentity {
    let m = file.metadata().unwrap();
    FileIdentity {
        device: m.dev(),
        inode: m.ino(),
        size: m.len(),
    }
}
