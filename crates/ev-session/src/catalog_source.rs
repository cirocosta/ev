//! Projects journal records into catalog rows without opening a session owner.

use crate::{
    ErrorCode, Session, SessionError,
    attach::Dormancy,
    journal, lock,
    summary::{catalog_visible, summarize_durable},
    text, uptime, volumes,
};
use bytes::Bytes;
use ev_protocol::authority::AuthoritativeState;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

use crate::catalog::{
    Cache, CapturedFold, Catalog, CatalogError, FileKey, Fold, FoldRead, FsDirectory, Loaded,
    LoadedKey, SessionId, Sessions, SystemClock,
};

pub(super) type SessionCatalog = Catalog<Source>;
type Registry = Arc<Mutex<HashMap<String, Arc<Session>>>>;

// version of the durable row and visibility projection, not the cache format.
// cached rows must use the same key/value labels as freshly folded journals.
const PROJECTION_VERSION: u32 = 13;

pub(super) struct Source {
    directory: PathBuf,
    sessions: Registry,
    dormancy: Arc<Dormancy>,
}

pub(super) fn open(
    directory: PathBuf,
    sessions: Registry,
    dormancy: Arc<Dormancy>,
) -> SessionCatalog {
    Catalog::open(
        Source {
            directory: directory.clone(),
            sessions,
            dormancy,
        },
        Box::new(FsDirectory(directory.clone())),
        Box::new(SystemClock),
        Some(Cache {
            directory,
            projection_version: PROJECTION_VERSION,
        }),
    )
}

pub(super) fn next_instance() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Sessions for Source {
    type Entry = Value;
    type Header = Value;
    const MAX_JOURNAL_BYTES: u64 = journal::ASSISTANT_BYTES + journal::ENDING_HEADROOM;

    fn fold(&self, id: SessionId) -> FoldRead<Value, Value> {
        fold(&self.directory, id)
    }

    fn loaded(&self, id: SessionId, known: Option<LoadedKey>) -> Loaded<Value> {
        let ascii = id.ascii();
        let id = std::str::from_utf8(&ascii).expect("hex session id");
        let session = lock(&self.sessions).get(id).cloned();
        session.map_or(Loaded::Absent, |session| session.catalog_row(known))
    }

    fn dynamic_ids(&self) -> HashSet<SessionId> {
        let mut ids: HashSet<_> = lock(&self.sessions)
            .keys()
            .filter_map(|id| SessionId::parse(id))
            .collect();
        self.dormancy.visit_watched(|id| {
            if let Some(id) = SessionId::parse(id) {
                ids.insert(id);
            }
        });
        ids
    }

    fn watchers(&self, id: SessionId) -> usize {
        let ascii = id.ascii();
        self.dormancy
            .watchers(std::str::from_utf8(&ascii).expect("hex session id"))
    }

    fn placeholder(
        &self,
        id: SessionId,
        error: &str,
        header: Option<&Value>,
        modified: SystemTime,
    ) -> Value {
        placeholder(id, error, header, modified)
    }

    fn set_watchers(&self, row: &mut Value, watchers: usize) {
        row["watchers"] = json!(watchers);
    }

    fn updated<'a>(&self, row: &'a Value) -> &'a str {
        text(row, "updated")
    }

    fn legacy_visible(&self, row: &Value) -> bool {
        crate::assistant::legacy_visible(row)
    }

    fn encode(&self, row: &Value) -> Vec<u8> {
        serde_json::to_vec(row).expect("catalog row is JSON")
    }

    fn decode(&self, bytes: &[u8]) -> Option<Value> {
        serde_json::from_slice::<Value>(bytes)
            .ok()
            .filter(Value::is_object)
    }

    fn log_damage(&self, id: SessionId, error: &str) {
        eprintln!("ev: session {id} has a damaged journal: {error}");
    }
}

impl Session {
    pub(super) fn catalog_row(&self, known: Option<LoadedKey>) -> Loaded<Value> {
        self.catalog_row_with(known, || self.running_shells())
    }

    pub(super) fn catalog_row_with(
        &self,
        known: Option<LoadedKey>,
        mut running_shells: impl FnMut() -> usize,
    ) -> Loaded<Value> {
        self.summaries_read.store(uptime(), Ordering::Relaxed);
        loop {
            let version = self.summary_version.load(Ordering::Acquire);
            let shells = running_shells();
            let key = LoadedKey {
                instance: self.catalog_instance,
                version,
                shells,
            };
            if known == Some(key) {
                return Loaded::Unchanged;
            }
            let entry = self
                .with_summary_projection(|projection| {
                    (!projection.hidden).then(|| projection.row.clone())
                })
                .map(|mut row| {
                    row["watchers"] = json!(lock(&self.subscribers).senders.len());
                    row["shells"] = json!(shells);
                    row
                });
            if self.summary_version.load(Ordering::Acquire) == version {
                return Loaded::Changed { key, entry };
            }
        }
    }
}

fn fold(directory: &Path, id: SessionId) -> FoldRead<Value, Value> {
    capture(&directory.join(format!("{id}.jsonl")))
}

fn capture(path: &Path) -> FoldRead<Value, Value> {
    let file = journal::open_passive(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let before = FileKey::of(&metadata);
    let fold = if journal::check_bounded(&file, &metadata).is_err() {
        Fold::Invalid {
            error: "session journal must be a bounded regular file".into(),
            header: volumes::read_passive_header(&file),
        }
    } else {
        let len = usize::try_from(before.size).expect("bounded journal length fits usize");
        let mut bytes = Vec::with_capacity(len);
        (&file).take(before.size).read_to_end(&mut bytes)?;
        if bytes.len() != len {
            // EOF before the selected length is truncation, not a torn record.
            return Ok(None);
        }
        project(&Bytes::from(bytes))
    };
    let after = FileKey::of(&file.metadata()?);
    Ok(Some(CapturedFold {
        before,
        after,
        fold,
    }))
}

fn project(bytes: &Bytes) -> Fold<Value, Value> {
    let mut state = AuthoritativeState::default();
    // The passive reader accepts a complete prefix and never repairs a torn tail.
    match journal::scan_captured(bytes.clone(), |text, line| {
        state.apply_text(text, &line).map_err(SessionError::from)
    }) {
        Ok(_) => {
            let header_id = crate::text(&state.session, "id");
            if header_id.is_empty() {
                return Fold::Empty;
            }
            let hidden = !catalog_visible(&state);
            Fold::Session {
                header_id: header_id.to_owned(),
                hidden,
                entry: if hidden {
                    Value::Null
                } else {
                    summarize_durable(&state)
                },
            }
        }
        Err(error) => match error.code {
            ErrorCode::Invalid => Fold::Invalid {
                error: error.message,
                header: volumes::read_passive_header(bytes.as_ref()),
            },
            _ => Fold::Unavailable(error.message),
        },
    }
}

pub(super) fn placeholder(
    id: SessionId,
    error: &str,
    header: Option<&Value>,
    modified: SystemTime,
) -> Value {
    let updated: chrono::DateTime<chrono::Utc> = modified.into();
    let mut row = json!({
        "id": id.to_string(),
        "cwd": "",
        "status": "closed",
        "title": "Damaged journal",
        "updated": updated,
        "damaged": error,
        "watchers": 0,
    });
    if let Some(description) = header.and_then(|header| header["session"].as_object()) {
        if let Some(assistant) = description.get("assistant") {
            row["assistant"] = assistant.clone();
        }
    } else {
        row["assistant_discovery_unknown"] = json!(true);
    }
    row
}

impl From<CatalogError> for SessionError {
    fn from(error: CatalogError) -> Self {
        match error {
            CatalogError::Invalid(message) => Self::invalid(message),
            CatalogError::NotFound => Self::not_found(),
            CatalogError::Unavailable(message) => Self::unavailable(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn upgrading_a_v10_catalog_refolds_retired_ownership_without_writing_journals() {
        let directory =
            std::env::temp_dir().join(format!("ev-catalog-upgrade-{}", crate::new_id()));
        fs::create_dir(&directory).unwrap();
        let old = Catalog::open(
            Source {
                directory: directory.clone(),
                sessions: Arc::default(),
                dormancy: Arc::default(),
            },
            Box::new(FsDirectory(directory.clone())),
            Box::new(SystemClock),
            Some(Cache {
                directory: directory.clone(),
                projection_version: 10,
            }),
        );
        let retired = crate::new_id();
        let plain = crate::new_id();
        let volume = crate::new_id();
        let handle = crate::new_id();
        let time = "2026-01-01T00:00:00Z";
        let descriptions = [
            json!({"id":retired,"cwd":"/old","pod":{"provider":"docker"}}),
            json!({"id":plain,"cwd":"/plain"}),
            json!({"id":volume,"cwd":format!("/volumes/live/{handle}/data"),
                "volume":{"handle":handle,"request_hash":"0".repeat(64),"inputs":[]}}),
        ];
        let mut journals = Vec::new();
        for description in descriptions {
            let id = text(&description, "id");
            let path = directory.join(format!("{id}.jsonl"));
            let header = json!({"seq":1,"type":"session","time":time,"session":description});
            let bytes = format!("{header}\n");
            fs::write(&path, &bytes).unwrap();
            old.retired(
                SessionId::parse(id).unwrap(),
                FileKey::of(&fs::metadata(&path).unwrap()),
                Some(json!({"id":id,"cwd":description["cwd"],"status":"idle","updated":time})),
            );
            journals.push((path, bytes));
        }
        old.flush().unwrap();
        assert!(
            old.list()
                .unwrap()
                .iter()
                .any(|row| row["id"] == retired && row["status"] == "idle")
        );
        drop(old);

        let upgraded = open(directory.clone(), Arc::default(), Arc::default());
        let rows = upgraded.list().unwrap();
        let row = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap();
        assert_eq!(row(&plain)["status"], "idle");
        assert_eq!(row(&volume)["volume"]["handle"], handle);
        let refused = row(&retired);
        assert_eq!(refused["status"], "closed");
        assert_eq!(refused["title"], "Damaged journal");
        assert!(text(refused, "damaged").contains("retired session ownership field: pod"));
        for (path, expected) in journals {
            assert_eq!(fs::read_to_string(path).unwrap(), expected);
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_v11_catalog_refolds_retired_approval_fields_without_writing_journals() {
        let directory =
            std::env::temp_dir().join(format!("ev-catalog-upgrade-{}", crate::new_id()));
        fs::create_dir(&directory).unwrap();
        let id = crate::new_id();
        let path = directory.join(format!("{id}.jsonl"));
        let time = "2026-01-01T00:00:00Z";
        let header =
            json!({"seq":1,"type":"session","time":time,"session":{"id":id,"cwd":"/work"}});
        let bytes = format!("{header}\n");
        fs::write(&path, &bytes).unwrap();
        let old = Catalog::open(
            Source {
                directory: directory.clone(),
                sessions: Arc::default(),
                dormancy: Arc::default(),
            },
            Box::new(FsDirectory(directory.clone())),
            Box::new(SystemClock),
            Some(Cache {
                directory: directory.clone(),
                projection_version: 11,
            }),
        );
        old.retired(
            SessionId::parse(&id).unwrap(),
            FileKey::of(&fs::metadata(&path).unwrap()),
            Some(
                json!({"id":id,"cwd":"/work","status":"approval","updated":time,
                "approval":{"id":"a"},"permissions":"ask"}),
            ),
        );
        old.flush().unwrap();
        assert_eq!(old.list().unwrap()[0]["status"], "approval");
        drop(old);

        let upgraded = open(directory.clone(), Arc::default(), Arc::default());
        let rows = upgraded.list().unwrap();
        assert_eq!(rows[0]["status"], "idle");
        assert!(rows[0].get("approval").is_none());
        assert!(rows[0].get("permissions").is_none());
        assert_eq!(fs::read_to_string(path).unwrap(), bytes);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn durable_projection_matches_the_recorded_fixtures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut paths: Vec<_> = fs::read_dir(root.join("../ev-protocol/tests/fixtures"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .collect();
        paths.push(root.join("src/summaries/waiting-question.jsonl"));
        paths.sort();
        let source = Source {
            directory: root.into(),
            sessions: Arc::default(),
            dormancy: Arc::default(),
        };
        let mut summaries = serde_json::Map::new();
        for path in paths {
            let name = path.file_stem().unwrap().to_str().unwrap();
            let captured = capture(&path).unwrap().unwrap();
            let Fold::Session {
                header_id,
                hidden: false,
                entry,
            } = captured.fold
            else {
                panic!("{name}: expected a visible session");
            };
            assert_eq!(header_id, text(&entry, "id"), "{name}");
            assert!(source.legacy_visible(&entry), "{name}");
            assert_eq!(
                source.decode(&source.encode(&entry)).as_ref(),
                Some(&entry),
                "{name}"
            );

            let mut decoded = AuthoritativeState::default();
            for line in fs::read_to_string(&path).unwrap().lines() {
                decoded.apply(&serde_json::from_str(line).unwrap()).unwrap();
            }
            assert_eq!(entry, summarize_durable(&decoded), "{name}");
            summaries.insert(name.to_owned(), entry);
        }

        let current = json!({"version": PROJECTION_VERSION, "summaries": summaries});
        let record = root.join("src/summaries/fixtures.json");
        let recorded: Value = serde_json::from_reader(fs::File::open(&record).unwrap()).unwrap();
        if recorded == current {
            return;
        }
        assert_ne!(
            recorded["version"], PROJECTION_VERSION,
            "the durable rows changed: bump PROJECTION_VERSION before recording them"
        );
        assert!(
            std::env::var_os("EV_UPDATE_SUMMARIES").is_some(),
            "projection version changed: rerun with EV_UPDATE_SUMMARIES=1"
        );
        let mut bytes = serde_json::to_vec_pretty(&current).unwrap();
        bytes.push(b'\n');
        fs::write(record, bytes).unwrap();
    }
}
