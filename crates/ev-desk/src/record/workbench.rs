//! `view-workbench/workbench.json`: tabs, columns, per-session folds and
//! scroll anchors, and unsent drafts.
//!
//! The current record format:
//!
//! ```json
//! {"version":1,"content":{
//!   "state":{
//!     "workbench":{"columns":[{"id":1,"tabs":[["mac","0123"]],
//!                              "active":["mac","0123"],"width":640.0}],
//!                  "focused":["mac","0123"],"next_id":2,"groups":[]},
//!     "surfaces":[],
//!     "sessions":{"v":2,"items":{"mac/0123":{
//!        "anchor":{"row":123456789,"offset":12.5},"tail":false,
//!        "folds":{"expanded":[7],"collapsed":[9]}}}}},
//!   "drafts":{"mac/0123":{"Inline":"unsent text"}}}}
//! ```
//!
//! - `version` is the envelope version, 1. Any other value is
//!   [`Loaded::Unusable`]: the caller
//!   must not overwrite it without [`set_aside`].
//! - A tab is untagged, as the old viewer wrote it: a session is
//!   `["machine","id"]`; `{"owner":KEY,"id":"..."}` is a terminal.
//!   Files use `{"file":{machine,root,path}}`, and secondary
//!   views use `{"view":{kind,...}}`. These have no top-level `owner`, so
//!   older ev-desk versions preserve them as opaque tabs. A shape this version
//!   does not know is kept as [`Tab::Other`].
//! - `surfaces` is the old viewer's per-session state, which keys folds
//!   and the scroll position by index into its own rows. Indices mean
//!   nothing to this viewer, so it never reads them; it keeps the value
//!   as it found it (so the old viewer still has its state) and writes
//!   `[]` when there is none, because the old viewer requires the field.
//! - `sessions` is this viewer's: folds and the scroll anchor keyed by row
//!   id (`u64`, stable across replays), under `"v":2`. A missing `sessions`
//!   or another `v` reads as empty and is preserved until the first change.
//! - `files` is this viewer's too: the open file tabs, each
//!   `{"session":["mac","0123"],"root":"/work","path":"src/a.rs","line":12,
//!   "shown":true}` (`line` and `shown` only when set). It holds no text:
//!   a draft that was never saved is not kept, and the file is read again
//!   when its tab is first shown. A missing `files` reads as none, an
//!   entry that is not this shape is skipped, and the old viewer, which
//!   does not know the field, reads the rest as before.
//! - A file larger than [`LIMIT`] is not written.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::atomic;
use crate::panes::{Axis, MAX_DEPTH, SplitTree};

/// The envelope version.
pub const VERSION: u32 = 1;

/// The version of the `sessions` part.
pub const SESSIONS_VERSION: u64 = 2;

/// The largest file written, as in the old viewer.
pub const LIMIT: usize = 4 * 1024 * 1024;

/// A session as the files name it: machine and id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SessionKey(pub String, pub String);

impl SessionKey {
    /// The key of the `sessions` map: `machine/id`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.0, self.1)
    }
}

/// What a tab shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Tab {
    /// A session's conversation.
    Session(SessionKey),
    /// A server-owned shell, restored by its exact identity.
    Terminal {
        /// The session the shell belongs to.
        owner: SessionKey,
        /// The shell's id.
        id: String,
    },
    /// A canonical file, independent of the session that requested it.
    FileReference {
        file: FileReference,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    /// A secondary view's stable identity, never its runtime serial.
    ViewReference {
        view: ViewReference,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    /// A tab of a kind this version does not know, kept as it was.
    Other(Value),
}

impl Tab {
    pub(crate) fn route_session(&self) -> Option<&SessionKey> {
        match self {
            Self::FileReference { file, .. } => file.session.as_ref(),
            Self::ViewReference {
                view: ViewReference::Files { session, .. },
                ..
            } => session.as_ref(),
            _ => None,
        }
    }

    /// Identity excludes extension fields; older file and Files references may omit the session.
    pub(crate) fn same_resource(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Terminal { owner: a, id: ai }, Self::Terminal { owner: b, id: bi }) => {
                a == b && ai == bi
            }
            (Self::Session(a), Self::Session(b)) => a == b,
            (Self::FileReference { file: a, .. }, Self::FileReference { file: b, .. }) => {
                let path = |file: &FileReference| crate::file_tabs::normalized(&file.path);
                let root = |file: &FileReference| {
                    if file.path.starts_with('/') {
                        String::new()
                    } else {
                        file.root.clone()
                    }
                };
                a.machine == b.machine
                    && (a.session.is_none() || b.session.is_none() || a.session == b.session)
                    && root(a) == root(b)
                    && path(a) == path(b)
            }
            (Self::ViewReference { view: a, .. }, Self::ViewReference { view: b, .. }) => {
                match (a, b) {
                    (
                        ViewReference::Details { session: a, .. },
                        ViewReference::Details { session: b, .. },
                    )
                    | (
                        ViewReference::Timeline { session: a, .. },
                        ViewReference::Timeline { session: b, .. },
                    ) => a == b,
                    (
                        ViewReference::Files {
                            machine: a,
                            root: ar,
                            session: ak,
                            ..
                        },
                        ViewReference::Files {
                            machine: b,
                            root: br,
                            session: bk,
                            ..
                        },
                    ) => a == b && ar == br && (ak.is_none() || bk.is_none() || ak == bk),
                    (
                        ViewReference::Review {
                            machine: a,
                            root: ar,
                            workspace: aw,
                            commit: ac,
                            worktree: as_,
                            pull: ap,
                            ..
                        },
                        ViewReference::Review {
                            machine: b,
                            root: br,
                            workspace: bw,
                            commit: bc,
                            worktree: bs,
                            pull: bp,
                            ..
                        },
                    ) => {
                        if let (Some(left), Some(right)) = (ap, bp) {
                            // a pull request tab is its machine, root and
                            // number; a known repository that differs is
                            // another pull request, so both remain restorable
                            a == b && ar == br && left.same_pull(right)
                        } else if ap.is_some() || bp.is_some() {
                            false
                        } else {
                            a == b
                                && ac == bc
                                && as_ == bs
                                && if ac.is_some() || as_.is_some() {
                                    ar == br
                                } else {
                                    aw.as_ref().unwrap_or(ar) == bw.as_ref().unwrap_or(br)
                                }
                        }
                    }
                    _ => false,
                }
            }
            (Self::Other(a), Self::Other(b)) => a == b,
            _ => false,
        }
    }
}

impl<'de> Deserialize<'de> for Tab {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(input)?;
        if value.get("file").is_some() || value.get("view").is_some() {
            let extra = |field: &str| {
                value
                    .as_object()
                    .expect("reference envelope")
                    .iter()
                    .filter(|(name, _)| name.as_str() != field)
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            };
            // keep unknown or ambiguous reference envelopes opaque.
            let reference = match (value.get("file"), value.get("view")) {
                (Some(file), None) => {
                    serde_json::from_value(file.clone())
                        .ok()
                        .map(|file| Self::FileReference {
                            file,
                            extra: extra("file"),
                        })
                }
                (None, Some(view)) => {
                    serde_json::from_value(view.clone())
                        .ok()
                        .map(|view| Self::ViewReference {
                            view,
                            extra: extra("view"),
                        })
                }
                _ => None,
            };
            return Ok(reference.unwrap_or(Self::Other(value)));
        }
        if let Ok(session) = serde_json::from_value::<SessionKey>(value.clone()) {
            return Ok(Self::Session(session));
        }
        if let (Some(owner), Some(id)) =
            (value.get("owner"), value.get("id").and_then(Value::as_str))
            && let Ok(owner) = serde_json::from_value::<SessionKey>(owner.clone())
        {
            return Ok(Self::Terminal {
                owner,
                id: id.to_owned(),
            });
        }
        Ok(Self::Other(value))
    }
}

/// The current file-tab identity. Paths have empty and `.` segments removed;
/// `..` segments remain because the server may follow symlinks. An absolute
/// path has an empty root so opening it from two workspaces shares one editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReference {
    pub machine: String,
    pub root: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionKey>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Restorable secondary views. Unknown kinds remain opaque in [`Tab::Other`].
/// Prompt is transient and has no persisted reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ViewReference {
    Details {
        session: SessionKey,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    Timeline {
        session: SessionKey,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    Review {
        machine: String,
        root: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<crate::review::WorktreeSide>,
        /// The pull request this tab reads, when it is one. Added after the
        /// other fields; an older record without it stays a repository tab.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pull: Option<crate::review::PullTarget>,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    Files {
        machine: String,
        root: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionKey>,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
}

/// One column of tabs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    /// The column's id, unique and nonzero.
    pub id: u64,
    /// Its tabs, left to right.
    pub tabs: Vec<Tab>,
    /// The tab that shows.
    pub active: Option<Tab>,
    /// The column's width in points.
    pub width: f32,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A session's context dock: a preview it references without a tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    /// The session.
    pub owner: SessionKey,
    /// The previewed file, if any.
    #[serde(default)]
    pub dock: Option<SessionKey>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// The arrangement of tabs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Workbench {
    /// The columns, left to right.
    pub columns: Vec<Column>,
    /// The tab with the keyboard focus.
    pub focused: Option<Tab>,
    /// The id the next column takes.
    pub next_id: u64,
    /// The context docks.
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// Keep the optional extension opaque to the envelope reader. A malformed or
// future topology must not make the legacy columns unreadable.
const TOPOLOGY: &str = "pane_topology";
const TOPOLOGY_VERSION: u32 = 1;
const MAX_TOPOLOGY_NODES: usize = 2048;

#[derive(Serialize, Deserialize)]
struct Topology {
    version: u32,
    basis: Vec<(u64, f32)>,
    tree: SplitTree,
}

impl Workbench {
    fn basis(&self) -> Vec<(u64, f32)> {
        self.columns
            .iter()
            .map(|column| (column.id, column.width))
            .collect()
    }

    pub(crate) fn has_unknown_topology(&self) -> bool {
        self.extra.get(TOPOLOGY).is_some_and(|saved| {
            saved.get("version").and_then(Value::as_u64) != Some(u64::from(TOPOLOGY_VERSION))
        })
    }

    pub(crate) fn topology(&self) -> Option<SplitTree> {
        let saved = self.extra.get(TOPOLOGY)?;
        let topology = Topology::deserialize(saved).ok()?;
        if topology.version != TOPOLOGY_VERSION
            || topology.basis != self.basis()
            || !valid_topology(&topology.tree, &topology.basis)
        {
            return None;
        }
        Some(topology.tree)
    }

    /// Stamp against the final columns, including opaque-only columns brought
    /// back by compatibility merge. Those columns need not have live leaves.
    pub(crate) fn stamp_topology(&mut self, tree: Option<SplitTree>) {
        self.extra.remove(TOPOLOGY);
        if let Some(tree) = tree.filter(needs_topology) {
            let basis = self.basis();
            if valid_topology(&tree, &basis)
                && let Ok(encoded) = serde_json::to_value(Topology {
                    version: TOPOLOGY_VERSION,
                    basis,
                    tree,
                })
            {
                self.extra.insert(TOPOLOGY.to_owned(), encoded);
            }
        }
    }
}

fn needs_topology(tree: &SplitTree) -> bool {
    match tree {
        SplitTree::Leaf(_) => false,
        SplitTree::Split { axis, children } => {
            *axis != Axis::Horizontal
                || children
                    .iter()
                    .any(|(_, child)| !matches!(child, SplitTree::Leaf(_)))
        }
    }
}

fn valid_topology(tree: &SplitTree, basis: &[(u64, f32)]) -> bool {
    fn walk(
        tree: &SplitTree,
        depth: usize,
        remaining: &mut usize,
        basis: &mut impl Iterator<Item = u64>,
    ) -> bool {
        if depth > MAX_DEPTH || *remaining == 0 {
            return false;
        }
        *remaining -= 1;
        match tree {
            SplitTree::Leaf(id) => basis.any(|expected| expected == id.serial()),
            SplitTree::Split { children, .. } => {
                children.len() >= 2
                    && children.iter().all(|(extent, node)| {
                        extent.is_finite()
                            && *extent > 0.0
                            && *extent <= 4_000_000.0
                            && walk(node, depth + 1, remaining, basis)
                    })
            }
        }
    }
    let mut unique = BTreeSet::new();
    basis
        .iter()
        .all(|(id, width)| width.is_finite() && unique.insert(*id))
        && walk(
            tree,
            0,
            &mut MAX_TOPOLOGY_NODES.clone(),
            &mut basis.iter().map(|(id, _)| *id),
        )
}

/// Where a session's feed was scrolled to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    /// The id of the row at the top edge.
    pub row: u64,
    /// How far the row's top is above the edge, in points.
    pub offset: f32,
}

/// What the reader opened or folded, by row id. A row in neither set has
/// its default fold.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folds {
    /// Rows shown open although they default to closed.
    pub expanded: BTreeSet<u64>,
    /// Rows shown closed although they default to open.
    pub collapsed: BTreeSet<u64>,
}

/// An image above the composer's box when the viewer last wrote the
/// record: what it takes to send it again, never its bytes. A ready one
/// names the attachment the server holds. One that did not finish names
/// the file it came from, when there is one: a pasted image has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedChip {
    pub name: String,
    /// The attachment of a ready chip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment: Option<ev_protocol::Attachment>,
    /// The session incarnation that accepted a ready attachment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incarnation: Option<String>,
    /// The original file, when available for an explicit retry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// The local state of one session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    /// The scroll position, none when it follows the tail.
    pub anchor: Option<Anchor>,
    /// Whether the feed follows the newest row.
    pub tail: bool,
    /// The folds.
    pub folds: Folds,
    /// The legacy Compact baseline (or the mode of the stamped choice).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
    /// The bulk choice under which these folds were saved, zero for legacy.
    #[serde(skip_serializing_if = "super::layout::is_zero")]
    pub group_fold_epoch: u64,
    /// Old folds to discard only if replay identifies them as activity groups.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub pending_group_reset: BTreeSet<u64>,
    /// The images above the composer's box.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SavedChip>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// The `sessions` part, versioned.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sessions {
    /// The state of each session, by [`SessionKey::name`].
    items: BTreeMap<String, SessionState>,
    /// A `sessions` value of a version this one does not read.
    foreign: Option<Value>,
}

impl Sessions {
    /// The state of a session.
    pub fn get(&self, key: &SessionKey) -> Option<&SessionState> {
        self.items.get(&key.name())
    }

    /// The state of a session, to change. The first change drops a
    /// foreign-version value this version could not read.
    pub fn entry(&mut self, key: &SessionKey) -> &mut SessionState {
        self.foreign = None;
        self.items.entry(key.name()).or_default()
    }

    /// Forgets a session.
    pub fn remove(&mut self, key: &SessionKey) {
        self.items.remove(&key.name());
    }

    /// How many sessions have state.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether no session has state.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl Serialize for Sessions {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        if let (Some(foreign), true) = (&self.foreign, self.items.is_empty()) {
            return foreign.serialize(out);
        }
        serde_json::json!({"v": SESSIONS_VERSION, "items": self.items}).serialize(out)
    }
}

impl<'de> Deserialize<'de> for Sessions {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(input)?;
        let known = value
            .get("v")
            .and_then(Value::as_u64)
            .filter(|v| *v == SESSIONS_VERSION)
            .and_then(|_| value.get("items"))
            .and_then(|items| serde_json::from_value(items.clone()).ok());
        Ok(match known {
            Some(items) => Self {
                items,
                foreign: None,
            },
            None => Self {
                items: BTreeMap::new(),
                foreign: Some(value),
            },
        })
    }
}

/// An open file tab: which file, from which session, and where it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFile {
    /// The session the file was opened from: its server answers.
    pub session: SessionKey,
    /// The workspace the path is relative to (empty for an absolute path),
    /// which names the file together with the path.
    pub root: String,
    /// The path as the tab keeps it.
    pub path: String,
    /// The line the cursor was on, from 1; 0 when it was never moved.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub line: u32,
    /// Whether the file was on screen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shown: bool,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// serde's `skip_serializing_if` hands the field by reference
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Reads the entries that are this shape and leaves the rest, so that a
/// field another version shaped differently does not make the whole file
/// unusable.
fn open_files<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<OpenFile>, D::Error> {
    let values = Vec::<Value>::deserialize(input)?;
    Ok(values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
}

/// An open view that is not a file or a terminal: Files, Details, and
/// whatever a later version adds (Git, a read-only revision). `kind` is
/// kept as written, so a version that does not know it writes it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenView {
    /// The session the view is placed after, and whose server answers it.
    pub session: SessionKey,
    /// What the view is: `files` or `details` today.
    pub kind: String,
    /// The folder a Files view lists; empty for the others.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub root: String,
    /// Whether the view was on screen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shown: bool,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Reads the entries that are this shape and leaves the rest, as
/// [`open_files`] does.
fn open_views<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<OpenView>, D::Error> {
    let values = Vec::<Value>::deserialize(input)?;
    Ok(values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
}

/// What the viewer keeps of its window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// Tabs and columns.
    #[serde(default)]
    pub workbench: Workbench,
    /// The old viewer's per-session state: kept, never read.
    #[serde(default = "empty_array")]
    pub surfaces: Value,
    /// Folds and scroll anchors by row id.
    #[serde(default)]
    pub sessions: Sessions,
    /// The explicit group preference, absent before the first bulk toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_groups: Option<super::Compact>,
    /// What Home last picked to start a session with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<HomePicks>,
    /// The open file tabs, left to right.
    #[serde(
        default,
        deserialize_with = "open_files",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub files: Vec<OpenFile>,
    /// The other open views, left to right.
    #[serde(
        default,
        deserialize_with = "open_views",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub views: Vec<OpenView>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn empty_array() -> Value {
    Value::Array(Vec::new())
}

impl Default for State {
    fn default() -> Self {
        Self {
            workbench: Workbench::default(),
            surfaces: empty_array(),
            sessions: Sessions::default(),
            activity_groups: None,
            home: None,
            files: Vec::new(),
            views: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// The model, effort and permission mode Home last picked, and the
/// machine they were picked on: picks are a machine's, so another
/// machine starts from its own defaults. An empty part is not picked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomePicks {
    pub machine: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub permission: String,
    /// Sources attached on Home lately, most recent first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<RecentSource>,
}

/// A source attached on Home, for the picker to offer again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentSource {
    /// The token that brings it back, without the `@`.
    pub token: String,
    /// What the picker's row says.
    pub label: String,
    pub kind: RecentKind,
    /// What the server copies from, to tell one source from another.
    pub url: String,
    /// The project it was attached with; empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    /// When, in seconds since the epoch.
    pub used: u64,
}

/// What a recent source is. Kept in the record as the words the picker
/// first wrote; a word it does not know reads as a repository, so one odd
/// row does not lose the others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecentKind {
    #[serde(rename = "pull request")]
    Pull,
    #[serde(rename = "ticket")]
    Ticket,
    #[default]
    #[serde(rename = "repository", other)]
    Repository,
}

impl RecentKind {
    /// What the picker's row says it is.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Repository => "Repository, used before",
            Self::Pull => "Pull request, used before",
            Self::Ticket => "Ticket, used before",
        }
    }
}

/// An unsent message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Draft {
    /// The text itself.
    Inline(String),
    /// SHA-256 name of an immutable UTF-8 payload in private draft storage.
    Payload(String),
}

/// State and drafts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Content {
    /// The window's state.
    pub state: State,
    /// Unsent drafts, by [`SessionKey::name`].
    #[serde(default)]
    pub drafts: BTreeMap<String, Draft>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbenchFile {
    /// The envelope version, [`VERSION`].
    pub version: u32,
    /// What it holds.
    pub content: Content,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for WorkbenchFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            content: Content::default(),
            extra: BTreeMap::new(),
        }
    }
}

/// What reading the file found.
#[derive(Debug, PartialEq)]
pub enum Loaded {
    /// There is no file: start empty.
    Empty,
    /// The file read.
    Ready(Box<WorkbenchFile>),
    /// The file exists but this version cannot use it, for the reason
    /// given. Start empty in memory, and [`set_aside`] before writing.
    Unusable(String),
}

impl WorkbenchFile {
    /// Reads the file at `path`.
    pub fn load(path: &Path) -> Loaded {
        let Some(bytes) = atomic::read(path) else {
            // unreadable files were logged by `read`; only absence is clean.
            return if path.exists() {
                Loaded::Unusable("unreadable".into())
            } else {
                Loaded::Empty
            };
        };
        Self::decode(&bytes)
    }

    pub(crate) fn load_isolated(directory: &std::fs::File) -> std::io::Result<Loaded> {
        let Some(file) = atomic::open_regular_at(directory, "workbench.json")? else {
            return Ok(Loaded::Empty);
        };
        Ok(match atomic::read_bounded(file) {
            Ok(bytes) => Self::decode(&bytes),
            Err(error) => Loaded::Unusable(error.to_string()),
        })
    }

    fn decode(bytes: &[u8]) -> Loaded {
        match serde_json::from_slice::<Self>(bytes) {
            Ok(file) if file.version == VERSION => Loaded::Ready(Box::new(file)),
            Ok(file) => Loaded::Unusable(format!("unsupported workbench version {}", file.version)),
            Err(error) => Loaded::Unusable(error.to_string()),
        }
    }

    /// The bytes to record, or `Err` when they exceed [`LIMIT`].
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() > LIMIT {
            return Err(io::Error::other(
                "workbench exceeds 4 MiB; reduce local state",
            ));
        }
        Ok(bytes)
    }
}

/// Renames an unusable file to `<name>.unusable` (replacing an older one),
/// so that a write does not destroy what a newer or damaged version left.
pub fn set_aside(path: &Path) -> io::Result<()> {
    let mut aside = path.as_os_str().to_owned();
    aside.push(".unusable");
    std::fs::rename(path, aside)
}

#[cfg(test)]
mod tests;
