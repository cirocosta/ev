//! Listing summaries of unloaded sessions, kept across restarts. Each
//! summary is tied to the journal stamp it was folded from, so a journal
//! that changed is described again; the file names the build that wrote
//! it, since another build may summarize differently.
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;

const FILE: &str = ".summaries.json";
/// A larger file is ignored rather than read.
const MAX_BYTES: u64 = 64 << 20;

/// Summaries by session id, each with the stamp of the journal it came
/// from.
#[derive(Default)]
pub(crate) struct Peeks {
    pub map: HashMap<String, (String, Value)>,
    /// A summary was added since the file was last written.
    pub changed: bool,
}

/// The running build: a rebuilt executable has another size or time.
fn build() -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(std::env::current_exe().ok()?).ok()?;
    Some(format!(
        "{}:{}:{}:{}",
        env!("CARGO_PKG_VERSION"),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec()
    ))
}

/// The summaries `directory` keeps for this build; none when it keeps
/// none, they are unreadable, or another build wrote them.
pub(crate) fn load(directory: &Path) -> Peeks {
    let path = directory.join(FILE);
    let read = || -> Option<HashMap<String, (String, Value)>> {
        if fs::symlink_metadata(&path).ok()?.len() > MAX_BYTES {
            return None;
        }
        let saved: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        if saved["build"].as_str() != Some(build()?.as_str()) {
            return None;
        }
        let summaries = saved["summaries"].as_object()?;
        Some(
            summaries
                .iter()
                .filter_map(|(id, entry)| {
                    let stamp = entry["stamp"].as_str()?;
                    Some((id.clone(), (stamp.to_owned(), entry["summary"].clone())))
                })
                .collect(),
        )
    };
    Peeks {
        map: read().unwrap_or_default(),
        changed: false,
    }
}

/// Writes the summaries of `ids` when one was added since the last write.
/// The file is a cache: a write that fails or is lost only costs folding
/// those journals again, so it is replaced without a sync.
pub(crate) fn save(directory: &Path, peeks: &mut Peeks, ids: &[String]) {
    if !peeks.changed {
        return;
    }
    peeks.changed = false;
    let Some(build) = build() else { return };
    let summaries: Map<String, Value> = ids
        .iter()
        .filter_map(|id| {
            let (stamp, summary) = peeks.map.get(id)?;
            Some((id.clone(), json!({"stamp": stamp, "summary": summary})))
        })
        .collect();
    let Ok(bytes) = serde_json::to_vec(&json!({"build": build, "summaries": summaries})) else {
        return;
    };
    let temporary = directory.join(format!("{FILE}.{}", std::process::id()));
    let written = (|| {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        fs::rename(&temporary, directory.join(FILE))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_load_only_for_the_build_that_saved_them() {
        let root = std::env::temp_dir().join(format!("ev-summaries-{}", crate::new_id()));
        fs::create_dir(&root).unwrap();
        let directory = root.as_path();
        let mut peeks = Peeks::default();
        peeks.map.insert(
            "a".into(),
            ("1:2:3".into(), json!({"id":"a","title":"kept"})),
        );
        peeks.map.insert("gone".into(), ("4".into(), json!({})));
        peeks.changed = true;
        save(directory, &mut peeks, &["a".into()]);
        assert!(!peeks.changed);
        let loaded = load(directory);
        assert_eq!(loaded.map.len(), 1);
        assert_eq!(
            loaded.map["a"],
            ("1:2:3".into(), json!({"id":"a","title":"kept"}))
        );
        assert!(!loaded.changed);
        let path = directory.join(FILE);
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved["build"] = json!("another build");
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(load(directory).map.is_empty());
        fs::write(&path, b"not json").unwrap();
        assert!(load(directory).map.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
