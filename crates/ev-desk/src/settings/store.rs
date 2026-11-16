//! The viewer's own settings file, `~/.ev/settings.json` (`EV_HOME`
//! moves it): read as a form, written back with everything the form does
//! not own left as it was on disk.
//!
//! These are the old viewer's rules and words
//! (`144c5067:crates/ev-view/src/settings/store.rs`), because both
//! viewers and the server read the same file:
//!
//! - a missing file is the defaults, and is not created by a read;
//! - a malformed file is an error the reader sees, and a save never
//!   replaces it with the defaults;
//! - unknown fields and unknown nested fields survive a save byte for
//!   value (numbers keep their digits);
//! - a save checks that the file is still the bytes it was loaded from
//!   (`Settings changed on disk. Reload before saving`), writes a private
//!   temporary file next to it and renames it over the file.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::value::RawValue;

static NEXT: AtomicU64 = AtomicU64::new(0);

type Object = BTreeMap<String, Box<RawValue>>;
type Result<T> = std::result::Result<T, String>;

/// The notification sounds key: `false` turns them off.
const SOUNDS: &str = "notification_sounds";
/// The computer-wide dictation key: `true` turns it on.
const DICTATION: &str = "dictation";

/// One SSH worker: a remote machine reached through an SSH alias.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct SshWorker {
    /// The name, the target `ssh:NAME`.
    pub name: String,
    /// The SSH alias.
    pub host: String,
    /// An optional SSH config path.
    #[serde(default)]
    pub config: String,
    /// The remote ev socket path.
    pub socket: String,
}

/// What the viewer shows of the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    /// The SSH workers.
    pub ssh_workers: Vec<SshWorker>,
    /// Why the `ssh_workers` value cannot be shown, when it cannot.
    pub ssh_invalid: Option<String>,
    // the old viewer's form also carried these: the server's defaults of
    // an older version, kept so that a save leaves them as they are
    /// `model`.
    pub model: String,
    /// `effort`.
    pub effort: String,
    /// `routines.model`.
    pub routine_model: String,
    /// `routines.budget`.
    pub budget: String,
    /// `routines.off`.
    pub off: bool,
    /// The viewer's notification sounds are off (`"notification_sounds": false`).
    pub sounds_off: bool,
    /// Computer-wide dictation is on (`"dictation": true`); off by default.
    pub dictation_on: bool,
}

/// The file as it was read: its bytes (for the conflict check) and the
/// form decoded from them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Where it was read.
    pub path: PathBuf,
    bytes: Option<Vec<u8>>,
    /// The decoded form.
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

/// Reads and decodes the file; a missing one gives the defaults. Blocks
/// on the disk: not for the UI thread.
pub fn load(path: PathBuf) -> Result<Snapshot> {
    let bytes = read(&path)?;
    decode(path, bytes)
}

/// Reads only the local preview policy, independently of server-owned
/// settings. Called once per preview on the derivation worker.
pub fn preview_limits(path: &Path) -> Result<ev_live::row::document::Limits> {
    let bytes = read(path)?;
    let root = object(bytes.as_deref().unwrap_or(b"{}"))?;
    let defaults = ev_live::row::document::Limits::default();
    let Some(raw) = root.get("preview") else {
        return Ok(defaults);
    };
    let preview =
        object(raw.get().as_bytes()).map_err(|e| format!("Invalid preview settings: {e}"))?;
    let value = |name: &str, default| {
        preview.get(name).map_or(Ok(default), |raw| {
            serde_json::from_str::<usize>(raw.get())
                .map_err(|e| format!("Invalid preview settings: {e}"))
        })
    };
    Ok(ev_live::row::document::Limits {
        max_mermaid_diagrams: value("max_mermaid_diagrams", defaults.max_mermaid_diagrams)?,
        max_mermaid_bytes: value("max_mermaid_bytes", defaults.max_mermaid_bytes)?,
        max_mermaid_marks: value("max_mermaid_marks", defaults.max_mermaid_marks)?,
    })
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
        match serde_json::from_str::<Vec<SshWorker>>(raw.get()) {
            Ok(workers) => (workers, None),
            Err(_) => (
                Vec::new(),
                Some(
                    "ssh_workers must be an array of worker objects; remove or replace the invalid value"
                        .into(),
                ),
            ),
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

fn set(map: &mut Object, key: &str, value: &str) {
    if value.trim().is_empty() {
        map.remove(key);
    } else if let Ok(json) = serde_json::to_string(value.trim())
        && let Ok(raw) = RawValue::from_string(json)
    {
        map.insert(key.into(), raw);
    }
}

fn raw(json: String) -> Result<Box<RawValue>> {
    RawValue::from_string(json).map_err(|e| e.to_string())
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

/// Why the workers cannot be saved, in the old viewer's words.
pub fn validate_workers(workers: &[SshWorker]) -> Result<()> {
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

fn validate(form: &Form) -> Result<()> {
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
    validate_workers(&form.ssh_workers)
}

/// Checks only what the edit changed: a value the form inherited from the
/// file is not the reader's to fix here.
fn validate_changes(original: &Form, form: &Form) -> Result<()> {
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

/// Writes `form` over the snapshot's file and returns the snapshot of
/// what was written. Blocks on the disk: not for the UI thread.
pub fn save(snapshot: &Snapshot, form: &Form) -> Result<Snapshot> {
    save_with(snapshot, form, atomic)
}

fn save_with(
    snapshot: &Snapshot,
    form: &Form,
    commit: impl FnOnce(&Snapshot, &[u8]) -> Result<()>,
) -> Result<Snapshot> {
    validate_changes(&snapshot.form, form)?;
    let mut root = object(snapshot.bytes.as_deref().unwrap_or(b"{}"))?;
    let mut routines = nested(&root)?;
    let before = &snapshot.form;
    if form.ssh_workers != before.ssh_workers || form.ssh_invalid != before.ssh_invalid {
        let json = serde_json::to_string(&form.ssh_workers).map_err(|e| e.to_string())?;
        root.insert("ssh_workers".into(), raw(json)?);
    }
    if form.model != before.model {
        set(&mut root, "model", &form.model);
    }
    if form.effort != before.effort {
        set(&mut root, "effort", &form.effort);
    }
    if form.routine_model != before.routine_model {
        set(&mut routines, "model", &form.routine_model);
    }
    if form.budget != before.budget {
        if form.budget.trim().is_empty() {
            routines.remove("budget");
        } else {
            let n = form
                .budget
                .trim()
                .parse::<i64>()
                .map_err(|e| e.to_string())?;
            routines.insert("budget".into(), raw(n.to_string())?);
        }
    }
    if form.off != before.off {
        routines.insert("off".into(), raw(form.off.to_string())?);
    }
    if form.sounds_off != before.sounds_off {
        root.insert(SOUNDS.into(), raw((!form.sounds_off).to_string())?);
    }
    if form.dictation_on != before.dictation_on {
        root.insert(DICTATION.into(), raw(form.dictation_on.to_string())?);
    }
    if form.routine_model != before.routine_model
        || form.budget != before.budget
        || form.off != before.off
    {
        let json = serde_json::to_string(&routines).map_err(|e| e.to_string())?;
        root.insert("routines".into(), raw(json)?);
    }
    let bytes = serde_json::to_vec_pretty(&root).map_err(|e| e.to_string())?;
    commit(snapshot, &bytes)?;
    decode(snapshot.path.clone(), Some(bytes))
}

/// The permission bits of the file at `path`, when there is one: a
/// replacement keeps what the reader gave the file.
#[cfg(unix)]
pub(crate) fn mode_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o7777)
}

/// Puts the permission bits `mode` on `file`.
#[cfg(unix)]
pub(crate) fn set_mode(file: &fs::File, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

/// Makes a rename in `dir` durable. A file system that refuses to sync
/// a directory leaves the rename as it is: the write itself has
/// happened, so the refusal is not a failed save.
pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// A private temporary file next to the settings, renamed over them. The
/// file keeps the mode it had; a new one is private.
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
        #[cfg(unix)]
        if let Some(mode) = mode_of(&snapshot.path) {
            set_mode(&file, mode).map_err(|e| e.to_string())?;
        }
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        // an optimistic comparison, not a filesystem compare-and-swap
        if read(&snapshot.path)? != snapshot.bytes {
            return Err("Settings changed on disk. Reload before saving".into());
        }
        fs::rename(&temp, &snapshot.path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    } else {
        sync_dir(parent);
    }
    result
}

#[cfg(test)]
mod tests;
