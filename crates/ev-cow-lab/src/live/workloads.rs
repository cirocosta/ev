use super::backend::{Api, Lab, Mounted, Result, assert_file, command, git, require, sync_tree};
use containerd_client::{
    services::v1::{self as v, snapshots::Kind},
    tonic::Code,
};
use ev_cow_lab::{evidence, sample, sample_count};
use ev_store::project::{Definition, Provisioner, WorkspaceIntent, recipe_key};
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

struct Source {
    provisioner: Provisioner,
    intent: WorkspaceIntent,
    commit: String,
}
impl Source {
    async fn new(lab: &Lab, name: &str, entries: usize, archive: Option<&Path>) -> Result<Self> {
        let source = lab.root.join(format!("source-{name}"));
        fs::create_dir(&source)?;
        if let Some(archive) = archive {
            command(
                Command::new("tar")
                    .arg("-xf")
                    .arg(archive)
                    .arg("-C")
                    .arg(&source),
                120,
            )
            .await?;
        } else {
            fs::write(source.join("file"), "original")?;
            for i in 0..entries {
                fs::write(source.join(format!("entry-{i:05}")), format!("entry {i}\n"))?;
            }
        }
        git(&source, &["init", "-b", "main"]).await?;
        git(&source, &["add", "."]).await?;
        git(&source, &["commit", "-m", "fixture source"]).await?;
        let provisioner = Provisioner::new(lab.root.join(format!("managed-{name}")))?;
        let intent = provisioner.intent(
            &"a".repeat(32),
            "fixture",
            &Definition {
                repository: source.to_string_lossy().into(),
                base_branch: "main".into(),
            },
            &"b".repeat(64),
            None,
        )?;
        let start = Instant::now();
        let commit = provisioner
            .select(&intent, &CancellationToken::new())
            .await?;
        sample(&format!("{name}/source_acquisition"), 0, start);
        Ok(Self {
            provisioner,
            intent,
            commit,
        })
    }
    fn request(&self, index: usize) -> Result<WorkspaceIntent> {
        let mut intent = self.intent.clone();
        intent.id = format!("{index:032x}");
        intent.branch = format!("ev/task/{}", intent.id);
        intent.path = self.provisioner.path(&intent.id)?.to_string_lossy().into();
        Ok(intent)
    }
    async fn directory(&self, intent: &WorkspaceIntent) -> Result<()> {
        self.provisioner
            .checkout(
                intent,
                &self.commit,
                &recipe_key(intent, &self.commit),
                &CancellationToken::new(),
            )
            .await?;
        Ok(())
    }
    async fn base(&self, lab: &Lab, key: &str) -> Result<()> {
        self.directory(&self.intent).await?;
        lab.api.prepare("staging", "").await?;
        let mut mounted = lab.mounted("staging").await?;
        // the production provisioner publishes into its owned root. Copy that independent
        // materialization, never a worktree/alternates or hardlinks, into the source base.
        command(
            Command::new("cp")
                .args(["-a", "--reflink=never"])
                .arg(format!("{}/.", self.intent.path))
                .arg(&mounted.path),
            120,
        )
        .await?;
        fs::write(mounted.path.join(".git/HEAD"), format!("{}\n", self.commit))?;
        git(
            &mounted.path,
            &[
                "update-ref",
                "-d",
                &format!("refs/heads/{}", self.intent.branch),
            ],
        )
        .await?;
        fs::remove_file(mounted.path.join(".git/ev-owner.json"))?;
        if mounted.path.join(".git/logs").exists() {
            fs::remove_dir_all(mounted.path.join(".git/logs"))?;
        }
        independent(&mounted.path)?;
        sync_tree(&mounted.path)?;
        mounted.close()?;
        lab.api.commit(key, "staging").await?;
        lab.api.stat(key, Kind::Committed, "").await
    }
}
fn independent(path: &Path) -> Result<()> {
    require(
        fs::symlink_metadata(path.join(".git"))?.is_dir(),
        "Git admin is not a private directory",
    )?;
    for part in [
        "commondir",
        "gitdir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        require(
            !path.join(".git").join(part).try_exists()?,
            "shared Git administration",
        )?;
    }
    Ok(())
}
async fn configure(path: &Path, intent: &WorkspaceIntent, commit: &str) -> Result<()> {
    git(
        path,
        &[
            "update-ref",
            &format!("refs/heads/{}", intent.branch),
            commit,
        ],
    )
    .await?;
    git(
        path,
        &[
            "symbolic-ref",
            "HEAD",
            &format!("refs/heads/{}", intent.branch),
        ],
    )
    .await?;
    fs::write(
        path.join(".git/ev-owner.json"),
        serde_json::to_vec(
            &json!({"kind":"workspace","id":intent.id,"request":intent.request_hash,"endpoint":intent.endpoint,"commit":commit,"recipe":recipe_key(intent,commit)}),
        )?,
    )?;
    // only modified metadata and ancestor directories; no inherited tree traversal.
    for name in [
        "HEAD".to_owned(),
        "ev-owner.json".into(),
        format!("refs/heads/{}", intent.branch),
        format!("logs/refs/heads/{}", intent.branch),
        "logs/HEAD".into(),
    ] {
        let mut part = path.join(".git").join(name);
        while part.starts_with(path.join(".git")) {
            if part.exists() {
                File::open(&part)?.sync_all()?;
            }
            if !part.pop() {
                break;
            }
        }
    }
    File::open(path)?.sync_all()?;
    Ok(())
}
async fn child(
    api: &Api,
    root: &Path,
    key: &str,
    base: &str,
    intent: &WorkspaceIntent,
    commit: &str,
) -> Result<()> {
    api.prepare(key, base).await?;
    let path = tempfile::Builder::new()
        .prefix("child-")
        .tempdir_in(root)?
        .keep();
    let mut mounted = Mounted {
        path,
        active: false,
    };
    mounted.attach(&api.mounts(key).await?)?;
    configure(&mounted.path, intent, commit).await?;
    mounted.close()
}
async fn parity(path: &Path, intent: &WorkspaceIntent) -> Result<()> {
    for args in [
        &["show-ref"][..],
        &["symbolic-ref", "HEAD"],
        &["ls-files", "--stage"],
    ] {
        require(
            git(path, args).await? == git(Path::new(&intent.path), args).await?,
            "directory/COW Git state differs",
        )?;
    }
    let owner: serde_json::Value =
        serde_json::from_slice(&fs::read(path.join(".git/ev-owner.json"))?)?;
    require(owner["id"] == intent.id, "child owner binding differs")?;
    independent(path)
}

pub async fn fundamentals(lab: &mut Lab) -> Result<()> {
    let source = Source::new(lab, "git", 0, None).await?;
    source.base(lab, "git-base").await?;
    lab.api.prepare("first", "git-base").await?;
    lab.api.prepare("sibling", "git-base").await?;
    lab.api.stat("first", Kind::Active, "git-base").await?;
    let mut first = lab.mounted("first").await?;
    let mut sibling = lab.mounted("sibling").await?;
    git(&first.path, &["checkout", "-b", "private-branch"]).await?;
    fs::write(first.path.join("file"), "committed")?;
    git(&first.path, &["add", "file"]).await?;
    git(&first.path, &["commit", "-m", "private commit"]).await?;
    let head = git(&first.path, &["rev-parse", "HEAD"]).await?;
    git(&first.path, &["repack", "-ad"]).await?;
    fs::write(first.path.join("file"), "staged")?;
    git(&first.path, &["add", "file"]).await?;
    fs::write(first.path.join("file"), "dirty")?;
    fs::write(first.path.join("untracked"), "retained")?;
    sync_tree(&first.path)?;
    first.close()?;
    first.attach(&lab.api.mounts("first").await?)?;
    assert_file(&first.path, "file", "dirty")?;
    assert_file(&first.path, "untracked", "retained")?;
    require(
        git(&first.path, &["rev-parse", "HEAD"]).await? == head
            && git(&first.path, &["symbolic-ref", "--short", "HEAD"]).await? == "private-branch"
            && git(&first.path, &["show", ":file"]).await? == "staged",
        "dirty resume reset Git state",
    )?;
    assert_file(&sibling.path, "file", "original")?;
    require(
        !sibling.path.join("untracked").exists(),
        "private file leaked",
    )?;
    require(
        git(&sibling.path, &["rev-parse", "HEAD"]).await? == source.commit,
        "private history leaked",
    )?;
    independent(&first.path)?;
    independent(&sibling.path)?;
    first.close()?;
    sibling.close()?;
    lab.api.view("base-view", "git-base").await?;
    lab.api.stat("base-view", Kind::View, "git-base").await?;
    let mut view = lab.mounted("base-view").await?;
    assert_file(&view.path, "file", "original")?;
    require(
        fs::write(view.path.join("file"), "forbidden").is_err(),
        "base view writable",
    )?;
    view.close()?;
    lab.seed("lease-base").await?;
    lab.api.lease("cache").await?;
    lab.api.protect("cache", "lease-base").await?;
    lab.api.drop_lease("experiment").await?;
    lab.api.stat("lease-base", Kind::Committed, "").await?;
    lab.api.lease("workspace").await?;
    lab.api.lease = "workspace".into();
    lab.api.prepare("workspace", "lease-base").await?;
    lab.api.attached("workspace", "workspace").await?;
    lab.api.drop_lease("cache").await?;
    lab.api.stat("lease-base", Kind::Committed, "").await?;
    lab.api
        .stat("workspace", Kind::Active, "lease-base")
        .await?;
    let removed = lab
        .api
        .client
        .snapshots()
        .remove(lab.api.req(v::snapshots::RemoveSnapshotRequest {
            snapshotter: "overlayfs".into(),
            key: "lease-base".into(),
        }))
        .await;
    require(
        matches!(removed,Err(ref e) if e.code()==Code::FailedPrecondition),
        "parent removal with child not rejected",
    )?;
    lab.api.remove("workspace").await?;
    lab.api.missing("workspace").await?;
    lab.api.drop_lease("workspace").await?;
    lab.api.missing("lease-base").await?;
    evidence(
        "COW_SEMANTICS",
        &json!({"private_git":true,"dirty_resume":true,"readonly_view":true,"lease_handoff":true,"explicit_delete_with_lease":true,"synchronous_gc":true}),
    );
    Ok(())
}

pub async fn file_apis(lab: &mut Lab) -> Result<()> {
    lab.api.prepare("seed", "").await?;
    let mut seed = lab.mounted("seed").await?;
    let mut f = File::create(seed.path.join("large"))?;
    let block = vec![b'a'; 1 << 20];
    for _ in 0..32 {
        f.write_all(&block)?;
    }
    f.sync_all()?;
    drop(f);
    sync_tree(&seed.path)?;
    seed.close()?;
    lab.api.commit("large-base", "seed").await?;
    lab.api.prepare("writer", "large-base").await?;
    lab.api.prepare("sibling", "large-base").await?;
    let mut writer = lab.mounted("writer").await?;
    let sibling = lab.mounted("sibling").await?;
    let before = lab.api.usage("writer").await?;
    let start = Instant::now();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(writer.path.join("large"))?;
    require(file.write_at(b"b", 0)? == 1, "short write")?;
    file.sync_all()?;
    drop(file);
    sample("large32m/one_byte_copy_up_sync", 0, start);
    let after = lab.api.usage("writer").await?;
    evidence(
        "COW_COPYUP",
        &json!({"logical_file_bytes":32<<20,"modified_bytes":1,"upper_before_bytes":before.size,"upper_after_bytes":after.size,"upper_before_inodes":before.inodes,"upper_after_inodes":after.inodes}),
    );
    check_byte(&sibling.path, b'a')?;
    // Python's mmap owns the mapping and exposes a safe, bounded fixture operation;
    // no Rust unsafe exception or weakened workspace lint is needed.
    command(Command::new("python3").args(["-c","import mmap,os,sys\nwith open(sys.argv[1],'r+b') as f:\n with mmap.mmap(f.fileno(),4096,access=mmap.ACCESS_WRITE) as m:\n  assert m[0]==ord('b');m[0]=ord('c');m.flush();os.fsync(f.fileno())\n"]).arg(writer.path.join("large")),10).await?;
    let watch = Inotify::init(InitFlags::IN_CLOEXEC | InitFlags::IN_NONBLOCK)?;
    let wd = watch.add_watch(
        &writer.path,
        AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO,
    )?;
    fs::write(writer.path.join("watched.tmp"), "saved")?;
    fs::rename(writer.path.join("watched.tmp"), writer.path.join("watched"))?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut observed = false;
    while Instant::now() < deadline {
        match watch.read_events() {
            Ok(events) => {
                observed |= events.iter().any(|e| {
                    e.wd == wd
                        && e.mask.contains(AddWatchFlags::IN_MOVED_TO)
                        && e.name.as_deref() == Some(std::ffi::OsStr::new("watched"))
                });
                if observed {
                    break;
                }
            }
            Err(nix::errno::Errno::EAGAIN) => (),
            Err(e) => return Err(e.into()),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    require(observed, "inotify rename destination not observed")?;
    writer.close()?;
    writer.attach(&lab.api.mounts("writer").await?)?;
    check_byte(&writer.path, b'c')?;
    check_byte(&sibling.path, b'a')?;
    evidence(
        "COW_FILE_APIS",
        &json!({"mmap_shared":true,"msync_fsync":true,"inotify_moved_to":true,"remount_persisted":true,"sibling_unchanged":true}),
    );
    Ok(())
}
fn check_byte(path: &Path, value: u8) -> Result<()> {
    let mut b = [0];
    File::open(path.join("large"))?.read_exact(&mut b)?;
    require(b[0] == value, "wrong first byte")
}

pub async fn creation(lab: &mut Lab) -> Result<()> {
    let samples = sample_count(std::env::var("EV_COW_SAMPLES").ok().as_deref())?;
    for entries in [100, 10000] {
        let prefix = entries.to_string();
        let source = Source::new(lab, &prefix, entries, None).await?;
        let base = format!("base-{entries}");
        let start = Instant::now();
        source.base(lab, &base).await?;
        sample(&format!("{prefix}/base_prepare_sync_commit"), 0, start);
        for i in 0..samples {
            let request = source.request(i + 1)?;
            let key = format!("{entries}-{}", request.id);
            let start = Instant::now();
            source.directory(&request).await?;
            sample(&format!("{prefix}/directory_create"), i, start);
            let start = Instant::now();
            child(&lab.api, &lab.root, &key, &base, &request, &source.commit).await?;
            sample(&format!("{prefix}/cow_create"), i, start);
            let start = Instant::now();
            lab.api.stat(&key, Kind::Active, &base).await?;
            let mut mounted = lab.mounted(&key).await?;
            assert_file(&mounted.path, "file", "original")?;
            mounted.close()?;
            sample(&format!("{prefix}/cow_resume"), i, start);
            mounted.attach(&lab.api.mounts(&key).await?)?;
            parity(&mounted.path, &request).await?;
            mounted.close()?;
        }
    }
    Ok(())
}

async fn storage(lab: &Lab, phase: &str, keys: &[String]) -> Result<()> {
    let mut bytes = 0;
    let mut inodes = 0;
    for key in keys {
        let usage = lab.api.usage(key).await?;
        bytes += usage.size;
        inodes += usage.inodes;
    }
    evidence(
        "COW_STORAGE",
        &json!({"phase":phase,"children":keys.len(),"snapshotter_usage_bytes":bytes,"snapshotter_usage_inodes":inodes}),
    );
    lab.filesystems().await
}

pub async fn parallel(lab: &mut Lab) -> Result<()> {
    for entries in [0, 10000] {
        let source = Source::new(lab, &format!("parallel-{entries}"), entries, None).await?;
        let base = format!("parallel-base-{entries}");
        source.base(lab, &base).await?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let api = lab.api.clone();
        let collector = tokio::spawn(async move {
            let mut cycles = 0;
            while !stopped.load(Ordering::Acquire) {
                let id = format!("collector-{cycles}");
                api.lease(&id).await?;
                api.drop_lease(&id).await?;
                cycles += 1;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(cycles)
        });
        let work = parallel_work(lab, &source, &base, entries).await;
        stop.store(true, Ordering::Release);
        let cycles = collector.await??;
        evidence(
            "COW_COLLECTOR",
            &json!({"entries":entries,"synchronous_gc_cycles":cycles}),
        );
        require(cycles > 0, "collector did not execute")?;
        work?;
    }
    Ok(())
}
fn spawn_lane(
    lanes: &mut tokio::task::JoinSet<Result<()>>,
    work: impl std::future::Future<Output = Result<()>> + Send + 'static,
) {
    // the provisioner includes synchronous tree fsync. Keep the four lanes off
    // Tokio's protocol-driver threads, and join every blocking lane before release.
    lanes.spawn_blocking(move || tokio::runtime::Handle::current().block_on(work));
}

async fn parallel_work(lab: &Lab, source: &Source, base: &str, entries: usize) -> Result<()> {
    let mut keys = Vec::new();
    for batch in 0..5 {
        for phase in ["directory_create", "cow_create", "cow_resume"] {
            let start = Instant::now();
            let requests = (0..4)
                .map(|lane| source.request(batch * 4 + lane + 1))
                .collect::<Result<Vec<_>>>()?;
            let mut workers = tokio::task::JoinSet::new();
            let ready = Arc::new(tokio::sync::Barrier::new(4));
            for (lane, request) in requests.into_iter().enumerate() {
                let api = lab.api.clone();
                let root = lab.root.clone();
                let base = base.to_owned();
                let commit = source.commit.clone();
                let provisioner = source.provisioner.clone();
                let key = format!("parallel-{entries}-{}", request.id);
                if phase == "cow_create" {
                    keys.push(key.clone());
                }
                let ready = ready.clone();
                spawn_lane(&mut workers, async move {
                    ready.wait().await;
                    let start = Instant::now();
                    match phase {
                        "directory_create" => {
                            provisioner
                                .checkout(
                                    &request,
                                    &commit,
                                    &recipe_key(&request, &commit),
                                    &CancellationToken::new(),
                                )
                                .await?;
                        }
                        "cow_create" => child(&api, &root, &key, &base, &request, &commit).await?,
                        _ => {
                            api.stat(&key, Kind::Active, &base).await?;
                            let path = tempfile::Builder::new()
                                .prefix("resume-")
                                .tempdir_in(&root)?
                                .keep();
                            let mut mounted = Mounted {
                                path,
                                active: false,
                            };
                            mounted.attach(&api.mounts(&key).await?)?;
                            assert_file(&mounted.path, "file", "original")?;
                            mounted.close()?;
                        }
                    }
                    sample(
                        &format!("parallel4/{entries}/{phase}"),
                        batch * 4 + lane,
                        start,
                    );
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
                });
            }
            // join every worker even after failure; no detached mount users.
            let mut failure = None;
            while let Some(result) = workers.join_next().await {
                if let Err(e) = result.map_err(Into::into).and_then(|r| r) {
                    failure = Some(e);
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
            sample(&format!("parallel4/{entries}/{phase}/batch"), batch, start);
        }
    }
    storage(lab, "retained_unmounted", &keys).await?;
    let mut mounts = Vec::new();
    for key in &keys {
        mounts.push(lab.mounted(key).await?);
    }
    storage(lab, "retained_mounted", &keys).await?;
    for mounted in &mut mounts {
        mounted.close()?;
    }
    for (i, key) in keys.iter().enumerate() {
        let start = Instant::now();
        lab.api.remove(key).await?;
        sample(
            &format!("parallel4/{entries}/logical_snapshot_remove"),
            i,
            start,
        );
        lab.api.missing(key).await?;
    }
    storage(lab, "children_logically_removed", &[]).await
}

pub async fn builds(lab: &mut Lab) -> Result<()> {
    let archive = PathBuf::from(
        std::env::var("EV_COW_SOURCE_ARCHIVE")
            .map_err(|_| "rust_builds requires pinned source archive")?,
    );
    let commit = std::env::var("EV_COW_SOURCE_COMMIT")?;
    require(
        commit.len() == 40
            && commit
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "source commit must be lowercase SHA-1",
    )?;
    let rust = std::env::var("EV_COW_CARGO")
        .map_err(|_| "set EV_COW_CARGO to absolute toolchain cargo")?;
    require(Path::new(&rust).is_absolute(), "cargo must be absolute")?;
    let version = command(Command::new(&rust).arg("--version"), 10).await?;
    evidence(
        "COW_BUILD_SOURCE",
        &json!({"operator_source_commit":commit,"archive_sha256":format!("{:x}",Sha256::digest(fs::read(&archive)?)),"cargo":version,"package":"ev-validate","profile":"release","source_policy":"operator-pinned archive; Rust port, not historical Go timings"}),
    );
    let source = Source::new(lab, "build", 0, Some(&archive)).await?;
    source.base(lab, "build-base").await?;
    let request = source.request(1)?;
    source.directory(&request).await?;
    child(
        &lab.api,
        &lab.root,
        "build-child",
        "build-base",
        &request,
        &source.commit,
    )
    .await?;
    let mut cow = lab.mounted("build-child").await?;
    parity(&cow.path, &request).await?;
    let paths = [PathBuf::from(&request.path), cow.path.clone()];
    let caches = [
        lab.root.join("target-directory"),
        lab.root.join("target-cow"),
    ];
    let samples = sample_count(std::env::var("EV_COW_SAMPLES").ok().as_deref())?;
    // populate independent compiler caches outside the measurements; immutable registry downloads may be shared.
    for i in 0..2 {
        cargo_build(&rust, &paths[i], &caches[i], false).await?;
        cargo_tests(&rust, &paths[i], &caches[i], false).await?;
    }
    measure_builds(&rust, &paths, &caches, samples).await?;
    fs::write(cow.path.join("cow-retained"), "staged")?;
    git(&cow.path, &["add", "cow-retained"]).await?;
    fs::write(cow.path.join("cow-retained"), "dirty")?;
    fs::write(cow.path.join("cow-untracked"), "private")?;
    sync_tree(&cow.path)?;
    cow.close()?;
    cow.attach(&lab.api.mounts("build-child").await?)?;
    assert_file(&cow.path, "cow-retained", "dirty")?;
    assert_file(&cow.path, "cow-untracked", "private")?;
    require(
        git(&cow.path, &["show", ":cow-retained"]).await? == "staged"
            && !paths[0].join("cow-retained").exists(),
        "post-build dirty retention failed",
    )?;
    Ok(())
}
async fn measure_builds(
    rust: &str,
    paths: &[PathBuf; 2],
    caches: &[PathBuf; 2],
    samples: usize,
) -> Result<()> {
    let edit = "crates/ev-validate/src/main.rs";
    let original = fs::read_to_string(paths[0].join(edit))?;
    for mode in ["warm", "source_edit"] {
        for n in 0..samples {
            if mode == "source_edit" {
                let text = original.replacen(
                    "fn main() {",
                    &format!("fn main() {{ std::hint::black_box({n}_u64);"),
                    1,
                );
                require(text != original, "source edit did not match main")?;
                for path in paths {
                    fs::write(path.join(edit), &text)?;
                }
            }
            for i in [n % 2, 1 - n % 2] {
                if mode == "source_edit" {
                    // require a fresh link, not a map left by population or tests.
                    fs::remove_file(caches[i].join("link.map"))?;
                }
                let start = Instant::now();
                let output = cargo_build(rust, &paths[i], &caches[i], true).await?;
                sample(
                    &format!("rust_build/{mode}/{}/build", ["directory", "cow"][i]),
                    n,
                    start,
                );
                if mode == "source_edit" {
                    require(
                        output.lines().any(|line| {
                            line.contains("Running `")
                                && line.contains("--crate-name ev_validate")
                                && line.contains("--crate-type bin")
                        }),
                        "source edit did not invoke Rust binary compiler/link driver",
                    )?;
                    require(
                        caches[i].join("link.map").metadata()?.len() > 0,
                        "linker map absent",
                    )?;
                    evidence(
                        "COW_INCREMENTAL",
                        &json!({"counterpart":(["directory","cow"][i]),"sample":n,"binary_rustc_invoked":true,"linker_map":true}),
                    );
                }
                if mode == "warm" {
                    let start = Instant::now();
                    cargo_tests(rust, &paths[i], &caches[i], true).await?;
                    sample(
                        &format!("rust_build/warm/{}/package_tests", ["directory", "cow"][i]),
                        n,
                        start,
                    );
                }
            }
            let first = fs::read(caches[0].join("release/ev-validate"))?;
            let second = fs::read(caches[1].join("release/ev-validate"))?;
            require(first == second, "directory and COW Rust binaries differ")?;
            evidence(
                "COW_BUILD_BINARY",
                &json!({"mode":mode,"sample":n,"sha256":format!("{:x}",Sha256::digest(&first)),"bytes":first.len(),"equal":true}),
            );
        }
    }
    for i in 0..2 {
        fs::write(paths[i].join(edit), &original)?;
        cargo_tests(rust, &paths[i], &caches[i], true).await?;
        require(
            git(&paths[i], &["status", "--porcelain"]).await?.is_empty(),
            "build dirtied source",
        )?;
        independent(&paths[i])?;
    }
    Ok(())
}

fn cargo_command(rust: &str, path: &Path, cache: &Path) -> Command {
    let mut cmd = Command::new(rust);
    cmd.current_dir(path).env("CARGO_TARGET_DIR",cache).env("CARGO_INCREMENTAL","0").env("RUSTFLAGS",format!("--remap-path-prefix={}=/cow-source --remap-path-prefix={}=/cow-target -C debuginfo=0 -C link-arg=-Wl,-Map={}",path.display(),cache.display(),cache.join("link.map").display()));
    cmd
}
async fn cargo_build(rust: &str, path: &Path, cache: &Path, offline: bool) -> Result<String> {
    fs::create_dir_all(cache)?;
    let mut cmd = cargo_command(rust, path, cache);
    cmd.args(["build", "--release", "--locked", "-p", "ev-validate", "-vv"]);
    if offline {
        cmd.arg("--offline");
    }
    command(&mut cmd, 900).await
}
async fn cargo_tests(rust: &str, path: &Path, cache: &Path, offline: bool) -> Result<()> {
    let mut cmd = cargo_command(rust, path, cache);
    cmd.args([
        "test",
        "--release",
        "--locked",
        "-p",
        "ev-protocol",
        "-p",
        "ev-validate",
    ]);
    if offline {
        cmd.arg("--offline");
    }
    cmd.args(["--", "--nocapture"]);
    let output = command(&mut cmd, 900).await?;
    print!("{output}");
    Ok(())
}

#[cfg(test)]
mod lane_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn filesystem_lane_does_not_starve_protocol_driver() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (progress_tx, progress_rx) = std::sync::mpsc::channel();
        let mut lanes = tokio::task::JoinSet::new();
        spawn_lane(&mut lanes, async move {
            started_tx.send(()).unwrap();
            // model the provisioner's synchronous durability barrier, released
            // only when an independently scheduled protocol driver makes progress.
            progress_rx.recv_timeout(Duration::from_secs(1))?;
            Ok(())
        });
        let driver = tokio::spawn(async move {
            started_rx.await.unwrap();
            let _ = progress_tx.send(());
        });
        let result = lanes.join_next().await.unwrap().unwrap();
        driver.await.unwrap();
        result.unwrap();
    }
}
