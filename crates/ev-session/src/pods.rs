//! Sessions whose tools run in their own guest: a Kubernetes pod or a Docker
//! container. The server keeps the journal, model calls, credentials and
//! approvals; the guest runs the core tools in a copy of the session's
//! volume, which comes back after each turn and when the session closes.
//! Plugging in a cluster means having a kubeconfig context; plugging in
//! Docker, a Docker context.
use crate::journal::AppendClass;
use crate::lifecycle::{store_error, validate_history};
use crate::{ErrorCode, Manager, PathBuf, Result, Session, SessionError, Value, json, lock, text};
use ev_remote::docker::{self, Container, Docker};
use ev_remote::pod::{Kubectl, Limits, Pod};
use ev_remote::worker::Worker;
use ev_tools::worker::Link;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The image a guest runs when neither the request nor settings name one:
/// it has bash, git and common build tools.
pub const IMAGE: &str = "buildpack-deps:stable";
pub const NAMESPACE: &str = "ev";
/// A container's memory limit when settings name none.
const MEMORY: &str = "4g";
/// The most a guest's workspace may bring back when no disk limit says
/// otherwise.
const PACK_LIMIT: u64 = 64 << 30;

/// Where a session's tools run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guest {
    Pod(Pod),
    Container(Container),
}

impl Guest {
    /// What people call it in messages.
    pub fn noun(&self) -> &'static str {
        match self {
            Self::Pod(_) => "pod",
            Self::Container(_) => "container",
        }
    }
    pub fn context(&self) -> &str {
        match self {
            Self::Pod(pod) => &pod.context,
            Self::Container(container) => &container.context,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Self::Pod(pod) => &pod.name,
            Self::Container(container) => &container.name,
        }
    }
    fn workspace(&self) -> &Path {
        match self {
            Self::Pod(pod) => &pod.workspace,
            Self::Container(container) => &container.workspace,
        }
    }
    /// The journal key that records the guest's identity when it is ready.
    pub(crate) fn id_key(&self) -> &'static str {
        match self {
            Self::Pod(_) => "pod_uid",
            Self::Container(_) => "container_id",
        }
    }
    /// The record type, payload key and identity key of a restart.
    fn restart(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Pod(_) => ("pod.restart", "pod_restart", "uid"),
            Self::Container(_) => ("container.restart", "container_restart", "id"),
        }
    }
    /// The most its workspace may bring back.
    fn limit(&self) -> u64 {
        match self {
            Self::Pod(pod) => quantity(&pod.limits.disk).unwrap_or(PACK_LIMIT),
            Self::Container(_) => PACK_LIMIT,
        }
    }
}

/// What became of the guest a session recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestState {
    Missing,
    /// Another guest of the same name runs now.
    Replaced,
    Running,
    /// It exists but does not run, with the runtime's reason.
    Stopped(String),
}

/// Where guests run. The server drives kubectl and docker; tests substitute
/// local directories. `id` is the identity recorded when the guest started.
pub trait Guests: Send + Sync {
    /// Whether the worker is installed and the guest's context can be
    /// reached, and a container's image is there, before anything is copied
    /// or recorded.
    fn check(
        &self,
        guest: &Guest,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> std::result::Result<(), String>;
    /// Create the guest if needed, wait for it, and place its worker;
    /// returns its identity. Safe to repeat until it is recorded.
    fn start(
        &self,
        guest: &Guest,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> std::result::Result<String, String>;
    fn unpacked(&self, guest: &Guest) -> std::result::Result<bool, String>;
    fn unpack(
        &self,
        guest: &Guest,
        id: &str,
        archive: &mut dyn Read,
    ) -> std::result::Result<(), String>;
    fn state(&self, guest: &Guest, id: &str) -> std::result::Result<GuestState, String>;
    /// Make a stopped or restarted guest able to run tools again.
    fn resume(&self, guest: &Guest, id: &str) -> std::result::Result<(), String>;
    fn connect(&self, guest: &Guest, id: &str) -> io::Result<Link>;
    /// Stop the guest's shells and hand its workspace's tar stream to
    /// `consume`; fails unless both finish cleanly.
    fn pack(
        &self,
        guest: &Guest,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String>;
    /// Hand the workspace's tar stream to `consume` while the guest runs on.
    fn snapshot(
        &self,
        guest: &Guest,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String>;
    /// Wait up to `wait` for nothing, running or not, to hold the guest's
    /// name; whether it is free.
    fn gone(&self, guest: &Guest, wait: Duration) -> std::result::Result<bool, String>;
    /// Remove whatever holds the guest's name, or for a container every one
    /// labeled with the session's volume, recorded or not.
    fn delete(&self, guest: &Guest) -> std::result::Result<(), String>;
}

/// Pods on the clusters of the server's kubeconfig and containers on its
/// Docker contexts.
pub struct Installed {
    kubectl: Kubectl,
    docker: Docker,
    worker: Worker,
}

impl Installed {
    pub fn new() -> Self {
        Self {
            kubectl: Kubectl::default(),
            docker: Docker::default(),
            worker: Worker::installed(),
        }
    }
}

impl Default for Installed {
    fn default() -> Self {
        Self::new()
    }
}

impl Guests for Installed {
    fn check(
        &self,
        guest: &Guest,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> std::result::Result<(), String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.check(pod, &self.worker),
            // a mistyped image fails here, leaving no session behind.
            Guest::Container(container) => self
                .docker
                .check(container, &self.worker)
                .and_then(|()| self.docker.pull(container, progress, cancelled)),
        }
        .map_err(|e| e.0)
    }
    fn start(
        &self,
        guest: &Guest,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> std::result::Result<String, String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.start(pod, &self.worker, progress, cancelled),
            Guest::Container(container) => {
                self.docker
                    .start(container, &self.worker, progress, cancelled)
            }
        }
        .map_err(|e| e.0)
    }
    fn unpacked(&self, guest: &Guest) -> std::result::Result<bool, String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.unpacked(pod).map_err(|e| e.0),
            // every start makes a fresh container.
            Guest::Container(_) => Ok(false),
        }
    }
    fn unpack(
        &self,
        guest: &Guest,
        id: &str,
        archive: &mut dyn Read,
    ) -> std::result::Result<(), String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.unpack(pod, archive),
            Guest::Container(container) => self.docker.unpack(container, id, archive),
        }
        .map_err(|e| e.0)
    }
    fn state(&self, guest: &Guest, id: &str) -> std::result::Result<GuestState, String> {
        match guest {
            Guest::Pod(pod) => Ok(match self.kubectl.uid(pod).map_err(|e| e.0)? {
                None => GuestState::Missing,
                Some(uid) if uid != id => GuestState::Replaced,
                Some(_) => GuestState::Running,
            }),
            Guest::Container(container) => {
                Ok(match self.docker.state(container, id).map_err(|e| e.0)? {
                    docker::State::Missing => GuestState::Missing,
                    docker::State::Running => GuestState::Running,
                    docker::State::Stopped(reason) => GuestState::Stopped(reason),
                })
            }
        }
    }
    fn resume(&self, guest: &Guest, id: &str) -> std::result::Result<(), String> {
        match guest {
            // a pod that stopped is gone; it starts anew instead.
            Guest::Pod(_) => Ok(()),
            Guest::Container(container) => self.docker.resume(container, id).map_err(|e| e.0),
        }
    }
    fn connect(&self, guest: &Guest, id: &str) -> io::Result<Link> {
        let (child, stdout, stdin) = match guest {
            Guest::Pod(pod) => self.kubectl.connect(pod)?,
            Guest::Container(container) => {
                // a restart empties the container's /ev; the worker comes
                // back on the next connection.
                self.docker
                    .ensure_worker(container, id, &self.worker)
                    .map_err(io::Error::other)?;
                self.docker.connect(container, id)?
            }
        };
        Ok(Link {
            reader: Box::new(BufReader::new(stdout)),
            writer: Box::new(stdin),
            guard: Box::new(Reaped(child)),
        })
    }
    fn pack(
        &self,
        guest: &Guest,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.pack(pod, consume),
            // a container started again has an empty /ev.
            Guest::Container(container) => self
                .docker
                .ensure_worker(container, id, &self.worker)
                .and_then(|()| self.docker.pack(container, id, consume)),
        }
        .map_err(|e| e.0)
    }
    fn snapshot(
        &self,
        guest: &Guest,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.snapshot(pod, consume),
            // docker may have restarted the container, emptying its /ev.
            Guest::Container(container) => self
                .docker
                .ensure_worker(container, id, &self.worker)
                .and_then(|()| self.docker.snapshot(container, id, consume)),
        }
        .map_err(|e| e.0)
    }
    fn gone(&self, guest: &Guest, wait: Duration) -> std::result::Result<bool, String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.gone(pod, wait).map_err(|e| e.0),
            // removing a container is synchronous; the wait covers another
            // removal still running.
            Guest::Container(container) => {
                let deadline = std::time::Instant::now() + wait;
                loop {
                    if self.docker.labeled(container).map_err(|e| e.0)?.is_empty() {
                        return Ok(true);
                    }
                    if std::time::Instant::now() > deadline {
                        return Ok(false);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
    fn delete(&self, guest: &Guest) -> std::result::Result<(), String> {
        match guest {
            Guest::Pod(pod) => self.kubectl.delete(pod),
            Guest::Container(container) => self.docker.remove(container),
        }
        .map_err(|e| e.0)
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

/// One context's entry under `pods` in settings.json.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PodSettings {
    pub namespace: Option<String>,
    pub image: Option<String>,
    pub cpu: Option<String>,
    pub memory: Option<String>,
    pub disk: Option<String>,
    /// Existing persistent volume claims to mount, by path in the pod.
    pub mounts: BTreeMap<String, String>,
    /// Environment variables for the pod, such as where a cache lives.
    pub env: BTreeMap<String, String>,
    /// Pod spec fields that place the pod, such as `runtimeClassName`.
    pub spec: serde_json::Map<String, Value>,
    /// How long a pod may sit idle before it is deleted, such as `30m`;
    /// the session's next tool call starts it again from the volume.
    pub idle: Option<String>,
}

/// One Docker context's entry under `containers` in settings.json.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContainerSettings {
    pub image: Option<String>,
    pub memory: Option<String>,
    /// How long a container may sit idle before it is removed, as for pods.
    pub idle: Option<String>,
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

/// An `idle` setting that is absent or a duration.
fn check_idle(idle: Option<&str>, at: &str) -> Result<()> {
    if idle.is_some_and(|idle| duration(idle).is_none()) {
        return Err(SessionError::invalid(format!(
            "{at} must be a duration such as 90s, 30m, or 2h"
        )));
    }
    Ok(())
}

impl Manager {
    /// The settings of `context` under `section`, or `None` when settings
    /// do not list it.
    fn guest_settings<T: serde::de::DeserializeOwned>(
        &self,
        section: &str,
        context: &str,
    ) -> Result<Option<T>> {
        let path = self.config.config_directory.join("settings.json");
        let settings: Value = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        settings[section]
            .get(context)
            .map(|entry| serde_json::from_value(entry.clone()))
            .transpose()
            .map_err(|e| SessionError::invalid(format!("settings {section}.{context}: {e}")))
    }

    /// The settings of kubeconfig context `context`, or `None` when
    /// settings do not list it.
    pub fn pod_settings(&self, context: &str) -> Result<Option<PodSettings>> {
        self.guest_settings("pods", context)
    }

    /// The settings of Docker context `context`, or `None` when settings do
    /// not list it.
    pub fn container_settings(&self, context: &str) -> Result<Option<ContainerSettings>> {
        self.guest_settings("containers", context)
    }

    /// How long `guest` may sit idle before it is removed, if its context
    /// says.
    fn guest_idle(&self, guest: &Guest) -> Result<Option<std::time::Duration>> {
        let idle = match guest {
            Guest::Pod(_) => self.pod_settings(guest.context())?.and_then(|s| s.idle),
            Guest::Container(_) => self
                .container_settings(guest.context())?
                .and_then(|s| s.idle),
        };
        Ok(idle.as_deref().and_then(duration))
    }

    /// The pod a new session will record: its request completed from the
    /// context's settings and checked against the cluster.
    pub(crate) fn plan_pod(
        &self,
        id: &str,
        request: &ev_protocol::PodRequest,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ev_protocol::SessionPod> {
        if request.context.is_empty() {
            return Err(SessionError::invalid(
                "a pod session names a kubeconfig context: --pod CONTEXT",
            ));
        }
        let settings = self.pod_settings(&request.context)?.unwrap_or_default();
        let at = |field: &str| format!("settings pods.{}.{field}", request.context);
        check_idle(settings.idle.as_deref(), &at("idle"))?;
        let limits = Limits::default();
        let pod = ev_protocol::SessionPod {
            context: request.context.clone(),
            namespace: settings.namespace.unwrap_or_else(|| NAMESPACE.into()),
            name: format!("ev-{id}"),
            image: if request.image.is_empty() {
                settings.image.unwrap_or_else(|| IMAGE.into())
            } else {
                request.image.clone()
            },
            cpu: settings.cpu.unwrap_or(limits.cpu),
            memory: settings.memory.unwrap_or(limits.memory),
            disk: settings.disk.unwrap_or(limits.disk),
            mounts: settings.mounts,
            env: settings.env,
            spec: settings.spec,
        };
        if !ev_protocol::dns_label(&pod.namespace) {
            return Err(SessionError::invalid(format!(
                "{} must be a lowercase DNS label",
                at("namespace")
            )));
        }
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
        check_image(&pod.image)?;
        self.check_additions(&pod, &at)?;
        let target = Guest::Pod(Pod {
            context: pod.context.clone(),
            namespace: pod.namespace.clone(),
            name: pod.name.clone(),
            image: pod.image.clone(),
            session: id.into(),
            workspace: PathBuf::new(),
            environment: BTreeMap::new(),
            mounts: BTreeMap::new(),
            spec: pod.spec.clone(),
            limits: Limits {
                cpu: pod.cpu.clone(),
                memory: pod.memory.clone(),
                disk: pod.disk.clone(),
            },
        });
        self.config
            .guests
            .check(&target, progress, cancelled)
            .map_err(SessionError::unavailable)?;
        Ok(pod)
    }

    /// The container a new session will record: its request completed from
    /// the context's settings and checked against the Docker daemon.
    pub(crate) fn plan_container(
        &self,
        id: &str,
        request: &ev_protocol::ContainerRequest,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ev_protocol::SessionContainer> {
        let context = &request.context;
        if context.is_empty() || context.starts_with('-') || context.len() > 253 {
            return Err(SessionError::invalid(
                "a container session names a Docker context: --docker CONTEXT",
            ));
        }
        let settings = self.container_settings(context)?.unwrap_or_default();
        check_idle(
            settings.idle.as_deref(),
            &format!("settings containers.{context}.idle"),
        )?;
        let container = ev_protocol::SessionContainer {
            context: context.clone(),
            name: format!("ev-{id}"),
            image: if request.image.is_empty() {
                settings.image.unwrap_or_else(|| IMAGE.into())
            } else {
                request.image.clone()
            },
            memory: settings.memory.unwrap_or_else(|| MEMORY.into()),
        };
        if !docker_memory(&container.memory) {
            return Err(SessionError::invalid(format!(
                "settings containers.{context}.memory must be a Docker size such as 512m or 8g"
            )));
        }
        check_image(&container.image)?;
        let target = Guest::Container(Container {
            context: container.context.clone(),
            name: container.name.clone(),
            image: container.image.clone(),
            session: id.into(),
            volume: String::new(),
            workspace: PathBuf::new(),
            environment: BTreeMap::new(),
            memory: container.memory.clone(),
        });
        self.config
            .guests
            .check(&target, progress, cancelled)
            .map_err(SessionError::unavailable)?;
        Ok(container)
    }

    /// A directory input must not copy ev's own state or configuration, or
    /// a whole home directory, into a guest or a volume.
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
                "copying {} would take {what}; run from a project directory or name one with --input .=dir:PATH",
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
        for (path, claim) in &pod.mounts {
            // a mount over the worker or ev's state, where workspaces live,
            // would hide them.
            if !ev_protocol::dns_label(claim)
                || !ev_protocol::pod_mount_path(path)
                || ev_protocol::overlaps(path, &state)
            {
                return Err(SessionError::invalid(format!(
                    "{} maps absolute paths outside /ev and ev's state to claim names",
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

    /// Start a session's guest and fill its workspace from the session
    /// volume; returns the guest's identity.
    pub(crate) fn start_guest(
        &self,
        guest: &Guest,
        volume: &str,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let guests = self.config.guests.clone();
        let mut guest = guest.clone();
        // the context's own variables win over the server's identity.
        let mut environment = git_identity(&self.config.user_home);
        match &mut guest {
            Guest::Pod(pod) => {
                environment.append(&mut pod.environment);
                pod.environment = environment;
            }
            Guest::Container(container) => container.environment = environment,
        }
        let guest = &guest;
        let id = guests
            .start(guest, progress, cancelled)
            .map_err(SessionError::unavailable)?;
        // a session closing or a request given up need not wait for a copy.
        if cancelled() {
            return Err(SessionError::conflict(format!(
                "starting the {} was cancelled",
                guest.noun()
            )));
        }
        if !guests.unpacked(guest).map_err(SessionError::unavailable)? {
            progress(&format!(
                "Copying the session's inputs into the {}",
                guest.noun()
            ));
            let volumes = self.volume_store()?;
            let reader = volumes.reader(volume).map_err(store_error)?;
            let (mut from, to) = io::pipe()?;
            std::thread::scope(|scope| {
                let export = scope.spawn(move || volumes.export(&reader, to));
                let unpack = guests
                    .unpack(guest, &id, &mut from)
                    .map_err(SessionError::unavailable);
                drop(from);
                let export = export
                    .join()
                    .map_err(|_| SessionError::unavailable("the volume export failed"))?;
                unpack?;
                export.map_err(store_error)
            })?;
        }
        Ok(id)
    }

    /// Bring a closed guest session's workspace back into its volume; the
    /// caller removes the guest once the archive is recorded. With
    /// `discard`, or when the guest never became ready, the volume stays as
    /// it is. A guest that is gone has nothing to bring back, and one that
    /// was replaced holds someone else's files; the volume keeps its last
    /// copy.
    pub(crate) fn finish_guest(&self, session: &Session, discard: bool) -> Result<()> {
        // a checkpoint still copying must not land after the final copy; a
        // discard copies nothing, and need not wait on a runtime that left.
        let _copying = (!discard).then(|| lock(&session.checkpoint));
        let (description, recorded, ready, complete) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                guest_id(&owner.state),
                owner
                    .state
                    .workspace
                    .as_ref()
                    .is_some_and(|workspace| workspace["ready"].as_bool() == Some(true)),
                archived(&owner.state),
            )
        };
        let Some(guest) = session_guest(&description) else {
            return Ok(());
        };
        let guests = self.config.guests.clone();
        let noun = guest.noun();
        // the workspace already came back, and a discard is not the
        // session's work.
        if complete || discard {
            return Ok(());
        }
        if !ready {
            // a partial copy of the inputs is not the session's work; a
            // failed removal fails the close, so closing again retries.
            return guests.delete(&guest).map_err(SessionError::unavailable);
        }
        let Some(recorded) = recorded else {
            return Err(SessionError::conflict(format!(
                "the session became ready without recording its {noun}; close with --discard-workspace to keep the volume as it is"
            )));
        };
        match guests
            .state(&guest, &recorded)
            .map_err(SessionError::unavailable)?
        {
            // a replaced guest's files are not the session's work.
            GuestState::Missing | GuestState::Replaced => return Ok(()),
            GuestState::Running | GuestState::Stopped(_) => {}
        }
        let retry = |error: String| {
            SessionError::unavailable(format!(
                "copying the {noun}'s workspace back failed; the {noun} is kept and closing again retries: {error}"
            ))
        };
        guests.resume(&guest, &recorded).map_err(retry)?;
        let prepared = self
            .copy_back(&description, &guest, |consume| {
                guests.pack(&guest, &recorded, consume)
            })
            .map_err(|error| {
                if error.contains("size limit") {
                    retry(format!(
                        "{error}; copy what you need out of the {noun}, then close with --discard-workspace to keep the last turn's copy"
                    ))
                } else {
                    retry(error)
                }
            })?;
        // commit only once the guest said the stream was whole; the caller
        // removes the guest after recording the archive.
        if let Some(prepared) = prepared {
            prepared.commit().map_err(store_error)?;
        }
        Ok(())
    }

    /// After a guest session's turn, remove its guest once it has been idle
    /// for its context's `idle` time, with no turn and no running command,
    /// so open sessions do not hold a cluster's or a machine's resources.
    /// The next tool call starts the guest again from the volume.
    pub(crate) fn hibernate_when_idle(&self, session: &std::sync::Arc<Session>) -> Result<()> {
        let description = lock(&session.inner).state.session.clone();
        let Some(guest) = session_guest(&description) else {
            return Ok(());
        };
        let Some(idle) = self.guest_idle(&guest)? else {
            return Ok(());
        };
        let busy = |owner: &crate::Inner| {
            owner.state.closed || owner.state.turn.is_some() || !owner.state.queue().is_empty()
        };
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
        // a running command, such as a dev server, keeps its guest; so does
        // a worker that cannot be asked without reconnecting.
        let tools = session.toolset();
        match tools.current_shells() {
            Some(shells) if !shells.iter().any(|shell| shell.running) => {}
            _ => return Ok(()),
        }
        // a tool call waits until the guest is copied and gone, then starts
        // it again; a turn that began meanwhile keeps it. tool calls take
        // this before the checkpoint lock, as a restart does, so this does too.
        let _freeing = session
            .freeing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _copying = lock(&session.checkpoint);
        if busy(&lock(&session.inner)) {
            return Ok(());
        }
        // what a command did after the turn's copy goes home first.
        if session.pod_pending.swap(false, Ordering::AcqRel) {
            self.checkpoint_once(session)
                .inspect_err(|_| session.pod_pending.store(true, Ordering::Release))?;
        }
        self.config
            .guests
            .delete(&guest)
            .map_err(SessionError::unavailable)?;
        session.guest_freed.store(true, Ordering::Release);
        // the next call reconnects, and so starts the guest again at once.
        tools.disconnect();
        Ok(())
    }

    /// Copy a running guest session's workspace into its volume, as after a
    /// turn: the volume follows the session, so viewers see its files, its
    /// commits can be fetched, and a lost guest loses only the work since.
    /// One copy runs at a time; a turn that ends during a copy waits and
    /// copies after it, unless that copy already took its work. A turn that
    /// ran nothing in the guest copies nothing, and a failed copy is retried.
    pub(crate) fn checkpoint_guest(&self, session: &std::sync::Arc<Session>) -> Result<()> {
        // a command still running may change files after the turn, so its
        // work stays pending after this copy too.
        let running = session
            .toolset()
            .shell_list()
            .iter()
            .any(|shell| shell.running);
        if running {
            session.pod_pending.store(true, Ordering::Release);
        }
        let _copying = lock(&session.checkpoint);
        if !session.pod_pending.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        let copied = self.checkpoint_once(session);
        if running || copied.is_err() {
            session.pod_pending.store(true, Ordering::Release);
        }
        copied
    }

    fn checkpoint_once(&self, session: &Session) -> Result<()> {
        let (description, recorded, closed) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                guest_id(&owner.state),
                owner.state.closed,
            )
        };
        let (Some(guest), Some(recorded)) = (session_guest(&description), recorded) else {
            return Ok(());
        };
        let guests = self.config.guests.clone();
        // a replaced guest's files are not the session's work; a stopped
        // container is still the session's, and holds its work.
        let ours = || {
            guests
                .state(&guest, &recorded)
                .map(|state| matches!(state, GuestState::Running | GuestState::Stopped(_)))
                .map_err(SessionError::unavailable)
        };
        if closed {
            return Ok(());
        }
        let prepared = self
            .copy_back(&description, &guest, |consume| {
                guests.snapshot(&guest, &recorded, consume)
            })
            // a guest that is gone or replaced has nothing to copy.
            .or_else(|error| match ours() {
                Ok(false) => Ok(None),
                _ => Err(SessionError::unavailable(error)),
            })?;
        // the guest may have been replaced while it was read; an identity
        // never comes back, so checking again after the copy is enough.
        let Some(prepared) = prepared else {
            return Ok(());
        };
        if !ours()? {
            return Ok(());
        }
        // closing marks the session closed before its final copy; deciding
        // under the session's lock keeps a discarded close discarded.
        let owner = lock(&session.inner);
        if !owner.state.closed {
            prepared.commit().map_err(store_error)?;
        }
        drop(owner);
        Ok(())
    }

    /// Stream the guest's workspace, as `copy` reads it, into a replacement
    /// for the session's volume; the caller commits it once the copy is
    /// whole.
    fn copy_back(
        &self,
        description: &Value,
        guest: &Guest,
        copy: impl FnOnce(
            &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
        ) -> std::result::Result<(), String>,
    ) -> std::result::Result<Option<ev_store::volume::Replacement>, String> {
        let volumes = self.volume_store().map_err(|error| error.to_string())?;
        let handle = text(&description["volume"], "handle");
        let limit = guest.limit();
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

    /// Start a new guest for an open session whose guest is gone, filled
    /// from the session volume's last copy, and record its identity.
    pub(crate) fn restart_guest(&self, session: &Session, guest: &Guest) -> Result<()> {
        // no checkpoint or close may copy while the guest is replaced.
        let _copying = lock(&session.checkpoint);
        let ending = || {
            let owner = lock(&session.inner);
            owner.state.closed || owner.stopping
        };
        if ending() {
            return Err(SessionError::conflict("the session is closing"));
        }
        let handle = text(&lock(&session.inner).state.session["volume"], "handle").to_owned();
        session.activity(&format!(
            "Starting a new {} from the session's files",
            guest.noun()
        ));
        let restarted = self.replace_guest(session, guest, &handle, &ending);
        session.activity("");
        if restarted.is_err() {
            // a half-started guest would read as replaced to every later call.
            let _ = self.config.guests.delete(guest);
        }
        restarted
    }

    fn replace_guest(
        &self,
        session: &Session,
        guest: &Guest,
        handle: &str,
        ending: &dyn Fn() -> bool,
    ) -> Result<()> {
        let guests = self.config.guests.clone();
        // whatever holds the name never ran this session's tools.
        guests.delete(guest).map_err(SessionError::unavailable)?;
        // short waits keep a close able to stop the restart.
        let deadline = std::time::Instant::now() + Duration::from_mins(2);
        while !guests
            .gone(guest, Duration::from_secs(5))
            .map_err(SessionError::unavailable)?
        {
            if ending() {
                return Err(SessionError::conflict("the session is closing"));
            }
            if std::time::Instant::now() > deadline {
                return Err(SessionError::unavailable(format!(
                    "the old {} is still being deleted",
                    guest.noun()
                )));
            }
        }
        let id = self.start_guest(guest, handle, &|step| session.activity(step), ending)?;
        let (kind, key, field) = guest.restart();
        let mut owner = lock(&session.inner);
        session.append(
            &mut owner,
            kind,
            key,
            json!({field: id}),
            AppendClass::Normal,
        )
    }

    /// Remove a session's guest, if its runtime can still be reached; a
    /// closed or deleted session must not depend on it.
    pub(crate) fn delete_guest(&self, session: &Session) {
        let guest = session_guest(&lock(&session.inner).state.session);
        if let Some(guest) = guest {
            let _ = self.config.guests.delete(&guest);
        }
    }

    /// Whether a guest session's workspace came back: its archive completed.
    pub(crate) fn guest_settled(&self, owner: &str) -> Result<bool> {
        let state = match self.capture_lifecycle(owner) {
            Ok(events) => validate_history(&events)?,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        Ok(!confined(&state.session) || archived(&state))
    }

    /// Core tools for a guest session, reaching its worker through the
    /// guest's recorded identity so a replaced guest is never mistaken for
    /// it. A stopped container is started again; a guest that is gone or
    /// replaced is started anew from the volume.
    pub(crate) fn guest_runner(
        &self,
        session: &std::sync::Arc<Session>,
        description: &Value,
    ) -> Option<std::sync::Arc<dyn ev_tools::worker::Runner>> {
        let guest = session_guest(description)?;
        let guests = self.config.guests.clone();
        let session = std::sync::Arc::downgrade(session);
        let root = guest.workspace().to_path_buf();
        let notice = std::sync::Arc::new(std::sync::Mutex::new(None));
        let noticed = notice.clone();
        let touched = session.clone();
        let remote = ev_tools::worker::Remote::new(move || {
            let noun = guest.noun();
            let session = session
                .upgrade()
                .ok_or_else(|| io::Error::other("the session has ended"))?;
            let recorded = {
                let owner = lock(&session.inner);
                guest_id(&owner.state)
            }
            .ok_or_else(|| io::Error::other(format!("the session's {noun} is not ready")))?;
            match guests.state(&guest, &recorded).map_err(io::Error::other)? {
                GuestState::Running => {
                    // whatever freed it before, this guest runs.
                    session.guest_freed.store(false, Ordering::Release);
                    return guests.connect(&guest, &recorded);
                }
                GuestState::Stopped(reason) => {
                    // its files are intact; only its processes ended.
                    guests.resume(&guest, &recorded).map_err(|error| {
                        io::Error::other(format!(
                            "the session's {noun} is not running ({reason}) and could not start again ({error}); close the session to keep its volume"
                        ))
                    })?;
                    *lock(&noticed) = Some(if reason.starts_with("paused") {
                        format!("note: the session's {noun} was paused, so ev unpaused it.\n")
                    } else {
                        format!(
                            "note: the session's {noun} had stopped ({reason}), so ev started it again; its files are intact, but running commands were lost.\n"
                        )
                    });
                    return guests.connect(&guest, &recorded);
                }
                GuestState::Missing | GuestState::Replaced => {}
            }
            // the guest is gone, or one this session never used, whose
            // files are not its work: start another from the volume.
            session
                .manager()
                .and_then(|manager| manager.restart_guest(&session, &guest))
                .map_err(|error| {
                    io::Error::other(format!(
                        "the session's {noun} is gone and could not start again ({error}); the session's volume keeps its files as of the last turn, and closing keeps that copy"
                    ))
                })?;
            // a guest freed while idle took nothing of the workspace along.
            *lock(&noticed) = Some(if session.guest_freed.swap(false, Ordering::AcqRel) {
                format!(
                    "note: the session's {noun} was freed while idle, so ev started a new one from the session's files; what was outside the working directory, such as installed packages, is as the image has it.\n"
                )
            } else {
                format!(
                    "note: the session's {noun} was gone, so ev started a new one from the session's files as of the last turn; changes since then and running commands were lost.\n"
                )
            });
            let recorded = {
                let owner = lock(&session.inner);
                guest_id(&owner.state)
            }
            .ok_or_else(|| io::Error::other(format!("the session's {noun} is not ready")))?;
            guests.connect(&guest, &recorded)
        });
        Some(std::sync::Arc::new(Restarting {
            inner: remote.within(root),
            notice,
            session: touched,
        }))
    }
}

/// Whether a session's archive completed: for a guest session, its
/// workspace came back.
pub(crate) fn archived(state: &ev_protocol::AuthoritativeState) -> bool {
    state
        .archive
        .as_ref()
        .is_some_and(|archive| archive["complete"].as_bool() == Some(true))
}

/// Whether a session's tools run in a guest.
pub(crate) fn confined(description: &Value) -> bool {
    description["pod"].is_object() || description["container"].is_object()
}

/// The guest a session's header records.
pub(crate) fn session_guest(description: &Value) -> Option<Guest> {
    let id = text(description, "id");
    let workspace = PathBuf::from(text(description, "cwd"));
    let header = &description["pod"];
    if header.is_object() {
        return Some(Guest::Pod(Pod {
            context: text(header, "context").into(),
            namespace: text(header, "namespace").into(),
            name: text(header, "name").into(),
            image: text(header, "image").into(),
            session: id.into(),
            workspace,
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
        }));
    }
    let header = &description["container"];
    if header.is_object() {
        return Some(Guest::Container(Container {
            context: text(header, "context").into(),
            name: text(header, "name").into(),
            image: text(header, "image").into(),
            session: id.into(),
            volume: text(&description["volume"], "handle").into(),
            workspace,
            environment: BTreeMap::new(),
            memory: text(header, "memory").into(),
        }));
    }
    None
}

/// The server account's Git identity, as commits made on the server get it,
/// for the guest's commits: a fresh image has none, and `git commit` fails.
/// It is Git configuration from the environment, so `git config user.name`
/// shows it too.
fn git_identity(home: &Path) -> BTreeMap<String, String> {
    let get = |key: &str| {
        let output = std::process::Command::new("git")
            .args(["config", "--global", "--get", key])
            .env("HOME", home)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        (output.status.success() && !value.is_empty()).then_some(value)
    };
    let (Some(name), Some(email)) = (get("user.name"), get("user.email")) else {
        return BTreeMap::new();
    };
    BTreeMap::from([
        ("GIT_CONFIG_COUNT".into(), "2".into()),
        ("GIT_CONFIG_KEY_0".into(), "user.name".into()),
        ("GIT_CONFIG_VALUE_0".into(), name),
        ("GIT_CONFIG_KEY_1".into(), "user.email".into()),
        ("GIT_CONFIG_VALUE_1".into(), email),
    ])
}

/// An image reference, which reaches the runtime's command line.
fn check_image(image: &str) -> Result<()> {
    if image.is_empty()
        || image.len() > 512
        || image.starts_with('-')
        || image.chars().any(char::is_whitespace)
    {
        return Err(SessionError::invalid(
            "the image must be one image reference",
        ));
    }
    Ok(())
}

/// Whether `value` is a size Docker's `--memory` takes, such as `512m`, and
/// at least Docker's minimum of 6 MiB; zero would mean no limit.
fn docker_memory(value: &str) -> bool {
    let digits = value.trim_end_matches(|c: char| "bkmgBKMG".contains(c));
    let scale: u64 = match value[digits.len()..].to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        _ => return false,
    };
    value.len() <= 32
        && digits.bytes().all(|c| c.is_ascii_digit())
        && digits
            .parse::<u64>()
            .ok()
            .and_then(|number| number.checked_mul(scale))
            .is_some_and(|bytes| bytes >= 6 << 20)
}

/// Bytes of a Kubernetes quantity such as `20Gi` or `500M`.
fn quantity(value: &str) -> Option<u64> {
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

/// The identity of the session's guest: the one it became ready with, or
/// the latest one it restarted.
pub(crate) fn guest_id(state: &ev_protocol::AuthoritativeState) -> Option<String> {
    state
        .workspace
        .as_ref()
        .and_then(|workspace| workspace["guest"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// A guest session's runner: the guest's worker, with a note on the first
/// result after the server started the guest again. Each call but a read
/// marks the guest as holding work the volume may lack.
struct Restarting {
    inner: ev_tools::worker::Remote,
    notice: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    session: std::sync::Weak<Session>,
}

impl ev_tools::worker::Runner for Restarting {
    fn run(
        &self,
        call: &ev_protocol::model::ToolCall,
        cancelled: &std::sync::atomic::AtomicBool,
        structured: bool,
    ) -> ev_tools::Result<(ev_tools::ToolResult, ev_tools::codemode::Data)> {
        let session = self.session.upgrade();
        // a guest being freed while idle is not used until it is gone.
        let _using = session.as_ref().map(|session| {
            session
                .freeing
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        // reads leave the workspace as the last copy has it.
        let reads = matches!(
            call.name.as_str(),
            "read_file" | "glob_files" | "grep_files"
        );
        if !reads && let Some(session) = &session {
            session.pod_pending.store(true, Ordering::Release);
        }
        let (mut result, data) = self.inner.run(call, cancelled, structured)?;
        if let Some(notice) = lock(&self.notice).take() {
            result.text.insert_str(0, &notice);
        }
        Ok((result, data))
    }
    fn shells(&self) -> Vec<ev_tools::shell::Info> {
        self.inner.shells()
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
}

/// Copying a running guest session's files from the server would read the
/// copy its guest has not handed back yet.
pub(crate) fn refuse_open_guest(description: &Value, closed: bool) -> Result<()> {
    if let Some(guest) = session_guest(description)
        && !closed
    {
        return Err(SessionError::conflict(format!(
            "this session's files live in its {} while it runs; change them there",
            guest.noun()
        )));
    }
    Ok(())
}

/// The core tools of a guest session whose guest cannot be described, such
/// as one whose settings broke after it started.
pub(crate) struct Unavailable;

impl ev_tools::worker::Runner for Unavailable {
    fn run(
        &self,
        _: &ev_protocol::model::ToolCall,
        _: &std::sync::atomic::AtomicBool,
        _: bool,
    ) -> ev_tools::Result<(ev_tools::ToolResult, ev_tools::codemode::Data)> {
        Err(ev_tools::ToolError(
            "the session's pod or container is unavailable; close the session to keep its volume"
                .into(),
        ))
    }
    fn shells(&self) -> Vec<ev_tools::shell::Info> {
        Vec::new()
    }
    fn reserve_shell_id(&self, _: &str) {}
    fn close(&self) {}
}

/// A guest session's files live in its guest until it closes, so only a
/// closed, handed-back guest session can be forked.
pub(crate) fn refuse_open_fork(
    header: &Value,
    state: &ev_protocol::AuthoritativeState,
) -> Result<()> {
    if let Some(guest) = session_guest(header)
        && !archived(state)
    {
        return Err(SessionError::conflict(format!(
            "a {noun} session's files live in its {noun}; close it, then fork it",
            noun = guest.noun()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
