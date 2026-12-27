//! The rows of one item of a turn (a message, a thinking segment, a tool
//! call, an approval, a question, a note). Rows are built as [`Piece`]s: depths are relative to the
//! item, and ids come from the item's id and a part key, so the derive
//! step decides absolute depths and revisions.

use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{Item, ToolCallItem, Transcript, Turn};

use super::blocks;
use super::detail;
use super::entries::query_row;
use super::groups::Contrib;
use super::hints;
use super::links;
use super::markdown;
use super::model::{
    ApprovalRow, ChildRef, Decision, Fold, OutputKind, PlanRow, PlanStep, ProcessStatus, QueryRow,
    QuestionRow, QuestionState, RecordedEdit, Role, RowBody, StepStatus, TextBlock, ThinkingHead,
    ThinkingState, ToolLine, ToolState,
};
use super::process;
use super::surface;
use super::tools;
use super::{Kind, Piece, RowId, mix, text_key};

/// How an item takes part in a run of activity.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Class {
    /// A tool call or a thinking segment: a member of a run.
    Run,
    /// Visible in the preceding run, if any, without starting one.
    Mail,
    /// Shows nothing and does not end a run.
    Hidden,
    /// Ends a run.
    Barrier,
}

/// What a turn's items are built from.
pub struct Cx<'a> {
    pub transcript: &'a Transcript,
    /// The turn's entry.
    pub entry: usize,
    pub turn: &'a Turn,
    pub key: u64,
    pub cwd: &'a str,
    pub machine: &'a str,
}

/// An item's rows and what the layout needs to know of it.
pub struct Built {
    pub id: RowId,
    pub class: Class,
    pub(super) preamble: Preamble,
    /// Where its pieces are in the list the caller gave `build`.
    pub pieces: Range<usize>,
    /// Its first piece is the plan's row.
    pub plan: bool,
    pub contrib: Contrib,
    /// A run call's hint, which its group's head repeats while it runs.
    pub hint: Option<Arc<str>>,
    /// For an answer: which model call it is.
    pub call: usize,
    /// A user message that has rows.
    pub user: bool,
}

impl Built {
    /// An item whose pieces are `out[start..]`.
    fn new(id: RowId, class: Class, out: &[Piece], start: usize) -> Self {
        Self {
            id,
            class,
            preamble: Preamble::None,
            pieces: start..out.len(),
            plan: out
                .get(start)
                .is_some_and(|p| matches!(p.body, RowBody::Plan(_))),
            contrib: Contrib::default(),
            hint: None,
            call: 0,
            user: false,
        }
    }
}

/// The id of the row of the call `call_id` of the turn keyed `turn_key`.
pub fn tool_id(turn_key: u64, call_id: &str) -> RowId {
    RowId::of(Kind::Tool, mix(turn_key, text_key(call_id)))
}

/// The id of the assistant message that is the `call`th of its turn, and
/// of the stream text before it.
pub fn model_id(turn_key: u64, call: usize) -> RowId {
    RowId::of(
        Kind::Model,
        turn_key ^ (call as u64).wrapping_mul(0xff51_afd7_ed55_8ccd),
    )
}

pub(super) fn piece(key: u64, depth: u8, fold: Fold, body: RowBody) -> Piece {
    Piece {
        key,
        depth,
        fold,
        body,
    }
}

/// Text blocks as pieces; `first` is the part key of the first.
pub fn text_pieces(blocks: Vec<TextBlock>, first: u64, depth: u8, out: &mut Vec<Piece>) {
    for (at, mut block) in blocks.into_iter().enumerate() {
        if matches!(block.role, Role::User | Role::Answer | Role::Note) {
            block.message_offset = at;
        }
        out.push(piece(
            first + at as u64,
            depth,
            Fold::None,
            RowBody::Text(block),
        ));
    }
}

fn is_plan(item: &Item) -> bool {
    matches!(item, Item::Tool(tool) if tool.is_plan())
}

pub(super) fn first_plan(turn: &Turn) -> Option<usize> {
    turn.items.iter().position(is_plan)
}

fn question_call(tool: &ToolCallItem) -> bool {
    matches!(tool.call.name.as_str(), "ask" | "ask_async")
}

fn question_failure_without_card(cx: &Cx<'_>, tool: &ToolCallItem) -> bool {
    tool.result
        .as_ref()
        .is_some_and(|result| result.failed || result.skipped || result.interrupted)
        && if tool.call.name == "ask_async" {
            cx.transcript
                .state
                .async_post(&cx.turn.id, &tool.call.id)
                .is_none()
        } else {
            !cx.turn.items.iter().any(|item| {
                matches!(item,
                Item::Question { question, .. } if question.call_id == tool.call.id)
            })
        }
}

/// The call an approval or a question at item `at` names.
struct CallOf<'a> {
    item: &'a ToolCallItem,
    /// Its `Tool` row, when the feed shows one: a later `plan` call, a
    /// report a process surface shows and an `ask` call that a question
    /// stands in for have none.
    row: Option<RowId>,
}

/// The call `call_id`, found before item `at`: the call is recorded
/// before the approval or question that names it, and usually just
/// before.
fn call_of<'a>(cx: &Cx<'a>, at: usize, call_id: &str) -> Option<CallOf<'a>> {
    let calls = cx.turn.items.get(..at)?;
    let found = calls
        .iter()
        .rposition(|i| matches!(i, Item::Tool(t) if t.call.id == call_id))?;
    let Item::Tool(item) = &cx.turn.items[found] else {
        return None;
    };
    let shown = !process::consumed(cx.transcript, cx.entry, found, item)
        && !item.is_plan()
        && (!question_call(item) || question_failure_without_card(cx, item));
    Some(CallOf {
        item,
        row: shown.then(|| tool_id(cx.key, call_id)),
    })
}

/// The head of a thought that is going on.
pub(super) const THINKING: &str = "Thinking...";

/// How item `at` takes part in a run.
pub fn classify(cx: &Cx<'_>, at: usize) -> Class {
    let turn = cx.turn;
    match &turn.items[at] {
        Item::Thinking {
            text, duration_ms, ..
        } => {
            // iOS keeps timing-only reasoning only for a noticeable wait.
            if text.trim().is_empty() && duration_ms.unwrap_or_default() < 3000 {
                Class::Hidden
            } else {
                Class::Run
            }
        }
        Item::Tool(tool) => {
            // a tool can belong to work even when its details are shown by
            // a checklist or another call's process surface.
            if question_call(tool) {
                if question_failure_without_card(cx, tool) {
                    Class::Barrier
                } else {
                    Class::Hidden
                }
            } else {
                Class::Run
            }
        }
        _ => Class::Barrier,
    }
}

/// A note can name the first model request after it, across thinking only.
/// A request with no groupable calls ends the search, too.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum Preamble {
    None,
    Pending,
    Attached(u64),
}

pub(super) fn preamble(cx: &Cx<'_>, at: usize) -> Preamble {
    let Item::Assistant {
        seq,
        commentary: true,
        ..
    } = &cx.turn.items[at]
    else {
        return Preamble::None;
    };
    let responses = &cx.turn.calls;
    let next = responses.get(responses.partition_point(|response| response.seq <= *seq));
    let mut request = 0;
    for (i, item) in cx.turn.items.iter().enumerate().skip(at + 1) {
        match item {
            Item::Thinking { .. } if request == 0 => {}
            Item::Tool(tool)
                if tool.message_seq != 0
                    && if request == 0 {
                        tool.message_seq == *seq || next.is_some_and(|r| r.seq == tool.message_seq)
                    } else {
                        request == tool.message_seq
                    } =>
            {
                request = tool.message_seq;
                match classify(cx, i) {
                    // even a merged poll belongs to the outer activity.
                    // drawing an inner fold depends on whether the calls have rows.
                    Class::Run => return Preamble::Attached(request),
                    Class::Hidden => {}
                    Class::Mail | Class::Barrier => break,
                }
            }
            _ if request == 0 => return Preamble::None,
            _ => break,
        }
    }
    if request == 0 && next.is_none() {
        Preamble::Pending
    } else {
        Preamble::None
    }
}

/// The rows of a user message: its text, then its images.
pub(super) fn message(text: &str, attachments: &[ev_protocol::Attachment], out: &mut Vec<Piece>) {
    let first = out.len();
    if text.contains('\n') {
        text_pieces(blocks::plain(text, Role::User).blocks, 0, 0, out);
    } else if let Some(block) = blocks::plain_line(text, Role::User) {
        out.push(piece(0, 0, Fold::None, RowBody::Text(block)));
    }
    if let Some(RowBody::Text(block)) = out.get_mut(first).map(|piece| &mut piece.body) {
        block.opens = true;
    }
    detail::attachments(attachments, 0, out);
}

/// The rows of an input nobody typed just then: one line, which opens to
/// the text the model was sent.
fn automatic(from: ev_protocol::WorkInput, label: &str, text: &str, out: &mut Vec<Piece>) {
    // only a schedule's text is the person's; ev's own always starts alike.
    let detail = match from {
        ev_protocol::WorkInput::Schedule => text.trim().lines().next().unwrap_or_default(),
        _ => "",
    };
    let head = super::entries::note(super::NoteKind::Automatic(from), label, detail);
    out.push(piece(0, 0, Fold::Closed, RowBody::Note(head)));
    text_pieces(blocks::plain(text, Role::Thinking).blocks, 1, 1, out);
}

/// A settled workspace line opens to its paths and times.
pub(super) fn setup_fold(line: &RowBody) -> Fold {
    match line {
        RowBody::Setup(line) if line.sources.as_ref().is_some_and(|s| !s.detail.is_empty()) => {
            Fold::Closed
        }
        _ => Fold::None,
    }
}

/// The rows of item `at`, appended to `out` (the caller keeps one list for
/// the items it builds, so that none makes its own). `call` is the next
/// model call an answer will meet, kept by a caller that walks the items
/// in order; `None` finds the call from the end. `prev` is the item's old
/// head row, whose texts a rebuild shares.
#[allow(clippy::too_many_lines)] // one arm per kind of item
pub fn build(
    cx: &Cx<'_>,
    previews: &mut process::Previews,
    at: usize,
    call: Option<&mut usize>,
    known_call: Option<usize>,
    prev: Option<&RowBody>,
    out: &mut Vec<Piece>,
) -> Built {
    let turn = cx.turn;
    let start = out.len();
    match &turn.items[at] {
        Item::User {
            seq,
            text,
            attachments,
            input,
            from,
            ..
        } => {
            let id = RowId::of(Kind::User, *seq);
            if let Some(label) = from.label() {
                automatic(*from, label, text, out);
                detail::attachments(attachments, 1, out);
            } else {
                message(text, attachments, out);
                let source = std::num::NonZeroU64::new(*seq);
                for (i, piece) in out[start..].iter_mut().enumerate() {
                    match &mut piece.body {
                        RowBody::Text(block) if block.opens => block.journal_seq = source,
                        RowBody::Attachments(row) => {
                            row.journal_seq = source;
                            row.opens = i == 0;
                        }
                        _ => {}
                    }
                }
            }
            if cx.transcript.voice.contains_key(input) {
                for piece in &mut out[start..] {
                    if let RowBody::Text(block) = &mut piece.body {
                        block.from_voice = true;
                    }
                }
            }
            if let Some(line) =
                super::setup::under(cx.transcript, (cx.entry, at), &turn.items, cx.machine)
            {
                out.push(piece(u64::MAX - 1, 0, setup_fold(&line), line));
            }
            let mut built = Built::new(id, Class::Barrier, out, start);
            built.user = !built.pieces.is_empty();
            built
        }
        Item::Assistant {
            seq,
            text,
            interrupted,
            marks,
            ..
        } => {
            let n = match (known_call, call) {
                (Some(n), _) => n,
                (None, Some(cursor)) => next_call(turn, at, cursor),
                (None, None) => turn
                    .calls
                    .iter()
                    .rposition(|c| c.item == Some(at))
                    .unwrap_or(turn.calls.len()),
            };
            let id = model_id(cx.key, n);
            let preamble = preamble(cx, at);
            let attached = matches!(preamble, Preamble::Attached(_));
            let role = if attached { Role::Note } else { Role::Answer };
            // a line of prose is its one row, with no list to build.
            if let Some(mut block) = markdown::prose_block(text, role) {
                block.interrupted = *interrupted;
                out.push(piece(0, 0, Fold::None, RowBody::Text(block)));
            } else {
                let mut blocks = markdown::parse(text, role).blocks;
                links::apply(cx, marks, &mut blocks);
                if *interrupted && let Some(last) = blocks.last_mut() {
                    last.interrupted = true;
                }
                text_pieces(blocks, 0, 0, out);
            }
            if let Some(piece) = out.get_mut(start)
                && let RowBody::Text(block) = &mut piece.body
            {
                block.opens = true;
                block.journal_seq = std::num::NonZeroU64::new(*seq);
            }
            let class = if attached { Class::Run } else { Class::Barrier };
            let mut built = Built::new(id, class, out, start);
            built.call = n;
            built.preamble = preamble;
            built
        }
        Item::Thinking {
            segment,
            text,
            verified_summary,
            duration_ms,
            ended,
            truncated,
            interrupted,
        } => {
            let id = RowId::of(Kind::Thinking, mix(cx.key, text_key(segment)));
            let class = classify(cx, at);
            if class == Class::Hidden {
                return Built::new(id, class, out, start);
            }
            let state = if *interrupted {
                ThinkingState::Interrupted
            } else if *ended {
                ThinkingState::Done
            } else {
                ThinkingState::Live
            };
            let label = match (state, duration_ms) {
                (ThinkingState::Interrupted, _) => "Thought (interrupted)".to_owned(),
                (ThinkingState::Live, _) => THINKING.to_owned(),
                (ThinkingState::Done, Some(ms)) if *ms >= 2000 => {
                    format!("Thought for {}s", ms / 1000)
                }
                (ThinkingState::Done, _) => "Thought".to_owned(),
            };
            let blocks = markdown::parse(text, Role::Thinking).blocks;
            let preview = if *verified_summary && state == ThinkingState::Done {
                let mut visible = blocks.iter().filter(|block| !block.text.trim().is_empty());
                visible.next().map(|block| {
                    let text = &block.text;
                    let end = text.floor_char_boundary(768);
                    let mut line = text[..end].split_whitespace().collect::<Vec<_>>().join(" ");
                    if end < text.len() || visible.next().is_some() {
                        line.push('\u{2026}');
                    }
                    Arc::from(line)
                })
            } else {
                None
            };
            out.push(piece(
                0,
                0,
                Fold::Closed,
                RowBody::Thinking(ThinkingHead {
                    state,
                    placeholder: false,
                    duration_ms: *duration_ms,
                    truncated: *truncated,
                    label: label.into(),
                    preview,
                }),
            ));
            if blocks.is_empty() {
                out[start].fold = Fold::None;
            }
            text_pieces(blocks, 1, 1, out);
            let mut built = Built::new(id, class, out, start);
            built.contrib = Contrib::thought(state == ThinkingState::Live);
            built
        }
        Item::Tool(tool) => build_tool(cx, previews, at, tool, prev, out),
        Item::Approval {
            approval, decision, ..
        } => {
            if let Some(call) = ev_protocol::approval_call(&cx.turn.items[..at], approval)
                && call_of(cx, at, &approval.call_id).is_some_and(|call| call.row.is_some())
                && matches!(&cx.turn.items[call], Item::Tool(_))
            {
                return Built::new(
                    RowId::of(Kind::Approval, mix(cx.key, text_key(&approval.id))),
                    Class::Hidden,
                    out,
                    start,
                );
            }
            let call = call_of(cx, at, &approval.call_id);
            let tool = call
                .as_ref()
                .filter(|c| {
                    let name = c.item.call.name.as_str();
                    // relayed call ids belong to the child, even if a local call collides.
                    approval.delegation.is_empty()
                        && name == approval.tool
                        && (name.starts_with("mcp__")
                            || matches!(name, "mcp_search" | "mcp_select_tool"))
                })
                .map(|c| hints::hint(c.item, cx.cwd))
                .map_or_else(|| approval.tool.as_str().into(), Arc::from);
            let (decision, reason) = match decision {
                None => (Decision::Pending, ""),
                Some(d) if d.approved => (Decision::Approved, d.reason.as_str()),
                Some(d) => (Decision::Denied, d.reason.as_str()),
            };
            out.push(piece(
                0,
                0,
                Fold::None,
                RowBody::Approval(ApprovalRow {
                    tool,
                    effect: approval.effect.as_str().into(),
                    call_id: approval.call_id.as_str().into(),
                    call: call.as_ref().and_then(|c| c.row),
                    subject: call.map_or_else(
                        || "".into(),
                        |c| hints::full_hint(&c.item.call, cx.cwd).into(),
                    ),
                    required: approval.required,
                    decision,
                    reason: reason.into(),
                }),
            ));
            Built::new(
                RowId::of(Kind::Approval, mix(cx.key, text_key(&approval.id))),
                Class::Barrier,
                out,
                start,
            )
        }
        Item::Question {
            question, answer, ..
        } => {
            let queries: Vec<QueryRow> = question
                .questions
                .iter()
                .enumerate()
                .map(|(i, query)| query_row(query, answer.as_ref().and_then(|a| a.answers.get(i))))
                .map(|row| {
                    if answer.as_ref().is_some_and(|a| a.delegated.is_some()) {
                        super::entries::by_assistant(row)
                    } else {
                        row
                    }
                })
                .collect();
            let (state, reason) = match answer {
                None => (QuestionState::Pending, ""),
                Some(a) if a.answers.is_empty() => (QuestionState::Withdrawn, a.reason.as_str()),
                Some(_) => (QuestionState::Answered, ""),
            };
            out.push(piece(
                0,
                0,
                // a settled question stays open: what was asked and what
                // was answered is worth reading in place
                if state == QuestionState::Pending {
                    Fold::None
                } else {
                    Fold::Open
                },
                RowBody::Question(QuestionRow {
                    state,
                    call_id: question.call_id.as_str().into(),
                    call: call_of(cx, at, &question.call_id)
                        .map(|c| tool_id(cx.key, &c.item.call.id)),
                    queries,
                    reason: reason.into(),
                }),
            ));
            Built::new(
                RowId::of(Kind::Question, mix(cx.key, text_key(&question.id))),
                Class::Barrier,
                out,
                start,
            )
        }
        Item::Note(note) => {
            let body = match note {
                ev_protocol::Note::AsyncQuestion { id } => {
                    super::entries::async_question(&cx.transcript.state, id)
                }
                note => super::entries::note_body(note, Some(cx.turn), cx.cwd),
            };
            if let Some(body) = body {
                out.push(piece(0, 0, Fold::None, body));
            }
            Built::new(
                RowId::of(Kind::Note, mix(cx.key, at as u64 + 1)),
                if matches!(note, ev_protocol::Note::PeerMail { .. }) {
                    Class::Mail
                } else {
                    Class::Barrier
                },
                out,
                start,
            )
        }
    }
}

/// The call of `turn` that an answer at item `at` is, walking in order.
fn next_call(turn: &Turn, at: usize, cursor: &mut usize) -> usize {
    while *cursor < turn.calls.len() && turn.calls[*cursor].item != Some(at) {
        *cursor += 1;
    }
    let found = *cursor;
    *cursor += 1;
    found
}

/// The shared string of a tool's name. Calls name a few dozen tools over
/// and over, so the strings are kept and shared instead of made for each
/// call; a table that would pass [`NAMES`] entries lets new names be made
/// each time.
pub(super) fn tool_name(name: &str) -> Arc<str> {
    use std::sync::{Mutex, OnceLock};
    const NAMES: usize = 256;
    static TABLE: OnceLock<Mutex<rustc_hash::FxHashMap<Box<str>, Arc<str>>>> = OnceLock::new();
    let table = TABLE.get_or_init(Mutex::default);
    let Ok(mut table) = table.lock() else {
        return name.into();
    };
    if let Some(shared) = table.get(name) {
        return Arc::clone(shared);
    }
    let shared: Arc<str> = name.into();
    if table.len() < NAMES {
        table.insert(name.into(), Arc::clone(&shared));
    }
    shared
}

/// One tool call: its line, and under it the child session, the diff or
/// the test results, and the output.
#[allow(clippy::too_many_lines)] // the line and each kind of detail under it
fn build_tool(
    cx: &Cx<'_>,
    previews: &mut process::Previews,
    at: usize,
    tool: &ToolCallItem,
    prev: Option<&RowBody>,
    out: &mut Vec<Piece>,
) -> Built {
    let start = out.len();
    let call = &tool.call;
    let result = tool.result.as_ref();
    let id = tool_id(cx.key, &call.id);
    let class = classify(cx, at);
    if class == Class::Hidden {
        return Built::new(id, class, out, start);
    }
    let merged = process::consumed(cx.transcript, cx.entry, at, tool);
    if merged || tool.is_plan() {
        if tool.is_plan()
            && let Some(plan) = cx.turn.plan().filter(|_| first_plan(cx.turn) == Some(at))
        {
            plan_row(plan, out);
        }
        let mut built = Built::new(id, class, out, start);
        let (state, _) = tools::state(call, result);
        built.contrib = call_contrib(tool, state);
        if merged {
            // the process origin owns the reported lifecycle and exit.
            // a completed poll is not another running or failed process.
            built.contrib.live = result.is_none();
            built.contrib.failed = false;
        }
        return built;
    }
    let facts = result.and_then(tools::facts);
    // a call that started a process is the process's one surface.
    let location = (cx.entry, at);
    let reported = cx.transcript.shells.process(location);
    let process = reported.filter(|p| p.origin == location);
    if reported.is_none() && matches!(call.name.as_str(), "shell" | "experiment") {
        previews.remove(location);
    }
    let surface =
        process.map(|process| previews.surface(process, || hints::shared_hint(tool, cx.cwd)));
    let (state, reason) = match (&surface, result) {
        (Some(surface), Some(r)) if !(r.failed || r.interrupted || r.skipped) => surface.state(),
        _ => tools::state(call, result),
    };
    let ok = tools::succeeded(result);

    // name and hint rarely change: a rebuild shares the old ones, unless
    // the hint reads the result.
    let shared = match prev {
        Some(RowBody::Tool(line))
            if !matches!(call.name.as_str(), "edit_file" | "write_file")
                && line.process.is_some() == surface.is_some() =>
        {
            Some((Arc::clone(&line.name), Arc::clone(&line.hint)))
        }
        _ => None,
    };
    let (name, hint) = shared.unwrap_or_else(|| {
        let hint = if surface.is_some() {
            hints::surface_title(tool)
        } else {
            hints::shared_hint(tool, cx.cwd)
        };
        (tool_name(&call.name), hint)
    });

    let (added, removed) = tools::changes(call, result);
    // the details go after the line's slot, which is filled at the end.
    let mut open = Fold::Closed;
    if let Some(child) = &tool.child {
        let sub = facts.and_then(|f| f.subagent.as_ref());
        out.push(piece(
            1 << 40,
            1,
            Fold::None,
            RowBody::Child(ChildRef {
                key: child.session.as_str().into(),
                machine: child.machine.as_str().into(),
                task: hints::atom(tools::argument(call, "task")).into(),
                status: sub
                    .map(|s| s.status.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| result.map(|r| child_status(&r.text)))
                    .unwrap_or("running")
                    .into(),
            }),
        ));
    }
    let mut output_lines = facts
        .and_then(|f| f.shell.as_ref())
        .map(|s| s.output_lines)
        .filter(|n| *n > 0);
    let mut tests = None;
    let mut shown_output = true;
    if let Some(result) = result {
        let diff_tool = matches!(call.name.as_str(), "edit_file" | "write_file");
        if ok.is_some() && diff_tool {
            let path = tools::argument(call, "path");
            if let Some(diff) = facts.and_then(|f| f.diff.as_ref()) {
                detail::diff(&diff.path, diff, 1, out);
                if inside(path, cx.cwd) {
                    open = Fold::Open;
                }
                shown_output = false;
            } else if call.name == "edit_file" {
                let (old, new) = (
                    tools::argument(call, "old_string"),
                    tools::argument(call, "new_string"),
                );
                detail::replacement_diff(path, old, new, 1, out);
                if inside(path, cx.cwd) {
                    open = Fold::Open;
                }
                shown_output = false;
            }
        }
        if let Some(t) = ok.and(facts).and_then(|f| f.tests.as_ref())
            && call.name == "shell"
            && t.totals.tests > 0
        {
            detail::tests(t, 1, out);
            tests = Some((t.totals.tests, t.totals.failed));
            if t.totals.failed > 0 {
                open = Fold::Open;
            }
        }
        if surface.is_none()
            && matches!(call.name.as_str(), "shell" | "experiment")
            && tools::argument(call, "command").contains('\n')
            && matches!(tools::argument(call, "action"), "" | "run")
        {
            detail::output(
                OutputKind::Command,
                tools::argument(call, "command"),
                1,
                out,
            );
        }
        if shown_output && surface.is_none() {
            let observed;
            let text = if matches!(call.name.as_str(), "shell" | "experiment") {
                observed = tools::shell_output(result);
                observed.as_deref().unwrap_or(&result.text)
            } else {
                result.text.as_str()
            };
            // a one-line failure is already in the line's reason.
            // so is a delegation's one-line status.
            let echoed = (reason.is_some()
                || (tool.child.is_some() && text.starts_with("subagent ")))
                && text.len() <= 800
                && !text.trim().contains('\n')
                && text.trim().chars().count() <= 200;
            if !echoed {
                let lines = detail::output(OutputKind::Result, text, 1, out);
                if output_lines.is_none() && lines > 0 {
                    output_lines = Some(lines);
                }
            }
        }
    }
    if let (Some(process), Some(surface)) = (process, &surface) {
        let command = tools::argument(call, "command");
        let lines = surface::rows(cx, command, process, surface, out);
        output_lines = Some(lines).filter(|n| *n > 0);
    }
    // a result's images show: a screenshot is what the call is for.
    if let Some(list) = result.and_then(|r| r.attachments.as_deref()) {
        if !list.is_empty() {
            open = Fold::Open;
        }
        detail::attachments(list, 1, out);
    }
    let fold = if out.len() == start { Fold::None } else { open };
    // a process that still runs has no duration yet.
    let running = surface
        .as_ref()
        .is_some_and(|s| s.status == ProcessStatus::Running);
    let duration_ms = tools::duration_ms(tool).filter(|_| !running);
    let line = ToolLine {
        name,
        verb: if tool.human_shell
            && call.name == "shell"
            && tools::argument(call, "action") == "run"
        {
            match (surface.as_ref().map(|s| s.status), state) {
                (_, ToolState::Interrupted) => "User command interrupted",
                (Some(ProcessStatus::Completed | ProcessStatus::Failed(_)), _) => "User ran",
                (Some(ProcessStatus::Running), _) => "User started",
                (_, ToolState::Failed) => "User command failed",
                _ => "User requested",
            }
            .into()
        } else {
            match (&surface, result) {
                (Some(surface), Some(r)) if !(r.failed || r.interrupted || r.skipped) => {
                    surface.verb(call.name == "experiment")
                }
                _ => tools::verb(call, result),
            }
        },
        hint: Arc::clone(&hint),
        path_hint_line: hints::path_hint_line(tool),
        file_target: file_target(cx, tool).map(Box::new),
        agent_targets: agent_targets(cx, tool).map(Box::new),
        state,
        reason: tool
            .recorded_approval
            .as_deref()
            .or(reason.as_deref())
            .map(Into::into),
        duration_ms,
        output_lines,
        added,
        removed,
        tests,
        process: surface.as_ref().map(|s| s.status),
        process_has_reports: surface.as_ref().is_some_and(|s| s.originals),
        output_warning: surface.as_ref().is_some_and(|s| s.warning.is_some()),
        recorded_edit: super::edited::evidence(result).map(|(edit, facts)| {
            Box::new(RecordedEdit {
                path: edit.path.as_str().into(),
                has_patch: matches!(call.name.as_str(), "edit_file" | "write_file")
                    && facts
                        .diff
                        .as_ref()
                        .is_some_and(|diff| diff.path == edit.path),
            })
        }),
    };
    out.insert(start, piece(0, 0, fold, RowBody::Tool(line)));
    let mut built = Built::new(id, class, out, start);
    if class == Class::Run {
        let mut contrib = call_contrib(tool, state);
        contrib.added = added;
        contrib.removed = removed;
        contrib.tests = facts
            .filter(|_| call.name == "shell")
            .and_then(|f| f.tests.as_ref())
            .map_or((0, 0), |t| (t.totals.tests, t.totals.failed));
        built.contrib = contrib;
        built.hint = Some(hint);
    }
    built
}

fn call_contrib(tool: &ToolCallItem, state: ToolState) -> Contrib {
    let result = tool.result.as_ref();
    let mut contrib = Contrib::call(
        &tool.call.name,
        tools::argument(&tool.call, "action"),
        result.is_some_and(|r| r.skipped),
    );
    contrib.failed = tools::failed(state);
    contrib.run = result.and_then(tools::run_span);
    contrib.live = matches!(state, ToolState::Running | ToolState::Background);
    contrib
}

fn plan_row(plan: &ev_protocol::Plan, out: &mut Vec<Piece>) {
    let steps = plan
        .steps
        .iter()
        .map(|step| PlanStep {
            text: step.text.as_str().into(),
            status: match step.status.as_str() {
                ev_protocol::STEP_DONE => StepStatus::Done,
                ev_protocol::STEP_IN_PROGRESS => StepStatus::InProgress,
                _ => StepStatus::Pending,
            },
        })
        .collect();
    out.push(piece(
        0,
        0,
        Fold::Open,
        RowBody::Plan(PlanRow {
            title: plan.title.as_str().into(),
            goal: plan.goal.as_str().into(),
            done: u32::try_from(plan.done()).unwrap_or(u32::MAX),
            steps,
        }),
    ));
}

/// Resolve only recorded parent bindings, never a predicted child ID or
/// a machine supplied to a wait. Desk checks existence independently.
fn agent_targets(cx: &Cx<'_>, tool: &ToolCallItem) -> Option<super::model::AgentTargets> {
    let call = &tool.call;
    let state = &cx.transcript.state;
    if call.name != "subagent" || !tools::argument(call, "action").is_empty() {
        return None;
    }
    let exact = |id: &str| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    let route = |d: &ev_protocol::DelegationState| {
        let machine = if d.machine.is_empty() {
            cx.machine
        } else {
            &d.machine
        };
        crate::SessionKey::new(machine, &d.child)
    };
    let single = tools::argument(call, "session");
    let many = match call.arguments.get("sessions") {
        None | Some(serde_json::Value::Null) => &[][..],
        Some(serde_json::Value::Array(ids)) => ids.as_slice(),
        Some(_) => return None,
    };
    let schedule = !tools::argument(call, "task").trim().is_empty();
    if schedule && (!single.is_empty() || !many.is_empty()) {
        return None;
    }
    let (entries, more) = if schedule {
        let child = tool.child.as_ref()?;
        let binding = state.delegation(&child.session)?;
        if binding.call != call.id || !exact(&binding.child) {
            return None;
        }
        (
            vec![super::model::AgentEntry {
                label: String::new(),
                route: Some(route(binding)),
            }],
            0,
        )
    } else {
        let (shown, more) = hints::agent_preview(call);
        let entries = shown
            .into_iter()
            .map(|(id, label)| super::model::AgentEntry {
                label,
                route: exact(id).then(|| state.delegation(id)).flatten().map(route),
            })
            .collect();
        (entries, more)
    };
    entries
        .iter()
        .any(|entry| entry.route.is_some())
        .then(|| super::model::AgentTargets {
            parent: crate::SessionKey::new(cx.machine, &state.session.id),
            entries,
            schedule,
            more,
        })
}

fn file_target(cx: &Cx<'_>, tool: &ToolCallItem) -> Option<super::model::FileTarget> {
    if !matches!(
        tool.call.name.as_str(),
        "read_file" | "write_file" | "edit_file"
    ) {
        return None;
    }
    let session = &cx.transcript.state.session;
    let path = tools::argument(&tool.call, "path");
    (!path.is_empty() && !session.id.is_empty()).then(|| super::model::FileTarget {
        session: crate::SessionKey::new(cx.machine, &session.id),
        cwd: cx.cwd.into(),
        path: path.into(),
        line: hints::path_hint_line(tool),
    })
}

/// The status word of a delegation's result: `subagent ID on M: done in
/// 5s` is `done`, and a status line stands for itself.
fn child_status(text: &str) -> &str {
    let line = text.lines().next().unwrap_or_default();
    let status = match line
        .strip_prefix("subagent ")
        .and_then(|l| l.split_once(": "))
    {
        Some((_, rest)) => rest,
        None => line,
    };
    status.split([' ', ',', '(']).next().unwrap_or_default()
}

/// Whether a path lies in the session's directory: a relative one does.
fn inside(path: &str, cwd: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    if !path.starts_with('/') {
        return true;
    }
    let cwd = cwd.trim_end_matches('/');
    !cwd.is_empty()
        && path
            .strip_prefix(cwd)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
#[path = "approval_label_tests.rs"]
mod approval_label_tests;
