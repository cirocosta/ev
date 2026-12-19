//! Sessions whose tools run in a pod of their own: a Kubernetes pod, a
//! Docker container, or a directory on a machine reached over SSH. The
//! server keeps the journal, model calls, credentials and approvals; the
//! pod runs the core tools in a copy of the session's volume, which comes
//! back after each turn and when the session closes. Plugging in compute
//! means having a kubeconfig or Docker context, or an SSH host.
use crate::error::dirty_as_conflict;
use crate::journal::AppendClass;
use crate::lifecycle::validate_history;
use crate::{ErrorCode, Manager, PathBuf, Result, Session, SessionError, Value, json, lock, text};
use ev_remote::compute::{self, Limits, Pod, Provider, Providers, SSH, Started, Worker};
use ev_tools::worker::Link;
use std::collections::BTreeMap;
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The image a pod runs when neither the request nor settings name one: it
/// has bash, git and common build tools.
pub const IMAGE: &str = "buildpack-deps:stable";
pub const NAMESPACE: &str = "ev";
/// The most a pod's workspace may bring back when its disk limit cannot be
/// read.
const PACK_LIMIT: u64 = 64 << 30;

/// Where pods run. The server drives clusters and engines through kubectl
/// and docker; tests substitute a local directory.
pub trait Pods: Send + Sync {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn microvm_spec(&self, _pool: &str) -> Option<ev_protocol::MicrovmSpec> {
        None
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn admit_microvm(&self, _pool: &str, _definition: &Value) -> Result<ev_protocol::MicrovmSpec> {
        Err(SessionError::unavailable(
            "MicroVM pool has no configured owner",
        ))
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn finish_microvm(
        &self,
        _pod: &Pod,
        _uid: &str,
        _commit: &mut dyn FnMut(&mut dyn Read) -> Result<()>,
    ) -> Result<()> {
        Err(SessionError::unavailable("no microVM finalizer"))
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn microvm_final_pending(&self, _pod: &Pod, _uid: &str) -> Result<bool> {
        Ok(false)
    }

    /// Create the pod if needed, wait for it, and place its worker; returns
    /// the pod's UID and whether its workspace was filled. Safe to repeat.
    fn start(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Started>;
    fn unpack(&self, pod: &Pod, archive: &mut dyn Read) -> std::result::Result<(), String>;
    fn unpack_with_cancel(
        &self,
        pod: &Pod,
        archive: &mut dyn Read,
        _cancelled: &dyn Fn() -> bool,
    ) -> std::result::Result<(), String> {
        self.unpack(pod, archive)
    }
    fn connect(&self, pod: &Pod) -> io::Result<Link>;
    /// The UID of the pod while it can run tools; `None` once it is gone,
    /// stopped, or being deleted.
    fn uid(&self, pod: &Pod) -> std::result::Result<Option<String>, String>;
    /// Wait up to `wait` for no pod, running or not, to hold the name;
    /// whether it is free.
    fn gone(&self, pod: &Pod, wait: Duration) -> std::result::Result<bool, String>;
    /// Stop the pod's shells and hand its workspace's tar stream to
    /// `consume`; fails unless both finish cleanly.
    fn pack(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String>;
    /// Hand the workspace's tar stream to `consume` while the pod runs on.
    fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String>;
    fn delete(&self, pod: &Pod) -> std::result::Result<(), String>;
    /// Whether the worker is installed and the pod's context and namespace
    /// can be reached, before anything is copied or recorded.
    fn check(&self, pod: &Pod) -> std::result::Result<(), String>;
    /// The session's own directory in its instance, when the pod's
    /// provider gives it one: the pod's home, holding its workspace. `None`
    /// keeps the workspace at the session volume's path.
    fn directory(&self, _pod: &Pod) -> std::result::Result<Option<String>, String> {
        Ok(None)
    }
}

/// Pods on the clusters and engines of the server's kubeconfig and Docker
/// contexts, each through the provider it records.
pub struct Compute {
    providers: Providers,
    worker: Worker,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    microvm: microvm_startup::MicrovmPools,
}

impl Compute {
    pub fn installed() -> Self {
        Self {
            providers: Providers::default(),
            worker: Worker::installed(),
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            microvm: microvm_startup::MicrovmPools::default(),
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn with_microvm(state: &Path, compute: Option<&Value>) -> Self {
        Self {
            microvm: microvm_startup::MicrovmPools::open(state, compute),
            ..Self::installed()
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn vm(&self, pod: &Pod) -> std::result::Result<&microvm::Microvm, String> {
        self.microvm.backend(&pod.context).ok_or_else(|| {
            "recorded microVM pool is unavailable; restore its pinned assets and ledger".into()
        })
    }

    fn provider(&self, pod: &Pod) -> std::result::Result<&dyn Provider, String> {
        self.providers.get(&pod.provider).map_err(|e| e.0)
    }
}

impl Pods for Compute {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn admit_microvm(&self, pool: &str, definition: &Value) -> Result<ev_protocol::MicrovmSpec> {
        self.microvm.admitted(pool, definition).ok_or_else(|| {
            SessionError::unavailable(
                "MicroVM pool has no startup owner with matching pins; check server logs and restart, or name a new pool to change pins",
            )
        })
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn finish_microvm(
        &self,
        pod: &Pod,
        uid: &str,
        commit: &mut dyn FnMut(&mut dyn Read) -> Result<()>,
    ) -> Result<()> {
        self.vm(pod)
            .map_err(SessionError::unavailable)?
            .finish_microvm(pod, uid, commit)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn microvm_final_pending(&self, pod: &Pod, uid: &str) -> Result<bool> {
        self.vm(pod)
            .map_err(SessionError::unavailable)?
            .microvm_final_pending(pod, uid)
    }

    fn unpack_with_cancel(
        &self,
        pod: &Pod,
        archive: &mut dyn Read,
        cancelled: &dyn Fn() -> bool,
    ) -> std::result::Result<(), String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.unpack_with_cancel(pod, archive, cancelled);
        }
        let _ = cancelled;
        self.unpack(pod, archive)
    }

    fn start(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Started> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self
                .vm(pod)
                .map_err(SessionError::unavailable)?
                .start(pod, progress, cancelled);
        }
        let provider = self.provider(pod).map_err(SessionError::unavailable)?;
        compute::start(provider, &self.worker, pod, progress, cancelled)
            .map_err(|error| SessionError::unavailable(error.0))
    }
    fn unpack(&self, pod: &Pod, archive: &mut dyn Read) -> std::result::Result<(), String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.unpack(pod, archive);
        }
        compute::Instance {
            provider: self.provider(pod)?,
            pod,
        }
        .unpack(archive)
        .map_err(|e| e.0)
    }
    fn connect(&self, pod: &Pod) -> io::Result<Link> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod).map_err(io::Error::other)?.connect(pod);
        }
        let provider = self.provider(pod).map_err(io::Error::other)?;
        let (child, stdout, stdin) = compute::Instance { provider, pod }.connect()?;
        Ok(Link {
            reader: Box::new(BufReader::new(stdout)),
            writer: Box::new(stdin),
            guard: Box::new(Reaped(child)),
        })
    }
    fn uid(&self, pod: &Pod) -> std::result::Result<Option<String>, String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.uid(pod);
        }
        self.provider(pod)?.uid(pod).map_err(|e| e.0)
    }
    fn pack(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.pack(pod, consume);
        }
        compute::Instance {
            provider: self.provider(pod)?,
            pod,
        }
        .pack(consume)
        .map_err(|e| e.0)
    }
    fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.snapshot(pod, consume);
        }
        compute::Instance {
            provider: self.provider(pod)?,
            pod,
        }
        .snapshot(consume)
        .map_err(|e| e.0)
    }
    fn delete(&self, pod: &Pod) -> std::result::Result<(), String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.delete(pod);
        }
        self.provider(pod)?.delete(pod).map_err(|e| e.0)
    }
    fn gone(&self, pod: &Pod, wait: Duration) -> std::result::Result<bool, String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.gone(pod, wait);
        }
        self.provider(pod)?.gone(pod, wait).map_err(|e| e.0)
    }
    fn check(&self, pod: &Pod) -> std::result::Result<(), String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.check(pod);
        }
        compute::check(self.provider(pod)?, &self.worker, pod).map_err(|e| e.0)
    }
    fn directory(&self, pod: &Pod) -> std::result::Result<Option<String>, String> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.vm(pod)?.directory(pod);
        }
        self.provider(pod)?.directory(pod).map_err(|e| e.0)
    }
}

/// Ends the relay when its connection is dropped.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The pod fields of an entry under `compute` in settings.json; see
/// [`Pool`].
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PodSettings {
    /// `docker` runs pods as containers on the Docker context of this
    /// name, `ssh` as directories on the machine this SSH alias reaches;
    /// `kubernetes`, the default, on the kubeconfig context.
    pub provider: Option<String>,
    pub namespace: Option<String>,
    pub image: Option<String>,
    pub cpu: Option<String>,
    pub memory: Option<String>,
    pub disk: Option<String>,
    /// Existing persistent volume claims, or Docker volumes, to mount by
    /// path in the pod.
    pub mounts: BTreeMap<String, String>,
    /// Environment variables for the pod, such as where a cache lives.
    pub env: BTreeMap<String, String>,
    /// Pod spec fields that place the pod, such as `runtimeClassName`.
    pub spec: serde_json::Map<String, Value>,
    /// How long a pod may sit idle before it is deleted, such as `30m`;
    /// the session's next tool call starts it again from the volume.
    pub idle: Option<String>,
}

/// The provider a pool's settings name, Kubernetes by default; Kubernetes
/// fields stay Kubernetes's.
fn provider(settings: &PodSettings, at: &dyn Fn(&str) -> String) -> Result<&'static str> {
    let provider = match settings.provider.as_deref() {
        None | Some(compute::KUBERNETES) => compute::KUBERNETES,
        Some(compute::DOCKER) => compute::DOCKER,
        Some(SSH) => SSH,
        Some(_) => {
            return Err(SessionError::invalid(format!(
                "{} must be {}, {}, or {}",
                at("provider"),
                compute::KUBERNETES,
                compute::DOCKER,
                SSH
            )));
        }
    };
    if provider != compute::KUBERNETES
        && (settings.namespace.is_some() || !settings.spec.is_empty())
    {
        return Err(SessionError::invalid(format!(
            "{} and {} apply to Kubernetes only",
            at("namespace"),
            at("spec")
        )));
    }
    if provider == SSH && !settings.mounts.is_empty() {
        return Err(SessionError::invalid(format!(
            "{} apply to Kubernetes and Docker only",
            at("mounts")
        )));
    }
    Ok(provider)
}

/// A pod's limits as Kubernetes quantities; docker takes CPUs and bytes,
/// so a container's must convert.
fn check_limits(pod: &ev_protocol::SessionPod, at: &dyn Fn(&str) -> String) -> Result<()> {
    for (field, value) in [
        ("cpu", &pod.cpu),
        ("memory", &pod.memory),
        ("disk", &pod.disk),
    ] {
        if value.is_empty() || value.len() > 32 || value.chars().any(char::is_whitespace) {
            return Err(SessionError::invalid(format!(
                "{} must be a Kubernetes quantity such as 2 or 4Gi",
                at(field)
            )));
        }
    }
    if pod.provider != compute::DOCKER {
        return Ok(());
    }
    // docker refuses less than a hundredth of a CPU, and takes no memory
    // limit as none at all.
    if compute::millicpus(&pod.cpu).is_none_or(|millis| millis < 10) {
        return Err(SessionError::invalid(format!(
            "{} must be a CPU quantity of at least 10m, such as 2, 1.5, or 500m",
            at("cpu")
        )));
    }
    if compute::quantity(&pod.memory).is_none_or(|bytes| bytes < 6 << 20) {
        return Err(SessionError::invalid(format!(
            "{} must be a byte quantity of at least 6Mi, such as 4Gi or 512Mi",
            at("memory")
        )));
    }
    Ok(())
}

/// A duration such as `90s`, `30m`, or `2h`.
fn duration(text: &str) -> Option<std::time::Duration> {
    let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
    let number: u64 = number.parse().ok()?;
    let seconds = match unit {
        "s" => number,
        "m" => number.checked_mul(60)?,
        "h" => number.checked_mul(3600)?,
        _ => return None,
    };
    (seconds > 0).then(|| std::time::Duration::from_secs(seconds))
}

enum Checkpoint {
    Committed,
    Unavailable,
    Closing,
}

pub(super) fn validate_microvm_image(image: &str) -> Result<()> {
    if !image.is_empty() {
        return Err(SessionError::invalid(
            "microVM image overrides are not supported; remove --image to boot the pool's pinned image",
        ));
    }
    Ok(())
}

impl Manager {
    /// The server's settings.json, or `null` when it has none.
    fn server_settings(&self) -> Result<Value> {
        let path = self.config.config_directory.join("settings.json");
        match std::fs::read(&path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
            Err(error) => Err(error.into()),
        }
    }

    /// The pool a new pod session names or chooses by labels, which admits
    /// the request and then places its pod. With `listed_only`, as for
    /// network callers, a named pool must be listed under `compute`.
    pub(crate) fn request_pool(
        &self,
        request: &ev_protocol::PodRequest,
        listed_only: bool,
    ) -> Result<Pool> {
        match (request.context.is_empty(), request.on.is_empty()) {
            (true, true) => Err(SessionError::invalid(
                "a pod session names a pool or a kubeconfig or Docker context, or chooses a pool by its labels: --pod NAME, --on NAME, or --on KEY=VALUE",
            )),
            (false, false) => Err(SessionError::invalid(
                "a pod session names its pool or chooses one by its labels, not both",
            )),
            (false, true) => pools::place(&self.server_settings()?, &request.context, listed_only),
            // only listed pools have labels, so no caller reaches past them.
            (true, false) => pools::select(&self.server_settings()?, &request.on),
        }
    }

    /// Every pool in the server's settings, sorted by name: its settings,
    /// whether a new pod could start there now, and its open sessions. A
    /// listing serves callers for a few seconds unless `refresh` asks for
    /// another.
    pub fn compute_pools(&self, refresh: bool) -> Result<Vec<ev_protocol::ComputePool>> {
        self.compute.pools(
            refresh,
            &self.config.pods,
            || self.server_settings(),
            || self.list(),
            |pool| {
                self.prepare_pod(listing::CHECK_ID, "", pool)
                    .map(|(_, target)| target)
            },
        )
    }

    /// The pod a new session will record: its request completed from the
    /// settings of its pool and checked against the cluster.
    pub(crate) fn plan_pod(
        &self,
        id: &str,
        request: &ev_protocol::PodRequest,
        pool: &Pool,
    ) -> Result<ev_protocol::SessionPod> {
        // a chosen pool's failure is that pool's; the session does not move
        // on to the next match, so the error says which pool failed.
        self.plan_in(id, request, pool).map_err(|mut error| {
            if !request.on.is_empty() {
                error.message = format!("--on chose pool {}: {}", pool.name, error.message);
            }
            error
        })
    }

    fn plan_in(
        &self,
        id: &str,
        request: &ev_protocol::PodRequest,
        pool: &Pool,
    ) -> Result<ev_protocol::SessionPod> {
        let image = if pool.settings.provider.as_deref() == Some(ev_protocol::MICROVM_PROVIDER) {
            &request.image
        } else {
            request.effective_image()
        };
        let (mut pod, target) = self.prepare_pod(id, image, pool)?;
        self.config
            .pods
            .check(&target)
            .map_err(SessionError::unavailable)?;
        if pod.provider == SSH {
            pod.workspace = self.own_workspace(&target)?;
        }
        Ok(pod)
    }

    /// The pod session `id` would record in `pool`, with `image` or the
    /// pool's, and the pod its provider checks, once the pool's settings
    /// pass every check that needs no cluster. The `ev compute` listing
    /// checks the same pod, so its `ok` means placement would go ahead.
    pub(crate) fn prepare_pod(
        &self,
        id: &str,
        image: &str,
        pool: &Pool,
    ) -> Result<(ev_protocol::SessionPod, Pod)> {
        if pool.settings.provider.as_deref() == Some(ev_protocol::MICROVM_PROVIDER) {
            validate_microvm_image(image)?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                if let Some(definition) = &pool.microvm {
                    let spec = self.config.pods.admit_microvm(&pool.name, definition)?;
                    return microvm::placement(id, image, pool, &spec);
                }
                #[cfg(test)]
                if let Some(spec) = self.config.pods.microvm_spec(&pool.name) {
                    return microvm::placement(id, image, pool, &spec);
                }
                return Err(SessionError::invalid(
                    "named MicroVM pool requires a pinned definition",
                ));
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            return Err(SessionError::unavailable(
                "MicroVM pools require a Linux x86-64 EV server",
            ));
        }
        let at = |field: &str| pool.at(field);
        let settings = pool.settings.clone();
        let provider = provider(&settings, &at)?;
        let kubernetes = provider == compute::KUBERNETES;
        if settings
            .idle
            .as_deref()
            .is_some_and(|idle| duration(idle).is_none())
        {
            return Err(SessionError::invalid(format!(
                "{} must be a duration such as 90s, 30m, or 2h",
                at("idle")
            )));
        }
        let limits = Limits::default();
        let pod = ev_protocol::SessionPod {
            provider: provider.into(),
            pool: pool.name.clone(),
            context: pool.context.clone(),
            namespace: if kubernetes {
                settings.namespace.unwrap_or_else(|| NAMESPACE.into())
            } else {
                String::new()
            },
            name: format!("ev-{id}"),
            image: if image.is_empty() {
                settings.image.unwrap_or_else(|| IMAGE.into())
            } else {
                image.into()
            },
            cpu: settings.cpu.unwrap_or(limits.cpu),
            memory: settings.memory.unwrap_or(limits.memory),
            disk: settings.disk.unwrap_or(limits.disk),
            mounts: settings.mounts,
            env: settings.env,
            spec: settings.spec,
            workspace: String::new(),
        };
        if kubernetes && !ev_protocol::dns_label(&pod.namespace) {
            return Err(SessionError::invalid(format!(
                "{} must be a lowercase DNS label",
                at("namespace")
            )));
        }
        check_limits(&pod, &at)?;
        if pod.image.is_empty()
            || pod.image.len() > 512
            || pod.image.starts_with('-')
            || pod.image.chars().any(char::is_whitespace)
        {
            return Err(SessionError::invalid(
                "the pod image must be one image reference",
            ));
        }
        self.check_additions(&pod, &at)?;
        let target = Pod {
            provider: provider.into(),
            context: pod.context.clone(),
            namespace: pod.namespace.clone(),
            name: pod.name.clone(),
            image: pod.image.clone(),
            session: id.into(),
            workspace: PathBuf::new(),
            home: compute::HOME.into(),
            environment: BTreeMap::new(),
            mounts: BTreeMap::new(),
            spec: pod.spec.clone(),
            limits: Limits {
                cpu: pod.cpu.clone(),
                memory: pod.memory.clone(),
                disk: pod.disk.clone(),
            },
        };
        Ok((pod, target))
    }

    /// The workspace an SSH pod keeps in the directory its provider gives
    /// the session, as its machine cannot use the server's paths. Kubectl
    /// and docker keep theirs at the volume's path, so only SSH asks.
    fn own_workspace(&self, target: &Pod) -> Result<String> {
        let home = self
            .config
            .pods
            .directory(target)
            .map_err(SessionError::unavailable)?
            .ok_or_else(|| {
                SessionError::unavailable("the pod's provider gave the session no directory")
            })?;
        let workspace = format!("{home}/{}", ev_protocol::POD_WORKSPACE);
        if !ev_protocol::pod_workspace_path(&workspace) {
            return Err(SessionError::unavailable(format!(
                "the pod's provider gave the session the directory {home:?}; it must be a clean absolute path of letters, digits, '.', '_', and '-'"
            )));
        }
        Ok(workspace)
    }

    /// A directory input must not copy ev's own state or configuration, or
    /// a whole home directory, into a pod or a volume.
    pub(crate) fn check_directory(&self, directory: &str) -> Result<()> {
        let Ok(path) = std::path::Path::new(directory).canonicalize() else {
            return Ok(());
        };
        let canonical =
            |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.into());
        let state = canonical(self.state_directory()?);
        let config = canonical(&self.config.config_directory);
        let home = canonical(&self.config.user_home);
        let refuse = |what: String| {
            Err(SessionError::invalid(format!(
                "copying {} would take {what}; run from a project directory or name one with --input checkout=dir:PATH",
                path.display()
            )))
        };
        if path == std::path::Path::new("/") || home.starts_with(&path) {
            return refuse("your whole home directory".into());
        }
        // state below the directory is fine when Git ignores it, since the
        // copy leaves ignored paths out. Git runs only when it can matter.
        let ignored = if state.starts_with(&path) || config.starts_with(&path) {
            ev_store::volume::git_ignored(&path)
        } else {
            std::collections::BTreeSet::new()
        };
        let copied = |other: &std::path::Path| {
            other
                .strip_prefix(&path)
                .is_ok_and(|inside| !inside.ancestors().any(|at| ignored.contains(at)))
        };
        for (other, what) in [(&state, "ev's state"), (&config, "ev's configuration")] {
            if path.starts_with(other) || copied(other) {
                return refuse(format!("{what} in {}", other.display()));
            }
        }
        Ok(())
    }

    /// Check what a context's settings add to its pods: mounts that hide
    /// neither the worker nor ev's state, and placement fields only.
    fn check_additions(
        &self,
        pod: &ev_protocol::SessionPod,
        at: &dyn Fn(&str) -> String,
    ) -> Result<()> {
        let state = self.state_directory()?.to_string_lossy().into_owned();
        let docker = pod.provider == compute::DOCKER;
        for (path, claim) in &pod.mounts {
            // a mount over the worker or ev's state, where workspaces live,
            // would hide them; docker reads a mount as comma-separated keys,
            // which a path must not add to.
            if !ev_protocol::dns_label(claim)
                || !ev_protocol::pod_mount_path(path)
                || ev_protocol::overlaps(path, &state)
                || docker && path.contains([',', '"', '='])
            {
                let names = if docker {
                    "volume names, without commas, quotes, or = in a path"
                } else {
                    "claim names"
                };
                return Err(SessionError::invalid(format!(
                    "{} maps absolute paths outside /ev and ev's state to {names}",
                    at("mounts")
                )));
            }
        }
        if let Some(field) = pod
            .spec
            .keys()
            .find(|field| !ev_protocol::POD_SPEC_FIELDS.contains(&field.as_str()))
        {
            return Err(SessionError::invalid(format!(
                "{} cannot set {field}; it may set {}",
                at("spec"),
                ev_protocol::POD_SPEC_FIELDS.join(", ")
            )));
        }
        Ok(())
    }

    /// Start a session's pod and fill its workspace from the session volume.
    pub(crate) fn start_pod(
        &self,
        pod: &Pod,
        volume: &str,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let pods = self.config.pods.clone();
        let mut pod = pod.clone();
        // the context's own variables win over the server's Git settings.
        if pod.provider != ev_protocol::MICROVM_PROVIDER {
            let mut environment = git_config(&self.config.user_home, &pod.workspace);
            environment.append(&mut pod.environment);
            pod.environment = environment;
        }
        let pod = &pod;
        let Started { uid, unpacked } = pods.start(pod, progress, cancelled)?;
        // a close or a request given up need not wait for a whole copy.
        if cancelled() {
            return Err(SessionError::conflict("starting the pod was cancelled"));
        }
        if !unpacked {
            progress("Copying the session's inputs into the pod");
            let volumes = self.volume_store()?;
            let reader = volumes.reader(volume).map_err(dirty_as_conflict)?;
            let (mut from, to) = io::pipe()?;
            std::thread::scope(|scope| {
                let export = scope.spawn(move || volumes.export(&reader, to));
                let unpack = pods
                    .unpack_with_cancel(pod, &mut from, cancelled)
                    .map_err(SessionError::unavailable);
                drop(from);
                let export = export
                    .join()
                    .map_err(|_| SessionError::unavailable("the volume export failed"))?;
                unpack?;
                export.map_err(dirty_as_conflict)
            })?;
        }
        Ok(uid)
    }

    /// Bring a closed pod session's workspace back into its volume and
    /// remove the pod. With `discard`, or when the pod never became ready,
    /// the volume stays as it is. A pod that is gone has nothing to bring
    /// back; one that was replaced holds someone else's files.
    pub(crate) fn finish_pod(&self, session: &Session, discard: bool) -> Result<()> {
        // a checkpoint still copying must not land after the final copy; a
        // discard copies nothing, and need not wait on a cluster that left.
        let _copying = (!discard).then(|| lock(&session.checkpoint));
        let (description, recorded) = {
            let owner = lock(&session.inner);
            (owner.state.session.clone(), recorded_uid(&owner.journal))
        };
        let Some(pod) = session_pod(&description) else {
            return Ok(());
        };
        let pods = self.config.pods.clone();
        let complete = lock(&session.inner).state.archive_complete();
        if complete {
            // the workspace already came back; closing again changes nothing.
            return Ok(());
        }
        if discard {
            if pod.provider == ev_protocol::MICROVM_PROVIDER {
                return pods.delete(&pod).map_err(SessionError::unavailable);
            }
            // the cluster may be gone; discarding must still close.
            let _ = pods.delete(&pod);
            return Ok(());
        }
        let Some(recorded) = recorded else {
            // a partial copy of the inputs is not the session's work.
            return pods.delete(&pod).map_err(SessionError::unavailable);
        };
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            return self.finish_microvm_workspace(&description, &pod, &recorded);
        }
        match pods.uid(&pod).map_err(SessionError::unavailable)? {
            None => return Ok(()),
            Some(uid) if uid != recorded => {
                // its files are not the session's work; the volume keeps its last copy.
                let _ = pods.delete(&pod);
                return Ok(());
            }
            Some(_) => {}
        }
        let prepared = self
            .copy_back(&description, &pod, |consume| pods.pack(&pod, consume))
            .map_err(|error| {
                // closing again copies as much again; the session is closed,
                // so nothing can make the workspace smaller through it.
                let hint = if error.contains("size limit") {
                    "; copy what you need out of the pod, then close with --discard-workspace to keep the last turn's copy"
                } else {
                    ""
                };
                SessionError::unavailable(format!(
                    "copying the pod's workspace back failed; the pod is kept and closing again retries: {error}{hint}"
                ))
            })?;
        // commit only once the pod said the stream was whole.
        if let Some(prepared) = prepared {
            prepared.commit().map_err(dirty_as_conflict)?;
        }
        // the work is home; a pod left behind must not undo that.
        let _ = pods.delete(&pod);
        Ok(())
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn finish_microvm_workspace(&self, description: &Value, pod: &Pod, uid: &str) -> Result<()> {
        self.config.pods.finish_microvm(pod, uid, &mut |archive| {
            let prepared = self
                .copy_back(description, pod, |consume| consume(archive))
                .map_err(SessionError::unavailable)?
                .ok_or_else(|| SessionError::unavailable("no staged microVM workspace"))?;
            prepared
                .commit_generation(uid)
                .map(|_| ())
                .map_err(dirty_as_conflict)
        })
    }

    /// After a pod session's turn, delete its pod once it has been idle for
    /// its pool's `idle` time, with no turn and no running command, so
    /// open sessions do not hold a cluster's resources. The next tool call
    /// starts the pod again from the volume.
    pub(crate) fn hibernate_when_idle(&self, session: &std::sync::Arc<Session>) -> Result<()> {
        let description = lock(&session.inner).state.session.clone();
        let Some(pod) = session_pod(&description) else {
            return Ok(());
        };
        // the pool the session recorded, as its context may hold others.
        let Some(idle) = pools::find(&self.server_settings()?, session_pool(&description))?
            .and_then(|pool| pool.settings.idle)
            .and_then(|idle| duration(&idle))
        else {
            return Ok(());
        };
        let busy = |owner: &crate::Inner| {
            owner.state.closed || owner.state.turn.is_some() || !owner.state.queue().is_empty()
        };
        let tools = session.toolset();
        loop {
            let deadline = std::time::Instant::now() + idle;
            let mut owner = lock(&session.inner);
            while !busy(&owner) {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                owner = session
                    .changed
                    .wait_timeout(owner, left)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            if busy(&owner) {
                return Ok(());
            }
            drop(owner);
            // a running command, such as a dev server, keeps its pod for
            // another idle time; a worker that cannot be asked without
            // reconnecting keeps it until the next turn.
            match tools.current_shells() {
                Some(shells) if shells.iter().any(|shell| shell.running) => {}
                Some(_) => break,
                None => return Ok(()),
            }
        }
        // a tool call waits until the pod is copied and gone, then starts it
        // again; a turn that began meanwhile keeps it. tool calls take this
        // before the checkpoint lock, as a restart does, so this does too.
        let _freeing = session
            .pod_freeing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _copying = lock(&session.checkpoint);
        if busy(&lock(&session.inner)) {
            return Ok(());
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if pod.provider == ev_protocol::MICROVM_PROVIDER {
            let uid = recorded_uid(&lock(&session.inner).journal)
                .ok_or_else(|| SessionError::unavailable("microVM generation not recorded"))?;
            self.finish_microvm_workspace(&description, &pod, &uid)?;
            session.pod_pending.store(false, Ordering::Release);
            session.pod_freed.store(true, Ordering::Release);
            tools.disconnect();
            return Ok(());
        }
        // what a command did after the turn's copy goes home first.
        if session.pod_pending.swap(false, Ordering::AcqRel) {
            match self
                .checkpoint_once(session)
                .inspect_err(|_| session.pod_pending.store(true, Ordering::Release))?
            {
                Checkpoint::Committed => {}
                // Archive owns the final copy; its lock is still behind ours.
                Checkpoint::Closing => return Ok(()),
                Checkpoint::Unavailable => {
                    // No durable copy for this attempt. A missing runnable UID
                    // can also mean the instance stopped or is being removed.
                    session.pod_pending.store(true, Ordering::Release);
                    return Ok(());
                }
            }
        }
        self.config
            .pods
            .delete(&pod)
            .map_err(SessionError::unavailable)?;
        session.pod_freed.store(true, Ordering::Release);
        // the next call reconnects, and so starts the pod again at once.
        tools.disconnect();
        Ok(())
    }

    /// Copy a running pod session's workspace into its volume, as after a
    /// turn: the volume follows the session, so viewers see its files, its
    /// commits can be fetched, and a lost pod loses only the work since.
    /// One copy runs at a time; a turn that ends during a copy waits and
    /// copies after it, unless that copy already took its work. A turn that
    /// ran nothing in the pod copies nothing, and a failed copy is retried.
    pub(crate) fn checkpoint_pod(&self, session: &std::sync::Arc<Session>) -> Result<()> {
        // a command still running may change files after the turn, and
        // after this copy too, so its work stays pending until it ends.
        let running = session.toolset().shells().iter().any(|shell| shell.running);
        let _copying = lock(&session.checkpoint);
        if !session.pod_pending.swap(false, Ordering::AcqRel) && !running {
            return Ok(());
        }
        let copied = self.checkpoint_once(session);
        if matches!(&copied, Err(_) | Ok(Checkpoint::Unavailable)) || running {
            session.pod_pending.store(true, Ordering::Release);
        }
        copied.map(|_| ())
    }

    fn checkpoint_once(&self, session: &Session) -> Result<Checkpoint> {
        self.checkpoint_once_gated(session, || {}, || {})
    }

    #[cfg(test)]
    fn checkpoint_once_before_cleanup(
        &self,
        session: &Session,
        before_cleanup: impl FnOnce(),
    ) -> Result<Checkpoint> {
        self.checkpoint_once_gated(session, || {}, before_cleanup)
    }

    fn checkpoint_once_gated(
        &self,
        session: &Session,
        before_volume_wait: impl FnMut(),
        before_cleanup: impl FnOnce(),
    ) -> Result<Checkpoint> {
        let (description, recorded, closed) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                recorded_uid(&owner.journal),
                owner.state.closed,
            )
        };
        if closed {
            return Ok(Checkpoint::Closing);
        }
        let (Some(pod), Some(recorded)) = (session_pod(&description), recorded) else {
            return Ok(Checkpoint::Unavailable);
        };
        let pods = self.config.pods.clone();
        // a replaced pod's files are not the session's work.
        let ours = || {
            pods.uid(&pod)
                .map(|uid| uid.as_ref() == Some(&recorded))
                .map_err(SessionError::unavailable)
        };
        let prepared = self
            .copy_back(&description, &pod, |consume| pods.snapshot(&pod, consume))
            // a pod that is gone or replaced has nothing to copy.
            .or_else(|error| match ours() {
                Ok(false) => Ok(None),
                _ => Err(SessionError::unavailable(error)),
            })?;
        // the pod may have been replaced while it was read; a UID never
        // comes back, so checking again after the copy is enough.
        // a check that fails, as for a paused container, keeps the work
        // pending rather than dropping a finished copy.
        let Some(prepared) = prepared else {
            return Ok(Checkpoint::Unavailable);
        };
        if !ours()? {
            return Ok(Checkpoint::Unavailable);
        }
        // closing marks the session closed before its final copy; deciding
        // under the session's lock keeps a discarded close discarded.
        let (result, cleanup) = prepared.commit_deferred_cleanup_guarded(
            || {
                let owner = lock(&session.inner);
                (!owner.state.closed).then_some(owner)
            },
            before_volume_wait,
        );
        before_cleanup();
        drop(cleanup);
        Ok(match result.map_err(dirty_as_conflict)? {
            Some(_) => Checkpoint::Committed,
            None => Checkpoint::Closing,
        })
    }

    /// Stream the pod's workspace, as `copy` reads it, into a replacement for
    /// the session's volume; the caller commits it once the copy is whole.
    fn copy_back(
        &self,
        description: &Value,
        pod: &Pod,
        copy: impl FnOnce(
            &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
        ) -> std::result::Result<(), String>,
    ) -> std::result::Result<Option<ev_store::volume::Replacement>, String> {
        let volumes = self.volume_store().map_err(|error| error.to_string())?;
        let handle = text(&description["volume"], "handle");
        let limit = compute::quantity(&pod.limits.disk).unwrap_or(PACK_LIMIT);
        let mut prepared = None;
        copy(&mut |archive| {
            prepared = Some(
                volumes
                    .prepare_replace(handle, archive, limit)
                    .map_err(|error| error.to_string())?,
            );
            Ok(())
        })?;
        Ok(prepared)
    }

    /// Start a new pod for an open session whose pod is gone, filled from the
    /// session volume's last copy, and record its UID.
    pub(crate) fn restart_pod(&self, session: &Session, pod: &Pod) -> Result<()> {
        // no checkpoint or close may copy while the pod is replaced.
        let _copying = lock(&session.checkpoint);
        let ending = || {
            let owner = lock(&session.inner);
            owner.state.closed || owner.stopping
        };
        if ending() {
            return Err(SessionError::conflict("the session is closing"));
        }
        let handle = text(&lock(&session.inner).state.session["volume"], "handle").to_owned();
        session.activity("Starting a new pod from the session's files");
        let restarted = self.replace_pod(session, pod, &handle, &ending);
        session.activity("");
        if restarted.is_err() {
            // a half-started pod would read as replaced to every later call.
            let _ = self.config.pods.delete(pod);
        }
        restarted
    }

    fn replace_pod(
        &self,
        session: &Session,
        pod: &Pod,
        handle: &str,
        ending: &dyn Fn() -> bool,
    ) -> Result<()> {
        let pods = self.config.pods.clone();
        // whatever holds the name never ran this session's tools.
        pods.delete(pod).map_err(SessionError::unavailable)?;
        // short waits keep a close able to stop the restart.
        let deadline = std::time::Instant::now() + Duration::from_mins(2);
        while !pods
            .gone(pod, Duration::from_secs(5))
            .map_err(SessionError::unavailable)?
        {
            if ending() {
                return Err(SessionError::conflict("the session is closing"));
            }
            if std::time::Instant::now() > deadline {
                return Err(SessionError::unavailable(
                    "the old pod is still being deleted",
                ));
            }
        }
        let uid = self.start_pod(pod, handle, &|step| session.activity(step), ending)?;
        let mut owner = lock(&session.inner);
        session.append(
            &mut owner,
            ev_protocol::TYPE_POD_RESTART,
            "pod_restart",
            json!({"uid": uid}),
            AppendClass::Normal,
        )
    }

    /// Delete a session's pod, if the cluster can still be reached; a
    /// deleted session must not depend on it.
    pub(crate) fn delete_pod(&self, description: &Value) {
        if let Some(pod) = session_pod(description) {
            let _ = self.config.pods.delete(&pod);
        }
    }

    /// Whether a pod session's workspace came back: its archive completed.
    pub(crate) fn pod_settled(&self, owner: &str) -> Result<bool> {
        let state = match self.capture_lifecycle(owner) {
            Ok(events) => validate_history(&events)?,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        Ok(!state.has_pod() || state.archive_complete())
    }

    /// Core tools for a pod session, reaching its worker through the pod's
    /// recorded UID so a replaced pod is never mistaken for it.
    pub(crate) fn pod_runner(
        &self,
        session: &std::sync::Arc<Session>,
        description: &Value,
    ) -> Option<std::sync::Arc<dyn ev_tools::worker::Runner>> {
        let pod = session_pod(description)?;
        let pods = self.config.pods.clone();
        let session = std::sync::Arc::downgrade(session);
        // the worker names files in its workspace; the journal, by the
        // volume's path, where the same files come back.
        let (instance, server) = (
            pod.workspace.clone(),
            PathBuf::from(text(description, "cwd")),
        );
        let restarted = std::sync::Arc::new(AtomicBool::new(false));
        let notice = restarted.clone();
        let touched = session.clone();
        // connects ahead of the first call while the model writes it, but
        // only to the recorded pod: starting a gone one waits for a call.
        let warm = {
            let (pods, pod, session) = (pods.clone(), pod.clone(), session.clone());
            move || -> io::Result<Option<ev_tools::worker::Link>> {
                let Some(session) = session.upgrade() else {
                    return Ok(None);
                };
                let recorded = recorded_uid(&lock(&session.inner).journal);
                if recorded.is_none() || pods.uid(&pod).map_err(io::Error::other)? != recorded {
                    return Ok(None);
                }
                pods.connect(&pod).map(Some)
            }
        };
        let remote = ev_tools::worker::Remote::new(move || {
            let lost = |why: &str| {
                io::Error::other(format!(
                    "the session's pod {why}; the session's volume keeps its files as of the last turn, and closing keeps that copy"
                ))
            };
            let session = session
                .upgrade()
                .ok_or_else(|| io::Error::other("the session has ended"))?;
            let recorded = recorded_uid(&lock(&session.inner).journal)
                .ok_or_else(|| io::Error::other("the session's pod is not ready"))?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if pod.provider == ev_protocol::MICROVM_PROVIDER
                && pods
                    .microvm_final_pending(&pod, &recorded)
                    .map_err(io::Error::other)?
            {
                let manager = session.manager().map_err(io::Error::other)?;
                let _copying = lock(&session.checkpoint);
                let description = {
                    let owner = lock(&session.inner);
                    if owner.state.closed || owner.stopping {
                        return Err(io::Error::other("the session is closing"));
                    }
                    owner.state.session.clone()
                };
                manager
                    .finish_microvm_workspace(&description, &pod, &recorded)
                    .map_err(io::Error::other)?;
                session.pod_freed.store(true, Ordering::Release);
            }
            if pods.uid(&pod).map_err(io::Error::other)? == Some(recorded) {
                return pods.connect(&pod);
            }
            // the pod is gone, stopped, or one this session never used, whose
            // files are not its work: start another from the volume.
            session
                .manager()
                .and_then(|manager| manager.restart_pod(&session, &pod))
                .map_err(|error| lost(&format!("is gone and could not start again ({error})")))?;
            // an idle pod freed after its last copy lost nothing.
            if !session.pod_freed.swap(false, Ordering::AcqRel) {
                restarted.store(true, Ordering::Release);
            }
            pods.connect(&pod)
        });
        let runner = std::sync::Arc::new(Restarting {
            inner: remote.with_warm(warm).mapped(instance, server),
            notice,
            session: touched,
        });
        let warming = runner.clone();
        std::thread::Builder::new()
            .name("ev-pod-warm".into())
            .spawn(move || ev_tools::worker::Runner::warm(&*warming))
            .ok();
        Some(runner)
    }
}

/// The workspace a pod session's tools see: the pod's own, or the session
/// volume's path, as on Kubernetes and Docker.
pub(crate) fn pod_workspace(description: &Value) -> &str {
    match text(&description["pod"], "workspace") {
        "" => text(description, "cwd"),
        own => own,
    }
}

/// The pool whose settings apply to a session's pod: the one it recorded.
pub(crate) fn session_pool(description: &Value) -> &str {
    text(&description["pod"], "pool")
}

/// The pod a session's header records.
pub(crate) fn session_pod(description: &Value) -> Option<Pod> {
    let header = &description["pod"];
    if !header.is_object() {
        return None;
    }
    // a pod with its own workspace keeps its worker beside it. the
    // authority admits a workspace only as HOME/work, so it has a home;
    // a pod header must never read as none, or closing would skip copying
    // the workspace back.
    let home = if text(header, "provider") == ev_protocol::MICROVM_PROVIDER {
        "/data/ev-microvm"
    } else {
        match text(header, "workspace") {
            "" => compute::HOME,
            own => {
                let home = ev_protocol::pod_home(own);
                debug_assert!(home.is_some(), "the authority admitted workspace {own:?}");
                home.unwrap_or(compute::HOME)
            }
        }
    };
    Some(Pod {
        provider: text(header, "provider").into(),
        context: text(header, "context").into(),
        namespace: text(header, "namespace").into(),
        name: text(header, "name").into(),
        image: text(header, "image").into(),
        session: text(description, "id").into(),
        workspace: PathBuf::from(pod_workspace(description)),
        home: home.into(),
        environment: header["env"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.clone(), value.as_str().unwrap_or("").to_owned()))
            .collect(),
        mounts: header["mounts"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(path, claim)| (path.clone(), claim.as_str().unwrap_or("").to_owned()))
            .collect(),
        spec: header["spec"].as_object().cloned().unwrap_or_default(),
        limits: Limits {
            cpu: text(header, "cpu").into(),
            memory: text(header, "memory").into(),
            disk: text(header, "disk").into(),
        },
    })
}

/// Git configuration for the pod, from the environment, so `git config`
/// shows it too: the server account's identity, as commits made on the
/// server get it, since a fresh image has none and `git commit` fails; and
/// the workspace as a safe directory, since it belongs to root while an
/// image's own user may run Git there, which Git otherwise refuses.
fn git_config(home: &Path, workspace: &Path) -> BTreeMap<String, String> {
    let get = |key: &str| {
        let output = std::process::Command::new("git")
            .args(["config", "--global", "--get", key])
            .env("HOME", home)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        // pods take plain values; a docker env file or an ssh machine's
        // reads them one a line.
        (output.status.success() && !value.is_empty() && !value.chars().any(char::is_control))
            .then_some(value)
    };
    let mut entries = vec![(
        "safe.directory".to_owned(),
        workspace.to_string_lossy().into_owned(),
    )];
    if let (Some(name), Some(email)) = (get("user.name"), get("user.email")) {
        entries.push(("user.name".into(), name));
        entries.push(("user.email".into(), email));
    }
    let mut environment = BTreeMap::from([("GIT_CONFIG_COUNT".into(), entries.len().to_string())]);
    for (n, (key, value)) in entries.into_iter().enumerate() {
        environment.insert(format!("GIT_CONFIG_KEY_{n}"), key);
        environment.insert(format!("GIT_CONFIG_VALUE_{n}"), value);
    }
    environment
}

/// The pod UID that `workspace_ready` recorded.
pub(crate) fn recorded_uid(journal: &crate::Journal) -> Option<String> {
    // only these record types name a pod; skip decoding the others.
    let ready = memchr::memmem::Finder::new("\"workspace_ready\"");
    let restart = memchr::memmem::Finder::new("\"pod.restart\"");
    journal
        .lines()
        .iter()
        .rev()
        .filter(|line| ready.find(line).is_some() || restart.find(line).is_some())
        .map(|line| crate::journal::decode(line))
        .find_map(|record| match text(&record, "type") {
            "workspace_ready" => Some(text(&record["workspace_ready"], "pod_uid").to_owned()),
            ev_protocol::TYPE_POD_RESTART => Some(text(&record["pod_restart"], "uid").to_owned()),
            _ => None,
        })
        .filter(|uid| !uid.is_empty())
}

/// What the model and the user learn with the first result from a pod the
/// server started again.
pub(crate) const RESTARTED: &str = "note: the session's pod was gone, so ev started a new one from the session's files as of the last turn; changes since then and running commands were lost.\n";

/// A pod session's runner: the pod's worker, with a note on the first
/// result after the server started the pod again. Each call but a read
/// marks the pod as holding work the volume may lack.
struct Restarting {
    inner: ev_tools::worker::Remote,
    notice: std::sync::Arc<AtomicBool>,
    session: std::sync::Weak<Session>,
}

impl ev_tools::worker::Runner for Restarting {
    fn run(
        &self,
        call: &ev_protocol::model::ToolCall,
        cancelled: &std::sync::atomic::AtomicBool,
        returns: ev_tools::Returns,
    ) -> ev_tools::Result<(ev_tools::ToolResult, ev_tools::codemode::Data)> {
        let session = self.session.upgrade();
        // a pod being freed while idle is not used until it is gone.
        let _using = session.as_ref().map(|session| {
            session
                .pod_freeing
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        // reads leave the workspace as the last copy has it.
        let reads = ev_protocol::READ_ONLY_TOOLS.contains(&call.name.as_str());
        if !reads && let Some(session) = &session {
            session.pod_pending.store(true, Ordering::Release);
        }
        let (mut result, mut data) = self.inner.run(call, cancelled, returns)?;
        if self.notice.swap(false, Ordering::AcqRel) {
            // the note could push the text past its cap and cut what a program parses.
            if matches!(data, ev_tools::codemode::Data::FromText) {
                data = ev_tools::codemode::Data::Json(result.text.clone());
            }
            result.text.insert_str(0, RESTARTED);
        }
        Ok((result, data))
    }
    fn shells(&self) -> Vec<ev_tools::shell::Info> {
        self.inner.shells()
    }
    fn running_shells(&self) -> usize {
        self.inner.running_shells()
    }
    fn current_shells(&self) -> Option<Vec<ev_tools::shell::Info>> {
        self.inner.current_shells()
    }
    fn reserve_shell_id(&self, id: &str) {
        self.inner.reserve_shell_id(id);
    }
    fn close(&self) {
        self.inner.close();
    }
    fn warm(&self) {
        self.inner.warm();
    }
}

/// Copying a running pod session's files from the server would read the
/// copy its pod has not handed back yet.
pub(crate) fn refuse_open_pod(description: &Value, closed: bool) -> Result<()> {
    if description["pod"].is_object() && !closed {
        return Err(SessionError::conflict(
            "this session's files live in its pod while it runs; change them there",
        ));
    }
    Ok(())
}

/// The core tools of a pod session whose pod cannot be described, such as
/// one whose settings broke after it started.
pub(crate) struct Unavailable;

impl ev_tools::worker::Runner for Unavailable {
    fn run(
        &self,
        _: &ev_protocol::model::ToolCall,
        _: &std::sync::atomic::AtomicBool,
        _: ev_tools::Returns,
    ) -> ev_tools::Result<(ev_tools::ToolResult, ev_tools::codemode::Data)> {
        Err(ev_tools::ToolError(
            "the session's pod is unavailable; close the session to keep its volume".into(),
        ))
    }
    fn shells(&self) -> Vec<ev_tools::shell::Info> {
        Vec::new()
    }
    fn reserve_shell_id(&self, _: &str) {}
    fn close(&self) {}
}

/// A pod session's files live in its pod until it closes, so only a closed,
/// handed-back pod session can be forked.
pub(crate) fn refuse_open_fork(
    header: &Value,
    state: &ev_protocol::AuthoritativeState,
) -> Result<()> {
    if header["pod"].is_object() && !state.archive_complete() {
        return Err(SessionError::conflict(
            "a pod session's files live in its pod; close it, then fork it",
        ));
    }
    Ok(())
}

mod listing;
mod pools;
pub(crate) use listing::Listing;
pub(crate) use pools::Pool;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod microvm;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod microvm_startup;
#[cfg(test)]
mod tests;
