//! The directory: a summary of every session, sorted and nested, rebuilt
//! on the runtime so the UI pays only for the rows in view.
//!
//! Contract: rows are in path order. Siblings sort by attention first
//! (approval or question), then running, then `updated` descending, then
//! key; a child follows its parent directly (depth + 1) and an orphan
//! whose parent is not listed is a root. A new listing reuses the
//! `Arc<Summary>` of each session whose fields did not change, and edits
//! the published tree in place, so [`Tree::diff`] between two snapshots
//! is small when few sessions changed.
//!
//! How: a change to one session is placed by binary search over the rows,
//! comparing ancestor paths, so it costs O(log n) per session. A session
//! that moves takes its descendants with it as one block: a change of
//! sibling order, of parent (the block's depths shift), a removal (its
//! children become roots) and an addition that others already name as
//! parent (they nest under it) each cost O(log n + block). Only a parent
//! cycle needs more: its members are marked and the rows are sorted once,
//! at the end of the batch (`apply` and `relist` fix the order once per
//! batch, never once per change). A listing that changes more than a
//! quarter of the sessions sorts once too.
//!
//! A parent cycle is broken at its member with the smallest key, which
//! becomes a root; the other members nest below it in chain order. The
//! depths are therefore consistent and an update to a member is placed by
//! search like any other. Limits: a chain deeper than 255 parents is cut.
//!
//! Machines: a listing is per machine and replaces only that machine's
//! sessions; the snapshot also says which machines were heard from and
//! which are unreachable ([`MachineStatus`]).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_client::{SESSION_APPROVAL, SESSION_CLOSED, SESSION_QUESTION, SESSION_RUNNING, SessionInfo};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};

use crate::tree::{Change, Tree};

mod find;
mod order;
mod sidebar;
#[cfg(test)]
mod tests;

pub use find::{Found, Hiding};
pub use sidebar::{Attention, Descendants, Filter, LabelFilter, ProjectFilter, SidebarRow};

/// A session on a machine. The strings are interned so the many keys of
/// one machine share storage and compare by pointer first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKey {
    pub machine: Arc<str>,
    pub id: Arc<str>,
}

impl SessionKey {
    /// A key from two plain strings (not interned).
    pub fn new(machine: &str, id: &str) -> Self {
        Self {
            machine: machine.into(),
            id: id.into(),
        }
    }
}

impl Hash for SessionKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // ids are unique enough; hashing the machine too would only cost.
        self.id.hash(state);
    }
}

impl Ord for SessionKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.machine
            .cmp(&other.machine)
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for SessionKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// How many parts the interner is swept in: one per [`Interner::sweep`].
const SHARDS: usize = 16;

/// Shares one `Arc<str>` per distinct string, for strings that many
/// summaries repeat: ids, machine names, and working directories. Free
/// text (a title, an activity line) is not interned, so the set cannot
/// grow with it. Entries that no summary holds any more are dropped by
/// [`Interner::sweep`], a part at a time.
pub struct Interner {
    shards: [FxHashSet<Arc<str>>; SHARDS],
    next: usize,
    empty: Arc<str>,
}

impl Default for Interner {
    fn default() -> Self {
        Self {
            shards: Default::default(),
            next: 0,
            empty: "".into(),
        }
    }
}

impl Interner {
    /// The shared copy of `text`.
    pub fn intern(&mut self, text: &str) -> Arc<str> {
        if text.is_empty() {
            return Arc::clone(&self.empty);
        }
        let mut hasher = FxHasher::default();
        hasher.write(text.as_bytes());
        let at = usize::try_from(hasher.finish()).unwrap_or(0) % SHARDS;
        let part = &mut self.shards[at];
        if let Some(shared) = part.get(text) {
            return Arc::clone(shared);
        }
        let shared: Arc<str> = text.into();
        part.insert(Arc::clone(&shared));
        shared
    }

    /// The shared empty string.
    pub fn empty(&self) -> Arc<str> {
        Arc::clone(&self.empty)
    }

    /// Drops the entries of one part that no summary references (the
    /// interner holds the only `Arc`). Each call takes the next part, so
    /// work per call is a sixteenth of the set; a source calls it once per
    /// listing it builds. Returns how many it dropped.
    pub fn sweep(&mut self) -> usize {
        let shard = &mut self.shards[self.next];
        self.next = (self.next + 1) % SHARDS;
        let before = shard.len();
        shard.retain(|text| Arc::strong_count(text) > 1);
        before - shard.len()
    }

    /// How many strings are held.
    pub fn len(&self) -> usize {
        self.shards.iter().map(FxHashSet::len).sum()
    }

    /// Whether no string is held.
    pub fn is_empty(&self) -> bool {
        self.shards.iter().all(FxHashSet::is_empty)
    }
}

/// What a session is doing, as the directory sorts it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SessionStatus {
    Idle,
    Running,
    Approval,
    Question,
    Closed,
}

impl SessionStatus {
    /// The status a server names; an unknown name is idle.
    pub fn from_name(name: &str) -> Self {
        match name {
            SESSION_RUNNING => Self::Running,
            SESSION_APPROVAL => Self::Approval,
            SESSION_QUESTION => Self::Question,
            SESSION_CLOSED => Self::Closed,
            _ => Self::Idle,
        }
    }

    /// Sessions that wait for a person sort first, then running ones.
    fn rank(self) -> u8 {
        match self {
            Self::Approval | Self::Question => 0,
            Self::Running => 1,
            Self::Idle | Self::Closed => 2,
        }
    }

    fn waiting(self) -> bool {
        self.rank() == 0
    }
}

/// How a session's last finished turn ended.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TurnEnd {
    Done,
    Interrupted,
    /// The sidebar's `Failed` mark.
    Failed,
}

/// The last turn a session finished: when, and how. A turn that ended
/// after the reader last looked is the sidebar's `New result`, which the
/// application decides from its own record of what it showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastTurn {
    pub time_ms: i64,
    pub end: TurnEnd,
    /// The error that ended a failed turn.
    pub error: Option<Arc<str>>,
}

/// The approval that waits, as a listing shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalLine {
    pub tool: Arc<str>,
    pub effect: Arc<str>,
    /// The call's arguments in one line.
    pub hint: Arc<str>,
    pub required: bool,
}

/// What the label routine says of a session, as the sidebar shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelLine {
    /// `working`, `waiting`, `done` or `blocked`.
    pub state: Arc<str>,
    /// What is left to do; empty when nothing is.
    pub next: Arc<str>,
}

impl LabelLine {
    /// The label says the work cannot go on: the sidebar's `blocked`.
    pub fn blocked(&self) -> bool {
        &*self.state == ev_client::LABEL_BLOCKED
    }
}

/// The progress of a session's latest plan: the plan line of a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanLine {
    pub title: Arc<str>,
    pub done: u32,
    pub total: u32,
}

/// One session's row in the directory. `depth` is set by the directory
/// from the parent chain; a source's value is ignored.
///
/// Besides what orders and names a session it holds the facts the sidebar
/// marks need, so a row shows without a follow of its session: when the
/// running turn started, how the last turn ended, the approval and the
/// question that wait, the label and the plan line, and the project the
/// listing files it under.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub key: SessionKey,
    pub title: Arc<str>,
    pub status: SessionStatus,
    pub updated_ms: i64,
    pub parent: Option<SessionKey>,
    pub depth: u8,
    pub cwd: Arc<str>,
    pub activity: Arc<str>,
    /// The last turn that finished.
    pub last_turn: Option<LastTurn>,
    /// The project the session is associated with, when it is; a
    /// subagent files under its outermost listed parent's project, which
    /// [`Filter`] resolves.
    pub project: Option<Arc<str>>,
    /// What only some sessions have, shared by the clones of a summary.
    pub extra: Option<Arc<Extra>>,
}

/// The facts of a summary that a session has only at times: while a turn
/// runs, an approval or a question waits, or the server's label routine
/// and plan have something to say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// When the running turn started.
    pub started_ms: Option<i64>,
    /// The approval that waits for the reader.
    pub approval: Option<ApprovalLine>,
    /// The first question that waits for the reader.
    pub question: Option<Arc<str>>,
    pub label: Option<LabelLine>,
    /// Effective organization labels, separate from the status label.
    pub organization_labels: Option<Arc<[ev_protocol::session_labels::Label]>>,
    pub plan: Option<PlanLine>,
    /// What the Archives page shows of an archived session.
    pub archive: Option<Arc<ArchiveLine>>,
    /// The session is its machine's assistant.
    pub assistant: bool,
    /// The session the assistant's conversation was in before this one.
    pub earlier: Option<Arc<str>>,
}

/// What a listing says of an archived session: whether its summary was
/// approved, whether its workspace cleanup is done, and the words the
/// Archives page searches. Only sessions that are closed, reviewed or
/// have an archive record carry one.
// independent facts of one listing entry, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchiveLine {
    /// A summary was approved (the server holds a review).
    pub reviewed: bool,
    /// A workspace is still to be cleaned up.
    pub cleanup_pending: bool,
    /// An older archive that kept its workspace and cannot be reviewed.
    pub retained: bool,
    /// The managed workspace was removed when the session was archived.
    pub workspace_removed: bool,
    /// The approved summary; empty when there is none.
    pub summary: Arc<str>,
    pub labels: Arc<[Arc<str>]>,
    /// The origin remote of the session's checkout.
    pub repo: Arc<str>,
    /// Why the server keeps a damaged journal as a row, when it does.
    pub damaged: Option<Arc<str>>,
}

impl ArchiveLine {
    /// The line of `info`, when it is archived in any sense.
    fn of(info: &SessionInfo, strings: &mut Interner) -> Option<Arc<Self>> {
        let closed = info.status == SESSION_CLOSED;
        let damaged = !info.damaged.is_empty();
        if !(closed || info.review.is_some() || info.archive.is_some() || damaged) {
            return None;
        }
        // a closed session with nothing to add is read from its status
        if closed
            && !damaged
            && info.review.is_none()
            && info.archive.is_none()
            && info.repo.is_empty()
        {
            return None;
        }
        let complete = info.archive.as_ref().is_some_and(|a| a.complete);
        let kept = info.archive.as_ref().is_some_and(|a| a.keep_workspace);
        let review = info.review.as_ref();
        Some(Arc::new(Self {
            reviewed: review.is_some(),
            // a review or a managed workspace whose cleanup did not finish
            cleanup_pending: !complete && (review.is_some() || info.workspace.is_some()),
            retained: complete && kept,
            workspace_removed: info.workspace.is_some() && complete && !kept,
            summary: review.map_or("", |r| r.summary.as_str()).into(),
            labels: review
                .map(|r| {
                    r.labels
                        .iter()
                        .map(|l| Arc::<str>::from(l.as_str()))
                        .collect()
                })
                .unwrap_or_default(),
            repo: strings.intern(&info.repo),
            damaged: damaged.then(|| info.damaged.as_str().into()),
        }))
    }
}

impl Summary {
    /// The summary of a listing entry of `machine`, with ids, machine
    /// names and working directories taken from `strings`. Title and
    /// activity are free text and are not interned.
    pub fn from_info(machine: &Arc<str>, info: &SessionInfo, strings: &mut Interner) -> Self {
        let parent = info.parent.as_ref().map(|p| SessionKey {
            machine: if p.machine.is_empty() {
                Arc::clone(machine)
            } else {
                strings.intern(&p.machine)
            },
            id: strings.intern(&p.session),
        });
        Self {
            key: SessionKey {
                machine: Arc::clone(machine),
                id: strings.intern(&info.id),
            },
            title: info.display_title().into(),
            status: match SessionStatus::from_name(&info.status) {
                SessionStatus::Idle if info.waiting_question.is_some() => SessionStatus::Question,
                status => status,
            },
            updated_ms: info.updated.timestamp_millis(),
            parent,
            depth: 0,
            cwd: strings.intern(&info.cwd),
            activity: if info.activity.is_empty() {
                strings.empty()
            } else {
                info.activity.as_str().into()
            },
            last_turn: info.ended.as_ref().map(|ended| LastTurn {
                time_ms: ended.time.timestamp_millis(),
                end: match ended.status.as_str() {
                    ev_protocol::TURN_INTERRUPTED => TurnEnd::Interrupted,
                    status if ev_protocol::turn_failed(status) => TurnEnd::Failed,
                    _ => TurnEnd::Done,
                },
                error: (!ended.error.is_empty()).then(|| ended.error.as_str().into()),
            }),
            project: info
                .project_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(|id| strings.intern(id)),
            extra: Extra::of(info, strings),
        }
    }

    /// The labels the session's server listed, if it lists any.
    pub(crate) fn labels(&self) -> Option<&[ev_protocol::session_labels::Label]> {
        self.extra.as_ref()?.organization_labels.as_deref()
    }

    /// Whether this is its machine's assistant.
    pub fn is_assistant(&self) -> bool {
        self.extra.as_ref().is_some_and(|extra| extra.assistant)
    }

    /// Whether every field a source sets is equal; `depth` is the
    /// directory's.
    fn same_fields(&self, other: &Self) -> bool {
        self.status == other.status
            && self.updated_ms == other.updated_ms
            && self.key == other.key
            && self.parent == other.parent
            && self.title == other.title
            && self.cwd == other.cwd
            && self.activity == other.activity
            && self.last_turn == other.last_turn
            && self.project == other.project
            && self.extra == other.extra
    }
}

impl Extra {
    /// The facts of `info` that only some sessions have; `None` when it
    /// has none.
    fn of(info: &SessionInfo, strings: &mut Interner) -> Option<Arc<Self>> {
        let extra = Self {
            started_ms: info.started.map(|t| t.timestamp_millis()),
            approval: info.approval.as_ref().map(|a| ApprovalLine {
                tool: strings.intern(&a.tool),
                effect: a.effect.as_str().into(),
                hint: a.hint.as_str().into(),
                required: a.required,
            }),
            question: info.question.as_ref().map(|q| {
                q.questions
                    .first()
                    .map_or("", |q| q.question.as_str())
                    .into()
            }),
            label: info.label.as_ref().map(|l| LabelLine {
                state: strings.intern(&l.state),
                next: l.next.as_str().into(),
            }),
            organization_labels: info.labels.clone().map(Arc::from),
            plan: info.plan.as_ref().map(|plan| PlanLine {
                title: plan.title.as_str().into(),
                done: u32::try_from(
                    plan.steps
                        .iter()
                        .filter(|step| step.status == ev_protocol::STEP_DONE)
                        .count(),
                )
                .unwrap_or(u32::MAX),
                total: u32::try_from(plan.steps.len()).unwrap_or(u32::MAX),
            }),
            archive: ArchiveLine::of(info, strings),
            assistant: info.assistant.is_some(),
            earlier: (info.assistant.as_ref())
                .and_then(|assistant| assistant.previous.as_deref())
                .map(Into::into),
        };
        (extra != Self::default()).then(|| Arc::new(extra))
    }
}

/// The order of two siblings.
fn sibling_order(a: &Summary, b: &Summary) -> Ordering {
    a.status
        .rank()
        .cmp(&b.status.rank())
        .then_with(|| b.updated_ms.cmp(&a.updated_ms))
        .then_with(|| a.key.cmp(&b.key))
}

/// One summary change from a push stream.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // a change is mostly an upsert
pub enum SummaryChange {
    Upsert(Summary),
    Remove(SessionKey),
}

/// Whether a machine answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineStatus {
    Connected,
    /// Unreachable, with why. Its sessions stay as last listed.
    Lost(Arc<str>),
}

/// A machine and whether it answers, as a snapshot shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineSnap {
    pub name: Arc<str>,
    pub status: MachineStatus,
    /// How many of the directory's sessions it holds.
    pub sessions: u32,
}

/// What a source reports about the directory.
#[derive(Clone, Debug, PartialEq)]
pub enum DirectoryUpdate {
    /// Every session of one machine: it replaces that machine's sessions
    /// and no other's. It also says the machine is reachable.
    Listing {
        machine: Arc<str>,
        sessions: Vec<Summary>,
    },
    /// Changes from a push stream, for any machines.
    Changes(Vec<SummaryChange>),
    /// A machine became unreachable, or reachable again.
    Machine {
        machine: Arc<str>,
        status: MachineStatus,
    },
    /// A machine is gone for good: it leaves the machines the directory
    /// lists, as an empty listing left its sessions. Without it a machine
    /// forgotten after it was lost would stay lost for ever, and every
    /// plan to delete would be refused for a peer that is offline.
    Forget(Arc<str>),
}

/// A published directory.
#[derive(Clone, Debug)]
pub struct DirectorySnap {
    /// Every session, in path order, whatever the filter: the full list.
    pub rows: Tree<Arc<Summary>>,
    /// The rows the sidebar shows: the top sessions the filter keeps.
    /// See [`SidebarRow`].
    pub shown: Tree<SidebarRow>,
    /// The regions that turn the `shown` of snapshot `prev_generation`
    /// into these: as `changes` is for `rows`. Read it through
    /// [`DirectorySnap::shown_changes_since`].
    pub shown_changes: Arc<[Change]>,
    /// The publisher has no list for `shown`: it was built whole.
    pub shown_full: bool,
    /// The filter `shown` follows.
    pub filter: Arc<Filter>,
    pub running: u32,
    pub waiting: u32,
    pub total: u32,
    /// The machines heard from, by name. Shared between snapshots while
    /// unchanged.
    pub machines: Arc<[MachineSnap]>,
    /// The assistant of each machine that has started one, by machine
    /// name. Shared between snapshots while unchanged.
    pub assistants: Arc<[Arc<Summary>]>,
    /// Organization labels from all sessions, sorted by ID. If sessions
    /// disagree on a name for an ID, a real name wins over a project's ID,
    /// then the lexicographically first.
    pub label_choices: Arc<[ev_protocol::session_labels::Label]>,
    /// Counts the snapshots built, so a reader can tell two apart.
    pub generation: u64,
    /// The row regions that turn the rows of snapshot `prev_generation`
    /// into these: ascending, coalesced, found by the publisher as it
    /// edited. Empty when `full`. Read it through
    /// [`DirectorySnap::changes_since`].
    pub changes: Arc<[Change]>,
    /// The snapshot `changes` are relative to.
    pub prev_generation: u64,
    /// Every session in key order: see [`DirectorySnap::find`].
    index: Tree<Arc<Summary>>,
    /// The publisher has no list: the edit was a rebuild or touched more
    /// than [`crate::MAX_REGIONS`] regions. A reader diffs.
    pub full: bool,
}

impl DirectorySnap {
    /// The snapshot of nothing.
    pub fn empty() -> Self {
        Self {
            rows: Tree::new(),
            shown: Tree::new(),
            shown_changes: Arc::from([]),
            shown_full: false,
            filter: Arc::default(),
            running: 0,
            waiting: 0,
            total: 0,
            machines: Arc::from([]),
            assistants: Arc::from([]),
            label_choices: Arc::from([]),
            generation: 0,
            changes: Arc::from([]),
            prev_generation: 0,
            index: Tree::new(),
            full: false,
        }
    }

    /// Puts into `out` the regions that turn `old_rows`, the rows of the
    /// snapshot the reader last applied (generation `seen_generation`),
    /// into these rows. A reader that last applied `prev_generation` gets
    /// the publisher's list, copied without allocating while `out` has
    /// room; any other reader, and a `full` snapshot, gets a diff, which is
    /// right after skipped generations. `old_rows` must be the rows of
    /// the snapshot `seen_generation` names.
    pub fn changes_since(
        &self,
        seen_generation: u64,
        old_rows: &Tree<Arc<Summary>>,
        out: &mut Vec<Change>,
    ) {
        if seen_generation == self.generation {
            out.clear();
            return;
        }
        let recorded =
            (!self.full && seen_generation == self.prev_generation).then_some(&*self.changes);
        self.rows.changes_from(old_rows, recorded, Arc::ptr_eq, out);
    }

    /// [`DirectorySnap::changes_since`] for `shown`: the regions that
    /// turn `old_shown`, the sidebar rows of the snapshot the reader last
    /// applied, into these.
    pub fn shown_changes_since(
        &self,
        seen_generation: u64,
        old_shown: &Tree<SidebarRow>,
        out: &mut Vec<Change>,
    ) {
        if seen_generation == self.generation {
            out.clear();
            return;
        }
        let recorded = (!self.shown_full && seen_generation == self.prev_generation)
            .then_some(&*self.shown_changes);
        self.shown
            .changes_from(old_shown, recorded, SidebarRow::same, out);
    }
}

struct Entry {
    summary: Arc<Summary>,
    /// The listing that last named the session.
    mark: u32,
}

#[derive(Default)]
struct MachineEntry {
    status: Option<MachineStatus>,
    sessions: u32,
}

/// The directory's state, owned by one runtime task.
#[derive(Default)]
pub struct Directory {
    by_key: FxHashMap<SessionKey, Entry>,
    rows: Tree<Arc<Summary>>,
    /// The sessions that name a key as their parent, whether or not the
    /// key is listed.
    children: FxHashMap<SessionKey, FxHashSet<SessionKey>>,
    machines: BTreeMap<Arc<str>, MachineEntry>,
    machines_snap: Option<Arc<[MachineSnap]>>,
    /// The sessions that are an assistant, with those an assistant closed
    /// when it went on in the next.
    assistants: BTreeSet<SessionKey>,
    assistants_snap: Option<Arc<[Arc<Summary>]>>,
    label_choices_snap: Option<Arc<[ev_protocol::session_labels::Label]>>,
    /// Members of parent cycles, and the member of each at which it is
    /// broken (a root).
    cycles: FxHashSet<SessionKey>,
    cut: FxHashSet<SessionKey>,
    running: u32,
    waiting: u32,
    generation: u64,
    /// Scratch for the regions `rows` recorded, and the empty list that
    /// snapshots without any share.
    changed: Vec<Change>,
    no_changes: Arc<[Change]>,
    mark: u32,
    reorders: u32,
    /// The sidebar's rows, kept beside `rows`; see `sidebar`.
    view: Tree<SidebarRow>,
    /// The rows in `view` by their session, as `view` has them: the
    /// summary each was placed under, to find it again.
    view_roots: FxHashMap<SessionKey, Arc<Summary>>,
    /// Top sessions whose trees changed since `view` was brought up to
    /// date.
    dirty: FxHashSet<SessionKey>,
    /// `view` must be built whole.
    view_all: bool,
    /// Every session by key, in key order: what `DirectorySnap::find`
    /// reads. It follows `by_key`; see `find`.
    index: find::KeyIndex,
    filter: Arc<Filter>,
    changed_view: Vec<Change>,
    /// A change left the rows out of step with the map; the batch ends
    /// with a full sort.
    stale_order: bool,
}

impl Directory {
    /// An empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of sessions.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// How many full re-sorts ran: the slow path, for tests and perf
    /// cases to show the fast one held.
    pub fn reorders(&self) -> u32 {
        self.reorders
    }

    /// Whether no session is known.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// The current rows, a clone that shares every node.
    pub fn rows(&self) -> Tree<Arc<Summary>> {
        self.rows.clone()
    }

    /// A snapshot of the current state.
    pub fn snapshot(&mut self) -> Arc<DirectorySnap> {
        self.sync_view();
        self.sync_index();
        let prev_generation = self.generation;
        self.generation += 1;
        let full = !self.rows.take_changes(&mut self.changed);
        let changes = if self.changed.is_empty() {
            Arc::clone(&self.no_changes)
        } else {
            Arc::from(&self.changed[..])
        };
        let label_choices = Arc::clone(self.label_choices_snap.get_or_insert_with(|| {
            let mut labels = BTreeMap::new();
            for summary in &self.rows {
                for label in summary.labels().unwrap_or_default() {
                    labels
                        .entry(label.id.as_str())
                        .and_modify(|kept: &mut &ev_protocol::session_labels::Label| {
                            // a server without the project lists its id.
                            let rank = |label: &ev_protocol::session_labels::Label| {
                                label.unnamed_project().is_some()
                            };
                            if (rank(label), &label.name) < (rank(kept), &kept.name) {
                                *kept = label;
                            }
                        })
                        .or_insert(label);
                }
            }
            labels.into_values().cloned().collect()
        }));
        let shown_full = !self.view.take_changes(&mut self.changed_view);
        let shown_changes = if self.changed_view.is_empty() {
            Arc::clone(&self.no_changes)
        } else {
            Arc::from(&self.changed_view[..])
        };
        let machines = Arc::clone(self.machines_snap.get_or_insert_with(|| {
            self.machines
                .iter()
                .map(|(name, entry)| MachineSnap {
                    name: Arc::clone(name),
                    status: entry.status.clone().unwrap_or(MachineStatus::Connected),
                    sessions: entry.sessions,
                })
                .collect()
        }));
        let assistants = Arc::clone(self.assistants_snap.get_or_insert_with(|| {
            self.assistants
                .iter()
                .filter_map(|key| self.by_key.get(key))
                .filter(|entry| entry.summary.status != SessionStatus::Closed)
                .map(|entry| Arc::clone(&entry.summary))
                .collect()
        }));
        Arc::new(DirectorySnap {
            rows: self.rows.clone(),
            shown: self.view.clone(),
            shown_changes,
            shown_full,
            filter: Arc::clone(&self.filter),
            running: self.running,
            waiting: self.waiting,
            total: u32::try_from(self.by_key.len()).unwrap_or(u32::MAX),
            machines,
            assistants,
            label_choices,
            generation: self.generation,
            changes,
            prev_generation,
            index: self.index.tree.clone(),
            full,
        })
    }

    /// Drops `machine` from the machines listed, once its sessions are
    /// gone.
    pub fn forget_machine(&mut self, machine: &Arc<str>) {
        if self.machines.remove(machine).is_some() {
            self.machines_snap = None;
        }
    }

    /// Records whether `machine` answers.
    pub fn machine(&mut self, machine: &Arc<str>, status: MachineStatus) {
        let entry = self.machines.entry(Arc::clone(machine)).or_default();
        if entry.status.as_ref() != Some(&status) {
            entry.status = Some(status);
            self.machines_snap = None;
        }
    }

    /// Takes the full listing of one machine: its sessions that the
    /// listing lacks are removed, those it changed are upserted, and every
    /// other session keeps its `Arc<Summary>`. Other machines are not
    /// touched. Nothing is allocated for an unchanged session.
    pub fn relist(&mut self, machine: &Arc<str>, listing: &[Summary]) {
        self.mark = self.mark.wrapping_add(1);
        let mark = self.mark;
        self.machine(machine, MachineStatus::Connected);
        let mut changed: Vec<&Summary> = Vec::new();
        let mut seen = 0;
        for incoming in listing.iter().filter(|s| s.key.machine == *machine) {
            match self.by_key.get_mut(&incoming.key) {
                Some(entry) => {
                    if entry.mark != mark {
                        seen += 1;
                    }
                    entry.mark = mark;
                    if !entry.summary.same_fields(incoming) {
                        changed.push(incoming);
                    }
                }
                None => changed.push(incoming),
            }
        }
        let held = self.machines.get(machine).map_or(0, |m| m.sessions);
        let gone: Vec<SessionKey> = if seen < held {
            self.by_key
                .iter()
                .filter(|(key, e)| key.machine == *machine && e.mark != mark)
                .map(|(key, _)| key.clone())
                .collect()
        } else {
            Vec::new()
        };
        if changed.is_empty() && gone.is_empty() {
            return;
        }
        if self.rows.is_empty() || (changed.len() + gone.len()) * 4 > self.by_key.len() {
            self.view_all = true;
            self.index.stale = true;
            for incoming in changed {
                self.put(incoming.clone(), mark);
            }
            for key in &gone {
                self.forget(key);
            }
            self.reorder();
            return;
        }
        for incoming in changed {
            self.upsert(incoming.clone());
        }
        for key in &gone {
            self.remove(key);
        }
        self.settle();
    }

    /// Applies changes from a push stream, each placed in O(log n) (plus
    /// its block). The order is fixed once, at the end, if a change left
    /// it open.
    pub fn apply(&mut self, changes: &[SummaryChange]) {
        for change in changes {
            match change {
                SummaryChange::Upsert(summary) => self.upsert(summary.clone()),
                SummaryChange::Remove(key) => self.remove(key),
            }
        }
        self.settle();
    }

    /// Ends a batch: sorts everything once if a change asked for it.
    fn settle(&mut self) {
        if self.stale_order {
            self.reorder();
        }
    }

    fn count(&mut self, status: SessionStatus, add: bool) {
        let counter = if status == SessionStatus::Running {
            &mut self.running
        } else if status.waiting() {
            &mut self.waiting
        } else {
            return;
        };
        *counter = if add {
            *counter + 1
        } else {
            counter.saturating_sub(1)
        };
    }

    fn child_of(&mut self, parent: Option<&SessionKey>, child: &SessionKey, add: bool) {
        let Some(parent) = parent else { return };
        if add {
            self.children
                .entry(parent.clone())
                .or_default()
                .insert(child.clone());
        } else if let Some(kids) = self.children.get_mut(parent) {
            kids.remove(child);
            if kids.is_empty() {
                self.children.remove(parent);
            }
        }
    }

    fn machine_count(&mut self, machine: &Arc<str>, add: bool) {
        let entry = self.machines.entry(Arc::clone(machine)).or_default();
        entry.sessions = if add {
            entry.sessions + 1
        } else {
            entry.sessions.saturating_sub(1)
        };
        self.machines_snap = None;
    }

    /// The depth `incoming` has under its parent now: one more than the
    /// parent's, or zero for a root. A cycle's cut member is a root.
    fn depth_under(&self, incoming: &Summary) -> u8 {
        if !self.cut.is_empty() && self.cut.contains(&incoming.key) {
            return 0;
        }
        incoming
            .parent
            .as_ref()
            .filter(|parent| **parent != incoming.key)
            .and_then(|parent| self.by_key.get(parent))
            .and_then(|entry| entry.summary.depth.checked_add(1))
            .unwrap_or(0)
    }

    /// Whether `incoming`'s parent chain leads back to it: giving it that
    /// parent makes a cycle.
    fn would_cycle(&self, incoming: &Summary) -> bool {
        let Some(mut at) = incoming.parent.as_ref() else {
            return false;
        };
        if *at == incoming.key {
            // naming itself is no cycle: it is a root.
            return false;
        }
        for _ in 0..=usize::from(u8::MAX) {
            if *at == incoming.key {
                return true;
            }
            if self.cut.contains(at) {
                return false;
            }
            match self
                .by_key
                .get(at)
                .and_then(|entry| entry.summary.parent.as_ref())
            {
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    }

    /// Stores `incoming` in the map, with counters and parent links,
    /// without placing it in the rows. Returns the stored summary.
    fn put(&mut self, mut incoming: Summary, mark: u32) -> Arc<Summary> {
        incoming.depth = self.depth_under(&incoming);
        self.count(incoming.status, true);
        let summary = Arc::new(incoming);
        let old = self
            .by_key
            .insert(
                summary.key.clone(),
                Entry {
                    summary: Arc::clone(&summary),
                    mark,
                },
            )
            .map(|entry| entry.summary);
        self.index_put(&summary);
        if summary.is_assistant() {
            self.assistants.insert(summary.key.clone());
            self.assistants_snap = None;
        }
        // Unknown and explicitly empty sets both contribute nothing to the
        // menu; keep their distinct meanings in the sidebar filter itself.
        let old_labels = old.as_deref().and_then(Summary::labels).unwrap_or_default();
        let new_labels = summary.labels().unwrap_or_default();
        if !std::ptr::eq(old_labels, new_labels) && old_labels != new_labels {
            self.label_choices_snap = None;
        }
        if let Some(old) = &old {
            self.count(old.status, false);
            // a status change does not move the link: skip the sets.
            if old.parent != summary.parent {
                self.child_of(old.parent.as_ref(), &old.key, false);
                self.child_of(summary.parent.as_ref(), &summary.key, true);
            }
        } else {
            self.child_of(summary.parent.as_ref(), &summary.key, true);
            self.machine_count(&summary.key.machine, true);
        }
        // the tree the session leaves, the tree it joins, and the
        // sessions that nest under it when it is new.
        if let Some(old) = &old {
            if old.depth != summary.depth || old.parent != summary.parent {
                self.touch(old);
            }
        } else {
            self.touch_children(&summary.key);
        }
        self.touch(&summary);
        summary
    }

    fn forget(&mut self, key: &SessionKey) -> Option<Arc<Summary>> {
        self.touch_children(key);
        let entry = self.by_key.remove(key)?;
        self.index_remove(key);
        if self.assistants.remove(key) {
            self.assistants_snap = None;
        }
        if !entry.summary.labels().unwrap_or_default().is_empty() {
            self.label_choices_snap = None;
        }
        self.touch(&entry.summary);
        self.count(entry.summary.status, false);
        self.child_of(entry.summary.parent.as_ref(), key, false);
        self.machine_count(&key.machine, false);
        Some(entry.summary)
    }

    /// Notes that the tree `summary` belongs to must be built again.
    fn touch(&mut self, summary: &Summary) {
        if self.view_all {
            return;
        }
        let root = self.ancestor(summary, usize::from(summary.depth));
        let key = root.key.clone();
        self.dirty.insert(key);
    }

    /// Notes that the trees of the sessions that name `key` as parent
    /// change: they nest under it, or stand alone, as `key` comes or goes.
    fn touch_children(&mut self, key: &SessionKey) {
        if self.view_all {
            return;
        }
        if let Some(kids) = self.children.get(key) {
            self.dirty.extend(kids.iter().cloned());
        }
    }

    /// Whether `key` is in a parent cycle, whose depths a full sort sets.
    fn in_cycle(&self, key: &SessionKey) -> bool {
        !self.cycles.is_empty() && self.cycles.contains(key)
    }

    /// Adds or replaces one session.
    fn upsert(&mut self, incoming: Summary) {
        if self.stale_order {
            // rows are not trusted until the batch's sort.
            self.put(incoming, self.mark);
            return;
        }
        let Some(old) = self
            .by_key
            .get(&incoming.key)
            .map(|e| Arc::clone(&e.summary))
        else {
            self.insert_new(incoming);
            return;
        };
        let mut incoming = incoming;
        incoming.depth = self.depth_under(&incoming);
        if *old == incoming {
            return;
        }
        let same_parent = old.parent == incoming.parent;
        if same_parent && old.depth == incoming.depth {
            self.update_in_place(&old, incoming);
        } else {
            self.reparent(&old, incoming);
        }
    }

    /// An update that keeps the session under its parent: it stays, or it
    /// moves among its siblings with its descendants.
    fn update_in_place(&mut self, old: &Arc<Summary>, incoming: Summary) {
        let in_place = sibling_order(old, &incoming) == Ordering::Equal;
        // find the old row while the map still holds the old summary:
        // the descendants' rows are compared through their ancestors in
        // the map.
        let at = self.find(old);
        let new = self.put(incoming, self.mark);
        match at {
            Some(at) if in_place => self.rows.set(at, new),
            Some(at) => self.move_block(at, old.depth, new),
            None => self.stale_order = true,
        }
    }

    /// An update that changes the session's parent: its block moves, and
    /// its descendants' depths shift by the difference.
    fn reparent(&mut self, old: &Arc<Summary>, incoming: Summary) {
        if self.in_cycle(&old.key) || (old.parent != incoming.parent && self.would_cycle(&incoming))
        {
            self.put(incoming, self.mark);
            self.stale_order = true;
            return;
        }
        let Some(at) = self.find(old) else {
            self.put(incoming, self.mark);
            self.stale_order = true;
            return;
        };
        let mut block = self.take_block(at, old.depth);
        let new = self.put(incoming, self.mark);
        block[0] = Arc::clone(&new);
        self.restamp(&mut block[1..], i32::from(new.depth) - i32::from(old.depth));
        self.insert_block(block);
    }

    /// Adds a session the directory does not hold. Sessions that name it
    /// as parent are roots now and nest under it.
    fn insert_new(&mut self, incoming: Summary) {
        let mut incoming = incoming;
        incoming.depth = self.depth_under(&incoming);
        let kids: Vec<Arc<Summary>> = self
            .children
            .get(&incoming.key)
            .into_iter()
            .flatten()
            .filter_map(|key| self.by_key.get(key))
            .map(|entry| Arc::clone(&entry.summary))
            .collect();
        if kids.is_empty() {
            let key = incoming.key.clone();
            self.put(incoming, self.mark);
            self.place_new(&key);
            return;
        }
        if self.would_cycle(&incoming) {
            self.put(incoming, self.mark);
            self.stale_order = true;
            return;
        }
        // take the children's blocks out while the map is as the rows
        // have it.
        let mut blocks = Vec::with_capacity(kids.len());
        for kid in &kids {
            let Some(at) = self.find(kid) else {
                // the blocks already taken return with the final sort.
                self.put(incoming, self.mark);
                self.stale_order = true;
                return;
            };
            blocks.push(self.take_block(at, kid.depth));
        }
        let new = self.put(incoming, self.mark);
        let to = self.lower_bound(&new);
        self.rows.splice(to..to, [Arc::clone(&new)]);
        for mut block in blocks {
            let shift = i32::from(new.depth) + 1 - i32::from(block[0].depth);
            self.restamp(&mut block, shift);
            self.insert_block(block);
        }
    }

    /// Removes one session; its children, if any, become roots.
    fn remove(&mut self, key: &SessionKey) {
        let Some(old) = self.by_key.get(key).map(|e| Arc::clone(&e.summary)) else {
            return;
        };
        if self.stale_order || self.in_cycle(key) {
            self.forget(key);
            self.stale_order = true;
            return;
        }
        let Some(at) = self.find(&old) else {
            self.forget(key);
            self.stale_order = true;
            return;
        };
        if !self.children.contains_key(key) {
            self.forget(key);
            self.rows.splice(at..at + 1, std::iter::empty());
            return;
        }
        let block = self.take_block(at, old.depth);
        self.forget(key);
        // each direct child, with its descendants, is a root now.
        let child_depth = old.depth + 1;
        let mut rest = &block[1..];
        let mut pieces = Vec::new();
        while !rest.is_empty() {
            let size = 1 + rest[1..]
                .iter()
                .take_while(|summary| summary.depth > child_depth)
                .count();
            let (piece, tail) = rest.split_at(size);
            pieces.push(piece.to_vec());
            rest = tail;
        }
        for piece in &mut pieces {
            self.restamp(piece, -i32::from(child_depth));
        }
        for piece in pieces {
            self.insert_block(piece);
        }
    }

    /// Removes the session at row `at` and its descendants from the rows
    /// and returns them.
    fn take_block(&mut self, at: usize, depth: u8) -> Vec<Arc<Summary>> {
        let size = 1 + self
            .rows
            .range(at + 1..self.rows.len())
            .take_while(|row| row.depth > depth)
            .count();
        let block: Vec<Arc<Summary>> = self.rows.range(at..at + size).cloned().collect();
        self.rows.splice(at..at + size, std::iter::empty());
        block
    }

    /// Gives the summaries of a block depths shifted by `delta`, in the
    /// map too. A block that keeps its depth is left as it is.
    fn restamp(&mut self, block: &mut [Arc<Summary>], delta: i32) {
        if delta == 0 {
            return;
        }
        for slot in block {
            let depth = (i32::from(slot.depth) + delta).clamp(0, i32::from(u8::MAX));
            let moved = Arc::new(Summary {
                depth: u8::try_from(depth).unwrap_or(u8::MAX),
                ..(**slot).clone()
            });
            if let Some(entry) = self.by_key.get_mut(&moved.key) {
                entry.summary = Arc::clone(&moved);
                self.index_put(&moved);
            }
            *slot = moved;
        }
    }

    /// Puts a block, whose first row is the session that moved and whose
    /// summaries the map already holds, where it sorts.
    fn insert_block(&mut self, block: Vec<Arc<Summary>>) {
        let to = self.lower_bound(&block[0]);
        self.rows.splice(to..to, block);
    }

    /// Moves the session at row `at` and its descendants to where `new`
    /// sorts.
    fn move_block(&mut self, at: usize, depth: u8, new: Arc<Summary>) {
        let mut block = self.take_block(at, depth);
        block[0] = new;
        self.insert_block(block);
    }

    /// Inserts a session that is in the map but not in the rows.
    fn place_new(&mut self, key: &SessionKey) -> bool {
        let Some(new) = self.by_key.get(key).map(|e| Arc::clone(&e.summary)) else {
            return false;
        };
        let to = self.lower_bound(&new);
        self.rows.splice(to..to, [new]);
        true
    }

    /// The ancestor of `summary` that is `up` levels above it (itself
    /// for zero), or the highest one the map still holds.
    fn ancestor<'a>(&'a self, summary: &'a Summary, up: usize) -> &'a Summary {
        let mut current = summary;
        for _ in 0..up {
            match current.parent.as_ref().and_then(|key| self.by_key.get(key)) {
                Some(parent) => current = &parent.summary,
                None => break,
            }
        }
        current
    }

    /// The order of two rows: their ancestor chains compare level by
    /// level from the root, and an ancestor sorts before its descendants.
    /// Chains are a few levels, so walking up per level costs less than
    /// storing them.
    fn path_order(&self, a: &Summary, b: &Summary) -> Ordering {
        let (depth_a, depth_b) = (usize::from(a.depth), usize::from(b.depth));
        for level in 0..=depth_a.min(depth_b) {
            let order = sibling_order(
                self.ancestor(a, depth_a - level),
                self.ancestor(b, depth_b - level),
            );
            if order != Ordering::Equal {
                return order;
            }
        }
        depth_a.cmp(&depth_b)
    }

    /// The first row index that does not sort before `target`.
    fn lower_bound(&self, target: &Summary) -> usize {
        self.rows
            .partition_point(|row| self.path_order(row, target) == Ordering::Less)
    }

    /// Where `summary`, as the rows hold it, sits.
    fn find(&self, summary: &Summary) -> Option<usize> {
        let at = self.lower_bound(summary);
        self.rows
            .get(at)
            .filter(|row| row.key == summary.key)
            .map(|_| at)
    }
}
