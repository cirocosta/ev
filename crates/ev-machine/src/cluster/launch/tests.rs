use super::super::image::Content;
use super::*;
use crate::testutil as t;
use ev_protocol::machine::{Storage, Transition};
use std::fs;
use std::os::unix::fs::PermissionsExt;

pub(crate) struct Fixture {
    pub launch: Arc<Launch>,
    pub state: State,
    pub root: tempfile::TempDir,
    pub _runtime: tempfile::TempDir,
}
impl Fixture {
    pub fn new() -> Self {
        let root = t::private_dir();
        let runtime = t::private_dir();
        let machine = "2".repeat(32);
        for path in [
            root.path().join("images"),
            root.path().join("assets"),
            root.path().join("machines"),
            root.path().join(format!("machines/{machine}")),
            root.path().join(format!("machines/{machine}/logs")),
            runtime.path().join("machines"),
        ] {
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let vmm = fs::read(t::fixture()).unwrap();
        let recipe = Recipe {
            schema: 1,
            platform: "linux/amd64".into(),
            boot_api: 1,
            vmm_version: crate::runtime::VERSION.into(),
            vmm: Content::of_bytes(&vmm),
            kernel: Content::of_bytes(b"kernel"),
            root: Content::of_bytes(b"root image"),
            guest_build: "fixture-v1".into(),
            guest_api: 1,
        };
        for (content, bytes) in [
            (&recipe.vmm, vmm.as_slice()),
            (&recipe.kernel, b"kernel".as_slice()),
            (&recipe.root, b"root image".as_slice()),
        ] {
            let path = root.path().join("assets").join(&content.sha256);
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
        }
        let id = Recipes::open(&root.path().join("images"))
            .unwrap()
            .publish(&recipe)
            .unwrap();
        let launch = Arc::new(Launch::open(root.path(), runtime.path(), &machine).unwrap());
        let (a, b) = launch.disk_paths();
        t::write(&a, b"dirty retained root");
        t::write(&b, b"dirty retained data");
        let mut create = t::creation(&a, &b);
        create.image = id;
        let state = t::prepared(create);
        Self {
            launch,
            state,
            root,
            _runtime: runtime,
        }
    }
    pub async fn starting(&self) -> State {
        let start = self
            .launch
            .prepare(self.state.clone(), "4".repeat(32), CancellationToken::new())
            .await
            .unwrap();
        t::apply(&self.state, Transition::Start(start))
    }
}
async fn verify_stopped_within(
    launch: &Launch,
    state: &State,
    timeout: std::time::Duration,
) -> Result<(), Error> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match launch.verify_stopped(state, &CancellationToken::new()) {
            Err(Error::Runtime(crate::runtime::Error::DiskBusy))
                if std::time::Instant::now() < deadline =>
            {
                // another test's fork can retain CLOEXEC descriptions until
                // exec. Only the test oracle waits; production never unlocks.
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            result => return result,
        }
    }
}

#[tokio::test]
async fn stopped_verification_waits_for_inherited_descriptions_but_bounds_leaks() {
    use command_fds::{CommandFdExt, FdMapping};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let f = Fixture::new();
    let root = fsutil::open(
        Path::new(&f.state.creation().unwrap().root_disk),
        OFlags::RDWR,
    )
    .unwrap();
    check_disk(&root, None).unwrap();
    assert!(
        rustix::io::fcntl_getfd(&root)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
    let mut command = Command::new("sh");
    command
        .args(["-c", "read -r release"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .fd_mappings(vec![FdMapping {
            parent_fd: root.try_clone().unwrap().into(),
            child_fd: 3,
        }])
        .unwrap();
    let mut child = Child(command.spawn().unwrap());
    drop(command);
    drop(root);
    // a deliberately inherited copy gives deterministic evidence for the same
    // lifetime that a concurrent fork briefly creates before exec closes it.
    assert!(matches!(
        f.launch.verify_stopped(&f.state, &CancellationToken::new()),
        Err(Error::Runtime(crate::runtime::Error::DiskBusy))
    ));
    let mut release = child.0.stdin.take().unwrap();
    let releaser = std::thread::spawn(move || {
        use std::io::Write;
        std::thread::sleep(Duration::from_millis(30));
        release.write_all(b"release\n").unwrap();
    });
    let result = verify_stopped_within(&f.launch, &f.state, Duration::from_secs(2)).await;
    releaser.join().unwrap();
    assert!(child.0.wait().unwrap().success());
    result.unwrap();

    let held = fsutil::open(
        Path::new(&f.state.creation().unwrap().root_disk),
        OFlags::RDWR,
    )
    .unwrap();
    // the verifier's own descriptions can also survive in a concurrent fork.
    // acquire this exact handle, not a probe whose success would leave a race.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match check_disk(&held, None) {
            Err(crate::runtime::Error::DiskBusy) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            result => {
                result.unwrap();
                break;
            }
        }
    }
    let start = Instant::now();
    assert!(matches!(
        verify_stopped_within(&f.launch, &f.state, Duration::from_millis(30)).await,
        Err(Error::Runtime(crate::runtime::Error::DiskBusy))
    ));
    assert!(start.elapsed() >= Duration::from_millis(30));
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "persistent lock was not bounded"
    );
}

#[tokio::test]
async fn prepared_launch_retains_dirty_disks_and_stops_without_cache() {
    let f = Fixture::new();
    let state = f.starting().await;
    let runtime = f
        .launch
        .start(state.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert!(
        f.launch
            .verify_stopped(&state, &CancellationToken::new())
            .is_err()
    );
    runtime.close().await.unwrap();
    fs::remove_dir_all(f.root.path().join("assets")).unwrap();
    verify_stopped_within(&f.launch, &state, std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(
        fs::read(&state.creation().unwrap().data_disk).unwrap(),
        b"dirty retained data"
    );
    let log = f
        .launch
        .logs
        .path
        .join(format!("{}.log", state.start().unwrap().run.id));
    assert_eq!(
        fs::metadata(log).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
#[tokio::test]
async fn missing_replaced_hardlinked_busy_storage_never_recreated() {
    for kind in [
        "missing",
        "replaced",
        "hardlink",
        "busy",
        "symlink",
        "directory",
    ] {
        let f = Fixture::new();
        let path = Path::new(&f.state.creation().unwrap().data_disk);
        let mut held = None;
        match kind {
            "missing" => fs::remove_file(path).unwrap(),
            "replaced" => {
                fs::rename(path, path.with_extension("retained")).unwrap();
                t::write(path, b"dirty retained data");
            }
            "hardlink" => fs::hard_link(path, path.with_extension("alias")).unwrap(),
            "busy" => {
                let file = fsutil::open(path, OFlags::RDWR).unwrap();
                check_disk(&file, None).unwrap();
                held = Some(file);
            }
            "symlink" => {
                fs::remove_file(path).unwrap();
                std::os::unix::fs::symlink(&f.state.creation().unwrap().root_disk, path).unwrap();
            }
            _ => {
                fs::rename(
                    &f.launch.disks.path,
                    f.launch.disks.path.with_extension("retained"),
                )
                .unwrap();
                fs::create_dir(&f.launch.disks.path).unwrap();
            }
        }
        assert!(
            f.launch
                .prepare(f.state.clone(), "4".repeat(32), CancellationToken::new())
                .await
                .is_err(),
            "accepted {kind}"
        );
        if kind == "missing" {
            assert!(!path.exists());
        }
        drop(held);
    }
}
#[tokio::test]
async fn recorded_configuration_cannot_be_substituted() {
    let f = Fixture::new();
    let state = f.starting().await;
    for kind in ["config", "directory", "resources", "build", "storage"] {
        let mut create = f.state.creation().unwrap().clone();
        let mut storage = f.state.storage().unwrap().clone();
        let mut start = state.start().unwrap().clone();
        match kind {
            "config" => start.config = "f".repeat(64),
            "directory" => start.directory = format!("/tmp/{}", start.run.id),
            "resources" => create.cpus += 1,
            "build" => create.build = "another build".into(),
            _ => storage.data.inode += 1,
        }
        let s = t::apply(
            &t::apply(
                &t::apply(&State::default(), Transition::Create(create)),
                Transition::Storage(storage),
            ),
            Transition::Start(start),
        );
        assert!(
            f.launch.start(s, CancellationToken::new()).await.is_err(),
            "accepted {kind}"
        );
    }
    assert!(!Path::new(&state.start().unwrap().directory).exists());
}
#[test]
fn opening_does_not_materialize_missing_trees() {
    let state = t::private_dir();
    let runtime = t::private_dir();
    assert!(Launch::open(state.path(), runtime.path(), &"2".repeat(32)).is_err());
    assert_eq!(fs::read_dir(state.path()).unwrap().count(), 0);
}
#[tokio::test]
async fn start_rechecks_replaced_directories_and_private_permissions() {
    for kind in ["replacement", "symlink", "permissions"] {
        let f = Fixture::new();
        let state = f.starting().await;
        let original = &f.launch.disks.path;
        if kind == "permissions" {
            fs::set_permissions(original, fs::Permissions::from_mode(0o755)).unwrap();
        } else {
            let retained = original.with_extension("retained");
            fs::rename(original, &retained).unwrap();
            if kind == "replacement" {
                fs::create_dir(original).unwrap();
                fs::set_permissions(original, fs::Permissions::from_mode(0o700)).unwrap();
            } else {
                std::os::unix::fs::symlink(retained, original).unwrap();
            }
        }
        assert!(
            f.launch
                .start(state, CancellationToken::new())
                .await
                .is_err()
        );
        assert!(
            f.launch
                .verify_stopped(&f.state, &CancellationToken::new())
                .is_err()
        );
    }
}
#[test]
fn config_digest_includes_recorded_storage() {
    let f = Fixture::new();
    let run = Run {
        generation: 1,
        id: runtime_id(&f.launch.machine, 1),
    };
    let hash = f.launch.config_hash(&f.state, &run).unwrap();
    let mut storage = f.state.storage().unwrap().clone();
    storage.data.size += 1;
    let state = t::apply(
        &t::apply(
            &State::default(),
            Transition::Create(f.state.creation().unwrap().clone()),
        ),
        Transition::Storage(Storage { ..storage }),
    );
    assert_ne!(f.launch.config_hash(&state, &run).unwrap(), hash);
    assert_ne!(
        f.launch
            .config_hash(
                &f.state,
                &Run {
                    generation: 2,
                    id: runtime_id(&f.launch.machine, 2)
                }
            )
            .unwrap(),
        hash
    );
}
