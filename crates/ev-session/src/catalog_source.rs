//! Projects journal records into catalog rows without opening a session owner.

use crate::{
    ErrorCode, Session, SessionError, attach::Dormancy, catalog_visible, journal, lock,
    summarize_durable, text, uptime, volumes,
};
use bytes::Bytes;
use ev_protocol::authority::AuthoritativeState;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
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
            projection_version: 2,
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
    const MAX_JOURNAL_BYTES: u64 = journal::MAX_LOG_BYTES + journal::ENDING_HEADROOM;

    fn fold(&self, id: SessionId) -> FoldRead<Value, Value> {
        fold(&self.directory, id)
    }

    fn loaded(&self, id: SessionId, known: Option<LoadedKey>) -> Loaded<Value> {
        let ascii = id.ascii();
        let id = std::str::from_utf8(&ascii).expect("hex session id");
        let session = lock(&self.sessions).get(id).cloned();
        session.map_or(Loaded::Absent, |session| session.catalog_row(known))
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
        self.summaries_read.store(uptime(), Ordering::Relaxed);
        loop {
            let version = self.summary_version.load(Ordering::Acquire);
            let shells = self.running_shells();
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
    let path = directory.join(format!("{id}.jsonl"));
    let file = journal::open_passive(&path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let before = FileKey::of(&metadata);
    let fold = if before.size > Source::MAX_JOURNAL_BYTES {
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
