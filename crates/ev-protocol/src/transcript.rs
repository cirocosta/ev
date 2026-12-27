use std::collections::HashMap;
use std::ops::Bound::{Included, Unbounded};

use crate::event::{
    Answer, Approval, Attachment, Decision, Event, Facts, Mark, Message, ModelCall, Plan, Question,
    ROLE_ASSISTANT, ROLE_TOOL, ROLE_USER, Review, Run, TYPE_ANSWER, TYPE_APPROVAL, TYPE_CLOSE,
    TYPE_COMPACT, TYPE_DECISION, TYPE_DISCARD, TYPE_INPUT, TYPE_MESSAGE, TYPE_QUESTION,
    TYPE_TURN_END, TYPE_TURN_START, TYPE_VOICE, Time, ToolCall, TurnEnd, VOICE_END, VOICE_START,
    VOICE_UTTERANCE, Voice, VoiceInput, WorkspaceError,
};
use crate::state::{FoldError, Moved, State};

mod modes;

/// What the viewer draws: the log grouped into turns, with each tool call
/// next to its result. It is built one event at a time, so a live session
/// only appends.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    pub state: State,
    pub shells: crate::Shells,
    pub entries: Vec<Entry>,
    /// Captured prompts in log order, separate from visible conversation items.
    pub prompts: Vec<(u64, Time, std::sync::Arc<crate::Prompt>)>,
    /// The reviews that inputs carried, by input id, in order.
    pub reviews: Vec<(String, Review)>,
    /// The voice delegations that inputs carried out, by input id.
    pub voice: HashMap<String, VoiceInput>,
    /// The spoken line that each waiting voice delegation came from.
    delegated_lines: HashMap<String, (usize, Option<usize>)>,
    /// When the latest voice started.
    voice_started: Option<Time>,
    /// Immutable plan evidence for the active goal, derived from its input event.
    accepted_plan: Option<(String, u64, crate::PlanImplementation)>,
    /// How many spoken lines wait for the log to record them.
    pending: usize,
    /// The last utterances the log recorded that no line heard from the
    /// voice claimed, which arrive first when the log is faster.
    recorded: Vec<(Time, Voice)>,
    /// Journal locations of named native utterances, including corrected lines.
    room_lines: HashMap<crate::voice_room::LineKey, (usize, Option<usize>)>,
    /// The subagent calls: the server delegates only those, so only
    /// they show delegations.
    spawns: Vec<Spawn>,
    /// The spawns by call id, which a delegation's change visits.
    spawn_calls: rustc_hash::FxHashMap<String, Vec<usize>>,
    /// The spawns that no delegation owns, by the child they link, which
    /// a later delegation drops when it starts with it.
    linked: rustc_hash::FxHashMap<String, Vec<usize>>,
    /// Each delegation in the state by its call, which a spawn row looks
    /// up when it arrives.
    delegation_calls: rustc_hash::FxHashMap<String, usize>,
    /// Each delegation by its child, in order, so a prefix finds one.
    delegation_children: std::collections::BTreeMap<String, usize>,
    /// Whether a pause came since input last resumed the delegations.
    paused: bool,
    /// Evidence navigation indexes, derived alongside visible message items.
    sources: Vec<Option<(usize, usize)>>,
    /// Locations of incoming notes, retained so delivery updates the receipt.
    mail_notes: HashMap<String, (usize, Option<usize>)>,
    question_notes: HashMap<String, (usize, Option<usize>)>,
    /// Only the record immediately after a thinking end may verify its text.
    last_thinking_end: Option<u64>,
    /// Tool items that code-mode programs made, by entry and item, with the
    /// id of each program's call. Entries and items stay their usual size.
    nested: Vec<((usize, usize), String)>,
    /// the configured model when each turn began, unaffected by later settings.
    turn_models: Vec<(usize, String)>,
    /// What the fold changed since a consumer last asked, when it asked
    /// to be told.
    changes: Changes,
}

/// What a fold changed, for consumers that keep derived views: an entry,
/// or one item of a turn entry.
///
/// `item: None` names the entry itself: a turn's header, `calls`,
/// `prompts`, or end, a setup or a note's whole content, or a new entry
/// (whose items are then all new). `item: Some(i)` names item `i` of the
/// turn at `entry`: a new item, or one changed in place. An index at or
/// past the end names something the fold removed. [`Touched::ALL`] says
/// the transcript was cleared: forget everything derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Touched {
    pub entry: usize,
    pub item: Option<usize>,
}

impl Touched {
    /// The whole transcript was replaced.
    pub const ALL: Self = Self {
        entry: usize::MAX,
        item: None,
    };

    /// Whether this says the transcript was replaced wholesale.
    pub fn is_all(&self) -> bool {
        self.entry == usize::MAX
    }
}

/// The tracking state of a transcript. It is not content: a clone starts
/// with tracking off, and two transcripts are equal whatever they track.
#[derive(Debug, Default)]
struct Changes {
    on: bool,
    touched: Vec<Touched>,
    /// The lowest entry changed in a way that can change a session's
    /// summary since it was last taken; `usize::MAX` once the transcript
    /// was replaced, which stays until taken.
    summary: Option<usize>,
}

impl Clone for Changes {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for Changes {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Changes {
    /// Records a change; one branch and nothing else while tracking is off.
    #[inline]
    fn mark(&mut self, entry: usize, item: Option<usize>) {
        if self.on {
            self.record(Touched { entry, item });
            self.summary = Some(match self.summary {
                Some(usize::MAX) => usize::MAX,
                _ if entry == usize::MAX => usize::MAX,
                low => low.map_or(entry, |low| low.min(entry)),
            });
        }
    }

    /// Records a change that no summary total depends on, such as a voice
    /// line's words revised in place: its row is shown again, and the
    /// summary walks nothing again for it.
    #[inline]
    fn mark_neutral(&mut self, entry: usize, item: Option<usize>) {
        if self.on {
            self.record(Touched { entry, item });
        }
    }

    #[cold]
    fn record(&mut self, touched: Touched) {
        // a run of changes to one place is one record.
        if self.touched.last() != Some(&touched) {
            self.touched.push(touched);
        }
    }
}

/// Where a subagent call is, by entry and item, and the delegation it
/// started once one names it.
#[derive(Debug, Clone, Default, PartialEq)]
struct Spawn {
    entry: usize,
    item: usize,
    delegation: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    /// Managed workspace provisioning before the conversation.
    Setup(Box<Setup>),
    Turn(Turn),
    /// Something that happened between turns.
    Note(Note),
}

fn describe_sources(inputs: &[crate::VolumeInput]) -> String {
    let describe = |input: &crate::VolumeInput| {
        if !input.jira.is_empty() {
            format!("{}=jira:{}", input.name, input.jira)
        } else if !input.github_issue.is_empty() {
            format!("{}=github-issue:{}", input.name, input.github_issue)
        } else if !input.directory.is_empty() {
            format!("{}=dir:{}", input.name, input.directory)
        } else if !input.repository.is_empty() {
            let mut source = format!("{}=git:{}#{}", input.name, input.repository, input.branch);
            source.truncate(source.trim_end_matches('#').len());
            source
        } else if !input.pull_request.is_empty() {
            format!("{}=github-pr:{}", input.name, input.pull_request)
        } else {
            let mut source = format!("{}=volume:{}/{}", input.name, input.volume, input.path);
            source.truncate(source.trim_end_matches('/').len());
            source
        }
    };
    inputs.iter().map(describe).collect::<Vec<_>>().join(", ")
}

fn source_versions(inputs: &[crate::VolumeInput]) -> String {
    let mut versions = String::new();
    for input in inputs {
        let revision = if input.jira.is_empty() && input.github_issue.is_empty() {
            &input.commit
        } else {
            &input.volume
        };
        if revision.is_empty() {
            continue;
        }
        if !versions.is_empty() {
            versions.push_str(", ");
        }
        versions.push_str(&input.name);
        versions.push('@');
        versions.push_str(revision);
    }
    versions
}

/// The session's workspace setup, derived only from persisted events.
/// An end without failure means ready; an absent end means pending.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    /// When the attempt in progress, or the last one, began.
    pub start: Time,
    pub end: Option<Time>,
    pub repository: String,
    pub path: String,
    pub branch: String,
    pub commit: String,
    /// A volume session's sources: as asked for until `resolved`, then
    /// pinned to their versions.
    pub sources: Vec<crate::VolumeInput>,
    pub resolved: Option<Time>,
    /// Metadata captured at readiness; never rediscovered by the viewer.
    pub skills: Vec<crate::Skill>,
    pub instructions: String,
    pub instruction_sources: Vec<crate::InstructionSource>,
    pub failed: bool,
    pub error: Option<WorkspaceError>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub id: String,
    pub(crate) human_shell: bool,
    pub start: Time,
    /// The time and contents of `turn.end`, `None` while the turn runs.
    pub end: Option<(Time, TurnEnd)>,
    pub items: Vec<Item>,
    /// One per assistant message, in order: when it was recorded, the
    /// first item it added, and its model call, `None` in logs from
    /// older servers.
    pub calls: Vec<Response>,
    /// What its requests were prepared with, as a range of
    /// [`Transcript::prompts`]. An unchanged prompt is recorded only once, by
    /// an earlier turn, so the range opens with that record until one of the
    /// turn's own comes before its first reply. A turn that ended with neither
    /// may have sent nothing, and has none.
    pub prompts: std::ops::Range<usize>,
}

/// An assistant message as a step of its turn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Response {
    /// Journal sequence, including for responses with no rows.
    pub seq: u64,
    pub time: Time,
    /// The item of its text or first tool call; `None` when it added none.
    pub item: Option<usize>,
    pub call: Option<ModelCall>,
}

impl Turn {
    /// This turn is a direct controller command, not a model conversation.
    pub fn is_human_shell(&self) -> bool {
        self.human_shell
    }
    /// What the reader asked in the turn: its first prompt, or `/compact`
    /// for a turn that command started.
    pub fn prompt(&self) -> Option<&str> {
        if self.compact_requested() {
            return Some(crate::COMPACT_LABEL);
        }
        self.items.iter().find_map(|item| match item {
            Item::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }
    /// Whether the reader's `/compact` started the turn, which then sends
    /// the model nothing.
    pub fn compact_requested(&self) -> bool {
        matches!(
            self.items.first(),
            Some(Item::Note(Note::CompactRequested { .. }))
        )
    }
    /// Derives display state without rewriting the append-only repair evidence.
    pub fn diagram_repair_status<'a>(&self, repair: &'a crate::DiagramRepair) -> &'a str {
        if repair.status != "requested" {
            return &repair.status;
        }
        let resolved = self.items.iter().any(|item| {
            matches!(item, Item::Note(Note::DiagramRepair(outcome))
                if outcome.turn == repair.turn && outcome.target == repair.target
                    && outcome.block == repair.block && outcome.attempt == repair.attempt
                    && matches!(outcome.status.as_str(), "corrected" | "stopped" | "unavailable"))
        });
        if resolved {
            "resolved"
        } else if self.end.is_some() {
            "interrupted"
        } else {
            "requested"
        }
    }

    /// The plan as this turn last recorded it, `None` when the turn made
    /// no successful `plan` call.
    pub fn plan(&self) -> Option<&Plan> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Tool(tool) if tool.is_plan() => tool
                .result
                .as_ref()
                .filter(|r| !r.failed)
                .and_then(|r| r.facts.as_ref()?.plan.as_ref()),
            _ => None,
        })
    }

    /// The turn's end, or `now` while it runs.
    pub fn end_time(&self, now: Time) -> Time {
        self.end.as_ref().map_or(now, |(time, _)| *time)
    }

    /// The time from the start to the end, or to `now` while it runs.
    pub fn duration(&self, now: Time) -> chrono::Duration {
        self.end_time(now) - self.start
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User {
        /// The persisted message event, never a transcript row cursor.
        seq: u64,
        time: Time,
        text: String,
        /// The input this message delivers, empty for one from the server.
        input: String,
        /// The recorded origin of Goal or Plan mode instructions.
        from: crate::WorkInput,
        /// The images it carries.
        attachments: Vec<Attachment>,
    },
    Assistant {
        /// The persisted message event, shared with any calls it carries.
        seq: u64,
        time: Time,
        text: String,
        interrupted: bool,
        /// A complete, model-authored progress note.
        commentary: bool,
        /// Its refs and file links, empty unless the journal recorded
        /// annotations.
        marks: Vec<Mark>,
    },
    Thinking {
        segment: String,
        text: String,
        /// The captured text matches the provider's client-visible summary.
        verified_summary: bool,
        duration_ms: Option<u64>,
        ended: bool,
        truncated: bool,
        interrupted: bool,
    },
    Tool(ToolCallItem),
    Approval {
        time: Time,
        approval: Approval,
        decision: Option<Decision>,
        /// When the decision arrived.
        decided: Option<Time>,
    },
    /// Questions an `ask` call put to the reader, with the answer once it
    /// came or the question was withdrawn.
    Question {
        time: Time,
        question: Question,
        answer: Option<Answer>,
    },
    Note(Note),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallItem {
    /// The model message that emitted this call, or zero for other calls.
    pub message_seq: u64,
    pub time: Time,
    pub call: ToolCall,
    pub result: Option<ToolResult>,
    /// Inert display evidence from a historical approval record.
    pub recorded_approval: Option<Box<str>>,
    /// The session controller explicitly requested this shell command.
    pub human_shell: bool,
    /// The session a `subagent` call runs in.
    pub child: Option<Child>,
}

impl ToolCallItem {
    /// Whether this call records the session's plan, which the viewer
    /// shows as the turn's plan rather than as a call.
    pub fn is_plan(&self) -> bool {
        self.call.name == PLAN_TOOL
    }
}

/// The tool that records a session's plan.
const PLAN_TOOL: &str = "plan";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    /// Persisted completion event order; zero for synthetic results.
    pub seq: u64,
    /// Image metadata is allocated only for results that carry images.
    /// A boxed Vec keeps absent metadata to one pointer, unlike a boxed slice.
    #[allow(clippy::box_collection)]
    pub attachments: Option<Box<Vec<Attachment>>>,
    pub time: Time,
    pub text: String,
    pub failed: bool,
    pub interrupted: bool,
    /// Closed before it ran, because new input arrived.
    pub skipped: bool,
    /// What the call did, `None` in logs from older servers; boxed to
    /// keep items small.
    pub facts: Option<Box<Facts>>,
    /// When the tool ran, `None` in logs from older servers.
    pub run: Option<Run>,
}

/// A subagent session. `session` is a full id, or the id prefix a call
/// named when it continued an earlier child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub session: String,
    pub machine: String,
}

/// A durable mode or goal lifecycle boundary, derived from accepted events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeTransition {
    PlanEntered,
    PlanExited,
    PlanImplemented { goal: bool },
    GoalStarted,
    GoalReplaced,
    GoalPaused,
    GoalResumed,
    GoalVerified,
    GoalCompleted,
    GoalBlocked,
    GoalBudgetLimited,
    GoalCleared,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    /// Resolve the current card by ID in the transcript's state.
    AsyncQuestion {
        id: String,
    },
    ModeTransition {
        time: Time,
        transition: ModeTransition,
    },
    PeerMail {
        time: Time,
        mail: Box<crate::peer::Mail>,
        delivered: bool,
    },
    /// A fork can retain a delivery without its original receipt.
    PeerMailHistory {
        time: Time,
        text: String,
    },
    ForkCreated {
        time: Time,
        fork: crate::ForkCreated,
        /// Derived item in the same turn; existing item identities never shift.
        anchor: Option<usize>,
    },
    ForkOrigin {
        time: Time,
        origin: crate::ForkOrigin,
    },
    DiagramRepair(Box<crate::DiagramRepair>),
    FileEdit {
        time: Time,
        edit: crate::FileEdit,
    },
    Discard {
        time: Time,
        text: String,
        reason: String,
        /// The id of the input that will not run.
        input: String,
    },
    /// The reader asked for a compaction, and this turn carries it out.
    CompactRequested {
        time: Time,
    },
    Compact {
        time: Time,
        summary: String,
        /// The summarizing call and the estimated tokens before and
        /// after, from servers that record them.
        call: Option<ModelCall>,
        tokens: (usize, usize),
    },
    Close {
        time: Time,
    },
    /// A voice attachment started or ended, or a line was spoken.
    /// `pending` marks a line a client heard from the voice that the log
    /// has not recorded yet, `delegated` one that the message it became
    /// shows in its place, and `lasted` is how long an ended voice was on.
    Voice {
        time: Time,
        voice: Voice,
        pending: bool,
        delegated: bool,
        lasted: Option<chrono::TimeDelta>,
    },
    /// An event this viewer could not read or that broke the fold. The
    /// rest of the log is still shown.
    Error(FoldError),
}

/// The payload of an event that the fold leaves to its caller, which
/// copies it from a borrowed event or moves it out of an owned one.
enum Rest {
    Nothing,
    TurnStart,
    Message,
    TurnEnd(Option<ModeTransition>),
}

impl Transcript {
    /// Builds the transcript of a whole log.
    pub fn from_events<'a>(events: impl IntoIterator<Item = &'a Event>) -> Self {
        let mut transcript = Self::default();
        for e in events {
            transcript.push(e);
        }
        transcript
    }

    /// Starts or stops recording what the fold changes. Off by default:
    /// a fold with no consumer, as the server's, accumulates nothing.
    /// Turning it off drops what was recorded.
    pub fn track_changes(&mut self, on: bool) {
        self.changes.on = on;
        if !on {
            self.changes.touched = Vec::new();
        }
    }

    /// Moves the changes recorded since the last call into `out`,
    /// appending, oldest first. It may hold duplicates and never misses a
    /// change to `entries`; see [`Touched`] for what a record means.
    pub fn take_touched(&mut self, out: &mut Vec<Touched>) {
        out.append(&mut self.changes.touched);
    }

    /// The lowest entry changed since the last call in a way that can
    /// change a session's summary, `usize::MAX` when the transcript was
    /// replaced; `None` when nothing that counts changed.
    pub fn take_summary_touch(&mut self) -> Option<usize> {
        self.changes.summary.take()
    }

    /// Empties the transcript, as a replay from zero starts. Tracking
    /// stays as it was, and [`Touched::ALL`] is recorded.
    pub fn clear(&mut self) {
        let mut changes = std::mem::take(&mut self.changes);
        *self = Self::default();
        changes.touched.clear();
        self.changes = changes;
        self.changes.mark(usize::MAX, None);
    }

    /// The code-mode call that made the tool item at `entry` and `item`.
    pub fn parent(&self, entry: usize, item: usize) -> Option<&str> {
        self.nested
            .binary_search_by_key(&(entry, item), |(at, _)| *at)
            .ok()
            .map(|i| self.nested[i].1.as_str())
    }

    /// The historical model setting for this turn, absent when it was not recorded.
    pub fn turn_model(&self, entry: usize) -> Option<&str> {
        let index = self
            .turn_models
            .binary_search_by_key(&entry, |(at, _)| *at)
            .ok()?;
        let model = self.turn_models[index].1.as_str();
        (!model.is_empty()).then_some(model)
    }

    /// Looks up a recorded delegation by its exact call ID in this replay.
    /// This identifies the delegation, not a particular tool row.
    pub fn delegation_by_call(&self, call: &str) -> Option<&crate::DelegationState> {
        self.state
            .delegations()
            .get(*self.delegation_calls.get(call)?)
    }

    /// The item at `item` of the turn at `entry`.
    pub fn item(&self, entry: usize, item: usize) -> Option<&Item> {
        turn_of(self.entries.get(entry)?)?.items.get(item)
    }

    /// The call at `item` of the turn at `entry`, if a call is there.
    pub fn tool(&self, entry: usize, item: usize) -> Option<&ToolCallItem> {
        match self.item(entry, item)? {
            Item::Tool(tool) => Some(tool),
            _ => None,
        }
    }

    /// A recorded source's visible item, including an input's delivered message
    /// and a tool result's original call. Missing evidence is not guessed by time.
    pub fn source(&self, seq: u64) -> Option<(usize, usize)> {
        self.sources
            .get(usize::try_from(seq).ok()?)
            .copied()
            .flatten()
    }

    /// Adds the next event. Live frames are ignored; an event the fold
    /// refuses becomes an error note.
    pub fn push(&mut self, e: &Event) {
        match self.fold(e, Moved::default()) {
            Rest::Nothing => {}
            Rest::TurnStart => {
                if let Some(turn) = &e.turn_start {
                    self.start_turn(e.time, turn.id.clone(), turn.human_shell);
                }
            }
            Rest::Message => {
                if let Some(m) = &e.message {
                    self.message(e.seq, e.time, m.clone());
                }
            }
            Rest::TurnEnd(transition) => {
                if let Some(end) = e.turn_end.as_deref() {
                    self.end_turn(e.time, end.clone());
                }
                self.note_mode(e.time, transition);
            }
        }
    }

    /// The original accepted plan for the active goal, never its edited objective.
    pub fn accepted_plan(&self) -> Option<&crate::PlanImplementation> {
        let (id, since, plan) = self.accepted_plan.as_ref()?;
        self.state.goal.as_ref().filter(|goal| {
            goal.id == *id && goal.since == *since && goal.status != crate::GOAL_CLEARED
        })?;
        Some(plan)
    }

    /// Adds the next event as [`Transcript::push`] does, moving its
    /// input, prompt, message, and turn into the transcript rather than
    /// copying them.
    pub fn push_owned(&mut self, e: Box<Event>) {
        drop(self.fold_owned(e));
    }

    /// Adds the next event as [`Transcript::push_owned`] does and hands
    /// back what the transcript did not take, so a caller can free a long
    /// replay's remains off the drawing thread.
    pub fn fold_owned(&mut self, mut e: Box<Event>) -> Box<Event> {
        let moved = Moved {
            input: if e.kind == TYPE_INPUT {
                e.input.take()
            } else {
                None
            },
            prompt: if e.kind == crate::TYPE_PROMPT {
                e.prompt.take()
            } else {
                None
            },
        };
        match self.fold(&e, moved) {
            Rest::Nothing => {}
            Rest::TurnStart => {
                if let Some(turn) = e.turn_start.take() {
                    self.start_turn(e.time, turn.id, turn.human_shell);
                }
            }
            Rest::Message => {
                if let Some(m) = e.message.take() {
                    self.message(e.seq, e.time, m);
                }
            }
            Rest::TurnEnd(transition) => {
                if let Some(end) = e.turn_end.take() {
                    self.end_turn(e.time, *end);
                }
                self.note_mode(e.time, transition);
            }
        }
        e
    }

    fn note_mode(&mut self, time: Time, transition: Option<ModeTransition>) {
        if let Some(transition) = transition {
            self.note(Note::ModeTransition { time, transition });
        }
    }

    fn forget_replaced_plan(&mut self) {
        if self.accepted_plan.as_ref().is_some_and(|(id, since, _)| {
            self.state.goal.as_ref().is_none_or(|goal| {
                goal.id != *id || goal.since != *since || goal.status == crate::GOAL_CLEARED
            })
        }) {
            self.accepted_plan = None;
        }
    }

    /// A viewer shows a session's first message with its sources until the
    /// first turn holds it, so what moves the message changes that entry.
    fn touch_opening(&mut self) {
        if self.turn_count() <= 1
            && matches!(self.entries.first(), Some(Entry::Setup(s)) if !s.sources.is_empty())
        {
            self.changes.mark_neutral(0, None);
        }
    }

    fn input_evidence(&mut self, seq: u64) {
        // an owned event has moved its input into the state queue already.
        let Some(input) = self.state.queue().last() else {
            return;
        };
        if let Some(plan) = input.implementation.as_ref().filter(|plan| plan.goal)
            && self
                .state
                .goal
                .as_ref()
                .is_some_and(|goal| goal.id == input.id && goal.since == seq)
        {
            self.accepted_plan = Some((input.id.clone(), seq, plan.clone()));
        }
        if let Some(review) = &input.review {
            self.reviews.push((input.id.clone(), review.clone()));
        }
        if let Some(voice) = &input.voice {
            if let Some(line) = delegated_line(&self.entries, voice.human.trim()) {
                self.delegated_lines.insert(input.id.clone(), line);
            }
            self.voice.insert(input.id.clone(), voice.clone());
        }
    }

    /// The note for the input `e` discards, read before the fold forgets
    /// it; `None` when `e` is no discard.
    fn discard_note(&self, e: &Event) -> Option<Note> {
        let d = e.discard.as_ref()?;
        let input = self.state.queue().iter().find(|i| i.id == d.input);
        if let Some(input) = input.filter(|input| d.consumed(input)) {
            return input
                .compact
                .then_some(Note::CompactRequested { time: e.time });
        }
        let text = match input {
            Some(input) if input.compact => crate::COMPACT_LABEL.into(),
            Some(input) => input.text.clone(),
            None => String::new(),
        };
        Some(Note::Discard {
            time: e.time,
            text,
            reason: d.reason.clone(),
            input: d.input.clone(),
        })
    }

    /// Adds all of the event but the payload [`Rest`] names, which the
    /// caller copies or moves in. `moved` holds payloads taken out of the
    /// event.
    #[expect(clippy::too_many_lines, reason = "keep transcript dispatch together")]
    fn fold(&mut self, e: &Event, moved: Moved) -> Rest {
        if !e.persisted() {
            return Rest::Nothing;
        }
        // the discarded input leaves the queue when it is applied.
        let discarded = self.discard_note(e);
        let uncertain = if e.kind == TYPE_TURN_END
            && e.turn_end
                .as_ref()
                .is_some_and(|end| end.status != crate::TURN_DONE)
        {
            self.state.async_taken_in_turn().to_vec()
        } else {
            Vec::new()
        };
        if e.kind == TYPE_CLOSE && self.changes.on {
            for card in self.state.outstanding_questions() {
                if let Some(&(entry, item)) = self.question_notes.get(&card.post.id) {
                    self.changes.mark(entry, item);
                }
            }
        }
        let mode = modes::Before::capture(&self.state, e);
        if let Err(err) = self.state.apply_with(e, moved) {
            // step over an event that the fold refused, so the rest still
            // shows.
            self.state.skip(e.seq);
            self.note(Note::Error(err));
            return Rest::Nothing;
        }
        self.forget_replaced_plan();
        let transition = mode.and_then(|before| before.transition(&self.state, e));
        if e.kind != TYPE_TURN_END {
            self.note_mode(e.time, transition);
        }
        match e.kind.as_str() {
            crate::TYPE_MAIL => self.mail_receipt(e),
            crate::TYPE_FORK_CREATED | crate::TYPE_FORK_ORIGIN => self.fork_provenance(e),
            crate::TYPE_THINKING | crate::TYPE_REASONING | crate::TYPE_DIAGRAM_REPAIR => {
                self.evidence(e);
            }
            crate::TYPE_FILE_EDIT => {
                if let Some(edit) = &e.file_edit {
                    self.note(Note::FileEdit {
                        time: e.time,
                        edit: (**edit).clone(),
                    });
                }
            }
            crate::TYPE_PROMPT => {
                // the prompt the fold just kept, which an owned event no
                // longer holds.
                if let Some(prompt) = &self.state.prompt {
                    self.prompts.push((e.seq, e.time, prompt.clone()));
                    let last = self.entries.len().wrapping_sub(1);
                    if let Some(turn) = open_turn(&mut self.entries) {
                        self.changes.mark(last, None);
                        // before any reply, the turn's first request used
                        // this record rather than the one it inherited.
                        if turn.calls.is_empty() && !has_own_prompt(turn, &self.prompts) {
                            turn.prompts.start = self.prompts.len() - 1;
                        }
                        turn.prompts.end = self.prompts.len();
                    }
                }
            }
            crate::TYPE_SESSION => self.start_setup(e),
            crate::TYPE_WORKSPACE_READY
            | crate::TYPE_WORKSPACE_SOURCES
            | crate::TYPE_WORKSPACE_RETRY
            | crate::TYPE_WORKSPACE_ERROR => self.update_setup(e),
            TYPE_INPUT => {
                self.touch_opening();
                self.input_evidence(e.seq);
                self.resume(e.time);
            }
            TYPE_VOICE => {
                if let Some(voice) = &e.voice {
                    self.voice_event(e.time, voice);
                }
            }
            crate::async_question::EVENT => self.async_question(e),
            TYPE_TURN_START => {
                self.touch_opening();
                return Rest::TurnStart;
            }
            TYPE_MESSAGE => {
                if let Some(answer) = e.message.as_ref().and_then(|m| m.async_answer.as_ref()) {
                    self.touch_async_question(&answer.question);
                }
                return Rest::Message;
            }
            crate::TYPE_DELEGATION => self.delegation(e),
            crate::TYPE_CODEMODE_CALL => {
                if let Some(c) = &e.codemode_call {
                    self.nested_call(e.seq, e.time, c);
                }
            }
            crate::TYPE_CODEMODE_RESULT => {
                if let Some(r) = &e.codemode_result {
                    self.nested_result(e.seq, e.time, r);
                }
            }
            TYPE_APPROVAL => self.approval(e),
            TYPE_DECISION => self.decision(e),
            TYPE_QUESTION => self.question(e),
            TYPE_ANSWER => self.answer(e),
            TYPE_TURN_END => {
                for id in uncertain {
                    self.touch_async_question(&id);
                }
                return Rest::TurnEnd(transition);
            }
            TYPE_DISCARD => {
                self.touch_opening();
                if let Some(answer) = e
                    .discard
                    .as_ref()
                    .and_then(|d| self.state.async_attempt(&d.input))
                {
                    let question = answer.question.clone();
                    self.touch_async_question(&question);
                }
                // the fold refuses a discard without its payload.
                if let Some(note) = discarded {
                    self.note(note);
                }
            }
            TYPE_COMPACT => {
                let c = e.compact.clone().unwrap_or_default();
                self.note(Note::Compact {
                    time: e.time,
                    summary: c.summary,
                    call: c.call,
                    tokens: (c.before_tokens, c.after_tokens),
                });
            }
            TYPE_CLOSE => {
                self.note(Note::Close { time: e.time });
            }
            _ => {}
        }
        Rest::Nothing
    }

    fn async_question(&mut self, e: &Event) {
        use crate::async_question::Record;
        match e.async_question.as_deref().expect("folded async question") {
            Record::Posted(post) => {
                let position = self.note(Note::AsyncQuestion {
                    id: post.id.clone(),
                });
                self.question_notes.insert(post.id.clone(), position);
            }
            Record::Operation(op) => {
                self.touch_async_question(&op.question);
                if op.input.is_some() {
                    self.resume(e.time);
                }
            }
            Record::Interrupted { input, .. } => {
                let id = self
                    .state
                    .async_attempt(input)
                    .expect("folded input")
                    .question
                    .clone();
                self.touch_async_question(&id);
            }
        }
    }

    fn touch_async_question(&mut self, id: &str) {
        if let Some(&(entry, item)) = self.question_notes.get(id) {
            self.changes.mark(entry, item);
        }
    }

    fn fork_provenance(&mut self, e: &Event) {
        if e.kind == crate::TYPE_FORK_CREATED {
            let Some(fork) = e.fork_created.as_deref() else {
                return;
            };
            let at = self.source(fork.seq);
            let note = Note::ForkCreated {
                time: e.time,
                fork: fork.clone(),
                anchor: at.map(|(_, item)| item),
            };
            if let Some((entry, Entry::Turn(turn))) =
                at.and_then(|(entry, _)| Some((entry, self.entries.get_mut(entry)?)))
            {
                turn.items.push(Item::Note(note));
                self.changes.mark(entry, Some(turn.items.len() - 1));
            } else {
                self.note(note);
            }
        } else if let Some(origin) = e.fork_origin.as_deref() {
            self.changes.mark(self.entries.len(), None);
            self.entries.push(Entry::Note(Note::ForkOrigin {
                time: e.time,
                origin: origin.clone(),
            }));
        }
    }

    /// Adds a final line the voice reports before the log records it; the
    /// recorded utterance with the same role and text takes its place.
    pub fn spoken(&mut self, time: Time, role: &str, text: &str) {
        let voice = Voice {
            action: VOICE_UTTERANCE.into(),
            role: role.into(),
            text: text.trim().into(),
            ..Voice::default()
        };
        // the log may have recorded the line first.
        let early = self.recorded.iter().position(|(at, v)| {
            v.role == voice.role && v.text.trim() == voice.text && (time - *at).abs() < RECORDED
        });
        if let Some(at) = early {
            self.recorded.remove(at);
            return;
        }
        self.pending += 1;
        self.note(Note::Voice {
            time,
            voice,
            pending: true,
            delegated: false,
            lasted: None,
        });
    }

    /// Whether the journal rendered by this fold contains this utterance.
    pub fn has_voice_line(&self, key: &crate::voice_room::LineKey) -> bool {
        self.room_lines.contains_key(key)
    }

    fn voice_event(&mut self, time: Time, voice: &Voice) {
        let legacy = voice.room.is_none() && voice.generation.is_none();
        let key = match (&voice.room, voice.generation, &voice.utterance_id) {
            (Some(room), Some(generation), Some(id)) if voice.action == VOICE_UTTERANCE => {
                crate::voice_room::LineKey::new(room, generation, id)
            }
            _ => None,
        };
        if let Some(&(entry, item)) = key.as_ref().and_then(|key| self.room_lines.get(key)) {
            if let Some(Note::Voice {
                voice: previous, ..
            }) = self.note_at_mut(entry, item)
                && previous != voice
            {
                previous.clone_from(voice);
                // the words of a voice line count in no summary
                self.changes.mark_neutral(entry, item);
            }
            return;
        }
        if legacy && voice.action == VOICE_UTTERANCE && self.pending > 0 && self.confirm(voice) {
            self.pending -= 1;
            return;
        }
        // a voice that ends and starts again with nothing between, as when
        // it moves or restarts, reads as one.
        if legacy
            && voice.action == VOICE_START
            && self.drop_last_note(|note| {
                matches!(note, Note::Voice { voice, .. } if voice.action == VOICE_END && voice.room.is_none() && voice.generation.is_none())
            })
        {
            return;
        }
        // one that ends with nothing said or done since it started is no
        // part of the conversation.
        if voice.action == VOICE_END
            && self.drop_last_note(|note| {
                matches!(note, Note::Voice { voice: start, .. } if start.action == VOICE_START
                    && start.room == voice.room
                    && start.generation == voice.generation)
            })
        {
            return;
        }
        let lasted = match voice.action.as_str() {
            VOICE_START => {
                self.voice_started = Some(time);
                None
            }
            VOICE_END => self.voice_started.map(|started| time - started),
            _ => None,
        };
        if legacy && voice.action == VOICE_UTTERANCE {
            if self.recorded.len() == RECORDED_LINES {
                self.recorded.remove(0);
            }
            self.recorded.push((time, voice.clone()));
        }
        let position = self.note(Note::Voice {
            time,
            voice: voice.clone(),
            pending: false,
            delegated: false,
            lasted,
        });
        if let Some(key) = key {
            self.room_lines.insert(key, position);
        }
    }

    /// Drops the last thing in the transcript when it is a note that
    /// `drops` names.
    fn drop_last_note(&mut self, drops: impl Fn(&Note) -> bool) -> bool {
        let last = self.entries.len().wrapping_sub(1);
        match self.entries.last_mut() {
            Some(Entry::Note(note)) if drops(note) => {
                self.entries.pop();
                self.changes.mark(self.entries.len(), None);
                true
            }
            Some(Entry::Turn(turn))
                if turn.end.is_none()
                    && matches!(turn.items.last(), Some(Item::Note(note)) if drops(note)) =>
            {
                turn.items.pop();
                self.changes.mark(last, Some(turn.items.len()));
                true
            }
            _ => false,
        }
    }

    /// Marks a pending line that `voice` records as recorded, searching
    /// from the end, where pending lines are.
    fn confirm(&mut self, voice: &Voice) -> bool {
        let text = voice.text.trim();
        let confirm = |note: &mut Note| match note {
            Note::Voice {
                voice: v, pending, ..
            } if *pending && v.role == voice.role && v.text == text => {
                *pending = false;
                true
            }
            _ => false,
        };
        for (at, entry) in self.entries.iter_mut().enumerate().rev() {
            let found = match entry {
                Entry::Setup(_) => None,
                Entry::Note(note) => confirm(note).then_some(None),
                Entry::Turn(turn) => {
                    turn.items
                        .iter_mut()
                        .enumerate()
                        .rev()
                        .find_map(|(item, it)| match it {
                            Item::Note(note) => confirm(note).then_some(Some(item)),
                            _ => None,
                        })
                }
            };
            if let Some(item) = found {
                self.changes.mark(at, item);
                return true;
            }
        }
        false
    }

    /// Records an event that could not even be decoded, and steps over it.
    pub fn unreadable(&mut self, seq: u64, message: String) {
        self.state.skip(seq);
        self.note(Note::Error(FoldError { seq, message }));
    }

    /// Frozen instruction discovery, including managed workspace readiness.
    pub fn instructions(&self) -> (&str, &[crate::InstructionSource]) {
        match self.entries.first() {
            Some(Entry::Setup(setup)) => (&setup.instructions, &setup.instruction_sources),
            _ => (
                &self.state.session.instructions,
                &self.state.session.instruction_sources,
            ),
        }
    }

    /// The skill catalog the agent was offered and its directory, from
    /// the volume setup once ready or from the session header.
    pub fn skills(&self) -> (&str, &[crate::Skill]) {
        let session = &self.state.session;
        match self.entries.first() {
            Some(Entry::Setup(setup)) => (&setup.path, &setup.skills),
            _ => (&session.cwd, &session.skills),
        }
    }

    /// The latest turn, found from the turn index rather than by walking
    /// back over the notes after it.
    pub fn last_turn(&self) -> Option<&Turn> {
        let turn = self
            .entries
            .get(self.turn_entries().next_back()?)
            .and_then(turn_of);
        // the index is pushed with each turn, and only notes are ever popped
        debug_assert!(turn.is_some(), "the turn index names a turn");
        turn
    }

    /// The turns, found from the turn index: the notes between them are
    /// not walked.
    pub fn indexed_turns(&self) -> impl Iterator<Item = &Turn> {
        self.turn_entries()
            .filter_map(|at| self.entries.get(at).and_then(turn_of))
    }

    /// The entries that are turns, in order, from the turn index.
    pub fn turn_entries(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.turn_models.iter().map(|(at, _)| *at)
    }

    pub fn turns(&self) -> impl DoubleEndedIterator<Item = &Turn> {
        self.entries.iter().filter_map(turn_of)
    }

    /// The subagent calls in log order: their entry, item, turn, and call.
    pub fn spawned(&self) -> impl Iterator<Item = (usize, usize, &Turn, &ToolCallItem)> {
        self.spawns.iter().filter_map(|spawn| {
            let turn = turn_of(self.entries.get(spawn.entry)?)?;
            let Item::Tool(tool) = turn.items.get(spawn.item)? else {
                return None;
            };
            Some((spawn.entry, spawn.item, turn, tool))
        })
    }

    pub fn turn_count(&self) -> usize {
        self.turn_models.len()
    }

    /// How many turns started at or before `entry`, which numbers a turn from one.
    pub fn turn_number(&self, entry: usize) -> usize {
        self.turn_models.partition_point(|(at, _)| *at <= entry)
    }

    fn note(&mut self, note: Note) -> (usize, Option<usize>) {
        let next = self.entries.len();
        let position = if let Some(turn) = open_turn(&mut self.entries) {
            let item = turn.items.len();
            turn.items.push(Item::Note(note));
            (next - 1, Some(item))
        } else {
            self.entries.push(Entry::Note(note));
            (next, None)
        };
        self.changes.mark(position.0, position.1);
        position
    }

    fn start_setup(&mut self, e: &Event) {
        let Some(session) = e.session.as_ref() else {
            return;
        };
        if let Some(volume) = &session.volume {
            let early = !volume.requested.is_empty();
            let sources = if early {
                &volume.requested
            } else {
                &volume.inputs
            };
            let inputs = describe_sources(sources);
            let commits = source_versions(&volume.inputs);
            self.changes.mark(self.entries.len(), None);
            self.entries.push(Entry::Setup(Box::new(Setup {
                start: e.time,
                end: None,
                repository: inputs,
                path: session.cwd.clone(),
                branch: if commits.is_empty() {
                    String::new()
                } else {
                    format!("ev/task/{}", session.id)
                },
                commit: if sources.is_empty() {
                    "no inputs".into()
                } else {
                    commits
                },
                sources: sources.clone(),
                resolved: (!early).then_some(e.time),
                skills: Vec::new(),
                instructions: String::new(),
                instruction_sources: Vec::new(),
                failed: false,
                error: None,
            })));
        }
    }

    fn update_setup(&mut self, e: &Event) {
        let Some(Entry::Setup(setup)) = self.entries.first_mut() else {
            return;
        };
        self.changes.mark(0, None);
        match e.kind.as_str() {
            crate::TYPE_WORKSPACE_READY => {
                if let Some(ready) = &e.workspace_ready {
                    setup.skills.clone_from(&ready.skills);
                    setup.instructions.clone_from(&ready.instructions);
                    setup
                        .instruction_sources
                        .clone_from(&ready.instruction_sources);
                    setup.end = Some(e.time);
                    setup.failed = false;
                    setup.error = None;
                }
            }
            crate::TYPE_WORKSPACE_SOURCES => {
                if let Some(sources) = &e.workspace_sources {
                    setup.repository = describe_sources(&sources.inputs);
                    setup.commit = source_versions(&sources.inputs);
                    if !setup.commit.is_empty() {
                        setup.branch = format!("ev/task/{}", self.state.session.id);
                    }
                    setup.sources.clone_from(&sources.inputs);
                    setup.resolved = Some(e.time);
                }
            }
            crate::TYPE_WORKSPACE_RETRY => {
                setup.start = e.time;
                setup.end = None;
                setup.failed = false;
                setup.error = None;
            }
            crate::TYPE_WORKSPACE_ERROR if e.workspace_error.is_some() => {
                setup.end = Some(e.time);
                setup.failed = true;
                setup.error = e.workspace_error.as_deref().cloned();
            }
            _ => {}
        }
    }

    fn start_turn(&mut self, start: Time, id: String, human_shell: bool) {
        self.turn_models.push((
            self.entries.len(),
            self.state.session.settings.model.clone(),
        ));
        let prompts = self.prompts.len();
        self.changes.mark(self.entries.len(), None);
        self.entries.push(Entry::Turn(Turn {
            id,
            human_shell,
            start,
            end: None,
            items: Vec::new(),
            calls: Vec::new(),
            prompts: prompts.saturating_sub(1)..prompts,
        }));
    }

    /// Adds a message, then settles the spawns and delegations it moved.
    fn message(&mut self, seq: u64, time: Time, m: Message) {
        let spawns = self.spawns.len();
        // a delivered report is no longer paused.
        let delivered = (!m.delegation.is_empty())
            .then(|| self.delegation_children.get(&m.delegation).copied())
            .flatten();
        self.add_message(seq, time, m);
        // a call that comes after its delegation shows it at once, so a
        // raw result never lands on a spawn that has a delegation.
        self.match_spawns(spawns, time);
        if let Some(k) = delivered {
            self.overlay_delegations(&[k], time, true);
        }
    }

    /// Shows a code-mode program's call as an ordinary call, after its
    /// parent; it records no model response.
    fn nested_call(&mut self, seq: u64, time: Time, c: &crate::CodeModeCall) {
        let entry = self.entries.len().saturating_sub(1);
        let Some(turn) = open_turn(&mut self.entries) else {
            return;
        };
        let item = turn.items.len();
        self.shells.register((entry, item), &c.call);
        turn.items.push(Item::Tool(ToolCallItem {
            message_seq: 0,
            time,
            call: c.call.clone(),
            result: None,
            recorded_approval: None,
            human_shell: false,
            child: None,
        }));
        self.changes.mark(entry, Some(item));
        self.nested.push(((entry, item), c.parent.clone()));
        self.set_source(seq, (entry, item));
    }

    fn nested_result(&mut self, seq: u64, time: Time, r: &crate::CodeModeResult) {
        let entry = self.entries.len().saturating_sub(1);
        let Some(turn) = open_turn(&mut self.entries) else {
            return;
        };
        let message = Message {
            role: ROLE_TOOL.into(),
            tool_call_id: r.call.clone(),
            text: r.text.clone(),
            failed: r.failed,
            interrupted: r.interrupted,
            facts: r.facts.clone(),
            run: r.run,
            attachments: r.attachments.clone(),
            ..Message::default()
        };
        let Some(item) = attach_result(turn, entry, &mut self.shells, seq, time, message) else {
            return;
        };
        self.changes.mark(entry, Some(item));
        self.set_source(seq, (entry, item));
    }

    fn evidence(&mut self, e: &Event) {
        if e.kind == crate::TYPE_THINKING
            && let Some(thinking) = e.thinking.as_deref()
        {
            self.thinking(e.seq, thinking);
        } else if e.kind == crate::TYPE_REASONING
            && self
                .last_thinking_end
                .take()
                .and_then(|seq| seq.checked_add(1))
                == Some(e.seq)
            && let Some(summary) = e.reasoning.as_deref()
            && let Some(text) = summary
                .text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
        {
            let entry = self.entries.len().wrapping_sub(1);
            let Some(turn) = open_turn(&mut self.entries).filter(|turn| turn.id == summary.turn)
            else {
                return;
            };
            let item = turn.items.len().wrapping_sub(1);
            // Legacy summaries carry no segment ID. Match the neighboring
            // end, ignoring only whitespace at the text's edges.
            if let Some(Item::Thinking {
                text: captured,
                verified_summary,
                ended: true,
                ..
            }) = turn.items.last_mut()
                && !*verified_summary
                && captured.trim() == text.trim()
            {
                *verified_summary = true;
                self.changes.mark(entry, Some(item));
            }
        } else if e.kind == crate::TYPE_DIAGRAM_REPAIR
            && let Some(repair) = &e.diagram_repair
            && let last = self.entries.len().wrapping_sub(1)
            && let Some(turn) = open_turn(&mut self.entries)
            && turn.id == repair.turn
        {
            turn.items
                .push(Item::Note(Note::DiagramRepair(repair.clone())));
            self.changes.mark(last, Some(turn.items.len() - 1));
        }
    }

    fn thinking(&mut self, seq: u64, thinking: &crate::Thinking) {
        // the fold counted this event, and a segment's first delta has no item.
        let first = matches!(thinking, crate::Thinking::Delta { .. })
            && self.state.thinking.as_ref().is_some_and(|s| s.events == 1);
        let entry = self.entries.len().wrapping_sub(1);
        let Some(turn) = open_turn(&mut self.entries) else {
            return;
        };
        let (_, segment) = thinking.identity();
        // this is the only place that adds a segment, so at most one matches.
        let found = (!first)
            .then(|| {
                turn.items.iter().rposition(
                    |item| matches!(item, Item::Thinking { segment: id, .. } if id == segment),
                )
            })
            .flatten();
        let index = match found {
            Some(index) => index,
            None if matches!(thinking, crate::Thinking::Delta { .. }) => {
                turn.items.push(Item::Thinking {
                    segment: segment.into(),
                    text: String::new(),
                    verified_summary: false,
                    duration_ms: None,
                    ended: false,
                    truncated: false,
                    interrupted: false,
                });
                turn.items.len() - 1
            }
            None => return,
        };
        self.changes.mark(entry, Some(index));
        if let Item::Thinking {
            text,
            duration_ms,
            ended,
            truncated,
            interrupted,
            ..
        } = &mut turn.items[index]
        {
            match thinking {
                crate::Thinking::Delta { delta, .. } => text.push_str(delta),
                crate::Thinking::End {
                    duration_ms: duration,
                    truncated: cut,
                    interrupted: stopped,
                    ..
                } => {
                    *duration_ms = *duration;
                    *ended = true;
                    *truncated = *cut;
                    *interrupted = *stopped;
                    self.last_thinking_end = Some(seq);
                }
            }
        }
    }

    fn set_source(&mut self, seq: u64, at: (usize, usize)) {
        if let Ok(seq) = usize::try_from(seq) {
            self.sources.resize(seq + 1, None);
            self.sources[seq] = Some(at);
        }
    }

    fn mail_receipt(&mut self, e: &Event) {
        if let Some(mail) = &e.mail {
            let position = self.note(Note::PeerMail {
                time: e.time,
                mail: mail.clone(),
                delivered: false,
            });
            self.mail_notes.insert(mail.id.clone(), position);
        }
    }

    fn note_at_mut(&mut self, entry: usize, item: Option<usize>) -> Option<&mut Note> {
        match (self.entries.get_mut(entry), item) {
            (Some(Entry::Note(note)), None) => Some(note),
            (Some(Entry::Turn(turn)), Some(i)) => match turn.items.get_mut(i) {
                Some(Item::Note(note)) => Some(note),
                _ => None,
            },
            _ => None,
        }
    }

    fn mail_delivery(&mut self, time: Time, m: &Message) {
        if let Some(&(entry, item)) = self.mail_notes.get(&m.mail) {
            let note = self.note_at_mut(entry, item);
            if let Some(Note::PeerMail { delivered, .. }) = note {
                *delivered = true;
                self.changes.mark(entry, item);
            }
        }
        if !m.mail.is_empty() && !self.mail_notes.contains_key(&m.mail) {
            self.note(Note::PeerMailHistory {
                time,
                text: m.text.clone(),
            });
        }
    }

    /// The item of the turn at `entry` that the message of `input` takes
    /// the place of, when it was said in that turn: what was said reads
    /// once, where it was said. A line from before the turn hides instead,
    /// as the message opens the turn.
    fn take_delegated_line(&mut self, input: &str, entry: usize) -> Option<usize> {
        let (line, item) = self.delegated_lines.remove(input)?;
        if line == entry {
            return item;
        }
        if let Some(Note::Voice { delegated, .. }) = self.note_at_mut(line, item) {
            *delegated = true;
            self.changes.mark_neutral(line, item);
        }
        None
    }

    fn add_message(&mut self, seq: u64, time: Time, m: Message) {
        self.mail_delivery(time, &m);
        // generated context and peer mail are not messages from the person.
        if m.planning
            || !m.skill.is_empty()
            || !m.delegation.is_empty()
            || !m.mail.is_empty()
            || m.voice
            || m.text.starts_with(crate::event::VOICE_HEADER)
        {
            return;
        }
        let entry = self.entries.len().saturating_sub(1);
        let said_at = self.take_delegated_line(&m.input, entry);
        let parent = &self.state.session.id;
        let voice = &self.voice;
        let Some(turn) = open_turn(&mut self.entries) else {
            return;
        };
        let has_text = !m.text.trim().is_empty();
        let mut source_item = match m.role.as_str() {
            ROLE_USER => Some(said_at.unwrap_or(turn.items.len())),
            ROLE_ASSISTANT if has_text || !m.tool_calls.is_empty() => Some(turn.items.len()),
            _ => None,
        };
        let input_seq = (!m.input.is_empty())
            .then(|| self.state.input_source(&m.input))
            .flatten();
        match m.role.as_str() {
            ROLE_USER => {
                let shown = own_words(voice, &m);
                let item = Item::User {
                    seq,
                    time,
                    text: shown.map(str::to_string).unwrap_or(m.text),
                    input: m.input,
                    from: m.from,
                    attachments: m.attachments,
                };
                match said_at {
                    Some(at) => turn.items[at] = item,
                    None => turn.items.push(item),
                }
                self.changes.mark(entry, source_item);
                self.touch_opening();
            }
            ROLE_TOOL => {
                source_item = attach_result(turn, entry, &mut self.shells, seq, time, m);
                if let Some(item) = source_item {
                    self.changes.mark(entry, Some(item));
                }
            }
            ROLE_ASSISTANT => {
                if !m.human_shell {
                    turn.calls.push(Response {
                        seq,
                        time,
                        item: source_item,
                        call: m.call,
                    });
                }
                self.changes.mark(entry, None);
                if has_text {
                    turn.items.push(Item::Assistant {
                        seq,
                        time,
                        text: m.text,
                        interrupted: m.interrupted,
                        commentary: m.phase == "commentary" && !m.interrupted && !m.human_shell,
                        marks: m.marks,
                    });
                    self.changes.mark(entry, Some(turn.items.len() - 1));
                }
                for call in m.tool_calls {
                    if call.name == crate::event::SUBAGENT_TOOL {
                        self.spawns.push(Spawn {
                            entry,
                            item: turn.items.len(),
                            ..Spawn::default()
                        });
                    }
                    self.shells.register((entry, turn.items.len()), &call);
                    turn.items.push(Item::Tool(ToolCallItem {
                        message_seq: if m.human_shell { 0 } else { seq },
                        time,
                        child: child(parent, &call),
                        call,
                        result: None,
                        recorded_approval: None,
                        human_shell: m.human_shell,
                    }));
                    self.changes.mark(entry, Some(turn.items.len() - 1));
                }
            }
            _ => {}
        }
        if let Some(item) = source_item {
            // the fold accepts only consecutive sequences, so this dense index
            // is bounded by the number of events, never by an untrusted cursor.
            self.set_source(seq, (entry, item));
            if let Some(input_seq) = input_seq.and_then(|seq| usize::try_from(seq).ok()) {
                self.sources[input_seq] = Some((entry, item));
            }
        }
    }

    fn delegation(&mut self, e: &Event) {
        let Some(change) = e.delegation.as_deref() else {
            return;
        };
        let last = self.state.delegations().len().wrapping_sub(1);
        match change.action.as_str() {
            "start" => {
                self.delegation_calls.insert(change.call.clone(), last);
                self.delegation_children.insert(change.child.clone(), last);
                self.start_delegation(last);
                self.overlay_delegations(&[last], e.time, false);
            }
            "update" => {
                if let Some(&k) = self.delegation_children.get(&change.child) {
                    self.overlay_delegations(&[k], e.time, false);
                }
            }
            "pause" => {
                self.paused = true;
                let undelivered = self.undelivered();
                self.overlay_delegations(&undelivered, e.time, true);
            }
            _ => {}
        }
    }

    /// Clears the pause marks after input that resumes the delegations;
    /// a compaction request resumes none, as [`State`] folds it.
    fn resume(&mut self, time: Time) {
        if self.paused && self.state.queue().last().is_some_and(|i| !i.compact) {
            self.paused = false;
            let undelivered = self.undelivered();
            self.overlay_delegations(&undelivered, time, true);
        }
    }

    /// The delegations whose calls show whether they are paused.
    fn undelivered(&self) -> Vec<usize> {
        let delegations = self.state.delegations().iter();
        delegations
            .enumerate()
            .filter_map(|(k, d)| (!d.delivered).then_some(k))
            .collect()
    }

    /// Binds delegation `k` to the calls that wait for it, and
    /// drops the link of each unowned call whose child it starts with.
    fn start_delegation(&mut self, k: usize) {
        let d = &self.state.delegations()[k];
        for &s in self.spawn_calls.get(&d.call).into_iter().flatten() {
            self.spawns[s].delegation.get_or_insert(k);
        }
        let prefixes = (0..=d.child.len()).filter(|&end| d.child.is_char_boundary(end));
        for end in prefixes {
            for s in self.linked.remove(&d.child[..end]).unwrap_or_default() {
                let spawn = &self.spawns[s];
                if spawn.delegation.is_none()
                    && let Some(tool) = tool_mut(&mut self.entries, spawn.entry, spawn.item)
                {
                    tool.child = None;
                    self.changes.mark(spawn.entry, Some(spawn.item));
                }
            }
        }
    }

    /// Shows the delegations in `changed` on their calls. `relabel` says
    /// the event changed only whether they are paused, which keeps their
    /// times.
    fn overlay_delegations(&mut self, changed: &[usize], time: Time, relabel: bool) {
        for &k in changed {
            let d = &self.state.delegations()[k];
            for &s in self.spawn_calls.get(&d.call).into_iter().flatten() {
                let spawn = &self.spawns[s];
                if spawn.delegation == Some(k)
                    && let Some(tool) = tool_mut(&mut self.entries, spawn.entry, spawn.item)
                    && overlay_spawn(d, tool, time, relabel)
                {
                    self.changes.mark(spawn.entry, Some(spawn.item));
                }
            }
        }
    }

    /// Matches the spawns from `from` on with the delegations so far: a
    /// spawn shows the delegation of its call, or drops its link to a
    /// child that a delegation of another call owns.
    fn match_spawns(&mut self, from: usize, time: Time) {
        for s in from..self.spawns.len() {
            let spawn = &mut self.spawns[s];
            let Some(tool) = tool_mut(&mut self.entries, spawn.entry, spawn.item) else {
                continue;
            };
            if let Some(&k) = self.delegation_calls.get(&tool.call.id) {
                spawn.delegation = Some(k);
                if overlay_spawn(&self.state.delegations()[k], tool, time, false) {
                    self.changes.mark(spawn.entry, Some(spawn.item));
                }
            } else if let Some(child) = &tool.child {
                let owned = self
                    .delegation_children
                    .range::<str, _>((Included(child.session.as_str()), Unbounded))
                    .next()
                    .is_some_and(|(c, _)| c.starts_with(&child.session));
                if owned {
                    tool.child = None;
                    self.changes.mark(spawn.entry, Some(spawn.item));
                } else {
                    let linked = self.linked.entry(child.session.clone()).or_default();
                    linked.push(s);
                }
            }
            let calls = self.spawn_calls.entry(tool.call.id.clone()).or_default();
            calls.push(s);
        }
    }

    fn approval(&mut self, e: &Event) {
        let Some(approval) = e.approval.as_deref().cloned() else {
            return;
        };
        if let Some((entry, turn)) = self
            .entries
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(at, entry)| Some((at, turn_of_mut(entry)?)))
        {
            if let Some(at) = approval_call(&turn.items, &approval) {
                set_recorded_approval(turn, at, &approval, None);
                self.changes.mark(entry, Some(at));
            }
            turn.items.push(Item::Approval {
                time: e.time,
                approval,
                decision: None,
                decided: None,
            });
            self.changes.mark(entry, Some(turn.items.len() - 1));
        }
    }

    fn decision(&mut self, e: &Event) {
        let Some(decision) = e.decision.as_deref() else {
            return;
        };
        for (entry, turn) in self
            .entries
            .iter_mut()
            .enumerate()
            .rev()
            .filter_map(|(at, entry)| Some((at, turn_of_mut(entry)?)))
        {
            if let Some(at) = turn.items.iter().rposition(|item| {
                matches!(item, Item::Approval { approval, .. } if approval.id == decision.approval)
            }) {
                let Item::Approval { approval, decision: slot, decided, .. } = &mut turn.items[at] else {
                    unreachable!();
                };
                let approval = approval.clone();
                *slot = Some(decision.clone());
                *decided = Some(e.time);
                self.changes.mark(entry, Some(at));
                if let Some(call) = approval_call(&turn.items[..at], &approval) {
                    set_recorded_approval(turn, call, &approval, Some(decision));
                    self.changes.mark(entry, Some(call));
                }
                return;
            }
        }
    }

    fn question(&mut self, e: &Event) {
        let Some(question) = e.question.as_deref().cloned() else {
            return;
        };
        let entry = self.entries.len().wrapping_sub(1);
        if let Some(turn) = open_turn(&mut self.entries) {
            // a card can supersede a tool result that viewers already show
            if let Some((at, tool)) =
                turn.items
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(at, item)| match item {
                        Item::Tool(tool) if tool.call.id == question.call_id => Some((at, tool)),
                        _ => None,
                    })
                && tool.call.name == "ask"
                && tool
                    .result
                    .as_ref()
                    .is_some_and(|r| r.failed || r.skipped || r.interrupted)
            {
                self.changes.mark(entry, Some(at));
            }
            turn.items.push(Item::Question {
                time: e.time,
                question,
                answer: None,
            });
            self.changes.mark(entry, Some(turn.items.len() - 1));
        }
    }

    fn answer(&mut self, e: &Event) {
        let Some(answer) = e.answer.as_deref().cloned() else {
            return;
        };
        let entry = self.entries.len().wrapping_sub(1);
        let Some(turn) = open_turn(&mut self.entries) else {
            return;
        };
        for (at, item) in turn.items.iter_mut().enumerate().rev() {
            if let Item::Question {
                question,
                answer: slot,
                ..
            } = item
                && question.id == answer.question
            {
                *slot = Some(answer);
                self.changes.mark(entry, Some(at));
                return;
            }
        }
    }

    fn end_turn(&mut self, time: Time, end: TurnEnd) {
        let entry = self.entries.len().wrapping_sub(1);
        if let Some(turn) = open_turn(&mut self.entries) {
            self.changes.mark(entry, None);
            if turn.calls.is_empty() && !has_own_prompt(turn, &self.prompts) {
                turn.prompts.end = turn.prompts.start;
            }
            for (at, item) in turn.items.iter_mut().enumerate() {
                if let Item::Thinking {
                    ended: false,
                    interrupted,
                    ..
                } = item
                {
                    *interrupted = true;
                    self.changes.mark(entry, Some(at));
                }
            }
            turn.end = Some((time, end));
        }
    }
}

/// How long a recorded utterance waits for the line heard from the voice,
/// and how many wait at most.
const RECORDED: chrono::TimeDelta = chrono::TimeDelta::seconds(60);
const RECORDED_LINES: usize = 8;

/// The log records a line just before its delegation, but a running
/// turn can add items or end between the two records. Bound both the
/// number of entries and the total number of turn items searched.
const DELEGATED_WITHIN: usize = 8;

/// Where the person said `words`, when that is the last thing they said:
/// an entry and, for a line inside a turn, its item.
fn delegated_line(entries: &[Entry], words: &str) -> Option<(usize, Option<usize>)> {
    let said = |note: &Note| match note {
        Note::Voice { voice, .. }
            if voice.action == VOICE_UTTERANCE && voice.role == crate::ROLE_USER =>
        {
            Some(voice.text.trim() == words)
        }
        _ => None,
    };
    let mut items_left = DELEGATED_WITHIN;
    for (at, entry) in entries.iter().enumerate().rev().take(DELEGATED_WITHIN) {
        match entry {
            Entry::Note(note) => {
                if let Some(same) = said(note) {
                    return same.then_some((at, None));
                }
            }
            Entry::Turn(turn) => {
                for (i, item) in turn.items.iter().enumerate().rev() {
                    // do not match older words past an unchecked item.
                    if items_left == 0 {
                        return None;
                    }
                    items_left -= 1;
                    if let Item::Note(note) = item
                        && let Some(same) = said(note)
                    {
                        return same.then_some((at, Some(i)));
                    }
                }
                turn.end.as_ref()?;
            }
            Entry::Setup(_) => {}
        }
    }
    None
}

/// The person's own words for a user message that carries more, if it does.
fn own_words<'a>(voice: &'a HashMap<String, VoiceInput>, m: &'a Message) -> Option<&'a str> {
    if m.from == crate::WorkInput::Schedule {
        Some(crate::scheduled_instruction(&m.text))
    } else {
        spoken(voice, m)
    }
}

/// The person's own words for a user message that delegates from voice,
/// which the model reads wrapped in context.
fn spoken<'a>(voice: &'a HashMap<String, VoiceInput>, m: &Message) -> Option<&'a str> {
    (!m.input.is_empty())
        .then(|| voice.get(&m.input))
        .flatten()
        .map(|v| v.human.trim())
        .filter(|h| !h.is_empty())
}

/// Shows delegation `d` on the subagent call that started it. The
/// result is rebuilt only when the delegation shows something new, so
/// it keeps the time of the child's last change: an unrelated event
/// leaves it alone. It returns whether the call changed.
fn overlay_spawn(
    d: &crate::DelegationState,
    tool: &mut ToolCallItem,
    time: Time,
    relabel: bool,
) -> bool {
    #[cfg(test)]
    tests::VISITS.set(tests::VISITS.get() + 1);
    let mut changed = false;
    if tool
        .child
        .as_ref()
        .is_none_or(|c| c.session != d.child || c.machine != d.machine)
    {
        tool.child = Some(Child {
            session: d.child.clone(),
            machine: d.machine.clone(),
        });
        changed = true;
    }
    match &mut tool.result {
        Some(result) if shows(result, d) => {}
        result => {
            // a pause mark comes and goes without a change to the child.
            let time = match result {
                Some(old) if relabel && old.seq == 0 => old.time,
                _ => time,
            };
            changed = true;
            *result = Some(ToolResult {
                seq: 0,
                time,
                text: d.call_text(),
                failed: d.status == crate::TURN_FAILED,
                interrupted: d.status == crate::TURN_INTERRUPTED,
                skipped: false,
                facts: None,
                run: None,
                attachments: None,
            });
        }
    }
    changed
}

/// Whether `result` is what [`overlay_spawn`] makes of `d`, its time
/// aside.
fn shows(result: &ToolResult, d: &crate::DelegationState) -> bool {
    d.is_call_text(&result.text)
        && result.failed == (d.status == crate::TURN_FAILED)
        && result.interrupted == (d.status == crate::TURN_INTERRUPTED)
        && result.facts.is_none()
        && result.run.is_none()
}

fn turn_of(entry: &Entry) -> Option<&Turn> {
    match entry {
        Entry::Turn(turn) => Some(turn),
        Entry::Setup(_) | Entry::Note(_) => None,
    }
}

/// A relayed record names a different session's call, even when ids coincide.
pub fn approval_call(items: &[Item], approval: &Approval) -> Option<usize> {
    if approval.delegation.is_empty() && !approval.call_id.is_empty() {
        items.iter().rposition(|item| {
            matches!(item, Item::Tool(tool) if tool.call.id == approval.call_id
                && (approval.tool.is_empty() || tool.call.name == approval.tool))
        })
    } else {
        None
    }
}

fn set_recorded_approval(
    turn: &mut Turn,
    at: usize,
    approval: &Approval,
    decision: Option<&Decision>,
) {
    let Item::Tool(tool) = &mut turn.items[at] else {
        return;
    };
    let (outcome, reason) = match decision {
        Some(decision) if decision.approved => ("Approved", decision.reason.as_str()),
        Some(decision) => ("Denied", decision.reason.as_str()),
        None => ("Approval requested (historical)", ""),
    };
    let detail = if reason.is_empty() {
        approval.effect.as_str()
    } else {
        reason
    };
    let detail = detail.lines().next().unwrap_or_default().trim();
    tool.recorded_approval = Some(if detail.is_empty() {
        outcome.into()
    } else {
        format!("{outcome}: {detail}").into_boxed_str()
    });
}

fn tool_mut(entries: &mut [Entry], entry: usize, item: usize) -> Option<&mut ToolCallItem> {
    match turn_of_mut(entries.get_mut(entry)?)?.items.get_mut(item)? {
        Item::Tool(tool) => Some(tool),
        _ => None,
    }
}

fn turn_of_mut(entry: &mut Entry) -> Option<&mut Turn> {
    match entry {
        Entry::Turn(turn) => Some(turn),
        Entry::Setup(_) | Entry::Note(_) => None,
    }
}

fn open_turn(entries: &mut [Entry]) -> Option<&mut Turn> {
    match entries.last_mut() {
        Some(Entry::Turn(turn)) if turn.end.is_none() => Some(turn),
        _ => None,
    }
}

/// Whether a turn's range of prompts opens with a record of its own.
fn has_own_prompt(turn: &Turn, prompts: &[(u64, Time, std::sync::Arc<crate::Prompt>)]) -> bool {
    prompts
        .get(turn.prompts.start)
        .is_some_and(|(_, _, prompt)| prompt.turn == turn.id)
}

fn attach_result(
    turn: &mut Turn,
    entry: usize,
    shells: &mut crate::Shells,
    seq: u64,
    time: Time,
    m: Message,
) -> Option<usize> {
    let result = ToolResult {
        seq,
        time,
        text: m.text,
        failed: m.failed,
        interrupted: m.interrupted,
        skipped: m.skipped,
        facts: m.facts,
        run: m.run,
        attachments: (!m.attachments.is_empty()).then(|| Box::new(m.attachments)),
    };
    for (index, item) in turn.items.iter_mut().enumerate().rev() {
        if let Item::Tool(tool) = item
            && tool.call.id == m.tool_call_id
            && tool.result.is_none()
        {
            shells.result((entry, index), seq, &tool.call, &result);
            tool.result = Some(result);
            return Some(index);
        }
    }
    None
}

/// The session a subagent call names, or the id derived for a new task.
fn child(parent: &str, call: &ToolCall) -> Option<Child> {
    if call.name != crate::event::SUBAGENT_TOOL {
        return None;
    }
    let argument = |key: &str| {
        call.arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let named = argument("session");
    // a call that names a session waits on that child again, as
    // subagent.Run does, whatever its task says.
    let session = if named.is_empty() {
        let task = argument("task");
        let sessions_empty = match call.arguments.get("sessions") {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::Array(sessions)) => sessions.is_empty(),
            Some(_) => false,
        };
        // waits and rejected task shapes must not invent a child.
        if task.trim().is_empty()
            || task.len() > 32768
            || !argument("action").is_empty()
            || !sessions_empty
        {
            return None;
        }
        child_id(parent, &call.id)
    } else {
        named
    };
    Some(Child {
        session,
        machine: argument("machine"),
    })
}

/// The id of the session that the parent's tool call starts, as
/// `event.ChildID` derives it.
pub fn child_id(parent: &str, call: &str) -> String {
    crate::event::derived_id(&[parent.as_bytes(), b"/", call.as_bytes()])
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::{Value, json};

    use super::*;

    thread_local! {
        /// How many times a delegation was shown on a call.
        pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn source_labels_trim_only_their_trailing_separators() {
        let inputs = [
            crate::VolumeInput {
                name: "code".into(),
                repository: "/repo#".into(),
                ..Default::default()
            },
            crate::VolumeInput {
                name: "notes".into(),
                volume: "v".into(),
                path: "docs/案//".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            describe_sources(&inputs),
            "code=git:/repo, notes=volume:v/docs/案"
        );
    }

    #[test]
    fn source_versions_omit_missing_revisions_and_keep_input_order() {
        let inputs = [
            crate::VolumeInput {
                name: "code".into(),
                commit: "abc".into(),
                ..Default::default()
            },
            crate::VolumeInput::default(),
            crate::VolumeInput {
                name: "issue".into(),
                github_issue: "example#1".into(),
                volume: "v".into(),
                ..Default::default()
            },
        ];
        assert_eq!(source_versions(&inputs), "code@abc, issue@v");
    }

    /// Overlays the delegations on every tool call, as before.
    fn walk_all(entries: &mut [Entry], delegations: &[crate::DelegationState], time: Time) {
        for entry in entries {
            let Entry::Turn(turn) = entry else { continue };
            for item in &mut turn.items {
                if let Item::Tool(tool) = item {
                    overlay(delegations, tool, time);
                }
            }
        }
    }

    /// What delegations did to one tool call before the transcript kept
    /// where the subagent calls are.
    fn overlay(delegations: &[crate::DelegationState], tool: &mut ToolCallItem, time: Time) {
        let Some(d) = delegations.iter().find(|d| d.call == tool.call.id) else {
            if tool.child.as_ref().is_some_and(|child| {
                delegations
                    .iter()
                    .any(|d| d.child.starts_with(&child.session))
            }) {
                tool.child = None;
            }
            return;
        };
        tool.child = Some(Child {
            session: d.child.clone(),
            machine: d.machine.clone(),
        });
        tool.result = Some(ToolResult {
            seq: 0,
            time,
            text: d.call_text(),
            failed: d.status == crate::TURN_FAILED,
            interrupted: d.status == crate::TURN_INTERRUPTED,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        });
    }

    fn event(seq: usize, kind: &str, payload: Value) -> Event {
        let mut e = json!({"seq": seq, "time": format!("2026-10-18T10:{:02}:{:02}Z", seq / 60, seq % 60), "type": kind});
        e[kind.replace('.', "_")] = payload;
        serde_json::from_value(e).unwrap()
    }

    #[test]
    fn whitespace_assistant_has_no_row_source_or_response_pointer() {
        let mut transcript = Transcript::default();
        for (seq, (kind, payload)) in [
            ("session", json!({"id":"session"})),
            ("turn.start", json!({"id":"turn"})),
            ("message", json!({"role":"assistant","text":" \n\t"})),
        ]
        .into_iter()
        .enumerate()
        {
            transcript.push(&event(seq + 1, kind, payload));
        }
        let Entry::Turn(turn) = transcript.entries.last().unwrap() else {
            panic!()
        };
        assert_eq!(turn.items, [] as [Item; 0]);
        assert_eq!(turn.calls[0].item, None);
        assert_eq!(transcript.source(3), None);
    }

    #[test]
    fn whitespace_assistant_keeps_tool_source_and_meaningful_text_unchanged() {
        let events = [
            event(1, "session", json!({"id":"s"})),
            event(2, "turn.start", json!({"id":"t"})),
            event(
                3,
                "message",
                json!({"role":"assistant","text":" \n","tool_calls":[{"id":"c","name":"read_file","arguments":{}}]}),
            ),
            event(
                4,
                "message",
                json!({"role":"tool","tool_call_id":"c","text":"result"}),
            ),
            event(
                5,
                "message",
                json!({"role":"assistant","text":" \nmeaningful \t"}),
            ),
        ];
        let t = Transcript::from_events(&events);
        let turn = t.turns().next().unwrap();
        assert_eq!(turn.items.len(), 2);
        assert!(
            matches!(&turn.items[0],Item::Tool(tool) if tool.result.as_ref().unwrap().text == "result")
        );
        assert!(
            matches!(&turn.items[1],Item::Assistant { text, .. } if text == " \nmeaningful \t")
        );
        assert_eq!(turn.calls[0].item, Some(0));
        assert_eq!(turn.calls[1].item, Some(1));
        assert_eq!(t.source(3), Some((0, 0)));
        assert_eq!(t.source(4), Some((0, 0)));
    }

    #[test]
    fn parallel_results_retain_completion_sequence_with_equal_timestamps() {
        for nested in [false, true] {
            let mut transcript = Transcript::default();
            let time = Time::default();
            let mut values = vec![
                ("session", json!({"id":"session"})),
                ("turn.start", json!({"id":"turn"})),
            ];
            if nested {
                values.push(("message", json!({"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{}}]})));
                for (recipe, id) in [(0, "a"), (1, "b")] {
                    values.push(("codemode.call", json!({"parent":"outer","call":{"id":id,"name":"read_file","arguments":{"path":"file"}},
                        "deferred":{"recipe":recipe,"stage":0,"demanded_at":time}})));
                }
            } else {
                values.push((
                    "message",
                    json!({"role":"assistant","tool_calls":[
                        {"id":"a","name":"read_file","arguments":{"path":"file"}},
                        {"id":"b","name":"read_file","arguments":{"path":"file"}}
                    ]}),
                ));
            }
            for (id, start) in [("b", 2), ("a", 8)] {
                let facts = json!({"read":{"path":"file","start":start,"end":start+1}});
                values.push(if nested {
                    (
                        "codemode.result",
                        json!({"parent":"outer","call":id,"text":id,"facts":facts}),
                    )
                } else {
                    (
                        "message",
                        json!({"role":"tool","tool_call_id":id,"facts":facts}),
                    )
                });
            }
            let total = values.len() as u64;
            for (index, (kind, payload)) in values.into_iter().enumerate() {
                let mut e = event(index + 1, kind, payload);
                e.time = time;
                transcript.push(&e);
            }
            let Entry::Turn(turn) = transcript.entries.last().unwrap() else {
                panic!("expected turn");
            };
            let results: Vec<_> = turn
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Tool(tool) if tool.call.name == "read_file" => {
                        Some((tool.call.id.as_str(), tool.result.as_ref().unwrap()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(results.len(), 2);
            assert_eq!(results[0].0, "a");
            assert_eq!(results[0].1.seq, total);
            assert_eq!(results[1].0, "b");
            assert_eq!(results[1].1.seq, total - 1);
            if nested {
                assert_eq!(results[0].1.text, "a");
                assert_eq!(results[1].1.text, "b");
                assert_eq!(
                    transcript.parent(transcript.entries.len() - 1, 1),
                    Some("outer")
                );
                assert_eq!(
                    transcript.parent(transcript.entries.len() - 1, 2),
                    Some("outer")
                );
            }
            assert_eq!(results[0].1.time, results[1].1.time);
            assert_eq!(
                results[0]
                    .1
                    .facts
                    .as_ref()
                    .unwrap()
                    .read
                    .as_ref()
                    .unwrap()
                    .start,
                8
            );
        }
    }

    #[test]
    fn diagram_repair_feedback_counts_once_for_compaction() {
        use sha2::{Digest, Sha256};
        let target = format!("{:x}", Sha256::digest(b"broken diagram"));
        let repair = json!({"turn":"t", "target":target, "block":1,
            "language":"svg", "attempt":1, "status":"requested",
            "diagnostic":"bad element", "source":"<svg>"});
        let mut outcome = repair.clone();
        outcome["status"] = json!("corrected");
        let log = vec![
            event(1, "session", json!({"id":"s", "cwd":"/tmp"})),
            event(2, "turn.start", json!({"id":"t"})),
            event(
                3,
                "message",
                json!({"role":"assistant", "text":"broken diagram"}),
            ),
            event(4, "diagram.repair", repair.clone()),
            event(
                5,
                "message",
                json!({"role":"assistant", "text":"correct diagram"}),
            ),
            event(6, "diagram.repair", outcome),
            event(7, "compact", json!({"start":3,"summary":"repaired"})),
        ];
        let mut state = crate::State::default();
        for e in &log {
            state.apply(e).expect("valid repair and compaction");
        }
        // duplicate requests, unknown outcomes, and optional malformed payloads
        // must not shift model-history boundaries.
        let mut log = log;
        for payload in [
            repair,
            json!({"status":"requested"}),
            json!({"attempt":"bad"}),
        ] {
            log.push(event(log.len() + 1, "diagram.repair", payload));
        }
        let borrowed = Transcript::from_events(&log);
        let mut owned = Transcript::default();
        for e in log {
            owned.push_owned(Box::new(e));
        }
        assert_eq!(state.messages, 3);
        assert_eq!(borrowed.state.messages, 3);
        assert_eq!(owned.state.messages, 3);
        assert_eq!(borrowed.state.compact.start, 3);
        assert_eq!(owned.state.compact, borrowed.state.compact);
        assert_eq!(owned.entries, borrowed.entries);
        assert!(
            !borrowed
                .turns()
                .flat_map(|t| &t.items)
                .any(|i| matches!(i, Item::User { .. } | Item::Note(Note::Error(_))))
        );
    }

    #[test]
    fn diagram_repair_notes_are_local_and_never_fixing_after_turn_end() {
        let mut transcript = Transcript::default();
        transcript.push(&event(1, "session", json!({"id":"s", "cwd":"/tmp"})));
        transcript.push(&event(2, "turn.start", json!({"id":"t"})));
        let payload = json!({"turn":"t", "target":"abc", "block":1,
            "language":"mermaid", "attempt":1, "status":"requested",
            "diagnostic":"expected arrow", "source":"graph TD; A - B"});
        transcript.push(&event(3, "diagram.repair", payload.clone()));
        let turn = transcript.turns().next().unwrap();
        let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
            panic!("not a note")
        };
        assert_eq!(repair.source, "graph TD; A - B");
        assert_eq!(turn.diagram_repair_status(repair), "requested");
        transcript.push(&event(
            4,
            "turn.end",
            json!({"id":"t", "status":"interrupted"}),
        ));
        let turn = transcript.turns().next().unwrap();
        let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
            panic!()
        };
        assert_eq!(turn.diagram_repair_status(repair), "interrupted");
        // stale callbacks and malformed optional evidence do not create messages.
        transcript.push(&event(5, "diagram.repair", payload));
        transcript.push(&event(6, "diagram.repair", json!({"attempt":"bad"})));
        assert_eq!(transcript.turns().next().unwrap().items.len(), 1);
    }

    #[test]
    fn diagram_repair_outcomes_resolve_only_the_matching_request() {
        let mut transcript = Transcript::default();
        transcript.push(&event(1, "session", json!({"id":"s", "cwd":"/tmp"})));
        transcript.push(&event(2, "turn.start", json!({"id":"t"})));
        for (seq, status) in [(3, "requested"), (4, "corrected")] {
            transcript.push(&event(
                seq,
                "diagram.repair",
                json!({"turn":"t",
                "target":"abc", "block":1, "language":"svg", "attempt":1,
                "status":status, "diagnostic":"bad element"}),
            ));
        }
        let turn = transcript.turns().next().unwrap();
        assert_eq!(turn.items.len(), 2);
        let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
            panic!()
        };
        assert_eq!(turn.diagram_repair_status(repair), "resolved");
        assert_eq!(transcript.state.messages, 0);
    }

    #[test]
    fn diagram_repair_replay_is_append_only_and_forward_compatible() {
        let mut log = vec![
            event(1, "session", json!({"id":"s", "cwd":"/tmp"})),
            event(2, "turn.start", json!({"id":"t"})),
        ];
        for (i, status) in ["requested", "corrected", "stopped", "unavailable", "future"]
            .iter()
            .enumerate()
        {
            log.push(event(
                i + 3,
                "diagram.repair",
                json!({"turn":"t", "target":"abc",
                "block":1, "attempt":1, "language":"svg", "status":status, "new_field":true}),
            ));
        }
        log.push(event(8, "future.event", json!({"anything":true})));
        log.push(event(9, "diagram.repair", json!({"status":"requested"})));
        log.push(event(
            10,
            "diagram.repair",
            json!({"turn":"other", "target":"abc",
            "block":1, "attempt":1, "language":"svg", "status":"requested"}),
        ));
        let borrowed = Transcript::from_events(&log);
        let mut owned = Transcript::default();
        for event in log {
            owned.push_owned(Box::new(event));
        }
        assert_eq!(owned.entries, borrowed.entries);
        let turn = borrowed.turns().next().unwrap();
        assert_eq!(turn.items.len(), 5);
        let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
            panic!()
        };
        let mut unmatched = (**repair).clone();
        unmatched.attempt = 2;
        assert_eq!(turn.diagram_repair_status(&unmatched), "requested");
        unmatched.attempt = 1;
        unmatched.target = "different".into();
        assert_eq!(turn.diagram_repair_status(&unmatched), "requested");
        assert_eq!(borrowed.state.messages, 0);
    }

    #[test]
    fn tool_result_preserves_attachments_on_replay() {
        let log = vec![
            event(1, "session", json!({"id": "s", "cwd": "/tmp"})),
            event(2, "turn.start", json!({"id": "t"})),
            event(
                3,
                "message",
                json!({"role": "assistant", "tool_calls": [
                    {"id": "shot", "name": "browser", "arguments": {}}
                ]}),
            ),
            event(
                4,
                "message",
                json!({"role": "tool", "tool_call_id": "shot",
                "text": "Captured", "attachments": [{"ref": "abc", "name": "Screenshot",
                "mime": "image/png", "width": 800, "height": 600, "size": 123}]}),
            ),
        ];
        let transcript = Transcript::from_events(&log);
        let Entry::Turn(turn) = transcript
            .entries
            .iter()
            .find(|e| matches!(e, Entry::Turn(_)))
            .unwrap()
        else {
            panic!("turn")
        };
        let Item::Tool(tool) = &turn.items[0] else {
            panic!("tool")
        };
        let attachments = tool.result.as_ref().unwrap().attachments.as_ref().unwrap();
        assert_eq!(attachments[0].reference, "abc");
        assert_eq!(attachments[0].width, 800);
        assert_eq!(attachments[0].name, "Screenshot");
        assert_eq!(attachments[0].height, 600);
        assert_eq!(attachments[0].mime, "image/png");
        assert_eq!(attachments[0].size, 123);
        let mut owned = Transcript::default();
        for e in &log {
            owned.push_owned(Box::new(e.clone()));
        }
        assert_eq!(owned.entries, transcript.entries);
        let mut plain = log;
        plain[3].message.as_mut().unwrap().attachments.clear();
        let plain = Transcript::from_events(&plain);
        let Entry::Turn(turn) = plain.entries.last().unwrap() else {
            panic!("turn")
        };
        let Item::Tool(tool) = &turn.items[0] else {
            panic!("tool")
        };
        assert!(tool.result.as_ref().unwrap().attachments.is_none());
    }

    /// Subagent calls among other tools over several turns: children
    /// that start, update, and end, a call that continues a child by a
    /// prefix of its id, and a result of each spawn.
    fn delegations_log() -> Vec<Event> {
        let mut log = vec![json!(["session", {"id": "parent", "cwd": "/tmp"}])];
        for turn in 0..4 {
            let call = format!("spawn{turn}");
            let child = child_id("parent", &call);
            log.extend([
                json!(["turn.start", {"id": format!("t{turn}")}]),
                json!(["message", {"role": "assistant", "tool_calls": [
                    {"id": format!("sh{turn}"), "name": "shell", "arguments": {"command": "ls"}},
                    {"id": call, "name": "subagent", "arguments": {"task": "work"}},
                    {"id": format!("again{turn}"), "name": "subagent",
                        "arguments": {"session": child_id("parent", "spawn0")[..8]}},
                ]}]),
                json!(["message", {"role": "tool", "tool_call_id": format!("sh{turn}"), "text": "ok"}]),
                // overlays the spawn before its own delegation exists.
                json!(["delegation", {"action": "pause"}]),
                json!(["delegation", {"action": "start", "child": child, "call": call,
                    "task": "work", "permissions": "ask", "status": "starting"}]),
                json!(["message", {"role": "tool", "tool_call_id": call, "text": "handle"}]),
                json!(["delegation", {"action": "update", "child": child, "status": "running"}]),
                json!(["delegation", {"action": "update", "child": child, "status": "running",
                    "machine": "xps"}]),
                json!(["turn.end", {"id": format!("t{turn}"), "status": "done"}]),
            ]);
            if turn < 3 {
                log.push(json!(["delegation", {"action": "update", "child": child,
                    "status": "done", "text": format!("result {turn}")}]));
            }
        }
        // a pause, input that resumes, and the last child ending and
        // delivered after another pause.
        let last = child_id("parent", "spawn3");
        log.extend([
            json!(["delegation", {"action": "pause"}]),
            json!(["delegation", {"action": "update", "child": last, "status": "unreachable"}]),
            json!(["input", {"id": "in", "text": "go on", "mode": "queue"}]),
            json!(["turn.start", {"id": "t4"}]),
            json!(["delegation", {"action": "pause"}]),
            json!(["delegation", {"action": "update", "child": last, "status": "done",
                "text": "result 3"}]),
            // a delivered report is no longer paused.
            json!(["message", {"role": "user", "delegation": last,
                "text": format!("Subagent {last} on xps (done):\nresult 3")}]),
            // a delegation that starts before its call's row, and a row
            // that reuses the first spawn's call id.
            json!(["delegation", {"action": "start", "child": child_id("parent", "late"),
                "call": "late", "task": "work", "permissions": "ask", "status": "starting"}]),
            json!(["message", {"role": "assistant", "tool_calls": [
                {"id": "late", "name": "subagent", "arguments": {"task": "work"}},
                {"id": "spawn0", "name": "subagent", "arguments": {"task": "work"}},
            ]}]),
            json!(["message", {"role": "tool", "tool_call_id": "late", "text": "handle"}]),
            json!(["message", {"role": "tool", "tool_call_id": "spawn0", "text": "boom",
                "failed": true}]),
        ]);
        log.into_iter()
            .enumerate()
            .map(|(i, v)| event(i + 1, v[0].as_str().unwrap(), v[1].clone()))
            .collect()
    }

    #[test]
    fn peer_mail_payload_survives_event_decode() {
        let mail = json!({"id":"mail-1", "key":"k", "from":{"session":"sender"}, "to":{"session":"recipient"}, "text":"hello"});
        let e = event(1, "mail", mail.clone());
        assert_eq!(serde_json::to_value(e).unwrap()["mail"], mail);
    }

    #[test]
    fn peer_mail_receipt_is_updated_by_delivery() {
        let events = vec![
            event(1, "session", json!({"id":"s"})),
            event(
                2,
                "mail",
                json!({"id":"m", "key":"k", "from":{"session":"sender"}, "to":{"session":"s"}, "text":"hello"}),
            ),
            event(3, "turn.start", json!({"id":"t"})),
            event(
                4,
                "message",
                json!({"role":"user", "mail":"m", "text":"attributed note"}),
            ),
        ];
        let before = Transcript::from_events(events[..2].iter());
        assert!(matches!(
            &before.entries[0],
            Entry::Note(Note::PeerMail {
                delivered: false,
                ..
            })
        ));
        let after = Transcript::from_events(&events);
        assert!(matches!(
            &after.entries[0],
            Entry::Note(Note::PeerMail {
                delivered: true,
                ..
            })
        ));
        assert!(matches!(&after.entries[1], Entry::Turn(turn) if turn.items.is_empty()));
        let mut owned = Transcript::default();
        for event in events {
            owned.push_owned(Box::new(event));
        }
        assert_eq!(after.entries, owned.entries);
    }

    #[test]
    fn orphaned_peer_delivery_remains_visible_as_history() {
        let events = vec![
            event(1, "session", json!({"id":"s"})),
            event(2, "turn.start", json!({"id":"t"})),
            event(
                3,
                "message",
                json!({"role":"user", "mail":"m", "text":"attributed historical note"}),
            ),
        ];
        let transcript = Transcript::from_events(&events);
        assert!(
            matches!(&transcript.entries[0], Entry::Turn(turn) if matches!(&turn.items[0], Item::Note(Note::PeerMailHistory { text, .. }) if text == "attributed historical note"))
        );
    }

    /// `entries` with the time of each delegation's result cleared.
    fn untimed(entries: &[Entry]) -> Vec<Entry> {
        let mut entries = entries.to_vec();
        for entry in &mut entries {
            let Entry::Turn(turn) = entry else { continue };
            for item in &mut turn.items {
                if let Item::Tool(ToolCallItem {
                    result: Some(result),
                    ..
                }) = item
                    && result.seq == 0
                {
                    result.time = Time::default();
                }
            }
        }
        entries
    }

    #[test]
    fn delegations_overlay_as_a_walk_of_every_call_does() {
        let mut t = Transcript::default();
        for e in delegations_log() {
            t.push(&e);
            // after every event, whatever overlays it ran, a walk of
            // every call with the state's delegations changes nothing.
            // the walk stamps the event's time; the spawns keep the time
            // of the child's last change.
            let mut walked = t.entries.clone();
            walk_all(&mut walked, t.state.delegations(), e.time);
            assert_eq!(untimed(&walked), untimed(&t.entries), "seq {}", e.seq);
        }
        let errors = |entries: &[Entry]| {
            entries.iter().any(|e| match e {
                Entry::Note(note) => matches!(note, Note::Error(_)),
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .any(|i| matches!(i, Item::Note(Note::Error(_)))),
                Entry::Setup(_) => false,
            })
        };
        assert!(!errors(&t.entries), "every event folds");
        let Entry::Turn(turn) = &t.entries[2] else {
            panic!("the third entry is a turn");
        };
        let Item::Tool(spawn) = &turn.items[1] else {
            panic!("the second item is the spawn");
        };
        assert!(spawn.result.as_ref().unwrap().text.contains("result 2"));
        let Item::Tool(again) = &turn.items[2] else {
            panic!("the third item continues a child");
        };
        assert_eq!(again.child, None, "the child is the first spawn's");
        let Some(Entry::Turn(turn)) = t.entries.last() else {
            panic!("the last entry is a turn");
        };
        let Item::Tool(late) = &turn.items[0] else {
            panic!("the first item is the late spawn");
        };
        assert_eq!(late.result.as_ref().unwrap().text, "starting\n\n");
    }

    #[test]
    fn delegation_lookup_reads_replayed_state_by_call() {
        let events = delegations_log();
        let mut borrowed = Transcript::from_events(&events);
        let mut owned = Transcript::default();
        for event in events {
            owned.push_owned(Box::new(event));
        }
        for transcript in [&mut borrowed, &mut owned] {
            // spawn0's row arrives before its start; late's row arrives after.
            for (call, status) in [
                ("spawn0", crate::TURN_DONE),
                ("late", crate::DELEGATION_STARTING),
            ] {
                let delegation = transcript.delegation_by_call(call).unwrap();
                assert_eq!(delegation.call, call);
                assert_eq!(delegation.child, child_id("parent", call));
                assert_eq!(delegation.status, status);
            }
            assert!(transcript.delegation_by_call("again0").is_none());
            transcript.clear();
            assert!(transcript.delegation_by_call("spawn0").is_none());
        }
    }

    #[test]
    fn a_delegation_visits_only_its_own_calls() {
        let turns = 200;
        let mut log = vec![json!(["session", {"id": "parent", "cwd": "/tmp"}])];
        for turn in 0..turns {
            let call = format!("spawn{turn}");
            let child = child_id("parent", &call);
            log.extend([
                json!(["turn.start", {"id": format!("t{turn}")}]),
                json!(["message", {"role": "assistant", "tool_calls": [
                    {"id": call, "name": "subagent", "arguments": {"task": "work"}},
                ]}]),
                json!(["delegation", {"action": "start", "child": child, "call": call,
                    "task": "work", "permissions": "ask", "status": "starting"}]),
                json!(["delegation", {"action": "update", "child": child, "status": "done",
                    "text": "ok"}]),
                json!(["message", {"role": "tool", "tool_call_id": call, "text": "handle"}]),
                json!(["turn.end", {"id": format!("t{turn}"), "status": "done"}]),
            ]);
        }
        let log: Vec<Event> = log
            .into_iter()
            .enumerate()
            .map(|(i, v)| event(i + 1, v[0].as_str().unwrap(), v[1].clone()))
            .collect();
        VISITS.set(0);
        let t = Transcript::from_events(&log);
        // each call once when its start matches it and once on its
        // update, where a walk visited every spawn at every event.
        assert_eq!(VISITS.get(), 2 * turns);
        let Some(Entry::Turn(turn)) = t.entries.last() else {
            panic!("the last entry is a turn");
        };
        let Item::Tool(spawn) = &turn.items[0] else {
            panic!("the first item is the spawn");
        };
        assert_eq!(spawn.result.as_ref().unwrap().text, "done\n\nok");
    }
}
