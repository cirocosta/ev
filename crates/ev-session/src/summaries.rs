//! Listing summaries of unloaded sessions, kept across restarts. Each
//! summary is tied to the journal stamp it was folded from, so a journal
//! that changed is described again; the file names the summary format
//! that wrote it, since another format may summarize differently.
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

const FILE: &str = ".summaries.json";
/// A larger file is ignored rather than read.
const MAX_BYTES: u64 = 64 << 20;

/// Summaries by session id, each with the stamp of the journal it came
/// from. Listings share them while they stand.
#[derive(Default)]
pub(crate) struct KeptSummaries {
    pub map: HashMap<String, (String, Arc<Value>)>,
    /// A summary was added since the last snapshot to write.
    pub changed: bool,
    /// The file is not read yet; the first user reads it.
    pub pending: bool,
    /// Snapshots taken to write, and the number of the last written.
    pub snapshots: u64,
    pub written: Arc<Mutex<u64>>,
}

/// The format of the summaries this build writes. Bump it whenever
/// `summarize` or the authoritative fold changes what a journal
/// summarizes to: a saved summary of another format is folded again.
/// `fixtures_summarize_as_this_version_recorded` checks the covered journals.
pub(crate) const VERSION: u64 = 10;

/// The summaries `directory` keeps for this format; none when it keeps
/// none, they are unreadable, or another format wrote them.
pub(crate) fn load(directory: &Path) -> KeptSummaries {
    let path = directory.join(FILE);
    let read = || -> Option<HashMap<String, (String, Arc<Value>)>> {
        if fs::symlink_metadata(&path).ok()?.len() > MAX_BYTES {
            return None;
        }
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        if saved["version"].as_u64() != Some(VERSION) {
            return None;
        }
        let Value::Object(summaries) = saved["summaries"].take() else {
            return None;
        };
        Some(
            summaries
                .into_iter()
                .filter_map(|(id, mut entry)| {
                    let stamp = entry["stamp"].as_str()?.to_owned();
                    Some((id, (stamp, Arc::new(entry["summary"].take()))))
                })
                .collect(),
        )
    };
    KeptSummaries {
        map: read().unwrap_or_default(),
        ..KeptSummaries::default()
    }
}

/// The file a `Value` of the summaries would make, without copying them
/// into one. Only its parsed content matters: `load` parses it.
#[derive(Serialize)]
struct Saved<'a> {
    summaries: BTreeMap<&'a str, Entry<'a>>,
    version: u64,
}
#[derive(Serialize)]
struct Entry<'a> {
    stamp: &'a str,
    summary: &'a Value,
}

/// The summaries of some ids, to write once their locks are released.
pub(crate) struct Snapshot {
    summaries: Vec<(String, String, Arc<Value>)>,
    number: u64,
    pub written: Arc<Mutex<u64>>,
}

/// The summaries of `ids` to write, when one was added since the last
/// snapshot.
pub(crate) fn snapshot(kept: &mut KeptSummaries, ids: &[String]) -> Option<Snapshot> {
    if !kept.changed {
        return None;
    }
    kept.changed = false;
    kept.snapshots += 1;
    let summaries = ids
        .iter()
        .filter_map(|id| {
            let (stamp, summary) = kept.map.get(id)?;
            // another build may read a journal this one calls damaged.
            summary
                .get("damaged")
                .is_none()
                .then(|| (id.clone(), stamp.clone(), summary.clone()))
        })
        .collect();
    Some(Snapshot {
        summaries,
        number: kept.snapshots,
        written: kept.written.clone(),
    })
}

impl Snapshot {
    /// Write the summaries, unless a later snapshot is written already.
    /// The file is a cache: a write that fails or is lost only costs
    /// folding those journals again, so it is replaced without a sync.
    pub(crate) fn write(self, directory: &Path) {
        let saved = Saved {
            summaries: self
                .summaries
                .iter()
                .map(|(id, stamp, summary)| (id.as_str(), Entry { stamp, summary }))
                .collect(),
            version: VERSION,
        };
        let Ok(bytes) = serde_json::to_vec(&saved) else {
            return;
        };
        // writers that took their snapshots in turn may get here out of
        // order; one at a time, since they share the temporary file.
        let mut written = crate::lock(&self.written);
        if *written > self.number {
            return;
        }
        *written = self.number;
        let temporary = directory.join(format!("{FILE}.{}", std::process::id()));
        let result = (|| {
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
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, json};

    #[test]
    fn summaries_load_only_for_the_format_that_saved_them() {
        let root = std::env::temp_dir().join(format!("ev-summaries-{}", crate::new_id()));
        fs::create_dir(&root).unwrap();
        let directory = root.as_path();
        let mut kept = KeptSummaries::default();
        kept.map.insert(
            "a".into(),
            ("1:2:3".into(), Arc::new(json!({"id":"a","title":"kept"}))),
        );
        kept.map
            .insert("gone".into(), ("4".into(), Arc::new(json!({}))));
        kept.map.insert(
            "b".into(),
            ("5".into(), Arc::new(json!({"id":"b","n":1.50,"z":[]}))),
        );
        kept.changed = true;
        let older = snapshot(&mut kept, &["b".into()]).unwrap();
        assert!(!kept.changed);
        assert!(snapshot(&mut kept, &["a".into()]).is_none());
        kept.changed = true;
        snapshot(&mut kept, &["b".into(), "a".into()])
            .unwrap()
            .write(directory);
        // an older snapshot that gets to its write later does not replace
        // the newer file.
        older.write(directory);
        // what a value of the summaries holds.
        let saved: Value =
            serde_json::from_slice(&fs::read(directory.join(FILE)).unwrap()).unwrap();
        let summaries: Map<String, Value> = ["a", "b"]
            .into_iter()
            .map(|id| {
                let (stamp, summary) = &kept.map[id];
                (id.into(), json!({"stamp": stamp, "summary": **summary}))
            })
            .collect();
        let value = json!({"version": VERSION, "summaries": summaries});
        assert_eq!(saved, value);
        let loaded = load(directory);
        assert_eq!(loaded.map.len(), 2);
        assert_eq!(
            loaded.map["a"],
            ("1:2:3".into(), Arc::new(json!({"id":"a","title":"kept"})))
        );
        assert!(!loaded.changed);
        let path = directory.join(FILE);
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved["version"] = json!(VERSION + 1);
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(load(directory).map.is_empty());
        fs::write(&path, b"not json").unwrap();
        assert!(load(directory).map.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    /// The protocol fixtures and a labelled session with a waiting question
    /// card, as `VERSION` summarizes them. For a format change, bump
    /// `VERSION` and record again with `EV_UPDATE_SUMMARIES=1`. If only a
    /// fixture changed, edit its recorded summary without bumping `VERSION`.
    #[test]
    fn fixtures_summarize_as_this_version_recorded() {
        let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut paths: Vec<_> = fs::read_dir(crate_root.join("../ev-protocol/tests/fixtures"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "jsonl")
            })
            .collect();
        assert!(paths.len() > 10, "the protocol fixtures moved");
        paths.push(crate_root.join("src/summaries/waiting-question.jsonl"));
        paths.sort();
        let mut summaries = Map::new();
        for path in paths {
            let mut state = ev_protocol::authority::AuthoritativeState::default();
            // listings fold keeping lines; the summary must not tell.
            let mut lined = ev_protocol::authority::AuthoritativeState::default();
            crate::journal::Journal::fold(&path, |text, line| {
                lined.apply_text(text, &line)?;
                state
                    .apply(&serde_json::from_str(text).unwrap())
                    .map_err(crate::SessionError::from)
            })
            .unwrap();
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let summary = crate::summarize(&state, "", 0, "");
            assert_eq!(summary, crate::summarize(&lined, "", 0, ""));
            summaries.insert(name, summary);
        }
        let current = json!({"version": VERSION, "summaries": summaries});
        let record = crate_root.join("src/summaries/fixtures.json");
        let recorded: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        if recorded == current {
            return;
        }
        assert_ne!(
            recorded["version"],
            json!(VERSION),
            "the fixtures summarize differently: bump summaries::VERSION, \
             then rerun with EV_UPDATE_SUMMARIES=1"
        );
        if std::env::var_os("EV_UPDATE_SUMMARIES").is_some() {
            let mut bytes = serde_json::to_vec_pretty(&current).unwrap();
            bytes.push(b'\n');
            fs::write(&record, bytes).unwrap();
            return;
        }
        panic!("summaries::VERSION changed: rerun with EV_UPDATE_SUMMARIES=1");
    }
}
