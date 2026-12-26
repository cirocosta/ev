//! The types of a row. A row is semantic: it carries text, structure and
//! state, and the application decides fonts, colors and icons. Everything
//! expensive (Markdown, labels, diff lines, chunks, counts) is done before
//! a row exists, so a painter only reads.
//!
//! Large text lives behind `Arc`s, so a snapshot that keeps a row keeps
//! its text without copying it, and a rebuilt row can share the parts of
//! the row it replaces.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use ev_protocol::Time;

use super::RowId;
use crate::directory::SessionKey;

/// Whether a row can fold, and how it starts. Folding hides every
/// following row that is deeper, up to the next row at its depth or
/// shallower. Folding itself is the UI's state; this is the default.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Fold {
    /// Not foldable: nothing nests under it.
    #[default]
    None,
    Open,
    Closed,
}

/// One row of a session's feed.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: RowId,
    /// Rises when the row changes: its body, depth or fold default.
    pub rev: u32,
    pub depth: u8,
    pub fold: Fold,
    pub body: Arc<RowBody>,
}

impl Row {
    /// Whether `other` is this very row: the same id and revision and the
    /// same body allocation. This is the `same` for `Tree::diff`: cheap,
    /// and never reads a text.
    pub fn same(&self, other: &Self) -> bool {
        self.id == other.id && self.rev == other.rev && Arc::ptr_eq(&self.body, &other.body)
    }
}

/// The content of a row.
#[derive(Debug, PartialEq)]
pub enum RowBody {
    /// The workspace line before the first turn.
    Setup(SetupLine),
    /// "Turn N", at depth 0; its items nest under it. Its default fold is
    /// always open, whatever its state: a viewer opens each turn the first
    /// time it sees its id, and keeps what the reader chose after that.
    Turn(TurnHead),
    /// One block of a user message, an answer, or thinking.
    Text(TextBlock),
    Thinking(ThinkingHead),
    /// One tool call; its result nests under it.
    Tool(ToolLine),
    /// Up to 40 lines of a tool result or of a command.
    Output(OutputChunk),
    /// Up to 40 lines of a file change.
    Diff(DiffChunk),
    /// An activity group: a run of tool calls and thinking.
    Group(GroupHead),
    Approval(ApprovalRow),
    Question(QuestionRow),
    /// A nonblocking question card (`ask_async`) as the journal leaves it:
    /// the turn goes on while it waits, and a reply may come after.
    AsyncQuestion(AsyncQuestionRow),
    /// The turn's checklist.
    Plan(PlanRow),
    /// "Ran 12 tests", with a `TestFile` row per file under it.
    Tests(TestsHead),
    TestFile(TestFileRow),
    TestCase(TestCaseRow),
    /// The child session of a `subagent` call; the application shows the
    /// child's own feed under it.
    Child(ChildRef),
    /// The folded "Original observations" of a process surface: each call
    /// that reported on the process, as a `Tool` row with its output
    /// under it, one level deeper.
    Originals(OriginalsHead),
    /// The images a user message or a tool result carries, up to 40 to a
    /// row; the bytes are not here.
    Attachments(AttachmentsRow),
    /// Errors, compaction, mail, discards, interruptions.
    Note(NoteRow),
    /// "Worked for 2m 5s" with its tokens, or the error that ended a turn.
    TurnEnd(TurnEndRow),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SetupState {
    Pending,
    Ready,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SetupLine {
    pub cwd: Arc<str>,
    pub repository: Arc<str>,
    pub branch: Arc<str>,
    pub state: SetupState,
    pub error: Option<Arc<str>>,
    /// What a session with sources says instead of its directory.
    pub sources: Option<SourcesLine>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SourcesLine {
    /// `Fetching main from GitHub`, then `ev · main @ bdcfcb7 · machine`.
    pub text: Arc<str>,
    /// The lines a settled one opens to.
    pub detail: Arc<str>,
    /// When the attempt under way began.
    pub since: ev_protocol::Time,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TurnState {
    Running,
    Done,
    Failed,
    Interrupted,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TurnHead {
    pub number: u32,
    pub human_shell: bool,
    pub start: Time,
    pub state: TurnState,
    /// The first line of the turn's prompt, which a folded turn shows.
    pub prompt: Arc<str>,
}

/// Who a text block belongs to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Answer,
    Thinking,
    Note,
    /// The person's words in Live Voice, which the main thread did not get.
    Said,
    /// The voice's words in Live Voice.
    Voice,
}

/// How a table column aligns.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading(u8),
    /// Up to 40 lines of a fenced or indented code block; `first_line`
    /// numbers its first line from 1 in the whole block.
    Code {
        lang: Arc<str>,
        first_line: u32,
    },
    /// One list item's first text. Nested lists carry their `level`
    /// (0 is the outermost); `ordered` holds the item's own number.
    ListItem {
        ordered: Option<u32>,
        task: Option<bool>,
        level: u8,
    },
    /// Text in a block quote; `level` is the nesting (1 is the outermost).
    Quote {
        level: u8,
    },
    /// One row of a table. `cells` are byte ranges of the row's text.
    TableRow {
        header: bool,
        cells: Arc<[Range<u32>]>,
        aligns: Arc<[Align]>,
        /// What every row of the table shares: see [`TableShape`].
        shape: Arc<TableShape>,
    },
    Rule,
    /// An image; the text is its alt text.
    Image {
        url: Arc<str>,
    },
    /// A fenced block with language `mermaid`, whole: the source is never
    /// split, so it may pass 40 lines.
    Diagram {
        lang: Arc<str>,
    },
}

/// One column of a table, measured over every row of it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TableColumn {
    /// The alignment as written (`Align::None` when the table gives
    /// none).
    pub align: Align,
    /// Every body cell is a number, an amount or a percentage (or empty,
    /// a dash or `n/a`) and one is: the old viewer sets such a column
    /// right when it has no alignment of its own. See [`numeric_cell`].
    pub numeric: bool,
    /// The widest cell in display columns (a wide character counts 2, a
    /// combining mark 0).
    pub width: u32,
    /// The longest cell in characters.
    pub chars: u32,
    /// Display width of the widest cell with a break between words.
    pub prose_width: u32,
}

/// A body cell a painter measures to size its column: its text and its
/// inline styles over that text (a code span sets a cell in the
/// monospaced face).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    pub text: Arc<str>,
    pub spans: Arc<[Span]>,
}

/// The shape of one table, shared by all its [`BlockKind::TableRow`]
/// rows so a painter lays the columns out from the whole table, not from
/// one row. Two shapes are equal when their columns are: `rows` is left
/// out, so a row added to a growing table that changes no column's
/// maximum does not change the revision of the rows above it. `rows`
/// is therefore the table's row count (header included) as of the pass
/// that built the row; a painter that needs the live count reads it from
/// the table's last row.
#[derive(Debug)]
pub struct TableShape {
    pub columns: Vec<TableColumn>,
    /// The text of the widest body cell of each column, by display
    /// width (the first one when several tie), for a painter that
    /// measures with its own font. Empty when the column has no body
    /// cell.
    pub widest: Vec<Arc<str>>,
    /// The header cell of each column with its inline styles, which the
    /// old viewer sets in a heavier face and measures as drawn (a code
    /// span is monospaced).
    pub heads: Vec<Candidate>,
    /// Per column, the body cells that can be the widest in points,
    /// widest in display columns first: see the `candidates` module for
    /// why they bound the error of measuring only these. A painter
    /// measures each in the faces its spans give and takes the largest.
    /// Empty for a column with no body cell.
    pub candidates: Vec<Arc<[Candidate]>>,
    pub rows: u32,
    /// Set on the shape of a table's last row only (a copy of the shape
    /// the other rows share): the old viewer draws no rule after the
    /// last row. Being part of the shape, it also gives the row that
    /// stopped being last a new revision when the table grows.
    pub last: bool,
}

impl TableShape {
    /// This shape as the last of `rows` rows has it.
    pub(super) fn ending(&self, rows: u32) -> Self {
        Self {
            columns: self.columns.clone(),
            widest: self.widest.clone(),
            heads: self.heads.clone(),
            candidates: self.candidates.clone(),
            rows,
            last: true,
        }
    }
}

impl PartialEq for TableShape {
    fn eq(&self, other: &Self) -> bool {
        self.columns == other.columns
            && self.widest == other.widest
            && self.heads == other.heads
            && self.candidates == other.candidates
            && self.last == other.last
    }
}

impl Eq for TableShape {}

/// Whether `text`, a table cell, reads as a number: `12`, `-3.5`,
/// `1,024`, `$40`, `12%`, `2.5x`, `340 ms`, `1.2GB`. The old viewer's rule
/// (`ev-view-document`, `markdown/table.rs`), unchanged.
pub fn numeric_cell(text: &str) -> bool {
    let text = text.trim_start_matches(['+', '-', '\u{2212}', '~', '\u{2248}']);
    let text = text.trim_start_matches(['$', '\u{20ac}', '\u{a3}', '\u{a5}']);
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, ',' | '.' | '_')))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let unit = unit.trim_start();
    number.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && number.contains(|c: char| c.is_ascii_digit())
        && (unit == "%"
            || unit == "\u{d7}"
            || (unit.len() <= 3 && unit.chars().all(|c| c.is_ascii_alphabetic())))
}

/// A body cell that does not stop a column from being numeric: the old
/// rule skips these (after trimming).
pub(super) fn blank_cell(text: &str) -> bool {
    matches!(text, "" | "-" | "\u{2013}" | "\u{2014}" | "n/a" | "N/A")
}

/// Inline style bits of a [`Span`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SpanStyle(pub u8);

impl SpanStyle {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const CODE: u8 = 4;
    pub const STRIKE: u8 = 8;
    pub const LINK: u8 = 16;

    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// A styled run of a block's text. Text with no span is plain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// Bytes of the block's `text`.
    pub range: Range<u32>,
    pub style: SpanStyle,
    /// The destination of a link, as the text wrote it.
    pub link: Option<Arc<str>>,
    /// What the server's annotation marks resolved the link to, for an
    /// answer that has marks; see [`LinkTarget`].
    pub target: Option<Arc<LinkTarget>>,
}

/// What a link of an answer opens, from the message's annotation marks.
/// A link the server did not mark, or marked invalid, has no target and
/// the application treats its destination as any link's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// A file of the session's workspace; `line` and `end_line` are 0 when
    /// the link names none. The path is relative to the workspace.
    File {
        path: Arc<str>,
        line: u32,
        end_line: u32,
    },
    /// Another session, by its id.
    Session { id: Arc<str> },
    /// A shell run the answer cites (`ev:ref/sh1`): the process id, and
    /// the row of the call that shows how it ended, so a click can scroll
    /// there. `None` while the session holds no such call.
    Shell { id: Arc<str>, row: Option<RowId> },
}

/// One block of Markdown or plain text, at most 40 lines.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent facts of one block
pub struct TextBlock {
    pub role: Role,
    pub kind: BlockKind,
    /// How deep the block sits in lists and quotes, for blocks that are
    /// neither a list item nor a quote line (a second paragraph of an
    /// item, a code block in a quote).
    pub indent: u8,
    /// Blank lines before a user paragraph; zero for its continuation rows.
    pub blank_lines_before: u32,
    pub spans: Arc<[Span]>,
    pub text: Arc<str>,
    /// Set on the blocks that can still change while the model streams
    /// (those of the last top-level block); the recorded message clears
    /// it.
    pub live: bool,
    /// The answer was cut short (set on its last block).
    pub interrupted: bool,
    /// A user message that was said in Live Voice, which handed it to the
    /// main thread.
    pub from_voice: bool,
    /// The first block of a message: two messages in a row stay two.
    pub opens: bool,
    /// Rows back to the opening block of this message. Zero for standalone text.
    pub message_offset: usize,
    /// The main-journal message sequence on its first presented text block.
    pub journal_seq: Option<std::num::NonZeroU64>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ThinkingState {
    Live,
    Done,
    Interrupted,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ThinkingHead {
    pub state: ThinkingState,
    /// The temporary first row of a turn that has not shown work yet.
    pub placeholder: bool,
    pub duration_ms: Option<u64>,
    /// The server stopped recording the text at its size limit.
    pub truncated: bool,
    /// "Thinking", "Thought for 2s", "Thought", "Thought (interrupted)".
    pub label: Arc<str>,
    /// One line from the verified client-visible provider summary.
    pub preview: Option<Arc<str>>,
}

/// How a call stands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Done,
    /// A process that outlives its call.
    Background,
    Failed,
    Interrupted,
    /// Closed before it ran, because new input arrived.
    Skipped,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ToolLine {
    /// The tool's name as the model wrote it.
    pub name: Arc<str>,
    /// "Ran", "Editing", "Attempted to edit", "Skipped editing".
    pub verb: Cow<'static, str>,
    /// The command, path, query or task.
    pub hint: Arc<str>,
    /// The recorded file line included in the hint, if any.
    pub path_hint_line: Option<u64>,
    /// A recorded file argument, independent of the fitted hint.
    pub file_target: Option<Box<FileTarget>>,
    /// Recorded routes, not proof that a child journal exists.
    pub agent_targets: Option<Box<AgentTargets>>,
    pub state: ToolState,
    /// Why a call failed (`exit 1`, the first line of its error), or
    /// `skipped for new input`.
    pub reason: Option<Arc<str>>,
    pub duration_ms: Option<u64>,
    /// Lines of output.
    pub output_lines: Option<u64>,
    pub added: u64,
    pub removed: u64,
    /// Tests a shell run reported: total and failed.
    pub tests: Option<(u64, u64)>,
    /// For a call that started a process: where the process stands, from
    /// every report the session holds of it. The call's detail rows are
    /// then the process's one surface (see [`OutputKind::Terminal`]).
    pub process: Option<ProcessStatus>,
    /// The process has accepted observations from calls besides its origin.
    pub process_has_reports: bool,
    /// Recorded warning evidence on this process or original observation.
    pub output_warning: bool,
    /// File-tool evidence behind the turn's Edited files card, if recorded.
    pub recorded_edit: Option<Box<RecordedEdit>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AgentTargets {
    pub parent: crate::SessionKey,
    pub entries: Vec<AgentEntry>,
    pub schedule: bool,
    pub more: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AgentEntry {
    pub label: String,
    pub route: Option<crate::SessionKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTarget {
    pub session: crate::SessionKey,
    pub cwd: Arc<str>,
    pub path: Arc<str>,
    pub line: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RecordedEdit {
    pub path: Arc<str>,
    /// Distinguishes recorded hunks from a preview of the call arguments.
    pub has_patch: bool,
}

/// Where a shell process stands, in the product's words (`label`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ProcessStatus {
    /// It ended with exit code 0, or without a code.
    Completed,
    /// It ended with this nonzero exit code.
    Failed(i64),
    /// The last report said that it still ran.
    Running,
    /// A report arrived without a running state.
    NotReported,
    /// No report has arrived yet.
    Awaiting,
    /// No report has arrived, and the approval that lets the call run is
    /// still pending: the call has not started.
    AwaitingApproval,
}

impl ProcessStatus {
    /// "Completed", "Failed · exit 101", "Running when last observed",
    /// "Status not reported", "Awaiting observation", and, while the call's
    /// approval is pending, "Waiting for your approval".
    pub fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Completed => "Completed".into(),
            Self::Failed(code) => format!("Failed \u{b7} exit {code}").into(),
            Self::Running => "Running when last observed".into(),
            Self::NotReported => "Status not reported".into(),
            Self::Awaiting => "Awaiting observation".into(),
            Self::AwaitingApproval => "Waiting for your approval".into(),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OutputKind {
    /// The full command of a call whose hint shows only its start.
    Command,
    Result,
    /// The end of a long result: the text is empty and `remaining` says
    /// how many characters are left out.
    Truncated,
    /// A process surface's kept output (the last 16 KiB of its reports,
    /// joined): the first chunk is the preview of 12 lines or 1,600 bytes,
    /// whichever is less, and its `remaining` is the bytes the preview
    /// leaves out, for "Show more \u{b7} N bytes hidden"; the later chunks
    /// (`more`) are the rest of the kept output.
    Terminal,
    /// A process surface whose kept output starts after earlier output:
    /// "Earlier output omitted". No text.
    Omitted,
}

/// Up to 40 lines of a result (the first chunk at most 15).
#[derive(Clone, Debug)]
pub struct OutputChunk {
    pub kind: OutputKind,
    /// The text of the whole capped result, shared by its chunks.
    pub source: Arc<str>,
    /// This chunk's bytes of `source`, without a final newline.
    pub range: Range<u32>,
    /// The number of this chunk's first line, from 1.
    pub first_line: u32,
    pub lines: u32,
    /// The first chunk: a collapsed result shows only this, with "Show
    /// full output" for the rest.
    pub preview: bool,
    /// A later chunk, which a collapsed result hides.
    pub more: bool,
    /// For [`OutputKind::Truncated`]: characters left out.
    pub remaining: u64,
}

impl OutputChunk {
    /// The chunk's text.
    pub fn text(&self) -> &str {
        self.source
            .get(self.range.start as usize..self.range.end as usize)
            .unwrap_or_default()
    }
}

impl PartialEq for OutputChunk {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.first_line == other.first_line
            && self.lines == other.lines
            && self.preview == other.preview
            && self.more == other.more
            && self.remaining == other.remaining
            && (Arc::ptr_eq(&self.source, &other.source) && self.range == other.range
                || self.text() == other.text())
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Context,
    Added,
    Removed,
    Hunk,
}

/// One line of a diff. Line numbers start at 1; 0 means none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub old: u32,
    pub new: u32,
    /// Bytes of the chunk's `text`.
    pub range: Range<u32>,
}

/// The words that changed in one line of a diff: a byte range of the
/// line's text, which a painter shows on a stronger tint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffMark {
    /// Index of the line in the chunk's `lines`.
    pub line: u32,
    /// Bytes of the line's text.
    pub range: Range<u32>,
}

/// Up to 40 lines of a file change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffChunk {
    pub path: Arc<str>,
    pub text: Arc<str>,
    pub lines: Arc<[DiffLine]>,
    /// A later chunk of a long diff.
    pub more: bool,
    /// Lines the server left out past its limit (on the last chunk).
    pub omitted: u64,
    /// On the first chunk of a long diff: how many lines the preview
    /// leaves out, counting the note of omitted lines as one, so the
    /// control can say "Show N more lines". Zero for a diff of at most
    /// 11 lines (one more than the preview, which the control would
    /// take a row to hide) and for later chunks.
    pub hidden: u32,
    /// The changed words of the removed and added lines that pair up,
    /// sorted by line; at most one range per line. Shared, so a row
    /// clone costs nothing.
    pub marks: Arc<[DiffMark]>,
}

impl DiffChunk {
    /// The changed words of line `index`, if it has any.
    pub fn mark_of(&self, index: usize) -> Option<&Range<u32>> {
        let at = self
            .marks
            .binary_search_by_key(&index, |m| m.line as usize)
            .ok()?;
        Some(&self.marks[at].range)
    }

    pub fn line_text(&self, line: &DiffLine) -> &str {
        self.text
            .get(line.range.start as usize..line.range.end as usize)
            .unwrap_or_default()
    }
}

#[derive(Debug, PartialEq)]
pub struct GroupHead {
    /// "3 commands", "5 tool calls", or "2 thoughts"
    /// for a run with no calls.
    pub label: Arc<str>,
    /// One model progress note covering every displayed call.
    pub intent: Option<Arc<str>>,
    /// The intent is the lead note, without any source text omitted.
    pub full_lead_intent: bool,
    pub calls: u32,
    /// The thinking segments of the run, which a painter shows beside
    /// the label ("1 thought") when the run has calls too.
    pub thoughts: u32,
    /// The last call's hint while it runs.
    pub preview: Option<Arc<str>>,
    /// A short tally of the calls and any test results, once none runs.
    pub tally: Arc<str>,
    pub failed: u32,
    pub added: u64,
    pub removed: u64,
    /// From the first call's start to the last call's end; `None` while
    /// the last call runs.
    pub elapsed_ms: Option<u64>,
    pub started: Option<Time>,
    pub running: bool,
    /// The default fold of this group while the viewer-wide Compact
    /// setting is on: always closed, also while the group runs or its
    /// turn streams. The application picks between this and `compact_off`
    /// by its setting; the model holds no UI setting.
    pub compact_on: Fold,
    /// The default fold while Compact is off, which is also the row's own
    /// `fold`: always open.
    pub compact_off: Fold,
}

impl GroupHead {
    /// The disclosure keeps its title while its children open or close.
    pub fn title(&self) -> &str {
        self.intent.as_deref().unwrap_or(&self.label)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Pending,
    Approved,
    Denied,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ApprovalRow {
    /// the originating call's display label; raw protocol identity stays
    /// in the pending approval.
    pub tool: Arc<str>,
    /// What the server says the call does, whole.
    pub effect: Arc<str>,
    /// The id the protocol gives the call being approved.
    pub call_id: Arc<str>,
    /// The `Tool` row of that call, when the feed has one. `None` for a
    /// call of another session (a subagent's approval a parent relays),
    /// and for one that shows no row of its own.
    pub call: Option<RowId>,
    /// The call's full command, path, query or arguments as its arguments
    /// give them, not the line's cut hint: what the reader allows. Empty
    /// when the call is not in this session's feed.
    pub subject: Arc<str>,
    pub required: bool,
    pub decision: Decision,
    /// The recorded reason of a decision.
    pub reason: Arc<str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct QueryOption {
    pub title: Arc<str>,
    pub description: Arc<str>,
    pub recommended: bool,
    pub chosen: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct QueryRow {
    /// The original question, kept for copying and protocol operations.
    pub question: Arc<str>,
    pub(super) inline: Option<(Arc<str>, Arc<[Span]>)>,
    pub hint: Arc<str>,
    pub multiple: bool,
    pub options: Vec<QueryOption>,
    /// The reader's reply in words: the chosen titles, then their text.
    pub answer: Arc<str>,
}

impl QueryRow {
    /// Text and semantic spans when the question's inline Markdown was
    /// transformed. Fonts and colors belong to the painter.
    pub fn inline(&self) -> Option<(&str, &[Span])> {
        self.inline
            .as_ref()
            .map(|(text, spans)| (text.as_ref(), spans.as_ref()))
    }
    /// The question as shown, including the literal fallback for non-paragraphs.
    pub fn words(&self) -> &str {
        self.inline()
            .map_or_else(|| self.question.trim(), |(text, _)| text)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum QuestionState {
    Pending,
    Answered,
    Withdrawn,
}

#[derive(Debug, PartialEq, Eq)]
pub struct QuestionRow {
    pub state: QuestionState,
    /// The id the protocol gives the `ask` call.
    pub call_id: Arc<str>,
    /// The id the `ask` call's row would have, when the call is in the
    /// feed's turn. The call has no `Tool` row while this question
    /// stands in for it, so no row carries this id: the application
    /// finds the question by this row, and the call by `call_id`.
    pub call: Option<RowId>,
    pub queries: Vec<QueryRow>,
    /// The reason a question was withdrawn.
    pub reason: Arc<str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AsyncQuestionRow {
    /// The card's id, which its operations name.
    pub id: Arc<str>,
    pub status: ev_protocol::async_question::Status,
    /// Each query, with the saved answer once there is one.
    pub queries: Vec<QueryRow>,
    /// The saved answer's input that was set aside: what Resume names.
    pub attempt: Option<Arc<str>>,
    /// The answer was taken but its turn did not finish: it cannot be
    /// resumed safely.
    pub delivery_uncertain: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    InProgress,
    Done,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PlanStep {
    pub text: Arc<str>,
    pub status: StepStatus,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PlanRow {
    pub title: Arc<str>,
    pub goal: Arc<str>,
    pub steps: Vec<PlanStep>,
    pub done: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TestsHead {
    pub runner: Arc<str>,
    pub total: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    /// "Ran 12 tests" or "Ran 12 tests, 1 failed".
    pub label: Arc<str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TestFileRow {
    pub name: Arc<str>,
    pub is_path: bool,
    pub failed: bool,
    /// "2 tests, 1 failed".
    pub summary: Arc<str>,
    pub cases: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaseStatus {
    Pass,
    Fail,
    Skip,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TestCaseRow {
    pub name: Arc<str>,
    pub status: CaseStatus,
    /// Set for a case that took 100 ms or more.
    pub duration_ms: Option<u64>,
    pub message: Arc<str>,
    pub location: Arc<str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct OriginalsHead {
    /// The calls that reported on the process, the one that started it
    /// first.
    pub count: u32,
    /// The oldest of them that have no row here: the newest 32 show.
    pub hidden: u32,
}

/// One attachment of a message or a tool result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentRef {
    pub name: Arc<str>,
    /// The media type, such as `image/png`.
    pub mime: Arc<str>,
    pub size: u64,
    /// Pixels, 0 when unknown.
    pub width: u32,
    pub height: u32,
    /// The blob reference (the hex SHA-256 of the bytes) that the session
    /// client's `blob(session, reference)` loads.
    pub blob: Arc<str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AttachmentsRow {
    /// This row starts an attachment-only user message.
    pub opens: bool,
    /// The main-journal user message that supplied these attachments.
    pub journal_seq: Option<std::num::NonZeroU64>,
    /// The session that owns the blobs when the row is inlined.
    pub source: Option<SessionKey>,
    pub items: Arc<[AttachmentRef]>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ChildRef {
    /// The child session's id, or the prefix a call named.
    pub key: Arc<str>,
    pub machine: Arc<str>,
    pub task: Arc<str>,
    /// The delegation's status, such as `running` or `done`.
    pub status: Arc<str>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Mode,
    Mail,
    Fork,
    Diagram,
    FileEdit,
    Discard,
    CompactRequested,
    Compact,
    Close,
    /// Live Voice started or ended.
    Voice,
    /// An input nobody typed just then, which opens to its text; `detail`
    /// is what tells one from another while it is closed.
    Automatic(ev_protocol::WorkInput),
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteRow {
    pub kind: NoteKind,
    pub text: Arc<str>,
    /// More text of the note: a mail's body, a diagnostic.
    pub detail: Arc<str>,
    /// The lines a file edit added and removed, which the row draws at
    /// its right as a tool call does; zero for any other note.
    pub lines: (u64, u64),
}

/// A file a turn changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedFile {
    /// As the call named it.
    pub path: Arc<str>,
    /// Under the session's directory, relative to it.
    pub shown: Arc<str>,
    /// The lines it gained and lost over the whole turn.
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, PartialEq)]
pub struct TurnEndRow {
    /// The files its calls changed, each once.
    pub edited: Arc<[EditedFile]>,
    /// The turn's own row: what a Prompt control opens.
    pub turn: super::RowId,
    pub state: TurnState,
    /// "Worked for 2m 5s", including when recovery guidance precedes it.
    pub label: Arc<str>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: Option<f64>,
    /// The error that ended the turn.
    pub error: Option<Arc<str>>,
    /// The connection whose API key is missing.
    pub missing_key: Option<Arc<str>>,
    /// The known source machine of this credential end, including inline children.
    pub missing_key_machine: Option<Arc<str>>,
    /// The turn has no prompt bubble to carry its Prompt button (it began
    /// with no words of the reader's): the end line carries it instead.
    pub prompt_here: bool,
}
