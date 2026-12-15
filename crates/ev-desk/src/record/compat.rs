//! Tests that the old viewer's reader accepts what this crate writes.
//!
//! The structs below copy the shapes of the old `ev-view` readers (field
//! names, required fields, defaults), so a change here that would stop
//! the old viewer from reading a file fails a test before it ships.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::Value;

use super::workbench::{Anchor, SessionKey};
use super::{Layout, Seen, WorkbenchFile};

#[derive(Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct OldPanes {
    sidebar: f32,
    sidebar_open: bool,
    inspector: f32,
    inspector_open: bool,
    compact: bool,
}

impl Default for OldPanes {
    fn default() -> Self {
        Self {
            sidebar: 272.,
            sidebar_open: true,
            inspector: 280.,
            inspector_open: true,
            compact: false,
        }
    }
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OldSeen {
    since: DateTime<FixedOffset>,
    sessions: HashMap<String, DateTime<FixedOffset>>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OldColumn {
    id: u64,
    tabs: Vec<Value>,
    active: Option<Value>,
    width: f32,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OldWorkbench {
    columns: Vec<OldColumn>,
    focused: Option<Value>,
    next_id: u64,
    #[serde(default)]
    groups: Vec<Value>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OldSnapshot {
    workbench: OldWorkbench,
    surfaces: Vec<(Value, Value)>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OldRestored {
    state: OldSnapshot,
    drafts: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OldRecord {
    version: u32,
    content: OldRestored,
}

#[test]
fn the_old_viewer_reads_a_layout_written_here() {
    let layout = Layout {
        sidebar: 301.,
        inspector_open: false,
        ..Layout::default()
    };
    let old: OldPanes = serde_json::from_slice(&serde_json::to_vec(&layout).unwrap()).unwrap();
    assert_eq!(
        (old.sidebar, old.inspector_open, old.compact),
        (301., false, false)
    );
}

#[test]
fn the_old_viewer_reads_a_seen_record_written_here() {
    let since = DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z").unwrap();
    let mut seen = Seen::new(since);
    seen.mark("mac", "abc", since);
    let old: OldSeen = serde_json::from_slice(&serde_json::to_vec(&seen).unwrap()).unwrap();
    assert_eq!(old.since, since);
    assert_eq!(old.sessions["mac/abc"], since);
}

#[test]
fn the_old_viewer_reads_a_workbench_written_here() {
    // a file this viewer made from nothing has every field the old one requires.
    let mut file = WorkbenchFile::default();
    file.content
        .state
        .sessions
        .entry(&SessionKey("m".into(), "a".into()))
        .anchor = Some(Anchor {
        row: 5,
        offset: 1.0,
    });
    let old: OldRecord = serde_json::from_slice(&file.encode().unwrap()).unwrap();
    assert_eq!(old.version, 1);
    assert_eq!(old.content.state.surfaces.len(), 0);
}

#[test]
fn the_old_viewer_reads_a_workbench_with_open_files() {
    let mut file = WorkbenchFile::default();
    file.content.state.files.push(super::workbench::OpenFile {
        session: SessionKey("m".into(), "a".into()),
        root: "/w".into(),
        path: "src/a.rs".into(),
        line: 3,
        shown: true,
        extra: BTreeMap::new(),
    });
    let old: OldRecord = serde_json::from_slice(&file.encode().unwrap()).unwrap();
    assert_eq!(old.version, 1);
    assert_eq!(old.content.state.surfaces.len(), 0);
}

#[test]
fn the_old_viewer_reads_a_workbench_that_holds_attachments_and_unknown_fields_survive() {
    use super::workbench::SavedChip;
    let key = SessionKey("m".into(), "a".into());
    let mut file = WorkbenchFile::default();
    let state = file.content.state.sessions.entry(&key);
    state.attachments = vec![SavedChip {
        name: "shot.png".into(),
        attachment: None,
        incarnation: None,
        path: Some("/tmp/shot.png".into()),
    }];
    state.extra.insert("later".into(), serde_json::json!(7));
    let bytes = file.encode().unwrap();
    let old: OldRecord = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(old.version, 1);
    // read again by this version: the chips and the field it does not know
    // come back
    let back: WorkbenchFile = serde_json::from_slice(&bytes).unwrap();
    let state = back.content.state.sessions.get(&key).unwrap();
    assert_eq!(state.attachments.len(), 1);
    assert_eq!(state.extra["later"], 7);
}
