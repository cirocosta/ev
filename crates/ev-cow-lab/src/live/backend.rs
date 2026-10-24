use containerd_client::{
    Client,
    services::v1 as v,
    tonic::{Code, Request},
    types::Mount,
};
use ev_cow_lab::{RESOURCE_TYPE, evidence};
use nix::{
    mount::{MsFlags, mount, umount},
    sys::{
        signal::{Signal, kill},
        statfs::{EXT4_SUPER_MAGIC, statfs},
    },
    unistd::Pid,
};
use std::{
    error::Error,
    fs::{self, File, OpenOptions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::process::Command as AsyncCommand;

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
pub fn require(value: bool, reason: &str) -> Result<()> {
    if value {
        Ok(())
    } else {
        Err(reason.to_owned().into())
    }
}

pub struct Daemon {
    pub child: Option<Child>,
    root: PathBuf,
}
impl Daemon {
    pub fn new(root: &Path) -> Self {
        Self {
            child: None,
            root: root.into(),
        }
    }
    pub fn socket(&self) -> PathBuf {
        self.root.join("daemon.sock")
    }
    pub async fn start(&mut self) -> Result<()> {
        require(self.child.is_none(), "daemon already started")?;
        fs::write(
            self.root.join("config.toml"),
            "version = 3\ndisabled_plugins = [\"io.containerd.cri.v1.images\", \"io.containerd.cri.v1.runtime\"]\n",
        )?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("daemon.log"))?;
        self.child = Some(
            Command::new("containerd")
                .args(["--config"])
                .arg(self.root.join("config.toml"))
                .arg("--root")
                .arg(self.root.join("daemon-root"))
                .arg("--state")
                .arg(self.root.join("daemon-state"))
                .arg("--address")
                .arg(self.socket())
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.as_mut().ok_or("no daemon")?.try_wait()? {
                return Err(format!("daemon exited {status}; inspect daemon.log").into());
            }
            let mut probe = Request::new(());
            probe
                .metadata_mut()
                .insert("containerd-namespace", "ev-cow-bootstrap".parse()?);
            probe.set_timeout(Duration::from_millis(300));
            if let Ok(client) =
                tokio::time::timeout(Duration::from_millis(300), Client::from_path(self.socket()))
                    .await
                && let Ok(client) = client
                && client.version().version(probe).await.is_ok()
            {
                return Ok(());
            }
            require(
                Instant::now() < deadline,
                "owned daemon readiness timed out",
            )?;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
    pub fn stop(&mut self) -> Result<()> {
        if let Some(child) = self.child.as_mut() {
            if child.try_wait()?.is_none() {
                kill(Pid::from_raw(i32::try_from(child.id())?), Signal::SIGTERM)?;
                let deadline = Instant::now() + Duration::from_secs(5);
                while child.try_wait()?.is_none() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                if child.try_wait()?.is_none() {
                    child.kill()?;
                }
            }
            child.wait()?;
            self.child = None;
        }
        Ok(())
    }
}
impl Drop for Daemon {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!("COW_RETAIN daemon stop failed: {e}");
        }
    }
}

#[derive(Clone)]
pub struct Api {
    pub client: std::sync::Arc<Client>,
    pub ns: String,
    pub lease: String,
}
impl Api {
    pub async fn connect(socket: &Path, ns: &str, lease: &str) -> Result<Self> {
        Ok(Self {
            client: std::sync::Arc::new(Client::from_path(socket).await?),
            ns: ns.into(),
            lease: lease.into(),
        })
    }
    pub fn req<T>(&self, message: T) -> Request<T> {
        let mut req = Request::new(message);
        req.metadata_mut().insert(
            "containerd-namespace",
            self.ns.parse().expect("generated namespace"),
        );
        if !self.lease.is_empty() {
            req.metadata_mut().insert(
                "containerd-lease",
                self.lease.parse().expect("generated lease"),
            );
        }
        req.set_timeout(Duration::from_secs(30));
        req
    }
    pub async fn lease(&self, id: &str) -> Result<()> {
        let lease = self
            .client
            .leases()
            .create(self.req(v::CreateRequest {
                id: id.into(),
                ..Default::default()
            }))
            .await?
            .into_inner()
            .lease
            .ok_or("missing lease")?;
        require(
            !lease.labels.contains_key("containerd.io/gc.expire"),
            "retention lease expires",
        )
    }
    pub async fn drop_lease(&self, id: &str) -> Result<()> {
        // high-entry retention can keep a synchronous collector behind filesystem
        // work longer than an ordinary RPC. Keep it bounded, but drain it fully.
        let mut request = self.req(v::DeleteRequest {
            id: id.into(),
            sync: true,
        });
        request.set_timeout(Duration::from_secs(180));
        self.client.leases().delete(request).await?;
        Ok(())
    }
    pub async fn protect(&self, lease: &str, key: &str) -> Result<()> {
        self.client
            .leases()
            .add_resource(self.req(v::AddResourceRequest {
                id: lease.into(),
                resource: Some(v::Resource {
                    id: key.into(),
                    r#type: RESOURCE_TYPE.into(),
                }),
            }))
            .await?;
        self.attached(lease, key).await
    }
    pub async fn attached(&self, lease: &str, key: &str) -> Result<()> {
        let resources = self
            .client
            .leases()
            .list_resources(self.req(v::ListResourcesRequest { id: lease.into() }))
            .await?
            .into_inner()
            .resources;
        require(
            resources
                .iter()
                .any(|r| r.id == key && r.r#type == RESOURCE_TYPE),
            "lease missing actual overlayfs resource",
        )?;
        evidence(
            "COW_LEASE",
            &serde_json::json!({"lease":lease,"resource":key,"type":RESOURCE_TYPE,"verified":true}),
        );
        Ok(())
    }
    pub async fn prepare(&self, key: &str, parent: &str) -> Result<()> {
        self.client
            .snapshots()
            .prepare(self.req(v::snapshots::PrepareSnapshotRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
                parent: parent.into(),
                ..Default::default()
            }))
            .await?;
        Ok(())
    }
    pub async fn view(&self, key: &str, parent: &str) -> Result<()> {
        self.client
            .snapshots()
            .view(self.req(v::snapshots::ViewSnapshotRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
                parent: parent.into(),
                ..Default::default()
            }))
            .await?;
        Ok(())
    }
    pub async fn mounts(&self, key: &str) -> Result<Vec<Mount>> {
        Ok(self
            .client
            .snapshots()
            .mounts(self.req(v::snapshots::MountsRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
            }))
            .await?
            .into_inner()
            .mounts)
    }
    pub async fn commit(&self, name: &str, key: &str) -> Result<()> {
        self.client
            .snapshots()
            .commit(self.req(v::snapshots::CommitSnapshotRequest {
                snapshotter: "overlayfs".into(),
                name: name.into(),
                key: key.into(),
                ..Default::default()
            }))
            .await?;
        Ok(())
    }
    pub async fn remove(&self, key: &str) -> Result<()> {
        self.client
            .snapshots()
            .remove(self.req(v::snapshots::RemoveSnapshotRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
            }))
            .await?;
        Ok(())
    }
    pub async fn stat(&self, key: &str, kind: v::snapshots::Kind, parent: &str) -> Result<()> {
        let info = self
            .client
            .snapshots()
            .stat(self.req(v::snapshots::StatSnapshotRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
            }))
            .await?
            .into_inner()
            .info
            .ok_or("missing snapshot info")?;
        require(
            info.kind == kind as i32 && info.parent == parent,
            &format!("wrong snapshot kind/parent for {key}: {info:?}"),
        )
    }
    pub async fn missing(&self, key: &str) -> Result<()> {
        let response = self
            .client
            .snapshots()
            .stat(self.req(v::snapshots::StatSnapshotRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
            }))
            .await;
        require(
            matches!(response, Err(ref e) if e.code() == Code::NotFound),
            &format!("snapshot {key} not absent: {response:?}"),
        )
    }
    pub async fn usage(&self, key: &str) -> Result<v::snapshots::UsageResponse> {
        Ok(self
            .client
            .snapshots()
            .usage(self.req(v::snapshots::UsageRequest {
                snapshotter: "overlayfs".into(),
                key: key.into(),
            }))
            .await?
            .into_inner())
    }
}

pub struct Lab {
    pub root: PathBuf,
    pub daemon: Daemon,
    pub api: Api,
}
impl Lab {
    pub async fn new(parent: &Path) -> Result<Self> {
        require(
            fs::symlink_metadata(parent)?.is_dir(),
            "fixture parent must be a real directory",
        )?;
        let parent = fs::canonicalize(parent)?;
        let root = tempfile::Builder::new()
            .prefix("cow-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&parent)?
            .keep();
        evidence(
            "COW_BACKING",
            &serde_json::json!({"path":root,"failure_policy":"retain"}),
        );
        let mut daemon = Daemon::new(&root);
        daemon.start().await?;
        let api = Api::connect(&daemon.socket(), "ev-cow-lab", "experiment").await?;
        api.client
            .namespaces()
            .create(api.req(v::CreateNamespaceRequest {
                namespace: Some(v::Namespace {
                    name: api.ns.clone(),
                    ..Default::default()
                }),
            }))
            .await?;
        let lab = Self { root, daemon, api };
        lab.filesystems().await?;
        lab.api.lease("experiment").await?;
        Ok(lab)
    }
    pub async fn filesystems(&self) -> Result<()> {
        let response = self
            .api
            .client
            .introspection()
            .plugins(self.api.req(v::PluginsRequest {
                filters: vec!["id==overlayfs".into()],
            }))
            .await?
            .into_inner();
        let plugin = response
            .plugins
            .into_iter()
            .find(|p| p.r#type == "io.containerd.snapshotter.v1" && p.id == "overlayfs")
            .ok_or("overlayfs plugin absent")?;
        require(
            plugin.init_err.is_none(),
            "overlayfs plugin failed initialization",
        )?;
        let root = PathBuf::from(
            plugin
                .exports
                .get("root")
                .ok_or("overlayfs root not exported")?,
        );
        require(
            root.is_absolute() && root.starts_with(self.root.join("daemon-root")),
            "plugin root is not owned",
        )?;
        for path in [&root, &self.root] {
            filesystem(path)?;
        }
        Ok(())
    }
    pub async fn mounted(&self, key: &str) -> Result<Mounted> {
        let path = tempfile::Builder::new()
            .prefix("mount-")
            .tempdir_in(&self.root)?
            .keep();
        let mut mounted = Mounted {
            path,
            active: false,
        };
        mounted.attach(&self.api.mounts(key).await?)?;
        Ok(mounted)
    }
    pub async fn seed(&self, key: &str) -> Result<()> {
        self.api.prepare("seed", "").await?;
        let mut path = self.mounted("seed").await?;
        fs::write(path.path.join("file"), "original")?;
        sync_tree(&path.path)?;
        path.close()?;
        self.api.commit(key, "seed").await
    }
    pub async fn cleanup(&mut self) -> Result<()> {
        // inventory runtime references before releasing any backing retention.
        require(
            self.api
                .client
                .tasks()
                .list(self.api.req(v::ListTasksRequest::default()))
                .await?
                .into_inner()
                .tasks
                .is_empty(),
            "tasks remain; retain all backing",
        )?;
        require(
            self.api
                .client
                .containers()
                .list(self.api.req(v::ListContainersRequest::default()))
                .await?
                .into_inner()
                .containers
                .is_empty(),
            "containers remain; retain all backing",
        )?;
        let mountinfo = fs::read_to_string("/proc/self/mountinfo")?;
        require(
            !has_mounts(&self.root, &mountinfo),
            "mounts remain; retain all backing",
        )?;
        let leases = self
            .api
            .client
            .leases()
            .list(self.api.req(v::ListRequest::default()))
            .await?
            .into_inner()
            .leases;
        for lease in leases {
            self.api.drop_lease(&lease.id).await?;
        }
        // synchronous lease deletion is the GC barrier. Overlayfs may not expose
        // the optional snapshotter Cleanup RPC; do not confuse it with lease GC.
        self.api
            .client
            .namespaces()
            .delete(self.api.req(v::DeleteNamespaceRequest {
                name: self.api.ns.clone(),
            }))
            .await?;
        self.daemon.stop()?;
        fs::remove_dir_all(&self.root)?;
        evidence(
            "COW_CLEANUP",
            &serde_json::json!({"root":self.root,"mounts":0,"tasks":0,"containers":0,"namespace_deleted":true,"daemon_reaped":true,"backing_removed":true}),
        );
        Ok(())
    }
}

pub struct Mounted {
    pub path: PathBuf,
    pub active: bool,
}
impl Mounted {
    pub fn attach(&mut self, mounts: &[Mount]) -> Result<()> {
        require(
            !self.active && mounts.len() == 1,
            "expected one unmounted overlayfs/bind mount",
        )?;
        let m = &mounts[0];
        let mut flags = MsFlags::empty();
        let mut data = Vec::new();
        for option in &m.options {
            match option.as_str() {
                "ro" => flags |= MsFlags::MS_RDONLY,
                "rw" => (),
                "bind" => flags |= MsFlags::MS_BIND,
                "rbind" => flags |= MsFlags::MS_BIND | MsFlags::MS_REC,
                "nosuid" => flags |= MsFlags::MS_NOSUID,
                "nodev" => flags |= MsFlags::MS_NODEV,
                other => data.push(other),
            }
        }
        mount(
            Some(m.source.as_str()),
            &self.path,
            Some(m.r#type.as_str()),
            flags,
            Some(data.join(",").as_str()),
        )?;
        self.active = true;
        if flags.contains(MsFlags::MS_BIND | MsFlags::MS_RDONLY) {
            mount(
                None::<&str>,
                &self.path,
                None::<&str>,
                flags | MsFlags::MS_REMOUNT,
                None::<&str>,
            )?;
        }
        Ok(())
    }
    pub fn close(&mut self) -> Result<()> {
        if self.active {
            umount(&self.path)?;
            self.active = false;
        }
        Ok(())
    }
}
impl Drop for Mounted {
    fn drop(&mut self) {
        if let Err(e) = self.close() {
            eprintln!("COW_RETAIN mount {}: {e}", self.path.display());
            return;
        }
        if let Err(e) = fs::remove_dir(&self.path) {
            eprintln!("COW_RETAIN mountpoint {}: {e}", self.path.display());
        }
    }
}

pub fn filesystem(path: &Path) -> Result<()> {
    let stat = statfs(path)?;
    require(
        stat.filesystem_type() == EXT4_SUPER_MAGIC,
        "fixture and actual exported overlayfs root must be ext4",
    )?;
    evidence(
        "COW_FILESYSTEM",
        &serde_json::json!({"path":path,"filesystem":"ext4","available_bytes":stat.blocks_available()*stat.block_size().unsigned_abs(),"available_inodes":stat.files_free()}),
    );
    Ok(())
}
pub fn sync_tree(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    if m.is_dir() {
        for entry in fs::read_dir(path)? {
            sync_tree(&entry?.path())?;
        }
        File::open(path)?.sync_all()?;
    } else if m.is_file() {
        File::open(path)?.sync_all()?;
    }
    Ok(())
}
pub fn assert_file(path: &Path, name: &str, value: &str) -> Result<()> {
    require(
        fs::read(path.join(name))? == value.as_bytes(),
        &format!("wrong bytes in {name}"),
    )
}

/// Bound external commands, kill their process group on timeout, and retain errors.
pub async fn command(cmd: &mut AsyncCommand, seconds: u64) -> Result<String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let child = cmd.spawn()?;
    let pid = Pid::from_raw(i32::try_from(child.id().ok_or("no command pid")?)?);
    let output =
        match tokio::time::timeout(Duration::from_secs(seconds), child.wait_with_output()).await {
            Ok(result) => result?,
            Err(error) => {
                let _ = nix::sys::signal::killpg(pid, Signal::SIGKILL);
                return Err(error.into());
            }
        };
    require(
        output.status.success(),
        &format!(
            "command {cmd:?} failed {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ),
    )?;
    Ok(format!(
        "{}{}",
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?
    ))
}
pub async fn git(path: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = AsyncCommand::new("git");
    cmd.current_dir(path);
    for (name, _) in std::env::vars_os().filter(|(n, _)| n.as_encoded_bytes().starts_with(b"GIT_"))
    {
        cmd.env_remove(name);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args);
    Ok(command(&mut cmd, 60).await?.trim().into())
}

fn has_mounts(root: &Path, mountinfo: &str) -> bool {
    mountinfo.lines().any(|line| {
        line.split_whitespace().nth(4).is_some_and(|path| {
            // mountinfo quotes whitespace and backslashes with octal escapes.
            // decode backslash last so a literal "\\040" is not decoded twice.
            let decoded = path
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\012", "\n")
                .replace("\\134", "\\");
            Path::new(&decoded).starts_with(root)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_inventory_recognizes_escaped_mountpoints() {
        let root = Path::new("/tmp/cow space");
        assert!(has_mounts(
            root,
            "12 1 0:1 / /tmp/cow\\040space/mount rw - overlay overlay rw\n"
        ));
        assert!(!has_mounts(
            root,
            "12 1 0:1 / /tmp/cow\\040space-other/mount rw - overlay overlay rw\n"
        ));
        assert!(has_mounts(
            Path::new("/tmp/cow\\040literal"),
            "12 1 0:1 / /tmp/cow\\134040literal/mount rw - overlay overlay rw\n"
        ));
    }

    #[tokio::test]
    async fn requests_scope_namespace_lease_and_deadline_without_global_state() {
        let channel =
            containerd_client::tonic::transport::Endpoint::from_static("http://127.0.0.1:1")
                .connect_lazy();
        let api = Api {
            client: std::sync::Arc::new(Client::from(channel)),
            ns: "first".into(),
            lease: "retained".into(),
        };
        let mut other = api.clone();
        other.ns = "second".into();
        other.lease.clear();
        let first = api.req(());
        let second = other.req(());
        assert_eq!(
            first.metadata().get("containerd-namespace").unwrap(),
            "first"
        );
        assert_eq!(
            first.metadata().get("containerd-lease").unwrap(),
            "retained"
        );
        assert_eq!(
            second.metadata().get("containerd-namespace").unwrap(),
            "second"
        );
        assert!(!second.metadata().contains_key("containerd-lease"));
        assert!(first.metadata().contains_key("grpc-timeout"));
    }

    #[test]
    fn mountpoint_drop_never_recursively_removes_unknown_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mount");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("unknown"), "retain").unwrap();
        drop(Mounted {
            path: path.clone(),
            active: false,
        });
        assert_eq!(fs::read_to_string(path.join("unknown")).unwrap(), "retain");
    }

    #[tokio::test]
    async fn subprocess_failure_and_timeout_are_not_success() {
        assert!(
            command(AsyncCommand::new("sh").args(["-c", "exit 73"]), 10)
                .await
                .is_err()
        );
        let start = Instant::now();
        assert!(
            command(AsyncCommand::new("sh").args(["-c", "sleep 30 & wait"]), 1)
                .await
                .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn fixture_git_disables_local_helpers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        git(path, &["init", "-b", "main"]).await.unwrap();
        let sentinel = path.join("sentinel");
        let hook = path.join("hook");
        fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", sentinel.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        git(path, &["config", "core.fsmonitor", hook.to_str().unwrap()])
            .await
            .unwrap();
        git(path, &["status", "--porcelain"]).await.unwrap();
        assert!(!sentinel.exists());
    }
}
