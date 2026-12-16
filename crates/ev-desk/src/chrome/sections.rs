//! The collapsible sections of the Details tab, below the session's
//! facts: Goal, Summary, Plan, Instructions, Memory, Activity, Linked
//! sessions, Tools, Files and Skills, in the old inspector's order and
//! with its defaults (Linked sessions, Tools, Files and Skills start
//! folded). The fold state lives in memory, per session, as the old one.
//!
//! Each section's text is formatted when the `Arc`s it reads change
//! (`facts`, `summary`, `plan`) and kept in [`Rows`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ev_draw::color::Paint;
use ev_host::Waker;
use ev_live::summary::{Activity, Touch};
use ev_live::{Hub, SessionKey, SessionSnap};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui, slot};
use rustc_hash::{FxHashMap, FxHashSet};

use super::controls::{Button, Kind, button_styled};
use super::details::{Editor, Field, GoalAct, GoalWitness, Look, Out, edit_box, tilde};
use crate::icons::{self, Icon, Mark};
use crate::theme::ink;
use crate::theme::{Styles, height, icon, radius, slots, space};

/// The sections that start folded.
pub const FOLDED: [&str; 4] = ["Linked sessions", "Tools", "Files", "Skills"];

/// The skills one group lists before it counts the rest.
const SKILLS_SHOWN: usize = 50;

/// The calls of a tool listed when it opens, and how many more each
/// "Show more" lists.
const CALLS_SHOWN: usize = 40;
const CALLS_MORE: usize = 400;

/// The fold state of the sections.
pub struct State {
    pub closed: FxHashSet<&'static str>,
    /// A refresh of the label runs.
    pub refreshing: bool,
    /// How the last change of the goal stands.
    pub goal: GoalChange,
    /// The tools whose calls are listed, with how many.
    calls: FxHashMap<Arc<str>, usize>,
    /// The watch of the session's call index, held while a tool is open.
    watch: Option<ev_live::CallsWatch>,
    /// The row of the feed a call's click asked to show.
    jump: Option<u64>,
    /// Changes of what the calls list shows or asks, for the rows and for
    /// a frame to follow a click or an answer.
    moves: u64,
    /// The lines of the calls listed, each read once from its row.
    hints: FxHashMap<u64, Hint>,
    ask: Ask,
    rows: Rows,
}

impl State {
    /// Opens the section titled `title`.
    pub fn unfold(&mut self, title: &str) {
        // `calls:NAME` lists the calls of the tool NAME: a screenshot's pose
        if let Some(tool) = title.strip_prefix("calls:") {
            self.calls.insert(tool.into(), CALLS_SHOWN);
            self.moves += 1;
        }
        self.closed.retain(|t| *t != title);
    }

    /// What a click on the calls changed, counted.
    pub(super) fn moves(&self) -> u64 {
        self.moves
            + u64::from(self.jump.is_some())
            + u64::from(self.rows.titles_stale)
            + u64::from(self.ask.dirty)
    }

    pub(super) fn answers_waiting(&self) -> bool {
        self.ask.shelf.ready.load(Ordering::Acquire)
    }

    /// Watches the session's call index while the tab is `up` and a tool
    /// is open (the calls list is what reads it), and leaves it when
    /// either stops. The hub builds the index on its side; the list shows
    /// nothing for a tool until a summary that holds the calls arrives.
    pub(super) fn watch_calls(&mut self, hub: &Hub, key: &SessionKey, up: bool) {
        if up && !self.calls.is_empty() {
            if self.watch.is_none() {
                self.watch = hub.watch_calls(key);
            }
        } else {
            self.watch = None;
        }
    }

    /// Leaves the call index. An answer that came while the list was not
    /// shown is dropped, so that it does not ask for frames; the next ask
    /// reads the rows again.
    pub(super) fn leave_calls(&mut self) {
        self.watch = None;
        if self.ask.shelf.take().is_some() {
            self.ask.sent = None;
            self.ask.dirty = true;
        }
    }

    /// Whether the call index is watched.
    pub(super) fn watches_calls(&self) -> bool {
        self.watch.is_some()
    }

    /// Takes the answer of the data plane to the rows of the calls
    /// listed, reads each line from its row, and asks again when what was
    /// listed or the session moved since the last ask. One ask is out at
    /// a time, so the answer is always the one for the list that was
    /// asked: a list that changed meanwhile leaves the panel dirty, and
    /// the next ask is for the new one.
    pub(super) fn poll_calls(&mut self, hub: &Hub, key: &SessionKey, waker: &Waker) {
        self.take_answer();
        let Some(at) = self.next_ask() else {
            return;
        };
        let (mailbox, waker) = (Arc::clone(&self.ask.shelf), waker.clone());
        hub.call_rows(key, at, move |answer| mailbox.put(answer.ok(), &waker));
    }

    /// Reads the lines of the answer that came back, for the list it was
    /// asked for, and frees the ask.
    fn take_answer(&mut self) {
        let Some(answer) = self.ask.shelf.take() else {
            return;
        };
        if let Some(asked) = self.ask.sent.take()
            && let Some(rows) = answer
        {
            self.read_hints(&asked, rows);
        }
    }

    /// The calls to ask the rows of, when one is due and none is out; the
    /// ask is then out.
    fn next_ask(&mut self) -> Option<Vec<ev_live::summary::CallAt>> {
        if self.ask.sent.is_some() || !self.ask.dirty || self.rows.wanted.is_empty() {
            return None;
        }
        self.ask.dirty = false;
        let wanted = self.rows.wanted.clone();
        let at = wanted.iter().map(|w| w.at).collect();
        self.ask.sent = Some(wanted);
        Some(at)
    }

    /// Formats the line of each row once: a row whose revision the cache
    /// holds is not read again.
    fn read_hints(&mut self, asked: &[Wanted], rows: Vec<Option<ev_live::Row>>) {
        let mut changed = false;
        for (call, row) in asked.iter().zip(rows) {
            let Some(row) = row else { continue };
            let ev_live::RowBody::Tool(line) = &*row.body else {
                continue;
            };
            if self
                .hints
                .get(&call.at.row.0)
                .is_some_and(|h| h.rev == row.rev)
            {
                continue;
            }
            let text = ev_live::row::scoped_hint(
                &call.tool,
                &line.hint,
                call.own.as_deref(),
                call.scope.as_deref(),
            );
            let text: Arc<str> = text.as_ref().into();
            self.hints
                .insert(call.at.row.0, Hint { rev: row.rev, text });
            changed = true;
        }
        self.moves += u64::from(changed);
    }

    pub(super) fn take_jump(&mut self) -> Option<u64> {
        self.jump.take()
    }

    /// Whether a linked session's title may be read from the directory
    /// now, and is not.
    pub(super) fn titles_stale(&self) -> bool {
        self.rows.titles_stale
    }

    /// Reads the titles of the linked sessions from the directory, each
    /// by a lookup, as the old panel did from the viewer's titles. A
    /// session the directory does not list, or lists without a title,
    /// shows the first 12 characters of its id.
    pub(super) fn retitle(&mut self, dir: &ev_live::DirectorySnap) {
        for child in &mut self.rows.children {
            let title = dir
                .session(&child.key)
                .map(|s| Arc::clone(&s.title))
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| child.key.id.chars().take(12).collect::<String>().into());
            if child.title != title {
                child.title = title;
            }
        }
        self.rows.titles_stale = false;
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            closed: FOLDED.into_iter().collect(),
            refreshing: false,
            goal: GoalChange::default(),
            calls: FxHashMap::default(),
            watch: None,
            jump: None,
            moves: 0,
            hints: FxHashMap::default(),
            ask: Ask::default(),
            rows: Rows::default(),
        }
    }
}

struct FileRow {
    dir: String,
    name: String,
    touch: Touch,
}

struct SkillRow {
    name: String,
    description: String,
    path: String,
}

struct SkillGroup {
    label: &'static str,
    count: String,
    rows: Vec<SkillRow>,
    more: String,
}

/// The line of a call as its row gave it, and the row's revision.
struct Hint {
    rev: u32,
    text: Arc<str>,
}

/// A listed call, with what the panel's line needs of the summary.
#[derive(Clone)]
struct Wanted {
    at: ev_live::summary::CallAt,
    tool: Arc<str>,
    own: Option<Arc<str>>,
    scope: Option<Arc<str>>,
}

/// Where the rows of the listed calls stand: whether to ask for them, the
/// ask that is out, and where the answers are left.
#[derive(Default)]
struct Ask {
    /// The calls listed changed, or the session did since the last ask.
    dirty: bool,
    /// The last session snapshot `dirty` was judged on.
    seq: u64,
    /// The calls of the ask that is out: the panel asks again only when
    /// it has come back.
    sent: Option<Vec<Wanted>>,
    shelf: Arc<Shelf>,
}

/// The rows of the calls asked, or `None` when the data plane refused.
type Answer = Option<Vec<Option<ev_live::Row>>>;

/// Where the answer of the one ask that is out is left, from a runtime
/// thread.
#[derive(Default)]
struct Shelf {
    ready: AtomicBool,
    answer: Mutex<Option<Answer>>,
}

impl Shelf {
    fn put(&self, answer: Answer, waker: &Waker) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        self.ready.store(true, Ordering::Release);
        waker.wake();
    }

    fn take(&self) -> Option<Answer> {
        if !self.ready.swap(false, Ordering::Acquire) {
            return None;
        }
        self.answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

struct ChildRow {
    title: Arc<str>,
    detail: String,
    key: SessionKey,
}

/// A tool with how often it ran and, once opened, its calls.
struct ToolRow {
    name: Arc<str>,
    label: String,
    count: String,
    /// The calls are listed.
    open: bool,
    calls: Vec<CallRow>,
    /// "Show more" and how many it lists, or empty.
    more: String,
}

struct CallRow {
    hint: Arc<str>,
    time: String,
    failed: bool,
    /// The call's row in the feed.
    row: u64,
}

/// Whether two optional shared values are the same allocation.
fn same<T: ?Sized>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// The formatted text of the sections.
#[derive(Default)]
struct Rows {
    /// What the parts below were built from. They are kept so that an
    /// address names one allocation and each part can ask whether its own
    /// source changed: a streaming session replaces its facts and its
    /// summary every turn, and most of what they hold does not change.
    facts: Option<Arc<ev_live::SessionFacts>>,
    summary: Option<Arc<ev_live::summary::SessionSummary>>,
    plan: Option<Arc<ev_protocol::Plan>>,
    /// The directory the files were written relative to, and what the
    /// calls list showed, when the rows were built.
    cwd: usize,
    calls: u64,
    goal_usage: String,
    next: String,
    plan_progress: String,
    instructions: String,
    percent: String,
    tools_count: String,
    tools: Vec<ToolRow>,
    /// The calls the tools list, to read their rows.
    wanted: Vec<Wanted>,
    files_count: String,
    files: Vec<FileRow>,
    children_count: String,
    children: Vec<ChildRow>,
    /// The linked sessions' titles are to be read again.
    titles_stale: bool,
    skills_count: String,
    skills: Vec<SkillGroup>,
}

/// `12s`, `0.4s`, `8m 48s`: a duration in the fewest characters.
pub fn duration(ms: i64) -> String {
    let ms = ms.max(0);
    match ms {
        ..10_000 => format!("{}.{}s", ms / 1000, ms % 1000 / 100),
        10_000..60_000 => format!("{}s", ms / 1000),
        _ => format!("{}m {}s", ms / 60_000, ms % 60_000 / 1000),
    }
}

/// A path as the panel labels it: relative to the session's directory
/// (`./x`), or written from `~`.
pub fn workspace_path(path: &str, cwd: &str) -> String {
    if !cwd.starts_with('/') || path.is_empty() {
        return tilde(path);
    }
    if !path.starts_with('/') {
        let kept =
            matches!(path, "." | "..") || ["./", "../", "~/"].iter().any(|p| path.starts_with(p));
        return if kept {
            path.to_string()
        } else {
            format!("./{path}")
        };
    }
    match path.strip_prefix(cwd.trim_end_matches('/')) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => match rest.trim_matches('/') {
            "" => ".".to_string(),
            rest => format!("./{rest}"),
        },
        _ => tilde(path),
    }
}

/// The share of `part` in `total`, in whole percent.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)] // a percentage
fn percent(part: i64, total: i64) -> u32 {
    (part as f32 / total.max(1) as f32 * 100.0).round() as u32
}

/// The label of a goal's standing and its ink.
pub fn stand(status: &str, _running: bool) -> (&'static str, u8, bool, bool) {
    // (word, ink, active, paused)
    match status {
        ev_protocol::GOAL_WORKING => ("Working", slot::TEXT_DIM, true, false),
        ev_protocol::GOAL_COMPLETED => ("Complete", slots::RUNNING, false, false),
        ev_protocol::GOAL_BLOCKED => ("Blocked", slots::WAITING, false, true),
        // whether a spent budget resumes depends on its cap: see `resumable`
        ev_protocol::GOAL_BUDGET_LIMITED => ("Budget reached", slots::WAITING, false, false),
        ev_protocol::GOAL_VERIFIED => ("Verified", slots::RUNNING, false, false),
        ev_protocol::GOAL_PAUSED => ("Paused", slots::WAITING, false, true),
        _ => ("Cleared", slot::TEXT_DIM, false, false),
    }
}

/// Whether a goal that stopped at its token budget can resume: its cap
/// was raised above what it used, or removed (`goal.edit`, from another
/// client or the API). The server decides; this only offers Resume when
/// it would accept it.
pub fn resumable(goal: &ev_protocol::Goal) -> bool {
    goal.token_budget.is_none_or(|cap| cap > goal.tokens_used)
}

impl Rows {
    #[allow(clippy::too_many_lines)] // one part after another
    /// Builds the rows again for the parts whose source changed. Returns
    /// whether any did.
    fn update(
        &mut self,
        snap: &SessionSnap,
        (cwd, cwd_key, machine): (&str, usize, &Arc<str>),
        calls: (&FxHashMap<Arc<str>, usize>, u64, &FxHashMap<u64, Hint>),
    ) -> bool {
        let old_facts = self.facts.replace(Arc::clone(&snap.facts));
        let old_summary = self.summary.replace(Arc::clone(&snap.summary));
        let old_plan = std::mem::replace(&mut self.plan, snap.plan.clone());
        let first = old_facts.is_none();
        let (facts, summary) = (&*snap.facts, &*snap.summary);
        let facts_part = |part: fn(&ev_live::SessionFacts, &ev_live::SessionFacts) -> bool| {
            old_facts.as_deref().is_none_or(|old| part(old, facts))
        };
        let summary_part =
            |part: fn(
                &ev_live::summary::SessionSummary,
                &ev_live::summary::SessionSummary,
            ) -> bool| { old_summary.as_deref().is_none_or(|old| part(old, summary)) };
        let mut any = false;

        if facts_part(|o, n| !same(o.goal.as_ref(), n.goal.as_ref())) {
            any = true;
            self.goal_usage = facts.goal.as_ref().map_or_else(String::new, |goal| {
                goal.token_budget.map_or_else(
                    || "No token limit".into(),
                    |cap| format!("{} of {cap} tokens used", goal.tokens_used),
                )
            });
        }
        if facts_part(|o, n| !same(o.label.as_ref(), n.label.as_ref())) {
            any = true;
            self.next = facts
                .label
                .as_ref()
                .filter(|l| !l.next.is_empty())
                .map(|l| format!("Next: {}", l.next))
                .unwrap_or_default();
        }
        if first || !same(old_plan.as_ref(), self.plan.as_ref()) {
            any = true;
            self.plan_progress = snap
                .plan
                .as_ref()
                .map(|p| format!("{}/{}", p.done(), p.steps.len()))
                .unwrap_or_default();
        }
        if facts_part(|o, n| o.instruction_sources != n.instruction_sources) {
            any = true;
            self.instructions = count(facts.instruction_sources as usize);
        }
        if summary_part(|o, n| o.bar.model_ms != n.bar.model_ms || o.bar.tools_ms != n.bar.tools_ms)
        {
            any = true;
            let bar = &summary.bar;
            let total = bar.model_ms + bar.tools_ms;
            self.percent = format!(
                "Model {}% \u{b7} tools {}% \u{b7} {}",
                percent(bar.model_ms, total),
                percent(bar.tools_ms, total),
                duration(total)
            );
        }
        if self.calls != calls.1
            || summary_part(|o, n| {
                !Arc::ptr_eq(&o.tools, &n.tools)
                    || !Arc::ptr_eq(&o.calls, &n.calls)
                    || o.calls_watched != n.calls_watched
            })
        {
            any = true;
            self.tools_count = count(summary.tools.len());
            self.wanted.clear();
            let wanted = &mut self.wanted;
            self.tools = summary
                .tools
                .iter()
                .map(|(name, n)| {
                    let shown = calls.0.get(name).copied();
                    tool_row(summary, (name, *n), shown, (calls.2, &mut *wanted))
                })
                .collect();
        }
        if self.cwd != cwd_key || summary_part(|o, n| !Arc::ptr_eq(&o.files, &n.files)) {
            any = true;
            self.files_count = count(summary.files.len());
            self.files = summary
                .files
                .iter()
                .map(|(path, touch)| {
                    let path = workspace_path(path, cwd);
                    let (dir, name) = match path.rsplit_once('/') {
                        Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                        None => (String::new(), path.clone()),
                    };
                    FileRow {
                        dir,
                        name,
                        touch: *touch,
                    }
                })
                .collect();
        }
        if summary_part(|o, n| !Arc::ptr_eq(&o.children, &n.children)) {
            any = true;
            self.children_count = count(summary.children.len());
            self.children = link_rows(summary, machine, std::mem::take(&mut self.children));
            self.titles_stale = !self.children.is_empty();
        }
        if facts_part(|o, n| !Arc::ptr_eq(&o.skills, &n.skills)) {
            any = true;
            let catalog = &facts.skills;
            self.skills_count = count(catalog.skills.len());
            self.skills = skill_groups(&catalog.root, &catalog.skills);
        }
        self.cwd = cwd_key;
        self.calls = calls.1;
        any
    }
}

/// The rows of the linked sessions. The titles read from the directory
/// carry over from `previous`; a new link waits for the next read.
fn link_rows(
    summary: &ev_live::summary::SessionSummary,
    machine: &Arc<str>,
    previous: Vec<ChildRow>,
) -> Vec<ChildRow> {
    let known: FxHashMap<SessionKey, Arc<str>> =
        previous.into_iter().map(|c| (c.key, c.title)).collect();
    summary
        .children
        .iter()
        .map(|c| {
            let key = c.key(machine);
            ChildRow {
                title: known
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| c.id.chars().take(12).collect::<String>().into()),
                detail: if key.machine == *machine {
                    c.status.to_string()
                } else {
                    format!("{} \u{b7} {}", key.machine, c.status)
                },
                key,
            }
        })
        .collect()
}

/// A tool's row, with the first `shown` of its calls when it is open.
/// A call's line is the one its row gave (`hints`), the tool's label until
/// the row has answered; the calls listed are added to `wanted`.
fn tool_row(
    summary: &ev_live::summary::SessionSummary,
    (name, n): (&Arc<str>, u32),
    shown: Option<usize>,
    (hints, wanted): (&FxHashMap<u64, Hint>, &mut Vec<Wanted>),
) -> ToolRow {
    let all = summary.calls_of(name);
    let listed = shown.map_or(0, |shown| all.map_or(0, |all| shown.min(all.len())));
    let label = ev_live::row::tool_label(name);
    let fallback: Arc<str> = label.as_str().into();
    let calls: Vec<CallRow> = all
        .into_iter()
        .flat_map(|all| all.iter_from(0).take(listed))
        .map(|call| {
            wanted.push(Wanted {
                at: call.at(),
                tool: Arc::clone(name),
                own: call.own.clone(),
                scope: call.scope.clone(),
            });
            CallRow {
                hint: hints
                    .get(&call.row.0)
                    .map_or_else(|| Arc::clone(&fallback), |h| Arc::clone(&h.text)),
                time: crate::zone::local(call.time, "%H:%M"),
                failed: call.failed,
                row: call.row.0,
            }
        })
        .collect();
    let rest = all.map_or(0, ev_live::summary::ToolCalls::len) - calls.len();
    ToolRow {
        name: Arc::clone(name),
        label,
        count: n.to_string(),
        open: shown.is_some(),
        more: if rest > 0 && shown.is_some() {
            format!("Show {} more", rest.min(CALLS_MORE))
        } else {
            String::new()
        },
        calls,
    }
}

/// A count as text; nothing for zero.
fn count(n: usize) -> String {
    if n == 0 { String::new() } else { n.to_string() }
}

/// The catalog as the old inspector groups it: the project's skills
/// (under the root), then the global ones.
fn skill_groups(root: &str, skills: &[ev_protocol::Skill]) -> Vec<SkillGroup> {
    let root = root.trim_end_matches('/');
    let under =
        |s: &&ev_protocol::Skill| !root.is_empty() && s.path.starts_with(&format!("{root}/"));
    let project: Vec<_> = skills.iter().filter(under).collect();
    let global: Vec<_> = skills.iter().filter(|s| !under(s)).collect();
    [("Project", project), ("Global", global)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(label, rows)| SkillGroup {
            label,
            count: rows.len().to_string(),
            more: rows
                .len()
                .checked_sub(SKILLS_SHOWN)
                .filter(|n| *n > 0)
                .map(|n| format!("{n} more"))
                .unwrap_or_default(),
            rows: rows
                .iter()
                .take(SKILLS_SHOWN)
                .map(|s| SkillRow {
                    name: s.name.clone(),
                    description: s.description.clone(),
                    path: s.path.clone(),
                })
                .collect(),
        })
        .collect()
}

/// Declares the sections of the tab.
#[allow(clippy::too_many_arguments)] // the pieces of one frame
#[allow(clippy::too_many_lines)] // one frame's sections, in order
pub(super) fn show(
    ui: &mut Ui,
    (styles, look): (&Styles, &Look),
    marks: &mut Vec<Mark>,
    state: &mut State,
    (edit, panel): (&mut Editor, &mut super::memory::Panel),
    snap: &SessionSnap,
    shown_goal: Option<&GoalWitness>,
    place: (&str, usize, &Arc<str>),
    out: &mut Out,
) {
    let rebuilt = state
        .rows
        .update(snap, place, (&state.calls, state.moves, &state.hints));
    // the rows of the calls listed are read again when the list or the
    // session changed; a frame follows (the tab's shape), which asks
    if !state.rows.wanted.is_empty() && (rebuilt || state.ask.seq != snap.seq) {
        state.ask.dirty = true;
    }
    state.ask.seq = snap.seq;
    let State {
        closed,
        rows,
        refreshing,
        goal: change,
        ..
    } = state;
    let mut refresh = Refresh {
        pending: *refreshing,
        clicked: false,
    };
    let facts = &*snap.facts;
    let explicit = facts
        .goal
        .as_ref()
        .filter(|g| g.status != ev_protocol::GOAL_CLEARED && !g.objective.trim().is_empty());
    if explicit.is_none()
        && snap.description().is_none()
        && !edit.is(Field::Description)
        && !edit.is(Field::Goal)
    {
        // nothing to say: one faint line, with the way to say it
        empty_line(ui, look, "No goal", "Set a goal", || {
            edit.start(Field::Description, "");
        });
    } else {
        section(ui, look, marks, closed, "Goal", "", |ui, _| {
            goal(
                ui, look, rows, edit, snap, shown_goal, explicit, change, out,
            );
        });
    }
    if let Some(label) = facts
        .label
        .as_ref()
        .filter(|l| !l.summary.is_empty() || !l.next.is_empty())
    {
        section_with(
            ui,
            look,
            marks,
            closed,
            ("Summary", ""),
            Some(&mut refresh),
            |ui, _| {
                if !label.summary.is_empty() {
                    ui.label(Id::new("summary"), &label.summary, &look.text, true);
                }
                if !rows.next.is_empty() {
                    ui.label(Id::new("next"), &rows.next, &look.small, true);
                }
                let fresh = label.through > 0 && facts.source_seq > label.through;
                let text = if fresh {
                    "Auto-generated \u{b7} New activity since summary"
                } else {
                    "Auto-generated"
                };
                ui.label(
                    Id::new("origin"),
                    text,
                    if fresh { &look.small } else { &look.note },
                    true,
                );
            },
        );
    }
    if let Some(plan) = &snap.plan {
        section_with(
            ui,
            look,
            marks,
            closed,
            ("Plan", ""),
            Some(&mut refresh),
            |ui, marks| plan_body(ui, look, marks, rows, plan),
        );
    }
    out.refresh |= refresh.clicked;
    section(
        ui,
        look,
        marks,
        closed,
        "Instructions",
        &rows.instructions,
        |ui, _| {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(24.0))
                .radius(6.0)
                .align(Align::Start, Align::Center);
            let text = "Inspect loaded context and prompt";
            ui.container(
                Id::new("inspect-row"),
                &Style::row().size(Sizing::GROW, Sizing::FIT),
                |ui| {
                    if ui
                        .clickable(Id::new("inspect"), Role::Button, text, &row, |ui, _| {
                            ui.label(Id::new("l"), text, &look.muted, false);
                        })
                        .clicked()
                    {
                        out.instructions = true;
                    }
                },
            );
        },
    );
    let met = memory(ui, (styles, look), marks, closed, panel, out);
    let State {
        closed,
        rows,
        calls,
        jump,
        moves,
        ..
    } = state;
    // "in this session" jumps as a call's click does
    if let Some(row) = met.and_then(|id| met_at(&snap.facts, &id)) {
        *jump = Some(row);
        *moves += 1;
    }
    let calls = CallsState {
        shown: calls,
        jump,
        moves,
    };
    later(ui, look, marks, closed, rows, (snap, calls), out);
}

/// What the tools' calls change in the tab's state.
struct CallsState<'a> {
    shown: &'a mut FxHashMap<Arc<str>, usize>,
    jump: &'a mut Option<u64>,
    moves: &'a mut u64,
}

/// The sections after Memory: Activity, Linked sessions, Tools, Files
/// and Skills.
fn later(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    closed: &mut FxHashSet<&'static str>,
    rows: &Rows,
    (snap, mut calls): (&SessionSnap, CallsState),
    out: &mut Out,
) {
    if !snap.summary.bar.segments.is_empty() {
        section(ui, look, marks, closed, "Activity", "", |ui, _| {
            activity(ui, look, snap, rows);
        });
    }
    if !rows.children.is_empty() {
        section(
            ui,
            look,
            marks,
            closed,
            "Linked sessions",
            &rows.children_count,
            |ui, marks| children(ui, look, marks, rows, out),
        );
    }
    if !rows.tools.is_empty() {
        section(
            ui,
            look,
            marks,
            closed,
            "Tools",
            &rows.tools_count,
            |ui, marks| tools(ui, look, marks, rows, &mut calls),
        );
    }
    if !rows.files.is_empty() {
        section(
            ui,
            look,
            marks,
            closed,
            "Files",
            &rows.files_count,
            |ui, _| files(ui, look, rows),
        );
    }
    if !rows.skills.is_empty() {
        section(
            ui,
            look,
            marks,
            closed,
            "Skills",
            &rows.skills_count,
            |ui, _| skills(ui, look, rows, out),
        );
    }
}

/// The refresh control of a section's header: whether a refresh runs,
/// and whether it was chosen.
pub struct Refresh {
    pending: bool,
    clicked: bool,
}

/// A section: its header, and its body while it is open.
fn section(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    closed: &mut FxHashSet<&'static str>,
    title: &'static str,
    count: &str,
    body: impl FnOnce(&mut Ui, &mut Vec<Mark>),
) {
    section_with(ui, look, marks, closed, (title, count), None, body);
}

/// A section whose body sits on the section's box rather than on its
/// text edge: its rows carry the 8 points of padding themselves, so that
/// their hover fill hangs out of the text as the header's does.
fn section_flush(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    closed: &mut FxHashSet<&'static str>,
    (title, count): (&'static str, &str),
    body: impl FnOnce(&mut Ui, &mut Vec<Mark>),
) {
    section_inset(ui, look, marks, closed, (title, count), (None, 0.0), body);
}

/// A section with the refresh control Summary and Plan have: it shows
/// while the pointer is over the header or a refresh runs.
fn section_with(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    closed: &mut FxHashSet<&'static str>,
    (title, count): (&'static str, &str),
    refresh: Option<&mut Refresh>,
    body: impl FnOnce(&mut Ui, &mut Vec<Mark>),
) {
    section_inset(
        ui,
        look,
        marks,
        closed,
        (title, count),
        (refresh, 8.0),
        body,
    );
}

/// A section with its body `inset` from the sides.
fn section_inset(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    closed: &mut FxHashSet<&'static str>,
    (title, count): (&'static str, &str),
    (mut refresh, inset): (Option<&mut Refresh>, f32),
    body: impl FnOnce(&mut Ui, &mut Vec<Mark>),
) {
    let open = !closed.contains(title);
    let column = Style::column().size(Sizing::GROW, Sizing::FIT);
    let mut toggled = false;
    ui.container(Id::new(title), &column, |ui| {
        let header = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(24.0))
            // the old title sits half a point lower in its 24: measured
            // against its captures, one device pixel at 2x
            .padding(Edges {
                left: 8.0,
                right: 8.0,
                top: 1.0,
                bottom: 0.0,
            })
            .radius(6.0)
            .align(Align::Start, Align::Center);
        toggled = ui
            .clickable(Id::new("header"), Role::Button, title, &header, |ui, r| {
                let head = ink(&look.head, slot::TEXT_DIM);
                ui.label(Id::new("title"), title, &head, false);
                if !count.is_empty() {
                    ui.spacer(Sizing::Fixed(6.0), Sizing::Fixed(1.0));
                    ui.label(Id::new("count"), count, &look.small, false);
                }
                ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                if let Some(refresh) = refresh.as_mut()
                    && (r.hovered || refresh.pending)
                {
                    refresh_button(ui, marks, refresh);
                }
                let chevron = if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                icons::declare(ui, marks, Id::new("chevron"), chevron, 12.0, slots::FAINT);
            })
            .clicked();
        if open {
            let inset = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges {
                    left: inset,
                    right: inset,
                    top: 6.0,
                    bottom: 0.0,
                })
                .gap(6.0);
            ui.container(Id::new("body"), &inset, |ui| body(ui, marks));
        }
    });
    if toggled {
        if open {
            closed.insert(title);
        } else {
            closed.remove(title);
        }
    }
}

/// The refresh control: a 20-point button with the cycle icon, faint
/// while a refresh runs.
fn refresh_button(ui: &mut Ui, marks: &mut Vec<Mark>, refresh: &mut Refresh) {
    let style = Style::row()
        .size(Sizing::Fixed(20.0), Sizing::Fixed(20.0))
        .radius(5.0)
        .align(Align::Center, Align::Center);
    let label = "Refresh the AI title and summary";
    let ink = if refresh.pending {
        slots::FAINT
    } else {
        slot::TEXT_DIM
    };
    let clicked = ui
        .clickable(Id::new("refresh"), Role::Button, label, &style, |ui, _| {
            icons::declare(ui, marks, Id::new("i"), Icon::RefreshCw, 12.0, ink);
        })
        .clicked();
    if clicked && !refresh.pending {
        refresh.clicked = true;
    }
}

/// What the session is for, when it has no goal: its description, or
/// "Set a goal", which opens the description's editor.
#[allow(clippy::single_match_else)] // two looks of one row
fn purpose(ui: &mut Ui, look: &Look, edit: &mut Editor, snap: &SessionSnap, out: &mut Out) {
    match snap.description() {
        Some(text) => {
            let style = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(0.0, 2.0))
                .radius(6.0)
                .cursor(ev_host::Cursor::IBeam);
            ui.container(
                Id::new("desc-row"),
                &Style::row().size(Sizing::GROW, Sizing::FIT),
                |ui| {
                    if ui
                        .clickable(Id::new("desc"), Role::Button, text.text, &style, |ui, _| {
                            ui.label(Id::new("t"), text.text, &look.text, true);
                        })
                        .clicked()
                    {
                        edit.start(Field::Description, text.text);
                    }
                },
            );
            ui.container(
                Id::new("origin-row"),
                &Style::row().size(Sizing::GROW, Sizing::FIT),
                |ui| {
                    super::details::origin(
                        ui,
                        look,
                        text.edited,
                        "Auto-generated",
                        Field::Description,
                        0.0,
                        out,
                    );
                },
            );
        }
        None => {
            let style = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(0.0, 2.0))
                .radius(6.0);
            let instruction = look.muted;
            ui.container(
                Id::new("set-row"),
                &Style::row().size(Sizing::GROW, Sizing::FIT),
                |ui| {
                    if ui
                        .clickable(
                            Id::new("set"),
                            Role::Button,
                            "Set a goal",
                            &style,
                            |ui, _| {
                                ui.label(Id::new("l"), "Set a goal", &instruction, false);
                            },
                        )
                        .clicked()
                    {
                        edit.start(Field::Description, "");
                    }
                },
            );
        }
    }
}

/// How a change of the goal (pause, resume, clear) stands.
#[derive(Default)]
pub struct GoalChange {
    /// It was sent and has not come back: the buttons are off. The goal
    /// itself changes when its event arrives.
    pub busy: bool,
    /// Why it failed, or that its result is unknown.
    pub error: Option<String>,
}

/// The goal, or what the session is for.
#[allow(clippy::too_many_arguments)] // the pieces of one frame
fn goal(
    ui: &mut Ui,
    look: &Look,
    rows: &Rows,
    edit: &mut Editor,
    snap: &SessionSnap,
    shown: Option<&GoalWitness>,
    explicit: Option<&Arc<ev_protocol::Goal>>,
    change: &GoalChange,
    out: &mut Out,
) {
    if edit.is(Field::Goal) {
        edit_box(ui, look, edit, "What should the session reach?", None, out);
        return;
    }
    let Some(goal) = explicit else {
        if edit.is(Field::Description) {
            edit_box(ui, look, edit, "What is this session for?", None, out);
            return;
        }
        purpose(ui, look, edit, snap, out);
        return;
    };
    let target = shown
        .filter(|old| {
            old.binding.observed(snap)
                && old.binding.incarnation().is_some()
                && old.running == snap.running
                && old.goal.id == goal.id
                && old.goal.objective == goal.objective
                && old.goal.status == goal.status
                && resumable(&old.goal) == resumable(goal)
        })
        .ok_or("The goal changed. Review it before acting.");
    let (word, paint, active, mut paused) = stand(&goal.status, snap.running);
    // a spent budget whose cap was raised or removed resumes like a pause;
    // while it is still spent, the goal says how to go on
    let spent = goal.status == ev_protocol::GOAL_BUDGET_LIMITED;
    if spent {
        paused = resumable(goal);
    }
    let status = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("status"), &status, |ui| {
        ui.label(Id::new("word"), word, &ink(&look.medium, paint), false);
        ui.label(
            Id::new("token-budget"),
            &rows.goal_usage,
            &look.small,
            false,
        );
    });
    let controls = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(4.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("controls"), &controls, |ui| {
        if active || paused {
            let (label, act) = if paused {
                ("Resume", GoalAct::Resume)
            } else {
                ("Pause", GoalAct::Pause)
            };
            if action(ui, look, "act", label, !change.busy, true) {
                out.goal = Some(target.map(|shown| (act, shown.clone())));
            }
            if action(ui, look, "edit", "Edit", !change.busy, false) {
                match target {
                    Ok(shown) => {
                        edit.start(Field::Goal, &goal.objective).goal_base = Some(shown.clone());
                    }
                    Err(message) => out.goal = Some(Err(message)),
                }
            }
        }
        if action(
            ui,
            look,
            "clear",
            "Clear",
            !change.busy,
            !(active || paused),
        ) {
            out.goal = Some(target.map(|shown| (GoalAct::Clear, shown.clone())));
        }
    });
    if spent && !paused {
        ui.label(
            Id::new("goal-spent"),
            "Raise or remove its token budget to resume it.",
            &look.note,
            true,
        );
    }
    if let Some(error) = &change.error {
        let style = ink(&look.note, slots::FAILED);
        ui.label(Id::new("goal-error"), error, &style, true);
    }
    ui.label(Id::new("objective"), &goal.objective, &look.text, true);
}

/// A goal's button, on the button component: Ghost, so that three of
/// them in a row stay quiet; disabled while a change of the goal is on its
/// way.
/// A section with nothing in it: its words in the faint ink and its action
/// as a ghost button on the same line.
fn empty_line(ui: &mut Ui, look: &Look, text: &str, label: &str, on: impl FnOnce()) {
    // a column at its least width cannot hold the words and the button on
    // one line: the words wrap, so the button stays inside the column
    let row = Style::row()
        .size(Sizing::GROW, Sizing::fit(24.0, f32::INFINITY))
        .padding(Edges::xy(8.0, 0.0))
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    ui.container(Id::new("empty-line"), &row, |ui| {
        ui.label(Id::new("none"), text, &look.muted, true);
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        clicked = action(ui, look, "set", label, true, false);
    });
    if clicked {
        on();
    }
}

fn action(
    ui: &mut Ui,
    look: &Look,
    id: &'static str,
    label: &str,
    enabled: bool,
    first: bool,
) -> bool {
    let spec = Button::new(Kind::Ghost, label)
        .enabled(enabled)
        .flush(first);
    button_styled(ui, look.button, None, Id::new(id), spec, None)
}

/// The plan: its title and progress, its goal, and its steps.
fn plan_body(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    rows: &Rows,
    plan: &ev_protocol::Plan,
) {
    let head = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("plan-title"), &head, |ui| {
        ui.label_truncating(Id::new("t"), &plan.title, &look.text, Truncate::End);
        ui.label(Id::new("n"), &rows.plan_progress, &look.small, false);
    });
    if !plan.goal.is_empty() {
        ui.label(Id::new("plan-goal"), &plan.goal, &look.small, true);
    }
    for (at, step) in plan.steps.iter().enumerate() {
        let (symbol, mark, text) = match step.status.as_str() {
            ev_protocol::STEP_DONE => (Icon::CircleCheck, slots::FAINT, look.muted),
            ev_protocol::STEP_IN_PROGRESS => (Icon::Loader, slot::TEXT_DIM, look.text),
            _ => (Icon::Circle, slots::FAINT, look.muted),
        };
        let row = Style::row()
            .size(Sizing::GROW, Sizing::fit(height::SMALL, f32::INFINITY))
            .padding(Edges::xy(0.0, space::S2))
            .gap(space::S8);
        ui.container(Id::new("step").with(at as u64), &row, |ui| {
            // center the icon on the first line even when the step wraps
            let mark_col = Style::row()
                .size(Sizing::Fixed(icon::ROW), Sizing::Fixed(text.line_height))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("m"), &mark_col, |ui| {
                icons::declare(ui, marks, Id::new("i"), symbol, icon::ROW, mark);
            });
            ui.label(Id::new("t"), &step.text, &text, true);
        });
    }
}

/// The Memory section: the session's memory panel, or, with nothing in
/// it, one faint line with "Remember something", as an empty Goal.
fn memory(
    ui: &mut Ui,
    (styles, look): (&Styles, &Look),
    marks: &mut Vec<Mark>,
    closed: &mut FxHashSet<&'static str>,
    panel: &mut super::memory::Panel,
    out: &mut Out,
) -> Option<Arc<str>> {
    let mut jump = None;
    if panel.is_empty() {
        // the Goal's empty line has the same ids: a scope of its own
        ui.scope(Id::new("memory"), |ui| {
            empty_line(
                ui,
                look,
                super::memory::EMPTY_SESSION,
                "Remember something",
                || panel.start_remember(),
            );
        });
        if panel.edit.is_some() {
            ui.request_frame();
        }
        return None;
    }
    // the count moves out of the panel for the header and back: the body
    // borrows the panel, and a copy would allocate every frame
    let count = panel.take_count();
    section_flush(ui, look, marks, closed, ("Memory", &count), |ui, marks| {
        let place = super::memory::Place {
            session: true,
            scope: "this session",
        };
        let shown = super::memory::show(ui, styles, marks, panel, &place);
        out.memory = shown.send;
        jump = shown.jump;
    });
    panel.put_count(count);
    jump
}

/// The feed row where the session met fact `id`, as its facts say.
fn met_at(facts: &ev_live::SessionFacts, id: &str) -> Option<u64> {
    let at = facts.memory.iter().position(|u| u.fact.id == id)?;
    facts
        .memory_rows
        .get(at)
        .copied()
        .flatten()
        .map(|row| row.0)
}

/// The bar of where the time went and its note: the neutral tones of the
/// rest of the window, `fill_3` for the track, the model's time in
/// `text_2` and the tools' in `text_3` (no hue: it is not news).
fn activity(ui: &mut Ui, look: &Look, snap: &SessionSnap, rows: &Rows) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            top: crate::theme::space::S4,
            ..Edges::default()
        })
        .gap(crate::theme::space::S8);
    ui.container(Id::new("activity"), &column, |ui| {
        // a thin bar: a pill as tall as the smallest step
        let thin = crate::theme::space::S4;
        let bar = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(thin))
            .radius(thin / 2.0)
            .clip()
            .fill(Paint::indexed(crate::theme::role::FILL_3));
        ui.container(Id::new("bar"), &bar, |ui| {
            for (at, (kind, share)) in snap.summary.bar.segments.iter().enumerate() {
                let paint = match kind {
                    Activity::Model => crate::theme::role::TEXT_2,
                    Activity::Tools => crate::theme::role::TEXT_3,
                };
                let part = Style::row()
                    .size(Sizing::grow(*share), Sizing::GROW)
                    .fill(Paint::indexed(paint));
                ui.container(Id::new("s").with(at as u64), &part, |_| {});
            }
        });
        ui.label(Id::new("note"), &rows.percent, &look.small, false);
    });
}

/// The subagents this session started; a click opens one.
fn children(ui: &mut Ui, look: &Look, marks: &mut Vec<Mark>, rows: &Rows, out: &mut Out) {
    for (at, child) in rows.children.iter().enumerate() {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
            .radius(radius::CONTROL)
            .align(Align::Start, Align::Center);
        let mut clicked = false;
        ui.container(
            Id::new("child-row").with(at as u64),
            &Style::row().size(Sizing::GROW, Sizing::FIT),
            |ui| {
                clicked = ui
                    .clickable(
                        Id::new("child"),
                        Role::Button,
                        &child.title,
                        &row,
                        |ui, _| {
                            icons::declare(
                                ui,
                                marks,
                                Id::new("i"),
                                Icon::Users,
                                icon::ROW,
                                slots::FAINT,
                            );
                            ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                            ui.label_truncating(
                                Id::new("t"),
                                &child.title,
                                &look.text,
                                Truncate::End,
                            );
                            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                            ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                            ui.label(Id::new("d"), &child.detail, &look.small, false);
                        },
                    )
                    .clicked();
            },
        );
        if clicked {
            out.child = Some(child.key.clone());
        }
    }
}

/// Each tool with how often it ran; a click lists its calls, and a call
/// shows its place in the feed.
fn tools(ui: &mut Ui, look: &Look, marks: &mut Vec<Mark>, rows: &Rows, calls: &mut CallsState) {
    for (at, tool) in rows.tools.iter().enumerate() {
        let column = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("tool").with(at as u64), &column, |ui| {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
                .radius(radius::CONTROL)
                .align(Align::Start, Align::Center);
            let toggled = ui
                .clickable(Id::new("head"), Role::Button, &tool.label, &row, |ui, _| {
                    let chevron = if tool.open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    icons::declare(ui, marks, Id::new("c"), chevron, icon::SMALL, slots::FAINT);
                    ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                    ui.label_truncating(Id::new("t"), &tool.label, &look.muted, Truncate::End);
                    ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                    ui.label(Id::new("n"), &tool.count, &look.muted, false);
                })
                .clicked();
            if toggled {
                if tool.open {
                    calls.shown.remove(&tool.name);
                } else {
                    calls.shown.insert(Arc::clone(&tool.name), CALLS_SHOWN);
                }
                *calls.moves += 1;
            }
            if tool.open {
                call_rows(ui, look, tool, calls);
            }
        });
    }
}

/// The calls of an open tool, each a line that shows its row, and
/// "Show more" when the list goes on.
fn call_rows(ui: &mut Ui, look: &Look, tool: &ToolRow, calls: &mut CallsState) {
    let inset = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            // align the calls with the name after the tool's chevron and gap
            left: icon::SMALL + space::S8,
            ..Edges::default()
        });
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("calls"), &inset, |ui| {
        let shell = matches!(&*tool.name, "shell" | "experiment");
        for (at, call) in tool.calls.iter().enumerate() {
            let hint = match (call.failed, shell) {
                (true, _) => ink(&look.small, slots::FAILED),
                (false, true) => look.mono,
                (false, false) => look.small,
            };
            let clicked = ui
                .clickable(
                    Id::new("call").with(at as u64),
                    Role::Button,
                    &call.hint,
                    &row,
                    |ui, _| {
                        ui.label_truncating(Id::new("h"), &call.hint, &hint, Truncate::End);
                        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                        ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                        ui.label(Id::new("w"), &call.time, &look.note, false);
                    },
                )
                .clicked();
            if clicked {
                *calls.jump = Some(call.row);
            }
        }
        if !tool.more.is_empty() {
            let more = ui
                .clickable(Id::new("more"), Role::Button, &tool.more, &row, |ui, _| {
                    ui.label(Id::new("l"), &tool.more, &look.small, false);
                })
                .clicked();
            if more {
                if let Some(shown) = calls.shown.get_mut(&tool.name) {
                    *shown += CALLS_MORE;
                }
                *calls.moves += 1;
            }
        }
    });
}

/// The files the session touched: where, and what was done.
fn files(ui: &mut Ui, look: &Look, rows: &Rows) {
    for (at, file) in rows.files.iter().enumerate() {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("file").with(at as u64), &row, |ui| {
            if !file.dir.is_empty() {
                ui.label_truncating(Id::new("d"), &file.dir, &look.muted, Truncate::Middle);
            }
            ui.label_truncating(Id::new("n"), &file.name, &look.text, Truncate::Middle);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
            let paint = match file.touch {
                Touch::Read => slot::TEXT_DIM,
                _ => slots::RUNNING,
            };
            ui.label(
                Id::new("t"),
                file.touch.label(),
                &ink(&look.small, paint),
                false,
            );
        });
    }
}

/// The catalog the agent was offered; a click copies a skill's path.
fn skills(ui: &mut Ui, look: &Look, rows: &Rows, out: &mut Out) {
    for (g, group) in rows.skills.iter().enumerate() {
        let head = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges {
                top: 4.0,
                ..Edges::default()
            })
            .gap(6.0);
        ui.container(Id::new("group").with(g as u64), &head, |ui| {
            ui.label(Id::new("l"), group.label, &look.small, false);
            ui.label(Id::new("n"), &group.count, &look.small, false);
        });
        for (at, skill) in group.rows.iter().enumerate() {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .radius(6.0)
                .gap(8.0);
            let id = Id::new("skill").with((g * 1000 + at) as u64);
            if ui
                .clickable(id, Role::Button, &skill.name, &row, |ui, _| {
                    ui.label(Id::new("n"), &skill.name, &look.muted, false);
                    if !skill.description.is_empty() {
                        ui.label_truncating(
                            Id::new("d"),
                            &skill.description,
                            &look.muted,
                            Truncate::End,
                        );
                    }
                })
                .clicked()
                && let Some(order) = ui.last_click_order(ui.scoped(id))
            {
                out.offer_copy(order, &skill.path);
            }
        }
        if !group.more.is_empty() {
            ui.label(
                Id::new("more").with(g as u64),
                &group.more,
                &look.small,
                false,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ev_live::summary::CallAt;

    #[test]
    fn a_goal_that_is_working_is_not_colored_and_a_verified_one_is_green() {
        let working = stand(ev_protocol::GOAL_WORKING, true);
        assert_eq!(working.1, slot::TEXT_DIM);
        assert_eq!(stand(ev_protocol::GOAL_VERIFIED, false).1, slots::RUNNING);
    }

    fn wanted(row: u64) -> Wanted {
        Wanted {
            at: CallAt {
                entry: 0,
                item: 0,
                row: ev_live::RowId(row),
            },
            tool: "read_file".into(),
            own: None,
            scope: None,
        }
    }

    fn rows_of(state: &State) -> Vec<u64> {
        state.rows.wanted.iter().map(|w| w.at.row.0).collect()
    }

    /// A waker that counts how many times it signals.
    fn counting() -> (Waker, Arc<std::sync::atomic::AtomicUsize>) {
        let signals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&signals);
        let waker = Waker::new(
            Arc::default(),
            Arc::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
        );
        (waker, signals)
    }

    /// A snapshot whose summary lists `files`.
    fn snap_with(files: &[(&str, ev_live::summary::Touch)]) -> SessionSnap {
        let mut snap = SessionSnap::connecting("0123456789abcdef".into());
        let mut summary = ev_live::summary::SessionSummary::default();
        summary.files = files.iter().map(|(p, t)| ((*p).into(), *t)).collect();
        snap.summary = Arc::new(summary);
        snap
    }

    #[test]
    fn a_part_is_built_again_only_when_its_own_source_changed() {
        use ev_live::summary::Touch;
        let machine: Arc<str> = "m".into();
        let place = ("/w", 1, &machine);
        let (no_calls, no_hints) = (FxHashMap::default(), FxHashMap::default());
        let calls = (&no_calls, 0, &no_hints);
        let mut rows = Rows::default();
        let mut snap = snap_with(&[("/w/a.rs", Touch::Read)]);
        assert!(rows.update(&snap, place, calls));
        assert_eq!(rows.files.len(), 1);
        let built = rows.files.as_ptr();

        // new facts and a new summary that hold the same lists change
        // nothing: no part is built again
        snap.facts = Arc::new((*snap.facts).clone());
        snap.summary = Arc::new((*snap.summary).clone());
        assert!(!rows.update(&snap, place, calls));
        assert_eq!(rows.files.as_ptr(), built);

        // a file that was touched is a change of the files and of nothing
        // else
        let tools = rows.tools.as_ptr();
        snap = snap_with(&[("/w/a.rs", Touch::Read), ("/w/b.rs", Touch::Edited)]);
        assert!(rows.update(&snap, place, calls));
        assert_eq!(rows.files.len(), 2);
        assert_eq!(rows.files[1].name, "b.rs");
        assert_eq!(rows.files[1].dir, "./");
        assert_eq!(rows.tools.as_ptr(), tools);

        // the directory the files are written from changed too
        let moved = ("/other", 2, &machine);
        assert!(rows.update(&snap, moved, calls));
        assert_eq!(rows.files[1].dir, "/w/");
    }

    #[test]
    fn a_list_that_changes_while_an_ask_is_out_is_asked_again_once_it_returns() {
        let (waker, _) = counting();
        let mut state = State::default();
        state.rows.wanted = vec![wanted(1)];
        state.ask.dirty = true;
        let first = state.next_ask().expect("the first ask");
        assert_eq!(first.len(), 1);
        // the list grows and the session moves while the ask is out: one
        // ask at a time, so nothing is sent yet
        state.rows.wanted = vec![wanted(1), wanted(2)];
        state.ask.dirty = true;
        assert!(state.next_ask().is_none(), "the ask is still out");
        // the answer is the first list's: it frees the ask and nothing
        // else, and the panel is still dirty for the list it shows now
        state.ask.shelf.put(Some(vec![None]), &waker);
        assert!(state.answers_waiting());
        state.take_answer();
        assert!(!state.answers_waiting() && state.ask.sent.is_none());
        assert!(state.ask.dirty);
        let second = state.next_ask().expect("the new list is asked");
        assert_eq!(second.len(), 2, "for the list as it is now");
        assert_eq!(rows_of(&state), [1, 2]);
    }

    #[test]
    fn a_refused_answer_frees_the_ask_and_reads_no_line() {
        let (waker, _) = counting();
        let mut state = State::default();
        state.rows.wanted = vec![wanted(1)];
        state.ask.dirty = true;
        assert!(state.next_ask().is_some());
        let moves = state.moves();
        state.ask.shelf.put(None, &waker);
        state.take_answer();
        assert!(state.ask.sent.is_none() && state.hints.is_empty());
        assert_eq!(state.moves(), moves);
    }

    #[test]
    fn an_answer_after_the_list_was_left_is_dropped_and_asks_no_frame() {
        let (waker, signals) = counting();
        let mut state = State::default();
        state.rows.wanted = vec![wanted(1)];
        state.ask.dirty = true;
        assert!(state.next_ask().is_some());
        // the panel hides or the tab is not shown: the ask is still out
        state.leave_calls();
        assert!(state.ask.sent.is_some(), "nothing came back yet");
        state.ask.shelf.put(Some(vec![None]), &waker);
        assert_eq!(signals.load(Ordering::SeqCst), 1, "the one wake of the put");
        assert!(state.answers_waiting());
        // the next frame leaves the list again: the answer is dropped, so
        // that no later frame is asked for, and it is asked again when the
        // list shows
        state.leave_calls();
        assert!(!state.answers_waiting() && state.ask.sent.is_none());
        assert!(state.hints.is_empty());
        assert!(state.next_ask().is_some());
    }

    #[test]
    fn an_answer_for_a_state_that_is_gone_is_dropped_without_a_panic() {
        let (waker, _) = counting();
        let mut state = State::default();
        state.rows.wanted = vec![wanted(1)];
        state.ask.dirty = true;
        assert!(state.next_ask().is_some());
        let shelf = Arc::clone(&state.ask.shelf);
        drop(state);
        shelf.put(Some(vec![None]), &waker);
        assert!(shelf.take().is_some());
    }

    #[test]
    fn durations_take_the_fewest_characters() {
        assert_eq!(duration(400), "0.4s");
        assert_eq!(duration(12_000), "12s");
        assert_eq!(duration(528_000), "8m 48s");
    }

    #[test]
    fn paths_are_relative_to_the_session_directory() {
        assert_eq!(workspace_path("/w/a/b.go", "/w"), "./a/b.go");
        assert_eq!(workspace_path("/w", "/w"), ".");
        assert_eq!(workspace_path("a/b.go", "/w"), "./a/b.go");
        assert_eq!(workspace_path("/wx/a", "/w"), "/wx/a");
    }

    #[test]
    fn skills_split_into_project_and_global() {
        let skill = |path: &str| ev_protocol::Skill {
            name: "s".into(),
            description: String::new(),
            path: path.into(),
        };
        let groups = skill_groups("/w", &[skill("/w/.skills/a"), skill("/home/x/b")]);
        let labels: Vec<_> = groups.iter().map(|g| (g.label, g.rows.len())).collect();
        assert_eq!(labels, [("Project", 1), ("Global", 1)]);
    }

    #[test]
    fn a_goal_stands_by_its_status_and_the_turn() {
        assert_eq!(stand("working", true).0, "Working");
        assert_eq!(
            stand(ev_protocol::GOAL_WORKING, false),
            ("Working", slot::TEXT_DIM, true, false)
        );
        assert_eq!(
            stand(ev_protocol::GOAL_CLEARED, false),
            ("Cleared", slot::TEXT_DIM, false, false)
        );
        assert_eq!(stand("paused", false).0, "Paused");
        assert!(stand("working", true).2 && !stand("verified", false).2);
        // blocked resumes; a spent budget resumes once its cap allows
        assert!(stand(ev_protocol::GOAL_BLOCKED, false).3);
        let mut goal = ev_protocol::Goal {
            id: "g".into(),
            status: ev_protocol::GOAL_BUDGET_LIMITED.into(),
            token_budget: Some(150_000),
            tokens_used: 200_895,
            ..ev_protocol::Goal::default()
        };
        assert!(!resumable(&goal), "the cap is still spent");
        goal.token_budget = Some(300_000);
        assert!(resumable(&goal), "the cap was raised above the usage");
        goal.token_budget = None;
        assert!(resumable(&goal), "the cap was removed");
    }
}
