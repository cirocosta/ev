//! Linux KVM worker adapter. Startup recovery does not make it selectable.
use super::{
    BTreeMap, BufReader, Duration, Link, Path, Pod, PodSettings, Pods, Pool, Read, Result,
    SessionError, Started, Value, duration, io, json, lock, session_pod, validate_microvm_image,
};
use ev_protocol::{MICROVM_PROVIDER, MICROVM_WORKSPACE, MicrovmSpec, SessionPod};
use ev_vm::pool::{AtCapacity, Generation, Pool as VmPool, wire::Admission};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

type Outcome<T> = std::result::Result<T, String>;
const ARCHIVE_LIMIT: u64 = 8 << 20;

pub(super) fn placement(
    id: &str,
    image: &str,
    pool: &Pool,
    spec: &MicrovmSpec,
) -> Result<(SessionPod, Pod)> {
    validate_microvm_image(image)?;
    if !spec.valid()
        || pool.context != pool.name
        || pool
            .settings
            .idle
            .as_deref()
            .is_some_and(|idle| duration(idle).is_none())
        || (pool.microvm.is_some() && !pool.labels.is_empty())
        || (PodSettings {
            idle: None,
            ..pool.settings.clone()
        }) != (PodSettings {
            provider: Some(MICROVM_PROVIDER.into()),
            ..PodSettings::default()
        })
    {
        return Err(SessionError::invalid(
            "microVM requires an explicit named pool, no generic settings, and compatible pins",
        ));
    }
    let serde_json::Value::Object(fields) = json!(spec) else {
        unreachable!()
    };
    let record = SessionPod {
        provider: MICROVM_PROVIDER.into(),
        pool: pool.name.clone(),
        context: pool.name.clone(),
        name: format!("ev-{id}"),
        image: spec.image(),
        cpu: spec.cpus.to_string(),
        memory: format!("{}Mi", spec.memory_mib),
        disk: spec.disk_bytes.to_string(),
        workspace: MICROVM_WORKSPACE.into(),
        spec: fields,
        ..SessionPod::default()
    };
    let target = session_pod(&json!({"id":id,"pod":record})).expect("pod record");
    Ok((record, target))
}

type Instance = Arc<Mutex<Option<Live>>>;
pub(super) struct Live {
    generation: Generation,
    admission: Option<Admission>,
    committed: bool,
}

pub(super) struct Microvm {
    pub pool: Arc<VmPool>,
    pub config: ev_vm::Config,
    pub disk: u64,
    pub name: String,
    runtime: Option<tokio::runtime::Runtime>,
    worker_version: u16,
    instances: Mutex<BTreeMap<String, Instance>>,
    _owner: std::fs::File,
    #[cfg(test)]
    pub cut_export: AtomicBool,
}

impl Microvm {
    #[cfg(test)]
    pub(super) fn open(
        pool: Arc<VmPool>,
        config: ev_vm::Config,
        disk: u64,
        name: String,
    ) -> Outcome<Self> {
        Self::open_with_worker_version(pool, config, disk, name, ev_vm::pool::wire::VERSION)
    }

    pub(super) fn open_with_worker_version(
        pool: Arc<VmPool>,
        config: ev_vm::Config,
        disk: u64,
        name: String,
        worker_version: u16,
    ) -> Outcome<Self> {
        let owner = pool.claim_recovery().map_err(string)?;
        let mut instances = BTreeMap::new();
        for generation in pool.generations().map_err(string)? {
            let binding = pool.session_binding(&generation).map_err(string)?;
            if let Some((session, Some(admission))) = binding
                && (pool.populated(&generation).map_err(string)?
                    || pool.has_final_archive(&generation).map_err(string)?)
            {
                let committed = pool.final_committed(generation.name()).map_err(string)?;
                let live = Live {
                    generation,
                    admission: Some(admission),
                    committed,
                };
                if instances
                    .insert(session, Arc::new(Mutex::new(Some(live))))
                    .is_some()
                {
                    return Err("multiple recoverable microVM generations for one session".into());
                }
            } else {
                reap_lost(&pool, &generation).map_err(string)?;
            }
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(string)?;
        Ok(Self {
            pool,
            config,
            disk,
            name,
            runtime: Some(runtime),
            worker_version,
            instances: Mutex::new(instances),
            _owner: owner,
            #[cfg(test)]
            cut_export: AtomicBool::new(false),
        })
    }

    fn runtime(&self) -> &tokio::runtime::Runtime {
        self.runtime.as_ref().expect("live MicroVM adapter")
    }

    fn instance(&self, name: &str) -> Option<Instance> {
        lock(&self.instances).get(name).cloned()
    }

    fn forget(&self, name: &str, entry: &Instance) {
        let mut instances = lock(&self.instances);
        if instances
            .get(name)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
        {
            instances.remove(name);
        }
    }

    fn compatible_worker(&self) -> Outcome<()> {
        if self.worker_version != ev_vm::pool::wire::VERSION {
            return Err("recorded microVM worker protocol is incompatible; recover the staged export or use the previous EV build".into());
        }
        Ok(())
    }

    fn pins(&self) -> MicrovmSpec {
        MicrovmSpec {
            version: 1,
            worker_version: self.worker_version,
            firecracker_sha256: self.config.firecracker.sha256.clone(),
            kernel_sha256: self.config.kernel.sha256.clone(),
            rootfs_sha256: self.config.rootfs.sha256.clone(),
            boot_args: self.config.boot_args.clone(),
            cpus: self.config.cpus,
            memory_mib: self.config.memory_mib,
            disk_bytes: self.disk,
        }
    }

    fn checked(&self, pod: &Pod) -> Outcome<MicrovmSpec> {
        let spec: MicrovmSpec =
            serde_json::from_value(Value::Object(pod.spec.clone())).map_err(string)?;
        if pod.provider != MICROVM_PROVIDER
            || pod.context != self.name
            || pod.workspace != Path::new(MICROVM_WORKSPACE)
            || !pod.environment.is_empty()
            || !pod.mounts.is_empty()
            || !spec.valid()
            || spec != self.pins()
        {
            return Err("recorded microVM pins are unavailable or incompatible".into());
        }
        Ok(spec)
    }

    fn boot(
        &self,
        name: &str,
        disk: u64,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Generation> {
        let started = Instant::now();
        let deadline = started + Duration::from_secs(90);
        let cancelled = || cancelled() || Instant::now() >= deadline;
        let generation = self
            .pool
            .launch_session_vm(name, &self.config, disk, &cancelled)
            .map_err(|error| launch_error(error.as_ref()))?;
        let launched = Instant::now();
        progress("Waiting for the microVM supervisor");
        let ready = self.runtime().block_on(async {
            loop {
                if cancelled() {
                    return Err("microVM readiness cancelled or timed out".into());
                }
                match self.pool.connect_supervisor(&generation).await {
                    Ok(_) => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(string(e)),
                    Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            }
        });
        if let Err(error) = ready {
            return match self.pool.reap(&generation) {
                Ok(()) => Err(SessionError::unavailable(error)),
                Err(cleanup) => Err(SessionError::unavailable(format!(
                    "{error}; cleanup: {cleanup}"
                ))),
            };
        }
        eprintln!(
            "microVM supervisor ready: {:?} after launch submission; {:?} including reserve/prepare/launch",
            launched.elapsed(),
            started.elapsed()
        );
        Ok(generation)
    }

    fn fetch(&self, admission: Option<&Admission>, final_copy: bool) -> Outcome<Vec<u8>> {
        self.compatible_worker()?;
        let admission = admission.ok_or("microVM import not acknowledged")?;
        // A zero budget drops the response after its header, before reading
        // the archive or accepting completion. The guest has already sealed.
        let limit = ev_vm::pool::wire::EXPORT_LIMIT;
        #[cfg(test)]
        let limit = if final_copy && self.cut_export.swap(false, Ordering::Relaxed) {
            0
        } else {
            limit
        };
        self.runtime()
            .block_on(self.pool.export_workspace(admission, final_copy, limit))
            .map_err(string)
    }

    fn copy(
        &self,
        pod: &Pod,
        final_copy: bool,
        consume: &mut dyn FnMut(&mut dyn Read) -> Outcome<()>,
    ) -> Outcome<()> {
        self.compatible_worker()?;
        let entry = self
            .instance(&pod.name)
            .ok_or("microVM generation missing")?;
        let state = lock(&entry);
        let live = state.as_ref().ok_or("microVM generation missing")?;
        let bytes = self.fetch(live.admission.as_ref(), final_copy)?;
        consume(&mut bytes.as_slice())
    }

    fn import(
        &self,
        generation: &Generation,
        archive: &mut dyn Read,
        cancelled: &dyn Fn() -> bool,
    ) -> Outcome<Admission> {
        let mut bytes = Vec::new();
        let mut limited = archive.take(ARCHIVE_LIMIT + 1);
        loop {
            if cancelled() {
                return Err("microVM import cancelled".into());
            }
            let mut chunk = [0; 8192];
            let count = limited.read(&mut chunk).map_err(string)?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..count]);
            if limited.limit() == 0 {
                return Err("microVM proof archive exceeds 8 MiB".into());
            }
        }
        let cancel = CancellationToken::new();
        let size = bytes.len() as u64;
        self.runtime()
            .block_on(async {
                let mut source = bytes.as_slice();
                let transfer = self
                    .pool
                    .admit_workspace(generation, &mut source, size, &cancel);
                let watch = async {
                    while !cancelled() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    cancel.cancel();
                };
                tokio::pin!(transfer);
                tokio::select! { result = &mut transfer => result, () = watch => transfer.await }
            })
            .map_err(string)
    }
}

fn string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Drop for Microvm {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // The owning server can drop its startup registry on a Tokio thread.
            runtime.shutdown_background();
        }
    }
}

fn launch_error(error: &(dyn std::error::Error + 'static)) -> SessionError {
    let mut failure = SessionError::unavailable(error.to_string());
    if error.is::<AtCapacity>() {
        failure.reason = Some(crate::error::POOL_CAPACITY);
    }
    failure
}

#[test]
fn launch_classifies_only_the_typed_capacity_error() {
    let full = launch_error(&AtCapacity);
    assert_eq!(full.code, crate::ErrorCode::Unavailable);
    assert_eq!(full.reason, Some("pool_capacity"));
    let unrelated = launch_error(&io::Error::other(full.message));
    assert_eq!(unrelated.code, crate::ErrorCode::Unavailable);
    assert_eq!(unrelated.reason, None);
}

impl Pods for Microvm {
    fn microvm_spec(&self, pool: &str) -> Option<MicrovmSpec> {
        (pool == self.name).then(|| self.pins())
    }

    fn check(&self, pod: &Pod) -> Outcome<()> {
        self.compatible_worker()?;
        let spec = self.checked(pod)?;
        self.pool
            .check_vm(&self.config, spec.disk_bytes)
            .map_err(string)
    }

    fn start(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Started> {
        self.compatible_worker()
            .map_err(SessionError::unavailable)?;
        let spec = self.checked(pod).map_err(SessionError::unavailable)?;
        let entry = Arc::new(Mutex::new(None));
        let mut state = lock(&entry);
        let existing = {
            let mut instances = lock(&self.instances);
            match instances.entry(pod.name.clone()) {
                std::collections::btree_map::Entry::Occupied(occupied) => {
                    Some(occupied.get().clone())
                }
                std::collections::btree_map::Entry::Vacant(vacant) => {
                    vacant.insert(entry.clone());
                    None
                }
            }
        };
        if let Some(existing) = existing {
            let state = lock(&existing);
            let Live {
                generation,
                admission,
                ..
            } = state
                .as_ref()
                .ok_or_else(|| SessionError::unavailable("microVM start did not finish"))?;
            return Ok(Started {
                uid: generation.name().into(),
                unpacked: admission.is_some(),
            });
        }
        let result = self.boot(&pod.name, spec.disk_bytes, progress, cancelled);
        match result {
            Ok(generation) => {
                let uid = generation.name().into();
                *state = Some(Live {
                    generation,
                    admission: None,
                    committed: false,
                });
                Ok(Started {
                    uid,
                    unpacked: false,
                })
            }
            Err(error) => {
                self.forget(&pod.name, &entry);
                Err(error)
            }
        }
    }

    fn unpack(&self, pod: &Pod, archive: &mut dyn Read) -> Outcome<()> {
        self.unpack_with_cancel(pod, archive, &|| false)
    }

    fn unpack_with_cancel(
        &self,
        pod: &Pod,
        archive: &mut dyn Read,
        cancelled: &dyn Fn() -> bool,
    ) -> Outcome<()> {
        let entry = self
            .instance(&pod.name)
            .ok_or("microVM generation missing")?;
        let mut state = lock(&entry);
        let Live {
            generation,
            admission: admitted,
            ..
        } = state.as_mut().ok_or("microVM generation missing")?;
        if admitted.is_some() {
            return Err("microVM already admitted".into());
        }
        let started = Instant::now();
        match self.import(generation, archive, cancelled) {
            Ok(ready) => {
                if let Err(error) = self.pool.remember_admission(&ready) {
                    self.pool.reap(generation).map_err(string)?;
                    *state = None;
                    self.forget(&pod.name, &entry);
                    return Err(string(error));
                }
                *admitted = Some(ready);
                eprintln!("microVM import in {:?}", started.elapsed());
                Ok(())
            }
            Err(error) => {
                self.pool
                    .reap(generation)
                    .map_err(|cleanup| format!("{error}; cleanup: {cleanup}"))?;
                *state = None;
                self.forget(&pod.name, &entry);
                Err(error)
            }
        }
    }

    fn connect(&self, pod: &Pod) -> io::Result<Link> {
        self.compatible_worker().map_err(io::Error::other)?;
        self.checked(pod).map_err(io::Error::other)?;
        let entry = self
            .instance(&pod.name)
            .ok_or_else(|| io::Error::other("microVM missing"))?;
        let state = lock(&entry);
        let Some(Live {
            admission: Some(admitted),
            ..
        }) = state.as_ref()
        else {
            return Err(io::Error::other("microVM import not acknowledged"));
        };
        let socket = self
            .runtime()
            .block_on(self.pool.connect_tools(admitted))?
            .into_std()?;
        socket.set_nonblocking(false)?;
        Ok(Link {
            reader: Box::new(BufReader::new(socket.try_clone()?)),
            writer: Box::new(socket.try_clone()?),
            guard: Box::new(Disconnect(socket)),
        })
    }

    fn uid(&self, pod: &Pod) -> Outcome<Option<String>> {
        let Some(entry) = self.instance(&pod.name) else {
            return Ok(None);
        };
        let mut state = lock(&entry);
        let Some(live) = state.as_ref() else {
            return Ok(None);
        };
        if self.pool.populated(&live.generation).map_err(string)?
            || self
                .pool
                .has_final_archive(&live.generation)
                .map_err(string)?
        {
            return Ok(Some(live.generation.name().into()));
        }
        reap_lost(&self.pool, &live.generation).map_err(string)?;
        *state = None;
        self.forget(&pod.name, &entry);
        Ok(None)
    }
    fn gone(&self, pod: &Pod, _: Duration) -> Outcome<bool> {
        self.uid(pod).map(|uid| uid.is_none())
    }
    fn pack(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> Outcome<()>,
    ) -> Outcome<()> {
        self.copy(pod, true, consume)
    }
    fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> Outcome<()>,
    ) -> Outcome<()> {
        self.copy(pod, false, consume)
    }

    fn microvm_final_pending(&self, pod: &Pod, uid: &str) -> Result<bool> {
        if self
            .pool
            .lost_final(uid)
            .map_err(|e| SessionError::unavailable(string(e)))?
        {
            return Ok(true);
        }
        let Some(entry) = self.instance(&pod.name) else {
            return Ok(false);
        };
        let state = lock(&entry);
        let Some(live) = state.as_ref().filter(|live| live.generation.name() == uid) else {
            return Ok(false);
        };
        self.pool
            .final_pending(&live.generation)
            .map_err(|e| SessionError::unavailable(string(e)))
    }

    fn finish_microvm(
        &self,
        pod: &Pod,
        uid: &str,
        commit: &mut dyn FnMut(&mut dyn Read) -> Result<()>,
    ) -> Result<()> {
        if self
            .pool
            .lost_final(uid)
            .map_err(|e| SessionError::unavailable(string(e)))?
        {
            return Err(lost_final());
        }
        let Some(entry) = self.instance(&pod.name) else {
            // Absence is not proof of a save: startup or a UID lookup may
            // have reaped a dead guest before final export even started.
            return if self
                .pool
                .final_committed(uid)
                .map_err(|e| SessionError::unavailable(string(e)))?
            {
                Ok(())
            } else {
                Err(lost_final())
            };
        };
        let mut state = lock(&entry);
        let live = state
            .as_mut()
            .filter(|live| live.generation.name() == uid)
            .ok_or_else(|| SessionError::unavailable("microVM generation changed"))?;
        if !live.committed {
            let unavailable =
                |e: Box<dyn std::error::Error + Send + Sync>| SessionError::unavailable(string(e));
            let bytes = if let Some(bytes) = self
                .pool
                .final_archive(&live.generation)
                .map_err(unavailable)?
            {
                bytes
            } else {
                if !self.pool.populated(&live.generation).map_err(unavailable)? {
                    reap_lost(&self.pool, &live.generation).map_err(unavailable)?;
                    *state = None;
                    self.forget(&pod.name, &entry);
                    return Err(lost_final());
                }
                self.pool
                    .mark_final_pending(&live.generation)
                    .map_err(unavailable)?;
                let bytes = self
                    .fetch(live.admission.as_ref(), true)
                    .map_err(SessionError::unavailable)?;
                self.pool
                    .stage_final_archive(&live.generation, &bytes)
                    .map_err(unavailable)?;
                bytes
            };
            // If exchange succeeds but recording the marker fails, replay the
            // same archive while this generation still owns the write fence.
            commit(&mut bytes.as_slice())?;
            self.pool
                .mark_final_committed(&live.generation)
                .map_err(unavailable)?;
        }
        commit_then_reap(
            &mut live.committed,
            || Ok(()),
            || {
                self.pool
                    .reap(&live.generation)
                    .map_err(|e| SessionError::unavailable(string(e)))
            },
        )?;
        *state = None;
        self.forget(&pod.name, &entry);
        Ok(())
    }

    fn delete(&self, pod: &Pod) -> Outcome<()> {
        let Some(entry) = self.instance(&pod.name) else {
            return Ok(());
        };
        let mut state = lock(&entry);
        if let Some(live) = state.as_ref() {
            self.pool.reap(&live.generation).map_err(string)?;
            *state = None;
            self.forget(&pod.name, &entry);
        }
        Ok(())
    }
}

fn reap_lost(pool: &VmPool, generation: &Generation) -> ev_vm::Result<()> {
    if pool.final_pending(generation)? && !pool.final_committed(generation.name())? {
        pool.record_lost_final(generation)?;
    }
    pool.reap(generation)
}

fn lost_final() -> SessionError {
    SessionError::unavailable(
        "the microVM died before final export; the last committed checkpoint is intact; close with explicit discard to keep that checkpoint",
    )
}

fn commit_then_reap(
    committed: &mut bool,
    save: impl FnOnce() -> Result<()>,
    reap: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if !*committed {
        save()?;
        *committed = true;
    }
    reap()
}

#[test]
fn cleanup_retry_does_not_fetch_or_commit_again() {
    use std::cell::Cell;
    let mut committed = false;
    let fetches = Cell::new(0);
    let commits = Cell::new(0);
    let save = || {
        fetches.set(fetches.get() + 1);
        commits.set(commits.get() + 1);
        Ok(())
    };
    let mut slots = std::collections::BTreeSet::from(["recorded", "other"]);
    assert!(
        commit_then_reap(&mut committed, save, || Err(SessionError::unavailable(
            "injected reap error"
        )))
        .is_err()
    );
    assert_eq!(slots.len(), 2);
    commit_then_reap(&mut committed, save, || {
        assert!(slots.remove("recorded"));
        Ok(())
    })
    .unwrap();
    assert_eq!((fetches.get(), commits.get()), (1, 1));
    assert_eq!(slots, std::collections::BTreeSet::from(["other"]));
}

struct Disconnect(std::os::unix::net::UnixStream);
impl Drop for Disconnect {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}
