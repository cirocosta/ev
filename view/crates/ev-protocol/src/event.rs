use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// A point in time as the server writes it: RFC 3339 with an offset.
pub type Time = DateTime<FixedOffset>;

// persisted event types, in the order a log uses them.
pub const TYPE_SESSION: &str = "session";
pub const TYPE_INPUT: &str = "input";
pub const TYPE_DISCARD: &str = "discard";
pub const TYPE_TURN_START: &str = "turn.start";
pub const TYPE_MESSAGE: &str = "message";
pub const TYPE_APPROVAL: &str = "approval";
pub const TYPE_DECISION: &str = "decision";
pub const TYPE_QUESTION: &str = "question";
pub const TYPE_ANSWER: &str = "answer";
pub const TYPE_TURN_END: &str = "turn.end";
pub const TYPE_COMPACT: &str = "compact";
pub const TYPE_CLOSE: &str = "close";
pub const TYPE_SETTINGS: &str = "settings";
pub const TYPE_META: &str = "meta";
pub const TYPE_MEMORY: &str = "memory";
/// A voice attachment started or ended, or a final line was spoken.
pub const TYPE_VOICE: &str = "voice";

// live-only frames: no sequence number, never persisted, may be missed.
pub const TYPE_STATUS: &str = "status";
pub const TYPE_TEXT: &str = "text";
pub const TYPE_LIVE: &str = "live";
pub const TYPE_CONTROL: &str = "control";
pub const TYPE_PING: &str = "ping";

// turn end statuses.
pub const TURN_DONE: &str = "done";
pub const TURN_INTERRUPTED: &str = "interrupted";
pub const TURN_FAILED: &str = "error";

/// Whether a turn that ended with `status` failed: Go writes `error`;
/// older viewers and fixtures say `failed`.
pub fn turn_failed(status: &str) -> bool {
    status == TURN_FAILED || status == "failed"
}

// input delivery modes.
pub const STEER: &str = "steer";
pub const QUEUE: &str = "queue";

// message roles.
pub const ROLE_USER: &str = "user";
/// Starts the text of a user message that ev wrote to show the model
/// what it remembers; a transcript shows it apart from prompts.
pub const MEMORY_HEADER: &str = "[ev memory]";
pub const ROLE_ASSISTANT: &str = "assistant";
pub const ROLE_TOOL: &str = "tool";

/// One entry of a session log, or a live frame when `seq` is zero.
/// Exactly one payload is set, matching `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    #[serde(default)]
    pub seq: u64,
    pub time: Time,
    #[serde(rename = "type")]
    pub kind: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Input>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discard: Option<Discard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_start: Option<TurnStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<Question>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Answer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_end: Option<TurnEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact: Option<Compact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<MetaChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<crate::GoalChange>,
    /// A person's change of one of the session's facts; dropped when
    /// malformed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub memory: Option<Version>,
    /// What a voice attachment did; dropped when malformed. Boxed to
    /// keep events small.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub voice: Option<Box<Voice>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<Live>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
}

impl Event {
    /// Reports whether the event belongs to the log rather than being a
    /// live frame.
    pub fn persisted(&self) -> bool {
        self.seq != 0
    }
}

/// The first event of a log.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub cwd: String,
    pub created: Option<Time>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    #[serde(default)]
    pub settings: Settings,
    /// Set on a subagent's session (API 4 and later).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
}

/// Links a child session to the session and tool call that started it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parent {
    pub session: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub machine: String,
    pub call: String,
}

/// A switch of the model or the effort from the next turn on; an empty
/// field keeps its value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
}

/// A person's edit of what names a session. `None` keeps a field, and an
/// empty one clears it, so that the label routine's shows again. The
/// server fills in the client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client: String,
}

/// What people set of a session; it wins over the label routine's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub title: Option<Edited>,
    pub description: Option<Edited>,
}

impl Meta {
    /// Applies a person's change made at `time`.
    pub fn edit(&mut self, change: &MetaChange, time: Time) {
        let field = |old: &mut Option<Edited>, text: &Option<String>| match text.as_deref() {
            None => {}
            Some("") => *old = None,
            Some(text) => {
                *old = Some(Edited {
                    text: text.to_string(),
                    client: change.client.clone(),
                    time: Some(time),
                });
            }
        };
        field(&mut self.title, &change.title);
        field(&mut self.description, &change.description);
    }
}

/// Text a person set, the client that set it, and when.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Edited {
    pub text: String,
    pub client: String,
    pub time: Option<Time>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(default)]
    pub permissions: String,
}

/// Text a client submitted, with the id the client chose for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    pub id: String,
    pub text: String,
    pub mode: String,
    /// Comments on parts of the session, whose text the server writes;
    /// dropped when malformed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub review: Option<Review>,
    /// Images uploaded to the session first; the server fills all but
    /// their names. Dropped when malformed.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub attachments: Vec<Attachment>,
    /// The voice delegation this input carries out; dropped when
    /// malformed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub voice: Option<VoiceInput>,
}

/// An input a voice conversation delegated: the request it answers, what
/// the person said, which is the intent, and whether it corrects an
/// earlier revision of the same request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceInput {
    pub request: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub human: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub revision: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub correction: bool,
}

// voice event actions.
pub const VOICE_START: &str = "start";
pub const VOICE_UTTERANCE: &str = "utterance";
pub const VOICE_END: &str = "end";

/// What a voice attachment did: `start` and `end` bracket it, and each
/// `utterance` is a final line that the person (`user`) or the voice
/// (`assistant`) spoke. `by` names the client that started it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub by: String,
}

/// An image a user sent, named by `ref`, the hex SHA-256 of its bytes,
/// which the session's server keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    #[serde(rename = "ref")]
    pub reference: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
}

/// A reader's comments on parts of a session, sent as one input.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub summary: String,
    pub comments: Vec<Comment>,
}

// comment kinds: what a comment is about.
pub const COMMENT_DIFF: &str = "diff";
pub const COMMENT_TEXT: &str = "text";
pub const COMMENT_PROMPT: &str = "prompt";
pub const COMMENT_TOOL: &str = "tool";
pub const COMMENT_TEST: &str = "test";
pub const COMMENT_PLAN: &str = "plan";
pub const COMMENT_QUESTION: &str = "question";

/// One comment of a review: what it is about (`kind`), where a client
/// shows it (`anchor`), where and what it is for the model (`location`,
/// `quote`), and the text that should replace quoted diff lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Comment {
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub anchor: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub location: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub quote: String,
    pub comment: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub suggestion: String,
}

/// Queued input that will not run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discard {
    pub input: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStart {
    pub id: String,
}

/// One conversation message: a user message names the input it
/// delivered, and a tool message reports whether the tool failed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    /// What a tool call did, from servers that record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<Facts>,
    /// The model call that produced an assistant message, from servers
    /// that record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<ModelCall>,
    /// When a tool call ran, from servers that record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
    /// The refs and file links of an answer, from servers with
    /// annotations on; dropped when malformed.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub marks: Vec<Mark>,
    /// The images of a user message; dropped when malformed.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub attachments: Vec<Attachment>,
    /// What ev showed the model of its memory, on a user message it wrote;
    /// dropped when malformed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub memory: Option<Recall>,
    /// The exact location of skill context generated by the server.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skill: String,
    /// Marks a user message that ev wrote with what was said in a voice
    /// conversation that ended; its text starts with [`VOICE_HEADER`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub voice: bool,
}

/// Starts the text of the user message that carries a voice
/// conversation's discussion into the session's context.
pub const VOICE_HEADER: &str = "Voice discussion context (";

// mark kinds.
pub const MARK_REF: &str = "ref";
pub const MARK_FILE: &str = "file";

/// A link of an answer that clients draw: a claim linked to a tool result
/// (`ref`), a file (`file`), or an `ev:` link of a kind this server does
/// not support. `src` spans the whole link and `text` its words, as byte
/// offsets into the message text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub kind: String,
    pub src: [usize; 2],
    pub text: [usize; 2],
    /// The shell id a ref names.
    #[serde(default, rename = "ref", skip_serializing_if = "String::is_empty")]
    pub reference: String,
    /// The calls a ref resolved to: the run, then its polls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub line: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub end_line: usize,
    /// Why a link shows as plain words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub invalid: String,
}

impl Mark {
    /// Whether this is an `ev:` link, which clients count to match marks
    /// with the links they parse.
    pub fn is_ev(&self) -> bool {
        self.kind != MARK_FILE
    }

    /// The call a valid ref opens.
    pub fn call(&self) -> Option<&str> {
        let valid = self.kind == MARK_REF && self.invalid.is_empty();
        self.calls.first().filter(|_| valid).map(String::as_str)
    }
}

/// Whether a number is zero, which serde leaves out.
pub(crate) fn is_zero<T: Default + PartialEq>(n: &T) -> bool {
    *n == T::default()
}

/// Decodes a list or nothing, so a malformed list never fails its message.
fn lenient_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// One model call: when it started, how long it took, and its tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCall {
    pub start: Time,
    #[serde(default)]
    pub duration_ms: i64,
    /// The time to the first streamed output, zero when none streamed.
    #[serde(default)]
    pub first_output_ms: i64,
    #[serde(default)]
    pub retries: i64,
    #[serde(default)]
    pub retry_wait_ms: i64,
    #[serde(default)]
    pub usage: Usage,
}

impl ModelCall {
    pub fn end(&self) -> Time {
        self.start + chrono::Duration::milliseconds(self.duration_ms)
    }
}

/// When a tool ran: after its approval and after the calls before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub start: Time,
    #[serde(default)]
    pub duration_ms: i64,
}

impl Run {
    pub fn end(&self) -> Time {
        self.start + chrono::Duration::milliseconds(self.duration_ms)
    }
}

/// What a tool call did, for the viewer to show without parsing the
/// result text. A call sets at most one field, except that a shell run
/// may add `tests` and a file change adds `diff`; unknown kinds are
/// ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellFacts>,
    /// A test run the shell command reported; dropped when malformed.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub tests: Option<TestFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit: Option<EditFacts>,
    /// The hunks of a file change; dropped when malformed.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub diff: Option<DiffFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<ReadFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<SubagentFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// What a memory call wrote or found; dropped when malformed.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub memory: Option<MemoryFacts>,
}

/// One observation of a shell process; `exit_code` is `None` while it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellFacts {
    pub id: String,
    pub exit_code: Option<i64>,
    pub duration_ms: i64,
    pub background: bool,
    pub output_bytes: u64,
    pub output_lines: u64,
    pub truncated: bool,
}

/// Decodes a value or nothing, so a malformed optional fact never fails
/// its message.
fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

// test case statuses.
pub const TEST_PASS: &str = "pass";
pub const TEST_FAIL: &str = "fail";
pub const TEST_SKIP: &str = "skip";

/// A test run a shell command reported: the cases of each file (or
/// package) and the totals.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestFacts {
    /// go, cargo, pytest, jest, or vitest.
    pub runner: String,
    pub files: Vec<TestFile>,
    pub totals: TestTotals,
}

/// One file, package, or test binary; `tests` may count more cases than
/// `cases` lists when the runner does not list passing ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestFile {
    pub file: String,
    pub tests: u64,
    pub cases: Vec<TestCase>,
}

impl TestFile {
    pub fn failed(&self) -> usize {
        self.cases.iter().filter(|c| c.failed()).count()
    }
}

/// One test: `pass`, `fail`, or `skip`, with why it failed or was
/// skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestCase {
    pub name: String,
    pub status: String,
    pub duration_ms: i64,
    pub message: String,
    pub location: String,
}

impl TestCase {
    pub fn failed(&self) -> bool {
        self.status == TEST_FAIL
    }
}

/// The case counts of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestTotals {
    pub tests: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

/// A file that `edit_file` or `write_file` changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditFacts {
    pub path: String,
    pub added: u64,
    pub removed: u64,
    pub created: bool,
    /// The content before and after the change, by hash.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub before_hash: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub after_hash: String,
}

/// How a session changed one file, from before its first change to now:
/// `net` when the server can vouch for it, and `note` when the reader
/// should know more, such as a change made elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileChange {
    pub path: String,
    pub edits: u64,
    pub created: bool,
    pub added: u64,
    pub removed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<DiffFacts>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// How a file changed, as unified hunks numbered as the lines of the file
/// before and after; `more` counts the lines left out past the limit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffFacts {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub more: u64,
}

/// One changed region with its context. A range starts at its first
/// line, from 1, or at the line before it when empty. Each line starts
/// with ' ' for context, '-' when removed, or '+' when added.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hunk {
    pub old_start: u64,
    pub old_lines: u64,
    pub new_start: u64,
    pub new_lines: u64,
    /// The line above the hunk that names where it is, such as a
    /// function's signature.
    pub section: String,
    pub lines: Vec<String>,
}

/// The lines `read_file` returned, from 1; `end` is zero past the end.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadFacts {
    pub path: String,
    pub start: u64,
    pub end: u64,
    pub total: u64,
}

/// The results of `glob_files` or `grep_files`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchFacts {
    pub matches: u64,
    pub files: u64,
    pub limited: bool,
}

/// The child session of a `subagent` call and how its turn ended.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubagentFacts {
    pub child: String,
    pub machine: String,
    pub status: String,
}

// plan step statuses.
pub const STEP_PENDING: &str = "pending";
pub const STEP_IN_PROGRESS: &str = "in_progress";
pub const STEP_DONE: &str = "done";

/// The work a session set out to do, as a `plan` call wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal: String,
    pub steps: Vec<Step>,
}

/// One step of a plan: `pending`, `in_progress`, or `done`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    pub text: String,
    pub status: String,
}

impl Plan {
    /// How many steps are done.
    pub fn done(&self) -> usize {
        self.steps.iter().filter(|s| s.status == STEP_DONE).count()
    }

    /// The step in progress, or else the first pending one, as
    /// `Plan.Progress` names it in Go.
    pub fn current(&self) -> Option<&Step> {
        let open = |status| self.steps.iter().find(|s| s.status == status);
        open(STEP_IN_PROGRESS).or_else(|| open(STEP_PENDING))
    }
}

/// A model request to run a tool. `arguments` is a JSON object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

/// A tool call waiting for a decision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub call_id: String,
    pub tool: String,
    #[serde(default)]
    pub effect: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub approval: String,
    pub approved: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Questions an `ask` call puts to the reader; the turn waits for an
/// answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub call_id: String,
    #[serde(default)]
    pub questions: Vec<Query>,
}

/// One question with the options the model offers; the reader may always
/// answer in their own words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
    #[serde(default)]
    pub options: Vec<QueryOption>,
    /// More than one option may be chosen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryOption {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

impl Query {
    /// A reply in words: the titles of the chosen options, then the
    /// reader's own text; empty when it says nothing.
    pub fn describe(&self, reply: &Reply) -> String {
        let titles = reply
            .options
            .iter()
            .filter_map(|&i| self.options.get(i).map(|o| o.title.trim().to_string()));
        let text = Some(reply.text.trim().to_string()).filter(|t| !t.is_empty());
        titles.chain(text).collect::<Vec<_>>().join(", ")
    }
}

/// Answers a question with one reply per query; without replies it
/// withdraws the question and gives the reason.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Reply>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// The chosen option indexes and the reader's own words; either may be
/// empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<usize>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEnd {
    pub id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default)]
    pub usage: Usage,
}

/// Tokens of one model call or of several; the cached input and the
/// reasoning are parts of the input and output, when servers say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cached_input_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub reasoning_tokens: i64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_input_tokens += other.cached_input_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }

    pub fn total(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }
}

/// Replaces the messages before `start` with `summary` in the model's
/// context; the log keeps them. Newer servers time the summarizing call
/// and estimate the context's tokens before and after.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compact {
    pub summary: String,
    pub start: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<ModelCall>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub before_tokens: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub after_tokens: usize,
}

/// What a running turn is doing, such as "responding".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub activity: String,
}

/// Continues the text the model streams in turn `turn`: `delta` starts
/// at byte `offset` of the text of the current model call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    #[serde(default)]
    pub turn: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub delta: String,
}

/// Ends the replay of an attach with the state no persisted event holds,
/// including the text the current model call streamed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    #[serde(default)]
    pub status: Status,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub controller: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// The text a client has of the model call that streams: the live frame
/// starts it, text frames extend it, and the assistant message or the end
/// of the turn clears it. `gap` is set when a frame was missed; the text
/// then stays as it was until it clears. Mirrors `event.Streamed`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Streamed {
    pub text: String,
    pub gap: bool,
}

impl Streamed {
    /// Folds `e` into the streamed text and reports whether it changed.
    pub fn apply(&mut self, e: &Event) -> bool {
        match e.kind.as_str() {
            TYPE_TEXT => e.text.as_ref().is_some_and(|t| self.extend(t)),
            TYPE_LIVE => {
                let text = e.live.as_ref().map(|l| l.text.as_str()).unwrap_or_default();
                let changed = self.text != text;
                *self = Self {
                    text: text.to_string(),
                    gap: false,
                };
                changed
            }
            TYPE_TURN_START | TYPE_TURN_END => self.clear(),
            TYPE_MESSAGE if e.message.as_ref().is_some_and(|m| m.role == ROLE_ASSISTANT) => {
                self.clear()
            }
            _ => false,
        }
    }

    /// Drops the text, as when the session view starts over.
    pub fn clear(&mut self) -> bool {
        let changed = !self.text.is_empty();
        *self = Self::default();
        changed
    }

    /// Appends the part of `t` the text lacks; an overlap, as after an
    /// attach whose live text was ahead of the frames, is skipped.
    fn extend(&mut self, t: &Text) -> bool {
        let have = self.text.len();
        let end = t.offset + t.delta.len();
        if self.gap || end <= have {
            return false;
        }
        if t.offset > have {
            self.gap = true;
            return false;
        }
        match t.delta.get(have - t.offset..) {
            Some(rest) => self.text.push_str(rest),
            // the overlap ends inside a character: the frames disagree.
            None => self.gap = true,
        }
        !self.gap
    }
}

/// Names the client that controls the session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    pub client: String,
}

// memory levels.
pub const LEVEL_SESSION: &str = "session";
pub const LEVEL_PROJECT: &str = "project";
pub const LEVEL_MACHINE: &str = "machine";

/// One remembered fact at a level: the session's own, its project's, or
/// its machine's. A forgotten fact is a tombstone that keeps its text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fact {
    pub id: String,
    pub level: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    pub source: FactSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<Time>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<Time>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified: Option<Time>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub forgotten: bool,
}

/// Who wrote a fact or a change: a model's call in a session turn, a
/// person's client, or a routine, and on which machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FactSource {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub turn: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub call: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub routine: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub machine: String,
}

/// A fact as one change left it, with the change, who made it, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Version {
    #[serde(flatten)]
    pub fact: Fact,
    pub change: String,
    pub by: FactSource,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub seq: u64,
}

// memory tool actions.
pub const MEMORY_ADD: &str = "add";
pub const MEMORY_UPDATE: &str = "update";
pub const MEMORY_FORGET: &str = "forget";
pub const MEMORY_SEARCH: &str = "search";

/// What a memory call wrote, as it is now, or found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryFacts {
    pub action: String,
    pub facts: Vec<Fact>,
}

/// What a memory message showed the model: facts it had not seen or that
/// changed, the ids forgotten since, and how many more it could search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recall {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<Fact>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub forgotten: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub more: usize,
}
