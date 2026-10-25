//! Pools: the named places where a server runs pods, from the `compute`
//! and `pods` sections of its settings.json. A `pods` entry is the pool of
//! the context of its name, with no labels; its fields stay as they were
//! before pools existed. A `compute` entry names its own context, so two
//! pools may share one, each with its own settings.
use super::PodSettings;
use crate::{ErrorCode, Result, SessionError, Value};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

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
        if !pool_name(&self.name) {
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

    /// The pool's provider, as its `provider` label names it, once its
    /// settings pass the checks placing a pod makes; the error names the
    /// setting to fix.
    pub(crate) fn valid_provider(&self) -> std::result::Result<&'static str, String> {
        let provider = super::provider(&self.settings, &|field: &str| self.at(field))
            .map_err(|error| error.message)?;
        self.check().map_err(|error| error.message)?;
        // kubernetes records no provider, as pods did before providers.
        Ok(match provider.as_str() {
            ev_remote::compute::DOCKER => ev_remote::compute::DOCKER,
            ev_remote::compute::SSH => ev_remote::compute::SSH,
            _ => KUBERNETES,
        })
    }

    /// The pool's labels with ev's own: `provider`, `pool`, and `os`, as
    /// pods run ev's Linux worker; a declared `os` can only agree.
    pub(crate) fn labels_with(&self, provider: &str) -> BTreeMap<String, String> {
        let mut labels = self.labels.clone();
        labels.insert("provider".into(), provider.into());
        labels.insert("pool".into(), self.name.clone());
        labels.insert("os".into(), "linux".into());
        labels
    }

    /// Whether the pool matches the selector `on`: valid settings, and
    /// ev's labels and the pool's own with every value asked for. The
    /// error says why not.
    fn matches(&self, on: &BTreeMap<String, String>) -> std::result::Result<(), String> {
        let provider = self.valid_provider()?;
        if self.explicit {
            return Err(format!("explicit: name it with --on {}", self.name));
        }
        let labels = self.labels_with(provider);
        for (key, wanted) in on {
            match labels.get(key) {
                None => return Err(format!("{key} is not set")),
                Some(have) if have != wanted => {
                    return Err(format!("{key} is {have}, not {wanted}"));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

const KUBERNETES: &str = ev_remote::compute::KUBERNETES;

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

/// The pool the selector `on` chooses: the first, by name, of the pools
/// that the server's settings list whose labels match; `arch` matches only
/// where the pool declares it. A pool that only a name may use never
/// matches. Choosing only among listed pools keeps network callers to
/// them. The chosen pool's own failures, such as an unreachable cluster,
/// do not move the session to the next one.
pub(crate) fn select(settings: &Value, on: &BTreeMap<String, String>) -> Result<Pool> {
    check_selector(on)?;
    let asked = on
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(",");
    let mut reasons = Vec::new();
    for name in names(settings)? {
        // a broken entry is one more pool that does not match, so the
        // choice does not depend on where it sorts.
        let pool = match find(settings, &name) {
            Ok(Some(pool)) => pool,
            Ok(None) => continue,
            Err(error) => {
                reasons.push(format!("\n  {name}: {}", error.message));
                continue;
            }
        };
        match pool.matches(on) {
            Ok(()) => return Ok(pool),
            Err(reason) => reasons.push(format!("\n  {name}: {reason}")),
        }
    }
    if reasons.is_empty() {
        return Err(SessionError::invalid(format!(
            "no pool matches --on {asked}: the server's settings list no pools under compute or pods"
        )));
    }
    Err(SessionError::invalid(format!(
        "no pool matches --on {asked}:{}",
        reasons.concat()
    )))
}

/// The most labels a selector may ask for.
const MAX_SELECTOR: usize = 32;

/// Check a selector, which a network caller may send, before reading any
/// pool: label syntax, ev's keys left alone, and values ev's own labels
/// can have.
fn check_selector(on: &BTreeMap<String, String>) -> Result<()> {
    if on.len() > MAX_SELECTOR {
        return Err(SessionError::invalid(format!(
            "--on asks for {} labels; at most {MAX_SELECTOR}",
            on.len()
        )));
    }
    for (key, value) in on {
        if !label(key) {
            return Err(SessionError::invalid(format!(
                "--on key {key:?}: {LABEL_FORMAT}"
            )));
        }
        if key.starts_with("ev.") {
            return Err(SessionError::invalid(format!(
                "--on key {key:?}: keys starting with ev. are ev's own"
            )));
        }
        let refusal = match key.as_str() {
            // a pool's name is its `pool` label.
            "pool" if !pool_name(value) => {
                "a pool name is at most 253 bytes, without whitespace, = or ,"
            }
            "pool" => continue,
            _ if !label(value) => LABEL_FORMAT,
            "os" if value != "linux" => "pods run only on linux",
            "arch" if value != "amd64" && value != "arm64" => "arch must be amd64 or arm64",
            _ => continue,
        };
        return Err(SessionError::invalid(format!(
            "--on {key}={value:?}: {refusal}"
        )));
    }
    Ok(())
}

/// The name of every pool the server's settings list, sorted by name.
pub(crate) fn names(settings: &Value) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for key in [COMPUTE, PODS] {
        match settings.get(key) {
            None => {}
            Some(Value::Object(entries)) => names.extend(entries.keys().cloned()),
            Some(_) => return Err(not_an_object(key)),
        }
    }
    Ok(names)
}

fn not_an_object(key: &str) -> SessionError {
    SessionError::invalid(format!(
        "settings {key} must be an object of entries by name"
    ))
}

/// The pool `name` in the server's settings, or `None` when neither
/// section lists it. A pool name hides a context of the same name.
pub(crate) fn find(settings: &Value, name: &str) -> Result<Option<Pool>> {
    let section = |key: &str| match settings.get(key) {
        None => Ok(None),
        Some(Value::Object(entries)) => Ok(entries.get(name)),
        Some(_) => Err(not_an_object(key)),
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
    for (key, value) in &pool.labels {
        let at = pool.at(&format!("labels.{key}"));
        if !label(key) || !label(value) {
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

/// Whether `text` is a label key or value; see [`LABEL_FORMAT`].
fn label(text: &str) -> bool {
    let ends = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    text.len() <= 63
        && ends(text.bytes().next())
        && ends(text.bytes().next_back())
        && text.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'/' | b'-')
        })
}

/// Whether `text` can name a pool: the journal records the name, and
/// selectors read `=` and `,`.
fn pool_name(text: &str) -> bool {
    plain(text, 253) && !text.contains(['=', ','])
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

    fn on(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn chosen(settings: &Value, pairs: &[(&str, &str)]) -> String {
        select(settings, &on(pairs)).unwrap().name
    }

    #[test]
    fn a_selector_chooses_the_first_matching_pool_by_name() {
        // settings order is not the order: names are.
        let settings = json!({"compute": {
            "zeta": {"context": "kind-ev", "labels": {"gpu": "l4"}},
            "alpha": {"context": "kind-ev", "labels": {"gpu": "l4", "arch": "amd64"}},
            "mid": {"provider": "docker", "labels": {"gpu": "t4"}},
        }, "pods": {"kind-ev": {}, "box": {"provider": "ssh"}}});
        assert_eq!(chosen(&settings, &[("gpu", "l4")]), "alpha");
        assert_eq!(
            chosen(&settings, &[("gpu", "l4"), ("arch", "amd64")]),
            "alpha"
        );
        assert_eq!(chosen(&settings, &[("gpu", "t4")]), "mid");
        // ev's own labels: provider, pool, and os for every pool.
        assert_eq!(chosen(&settings, &[("provider", "docker")]), "mid");
        assert_eq!(chosen(&settings, &[("provider", "ssh")]), "box");
        assert_eq!(chosen(&settings, &[("provider", "kubernetes")]), "alpha");
        assert_eq!(chosen(&settings, &[("pool", "zeta")]), "zeta");
        assert_eq!(chosen(&settings, &[("pool", "kind-ev")]), "kind-ev");
        assert_eq!(chosen(&settings, &[("os", "linux")]), "alpha");
        // a pods entry is chosen as itself, and records nothing.
        let listed = select(&settings, &on(&[("pool", "kind-ev")])).unwrap();
        assert_eq!(listed, find(&settings, "kind-ev").unwrap().unwrap());
        assert!(!listed.recorded());
    }

    #[test]
    fn a_failed_selection_says_why_each_pool_did_not_match() {
        let settings = json!({"compute": {
            "gpu": {"context": "kind-ev", "explicit": true, "labels": {"gpu": "l4"}},
            "old": {"provider": "podman"},
            "t4": {"context": "kind-ev", "labels": {"gpu": "t4"}},
            "broken": {"labels": {"os": "darwin"}},
            "box": {"provider": "ssh", "namespace": "ev"},
        }, "pods": {"kind-ev": {}}});
        let error = select(&settings, &on(&[("gpu", "l4")])).unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(
            error.message,
            "no pool matches --on gpu=l4:\n  box: settings compute.box.namespace and settings compute.box.spec apply to Kubernetes only\n  broken: settings compute.broken.labels.os must be linux, the only system pods run\n  gpu: explicit: name it with --on gpu\n  kind-ev: gpu is not set\n  old: settings compute.old.provider must be kubernetes, docker, or ssh\n  t4: gpu is t4, not l4"
        );
        // arch matches only where a pool declares it.
        let error = select(
            &json!({"pods": {"kind-ev": {}}}),
            &on(&[("arch", "amd64"), ("os", "linux")]),
        )
        .unwrap_err();
        assert_eq!(
            error.message,
            "no pool matches --on arch=amd64,os=linux:\n  kind-ev: arch is not set"
        );
        assert_eq!(
            select(&json!({}), &on(&[("gpu", "l4")]))
                .unwrap_err()
                .message,
            "no pool matches --on gpu=l4: the server's settings list no pools under compute or pods"
        );
        // an explicit pool is still named.
        assert!(place(&settings, "gpu", true).unwrap().explicit);
    }

    #[test]
    fn a_broken_entry_does_not_match_wherever_it_sorts() {
        // entries that do not parse, or that both sections define, are
        // reasons, not the end of the choice.
        for broken in ["a", "z"] {
            let settings = json!({"compute": {
                broken: {"zone": "a"},
                "m": {"context": "kind-ev", "labels": {"gpu": "l4"}},
                "both": {},
            }, "pods": {"both": {}}});
            assert_eq!(chosen(&settings, &[("gpu", "l4")]), "m");
            let error = select(&settings, &on(&[("gpu", "t4")]))
                .unwrap_err()
                .message;
            assert!(
                error.contains(&format!(
                    "\n  {broken}: settings compute.{broken}: unknown field `zone`"
                )),
                "{error}"
            );
            assert!(
                error.contains(
                    "\n  both: settings compute.both and pods.both both define both; keep one"
                ),
                "{error}"
            );
        }
    }

    #[test]
    fn selectors_use_label_syntax_and_leave_evs_keys_alone() {
        let settings = json!({"pods": {"kind-ev": {}}});
        let refused = |pairs: &[(&str, &str)]| select(&settings, &on(pairs)).unwrap_err().message;
        for key in ["GPU", "a b", "-gpu", "line\nbreak"] {
            assert_eq!(
                refused(&[(key, "l4")]),
                format!("--on key {key:?}: {LABEL_FORMAT}")
            );
        }
        for value in ["L4", "", "-l4", "a\"b"] {
            assert_eq!(
                refused(&[("gpu", value)]),
                format!("--on gpu={value:?}: {LABEL_FORMAT}")
            );
        }
        assert_eq!(
            refused(&[("ev.session", "x")]),
            "--on key \"ev.session\": keys starting with ev. are ev's own"
        );
        // ev's own labels can only have ev's values.
        assert_eq!(
            refused(&[("os", "darwin")]),
            "--on os=\"darwin\": pods run only on linux"
        );
        assert_eq!(
            refused(&[("arch", "x86_64")]),
            "--on arch=\"x86_64\": arch must be amd64 or arm64"
        );
        assert_eq!(
            refused(&[("pool", "a,b")]),
            "--on pool=\"a,b\": a pool name is at most 253 bytes, without whitespace, = or ,"
        );
        let many: Vec<(String, String)> = (0..33).map(|n| (format!("k{n}"), "v".into())).collect();
        let many: Vec<(&str, &str)> = many.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(refused(&many), "--on asks for 33 labels; at most 32");
        // a pool's name may be any pool name; an unknown key is unset.
        let named = json!({"compute": {"Big_Box": {"context": "kind-ev"}}});
        assert_eq!(chosen(&named, &[("pool", "Big_Box")]), "Big_Box");
        assert_eq!(
            select(&named, &on(&[("zone", "a")])).unwrap_err().message,
            "no pool matches --on zone=a:\n  Big_Box: zone is not set"
        );
        // names sort by bytes: uppercase first.
        let sorted = json!({"compute": {"b": {"context": "x"}, "B": {"context": "x"}, "a": {"context": "x"}}});
        assert_eq!(chosen(&sorted, &[("os", "linux")]), "B");
        assert_eq!(
            select(&json!({"compute": []}), &on(&[("zone", "a")]))
                .unwrap_err()
                .message,
            "settings compute must be an object of entries by name"
        );
    }
}
