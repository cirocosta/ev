//! Linux KVM proof adapter. It is not selectable in a production server.
use super::*;
use ev_protocol::{MICROVM_PROVIDER, MICROVM_WORKSPACE, MicrovmSpec, SessionPod};
use ev_vm::pool::{Generation, Pool as VmPool, wire::Admission};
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
    if !image.is_empty() {
        return Err(SessionError::invalid(
            "microVM uses its pinned image; image overrides are not supported",
        ));
    }
    if !spec.valid()
        || pool.context != pool.name
        || pool.settings
            != (PodSettings {
                provider: Some(MICROVM_PROVIDER.into()),
                ..PodSettings::default()
            })
    {
        return Err(SessionError::invalid(
            "microVM proof requires an unmodified named pool and compatible pins",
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

pub(super) struct Microvm {
    pub pool: Arc<VmPool>,
    pub config: ev_vm::Config,
    pub disk: u64,
    pub name: String,
    pub runtime: tokio::runtime::Runtime,
    pub instances: Mutex<BTreeMap<String, (Generation, Option<Admission>)>>,
}

impl Microvm {
    fn pins(&self) -> MicrovmSpec {
        MicrovmSpec {
            version: 1,
            worker_version: ev_vm::pool::wire::VERSION,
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
        self.runtime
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

impl Pods for Microvm {
    fn microvm_spec(&self, pool: &str) -> Option<MicrovmSpec> {
        (pool == self.name).then(|| self.pins())
    }

    fn check(&self, pod: &Pod) -> Outcome<()> {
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
    ) -> Outcome<Started> {
        let spec = self.checked(pod)?;
        let mut instances = lock(&self.instances);
        if let Some((generation, admission)) = instances.get(&pod.name) {
            return Ok(Started {
                uid: generation.name().into(),
                unpacked: admission.is_some(),
            });
        }
        let started = Instant::now();
        let generation = self
            .pool
            .launch_vm(&self.config, spec.disk_bytes, cancelled)
            .map_err(string)?;
        progress("Waiting for the microVM supervisor");
        let ready = self.runtime.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if cancelled() {
                    return Err("microVM readiness cancelled".into());
                }
                match self.pool.connect_supervisor(&generation).await {
                    Ok(_) => return Ok(()),
                    Err(e)
                        if e.kind() == io::ErrorKind::InvalidData || Instant::now() >= deadline =>
                    {
                        return Err(string(e));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            }
        });
        if let Err(error) = ready {
            return match self.pool.reap(&generation) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(format!("{error}; cleanup: {cleanup}")),
            };
        }
        eprintln!("microVM supervisor ready in {:?}", started.elapsed());
        let uid = generation.name().into();
        instances.insert(pod.name.clone(), (generation, None));
        Ok(Started {
            uid,
            unpacked: false,
        })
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
        let mut instances = lock(&self.instances);
        let (generation, admitted) = instances
            .get_mut(&pod.name)
            .ok_or("microVM generation missing")?;
        if admitted.is_some() {
            return Err("microVM already admitted".into());
        }
        let started = Instant::now();
        match self.import(generation, archive, cancelled) {
            Ok(ready) => {
                *admitted = Some(ready);
                eprintln!("microVM import in {:?}", started.elapsed());
                Ok(())
            }
            Err(error) => {
                self.pool
                    .reap(generation)
                    .map_err(|cleanup| format!("{error}; cleanup: {cleanup}"))?;
                instances.remove(&pod.name);
                Err(error)
            }
        }
    }

    fn connect(&self, pod: &Pod) -> io::Result<Link> {
        self.checked(pod).map_err(io::Error::other)?;
        let instances = lock(&self.instances);
        let (_, Some(admitted)) = instances
            .get(&pod.name)
            .ok_or_else(|| io::Error::other("microVM missing"))?
        else {
            return Err(io::Error::other("microVM import not acknowledged"));
        };
        let socket = self
            .runtime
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
        Ok(lock(&self.instances)
            .get(&pod.name)
            .map(|(generation, _)| generation.name().into()))
    }
    fn gone(&self, pod: &Pod, _: Duration) -> Outcome<bool> {
        self.uid(pod).map(|uid| uid.is_none())
    }
    fn pack(&self, _: &Pod, _: &mut dyn FnMut(&mut dyn Read) -> Outcome<()>) -> Outcome<()> {
        Err("microVM export is not implemented in this proof".into())
    }
    fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> Outcome<()>,
    ) -> Outcome<()> {
        self.pack(pod, consume)
    }
    fn delete(&self, pod: &Pod) -> Outcome<()> {
        let mut instances = lock(&self.instances);
        if let Some((generation, _)) = instances.get(&pod.name) {
            self.pool.reap(generation).map_err(string)?;
            instances.remove(&pod.name);
        }
        Ok(())
    }
}

struct Disconnect(std::os::unix::net::UnixStream);
impl Drop for Disconnect {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}
