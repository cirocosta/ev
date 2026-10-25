//! Pools: the named places where a server runs pods, from the `compute`
//! and `pods` sections of its settings.json. A `pods` entry is the pool of
//! the context of its name, with no labels; its fields stay as they were
//! before pools existed. A `compute` entry names its own context, so two
//! pools may share one, each with its own settings.
use super::PodSettings;
use crate::{ErrorCode, Result, SessionError, Value};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(crate) const COMPUTE: &str = "compute";
pub(crate) const PODS: &str = "pods";

/// A named place to run pods.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Pool {
    pub name: String,
    /// The settings section that lists the pool: `compute` or `pods`.
    pub section: &'static str,
    /// The kubeconfig or Docker context, or SSH host, its pods run on.
    pub context: String,
    pub settings: PodSettings,
    /// What selectors match the pool by; ev keeps `provider`, `pool`, and
    /// `ev.*` for its own.
    pub labels: BTreeMap<String, String>,
    /// Whether only a request that names the pool may use it.
    pub explicit: bool,
}

impl Pool {
    /// A context that no section lists, with the default settings that a
    /// trusted caller may use; its errors read as a `pods` entry's.
    pub fn unlisted(name: &str) -> Self {
        Self {
            name: name.into(),
            section: PODS,
            context: name.into(),
            ..Self::default()
        }
    }

    /// The settings key of one of the pool's fields, for errors.
    pub fn at(&self, field: &str) -> String {
        format!("settings {}.{}.{field}", self.section, self.name)
    }

    /// Whether a session's pod records the pool's name: only a `compute`
    /// pool's, so a `pods` entry keeps recording what it did before pools.
    pub fn recorded(&self) -> bool {
        self.section == COMPUTE
    }

    /// Check what placing a pod reads: a `compute` pool's name, context,
    /// and labels. Lookups for running pods skip this, so editing a label
    /// cannot break them.
    fn check(&self) -> Result<()> {
        if !self.recorded() {
            return Ok(());
        }
        // the journal records the name, and selectors read `=` and `,`.
        if !plain(&self.name, 253) || self.name.contains(['=', ',']) {
            return Err(SessionError::invalid(format!(
                "settings {COMPUTE}.{:?}: a pool name is at most 253 bytes, without whitespace, = or ,",
                self.name
            )));
        }
        if !plain(&self.context, 253) {
            return Err(SessionError::invalid(format!(
                "{} must name a context or SSH host: at most 253 bytes, without whitespace",
                self.at("context")
            )));
        }
        check_labels(self)
    }
}

/// One entry under `compute`: a `pods` entry's fields, and the pool's own.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Entry {
    provider: Option<String>,
    context: Option<String>,
    namespace: Option<String>,
    image: Option<String>,
    cpu: Option<String>,
    memory: Option<String>,
    disk: Option<String>,
    mounts: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    spec: serde_json::Map<String, Value>,
    idle: Option<String>,
    labels: BTreeMap<String, String>,
    explicit: bool,
}

/// The pool a new pod session names, from the same read of settings that
/// admits it: a listed pool, checked, or for a trusted caller, which may
/// name any context, the defaults of an unlisted one.
pub(crate) fn place(settings: &Value, name: &str, listed_only: bool) -> Result<Pool> {
    match find(settings, name)? {
        Some(pool) => {
            pool.check()?;
            Ok(pool)
        }
        // a network caller must not reach a cluster the server's owner did
        // not list for it.
        None if listed_only => Err(SessionError::new(
            ErrorCode::Forbidden,
            format!("list {name} under compute or pods in the server's settings to run pods there"),
        )),
        None => Ok(Pool::unlisted(name)),
    }
}

/// The pool `name` in the server's settings, or `None` when neither
/// section lists it. A pool name hides a context of the same name.
pub(crate) fn find(settings: &Value, name: &str) -> Result<Option<Pool>> {
    let section = |key: &str| match settings.get(key) {
        None => Ok(None),
        Some(Value::Object(entries)) => Ok(entries.get(name)),
        Some(_) => Err(SessionError::invalid(format!(
            "settings {key} must be an object of entries by name"
        ))),
    };
    let (computed, listed) = (section(COMPUTE)?, section(PODS)?);
    if computed.is_some() && listed.is_some() {
        return Err(SessionError::invalid(format!(
            "settings {COMPUTE}.{name} and {PODS}.{name} both define {name}; keep one"
        )));
    }
    if let Some(entry) = listed {
        let settings = serde_json::from_value(entry.clone())
            .map_err(|e| SessionError::invalid(format!("settings {PODS}.{name}: {e}")))?;
        return Ok(Some(Pool {
            settings,
            ..Pool::unlisted(name)
        }));
    }
    let Some(entry) = computed else {
        return Ok(None);
    };
    let entry: Entry = serde_json::from_value(entry.clone())
        .map_err(|e| SessionError::invalid(format!("settings {COMPUTE}.{name}: {e}")))?;
    Ok(Some(Pool {
        name: name.into(),
        section: COMPUTE,
        context: entry.context.unwrap_or_else(|| name.into()),
        settings: PodSettings {
            provider: entry.provider,
            namespace: entry.namespace,
            image: entry.image,
            cpu: entry.cpu,
            memory: entry.memory,
            disk: entry.disk,
            mounts: entry.mounts,
            env: entry.env,
            spec: entry.spec,
            idle: entry.idle,
        },
        labels: entry.labels,
        explicit: entry.explicit,
    }))
}

fn plain(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text.len() <= limit
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Labels are what selectors match: `key=value` pairs joined by `,`, as
/// Kubernetes writes node labels, so neither part may hold either.
fn check_labels(pool: &Pool) -> Result<()> {
    let valid = |text: &str| {
        let ends = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        text.len() <= 63
            && ends(text.bytes().next())
            && ends(text.bytes().next_back())
            && text.bytes().all(|c| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, b'.' | b'_' | b'/' | b'-')
            })
    };
    for (key, value) in &pool.labels {
        let at = pool.at(&format!("labels.{key}"));
        if !valid(key) || !valid(value) {
            return Err(SessionError::invalid(format!("{at}: {LABEL_FORMAT}")));
        }
        if key == "provider" || key == "pool" || key.starts_with("ev.") {
            return Err(SessionError::invalid(format!(
                "{at} is reserved: ev sets provider and pool, and keys starting with ev."
            )));
        }
        // pods run ev's Linux worker, on one of the machines it is built for.
        if key == "os" && value != "linux" {
            return Err(SessionError::invalid(format!(
                "{at} must be linux, the only system pods run"
            )));
        }
        if key == "arch" && value != "amd64" && value != "arm64" {
            return Err(SessionError::invalid(format!(
                "{at} must be amd64 or arm64"
            )));
        }
    }
    Ok(())
}

const LABEL_FORMAT: &str = "label keys and values are 1 to 63 bytes of a-z, 0-9, ., _, / and -, starting and ending with a letter or digit";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    fn refusal(settings: &Value, name: &str) -> String {
        place(settings, name, false).unwrap_err().to_string()
    }

    #[test]
    fn a_pods_entry_is_the_pool_of_its_context() {
        let settings = json!({"pods": {"kind-ev": {"idle": "30m"}}});
        let pool = find(&settings, "kind-ev").unwrap().unwrap();
        assert_eq!(
            (pool.section, pool.context.as_str(), pool.explicit),
            (PODS, "kind-ev", false)
        );
        assert!(pool.labels.is_empty() && !pool.recorded());
        assert_eq!(pool.settings.idle.as_deref(), Some("30m"));
        assert_eq!(pool.at("idle"), "settings pods.kind-ev.idle");
        assert_eq!(find(&settings, "other").unwrap(), None);
        // pods entries stay as they were: no pool fields.
        for field in ["context", "labels", "explicit"] {
            let error = refusal(&json!({"pods": {"kind-ev": {field: "x"}}}), "kind-ev");
            assert!(
                error.contains("settings pods.kind-ev: unknown field"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_compute_entry_names_its_context_labels_and_whether_it_is_explicit() {
        let settings = json!({"compute": {
            "gpu": {"context": "kind-ev", "provider": "kubernetes", "idle": "5m",
                "labels": {"accelerator": "nvidia-l4", "arch": "amd64", "os": "linux"},
                "explicit": true},
            "kind-ev": {"cpu": "1"},
        }});
        let gpu = find(&settings, "gpu").unwrap().unwrap();
        assert_eq!((gpu.section, gpu.context.as_str()), (COMPUTE, "kind-ev"));
        assert!(gpu.explicit && gpu.recorded());
        assert_eq!(gpu.labels["accelerator"], "nvidia-l4");
        assert_eq!(gpu.settings.provider.as_deref(), Some("kubernetes"));
        assert_eq!(gpu.settings.idle.as_deref(), Some("5m"));
        assert_eq!(gpu.at("idle"), "settings compute.gpu.idle");
        // the context defaults to the pool's name, which another pool may share.
        let own = find(&settings, "kind-ev").unwrap().unwrap();
        assert_eq!(own.context, "kind-ev");
        assert_eq!(own.settings.cpu.as_deref(), Some("1"));
        assert!(!own.explicit);
    }

    #[test]
    fn a_name_in_both_sections_is_refused_with_both_keys() {
        let error = refusal(
            &json!({"compute": {"kind-ev": {}}, "pods": {"kind-ev": {}}}),
            "kind-ev",
        );
        assert_eq!(
            error,
            "settings compute.kind-ev and pods.kind-ev both define kind-ev; keep one"
        );
    }

    #[test]
    fn pool_names_and_contexts_are_plain() {
        for name in ["two words", "os=linux", "a,b", "tab\there"] {
            let error = refusal(&json!({"compute": {name: {}}}), name);
            assert!(
                error.contains("a pool name is at most 253 bytes, without whitespace, = or ,"),
                "{name}: {error}"
            );
        }
        let long = "p".repeat(254);
        assert!(refusal(&json!({"compute": {&long: {}}}), &long).contains("a pool name"));
        for context in ["", "two words"] {
            let error = refusal(&json!({"compute": {"gpu": {"context": context}}}), "gpu");
            assert!(
                error.starts_with("settings compute.gpu.context must name a context"),
                "{context:?}: {error}"
            );
        }
        let error = refusal(&json!({"compute": {"gpu": {"zone": "a"}}}), "gpu");
        assert!(
            error.starts_with("settings compute.gpu: unknown field `zone`"),
            "{error}"
        );
    }

    #[test]
    fn labels_are_lowercase_short_and_leave_evs_keys_alone() {
        let labelled = |key: &str, value: &str| {
            place(
                &json!({"compute": {"gpu": {"labels": {key: value}}}}),
                "gpu",
                true,
            )
        };
        let long = "x".repeat(64);
        for (key, value) in [
            ("Zone", "a"),
            ("zone", "A"),
            ("zone", ""),
            ("", "a"),
            ("zone", "a b"),
            ("a=b", "c"),
            ("zone", "a,b"),
            ("zone", "a:b"),
            ("zone", "caf\u{e9}"),
            ("zone", "-a"),
            ("zone", "a-"),
            ("_zone", "a"),
            ("zone/", "a"),
            (long.as_str(), "a"),
            ("zone", long.as_str()),
        ] {
            let error = labelled(key, value).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("settings compute.gpu.labels.{key}: {LABEL_FORMAT}"),
                "{key}={value}"
            );
        }
        for key in ["provider", "pool", "ev.managed-by", "ev.x"] {
            let error = labelled(key, "a").unwrap_err().to_string();
            assert_eq!(
                error,
                format!(
                    "settings compute.gpu.labels.{key} is reserved: ev sets provider and pool, and keys starting with ev."
                )
            );
        }
        assert_eq!(
            labelled("os", "darwin").unwrap_err().to_string(),
            "settings compute.gpu.labels.os must be linux, the only system pods run"
        );
        for arch in ["x86_64", "aarch64", "riscv64"] {
            assert_eq!(
                labelled("arch", arch).unwrap_err().to_string(),
                "settings compute.gpu.labels.arch must be amd64 or arm64"
            );
        }
        for (key, value) in [
            ("os", "linux"),
            ("arch", "arm64"),
            ("evolved", "yes"),
            ("topology.kubernetes.io/zone", "eu-west-1a"),
            ("a_b", "1.2"),
            (&"k".repeat(63), &"v".repeat(63)),
        ] {
            labelled(key, value).unwrap();
        }
    }

    #[test]
    fn only_placing_a_pod_checks_names_contexts_and_labels() {
        let settings = json!({"compute": {
            "gpu": {"context": "kind-ev", "labels": {"OS": "Mac"}},
            "a b": {},
        }});
        // a running pod's lookup, as for its idle time, reads the pool.
        let gpu = find(&settings, "gpu").unwrap().unwrap();
        assert_eq!(gpu.labels["OS"], "Mac");
        assert!(find(&settings, "a b").unwrap().is_some());
        assert!(refusal(&settings, "gpu").contains("labels.OS"));
        assert!(refusal(&settings, "a b").contains("a pool name"));
    }

    #[test]
    fn network_callers_may_place_only_listed_pools() {
        let settings = json!({"compute": {"gpu": {"context": "kind-ev"}},
            "pods": {"kind-dev": {}}});
        for name in ["gpu", "kind-dev"] {
            assert_eq!(
                place(&settings, name, true).unwrap(),
                find(&settings, name).unwrap().unwrap()
            );
        }
        // the context a pool uses is not itself listed.
        let error = place(&settings, "kind-ev", true).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.message,
            "list kind-ev under compute or pods in the server's settings to run pods there"
        );
        assert_eq!(
            place(&settings, "kind-ev", false).unwrap(),
            Pool::unlisted("kind-ev")
        );
        assert_eq!(
            place(&json!({}), "kind-ev", false).unwrap(),
            Pool::unlisted("kind-ev")
        );
    }

    #[test]
    fn a_section_that_is_not_an_object_is_a_settings_error() {
        for (section, value) in [
            ("compute", json!([])),
            ("pods", json!("kind-ev")),
            ("compute", json!(null)),
        ] {
            for name in ["kind-ev", "other"] {
                let error = find(&json!({section: value}), name)
                    .unwrap_err()
                    .to_string();
                assert_eq!(
                    error,
                    format!("settings {section} must be an object of entries by name")
                );
            }
        }
    }
}
