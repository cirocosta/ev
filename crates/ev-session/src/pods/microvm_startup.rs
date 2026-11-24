//! Private startup ownership for administrator-configured `microvm` pools.
//! Current admission is separate from durable recovery ownership.
use super::{Pods, microvm::Microvm};
use ev_protocol::MICROVM_PROVIDER;
use ev_vm::pool::{Definition, Pool, definition};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    // Retained here so serde rejects unrelated Kubernetes/Docker/SSH fields.
    provider: String,
    #[serde(default)]
    explicit: Option<bool>,
    #[serde(default)]
    idle: Option<String>,
    microvm: Definition,
}

pub(super) fn name_valid(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 32
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn configured(compute: Option<&Value>) -> BTreeMap<String, Result<Definition, String>> {
    compute
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, value)| value["provider"] == MICROVM_PROVIDER)
        .map(|(name, value)| {
            let spec = (|| {
                if !name_valid(name) {
                    return Err("name requires 1–32 lowercase letters, digits or hyphens, starting with a letter".into());
                }
                let entry: Entry = serde_json::from_value(value.clone())
                    .map_err(|error| error.to_string())?;
                if entry.provider != MICROVM_PROVIDER || entry.explicit == Some(false) {
                    return Err("MicroVM pools must be explicit".into());
                }
                if entry.idle.as_deref().is_some_and(|idle| super::duration(idle).is_none()) {
                    return Err("MicroVM idle must be a duration such as 30s".into());
                }
                entry.microvm.validate().map_err(|error| error.to_string())?;
                if entry.microvm.worker_version != ev_vm::pool::wire::VERSION {
                    return Err("new admission requires the current MicroVM worker version".into());
                }
                Ok(entry.microvm)
            })();
            (name.clone(), spec)
        })
        .collect()
}

fn private_root(root: &Path, create: bool) -> io::Result<()> {
    if create {
        match DirBuilder::new().mode(0o700).create(root) {
            Ok(()) => {
                if let Some(parent) = root.parent() {
                    File::open(parent)?.sync_all()?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::getuid().as_raw()
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pool root must be an owned private directory",
        ));
    }
    Ok(())
}

fn recorded(root: &Path) -> io::Result<BTreeSet<String>> {
    fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.file_name().into_string().ok()))
        .filter_map(|entry| match entry {
            Ok(Some(name)) if name_valid(&name) => Some(Ok(name)),
            Err(error) => Some(Err(error)),
            Ok(_) => None,
        })
        .collect()
}

/// The durable manifest controls recovery even if current admission has been
/// removed, malformed, or edited. A fresh ledger only uses valid settings.
fn recoverable(
    current: Option<Result<Definition, String>>,
    durable: Option<Definition>,
) -> (Option<Definition>, Option<String>) {
    if let Some(durable) = durable {
        let problem = match current {
            Some(Err(error)) => Some(error),
            Some(Ok(current)) if current != durable => {
                Some("definition changed; recovering recorded pins only".into())
            }
            _ => None,
        };
        (Some(durable), problem)
    } else {
        match current {
            Some(Ok(valid)) => (Some(valid), None),
            Some(Err(error)) => (None, Some(error)),
            None => (None, None),
        }
    }
}

/// The pins new sessions may use: only settings startup accepted, and only
/// if they match the ledger. Recovery alone never reopens admission, even
/// when the settings now equal the recorded pins.
fn admission(
    current: Option<&Result<Definition, String>>,
    durable: Option<&Definition>,
) -> Option<Definition> {
    let Some(Ok(current)) = current else {
        return None;
    };
    durable
        .is_none_or(|durable| durable == current)
        .then(|| current.clone())
}

/// Holds all recovery leases, including pools no longer open to admission.
#[derive(Default)]
pub(super) struct MicrovmPools {
    // per pool: the pins startup admits new sessions with, and the backend.
    pools: BTreeMap<String, (Option<Definition>, Arc<Microvm>)>,
}

impl MicrovmPools {
    pub fn open(state: &Path, compute: Option<&Value>) -> Self {
        let mut current = configured(compute);
        let root = state.join("mv");
        let names = match private_root(&root, current.values().any(Result::is_ok))
            .and_then(|()| recorded(&root))
        {
            Ok(names) => names,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                for (name, spec) in current {
                    if let Err(error) = spec {
                        eprintln!("ev: microVM pool {name:?}: {error}");
                    }
                }
                return Self::default();
            }
            Err(error) => {
                eprintln!("ev: unable to open microVM pool registry: {error}");
                return Self::default();
            }
        };
        let known: BTreeSet<_> = names
            .iter()
            .cloned()
            .chain(current.keys().cloned())
            .collect();
        let mut pools = BTreeMap::new();
        for name in known {
            let requested = current.remove(&name);
            let path = root.join(&name);
            let durable = if names.contains(&name) {
                match definition(&path) {
                    Ok(durable) => durable,
                    Err(error) => {
                        eprintln!("ev: microVM pool {name:?}: refusing ledger: {error}");
                        continue;
                    }
                }
            } else {
                None
            };
            let admits = admission(requested.as_ref(), durable.as_ref());
            let (definition, warning) = recoverable(requested, durable);
            if let Some(warning) = warning {
                eprintln!("ev: microVM pool {name:?}: {warning}");
            }
            let Some(definition) = definition else {
                continue;
            };
            let result = (|| {
                let pool =
                    Pool::open_configured(&path, &definition).map_err(|error| error.to_string())?;
                File::open(&root)
                    .and_then(|directory| directory.sync_all())
                    .map_err(|error| error.to_string())?;
                Microvm::open_with_worker_version(
                    Arc::new(pool),
                    definition.vm.clone(),
                    definition.disk_bytes,
                    name.clone(),
                    definition.worker_version,
                )
            })();
            match result {
                Ok(backend) => {
                    pools.insert(name, (admits, Arc::new(backend)));
                }
                Err(error) => eprintln!("ev: microVM pool {name:?}: {error}"),
            }
        }
        Self { pools }
    }
}

impl MicrovmPools {
    pub(super) fn admitted(&self, name: &str, current: &Value) -> Option<ev_protocol::MicrovmSpec> {
        let incoming = serde_json::from_value::<Definition>(current.clone()).ok()?;
        let (admits, backend) = self.pools.get(name)?;
        if admits.as_ref() == Some(&incoming) {
            backend.microvm_spec(name)
        } else {
            None
        }
    }

    pub(super) fn backend(&self, name: &str) -> Option<&Microvm> {
        self.pools.get(name).map(|(_, backend)| backend.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn configured_pool() -> Value {
        let asset = json!({"path":"/assets/offline","sha256":"a".repeat(64)});
        json!({"provider":"microvm","explicit":true,"microvm":{
            "version":1,"worker_version":ev_vm::pool::wire::VERSION,
            "vm":{"firecracker":asset,"kernel":asset,"rootfs":asset,
                "cpus":1,"memory_mib":256,"boot_args":"console=ttyS0"},
            "disk_bytes":4096,"slots":2
        }})
    }

    #[test]
    fn startup_keeps_microvm_config_isolated_from_ordinary_pools() {
        let valid = configured_pool();
        let mut invalid = valid.clone();
        invalid["env"] = json!({"HOST_TOKEN":"does-not-belong-in-a-guest"});
        let mut implicit = valid.clone();
        implicit["explicit"] = json!(false);
        let entries = configured(Some(&json!({
            "good":valid,
            "docker":{"provider":"docker","image":"pool:1"},
            "env":invalid,
            "implicit":implicit,
            "../escape":configured_pool(),
        })));
        assert_eq!(entries.len(), 4);
        assert!(entries["good"].is_ok());
        assert!(entries["env"].is_err());
        assert!(entries["implicit"].is_err());
        assert!(entries["../escape"].is_err());
    }

    #[test]
    fn startup_uses_recorded_pins_when_changed_removed_or_malformed() {
        let original = configured(Some(&json!({"test":configured_pool()})))
            .remove("test")
            .unwrap()
            .unwrap();
        let mut changed = original.clone();
        changed.slots = std::num::NonZeroUsize::new(1).unwrap();
        let (chosen, warning) = recoverable(Some(Ok(changed)), Some(original.clone()));
        assert_eq!(chosen.as_ref(), Some(&original));
        assert!(warning.is_some());
        let (chosen, warning) = recoverable(None, Some(original.clone()));
        assert_eq!(chosen.as_ref(), Some(&original));
        assert!(warning.is_none());
        let (chosen, warning) = recoverable(Some(Err("invalid".into())), Some(original.clone()));
        assert_eq!(chosen.as_ref(), Some(&original));
        assert_eq!(warning.as_deref(), Some("invalid"));
    }

    #[test]
    fn startup_admits_only_settings_it_accepted() {
        let original = configured(Some(&json!({"test":configured_pool()})))
            .remove("test")
            .unwrap()
            .unwrap();
        let mut changed = original.clone();
        changed.slots = std::num::NonZeroUsize::new(1).unwrap();
        // settings startup accepted, fresh or matching the ledger, admit.
        assert_eq!(
            admission(Some(&Ok(original.clone())), None),
            Some(original.clone())
        );
        assert_eq!(
            admission(Some(&Ok(original.clone())), Some(&original)),
            Some(original.clone())
        );
        // recovery alone never admits, even if the recorded pins equal what
        // the settings hold now: startup rejected the entry, or it was absent.
        let mut rejected = configured_pool();
        rejected["labels"] = json!({});
        let rejected = configured(Some(&json!({"test":rejected}))).remove("test");
        assert!(matches!(rejected, Some(Err(_))));
        assert_eq!(admission(rejected.as_ref(), Some(&original)), None);
        assert_eq!(admission(None, Some(&original)), None);
        assert_eq!(admission(Some(&Ok(changed)), Some(&original)), None);
    }

    #[test]
    fn startup_without_microvm_does_not_create_ledger_state() {
        let root = std::env::temp_dir().join(format!("ev-microvm-startup-{}", crate::new_id()));
        fs::create_dir(&root).unwrap();
        let compute = json!({"docker":{"provider":"docker"}});
        let pools = MicrovmPools::open(&root, Some(&compute));
        assert!(pools.pools.is_empty());
        assert!(!root.join("mv").exists());
        fs::remove_dir(root).unwrap();
    }
}
