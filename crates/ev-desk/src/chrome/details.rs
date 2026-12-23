//! The right panel's Details tab, as the old viewer's inspector lays it
//! out (`ev-view/src/inspector.rs`): the session's title and where it
//! stands, then its facts, then collapsible sections.
//!
//! Everything shown is read from the published snapshot
//! (`SessionSnap::facts`, `summary`, `totals`). The text of a fact is
//! formatted when the `Arc` it came from changes (or, for the running
//! state's elapsed time, when the second does) and kept in [`Texts`], so
//! a steady frame formats and allocates nothing.
//!
//! Layout: the body column has 12 points at its sides. A block adds 8 so
//! that text sits 20 points in, as the old `px_5`; a row that hovers (a
//! section header, the title) starts 8 points to the left of its text,
//! which is the old viewer's negative margin.

use ev_protocol::session_labels::Label;
use std::fmt;
use std::sync::{Arc, OnceLock};

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_draw::text::TextStyle;
use ev_host::{Event, KeyState};
use ev_live::status::Tone;
use ev_live::{SessionFacts, SessionKey, SessionSnap, Status};
use ev_protocol::Time;
use ev_protocol::command::ExpectTitle;
use ev_ui::{
    Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Truncate, Ui,
    slot,
};

use super::controls;
use super::popup::{self, Item, Popup};
use crate::icons::{self, Icon, Mark};
use crate::pane_ops::Origin;
use crate::theme::{Styles, bleed, ink, radius, slots, space};

/// The width of the reading column of the views: the feed's 720 points of
/// text, and the 8 points of padding the sections' rows carry on each
/// side, so that their text starts where the feed's does.
pub(super) const COLUMN: f32 = 736.0;
/// The room beside it in a narrow window: the feed's gutter of 48 less
/// those 8 points.
pub(super) const GUTTER: f32 = 40.0;

/// What a field of the view says under it.
pub const HINT: &str = if cfg!(target_os = "macos") {
    "↩ to save \u{b7} ⎋ to cancel"
} else {
    "Enter to save \u{b7} Esc to cancel"
};

/// What a person edits in place.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Field {
    Title,
    Description,
    Labels,
    /// The objective of the goal.
    Goal,
}

/// A change of the goal the reader chose.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GoalAct {
    Pause,
    Resume,
    Clear,
}

/// The goal and session owner presented with its controls.
#[derive(Clone)]
pub(crate) struct GoalWitness {
    pub(crate) goal: Arc<ev_protocol::Goal>,
    pub(crate) running: bool,
    pub(crate) binding: ev_live::SubmitBinding,
}

/// The journal owner presented by one Details view.
#[derive(Clone)]
pub(crate) struct TranscriptWitness {
    pub(crate) serial: u64,
    pub(crate) incarnation: String,
    pub(crate) origin: ev_live::DirectoryRoute,
}

#[derive(Default)]
pub(crate) struct PresentedTranscript {
    chip: Option<TranscriptWitness>,
    menu: Option<TranscriptWitness>,
}

/// The editor in the panel.
pub struct Edit {
    pub field: Field,
    /// Which opening of an editor this is, from 1: a save carries it, so
    /// that the answer to a save of an editor that was closed does not
    /// act on the editor that replaced it. 0 is no editor.
    pub generation: u64,
    pub state: TextFieldState,
    /// The save was sent and has not come back.
    pub saving: bool,
    pub error: Option<String>,
    /// No witness until a title from the live follow has been offered.
    pub(crate) title_base: Option<ExpectTitle>,
    pub(crate) goal_base: Option<GoalWitness>,
    label_base: Option<(crate::start::LabelEditDraft, ev_live::DirectoryRoute)>,
    pub(crate) label_sent: bool,
    /// The latest title receipt may be ahead of the follow.
    pub(crate) title_through: u64,
    /// The exact edition offered by the presented conflict action.
    offered_title: Option<ExpectTitle>,
    focus: bool,
    rename_origin: Option<Origin>,
    node: Option<Id>,
}

impl Edit {
    pub(crate) fn rename_return(&self, focused: Option<Id>) -> Option<Origin> {
        self.rename_origin
            .filter(|_| self.node.is_some() && self.node == focused)
    }

    fn save(&mut self) -> FieldSave {
        self.saving = true;
        self.error = None;
        FieldSave {
            field: self.field,
            text: self.state.text().trim().to_owned(),
            generation: self.generation,
            expect_title: self.title_base.clone(),
            goal_base: self.goal_base.clone(),
            labels: self.label_base.as_ref().and_then(|(draft, route)| {
                draft
                    .request(self.state.text())
                    .ok()
                    .map(|request| (request, route.clone()))
            }),
        }
    }

    fn awaits_title(&self) -> bool {
        self.field == Field::Title && self.title_base.is_none()
    }
}

pub struct FieldSave {
    pub field: Field,
    pub text: String,
    /// Zero for a reset, which has no open editor.
    pub generation: u64,
    pub expect_title: Option<ExpectTitle>,
    pub(crate) goal_base: Option<GoalWitness>,
    pub(crate) labels: Option<(
        ev_protocol::session_labels::SetLabels,
        ev_live::DirectoryRoute,
    )>,
}

/// What the reader did in the tab.
#[derive(Default)]
pub struct Out {
    /// Text for the clipboard.
    pub copy: Option<(usize, String)>,
    pub(crate) open_transcript: Option<Result<TranscriptWitness, &'static str>>,
    session_menu: Option<Point>,
    /// A field's new text to save (`""` resets it to automatic) and the
    /// generation of the editor that asked, 0 for a reset.
    pub save: Option<FieldSave>,
    /// A different field was clicked while an editor was open.
    pub(crate) keep_edit: bool,
    /// The composer to resume after canceling a focused rename.
    pub(crate) rename_return: Option<Origin>,
    /// A change of the goal.
    pub(crate) goal: Option<Result<(GoalAct, GoalWitness), &'static str>>,
    /// "Inspect transcript and context" was chosen.
    pub instructions: bool,
    /// The AI title and summary should be made again.
    pub refresh: bool,
    /// A linked session to open.
    pub child: Option<SessionKey>,
    /// The first palette mark the tab declared and the node that clips
    /// the marks: icons are drawn outside the toolkit's clipping.
    pub marks: Option<(usize, Id)>,
}

impl Out {
    pub(super) fn offer_copy(&mut self, order: usize, text: &str) {
        if self.copy.as_ref().is_none_or(|(latest, _)| order > *latest) {
            self.copy = Some((order, text.to_owned()));
        }
    }
}

/// The editor in the panel, if one is open, and how many were opened.
#[derive(Default)]
pub struct Editor {
    pub open: Option<Edit>,
    opened: u64,
}

impl Editor {
    /// A click cannot displace an editor. Even a field that looks clean
    /// can still have input waiting for its declaration later this frame.
    pub(super) fn can_start(&mut self, out: &mut Out) -> bool {
        if let Some(edit) = &mut self.open {
            edit.focus = true;
            out.keep_edit = true;
            return false;
        }
        true
    }

    /// A rejected pointer action must not take the field's keyboard
    /// ownership before the next build processes its queued text.
    pub(super) fn pointer_focus(&self, ui: &mut Ui, id: Id) {
        if let Some(node) = self.open.as_ref().and_then(|edit| edit.node) {
            ui.pointer_focus(id, node);
        }
    }

    /// The stable field ID is known before the overview declares its hit
    /// targets, even on the first frame a lower editor will be visible.
    fn name_field(&mut self, viewport: Id) {
        if let Some(edit) = &mut self.open {
            let body = Id::within(viewport, Id::new("body"));
            let scope = match edit.field {
                Field::Title => Id::within(body, Id::new("overview")),
                Field::Labels => {
                    Id::within(Id::within(body, Id::new("overview")), Id::new("labels"))
                }
                Field::Description | Field::Goal => {
                    Id::within(Id::within(body, Id::new("Goal")), Id::new("body"))
                }
            };
            edit.node = Some(Id::within(
                Id::within(scope, Id::new("editor")),
                Id::new("field"),
            ));
        }
    }

    /// Opens the editor only after the previous one was finished.
    pub(super) fn start(&mut self, field: Field, text: &str, out: &mut Out) -> Option<&mut Edit> {
        if self.can_start(out) {
            Some(self.open_new(field, text))
        } else {
            None
        }
    }

    fn open_new(&mut self, field: Field, text: &str) -> &mut Edit {
        self.opened += 1;
        let mut state = TextFieldState::new();
        state.set_text(text);
        self.open.insert(Edit {
            field,
            generation: self.opened,
            state,
            saving: false,
            error: None,
            title_base: None,
            goal_base: None,
            label_base: None,
            label_sent: false,
            title_through: 0,
            offered_title: None,
            focus: true,
            rename_origin: None,
            node: None,
        })
    }

    /// Whether the editor of `field` is open.
    pub(super) fn is(&self, field: Field) -> bool {
        self.open.as_ref().is_some_and(|e| e.field == field)
    }
}

#[derive(Default)]
struct ShownTitle {
    text: String,
    version: Option<ExpectTitle>,
}

impl ShownTitle {
    fn observe(&mut self, snap: &SessionSnap) {
        let title = snap.display_title();
        if self.text != title {
            title.clone_into(&mut self.text);
        }
        let custom = snap.facts.meta_title.as_deref();
        if snap.status != Status::Live {
            self.version = None;
        } else if self
            .version
            .as_ref()
            .is_none_or(|version| version.title.as_ref() != custom)
        {
            self.version = Some(ExpectTitle {
                title: custom.cloned(),
            });
        }
    }
}

/// What can name a migrated label. A journal knows one by its project's id
/// alone, so the name comes from the listing or the project catalog.
#[derive(Default)]
struct Known {
    /// The labels the session's own server lists for it.
    listed: Option<Arc<[Label]>>,
    /// The labels of every listed session.
    choices: Arc<[Label]>,
    /// The projects as `(id, name)`, sorted by id.
    projects: Arc<[(Arc<str>, Arc<str>)]>,
    /// Counts the changes to the above.
    rev: u64,
}

impl Known {
    fn name<'a>(&'a self, label: &'a Label) -> &'a str {
        let Some(project) = label.unnamed_project() else {
            return &label.name;
        };
        self.listed
            .iter()
            .flat_map(|labels| labels.iter())
            .chain(self.choices.iter())
            .find(|other| other.id == label.id && other.unnamed_project().is_none())
            .map(|other| other.name.as_str())
            .or_else(|| {
                let projects = &self.projects;
                let at = projects.binary_search_by(|(id, _)| (**id).cmp(project));
                at.ok().map(|at| &*projects[at].1)
            })
            .unwrap_or(&label.name)
    }

    fn line(&self, labels: &[Label]) -> String {
        let names: Vec<_> = labels.iter().map(|label| self.name(label)).collect();
        names.join(", ")
    }

    fn named(&self, labels: &[Label]) -> Vec<Label> {
        labels
            .iter()
            .map(|label| Label {
                id: label.id.clone(),
                name: self.name(label).to_owned(),
            })
            .collect()
    }
}

/// The state of the tab for one session, kept in memory only.
#[derive(Default)]
pub struct Details {
    pub edit: Editor,
    pub(crate) transcript_ticket: u64,
    texts: Texts,
    sections: super::sections::State,
    shown_title: ShownTitle,
    pub(crate) shown_goal: Option<(u64, GoalWitness)>,
    pub(crate) pending_goal: Option<(u64, Option<GoalWitness>)>,
    pub(crate) shown_transcript: PresentedTranscript,
    pub(crate) pending_transcript: Option<(u64, PresentedTranscript)>,
    /// The directory listing's `cwd` of the session, and the listing it
    /// was read from: the snapshot of the session does not carry it.
    listed: (u64, Arc<str>),
    known: Known,
}

impl Details {
    /// Opens or refocuses the title editor without replacing a title draft.
    pub(crate) fn rename(
        &mut self,
        title: &str,
        version: Option<ExpectTitle>,
        select: bool,
        origin: Origin,
    ) {
        let opening = !self.edit.is(Field::Title);
        if opening {
            self.edit.open_new(Field::Title, title).title_base = version;
        }
        if let Some(edit) = self.edit.open.as_mut() {
            if opening && select {
                edit.state.select(0, title.len());
            }
            edit.focus = true;
            edit.rename_origin = Some(origin);
        }
    }

    /// Stages the actual editor for an appearance capture.
    #[cfg(target_os = "macos")]
    pub(crate) fn pose_title_edit(&mut self, draft: &str, error: Option<&str>) {
        let edit = self.edit.open_new(Field::Title, draft);
        edit.title_base = Some(ExpectTitle { title: None });
        edit.error = error.map(str::to_owned);
    }

    /// What the tab's layout depends on besides the snapshot.
    fn shape(&self) -> (Option<Field>, usize, u64) {
        (
            self.edit.open.as_ref().map(|e| e.field),
            self.sections.closed.len(),
            self.sections.moves(),
        )
    }

    /// Reads the rows of the calls the panel lists from the data plane
    /// and takes what it answered; see `State::poll_calls`.
    /// It also keeps the watch of the session's call index while a tool is
    /// open and the tab is `up`; see `State::watch_calls`.
    pub fn poll_calls(
        &mut self,
        hub: &ev_live::Hub,
        key: &SessionKey,
        waker: &ev_host::Waker,
        up: bool,
    ) {
        self.sections.watch_calls(hub, key, up);
        self.sections.poll_calls(hub, key, waker);
    }

    /// Reads the session's schedules when the tab shows and whenever a turn
    /// starts or ends, as a run or a new schedule does.
    pub fn poll_schedules(
        &mut self,
        hub: &ev_live::Hub,
        key: &SessionKey,
        snap: &SessionSnap,
        waker: &ev_host::Waker,
    ) {
        self.sections.schedules.poll(hub, key, snap, waker);
    }

    /// Leaves the session's call index: the tab is not shown.
    pub fn leave_calls(&mut self) {
        self.sections.leave_calls();
        self.sections.schedules.leave();
    }

    /// Whether the call index is watched.
    pub fn watches_calls(&self) -> bool {
        self.sections.watches_calls()
    }

    /// Whether the data plane answered a read of the calls' rows that the
    /// next frame takes.
    pub fn answers_waiting(&self) -> bool {
        self.sections.answers_waiting()
    }

    /// The row of the feed a click on a call asked to show, once.
    pub fn take_jump(&mut self) -> Option<u64> {
        self.sections.take_jump()
    }

    /// A change of the goal is on its way (`busy`), or came back with
    /// `error` to show; see [`State`](super::sections::State).
    pub fn set_goal(&mut self, busy: bool, error: Option<String>) {
        self.sections.goal = super::sections::GoalChange { busy, error };
    }

    /// Whether a change of the goal is on its way.
    pub fn goal_busy(&self) -> bool {
        self.sections.goal.busy
    }

    /// A refresh of the label runs, or ended.
    pub fn set_refreshing(&mut self, on: bool) {
        self.sections.refreshing = on;
    }

    /// Opens the section titled `title`.
    pub fn unfold(&mut self, title: &str) {
        self.sections.unfold(title);
    }

    /// Reads the session's directory from the listing `dir` when that is
    /// a newer one than the last read.
    pub fn list(
        &mut self,
        dir: &ev_live::DirectorySnap,
        key: &SessionKey,
        projects: &Arc<[(Arc<str>, Arc<str>)]>,
    ) {
        if !Arc::ptr_eq(&self.known.projects, projects) {
            self.known.projects = Arc::clone(projects);
            self.known.rev += 1;
        }
        if self.listed.0 == dir.generation && dir.generation != 0 && !self.sections.titles_stale() {
            return;
        }
        self.sections.retitle(dir);
        let cwd = dir
            .session(key)
            .map(|s| Arc::clone(&s.cwd))
            .unwrap_or_default();
        self.listed = (dir.generation, cwd);
        let labels = dir
            .session(key)
            .and_then(|s| s.extra.as_ref())
            .and_then(|extra| extra.organization_labels.clone());
        let same = self.known.listed == labels && self.known.choices == dir.label_choices;
        if !same {
            self.known.listed = labels;
            self.known.choices = Arc::clone(&dir.label_choices);
            self.known.rev += 1;
        }
    }
}

/// What the text depends on: the identity of what it was built from.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
struct Key {
    facts: usize,
    listed: usize,
    model: usize,
    effort: usize,
    activity: usize,
    turns: u32,
    input: i64,
    output: i64,
    /// What the turns cost, as the bits of the reported figure.
    cost: u64,
    /// Running, closed, an approval, a question: one bit each.
    flags: u8,
    status: u8,
    reason: usize,
    /// The clock in the unit the state line changes by.
    tick: i64,
    /// [`Known::rev`].
    names: u64,
}

/// The formatted text of the tab.
#[derive(Default)]
struct Texts {
    key: Option<Key>,
    /// The facts the parts of the text were built from.
    facts: Option<Arc<SessionFacts>>,
    /// keep the reason alive while its address identifies the cached text.
    reason: Option<Arc<str>>,
    tone: Option<Tone>,
    word: &'static str,
    detail: String,
    /// The workspace, `~`-shortened, and the whole path.
    workspace: String,
    cwd: String,
    settings: String,
    permissions: String,
    session_labels: String,
    started: String,
    id: String,
    usage: String,
    companion: Vec<String>,
}

fn settings_line(provider: &str, model: &str, effort: &str) -> String {
    let mut line = [provider, model, effort]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // an empty provider is codex, as the old inspector shows it
    if provider.is_empty() && !line.is_empty() {
        line.insert_str(0, "codex ");
    }
    line
}

pub(super) fn address<T: ?Sized>(arc: &Arc<T>) -> usize {
    Arc::as_ptr(arc).cast::<()>() as usize
}

fn connection_reason(snap: &SessionSnap) -> Option<&Arc<str>> {
    match &snap.status {
        ev_live::Status::Lost(why) | ev_live::Status::MissingReason(why) => Some(why),
        _ => None,
    }
}

/// What `snap` is built from, at `now`.
fn key_of(snap: &SessionSnap, listed: &Arc<str>, names: u64, now: Time) -> Key {
    let listed = address(listed);
    let running = snap.facts.can_stop;
    Key {
        names,
        facts: address(&snap.facts),
        listed,
        model: address(&snap.model),
        effort: address(&snap.effort),
        activity: address(&snap.activity),
        turns: snap.totals.turns,
        input: snap.totals.input_tokens,
        output: snap.totals.output_tokens,
        cost: snap.totals.cost_usd.map_or(0, f64::to_bits),
        flags: u8::from(running)
            | u8::from(snap.closed) << 1
            | u8::from(snap.approval.is_some()) << 2
            | u8::from(snap.question.is_some()) << 3,
        status: match snap.status {
            ev_live::Status::Connecting => 0,
            ev_live::Status::Replaying => 1,
            ev_live::Status::Live => 2,
            ev_live::Status::Lost(_) => 3,
            ev_live::Status::Missing | ev_live::Status::MissingReason(_) => 4,
        },
        reason: connection_reason(snap).map_or(0, address),
        // the line reads the clock only where it prints a time: a running
        // turn counts seconds, an idle one names a day. A session that
        // waits for an approval or an answer, is closed, or has no live
        // connection prints none (see `SessionSnap::state_line`).
        tick: if snap.closed
            || snap.approval.is_some()
            || snap.question.is_some()
            || !matches!(snap.status, ev_live::Status::Live)
        {
            0
        } else if running {
            now.timestamp()
        } else {
            now.timestamp() / 600
        },
    }
}

/// A count of tokens in the fewest characters, written where it is
/// shown: `840`, `12.5k`, `2.0M`.
struct Tokens(i64);

impl fmt::Display for Tokens {
    #[allow(clippy::cast_precision_loss)] // one decimal of a count
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ..1000 => write!(out, "{}", self.0),
            1000..1_000_000 => write!(out, "{:.1}k", self.0 as f64 / 1e3),
            _ => write!(out, "{:.1}M", self.0 as f64 / 1e6),
        }
    }
}

/// Tokens in the fewest characters: `840`, `12.5k`, `2.0M`.
pub fn tokens(count: i64) -> String {
    Tokens(count).to_string()
}

/// A cost worth showing: reported and not zero.
fn shows_cost(usd: f64) -> bool {
    !(usd.is_nan() || usd <= 0.0)
}

/// A cost as `$0.0042` or `$1.27`.
struct Cost(f64);

impl fmt::Display for Cost {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            x if x < 0.0001 => out.write_str("<$0.0001"),
            x if x < 1.0 => write!(out, "${x:.4}"),
            x => write!(out, "${x:.2}"),
        }
    }
}

/// A provider-reported cost: `$0.0042`, `$1.27`; none when unreported.
pub fn cost(usd: f64) -> Option<String> {
    shows_cost(usd).then(|| Cost(usd).to_string())
}

/// A path under the home directory, written from `~`.
pub fn tilde(path: &str) -> String {
    static HOME: OnceLock<String> = OnceLock::new();
    let home = HOME.get_or_init(|| std::env::var("HOME").unwrap_or_default());
    tilde_in(path, home)
}

fn tilde_in(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some(rest) if home.starts_with('/') && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

/// The session's directory: the pod's workspace for a session that runs
/// in a pod, else the one the log records, which the facts carry.
fn directory(snap: &SessionSnap, listed: &str) -> String {
    if let Some(pod) = &snap.facts.pod_workspace {
        return pod.to_string();
    }
    if !snap.facts.cwd.is_empty() {
        return snap.facts.cwd.to_string();
    }
    snap.rows
        .iter()
        .take(4)
        .find_map(|row| match &*row.body {
            ev_live::RowBody::Setup(setup) => Some(setup.cwd.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| listed.to_owned())
}

impl Texts {
    /// Builds the text again when what it reads changed, and of that
    /// text only the parts whose own source changed: a session that
    /// streams replaces its facts every turn, but its permissions, its
    /// directory and its start do not change with them.
    fn update(
        &mut self,
        snap: &SessionSnap,
        id: &str,
        listed: &Arc<str>,
        known: &Known,
        now: Time,
    ) {
        let key = key_of(snap, listed, known.rev, now);
        if self.key == Some(key) {
            return;
        }
        let before = self.key.replace(key);
        self.reason = connection_reason(snap).cloned();
        // the facts the parts below were built from, kept alive so that
        // their address cannot name another allocation
        let old = self.facts.replace(Arc::clone(&snap.facts));
        let facts = &*snap.facts;
        let first = before.is_none();
        let (was, old) = (before.unwrap_or_default(), old.as_deref());
        let changed =
            |part: fn(&SessionFacts, &SessionFacts) -> bool| old.is_none_or(|old| part(old, facts));

        if first
            || was.facts != key.facts
            || was.activity != key.activity
            || was.flags != key.flags
            || was.status != key.status
            || was.reason != key.reason
            || was.tick != key.tick
        {
            let status = snap.state_line(now);
            self.tone = Some(status.tone);
            self.word = status.word;
            self.detail = status.detail;
        }
        // the fallback to the rows' setup is read while the facts have no
        // directory, so a key change tries again then
        if first
            || was.listed != key.listed
            || self.cwd.is_empty()
            || changed(|o, n| o.cwd != n.cwd || o.pod_workspace != n.pod_workspace)
        {
            self.cwd = directory(snap, listed);
            self.workspace = tilde(&self.cwd);
        }
        if first
            || was.model != key.model
            || was.effort != key.effort
            || changed(|o, n| o.provider != n.provider)
        {
            self.settings = settings_line(&facts.provider, &snap.model, &snap.effort);
        }
        // a new name matters only to a label that has none.
        if changed(|o, n| o.session_labels != n.session_labels)
            || (was.names != key.names
                && facts
                    .session_labels
                    .iter()
                    .any(|label| label.unnamed_project().is_some()))
        {
            self.session_labels = known.line(&facts.session_labels);
        }
        if changed(|o, n| o.permissions != n.permissions) {
            self.permissions = format!("Permissions: {}", facts.permissions);
        }
        if first || changed(|o, n| o.created != n.created) {
            self.started = match facts.created {
                Some(created) => format!(
                    "Started {} \u{b7} ",
                    crate::zone::local(created, "%b %-d, %H:%M")
                ),
                None => String::new(),
            };
        }
        if first {
            self.id = id.chars().take(12).collect();
        }
        if first
            || was.turns != key.turns
            || was.input != key.input
            || was.output != key.output
            || was.cost != key.cost
        {
            self.usage.clear();
            let totals = &snap.totals;
            if totals.turns > 0 {
                use std::fmt::Write;
                // the buffer keeps its room: a turn that ends is text,
                // not a new string
                let _ = write!(
                    self.usage,
                    "{} {}",
                    totals.turns,
                    if totals.turns == 1 { "turn" } else { "turns" },
                );
                // the counts come with a finished turn: before it, "0 in"
                // says nothing was read, which is not true
                if totals.input_tokens > 0 || totals.output_tokens > 0 {
                    let _ = write!(
                        self.usage,
                        " \u{b7} {} in \u{b7} {} out",
                        Tokens(totals.input_tokens),
                        Tokens(totals.output_tokens),
                    );
                }
                if let Some(usd) = totals.cost_usd.filter(|usd| shows_cost(*usd)) {
                    let _ = write!(self.usage, " \u{b7} {}", Cost(usd));
                }
            }
        }
        if changed(|o, n| o.companion_usage != n.companion_usage) {
            self.companion.clear();
            if let Some(usage) = &facts.companion_usage {
                companion_lines(usage, &mut self.companion);
            }
        }
    }
}

/// What the label routine's calls used, one note per line, as the old
/// `cards::companion_usage` words it.
fn companion_lines(figure: &ev_protocol::CompanionUsage, out: &mut Vec<String>) {
    let part = |calls: u64, usage: &ev_protocol::model::Usage| {
        let mut part = format!(
            "{calls} {} \u{b7} {} in \u{b7} {} out",
            if calls == 1 { "call" } else { "calls" },
            tokens(usage.input_tokens),
            tokens(usage.output_tokens)
        );
        if let Some(cost) = cost(usage.cost_usd) {
            part = format!("{part} \u{b7} {cost}");
        }
        part
    };
    if figure.is_empty() {
        return;
    }
    let total = part(figure.calls, &figure.usage);
    match figure.models.as_slice() {
        [only] if !only.model.is_empty() => {
            out.push(format!(
                "Companion usage \u{b7} {} \u{b7} {total}",
                only.model
            ));
        }
        [_] => out.push(format!("Companion usage \u{b7} {total}")),
        models => {
            out.push(format!("Companion usage \u{b7} {total}"));
            out.extend(models.iter().map(|m| {
                let model = if m.model.is_empty() {
                    "unnamed model"
                } else {
                    &m.model
                };
                format!("{model} \u{b7} {}", part(m.calls, &m.usage))
            }));
        }
    }
}

/// The text styles of the tab, from the window's.
pub(super) struct Look {
    /// 13 points, the full ink.
    pub(super) text: TextStyle,
    /// 13 points, muted.
    pub(super) muted: TextStyle,
    /// 13 points, medium.
    pub(super) medium: TextStyle,
    /// 12 points, faint: the old `note`.
    pub(super) note: TextStyle,
    /// 12 points, muted.
    pub(super) small: TextStyle,
    /// 12 points, medium, muted: a section's title.
    pub(super) head: TextStyle,
    /// 12 points, monospace and muted: a shell call's line.
    pub(super) mono: TextStyle,
    /// The label of a button: the `ui` role, regular and medium.
    pub(super) button: (TextStyle, TextStyle),
}

impl Look {
    pub(super) fn new(styles: &Styles) -> Self {
        let text = styles.ui;
        Self {
            text,
            muted: ink(&text, slot::TEXT_DIM),
            medium: TextStyle {
                font: styles.turn_title.font,
                ..text
            },
            note: styles.faint,
            small: styles.label,
            head: TextStyle {
                font: styles.turn_title.font,
                ..styles.label
            },
            mono: styles.mono_dim,
            button: (styles.row_title, styles.row_title_new),
        }
    }
}

/// The palette slots of a state's dot and word.
fn tone_slots(tone: Tone) -> (Option<u8>, u8) {
    match tone {
        Tone::Running => (Some(slot::TEXT_DIM), slot::TEXT),
        Tone::Waiting => (Some(slots::WAITING), slots::WAITING),
        Tone::Question => (Some(slots::QUESTION), slots::QUESTION),
        Tone::Idle | Tone::Closed => (None, slot::TEXT_DIM),
        Tone::Blocked => (Some(slots::FAILED), slot::TEXT_DIM),
        Tone::Failed => (Some(slots::FAILED), slots::FAILED),
    }
}

/// What the tab needs of the window.
pub struct Context<'a> {
    pub key: &'a SessionKey,
    pub now: Time,
    pub serial: u64,
}

/// Declares the tab for `snap`.
pub(crate) fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    details: &mut Details,
    snap: &SessionSnap,
    shown_goal: Option<&GoalWitness>,
    cx: &Context,
) -> Out {
    let look = Look::new(styles);
    let listed = Arc::clone(&details.listed.1);
    details
        .texts
        .update(snap, &cx.key.id, &listed, &details.known, cx.now);
    let first = marks.len();
    let before = details.shape();
    let mut out = Out::default();
    let viewport = ui.scoped(Id::new("details"));
    details.edit.name_field(viewport);
    if ui.focus_requests_allowed()
        && details
            .edit
            .open
            .as_ref()
            .is_some_and(|edit| edit.focus && edit.rename_origin.is_some())
    {
        ui.set_scroll_offset(Id::new("details"), 0.0);
    }
    // the feed's column in the middle of a scroll area that has the
    // page's width
    let scroll = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .padding(Edges {
            left: GUTTER,
            right: GUTTER,
            top: space::S24,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    ui.scroll(Id::new("details"), &scroll, |ui| {
        let body = Style::column()
            .size(Sizing::grow_between(0.0, COLUMN), Sizing::FIT)
            .padding(Edges {
                bottom: space::S48,
                ..Edges::default()
            })
            .gap(space::S24);
        ui.container(Id::new("body"), &body, |ui| {
            overview(ui, &look, marks, details, snap, cx, &mut out);
            let cwd = (details.texts.cwd.as_str(), address(&details.listed.1));
            super::sections::show(
                ui,
                styles,
                &look,
                marks,
                &mut details.sections,
                &mut details.edit,
                snap,
                shown_goal,
                (cwd.0, cwd.1, &cx.key.machine),
                &mut out,
            );
        });
    });
    let menu = session_menu(ui, styles, cx, &details.shown_transcript, &mut out);
    let chip = snap
        .transcript_owner()
        .map(|(incarnation, origin)| TranscriptWitness {
            serial: cx.serial,
            incarnation: incarnation.into(),
            origin: origin.clone(),
        });
    details.pending_transcript = Some((cx.serial, PresentedTranscript { chip, menu }));
    if out.keep_edit
        && let Some(edit) = &details.edit.open
    {
        if matches!(edit.field, Field::Description | Field::Goal) {
            details.sections.closed.remove("Goal");
        }
        // The editor may have been declared before the rejected click,
        // or its section may have been folded. Let it take focus again.
        ui.request_frame();
    }
    // a click changed what the tab shows: the new state needs a frame
    if details.shape() != before {
        ui.request_frame();
    }
    out.marks = Some((first, viewport));
    out
}

/// The title and the session's facts.
fn overview(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    details: &mut Details,
    snap: &SessionSnap,
    cx: &Context,
    out: &mut Out,
) {
    // the title, 16 above the facts, which are one group on a 4 gap
    // (the gap is 4 and the spacer adds the other 12)
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new("overview"), &column, |ui| {
        title(ui, look, details, snap, out);
        ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(space::S12));
        state(ui, look, &details.texts);
        fact(
            ui,
            look,
            marks,
            Id::new("machine"),
            Icon::Server,
            &cx.key.machine,
            false,
        );
        workspace(ui, look, marks, &details.texts, &cx.key.machine, out);
        labels(ui, look, details, snap, out);
        notes(ui, look, &details.texts, &cx.key.id, out);
    });
}

fn labels(ui: &mut Ui, look: &Look, details: &mut Details, snap: &SessionSnap, out: &mut Out) {
    ui.scope(Id::new("labels"), |ui| {
        if !details.edit.is(Field::Labels) {
            let text = &details.texts.session_labels;
            let caption = if text.is_empty() {
                "Add labels"
            } else {
                text.as_str()
            };
            if ui
                .clickable(
                    Id::new("open"),
                    Role::Button,
                    caption,
                    &Style::row().padding(Edges::xy(8.0, 0.0)),
                    |ui, _| {
                        ui.label(Id::new("text"), caption, &look.small, true);
                    },
                )
                .clicked()
                && details.edit.can_start(out)
                && let Some(route) = snap.image_origin().filter(|route| route.is_current())
                && let Some(draft) = crate::start::LabelEditDraft::new(
                    uuid::Uuid::new_v4().to_string(),
                    snap,
                    details.known.named(&snap.facts.session_labels),
                    Arc::clone(&details.known.choices),
                )
            {
                details.edit.open_new(Field::Labels, text).label_base =
                    Some((draft, route.clone()));
            }
            details.edit.pointer_focus(ui, Id::new("open"));
        }
        if details.edit.is(Field::Labels) {
            let blocked = details
                .edit
                .open
                .as_ref()
                .is_some_and(|edit| edit.label_sent)
                .then_some("Close and reopen to edit labels again.");
            edit_box(
                ui,
                look,
                &mut details.edit,
                "Labels separated by commas",
                blocked,
                out,
            );
        }
    });
}

/// The title, which a click turns into its editor, and its origin.
fn title(ui: &mut Ui, look: &Look, details: &mut Details, snap: &SessionSnap, out: &mut Out) {
    if !details.edit.is(Field::Title) {
        // keep the clicked identity when it becomes a field so already-routed
        // keyboard and text input reach the editor in this release frame.
        ui.scope(Id::new("editor"), |ui| {
            if ui.response(Id::new("field")).clicked() {
                let shown = &details.shown_title;
                if let Some(edit) = details.edit.start(Field::Title, &shown.text, out) {
                    edit.title_base.clone_from(&shown.version);
                }
            }
        });
    }
    if let Some(edit) = details
        .edit
        .open
        .as_ref()
        .filter(|edit| edit.field == Field::Title)
    {
        let current = snap.facts.meta_title.as_deref();
        let offer = snap.status == Status::Live
            && snap.seq >= edit.title_through
            && edit
                .title_base
                .as_ref()
                .is_none_or(|base| base.title.as_ref() != current);
        let blocked = if offer || edit.offered_title.is_some() {
            Some(if cfg!(target_os = "macos") {
                "Review the current title \u{b7} ⎋ to cancel"
            } else {
                "Review the current title \u{b7} Esc to cancel"
            })
        } else if edit.awaits_title() {
            Some(if cfg!(target_os = "macos") {
                "Waiting for the current title \u{b7} ⎋ to cancel"
            } else {
                "Waiting for the current title \u{b7} Esc to cancel"
            })
        } else {
            None
        };
        edit_box(
            ui,
            look,
            &mut details.edit,
            "Name this session",
            blocked,
            out,
        );
        if let Some(edit) = details.edit.open.as_mut()
            && !edit.saving
            && title_conflict(ui, look, edit, snap, offer, out)
        {
            details.edit.open = None;
        }
        return;
    }
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(2.0, 0.0));
    ui.container(Id::new("editor"), &outer, |ui| {
        let style = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(6.0, 2.0))
            .radius(6.0)
            .cursor(ev_host::Cursor::IBeam);
        let title = snap.display_title();
        ui.clickable(Id::new("field"), Role::Button, title, &style, |ui, _| {
            ui.label_truncated(Id::new("t"), title, &look.text);
        });
        details.edit.pointer_focus(ui, Id::new("field"));
    });
    let inset = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, 0.0));
    ui.container(Id::new("origin"), &inset, |ui| {
        if snap.facts.title_edited && snap.status != Status::Live {
            ui.label(Id::new("edited"), "Edited", &look.note, false);
            return;
        }
        origin(
            ui,
            look,
            snap.facts.title_edited,
            "Automatic",
            Field::Title,
            8.0,
            out,
        );
    });
    if let Some(mut save) = out.save.take()
        && details.shown_title.version.is_some()
    {
        save.expect_title.clone_from(&details.shown_title.version);
        out.save = Some(save);
    }
    details.shown_title.observe(snap);
}

fn title_conflict(
    ui: &mut Ui,
    look: &Look,
    edit: &mut Edit,
    snap: &SessionSnap,
    offer: bool,
    out: &mut Out,
) -> bool {
    const CONFLICT: Id = Id::new("title-conflict");
    const SAVE: Id = Id::new("save-over");
    if let Some(seen) = edit.offered_title.take() {
        let mut clicked = false;
        let mut cancel = false;
        ui.scope(CONFLICT, |ui| {
            clicked = ui.response(SAVE).clicked();
            let button = ui.scoped(SAVE);
            for event in ui.events() {
                if event.target == Some(button)
                    && !event.consumed()
                    && matches!(&event.event, Event::Key(key) if key.state == KeyState::Down
                        && key.key == ev_host::Key::Escape
                        && !(key.modifiers.meta() || key.modifiers.alt() || key.modifiers.ctrl()))
                {
                    event.consume();
                    cancel = true;
                }
            }
        });
        if cancel {
            out.rename_return = edit.rename_origin;
            return true;
        }
        if clicked {
            edit.title_base = Some(seen);
            edit.focus =
                !ui.focus_requests_allowed() || edit.node.is_none_or(|node| !ui.focus_node(node));
            out.save = Some(edit.save());
            return false;
        }
        if !offer {
            // the field still saw the last presented review hint this frame
            ui.request_frame();
        }
    }
    if !offer {
        return false;
    }
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::CHROME, 0.0))
        .gap(space::S4);
    ui.container(CONFLICT, &style, |ui| {
        ui.label(Id::new("label"), "Current title", &look.small, false);
        ui.label(Id::new("current"), snap.display_title(), &look.text, true);
        controls::button_styled(
            ui,
            look.button,
            None,
            SAVE,
            controls::Button::new(controls::Kind::Secondary, "Save over this title"),
            None,
        );
    });
    edit.offered_title = Some(ExpectTitle {
        title: snap.facts.meta_title.as_deref().cloned(),
    });
    false
}

/// "Automatic", or "Edited · Reset to auto".
pub(super) fn origin(
    ui: &mut Ui,
    look: &Look,
    edited: bool,
    auto: &str,
    field: Field,
    pad: f32,
    out: &mut Out,
) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(pad, 0.0));
    ui.container(Id::new("note"), &row, |ui| {
        if !edited {
            ui.label(Id::new("auto"), auto, &look.note, false);
            return;
        }
        ui.label(Id::new("edited"), "Edited \u{b7} ", &look.note, false);
        let reset = ui
            .clickable(
                Id::new("reset"),
                Role::Button,
                "Reset to auto",
                &Style::row(),
                |ui, _| ui.label(Id::new("l"), "Reset to auto", &look.small, false),
            )
            .clicked();
        if reset {
            out.save = Some(FieldSave {
                field,
                text: String::new(),
                generation: 0,
                expect_title: None,
                goal_base: None,
                labels: None,
            });
        }
    });
}

/// The in-place editor of a field: its box, what Enter and Esc do, and
/// how a save stands.
pub(super) fn edit_box(
    ui: &mut Ui,
    look: &Look,
    editor: &mut Editor,
    placeholder: &str,
    blocked: Option<&str>,
    out: &mut Out,
) {
    let Some(edit) = editor.open.as_mut() else {
        return;
    };
    let theme = ui.theme();
    let raised = theme.raised;
    let danger = Paint::indexed(slots::FAILED);
    let mut field = TextFieldStyle::from_theme(theme);
    field.text = look.text;
    field.placeholder = ink(&look.text, slot::TEXT_DIM);
    field.fill = Some(raised);
    controls::field_edge(&mut field);
    if edit.error.is_some() {
        field.border = Some((controls::EDGE, danger));
        field.focus_border = Some((controls::FOCUS_EDGE, danger));
    }
    field.padding = Edges::xy(bleed::CHROME - controls::EDGE, space::S4);
    field.radius = radius::CONTROL;
    field.min_lines = 1;
    field.max_lines = 6;
    field.caret = Paint::indexed(slot::TEXT);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    let mut done = None;
    ui.container(Id::new("editor"), &column, |ui| {
        edit.node = Some(ui.scoped(Id::new("field")));
        if ui.focus_requests_allowed() && std::mem::take(&mut edit.focus) {
            ui.focus(Id::new("field"));
        }
        let response = ui.text_field(Id::new("field"), &mut edit.state, placeholder, &field);
        if response.submitted && !edit.saving && blocked.is_none() {
            done = Some(true);
        } else if response.escaped {
            done = Some(false);
        }
        let pad = Style::row().padding(Edges::xy(bleed::CHROME, 0.0));
        ui.container(Id::new("hint"), &pad, |ui| {
            let text = if edit.saving {
                "Saving"
            } else {
                blocked.unwrap_or(HINT)
            };
            ui.label(Id::new("h"), text, &look.small, false);
        });
        if let Some(error) = &edit.error {
            let pad = Style::row().padding(Edges::xy(bleed::CHROME, 0.0));
            ui.container(Id::new("error"), &pad, |ui| {
                let style = ink(&look.note, slots::FAILED);
                ui.label(Id::new("e"), error, &style, true);
            });
        }
    });
    match done {
        Some(true) => {
            if edit.field == Field::Labels {
                match edit
                    .label_base
                    .as_ref()
                    .map(|(draft, _)| draft.request(edit.state.text()))
                {
                    Some(Ok(_)) => edit.label_sent = true,
                    Some(Err(error)) => {
                        edit.error = Some(error.into());
                        return;
                    }
                    None => {
                        edit.error = Some("Labels are unavailable.".into());
                        return;
                    }
                }
            }
            out.save = Some(edit.save());
        }
        Some(false) => {
            out.rename_return = edit.rename_return(ui.focused());
            editor.open = None;
        }
        None => {}
    }
}

/// The state: its dot in a 13-point column, the word in its tone, then
/// the detail.
fn state(ui: &mut Ui, look: &Look, texts: &Texts) {
    let Some(tone) = texts.tone else {
        return;
    };
    let (dot, word) = tone_slots(tone);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(8.0, 0.0));
    ui.container(Id::new("state"), &row, |ui| {
        let column = Style::row()
            .size(Sizing::Fixed(13.0), Sizing::Fixed(18.2))
            .align(Align::Center, Align::Center);
        ui.container(Id::new("dot-column"), &column, |ui| {
            let mut mark = Style::row()
                .size(Sizing::Fixed(7.0), Sizing::Fixed(7.0))
                .radius(3.5);
            mark = match dot {
                Some(paint) => mark.fill(Paint::indexed(paint)),
                None => mark.border(1.0, Paint::indexed(slots::FAINT)),
            };
            ui.container(Id::new("dot"), &mark, |_| {});
        });
        ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
        let text = Style::row().size(Sizing::GROW, Sizing::FIT).gap(6.0);
        ui.container(Id::new("line"), &text, |ui| {
            let style = ink(&look.medium, word);
            ui.label(Id::new("word"), texts.word, &style, false);
            if !texts.detail.is_empty() {
                let rest = Style::row().size(Sizing::GROW, Sizing::FIT);
                ui.container(Id::new("rest"), &rest, |ui| {
                    ui.label(Id::new("detail"), &texts.detail, &look.muted, true);
                });
            }
        });
    });
}

/// A row with a 13-point icon and its text.
fn fact(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    id: Id,
    icon: Icon,
    text: &str,
    dim: bool,
) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(8.0, 0.0))
        .align(Align::Start, Align::Center);
    ui.container(id, &row, |ui| fact_inner(ui, look, marks, icon, text, dim));
}

fn fact_inner(ui: &mut Ui, look: &Look, marks: &mut Vec<Mark>, icon: Icon, text: &str, dim: bool) {
    icons::declare(ui, marks, Id::new("i"), icon, 13.0, slots::FAINT);
    ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
    let style = if dim {
        ink(&look.muted, slots::FAINT)
    } else {
        look.muted
    };
    ui.label_truncating(Id::new("t"), text, &style, Truncate::End);
}

/// The directory; a click copies it.
fn workspace(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    texts: &Texts,
    machine: &str,
    out: &mut Out,
) {
    let available = !texts.cwd.is_empty();
    let label = if available {
        "Copy the session directory"
    } else {
        "Session directory unavailable"
    };
    let _ = machine;
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(8.0, 0.0));
    ui.container(Id::new("workspace-row"), &outer, |ui| {
        let style = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .radius(6.0)
            .align(Align::Start, Align::Center);
        let text = if available {
            texts.workspace.as_str()
        } else {
            "Directory unavailable"
        };
        if available {
            let id = Id::new("workspace");
            let clicked = ui
                .clickable(id, Role::Button, label, &style, |ui, _| {
                    fact_inner(ui, look, marks, Icon::Folder, text, false);
                })
                .clicked();
            if clicked && let Some(order) = ui.last_click_order(ui.scoped(id)) {
                out.offer_copy(order, &texts.cwd);
            }
        } else {
            ui.group(Id::new("workspace"), Role::None, label, &style, |ui| {
                fact_inner(ui, look, marks, Icon::Folder, text, true);
            });
        }
    });
}

/// The settings, permissions, start, usage and the label routine's use:
/// secondary labels; the start time remains supplementary metadata.
fn notes(ui: &mut Ui, look: &Look, texts: &Texts, session_id: &str, out: &mut Out) {
    let note = |ui: &mut Ui, id: Id, text: &str| {
        let pad = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(8.0, 0.0));
        ui.container(id, &pad, |ui| {
            ui.label(Id::new("t"), text, &look.small, true);
        });
    };
    if !texts.settings.is_empty() {
        note(ui, Id::new("settings"), &texts.settings);
    }
    note(ui, Id::new("permissions"), &texts.permissions);
    let pad = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(8.0, 0.0));
    ui.container(Id::new("started"), &pad, |ui| {
        let dim = ink(&look.note, slot::TEXT_DIM);
        let chip = ui.clickable(
            Id::new("id"),
            Role::Button,
            "Copy full session ID",
            &Style::row(),
            |ui, _| {
                if !texts.started.is_empty() {
                    ui.label(Id::new("when"), &texts.started, &look.note, false);
                }
                ui.label(Id::new("l"), &texts.id, &dim, false);
            },
        );
        if chip.clicked()
            && let Some(order) = ui.last_click_order(chip.id())
        {
            out.offer_copy(order, session_id);
        }
        if chip.secondary_clicked() {
            out.session_menu = ui.input().pointer;
        }
    });
    if !texts.usage.is_empty() {
        note(ui, Id::new("usage"), &texts.usage);
    }
    for (at, line) in texts.companion.iter().enumerate() {
        note(ui, Id::new("companion").with(at as u64), line);
    }
}

fn session_menu(
    ui: &mut Ui,
    styles: &Styles,
    cx: &Context,
    shown: &PresentedTranscript,
    out: &mut Out,
) -> Option<TranscriptWitness> {
    type MenuState = Option<(Point, Option<TranscriptWitness>)>;
    let menu = Id::new("session-clipboard-menu");
    let state = Id::new("session-clipboard-anchor");
    let opening = out.session_menu.take();
    let prior = ui.state::<MenuState>(state).clone();
    // bind a new menu to the painted chip, not to the snapshot being declared
    let next = opening
        .map(|at| (at, shown.chip.clone().filter(|w| w.serial == cx.serial)))
        // a hidden view retains state; do not reopen an absent menu
        .or_else(|| prior.filter(|_| ui.rect(menu).is_some() && !ui.pressed_outside(menu)));
    ui.state::<MenuState>(state).clone_from(&next);
    let (at, witness) = next?;
    // an inactive split pane cannot grab keyboard focus for its menu
    let escape = ui.events().any(|event| {
        if !event.consumed()
            && matches!(&event.event, Event::Key(k) if k.state == KeyState::Down && k.key == ev_host::Key::Escape)
        {
            event.consume();
            true
        } else {
            false
        }
    });
    if escape {
        *ui.state::<MenuState>(state) = None;
        return None;
    }
    let size = ui.input().size;
    let width = (size.w - 2.0 * space::S8).clamp(1.0, 200.0);
    let height = 2.0 * Popup::MENU.padding + 2.0 * Popup::MENU.row;
    let at = Point::new(
        at.x.min((size.w - width - space::S8).max(0.0)),
        at.y.min((size.h - height - space::S8).max(0.0)),
    );
    let panel = Popup::MENU.panel().size(Sizing::Fixed(width), Sizing::FIT);
    let mut close = false;
    ui.floating(menu, Anchor::Point(at), &panel, |ui| {
        let id = Id::new("id");
        if popup::item(ui, styles, &Popup::MENU, id, Item::new("Copy Session ID"))
            && let Some(order) = ui.last_click_order(ui.scoped(id))
        {
            out.offer_copy(order, &cx.key.id);
            close = true;
        }
        if popup::item(
            ui,
            styles,
            &Popup::MENU,
            Id::new("open"),
            Item::new("Open Transcript"),
        ) {
            out.open_transcript = Some(
                shown
                    .menu
                    .clone()
                    .filter(|w| w.serial == cx.serial)
                    .ok_or("the displayed journal identity is unavailable"),
            );
            close = true;
        }
        if opening.is_some() {
            ui.focus(id);
        }
    });
    if close {
        *ui.state::<MenuState>(state) = None;
        ui.request_frame();
    }
    // the menu is still part of this declaration on the closing frame
    witness
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(text).expect("a time")
    }

    #[test]
    fn session_labels_follow_snapshot_changes() {
        let mut snap = SessionSnap::connecting("0123456789abcdef".into());
        let listed: Arc<str> = "".into();
        let mut texts = Texts::default();
        let now = at("2026-10-18T10:30:00Z");
        texts.update(&snap, &snap.id, &listed, &Known::default(), now);
        assert_eq!(texts.session_labels, "");
        Arc::make_mut(&mut snap.facts).session_labels = vec![ev_protocol::session_labels::Label {
            id: "one".into(),
            name: "Work".into(),
        }]
        .into();
        texts.update(&snap, &snap.id, &listed, &Known::default(), now);
        assert_eq!(texts.session_labels, "Work");
        Arc::make_mut(&mut snap.facts).session_labels = Arc::default();
        texts.update(&snap, &snap.id, &listed, &Known::default(), now);
        assert_eq!(texts.session_labels, "");
    }

    #[test]
    fn the_text_is_built_once_for_the_same_snapshot() {
        let mut snap = SessionSnap::connecting("0123456789abcdef".into());
        snap.status = ev_live::Status::Live;
        snap.totals.turns = 2;
        snap.totals.input_tokens = 36_900;
        snap.totals.output_tokens = 1800;
        snap.facts = Arc::new(ev_live::SessionFacts {
            permissions: "full-access".into(),
            created: Some(at("2026-10-18T10:00:00Z")),
            ..ev_live::SessionFacts::default()
        });
        let listed: Arc<str> = "/tmp/work".into();
        let mut texts = Texts::default();
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        assert_eq!(texts.word, "Idle");
        assert_eq!(texts.detail, "no turns yet");
        assert_eq!(texts.usage, "2 turns \u{b7} 36.9k in \u{b7} 1.8k out");
        assert_eq!(texts.permissions, "Permissions: full-access");
        assert_eq!(texts.id, "0123456789ab");
        assert_eq!(texts.cwd, "/tmp/work");
        // the same facts a minute later keep the same text: nothing is
        // formatted again while the clock stays in its unit
        let built = texts.detail.as_ptr();
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:31:00Z"),
        );
        assert_eq!(texts.detail.as_ptr(), built);
    }

    #[test]
    fn a_turn_in_progress_has_no_token_counts_yet() {
        let mut snap = SessionSnap::connecting("0123456789abcdef".into());
        snap.totals.turns = 1;
        let listed: Arc<str> = "/tmp/work".into();
        let mut texts = Texts::default();
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        assert_eq!(texts.usage, "1 turn");
        snap.totals.input_tokens = 500;
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        assert_eq!(texts.usage, "1 turn \u{b7} 500 in \u{b7} 0 out");
    }

    #[test]
    fn a_waiting_session_builds_nothing_again_as_the_seconds_pass() {
        let mut snap = SessionSnap::connecting("0123456789abcdef".into());
        snap.status = ev_live::Status::Live;
        snap.facts = Arc::new(ev_live::SessionFacts {
            can_stop: true,
            ..ev_live::SessionFacts::default()
        });
        snap.question = Some(Arc::new(ev_protocol::Question::default()));
        let listed: Arc<str> = "/tmp/work".into();
        let mut texts = Texts::default();
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        assert_eq!(texts.word, "Waiting for your answer");
        assert_eq!(
            tone_slots(texts.tone.expect("question tone")),
            (Some(slots::QUESTION), slots::QUESTION),
            "question dot and label"
        );
        let built = (texts.detail.as_ptr(), texts.key);
        for seconds in 1..=5 {
            let now = at("2026-10-18T10:30:00Z") + chrono::Duration::seconds(seconds);
            texts.update(&snap, &snap.id, &listed, &Known::default(), now);
            assert_eq!(
                (texts.detail.as_ptr(), texts.key),
                built,
                "the line was built again after {seconds}s"
            );
        }
        snap.question = None;
        snap.approval = Some(Arc::new(ev_protocol::Approval::default()));
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        assert_eq!(texts.word, "Waiting for your approval");
        assert_eq!(
            tone_slots(texts.tone.expect("approval tone")),
            (Some(slots::WAITING), slots::WAITING),
            "approval dot and label"
        );
        // while the turn runs, the line counts seconds and is built again
        snap.approval = None;
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        let running = texts.key;
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:01Z"),
        );
        assert_ne!(texts.key, running, "a running turn ticks");
    }

    #[test]
    fn the_directory_is_the_one_the_facts_carry() {
        let mut snap = SessionSnap::connecting("0123456789abcdef".into());
        snap.facts = Arc::new(ev_live::SessionFacts {
            cwd: "/work/facts".into(),
            ..ev_live::SessionFacts::default()
        });
        let listed: Arc<str> = "/work/listing".into();
        let mut texts = Texts::default();
        texts.update(
            &snap,
            &snap.id,
            &listed,
            &Known::default(),
            at("2026-10-18T10:30:00Z"),
        );
        assert_eq!(texts.cwd, "/work/facts", "the listing is the fallback");
    }

    #[test]
    fn tokens_take_the_fewest_characters() {
        assert_eq!(tokens(840), "840");
        assert_eq!(tokens(12_500), "12.5k");
        assert_eq!(tokens(36_900), "36.9k");
        assert_eq!(tokens(2_000_000), "2.0M");
    }

    #[test]
    fn a_cost_is_absent_when_unreported() {
        assert_eq!(cost(0.0), None);
        assert_eq!(cost(f64::NAN), None);
        assert_eq!(cost(0.00001).as_deref(), Some("<$0.0001"));
        assert_eq!(cost(0.0042).as_deref(), Some("$0.0042"));
        assert_eq!(cost(1.27).as_deref(), Some("$1.27"));
    }

    #[test]
    fn home_is_written_as_a_tilde_at_a_directory_boundary() {
        assert_eq!(tilde_in("/Users/a/work", "/Users/a"), "~/work");
        assert_eq!(tilde_in("/Users/a", "/Users/a/"), "~");
        assert_eq!(tilde_in("/Users/ab/work", "/Users/a"), "/Users/ab/work");
        assert_eq!(tilde_in("/x", ""), "/x");
    }
}
