use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
type Object = BTreeMap<String, Box<RawValue>>;
type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct SSHWorker {
    pub name: String,
    pub host: String,
    #[serde(default)]
    pub config: String,
    pub socket: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    pub ssh_workers: Vec<SSHWorker>,
    pub ssh_invalid: Option<String>,
    pub model: String,
    pub effort: String,
    pub routine_model: String,
    pub budget: String,
    pub off: bool,
    /// The viewer's notification sounds are off (`"notification_sounds": false`).
    pub sounds_off: bool,
    /// Computer-wide dictation is on (`"dictation": true`), off by default.
    pub dictation_on: bool,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub path: PathBuf,
    bytes: Option<Vec<u8>>,
    pub form: Form,
}
fn object(bytes: &[u8]) -> Result<Object> {
    serde_json::from_slice(bytes).map_err(|e| format!("Invalid settings object: {e}"))
}
fn nested(root: &Object) -> Result<Object> {
    root.get("routines")
        .map_or_else(|| Ok(Object::new()), |v| object(v.get().as_bytes()))
}
fn text(root: &Object, key: &str) -> Result<String> {
    root.get(key).map_or_else(
        || Ok(String::new()),
        |v| serde_json::from_str(v.get()).map_err(|_| format!("{key} must be a string")),
    )
}
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
            Err("Settings must be a regular file, not a symlink".into())
        }
        Ok(_) => fs::read(path).map(Some).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
pub fn path() -> Result<PathBuf> {
    let dir = std::env::var_os("EV_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ev")))
        .ok_or("Cannot locate home directory")?;
    std::path::absolute(dir.join("settings.json")).map_err(|e| e.to_string())
}
pub fn load(path: PathBuf) -> Result<Snapshot> {
    let bytes = read(&path)?;
    decode(path, bytes)
}

/// Read only the local preview policy, independently of server-owned settings.
pub fn preview_limits(path: &Path) -> Result<crate::file_preview::Limits> {
    let bytes = read(path)?;
    let root = object(bytes.as_deref().unwrap_or(b"{}"))?;
    root.get("preview").map_or_else(
        || Ok(crate::file_preview::Limits::default()),
        |raw| {
            object(raw.get().as_bytes()).map_err(|e| format!("Invalid preview settings: {e}"))?;
            serde_json::from_str(raw.get()).map_err(|e| format!("Invalid preview settings: {e}"))
        },
    )
}
fn decode(path: PathBuf, bytes: Option<Vec<u8>>) -> Result<Snapshot> {
    let root = object(bytes.as_deref().unwrap_or(b"{}"))?;
    let routines = nested(&root)?;
    let off = routines.get("off").map_or(Ok(false), |v| {
        serde_json::from_str(v.get()).map_err(|_| "routines.off must be boolean".to_string())
    })?;
    let budget = routines.get("budget").map_or(Ok(String::new()), |v| {
        serde_json::from_str::<i64>(v.get())
            .map(|n| n.to_string())
            .map_err(|_| "routines.budget must be an integer".to_string())
    })?;
    let sounds_off = root.get(SOUNDS).map_or(Ok(false), |v| {
        serde_json::from_str::<bool>(v.get())
            .map(|on| !on)
            .map_err(|_| format!("{SOUNDS} must be boolean"))
    })?;
    let dictation_on = root.get(DICTATION).map_or(Ok(false), |v| {
        serde_json::from_str::<bool>(v.get()).map_err(|_| format!("{DICTATION} must be boolean"))
    })?;
    let (ssh_workers, ssh_invalid) = root.get("ssh_workers").map_or((Vec::new(), None), |raw| {
        match serde_json::from_str::<Vec<SSHWorker>>(raw.get()) {
            Ok(workers) => (workers, None),
            Err(_) => (Vec::new(), Some("ssh_workers must be an array of worker objects; remove or replace the invalid value".into())),
        }
    });
    let form = Form {
        sounds_off,
        dictation_on,
        ssh_workers,
        ssh_invalid,
        model: text(&root, "model")?,
        effort: text(&root, "effort")?,
        routine_model: text(&routines, "model")?,
        budget,
        off,
    };
    Ok(Snapshot { path, bytes, form })
}
const SOUNDS: &str = "notification_sounds";
const DICTATION: &str = "dictation";
fn set(map: &mut Object, key: &str, value: &str) {
    if value.trim().is_empty() {
        map.remove(key);
    } else {
        map.insert(
            key.into(),
            RawValue::from_string(serde_json::to_string(value.trim()).unwrap()).unwrap(),
        );
    }
}
fn alias(value: &str, name: bool) -> bool {
    let max = if name { 64 } else { 128 };
    !value.is_empty()
        && value.len() <= max
        && value.bytes().enumerate().all(|(i, c)| {
            let letter = if name {
                c.is_ascii_lowercase()
            } else {
                c.is_ascii_alphabetic()
            };
            letter
                || c.is_ascii_digit()
                || (i > 0 && (c == b'_' || c == b'-' || (!name && (c == b'.' || c == b'@'))))
                || (!name && c == b'_')
        })
}
fn worker_path(value: &str, optional: bool) -> bool {
    (optional && value.is_empty())
        || (value.starts_with('/')
            && value.len() <= 1024
            && !value
                .chars()
                .any(|c| c.is_control() || matches!(c, ':' | '%' | '$')))
}
fn validate_workers(workers: &[SSHWorker]) -> Result<()> {
    if workers.len() > 32 {
        return Err("Configure at most 32 SSH workers".into());
    }
    let mut names = std::collections::BTreeSet::new();
    for w in workers {
        if !alias(&w.name, true) || w.name == "local" || !names.insert(&w.name) {
            return Err("SSH worker names must be unique lowercase letters, digits, underscores or hyphens, not local".into());
        }
        if !alias(&w.host, false) {
            return Err("Use an existing single-line SSH alias".into());
        }
        if w.socket.contains('\\') {
            return Err(
                "SSH socket paths cannot contain backslashes (OpenSSH forwarding syntax)".into(),
            );
        }
        if !worker_path(&w.socket, false) || !worker_path(&w.config, true) {
            return Err("SSH paths must be absolute, without colons, percent signs, dollar signs or control characters".into());
        }
    }
    Ok(())
}
pub fn validate(form: &Form) -> Result<()> {
    if [&form.model, &form.effort, &form.routine_model]
        .iter()
        .any(|s| s.chars().any(char::is_control))
    {
        return Err("Use single-line model and effort values".into());
    }
    if !form.effort.trim().is_empty()
        && !["minimal", "low", "medium", "high"].contains(&form.effort.trim())
    {
        return Err("Effort must be blank, minimal, low, medium, or high".into());
    }
    if !form.budget.trim().is_empty()
        && form
            .budget
            .trim()
            .parse::<i64>()
            .ok()
            .is_none_or(|n| n <= 0)
    {
        return Err("Hourly budget must be a positive integer or blank".into());
    }
    validate_workers(&form.ssh_workers)?;
    Ok(())
}
pub fn validate_changes(original: &Form, form: &Form) -> Result<()> {
    let changed = |before: &String, after: &String| {
        if before == after {
            String::new()
        } else {
            after.clone()
        }
    };
    validate(&Form {
        model: changed(&original.model, &form.model),
        effort: changed(&original.effort, &form.effort),
        routine_model: changed(&original.routine_model, &form.routine_model),
        budget: changed(&original.budget, &form.budget),
        off: form.off,
        sounds_off: form.sounds_off,
        dictation_on: form.dictation_on,
        ssh_workers: if original.ssh_workers == form.ssh_workers {
            Vec::new()
        } else {
            form.ssh_workers.clone()
        },
        ssh_invalid: None,
    })
}
pub fn save(snapshot: &Snapshot, form: &Form) -> Result<Snapshot> {
    save_with(snapshot, form, atomic)
}

/// Adds only a verified connection; unrelated settings stay as read from disk.
pub fn add_worker(worker: SSHWorker) -> Result<SSHWorker> {
    add_worker_at(path()?, worker)
}

fn add_worker_at(path: PathBuf, mut worker: SSHWorker) -> Result<SSHWorker> {
    let snapshot = load(path)?;
    if snapshot.form.ssh_invalid.is_some() {
        return Err("Fix SSH workers in Settings before adding a connection.".into());
    }
    validate_workers(&snapshot.form.ssh_workers)?;
    if let Some(existing) =
        snapshot.form.ssh_workers.iter().find(|w| {
            w.host == worker.host && w.config == worker.config && w.socket == worker.socket
        })
    {
        return Ok(existing.clone());
    }
    if worker.name.is_empty() {
        worker.name = suggested_name(&worker.host);
    }
    validate_workers(std::slice::from_ref(&worker))?;
    let base = worker.name.clone();
    let mut suffix = 2;
    while snapshot
        .form
        .ssh_workers
        .iter()
        .any(|w| w.name == worker.name)
    {
        worker.name = format!("{}-{suffix}", &base[..base.len().min(60)]);
        suffix += 1;
    }
    let mut form = snapshot.form.clone();
    form.ssh_workers.push(worker.clone());
    save(&snapshot, &form)?;
    Ok(worker)
}

fn suggested_name(host: &str) -> String {
    let host = host.rsplit('@').next().unwrap_or(host);
    let name: String = host
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(54)
        .collect();
    let name = name.trim_matches(['-', '_']);
    if name.is_empty() || name == "local" {
        "ssh-machine".into()
    } else {
        name.into()
    }
}
fn save_with(
    snapshot: &Snapshot,
    form: &Form,
    commit: impl FnOnce(&Snapshot, &[u8]) -> Result<()>,
) -> Result<Snapshot> {
    validate_changes(&snapshot.form, form)?;
    let mut root = object(snapshot.bytes.as_deref().unwrap_or(b"{}"))?;
    let mut routines = nested(&root)?;
    if form.ssh_workers != snapshot.form.ssh_workers
        || form.ssh_invalid != snapshot.form.ssh_invalid
    {
        root.insert(
            "ssh_workers".into(),
            RawValue::from_string(serde_json::to_string(&form.ssh_workers).unwrap()).unwrap(),
        );
    }
    if form.model != snapshot.form.model {
        set(&mut root, "model", &form.model);
    }
    if form.effort != snapshot.form.effort {
        set(&mut root, "effort", &form.effort);
    }
    if form.routine_model != snapshot.form.routine_model {
        set(&mut routines, "model", &form.routine_model);
    }
    if form.budget != snapshot.form.budget {
        if form.budget.trim().is_empty() {
            routines.remove("budget");
        } else {
            routines.insert(
                "budget".into(),
                RawValue::from_string(form.budget.trim().parse::<i64>().unwrap().to_string())
                    .unwrap(),
            );
        }
    }
    if form.off != snapshot.form.off {
        routines.insert(
            "off".into(),
            RawValue::from_string(form.off.to_string()).unwrap(),
        );
    }
    if form.sounds_off != snapshot.form.sounds_off {
        root.insert(
            SOUNDS.into(),
            RawValue::from_string((!form.sounds_off).to_string()).unwrap(),
        );
    }
    if form.dictation_on != snapshot.form.dictation_on {
        root.insert(
            DICTATION.into(),
            RawValue::from_string(form.dictation_on.to_string()).unwrap(),
        );
    }
    if form.routine_model != snapshot.form.routine_model
        || form.budget != snapshot.form.budget
        || form.off != snapshot.form.off
    {
        root.insert(
            "routines".into(),
            RawValue::from_string(serde_json::to_string(&routines).unwrap()).unwrap(),
        );
    }
    let bytes = serde_json::to_vec_pretty(&root).map_err(|e| e.to_string())?;
    commit(snapshot, &bytes)?;
    decode(snapshot.path.clone(), Some(bytes))
}
fn atomic(snapshot: &Snapshot, bytes: &[u8]) -> Result<()> {
    let parent = snapshot
        .path
        .parent()
        .ok_or("Settings path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temp = parent.join(format!(
        ".settings-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        // optimistic comparison, not a filesystem compare-and-swap.
        if read(&snapshot.path)? != snapshot.bytes {
            return Err("Settings changed on disk. Reload before saving".into());
        }
        fs::rename(&temp, &snapshot.path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> PathBuf {
        static ID: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ev-settings-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }
    #[test]
    fn preview_settings_reload_independently_and_preserve_partial_defaults() {
        let path = fixture();
        let defaults = crate::file_preview::Limits::default();
        assert_eq!(preview_limits(&path).unwrap(), defaults);
        fs::write(
            &path,
            br#"{"model":false,"preview":{"max_mermaid_diagrams":3}}"#,
        )
        .unwrap();
        assert_eq!(
            preview_limits(&path).unwrap(),
            crate::file_preview::Limits {
                max_mermaid_diagrams: 3,
                ..defaults
            }
        );
        fs::write(
            &path,
            br#"{"preview":{"max_mermaid_bytes":32768,"max_mermaid_marks":1000}}"#,
        )
        .unwrap();
        assert_eq!(
            preview_limits(&path).unwrap(),
            crate::file_preview::Limits {
                max_mermaid_bytes: 32768,
                max_mermaid_marks: 1000,
                ..defaults
            }
        );
        for invalid in [
            "null",
            "[]",
            r#"{"max_mermaid_diagrams":-1}"#,
            r#"{"max_mermaid_bytes":1.5}"#,
            r#"{"max_mermaid_marks":"100"}"#,
        ] {
            fs::write(&path, format!("{{\"preview\":{invalid}}}")).unwrap();
            assert!(preview_limits(&path).is_err(), "{invalid}");
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn ssh_roundtrip_preserves_unknown_keys_and_detects_conflicts() {
        let path = fixture();
        fs::write(&path, br#"{"future":{"nested":42},"ssh_workers":[]}"#).unwrap();
        let snapshot = load(path.clone()).unwrap();
        let mut form = snapshot.form.clone();
        form.ssh_workers.push(SSHWorker {
            name: "mini".into(),
            host: "lima-mini".into(),
            config: "/tmp/config".into(),
            socket: "/remote/ev.sock".into(),
        });
        let saved = save(&snapshot, &form).unwrap();
        assert_eq!(saved.form.ssh_workers, form.ssh_workers);
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["future"]["nested"], 42);
        assert!(
            save(&snapshot, &form)
                .unwrap_err()
                .contains("changed on disk")
        );
        form.ssh_workers.clear();
        assert_eq!(save(&saved, &form).unwrap().form.ssh_workers.len(), 0);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn onboarding_add_preserves_settings_and_uses_unique_names() {
        let path = fixture();
        fs::write(&path, br#"{"future":42,"model":"custom","ssh_workers":[{"name":"dev-box","host":"other","socket":"/s"}]}"#).unwrap();
        let worker = SSHWorker {
            host: "me@Dev.Box".into(),
            socket: "/remote/ev.sock".into(),
            ..SSHWorker::default()
        };
        let saved = add_worker_at(path.clone(), worker.clone()).unwrap();
        assert_eq!(saved.name, "dev-box-2");
        assert_eq!(add_worker_at(path.clone(), worker).unwrap(), saved);
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["future"], 42);
        assert_eq!(value["model"], "custom");
        assert_eq!(value["ssh_workers"].as_array().unwrap().len(), 2);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn onboarding_refuses_invalid_workers_without_replacing_them() {
        for bytes in [
            br#"{"ssh_workers":null}"#.as_slice(),
            br#"{"ssh_workers":[{"name":"local","host":"x","socket":"/s"}]}"#,
        ] {
            let path = fixture();
            fs::write(&path, bytes).unwrap();
            assert!(
                add_worker_at(
                    path.clone(),
                    SSHWorker {
                        host: "new".into(),
                        socket: "/s".into(),
                        ..SSHWorker::default()
                    }
                )
                .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }
    #[test]
    fn unchanged_malformed_ssh_value_survives_unrelated_save() {
        let path = fixture();
        fs::write(&path, br#"{"ssh_workers":null}"#).unwrap();
        let snapshot = load(path.clone()).unwrap();
        assert!(snapshot.form.ssh_invalid.is_some());
        let mut form = snapshot.form.clone();
        form.model = "other".into();
        let saved = save(&snapshot, &form).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(value["ssh_workers"].is_null());
        form.ssh_invalid = None;
        assert!(save(&saved, &form).unwrap().form.ssh_invalid.is_none());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn ssh_validation_rejects_injection_and_colliding_names() {
        let good = SSHWorker {
            name: "mini".into(),
            host: "mini".into(),
            config: String::new(),
            socket: "/remote/ev.sock".into(),
        };
        assert!(validate_workers(std::slice::from_ref(&good)).is_ok());
        assert!(validate_workers(&[good.clone(), good.clone()]).is_err());
        for (name, host, socket, config) in [
            ("Mini", "mini", "/s", ""),
            ("local", "mini", "/s", ""),
            ("mini", "-option", "/s", ""),
            ("mini", "mini", "/s:host:1", ""),
            ("mini", "mini", "/tmp/%h.sock", ""),
            ("mini", "mini", "/tmp/${HOME}.sock", ""),
            ("mini", "mini", "/s", "/tmp/%h"),
            ("mini", "mini", "/s", "/tmp/${HOME}"),
            ("mini", "mini", "/s", "relative"),
        ] {
            assert!(
                validate_workers(&[SSHWorker {
                    name: name.into(),
                    host: host.into(),
                    socket: socket.into(),
                    config: config.into()
                }])
                .is_err()
            );
        }
    }
    #[test]
    fn ssh_socket_backslash_is_not_a_literal_forward_path() {
        let mut worker = SSHWorker {
            name: "mini".into(),
            host: "mini".into(),
            config: String::new(),
            socket: r"/tmp/ev\.sock".into(),
        };
        assert!(validate_workers(std::slice::from_ref(&worker)).is_err());
        worker.socket = "/tmp/ev.sock".into();
        worker.config = r"/tmp/ssh\config".into();
        assert!(validate_workers(&[worker]).is_ok());
    }
    #[test]
    fn unrelated_edit_preserves_nonpositive_inherited_budget() {
        let path = fixture();
        fs::write(&path, br#"{"routines":{"off":true,"budget":0}}"#).unwrap();
        let snapshot = load(path.clone()).unwrap();
        let mut form = snapshot.form.clone();
        form.model = "custom".into();
        let saved = save(&snapshot, &form).unwrap();
        assert_eq!(saved.form.budget, "0");
        form.budget = "-2".into();
        assert!(save(&saved, &form).is_err());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn dictation_defaults_off_and_saves_only_when_changed() {
        let path = fixture();
        fs::write(&path, br#"{"model":"m"}"#).unwrap();
        let snapshot = load(path.clone()).unwrap();
        assert!(!snapshot.form.dictation_on);
        let mut form = snapshot.form.clone();
        form.effort = "low".into();
        let saved = save(&snapshot, &form).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains(DICTATION));
        form.dictation_on = true;
        let saved = save(&saved, &form).unwrap();
        assert!(saved.form.dictation_on);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(r#""dictation": true"#)
        );
        fs::write(&path, br#"{"dictation":"yes"}"#).unwrap();
        assert!(load(path.clone()).is_err());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn notification_sounds_default_on_and_save_only_when_changed() {
        let path = fixture();
        fs::write(&path, br#"{"model":"m"}"#).unwrap();
        let snapshot = load(path.clone()).unwrap();
        assert!(!snapshot.form.sounds_off);
        let mut form = snapshot.form.clone();
        form.effort = "low".into();
        let saved = save(&snapshot, &form).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains(SOUNDS));
        form.sounds_off = true;
        let saved = save(&saved, &form).unwrap();
        assert!(saved.form.sounds_off);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(r#""notification_sounds": false"#)
        );
        fs::write(&path, br#"{"notification_sounds":"no"}"#).unwrap();
        assert!(load(path.clone()).is_err());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn save_keeps_its_own_bytes_after_another_writer_commits() {
        let path = fixture();
        let snapshot = load(path.clone()).unwrap();
        let form = Form {
            model: "ours".into(),
            ..Form::default()
        };
        let saved = save_with(&snapshot, &form, |snapshot, bytes| {
            atomic(snapshot, bytes)?;
            fs::write(&snapshot.path, br#"{"model":"theirs"}"#).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(saved.form, form);
        assert!(save(&saved, &form).unwrap_err().contains("changed on disk"));
        assert_eq!(load(path.clone()).unwrap().form.model, "theirs");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn preserves_unknown_numbers_and_nested_fields() {
        let path = fixture();
        fs::write(&path, br#"{"huge":123456789012345678901234567890,"model":"old","routines":{"jev":{"on":true},"custom":1.234567890123456789}}"#).unwrap();
        let snapshot = load(path.clone()).unwrap();
        let mut form = snapshot.form.clone();
        form.model = "custom-model".into();
        form.budget = "12".into();
        save(&snapshot, &form).unwrap();
        let bytes = fs::read_to_string(&path).unwrap();
        assert!(bytes.contains("123456789012345678901234567890"));
        assert!(bytes.contains("1.234567890123456789"));
        assert!(bytes.contains("\"jev\""));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn creates_removes_overrides_and_detects_conflicts() {
        let path = fixture();
        let snapshot = load(path.clone()).unwrap();
        let mut form = snapshot.form.clone();
        form.model = "custom".into();
        let saved = save(&snapshot, &form).unwrap();
        assert!(path.exists());
        assert!(save(&snapshot, &Form::default()).is_err());
        let cleared = save(&saved, &Form::default()).unwrap();
        assert!(
            !object(cleared.bytes.as_ref().unwrap())
                .unwrap()
                .contains_key("model")
        );
        fs::write(&path, b"{ }\n").unwrap();
        assert!(save(&cleared, &Form::default()).is_err());
        fs::remove_file(&path).unwrap();
        assert!(save(&cleared, &Form::default()).is_err());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn rejects_malformed_and_conflicting_structures() {
        let path = fixture();
        for bytes in [
            "{",
            "[]",
            "null",
            "{\"routines\":[]}",
            "{\"routines\":null}",
            "{\"model\":42}",
            "{\"routines\":{\"off\":1}}",
        ] {
            fs::write(&path, bytes).unwrap();
            assert!(load(path.clone()).is_err(), "{bytes}");
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn validates_server_supported_efforts() {
        for effort in ["", "minimal", "low", "medium", "high", " high "] {
            assert!(
                validate(&Form {
                    effort: effort.into(),
                    ..Form::default()
                })
                .is_ok(),
                "{effort:?}"
            );
        }
        for effort in ["none", "xhigh", "unknown", "HIGH", "high\n"] {
            assert!(
                validate(&Form {
                    effort: effort.into(),
                    ..Form::default()
                })
                .is_err(),
                "{effort:?}"
            );
        }
    }
    #[test]
    fn validates_positive_integer_budget() {
        for budget in ["-1", "0", "1.5", "abc", "9223372036854775808"] {
            assert!(
                validate(&Form {
                    budget: budget.into(),
                    ..Form::default()
                })
                .is_err()
            );
        }
        for budget in ["", "1", " 60 "] {
            assert!(
                validate(&Form {
                    budget: budget.into(),
                    model: "custom/provider-id".into(),
                    ..Form::default()
                })
                .is_ok()
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_writes_private_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let path = fixture();
        let target = path.with_extension("target");
        fs::write(&target, "{}").unwrap();
        symlink(&target, &path).unwrap();
        assert!(load(path.clone()).is_err());
        fs::remove_file(&path).unwrap();
        let snapshot = load(path.clone()).unwrap();
        save(&snapshot, &Form::default()).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
