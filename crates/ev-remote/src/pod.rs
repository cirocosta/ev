//! Pods that run a session's tools, driven through `kubectl` so any
//! kubeconfig context, credential plugin and cluster works unchanged.
//!
//! A session's pod runs the image the session chose with two empty
//! directories: the workspace, mounted at the same absolute path as the
//! session's volume on the server, and `/ev`, where the server places a
//! static `ev` that serves the tools on a Unix socket. The pod's command waits
//! for that binary, so any image with a shell works and nothing is published.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// A session's pod, as its journal records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pod {
    pub context: String,
    pub namespace: String,
    pub name: String,
    pub image: String,
    pub session: String,
    /// The workspace path, the same inside the pod as on the server.
    pub workspace: PathBuf,
    pub limits: Limits,
    /// Environment variables of the pod's container, set when it is created.
    pub environment: BTreeMap<String, String>,
    /// Persistent volume claims mounted at paths, such as shared caches.
    pub mounts: BTreeMap<String, String>,
    /// Pod spec fields that place the pod, merged over ev's own.
    pub spec: serde_json::Map<String, Value>,
}

/// Resource bounds of a pod; the defaults suit one agent's builds.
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

const SOCKET: &str = "/ev/sock";
/// The most a kubectl command may print for ev to read.
const OUTPUT_LIMIT: u64 = 1 << 20;
/// How long one kubectl command may run; filling a large workspace is the
/// slowest.
const COMMAND_LIMIT: Duration = Duration::from_secs(3600);
const UNPACKED: &str = "/ev/unpacked";
/// How long a pod may take to start, image pull included.
const START: Duration = Duration::from_secs(600);
/// Waiting reasons that will not resolve by waiting.
const STUCK: &[&str] = &[
    "ErrImagePull",
    "ImagePullBackOff",
    "InvalidImageName",
    "CreateContainerConfigError",
    "CreateContainerError",
    "RunContainerError",
];

/// The `kubectl` that drives pods; `EV_KUBECTL` selects another program.
#[derive(Debug, Clone)]
pub struct Kubectl {
    program: PathBuf,
}

impl Default for Kubectl {
    fn default() -> Self {
        Self {
            program: std::env::var_os("EV_KUBECTL").map_or_else(|| "kubectl".into(), PathBuf::from),
        }
    }
}

impl Kubectl {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    fn command(&self, pod: &Pod) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(["--context", &pod.context, "--namespace", &pod.namespace])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, pod: &Pod, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut input = input;
        self.run_with(
            pod,
            args,
            input.as_mut().map(|bytes| bytes as &mut dyn Read),
        )
    }

    /// Run kubectl with `input` streamed to it from another thread, so a
    /// large archive never sits in memory.
    fn run_with(&self, pod: &Pod, args: &[&str], input: Option<&mut dyn Read>) -> Result<Vec<u8>> {
        let mut command = self.command(pod);
        if args.first() != Some(&"exec") {
            // a cluster that stopped answering fails the call instead of
            // holding it; exec streams last as long as their command.
            command.arg("--request-timeout=60s");
        }
        command.args(args);
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = spawn(&mut command).map_err(|error| {
            Error(format!(
                "cannot run {}: {error}; install kubectl on the server",
                self.program.display()
            ))
        })?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error("no output pipe".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error("no error pipe".into()))?;
        let watchdog = Watchdog::start(child.id());
        let activity = watchdog.activity.clone();
        let (output, errors, written, status) = std::thread::scope(|scope| {
            let output = scope.spawn(move || {
                // nothing kubectl prints for us is large; a pod cannot fill
                // the server's memory through it.
                let mut bytes = Vec::new();
                let mut reader = Touching {
                    inner: &mut stdout,
                    activity: activity.clone(),
                };
                (&mut reader)
                    .take(OUTPUT_LIMIT + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > OUTPUT_LIMIT {
                    // drain the rest so kubectl can exit, then refuse what
                    // would otherwise be a silently cut answer.
                    io::copy(&mut reader, &mut io::sink())?;
                    return Err(io::Error::other(format!(
                        "kubectl printed more than {} KiB",
                        OUTPUT_LIMIT >> 10
                    )));
                }
                Ok(bytes)
            });
            let errors = scope.spawn(move || {
                let mut bytes = Vec::new();
                let _ = (&mut stderr).take(64 << 10).read_to_end(&mut bytes);
                bytes
            });
            let written = match (input, child.stdin.take()) {
                (Some(input), Some(mut stdin)) => io::copy(
                    &mut Touching {
                        inner: input,
                        activity: watchdog.activity.clone(),
                    },
                    &mut stdin,
                )
                .map(drop),
                _ => Ok(()),
            };
            // a command that stops making progress must not hold the server.
            let deadline = Instant::now() + COMMAND_LIMIT;
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Ok(None) => {
                        let _ = child.kill();
                        break child.wait();
                    }
                    Err(error) => break Err(error),
                }
            };
            (output.join(), errors.join(), written, status)
        });
        drop(watchdog);
        let status = status?;
        let errors = errors.unwrap_or_default();
        if !status.success() {
            return Err(Error(failure(&errors)));
        }
        written?;
        output
            .map_err(|_| Error("kubectl output reader failed".into()))?
            .map_err(Error::from)
    }

    /// Create the pod if it is missing, wait for it to run, and place the
    /// worker in it. Returns the pod's UID; each step is safe to repeat.
    pub fn start(
        &self,
        pod: &Pod,
        worker: &Worker,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        // fail in seconds, not after an image pull, when no worker exists.
        worker.check()?;
        if !self.exists(pod)? {
            progress(&format!(
                "Creating pod {}/{} on {}",
                pod.namespace, pod.name, pod.context
            ));
            let manifest = serde_json::to_vec(&manifest(pod)).map_err(|e| Error(e.to_string()))?;
            let apply = ["apply", "--filename", "-"];
            match self.run(pod, &apply, Some(&manifest)) {
                // create the namespace only when it is missing, so plain
                // pod access suffices for an existing one.
                Err(error) if error.0.contains("namespaces") && error.0.contains("not found") => {
                    progress(&format!("Creating namespace {}", pod.namespace));
                    self.run(pod, &["create", "namespace", &pod.namespace], None)?;
                    self.run(pod, &apply, Some(&manifest))?;
                }
                other => {
                    other?;
                }
            }
        }
        progress(&format!(
            "Starting {} (the first pull of an image can take minutes)",
            pod.image
        ));
        let uid = self.wait_running(pod, progress, cancelled)?;
        let arch = String::from_utf8_lossy(&self.exec(pod, &["uname", "-m"], None)?)
            .trim()
            .to_owned();
        let binary = worker.binary(&arch)?;
        // hash the installed worker itself; a marker file could be stale.
        let installed = self
            .exec(
                pod,
                &["sh", "-c", "sha256sum /ev/ev 2>/dev/null || true"],
                None,
            )
            .map(|out| {
                String::from_utf8_lossy(&out)
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_owned()
            })?;
        if installed != binary.sha256 {
            progress("Placing the ev worker in the pod");
            let mut file = std::fs::File::open(&binary.path)?;
            let script = "cat > /ev/ev.tmp && chmod 755 /ev/ev.tmp && mv /ev/ev.tmp /ev/ev";
            self.exec_with(pod, &["sh", "-c", script], Some(&mut file))?;
        }
        Ok(uid)
    }

    /// Whether the workspace was already filled.
    pub fn unpacked(&self, pod: &Pod) -> Result<bool> {
        let out = self.exec(
            pod,
            &[
                "sh",
                "-c",
                &format!("test -e {UNPACKED} && echo yes || true"),
            ],
            None,
        )?;
        Ok(String::from_utf8_lossy(&out).trim() == "yes")
    }

    /// Fill the workspace from a tar stream, once.
    pub fn unpack(&self, pod: &Pod, archive: &mut dyn Read) -> Result<()> {
        let workspace = path(&pod.workspace)?;
        self.exec_with(
            pod,
            &["/ev/ev", "worker", "unpack", workspace, UNPACKED],
            Some(archive),
        )
        .map(drop)
    }

    /// A connection to the pod's worker: a `kubectl exec` relaying its socket.
    pub fn connect(&self, pod: &Pod) -> io::Result<(Child, ChildStdout, std::process::ChildStdin)> {
        let mut command = self.command(pod);
        command
            .args(["exec", "--stdin", &pod.name, "--container", "work", "--"])
            .args(["/ev/ev", "worker", "connect", SOCKET])
            .stdin(Stdio::piped())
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

    /// Stop the pod's shells and hand its workspace to `consume` as a tar
    /// stream. The call fails if `consume` fails or the pack does not finish
    /// cleanly, so a caller commits what it read only on success.
    pub fn pack(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let workspace = path(&pod.workspace)?;
        self.stream(pod, &["pack", workspace, SOCKET], consume)
            .map_err(|error| Error(format!("packing the workspace failed: {}", error.0)))
    }

    /// Hand the workspace to `consume` as a tar stream while the pod keeps
    /// running, as between turns.
    pub fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let workspace = path(&pod.workspace)?;
        // a pod placed by an older ev has no snapshot command; it fails each
        // time and changes nothing.
        self.stream(pod, &["snapshot", workspace], consume)
            .map_err(|error| Error(format!("copying the workspace failed: {}", error.0)))
    }

    /// Run `ev worker` with `args` in the pod and hand its output to
    /// `consume`; fails unless both finish cleanly.
    fn stream(
        &self,
        pod: &Pod,
        args: &[&str],
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let mut command = self.command(pod);
        command
            .args(["exec", &pod.name, "--container", "work", "--"])
            .args(["/ev/ev", "worker"])
            .args(args);
        let mut child = spawn(&mut command)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error("no output pipe".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error("no error pipe".into()))?;
        let errors = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = (&mut stderr).take(64 << 10).read_to_end(&mut bytes);
            bytes
        });
        let watchdog = Watchdog::start(child.id());
        let consumed = consume(&mut Touching {
            inner: &mut stdout,
            activity: watchdog.activity.clone(),
        });
        drop(watchdog);
        if consumed.is_err() {
            // whatever the pod still sends is not wanted.
            let _ = child.kill();
        }
        drop(stdout);
        let status = wait_for(&mut child, Duration::from_secs(30))?;
        let errors = errors.join().unwrap_or_default();
        consumed.map_err(|error| Error(format!("reading the workspace failed: {error}")))?;
        if !status.success() {
            return Err(Error(failure(&errors)));
        }
        Ok(())
    }

    /// Whether `worker` is installed and the pod's context answers, before a
    /// session records anything.
    pub fn check(&self, pod: &Pod, worker: &Worker) -> Result<()> {
        worker.check()?;
        self.run(
            pod,
            &[
                "get",
                "namespace",
                &pod.namespace,
                "--ignore-not-found",
                "--output",
                "name",
            ],
            None,
        )
        .map(drop)
        .map_err(|error| {
            // a mistyped context is the common case; name the real ones.
            let known = self
                .run(pod, &["config", "get-contexts", "--output", "name"], None)
                .map(|names| {
                    String::from_utf8_lossy(&names)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let known = if known.is_empty() {
                String::new()
            } else {
                format!("; contexts: {known}")
            };
            Error(format!(
                "cannot reach context {}: {error}{known}",
                pod.context
            ))
        })
    }

    /// The pod's UID, or `None` when it does not exist.
    /// The pod's UID while it can run tools; `None` when it is gone, has
    /// stopped (as an evicted pod does, keeping its object), or is being
    /// deleted.
    pub fn uid(&self, pod: &Pod) -> Result<Option<String>> {
        let Some(value) = self.lookup(pod)? else {
            return Ok(None);
        };
        let stopped = matches!(
            value["status"]["phase"].as_str(),
            Some("Failed" | "Succeeded")
        );
        if stopped || !value["metadata"]["deletionTimestamp"].is_null() {
            return Ok(None);
        }
        Ok(value["metadata"]["uid"].as_str().map(str::to_owned))
    }

    /// Whether any pod holds the name, running or not.
    pub fn exists(&self, pod: &Pod) -> Result<bool> {
        Ok(self.lookup(pod)?.is_some())
    }

    /// The pod's object, refusing one of another session.
    fn lookup(&self, pod: &Pod) -> Result<Option<Value>> {
        let out = self.run(
            pod,
            &[
                "get",
                "pod",
                &pod.name,
                "--ignore-not-found",
                "--output",
                "json",
            ],
            None,
        )?;
        if out.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        let value: Value = serde_json::from_slice(&out).map_err(|e| Error(e.to_string()))?;
        if value["metadata"]["labels"]["ev.session"] != json!(pod.session) {
            return Err(Error(format!(
                "pod {} exists but belongs to another session; remove it or choose another namespace",
                pod.name
            )));
        }
        Ok(Some(value))
    }

    pub fn delete(&self, pod: &Pod) -> Result<()> {
        if !self.exists(pod)? {
            return Ok(());
        }
        self.run(
            pod,
            &[
                "delete",
                "pod",
                &pod.name,
                "--ignore-not-found",
                "--wait=false",
            ],
            None,
        )
        .map(drop)
    }

    fn wait_running(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let deadline = Instant::now() + START;
        let mut reported = String::new();
        loop {
            let out = self.run(pod, &["get", "pod", &pod.name, "--output", "json"], None)?;
            let value: Value = serde_json::from_slice(&out).map_err(|e| Error(e.to_string()))?;
            let phase = value["status"]["phase"].as_str().unwrap_or("");
            if let Some(state) = value["status"]["containerStatuses"]
                .as_array()
                .and_then(|statuses| statuses.first())
                .map(|status| &status["state"])
            {
                if state["running"].is_object() {
                    return value["metadata"]["uid"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| Error("the pod has no UID".into()));
                }
                let reason = state["waiting"]["reason"].as_str().unwrap_or("");
                if STUCK.contains(&reason) {
                    return Err(Error(format!(
                        "pod {} cannot start: {reason}: {}",
                        pod.name,
                        state["waiting"]["message"].as_str().unwrap_or("")
                    )));
                }
            }
            // a pod no node can take may wait for a node to appear; say why.
            if let Some(unscheduled) = value["status"]["conditions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|c| c["type"] == "PodScheduled" && c["status"] == "False")
            {
                let message = unscheduled["message"].as_str().unwrap_or("").to_owned();
                // a missing claim never appears by waiting; nodes may.
                if message.contains("persistentvolumeclaim \"") && message.contains("not found") {
                    return Err(Error(format!(
                        "pod {} cannot start: {message}; create the claim or change the context's mounts",
                        pod.name
                    )));
                }
                if !message.is_empty() && message != reported {
                    progress(&format!("Waiting for a node: {message}"));
                    reported = message;
                }
            }
            if matches!(phase, "Failed" | "Succeeded") {
                return Err(Error(format!("pod {} stopped ({phase})", pod.name)));
            }
            if cancelled() {
                return Err(Error("pod start cancelled".into()));
            }
            if Instant::now() > deadline {
                return Err(Error(format!("pod {} did not start in time", pod.name)));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn exec(&self, pod: &Pod, command: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut input = input;
        self.exec_with(
            pod,
            command,
            input.as_mut().map(|bytes| bytes as &mut dyn Read),
        )
    }

    fn exec_with(
        &self,
        pod: &Pod,
        command: &[&str],
        input: Option<&mut dyn Read>,
    ) -> Result<Vec<u8>> {
        let mut args = vec!["exec"];
        if input.is_some() {
            args.push("--stdin");
        }
        args.extend([pod.name.as_str(), "--container", "work", "--"]);
        args.extend(command);
        self.run_with(pod, &args, input)
    }
}

/// The static `ev` placed in pods, per Linux architecture.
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

    /// Whether a worker is installed at all, before a pod is created.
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

/// The pod a session runs in: hardened defaults, no service account, and two
/// empty directories.
pub fn manifest(pod: &Pod) -> Value {
    let workspace = pod.workspace.to_string_lossy();
    let mut mounts = vec![
        json!({"name": "workspace", "mountPath": workspace}),
        json!({"name": "ev", "mountPath": "/ev"}),
    ];
    let mut volumes = vec![
        json!({"name": "workspace", "emptyDir": {"sizeLimit": pod.limits.disk}}),
        json!({"name": "ev", "emptyDir": {"sizeLimit": "1Gi"}}),
    ];
    for (n, (path, claim)) in pod.mounts.iter().enumerate() {
        let name = format!("mount-{n}");
        mounts.push(json!({"name": name, "mountPath": path}));
        volumes.push(json!({"name": name, "persistentVolumeClaim": {"claimName": claim}}));
    }
    let mut manifest = json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": pod.name,
            "namespace": pod.namespace,
            "labels": {"app.kubernetes.io/managed-by": "ev", "ev.session": pod.session},
        },
        "spec": {
            "restartPolicy": "Never",
            "automountServiceAccountToken": false,
            "enableServiceLinks": false,
            "terminationGracePeriodSeconds": 5,
            "securityContext": {"seccompProfile": {"type": "RuntimeDefault"}},
            "containers": [{
                "name": "work",
                "image": pod.image,
                "workingDir": workspace,
                "env": pod.environment.iter()
                    .map(|(name, value)| json!({"name": name, "value": value}))
                    // nproc reports the node's processors; this makes it, and
                    // so make -j$(nproc), honor the pod's CPU limit.
                    .chain([json!({"name": "OMP_NUM_THREADS", "valueFrom": {
                        "resourceFieldRef": {"resource": "limits.cpu"}}})])
                    .collect::<Vec<_>>(),
                "command": ["sh", "-c",
                    "until [ -x /ev/ev ]; do sleep 1; done; exec /ev/ev worker serve --socket /ev/sock \"$0\"",
                    workspace],
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "capabilities": {"drop": ["NET_RAW"]},
                },
                "resources": {
                    "requests": {"cpu": "100m", "memory": "256Mi"},
                    "limits": {
                        "cpu": pod.limits.cpu,
                        "memory": pod.limits.memory,
                        "ephemeral-storage": pod.limits.disk,
                    },
                },
                "volumeMounts": mounts,
            }],
            "volumes": volumes,
        },
    });
    // placement only: the settings that allow these fields check them.
    for (field, value) in &pod.spec {
        manifest["spec"][field] = value.clone();
    }
    manifest
}

/// Start `command`, retrying briefly while its executable is busy: a file
/// just written, as kubectl replaced by an upgrade, can be held open for
/// writing by another process's fork for a moment.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            spawned => return spawned,
        }
    }
}

/// How long a kubectl stream may make no progress before it is killed, as
/// when a node stops answering without closing the connection.
const IDLE: Duration = Duration::from_mins(5);

/// Kills a process that makes no progress for [`IDLE`]; dropping it stops
/// watching.
struct Watchdog {
    activity: std::sync::Arc<Activity>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// When a watched stream last moved, in milliseconds since it started.
struct Activity {
    start: Instant,
    last: std::sync::atomic::AtomicU64,
}

impl Activity {
    fn touch(&self) {
        let now = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.store(now, std::sync::atomic::Ordering::Relaxed);
    }
    fn idle(&self) -> Duration {
        let last = self.last.load(std::sync::atomic::Ordering::Relaxed);
        self.start
            .elapsed()
            .saturating_sub(Duration::from_millis(last))
    }
}

impl Watchdog {
    fn start(pid: u32) -> Self {
        use std::sync::atomic::Ordering;
        let activity = std::sync::Arc::new(Activity {
            start: Instant::now(),
            last: std::sync::atomic::AtomicU64::new(0),
        });
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (activity, done) = (activity.clone(), done.clone());
            std::thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    if activity.idle() > IDLE {
                        if let Ok(pid) = i32::try_from(pid) {
                            let _ = nix::sys::signal::kill(
                                nix::unistd::Pid::from_raw(pid),
                                nix::sys::signal::Signal::SIGKILL,
                            );
                        }
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
        }
        Self { activity, done }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Records progress on every read.
struct Touching<R> {
    inner: R,
    activity: std::sync::Arc<Activity>,
}

impl<R: Read> Read for Touching<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.activity.touch();
        Ok(count)
    }
}

/// Wait for `child`, killing it after `limit`.
fn wait_for(child: &mut Child, limit: Duration) -> io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn path(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error("the workspace path is not UTF-8".into()))
}

/// The useful line of kubectl's error output.
fn failure(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("kubectl failed");
    line.trim().chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn manifests_are_hardened_and_mount_the_workspace_at_its_server_path() {
        let pod = Pod {
            context: "kind-ev".into(),
            namespace: "ev".into(),
            name: "ev-abc".into(),
            image: "buildpack-deps:stable-scm".into(),
            session: "abc".into(),
            workspace: "/state/volumes/live/h/data".into(),
            limits: Limits::default(),
            environment: BTreeMap::from([("GIT_AUTHOR_NAME".into(), "Ada".into())]),
            mounts: BTreeMap::from([("/cache/cargo".into(), "cargo".into())]),
            spec: serde_json::Map::from_iter([("runtimeClassName".into(), json!("gvisor"))]),
        };
        let value = manifest(&pod);
        let spec = &value["spec"];
        assert_eq!(spec["runtimeClassName"], "gvisor");
        assert_eq!(
            spec["containers"][0]["env"][0],
            json!({"name": "GIT_AUTHOR_NAME", "value": "Ada"})
        );
        assert_eq!(
            spec["containers"][0]["env"][1]["valueFrom"]["resourceFieldRef"]["resource"],
            "limits.cpu"
        );
        assert_eq!(
            spec["containers"][0]["volumeMounts"][2],
            json!({"name": "mount-0", "mountPath": "/cache/cargo"})
        );
        assert_eq!(
            spec["volumes"][2],
            json!({"name": "mount-0", "persistentVolumeClaim": {"claimName": "cargo"}})
        );
        assert_eq!(spec["automountServiceAccountToken"], false);
        assert_eq!(spec["enableServiceLinks"], false);
        assert_eq!(spec["restartPolicy"], "Never");
        let container = &spec["containers"][0];
        assert_eq!(
            container["securityContext"]["allowPrivilegeEscalation"],
            false
        );
        assert_eq!(container["workingDir"], "/state/volumes/live/h/data");
        assert_eq!(
            container["volumeMounts"][0]["mountPath"],
            "/state/volumes/live/h/data"
        );
        assert_eq!(container["command"][3], "/state/volumes/live/h/data");
        assert_eq!(value["metadata"]["labels"]["ev.session"], "abc");
    }

    #[test]
    fn failures_keep_the_last_message() {
        assert_eq!(
            failure(b"warning\nError from server (Forbidden): pods is forbidden\n\n"),
            "Error from server (Forbidden): pods is forbidden"
        );
    }

    #[test]
    fn an_unknown_context_names_the_known_ones() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        std::fs::write(
            &program,
            "#!/bin/sh\ncase \"$*\" in\n*get-contexts*) printf 'kind-ev\\nprod\\n' ;;\n*) echo 'error: context \"kind-nope\" does not exist' >&2; exit 1 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pod = Pod {
            context: "kind-nope".into(),
            namespace: "ev".into(),
            name: "ev-abc".into(),
            image: "rust:1".into(),
            session: "abc".into(),
            workspace: "/work".into(),
            limits: Limits::default(),
            environment: BTreeMap::new(),
            mounts: BTreeMap::new(),
            spec: serde_json::Map::new(),
        };
        let worker = Worker {
            path: Some("/ev".into()),
            bundle: String::new(),
        };
        let error = Kubectl::new(&program).check(&pod, &worker).unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("does not exist; contexts: kind-ev, prod"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_claim_fails_the_start_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        let pending = json!({"metadata": {"uid": "u"}, "status": {"phase": "Pending",
            "conditions": [{"type": "PodScheduled", "status": "False",
                "message": "0/1 nodes are available: persistentvolumeclaim \"nope\" not found."}]}});
        std::fs::write(
            &program,
            format!("#!/bin/sh\ncat <<'JSON'\n{pending}\nJSON\n"),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pod = Pod {
            context: "kind-ev".into(),
            namespace: "ev".into(),
            name: "ev-abc".into(),
            image: "rust:1".into(),
            session: "abc".into(),
            workspace: "/work".into(),
            limits: Limits::default(),
            environment: BTreeMap::new(),
            mounts: BTreeMap::from([("/nope".into(), "nope".into())]),
            spec: serde_json::Map::new(),
        };
        let started = Instant::now();
        let error = Kubectl::new(&program)
            .wait_running(&pod, &|_| {}, &|| false)
            .unwrap_err();
        assert!(error.to_string().contains("create the claim"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    fn streaming_kubectl(script: &str) -> (tempfile::TempDir, Kubectl, Pod) {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pod = Pod {
            context: "kind-ev".into(),
            namespace: "ev".into(),
            name: "ev-abc".into(),
            image: "rust:1".into(),
            session: "abc".into(),
            workspace: "/work with spaces".into(),
            limits: Limits::default(),
            environment: BTreeMap::new(),
            mounts: BTreeMap::new(),
            spec: serde_json::Map::new(),
        };
        (dir, Kubectl::new(program), pod)
    }

    #[test]
    fn oversized_kubectl_output_is_refused_not_cut() {
        let (_dir, kubectl, pod) =
            streaming_kubectl("head -c 1048577 /dev/zero; head -c 65536 /dev/zero; exit 0");
        let error = kubectl.run(&pod, &["get"], None).unwrap_err();
        assert!(error.to_string().contains("more than 1024 KiB"), "{error}");
        let (_dir, kubectl, pod) = streaming_kubectl("head -c 1048576 /dev/zero; exit 0");
        assert_eq!(kubectl.run(&pod, &["get"], None).unwrap().len(), 1 << 20);
    }

    #[test]
    fn a_stream_succeeds_when_consumer_and_command_succeed() {
        let (_dir, kubectl, pod) = streaming_kubectl("printf 'workspace archive'; exit 0");
        let mut bytes = Vec::new();
        kubectl
            .stream(&pod, &["snapshot", "/work"], &mut |reader| {
                reader.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                Ok(())
            })
            .unwrap();
        assert_eq!(bytes, b"workspace archive");
    }

    #[test]
    fn a_stream_reports_command_failure_after_consuming_output() {
        let (_dir, kubectl, pod) = streaming_kubectl(
            "printf 'partial archive'; echo 'archive command failed' >&2; exit 7",
        );
        let mut bytes = Vec::new();
        let error = kubectl
            .stream(&pod, &["snapshot", "/work"], &mut |reader| {
                reader.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(bytes, b"partial archive");
        assert!(
            error.to_string().contains("archive command failed"),
            "{error}"
        );
    }

    #[test]
    fn a_failed_stream_consumer_does_not_wait_for_the_command() {
        // exec keeps the sleeper as the child, with no orphan holding stderr.
        let (_dir, kubectl, pod) = streaming_kubectl("printf x; exec sleep 30");
        let started = Instant::now();
        let error = kubectl
            .stream(&pod, &["snapshot", "/work"], &mut |reader| {
                let mut byte = [0];
                reader.read_exact(&mut byte).map_err(|e| e.to_string())?;
                Err("consumer rejected archive".into())
            })
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            error.to_string().contains("consumer rejected archive"),
            "{error}"
        );
    }

    #[test]
    fn pack_and_snapshot_run_their_worker_commands() {
        let (_dir, kubectl, pod) = streaming_kubectl("printf '%s\\n' \"$@\"");
        for operation in ["pack", "snapshot"] {
            let mut arguments = String::new();
            let mut consume = |reader: &mut dyn Read| {
                reader
                    .read_to_string(&mut arguments)
                    .map_err(|e| e.to_string())?;
                Ok(())
            };
            match operation {
                "pack" => kubectl.pack(&pod, &mut consume),
                _ => kubectl.snapshot(&pod, &mut consume),
            }
            .unwrap();
            let mut expected = vec![
                "--context",
                "kind-ev",
                "--namespace",
                "ev",
                "exec",
                "ev-abc",
                "--container",
                "work",
                "--",
                "/ev/ev",
                "worker",
                operation,
                "/work with spaces",
            ];
            if operation == "pack" {
                expected.push("/ev/sock");
            }
            assert_eq!(arguments.lines().collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn an_evicted_pod_is_gone_but_still_holds_its_name() {
        let evicted = json!({"metadata": {"uid": "u1", "labels": {"ev.session": "abc"}},
            "status": {"phase": "Failed", "reason": "Evicted"}});
        let (_dir, kubectl, mut pod) = streaming_kubectl(&format!("cat <<'JSON'\n{evicted}\nJSON"));
        pod.session = "abc".into();
        assert_eq!(kubectl.uid(&pod).unwrap(), None);
        assert!(kubectl.exists(&pod).unwrap());
    }
}
