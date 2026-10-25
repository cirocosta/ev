//! A session's pod: the instance its tools run in, on any [`Provider`],
//! such as a Kubernetes cluster, a Docker engine, or a machine over SSH. A
//! provider creates, finds, and removes pods and runs commands in them; ev
//! uses every pod the same way through [`Exec`]: [`Instance`] places ev's
//! worker, fills the workspace, connects to the worker, and copies the
//! workspace back.
mod process;

pub use process::spawn;
pub(crate) use process::{run, run_within};

use crate::docker::Docker;
use crate::pod::Kubectl;
use crate::ssh::Ssh;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

/// Where a pod keeps ev's worker unless its provider gives the session a
/// directory of its own.
pub const HOME: &str = "/ev";
/// The provider of a pod that names none.
pub const KUBERNETES: &str = "kubernetes";
pub const DOCKER: &str = "docker";
/// Linux machines reached over SSH, which give each session a directory of
/// its own.
pub const SSH: &str = "ssh";

/// A session's pod, as its journal records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pod {
    /// The provider, such as `docker`; empty for Kubernetes.
    pub provider: String,
    /// The provider's context: a kubeconfig or Docker context, or an SSH
    /// alias or `user@host`.
    pub context: String,
    /// The Kubernetes namespace; empty for other providers.
    pub namespace: String,
    pub name: String,
    pub image: String,
    pub session: String,
    /// The workspace path inside the pod: the server's, unless the
    /// provider gave the session a [`Provider::directory`].
    pub workspace: PathBuf,
    /// Where the pod keeps ev's worker and its socket: [`HOME`], or the
    /// provider's directory for the session.
    pub home: String,
    pub limits: Limits,
    /// Environment variables of the pod, set when it is created.
    pub environment: BTreeMap<String, String>,
    /// Paths in the pod to the volumes or claims mounted there, such as
    /// shared caches.
    pub mounts: BTreeMap<String, String>,
    /// Kubernetes pod spec fields that place the pod, merged over ev's own.
    pub spec: serde_json::Map<String, Value>,
}

/// Resource bounds of a pod, as Kubernetes quantities; the defaults suit
/// one agent's builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub cpu: String,
    pub memory: String,
    pub disk: String,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            cpu: "2".into(),
            memory: "4Gi".into(),
            disk: "20Gi".into(),
        }
    }
}

/// A kind of compute that runs pods: what is specific to creating,
/// finding, and removing them, and to running a command in one.
///
/// Every method is safe to repeat. `create` creates nothing while any
/// instance holds the pod's name. A pod's UID changes whenever its instance
/// may have been replaced, so a session never takes another instance's
/// files for its own; `uid` and `exists` refuse an instance that belongs
/// to another session.
pub trait Provider: Send + Sync {
    /// What progress calls an instance, such as `pod` or `container`.
    fn kind(&self) -> &'static str;
    /// Whether the pod's context answers, before a session records anything.
    fn check(&self, pod: &Pod) -> Result<()>;
    /// A directory of the session's own in the instance, as an absolute
    /// path, for a provider whose instances cannot use the server's paths:
    /// the pod's home, with the workspace in it. `None` keeps the worker in
    /// [`HOME`] and the workspace at the server's path.
    fn directory(&self, _pod: &Pod) -> Result<Option<String>> {
        Ok(None)
    }
    /// Create the instance unless one holds the pod's name, and wait until
    /// it runs. Returns its UID.
    fn create(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String>;
    /// The UID while the instance can run tools; `None` when it is gone,
    /// has stopped, or is being removed.
    fn uid(&self, pod: &Pod) -> Result<Option<String>>;
    /// Whether any instance holds the pod's name, running or not.
    fn exists(&self, pod: &Pod) -> Result<bool>;
    /// Wait up to `wait` for no instance to hold the pod's name, as after a
    /// delete; whether the name is free.
    fn gone(&self, pod: &Pod, wait: Duration) -> Result<bool>;
    /// Remove the instance; succeeds when there is none.
    fn delete(&self, pod: &Pod) -> Result<()>;
    /// A command that runs `argv` in the instance, each argument unchanged,
    /// passing standard input through when `stdin` is set.
    fn exec(&self, pod: &Pod, argv: &[&str], stdin: bool) -> Command;
}

/// The providers this server runs pods on.
#[derive(Debug, Clone, Default)]
pub struct Providers {
    pub kubernetes: Kubectl,
    pub docker: Docker,
    pub ssh: Ssh,
}

impl Providers {
    /// The provider a pod names: Kubernetes when it names none.
    pub fn get(&self, name: &str) -> Result<&dyn Provider> {
        match name {
            "" | KUBERNETES => Ok(&self.kubernetes),
            DOCKER => Ok(&self.docker),
            SSH => Ok(&self.ssh),
            other => Err(Error(format!(
                "pods have no provider {other:?}; use {KUBERNETES}, {DOCKER}, or {SSH}"
            ))),
        }
    }
}

/// Create the pod if it is missing, wait for it to run, and place the
/// worker in it. Returns the pod's UID; each step is safe to repeat.
/// A started pod: its UID, and whether its workspace was already filled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub uid: String,
    pub unpacked: bool,
}

pub fn start(
    provider: &dyn Provider,
    worker: &Worker,
    pod: &Pod,
    progress: &dyn Fn(&str),
    cancelled: &dyn Fn() -> bool,
) -> Result<Started> {
    // fail in seconds, not after an image pull, when no worker exists.
    worker.check()?;
    let uid = provider.create(pod, progress, cancelled)?;
    let unpacked = instance(provider, pod).place(worker, progress)?;
    Ok(Started { uid, unpacked })
}

/// Whether `worker` is installed and the pod's context answers, before a
/// session records anything.
pub fn check(provider: &dyn Provider, worker: &Worker, pod: &Pod) -> Result<()> {
    worker.check()?;
    provider.check(pod)
}

/// The pod as an instance ev runs its worker in.
pub fn instance<'a>(provider: &'a dyn Provider, pod: &'a Pod) -> Instance<'a, InPod<'a>> {
    Instance::new(
        InPod { provider, pod },
        provider.kind(),
        &pod.home,
        &pod.workspace,
    )
}

/// Commands in one pod, through its provider.
pub struct InPod<'a> {
    provider: &'a dyn Provider,
    pod: &'a Pod,
}

impl Exec for InPod<'_> {
    fn exec(&self, argv: &[&str], stdin: bool) -> Command {
        self.provider.exec(self.pod, argv, stdin)
    }
}

/// Bytes of a Kubernetes quantity such as `20Gi` or `500M`.
pub fn quantity(value: &str) -> Option<u64> {
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let number: u64 = value[..digits].parse().ok()?;
    let scale: u64 = match &value[digits..] {
        "" => 1,
        "Ki" => 1 << 10,
        "Mi" => 1 << 20,
        "Gi" => 1 << 30,
        "Ti" => 1 << 40,
        "k" => 1_000,
        "M" => 1_000_000,
        "G" => 1_000_000_000,
        "T" => 1_000_000_000_000,
        _ => return None,
    };
    number.checked_mul(scale)
}

/// Thousandths of a CPU in a Kubernetes quantity such as `2`, `1.5`, or
/// `500m`; `None` for zero or anything else.
pub fn millicpus(value: &str) -> Option<u64> {
    if let Some(millis) = value.strip_suffix('m') {
        return millis.parse().ok().filter(|millis| *millis > 0);
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || fraction.len() > 3
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let fraction: u64 = format!("{fraction:0<3}").parse().ok()?;
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(fraction)
        .filter(|millis| *millis > 0)
}

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Runs commands in one instance, such as `kubectl exec` in a pod's
/// container. Each argument reaches the instance as one argument, unchanged.
pub trait Exec {
    /// A command that runs `argv` in the instance, passing its standard
    /// input through when `stdin` is set. Callers set all three pipes, over
    /// any the command has.
    fn exec(&self, argv: &[&str], stdin: bool) -> Command;
}

/// One instance as ev uses it: its worker in `home`, serving the workspace.
pub struct Instance<'a, E> {
    exec: E,
    /// What progress calls the instance, such as `pod`.
    kind: &'static str,
    home: &'a str,
    workspace: &'a Path,
}

impl<'a, E: Exec> Instance<'a, E> {
    pub fn new(exec: E, kind: &'static str, home: &'a str, workspace: &'a Path) -> Self {
        Self {
            exec,
            kind,
            home,
            workspace,
        }
    }

    fn worker(&self) -> String {
        worker(self.home)
    }

    fn socket(&self) -> String {
        socket(self.home)
    }

    /// Marks a workspace that was filled.
    fn marker(&self) -> String {
        format!("{}/unpacked", self.home)
    }

    /// Place `worker` in the instance unless the same binary is there;
    /// returns whether the workspace was already filled. One command asks
    /// all three, as each exec costs a round trip to the cluster.
    pub fn place(&self, worker: &Worker, progress: &dyn Fn(&str)) -> Result<bool> {
        let path = self.worker();
        // hash the installed worker itself; a marker file could be stale.
        let probe = format!(
            "uname -m; sha256sum {path} 2>/dev/null || echo; test -e {} && echo yes || echo no",
            self.marker()
        );
        let out = self.run(&["sh", "-c", &probe], None)?;
        let out = String::from_utf8_lossy(&out);
        // the probe's are the last three lines; a machine's login shell
        // may print before them.
        let lines: Vec<&str> = out.lines().collect();
        let mut lines = lines[lines.len().saturating_sub(3)..].iter().copied();
        let arch = lines.next().unwrap_or("").trim().to_owned();
        let installed = lines
            .next()
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or("")
            .to_owned();
        let unpacked = lines.next().is_some_and(|line| line.trim() == "yes");
        let binary = worker.binary(&arch)?;
        if installed != binary.sha256 {
            progress(&format!("Placing the ev worker in the {}", self.kind));
            let mut file = std::fs::File::open(&binary.path)?;
            let script =
                format!("cat > {path}.tmp && chmod 755 {path}.tmp && mv {path}.tmp {path}");
            self.run(&["sh", "-c", &script], Some(&mut file))?;
        }
        Ok(unpacked)
    }

    /// Whether the workspace was already filled.
    pub fn unpacked(&self) -> Result<bool> {
        let out = self.run(
            &[
                "sh",
                "-c",
                &format!("test -e {} && echo yes || true", self.marker()),
            ],
            None,
        )?;
        Ok(String::from_utf8_lossy(&out).trim() == "yes")
    }

    /// Fill the workspace from a tar stream, once. It may take long while
    /// its bytes keep moving.
    pub fn unpack(&self, archive: &mut dyn Read) -> Result<()> {
        let (worker, marker) = (self.worker(), self.marker());
        let argv = [
            worker.as_str(),
            "worker",
            "unpack",
            workspace(self.workspace)?,
            &marker,
        ];
        process::run_within(self.exec.exec(&argv, true), Some(archive), process::STREAM).map(drop)
    }

    /// A connection to the instance's worker: a command relaying its socket.
    pub fn connect(&self) -> io::Result<(Child, ChildStdout, ChildStdin)> {
        let (worker, socket) = (self.worker(), self.socket());
        let mut command = self
            .exec
            .exec(&[&worker, "worker", "connect", &socket], true);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = spawn(&mut command)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no output pipe"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no input pipe"))?;
        Ok((child, stdout, stdin))
    }

    /// Stop the instance's shells and hand its workspace to `consume` as a
    /// tar stream. The call fails if `consume` fails or the pack does not
    /// finish cleanly, so a caller commits what it read only on success.
    pub fn pack(
        &self,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let socket = self.socket();
        self.stream(&["pack", workspace(self.workspace)?, &socket], consume)
            .map_err(|error| Error(format!("packing the workspace failed: {}", error.0)))
    }

    /// Hand the workspace to `consume` as a tar stream while the instance
    /// keeps running, as between turns.
    pub fn snapshot(
        &self,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        // a worker placed by an older ev has no snapshot command; it fails
        // each time and changes nothing.
        self.stream(&["snapshot", workspace(self.workspace)?], consume)
            .map_err(|error| Error(format!("copying the workspace failed: {}", error.0)))
    }

    /// Run `argv` in the instance and return what it printed.
    fn run(&self, argv: &[&str], input: Option<&mut dyn Read>) -> Result<Vec<u8>> {
        process::run(self.exec.exec(argv, input.is_some()), input)
    }

    /// Run the worker with `args` and hand its output to `consume`; fails
    /// unless both finish cleanly.
    fn stream(
        &self,
        args: &[&str],
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let worker = self.worker();
        let mut command = vec![worker.as_str(), "worker"];
        command.extend(args);
        process::stream(self.exec.exec(&command, false), consume)
    }
}

/// The command of a pod's shell, given the workspace as `$0`: wait for the
/// server to place the worker in `home`, then serve the tools on.
pub(crate) fn serve(home: &str) -> String {
    let (worker, socket) = (worker(home), socket(home));
    format!(
        "until [ -x {worker} ]; do sleep 1; done; exec {worker} worker serve --socket {socket} \"$0\""
    )
}

/// The worker's path in an instance whose worker lives in `home`.
pub(crate) fn worker(home: &str) -> String {
    format!("{home}/ev")
}

/// The socket the worker in `home` serves the tools on.
pub(crate) fn socket(home: &str) -> String {
    format!("{home}/sock")
}

/// The static `ev` placed in instances, per Linux architecture.
#[derive(Debug, Clone, Default)]
pub struct Worker {
    /// An explicit worker for every architecture, as for development.
    pub path: Option<PathBuf>,
    /// The installed worker bundle.
    pub bundle: String,
}

pub struct Binary {
    pub path: PathBuf,
    pub sha256: String,
}

impl Worker {
    /// `EV_POD_WORKER` names a static Linux `ev` to use instead of the
    /// installed worker bundle.
    pub fn installed() -> Self {
        Self {
            path: std::env::var_os("EV_POD_WORKER").map(PathBuf::from),
            bundle: option_env!("EV_WORKER_BUNDLE_ID").unwrap_or("").into(),
        }
    }

    /// Whether a worker is installed at all, before an instance is created.
    pub fn check(&self) -> Result<()> {
        if self.path.is_some() {
            return Ok(());
        }
        ["amd64", "arm64"]
            .iter()
            .find_map(|arch| crate::bundle::open(&self.bundle, "linux", arch).ok())
            .map(drop)
            .ok_or_else(|| {
                Error(
                    "pods need the static workers: run make install INSTALL_WORKERS=1, or set EV_POD_WORKER for the server"
                        .into(),
                )
            })
    }

    fn binary(&self, machine: &str) -> Result<Binary> {
        if let Some(path) = &self.path {
            return Ok(Binary {
                sha256: crate::bundle::hash(path).map_err(|e| Error(e.to_string()))?,
                path: path.clone(),
            });
        }
        let arch = match machine {
            "x86_64" | "amd64" => "amd64",
            "aarch64" | "arm64" => "arm64",
            other => return Err(Error(format!("pods on {other} nodes are unsupported"))),
        };
        let artifact =
            crate::bundle::open(&self.bundle, "linux", arch).map_err(|e| Error(e.to_string()))?;
        Ok(Binary {
            path: artifact.path,
            sha256: artifact.sha256,
        })
    }
}

fn workspace(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error("the workspace path is not UTF-8".into()))
}
