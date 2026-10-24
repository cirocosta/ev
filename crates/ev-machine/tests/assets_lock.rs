#![cfg(target_os = "linux")]

use ev_machine::cluster::{Assets, image::Content};
use rustix::fs::{FlockOperation, flock};
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::process::{Child, Command};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct Children(Vec<Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[tokio::test]
async fn import_singleflight_is_cross_process_and_never_replaces() {
    let bytes = b"exact cross-process asset";
    let content = Content::of_bytes(bytes);
    if let Some(path) = std::env::var_os("EV_ASSET_LOCK_CHILD") {
        let path = std::path::PathBuf::from(path);
        let cache = Assets::open(&path).unwrap();
        let source = File::open(path.join("input")).unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            cache.import(&content, &source, &CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.path().join("input"), bytes).unwrap();
    let lock = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.path().join(format!(".lock-{}", content.sha256)))
        .unwrap();
    flock(&lock, FlockOperation::NonBlockingLockExclusive).unwrap();
    let mut children = Children(Vec::new());
    for _ in 0..4 {
        children.0.push(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "import_singleflight_is_cross_process_and_never_replaces",
                    "--nocapture",
                ])
                .env("EV_ASSET_LOCK_CHILD", dir.path())
                .spawn()
                .unwrap(),
        );
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!dir.path().join(&content.sha256).exists());
    for child in &mut children.0 {
        assert!(child.try_wait().unwrap().is_none());
    }
    drop(lock);
    for child in &mut children.0 {
        assert!(child.wait().unwrap().success());
    }
    let before = fs::metadata(dir.path().join(&content.sha256))
        .unwrap()
        .ino();
    let cache = Assets::open(dir.path()).unwrap();
    cache
        .import(
            &content,
            &File::open(dir.path().join("input")).unwrap(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(dir.path().join(&content.sha256))
            .unwrap()
            .ino(),
        before
    );
    assert!(!fs::read_dir(dir.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".asset-")
    }));
}
