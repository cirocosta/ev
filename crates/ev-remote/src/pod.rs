//! Pods that run a session's tools, driven through `kubectl` so any
//! kubeconfig context, credential plugin and cluster works unchanged.
//!
//! A session's pod runs the image the session chose with two empty
//! directories: the workspace, mounted at the same absolute path as the
//! session's volume on the server, and `/ev`, where the server places a
//! static `ev` that serves the tools on a Unix socket. The pod's command waits
//! for that binary, so any image with a shell works and nothing is published.
//! [`Kubectl`] creates, finds, and deletes pods; [`compute::Instance`] places
//! the worker and moves the workspace through `kubectl exec`.
use crate::compute::{self, Error, Exec, Instance, Result, Worker};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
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

pub use crate::compute::spawn;

/// Where a pod keeps ev's worker: an empty directory of its own.
pub const HOME: &str = "/ev";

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

    /// The pod as an instance ev runs its worker in.
    fn instance<'a>(&'a self, pod: &'a Pod) -> Instance<'a, InPod<'a>> {
        Instance::new(InPod { kubectl: self, pod }, "pod", HOME, &pod.workspace)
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
        self.instance(pod).place(worker, progress)?;
        Ok(uid)
    }

    /// Whether the workspace was already filled.
    pub fn unpacked(&self, pod: &Pod) -> Result<bool> {
        self.instance(pod).unpacked()
    }

    /// Fill the workspace from a tar stream, once.
    pub fn unpack(&self, pod: &Pod, archive: &mut dyn Read) -> Result<()> {
        self.instance(pod).unpack(archive)
    }

    /// A connection to the pod's worker: a `kubectl exec` relaying its socket.
    pub fn connect(&self, pod: &Pod) -> io::Result<(Child, ChildStdout, ChildStdin)> {
        self.instance(pod).connect()
    }

    /// Stop the pod's shells and hand its workspace to `consume` as a tar
    /// stream; see [`Instance::pack`].
    pub fn pack(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        self.instance(pod).pack(consume)
    }

    /// Hand the workspace to `consume` as a tar stream while the pod keeps
    /// running, as between turns.
    pub fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        self.instance(pod).snapshot(consume)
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

    /// Wait up to `wait` for no pod to hold the name, as after a delete,
    /// watching rather than polling; whether the name is free.
    pub fn gone(&self, pod: &Pod, wait: Duration) -> Result<bool> {
        let timeout = format!("--timeout={}s", wait.as_secs().max(1));
        let target = format!("pod/{}", pod.name);
        match self.run(pod, &["wait", "--for=delete", &target, &timeout], None) {
            Ok(_) => Ok(true),
            Err(error) if error.0.contains("timed out") => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// kubectl on the pod's context and namespace.
    fn command(&self, pod: &Pod) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(["--context", &pod.context, "--namespace", &pod.namespace])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Run a kubectl command that talks to the cluster, not to the pod.
    fn run(&self, pod: &Pod, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut command = self.command(pod);
        // a cluster that stopped answering fails the call instead of holding
        // it. commands in the pod go through InPod without this limit; they
        // last as long as the command.
        command.arg("--request-timeout=60s").args(args);
        let mut input = input;
        compute::run(command, input.as_mut().map(|bytes| bytes as &mut dyn Read))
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
}

/// Commands in the work container of one pod.
struct InPod<'a> {
    kubectl: &'a Kubectl,
    pod: &'a Pod,
}

impl Exec for InPod<'_> {
    fn exec(&self, argv: &[&str], stdin: bool) -> Command {
        let mut command = self.kubectl.command(self.pod);
        command.arg("exec");
        if stdin {
            command.arg("--stdin");
        }
        command
            .args([self.pod.name.as_str(), "--container", "work", "--"])
            .args(argv);
        command
    }
}

/// The pod a session runs in: hardened defaults, no service account, and two
/// empty directories.
pub fn manifest(pod: &Pod) -> Value {
    let workspace = pod.workspace.to_string_lossy();
    let (worker, socket) = (compute::worker(HOME), compute::socket(HOME));
    // the pod waits for the server to place its worker, then serves on.
    let serve = format!(
        "until [ -x {worker} ]; do sleep 1; done; exec {worker} worker serve --socket {socket} \"$0\""
    );
    let mut mounts = vec![
        json!({"name": "workspace", "mountPath": workspace}),
        json!({"name": "ev", "mountPath": HOME}),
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
                "command": ["sh", "-c", serve, workspace],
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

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
    fn an_unknown_context_names_the_known_ones() {
        let (_dir, kubectl, mut pod) = streaming_kubectl(
            "case \"$*\" in\n*get-contexts*) printf 'kind-ev\\nprod\\n' ;;\n*) echo 'error: context \"kind-nope\" does not exist' >&2; exit 1 ;;\nesac",
        );
        pod.context = "kind-nope".into();
        let worker = Worker {
            path: Some("/ev".into()),
            bundle: String::new(),
        };
        let error = kubectl.check(&pod, &worker).unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("does not exist; contexts: kind-ev, prod"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_claim_fails_the_start_at_once() {
        let pending = json!({"metadata": {"uid": "u"}, "status": {"phase": "Pending",
            "conditions": [{"type": "PodScheduled", "status": "False",
                "message": "0/1 nodes are available: persistentvolumeclaim \"nope\" not found."}]}});
        let (_dir, kubectl, mut pod) = streaming_kubectl(&format!("cat <<'JSON'\n{pending}\nJSON"));
        pod.mounts = BTreeMap::from([("/nope".into(), "nope".into())]);
        let started = Instant::now();
        let error = kubectl.wait_running(&pod, &|_| {}, &|| false).unwrap_err();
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

    /// A kubectl that logs each call's arguments, one per line and ending
    /// with `@end`, and answers like a cluster with no namespace at first.
    fn logging_kubectl() -> (tempfile::TempDir, Kubectl, Pod) {
        let running = json!({"metadata": {"uid": "u1", "labels": {"ev.session": "abc"}},
            "status": {"phase": "Running", "containerStatuses": [{"state": {"running": {}}}]}});
        let (dir, _, mut pod) = streaming_kubectl("");
        let root = dir.path().display().to_string();
        let script = format!(
            r#"#!/bin/sh
d='{root}'
{{ printf '%s\n' "$@"; echo @end; }} >> "$d/log"
case "$*" in
*"apply --filename -"*)
  if [ ! -e "$d/namespace" ]; then
    echo 'Error from server (NotFound): namespaces "ev" not found' >&2; exit 1
  fi
  cat > "$d/manifest"; touch "$d/created" ;;
*"create namespace ev"*) touch "$d/namespace" ;;
*"--ignore-not-found --output json"*) [ -e "$d/created" ] && cat "$d/pod" ;;
*"get pod ev-abc --output json"*) cat "$d/pod" ;;
*"-- uname -m"*) echo x86_64 ;;
*"sha256sum"*) [ -e "$d/placed" ] && cat "$d/placed" ;;
*"cat > /ev/ev.tmp"*) cat > "$d/worker"; echo "$(cat '{root}/sha') /ev/ev" > "$d/placed" ;;
esac
exit 0
"#
        );
        let program = dir.path().join("kubectl");
        std::fs::write(&program, script).unwrap();
        std::fs::write(dir.path().join("pod"), running.to_string()).unwrap();
        pod.workspace = "/work".into();
        (dir, Kubectl::new(program), pod)
    }

    fn calls(dir: &Path) -> Vec<String> {
        let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        let calls = log
            .split("@end\n")
            .filter(|call| !call.is_empty())
            .map(|call| call.lines().collect::<Vec<_>>().join(" "))
            .collect();
        let _ = std::fs::remove_file(dir.join("log"));
        calls
    }

    #[test]
    fn start_creates_the_namespace_and_pod_then_places_the_worker_once() {
        let (dir, kubectl, pod) = logging_kubectl();
        let binary = dir.path().join("ev-linux");
        std::fs::write(&binary, b"the static worker").unwrap();
        let sha = crate::bundle::hash(&binary).unwrap();
        std::fs::write(dir.path().join("sha"), &sha).unwrap();
        let worker = Worker {
            path: Some(binary),
            bundle: String::new(),
        };
        let lines = std::sync::Mutex::new(Vec::new());
        let progress = |line: &str| lines.lock().unwrap().push(line.to_owned());
        assert_eq!(
            kubectl.start(&pod, &worker, &progress, &|| false).unwrap(),
            "u1"
        );
        let cluster = "--context kind-ev --namespace ev --request-timeout=60s";
        let exec = "--context kind-ev --namespace ev exec";
        assert_eq!(
            calls(dir.path()),
            [
                format!("{cluster} get pod ev-abc --ignore-not-found --output json"),
                format!("{cluster} apply --filename -"),
                format!("{cluster} create namespace ev"),
                format!("{cluster} apply --filename -"),
                format!("{cluster} get pod ev-abc --output json"),
                format!("{exec} ev-abc --container work -- uname -m"),
                format!(
                    "{exec} ev-abc --container work -- sh -c sha256sum /ev/ev 2>/dev/null || true"
                ),
                format!(
                    "{exec} --stdin ev-abc --container work -- sh -c cat > /ev/ev.tmp && chmod 755 /ev/ev.tmp && mv /ev/ev.tmp /ev/ev"
                ),
            ]
        );
        assert_eq!(
            std::fs::read(dir.path().join("worker")).unwrap(),
            b"the static worker"
        );
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("manifest")).unwrap()).unwrap();
        assert_eq!(manifest, super::manifest(&pod));
        assert_eq!(
            *lines.lock().unwrap(),
            [
                "Creating pod ev/ev-abc on kind-ev",
                "Creating namespace ev",
                "Starting rust:1 (the first pull of an image can take minutes)",
                "Placing the ev worker in the pod",
            ]
        );

        // a running pod with the same worker is only looked up and checked.
        kubectl.start(&pod, &worker, &|_| {}, &|| false).unwrap();
        assert_eq!(
            calls(dir.path()),
            [
                format!("{cluster} get pod ev-abc --ignore-not-found --output json"),
                format!("{cluster} get pod ev-abc --output json"),
                format!("{exec} ev-abc --container work -- uname -m"),
                format!(
                    "{exec} ev-abc --container work -- sh -c sha256sum /ev/ev 2>/dev/null || true"
                ),
            ]
        );
    }

    #[test]
    fn workspace_commands_run_the_worker_through_exec() {
        let (dir, kubectl, pod) = logging_kubectl();
        assert!(!kubectl.unpacked(&pod).unwrap());
        kubectl.unpack(&pod, &mut b"archive".as_slice()).unwrap();
        let (mut child, _, _) = kubectl.connect(&pod).unwrap();
        child.wait().unwrap();
        kubectl.delete(&pod).unwrap();
        let exec = "--context kind-ev --namespace ev exec";
        assert_eq!(
            calls(dir.path()),
            [
                format!("{exec} ev-abc --container work -- sh -c test -e /ev/unpacked && echo yes || true"),
                format!("{exec} --stdin ev-abc --container work -- /ev/ev worker unpack /work /ev/unpacked"),
                format!("{exec} --stdin ev-abc --container work -- /ev/ev worker connect /ev/sock"),
                // nothing holds the name, so nothing is deleted.
                "--context kind-ev --namespace ev --request-timeout=60s get pod ev-abc --ignore-not-found --output json".into(),
            ]
        );
    }

    #[test]
    fn a_missing_kubectl_names_the_program() {
        let (_dir, _, pod) = streaming_kubectl("");
        let error = Kubectl::new("/nonexistent/kubectl").uid(&pod).unwrap_err();
        assert!(
            error.0.starts_with("cannot run /nonexistent/kubectl: ")
                && error.0.ends_with("; install it on the server"),
            "{error}"
        );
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
    fn gone_waits_for_deletion_and_tells_a_timeout_from_a_failure() {
        for (script, expected) in [
            ("exit 0", Some(true)),
            (
                "echo 'error: timed out waiting for the condition on pods/ev-abc' >&2; exit 1",
                Some(false),
            ),
            (
                "echo 'error: You must be logged in to the server' >&2; exit 1",
                None,
            ),
        ] {
            let (_dir, kubectl, pod) = streaming_kubectl(script);
            let gone = kubectl.gone(&pod, Duration::from_secs(5));
            assert_eq!(gone.ok(), expected, "{script}");
        }
        let (_dir, kubectl, pod) = streaming_kubectl("printf '%s\\n' \"$@\" >&2; exit 1");
        let error = kubectl.gone(&pod, Duration::from_secs(5)).unwrap_err();
        assert!(error.to_string().contains("--timeout=5s"), "{error}");
    }

    #[test]
    fn a_stream_reports_command_failure_after_consuming_output() {
        let (_dir, kubectl, pod) = streaming_kubectl(
            "printf 'partial archive'; echo 'archive command failed' >&2; exit 7",
        );
        let mut bytes = Vec::new();
        let error = kubectl
            .snapshot(&pod, &mut |reader| {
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
            .snapshot(&pod, &mut |reader| {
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
