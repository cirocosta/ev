use crate::model::{Breakpoints, CacheReported};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

/// A point in time as the server writes it: RFC 3339 with an offset.
pub type Time = DateTime<FixedOffset>;

/// Decodes a [`Time`] as chrono does, reading the shape the server
/// writes (`2026-10-18T22:21:56.587848+02:00`, or `Z`) without chrono's
/// general parser; anything else goes through chrono.
pub(crate) fn server_time<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Time, D::Error> {
    struct Visitor;
    impl serde::de::Visitor<'_> for Visitor {
        type Value = Time;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an RFC 3339 formatted date and time string")
        }

        fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Time, E> {
            match parse_server_time(s.as_bytes()) {
                Some(time) => Ok(time),
                None => s.parse().map_err(E::custom),
            }
        }
    }
    d.deserialize_str(Visitor)
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.F]` with 1 to 9 fraction digits and a
/// `Z` or `+HH:MM` offset, or `None` for any other text.
fn parse_server_time(s: &[u8]) -> Option<Time> {
    use chrono::{NaiveDate, NaiveTime, TimeZone};
    fn num(s: &[u8]) -> Option<u32> {
        s.iter().try_fold(0u32, |n, &b| {
            b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0'))
        })
    }
    if s.len() < 20
        || s[4] != b'-'
        || s[7] != b'-'
        || s[10] != b'T'
        || s[13] != b':'
        || s[16] != b':'
    {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(
        i32::try_from(num(&s[..4])?).ok()?,
        num(&s[5..7])?,
        num(&s[8..10])?,
    )?;
    let (hour, minute, second) = (num(&s[11..13])?, num(&s[14..16])?, num(&s[17..19])?);
    if second > 59 {
        return None;
    }
    let mut rest = &s[19..];
    let mut nanos = 0;
    if let [b'.', tail @ ..] = rest {
        let digits = tail.iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        nanos = num(&tail[..digits])? * 10u32.pow(9 - u32::try_from(digits).ok()?);
        rest = &tail[digits..];
    }
    let offset = match rest {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let (hours, minutes) = (num(&[*h1, *h2])?, num(&[*m1, *m2])?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let seconds = i32::try_from(hours * 3600 + minutes * 60).ok()?;
            if *sign == b'-' { -seconds } else { seconds }
        }
        _ => return None,
    };
    let time = NaiveTime::from_hms_nano_opt(hour, minute, second, nanos)?;
    FixedOffset::east_opt(offset)?
        .from_local_datetime(&date.and_time(time))
        .single()
}

// persisted event types, in the order a log uses them.
pub const TYPE_DELEGATION: &str = "delegation";
pub const TYPE_SESSION: &str = "session";
pub const TYPE_WORKSPACE_BASE: &str = "workspace_base";
/// The sources a session was started with, once every one is resolved.
pub const TYPE_WORKSPACE_SOURCES: &str = "workspace_sources";
pub const TYPE_WORKSPACE_READY: &str = "workspace_ready";
pub const TYPE_WORKSPACE_ERROR: &str = "workspace_error";
/// Preparation began again after a `workspace_error`, which it clears.
pub const TYPE_WORKSPACE_RETRY: &str = "workspace_retry";
/// A pod session's pod was gone, and the server started another from the
/// session volume; `pod_restart.uid` names the new pod.
pub const TYPE_POD_RESTART: &str = "pod.restart";
pub const TYPE_INPUT: &str = "input";
pub const TYPE_DISCARD: &str = "discard";
pub const TYPE_TURN_START: &str = "turn.start";
pub const TYPE_PROMPT: &str = "prompt";
pub const TYPE_MESSAGE: &str = "message";
pub const TYPE_REASONING: &str = "reasoning";
pub const TYPE_APPROVAL: &str = "approval";
pub const TYPE_DECISION: &str = "decision";
pub const TYPE_QUESTION: &str = "question";
pub const TYPE_ANSWER: &str = "answer";
pub const TYPE_TURN_END: &str = "turn.end";
pub const TYPE_COMPACT: &str = "compact";
pub const TYPE_CLOSE: &str = "close";
pub const TYPE_SETTINGS: &str = "settings";
pub const TYPE_PLANNING: &str = "planning";
pub const TYPE_META: &str = "meta";
pub const TYPE_FORK_CREATED: &str = "fork.created";
pub const TYPE_FORK_ORIGIN: &str = "fork.origin";
pub const TYPE_OBSERVATION: &str = "observation";
pub const TYPE_FILE_EDIT: &str = "file.edit";
pub const TYPE_DIAGRAM_REPAIR: &str = "diagram.repair";
/// A tool call a code-mode program made, recorded before its approval or
/// execution. It stays out of the model conversation.
pub const TYPE_CODEMODE_CALL: &str = "codemode.call";
/// The result of a code-mode program's tool call.
pub const TYPE_CODEMODE_RESULT: &str = "codemode.result";

/// The tool that runs code-mode programs.
pub const CODEMODE_TOOL: &str = "codemode";

/// The tool that starts subagents.
pub const SUBAGENT_TOOL: &str = "subagent";

/// What a status says while its session compacts.
pub const ACTIVITY_COMPACTING: &str = "compacting";

pub const CODEMODE_MAX_RECIPES: u32 = 32;
pub const CODEMODE_MAX_OPEN_READS: usize = 32;
/// The tools that only read. Three policies share this list, so a change moves
/// them all: code mode defers only these, the tool set schedules them
/// independently, and a pod session's call to one leaves its workspace clean.
pub const READ_ONLY_TOOLS: &[&str] = &["read_file", "glob_files", "grep_files"];
pub const REQUEST_GOAL_TOOL: &str = "request_goal";
pub const REQUEST_PLAN_MODE_TOOL: &str = "request_plan_mode";

/// Tools a code-mode program may not call: itself, the plan the person
/// sees, and tools that interact with people or other sessions.
pub const CODEMODE_FORBIDDEN: &[&str] = &[
    CODEMODE_TOOL,
    "plan",
    "present_plan",
    REQUEST_GOAL_TOOL,
    REQUEST_PLAN_MODE_TOOL,
    "ask",
    crate::async_question::TOOL,
    SUBAGENT_TOOL,
    "report_bug",
    "session_self",
    "session_list",
    "session_inspect",
    "session_read",
    "session_send",
    "session_submit",
    "session_answer",
    "session_archive_preview",
    "session_archive_apply",
    "session_schedule",
    "session_attention",
    "session_context",
    "session_update",
];
/// A voice attachment started or ended, or a final line was spoken.
pub const TYPE_VOICE: &str = "voice";
/// Peer mail a session received; it never schedules a turn.
pub const TYPE_MAIL: &str = "mail";
/// A session's outbox record of mail it is about to deliver.
pub const TYPE_MAIL_SENT: &str = "mail.sent";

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

/// Whether a turn that ended with `status` failed.
pub fn turn_failed(status: &str) -> bool {
    status == TURN_FAILED
}

// input delivery modes.
pub const STEER: &str = "steer";
pub const QUEUE: &str = "queue";

// message roles.
pub const ROLE_USER: &str = "user";
pub const ROLE_ASSISTANT: &str = "assistant";
pub const ROLE_TOOL: &str = "tool";
/// A live-only bounded child tool completion, never tool output.
pub const TYPE_CHILD_ACTIVITY: &str = "child.activity";

/// One entry of a session log, or a live frame when `seq` is zero.
/// Exactly one payload is set, matching `kind`. Large payloads that few
/// events carry are boxed: a long log's events move and free faster.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Event {
    #[serde(default)]
    pub seq: u64,
    #[serde(deserialize_with = "server_time")]
    pub time: Time,
    #[serde(rename = "type")]
    pub kind: String,

    #[serde(default)]
    pub session: Option<Box<Session>>,
    #[serde(default)]
    pub project_association: Option<Box<ProjectAssociation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels_set: Option<Box<crate::session_labels::SetLabels>>,
    #[serde(default)]
    pub delegation: Option<Box<DelegationChange>>,
    #[serde(default)]
    pub delegation_budget: Option<Box<crate::SubagentReservation>>,
    #[serde(default)]
    pub file_edit: Option<Box<FileEdit>>,
    #[serde(default)]
    pub shell_lifecycle: Option<Box<crate::ShellLifecycle>>,
    #[serde(default)]
    pub workspace_base: Option<Box<WorkspaceBase>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_sources: Option<Box<WorkspaceSources>>,
    #[serde(default)]
    pub workspace_ready: Option<Box<WorkspaceReady>>,
    #[serde(default)]
    pub workspace_error: Option<Box<WorkspaceError>>,
    #[serde(default)]
    pub input: Option<Box<Input>>,
    #[serde(default)]
    pub discard: Option<Box<Discard>>,
    #[serde(default)]
    pub turn_start: Option<TurnStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<Box<crate::peer::Mail>>,
    #[serde(default)]
    pub message: Option<Message>,
    #[serde(default)]
    pub thinking: Option<Box<crate::Thinking>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Box<Reasoning>>,
    #[serde(default)]
    pub prompt: Option<Box<Prompt>>,
    #[serde(default)]
    pub approval: Option<Box<Approval>>,
    #[serde(default)]
    pub decision: Option<Box<Decision>>,
    #[serde(default)]
    pub question: Option<Box<Question>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_question: Option<Box<crate::async_question::Record>>,
    #[serde(default)]
    pub answer: Option<Box<Answer>>,
    #[serde(default)]
    pub turn_end: Option<Box<TurnEnd>>,
    #[serde(default)]
    pub compact: Option<Box<Compact>>,
    #[serde(default)]
    pub settings: Option<Box<Change>>,
    #[serde(default)]
    pub meta: Option<Box<MetaChange>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_created: Option<Box<ForkCreated>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_origin: Option<Box<ForkOrigin>>,
    #[serde(default)]
    pub observation: Option<Box<Observation>>,
    #[serde(default)]
    pub goal: Option<Box<crate::GoalChange>>,
    #[serde(default)]
    pub planning: Option<Box<Planning>>,
    /// What a voice attachment did; dropped when malformed. Boxed to
    /// keep events small.
    #[serde(default, deserialize_with = "lenient")]
    pub voice: Option<Box<Voice>>,
    #[serde(default, deserialize_with = "lenient")]
    pub diagram_repair: Option<Box<DiagramRepair>>,
    #[serde(default)]
    pub codemode_call: Option<Box<CodeModeCall>>,
    #[serde(default)]
    pub codemode_result: Option<Box<CodeModeResult>>,

    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub text: Option<Text>,
    #[serde(default)]
    pub live: Option<Box<Live>>,
    #[serde(default)]
    pub control: Option<Control>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_activity: Option<Box<ChildActivity>>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub ping: Option<Box<Ping>>,
}

/// A child tool's bounded completion summary. This frame carries no durable
/// sequence and may be coalesced or missed without changing session state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ChildActivity {
    pub child: String,
    pub machine: String,
    pub tool: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hint: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

/// Why a stream attaches again, on the `ping` it sends before that
/// attach's replay; a plain keep-alive has none. A client that skips it
/// still receives every record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Ping {
    pub reason: AttachReason,
    /// Transient frames that the subscriber's full queue rejected.
    pub missed: u64,
}

/// Why a stream attaches again; reasons from newer servers read as
/// `Other`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachReason {
    #[default]
    None,
    /// The subscriber fell behind and the session removed it.
    Slow,
    #[serde(other)]
    Other,
}

// every decoded event moves this much, and a replay keeps one per event.
const _: () = assert!(size_of::<Event>() <= 1024);

impl Event {
    /// Reports whether the event belongs to the log rather than being a
    /// live frame.
    pub fn persisted(&self) -> bool {
        self.seq != 0
    }
}

/// Harness feedback about a visual block, never a user or assistant message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct DiagramRepair {
    #[serde(default)]
    pub message_seq: u64,
    #[serde(default)]
    pub replacement_seq: u64,
    pub turn: String,
    pub target: String,
    pub block: u64,
    pub language: String,
    pub attempt: u64,
    pub status: String,
    #[serde(default)]
    pub diagnostic: String,
    #[serde(default)]
    pub source: String,
}

/// The exact instructions and opaque tool specifications captured for a turn.
/// Both are shared: sessions with the same instructions and tools, as most
/// on one server have, keep one copy between them once folded.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prompt {
    pub turn: String,
    pub instructions: Arc<str>,
    pub scope: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instruction_sources: Vec<InstructionSource>,
    #[serde(default, skip_serializing_if = "<[Opaque]>::is_empty")]
    pub tools: Arc<[Opaque]>,
}

impl Prompt {
    /// This prompt with its instructions and tools replaced by the copies
    /// an equal prompt folded before it in this process still holds.
    #[must_use]
    pub fn shared(mut self) -> Self {
        use std::hash::{BuildHasher, Hash, Hasher, RandomState};
        use std::sync::{LazyLock, Mutex};
        static STATE: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        static TEXTS: LazyLock<Kept<str>> = LazyLock::new(Mutex::default);
        static TOOLS: LazyLock<Kept<[Opaque]>> = LazyLock::new(Mutex::default);
        /// A text's length and five samples of it, at its ends and
        /// between them: enough to find the copy to compare with, at no
        /// cost that grows with tens of kilobytes. texts that differ only
        /// in a path or a date in their middle mostly differ in a sample.
        fn ends(hasher: &mut impl Hasher, text: &str) {
            let bytes = text.as_bytes();
            bytes.len().hash(hasher);
            for quarter in 0..=4 {
                let start = (bytes.len().saturating_sub(64) / 4) * quarter;
                bytes[start..(start + 64).min(bytes.len())].hash(hasher);
            }
        }
        let mut text = STATE.build_hasher();
        ends(&mut text, &self.instructions);
        self.instructions = share(&TEXTS, text.finish(), self.instructions);
        let mut tools = STATE.build_hasher();
        self.tools.len().hash(&mut tools);
        for tool in self.tools.first().into_iter().chain(self.tools.last()) {
            ends(&mut tools, tool.get());
        }
        self.tools = share(&TOOLS, tools.finish(), self.tools);
        self
    }
}

/// The live copies of shared texts, by a hash of their content.
type Kept<T> = std::sync::Mutex<std::collections::HashMap<u64, Vec<std::sync::Weak<T>>>>;
/// The one live copy among `kept` equal to `value`, or `value` kept as it.
fn share<T: ?Sized + PartialEq>(kept: &Kept<T>, hash: u64, value: Arc<T>) -> Arc<T> {
    use std::sync::Weak;
    let mut kept = kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(copy) = kept
        .get(&hash)
        .into_iter()
        .flatten()
        .filter_map(Weak::upgrade)
        .find(|copy| *copy == value)
    {
        return copy;
    }
    // a weak reference holds its text's memory until it is dropped: before
    // another is kept, every one that no prompt holds goes, whichever text
    // it was of.
    kept.retain(|_, copies| {
        copies.retain(|copy| copy.strong_count() > 0);
        !copies.is_empty()
    });
    kept.entry(hash).or_default().push(Arc::downgrade(&value));
    value
}

/// A JSON value kept as its text, which only some readers decode: a
/// prompt's tool specifications are large, and few readers look inside.
/// Two are equal when their texts are.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Opaque(pub Box<serde_json::value::RawValue>);

impl Opaque {
    pub fn get(&self) -> &str {
        self.0.get()
    }
    /// The decoded value; text that is not JSON, which the decoder never
    /// keeps, is null.
    pub fn value(&self) -> serde_json::Value {
        serde_json::from_str(self.get()).unwrap_or_default()
    }
}

impl PartialEq for Opaque {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

/// A recorded instruction file, not rediscovered from the current filesystem.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstructionSource {
    pub path: String,
    pub text: String,
}

/// a move between work projects, as journals from before labels record it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProjectAssociation {
    pub request_id: String,
    pub expected_revision: u64,
    pub project_id: String,
}

/// The first event of a log.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Session {
    /// The server's identity for this journal, absent from older recordings.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub incarnation: Option<String>,
    /// Explicit organizational association; absent on historical journals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Creation-time labels, including a deliberately empty set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<crate::session_labels::Label>>,
    /// The server allocated this session's directory.
    #[serde(default)]
    pub general: bool,
    /// The session is a chapter of the server's assistant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Assistant>,
    #[serde(default)]
    pub fork: Option<Fork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceIntent>,
    /// The volume this session runs in and the inputs copied into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<SessionVolume>,
    /// The pod that runs this session's tools, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod: Option<SessionPod>,
    pub id: String,
    pub cwd: String,
    /// When the session started: the `session` event's time, which the
    /// fold fills in; writers leave it out.
    pub created: Option<Time>,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub instruction_sources: Vec<InstructionSource>,
    #[serde(default)]
    pub settings: Settings,
    /// Set on a subagent's session (API 4 and later).
    #[serde(default)]
    pub parent: Option<Parent>,
    #[serde(default)]
    pub companion: Option<Companion>,
    /// The skill catalog discovered when the session started; a managed
    /// session's comes with `workspace_ready` instead.
    #[serde(default)]
    pub skills: Vec<Skill>,
    /// The project a session started inside of was discovered from.
    #[serde(default)]
    pub discovery: Option<Discovery>,
}

/// A chapter of the assistant: the conversation each server keeps open. A
/// chapter ends when its journal nears the size limit, and the next goes on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Assistant {
    /// Omitted only for the legacy standing assistant.
    #[serde(
        deserialize_with = "crate::assistants::AssistantId::read_owner",
        serialize_with = "crate::assistants::AssistantId::write_owner",
        skip_serializing_if = "crate::assistants::AssistantId::is_default"
    )]
    pub owner: crate::assistants::AssistantId,
    /// From one.
    pub chapter: u64,
    /// The session of the chapter before this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// What a person called the assistant in a chapter before this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// The project root a session's instructions and skills were read from,
/// when it started under a project's owned directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Discovery {
    #[serde(default)]
    pub root: String,
}

/// The exact recorded message from which an independent session started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Fork {
    pub session: String,
    pub seq: u64,
}

/// A durable receipt in the origin, with the fork's title at creation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ForkCreated {
    pub session: String,
    pub seq: u64,
    pub title: String,
}

/// The boundary after inherited history, before the fork's own work.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ForkOrigin {
    pub session: String,
    pub seq: u64,
    pub title: String,
    pub fork_title: String,
}

/// Links a child session to the session and tool call that started it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Parent {
    pub session: String,
    #[serde(default)]
    pub machine: String,
    pub call: String,
}

/// A switch of the provider, the model, or the effort from the next turn
/// on; an empty field keeps its value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Change {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
}

/// A person's edit of what names a session. `None` keeps a field, and an
/// empty one clears it, so that the label routine's shows again. The
/// server fills in the client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client: String,
    /// Set by the native tool, never by an HTTP client.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub session_authored: bool,
    /// Set by the owner for an approved cross-session edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegated: Option<DelegatedMeta>,
    /// Digest of the original native proposal, including any unchanged fields.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub proposal: String,
    /// The request that made the change; a repeat answers this record.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request: String,
}

/// Server-recorded origin of a delegated edit. `MetaChange.client` also
/// names the assistant session, not a controller credential.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DelegatedMeta {
    pub assistant_session: String,
    pub assistant_incarnation: String,
    pub assistant_turn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_through: Option<u64>,
}

/// What people set of a session; it wins over the label routine's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Meta {
    pub title: Option<Edited>,
    pub description: Option<Edited>,
    /// The seq of the record that last set or cleared the title, 0 when
    /// none did: unlike the text, it changes on a return to an old value.
    #[serde(skip_serializing_if = "is_zero")]
    pub title_revision: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub description_revision: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub title_session_authored: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_delegated: Option<DelegatedMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_delegated: Option<DelegatedMeta>,
}

impl Meta {
    /// Applies a person's change recorded at `seq` and `time`.
    pub fn edit(&mut self, change: &MetaChange, seq: u64, time: Time) {
        let field = |old: &mut Option<Edited>, revision: &mut u64, text: &Option<String>| {
            if let Some(text) = text {
                *old = edited(text, &change.client, time);
                *revision = seq;
                return true;
            }
            false
        };
        if field(&mut self.title, &mut self.title_revision, &change.title) {
            self.title_session_authored = change.session_authored && self.title.is_some();
            self.title_delegated.clone_from(&change.delegated);
        }
        if field(
            &mut self.description,
            &mut self.description_revision,
            &change.description,
        ) {
            self.summary_delegated.clone_from(&change.delegated);
        }
    }
}

/// An empty text clears a field, so that the automatic one shows.
pub(crate) fn edited(text: &str, client: &str, time: Time) -> Option<Edited> {
    (!text.is_empty()).then(|| Edited {
        text: text.to_owned(),
        client: client.to_owned(),
        time: Some(time),
    })
}

/// Text a person set, the client that set it, and when.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Edited {
    pub text: String,
    pub client: String,
    pub time: Option<Time>,
}

/// The permission mode that refuses every call with an effect outside the
/// session's own journal, and asks no one.
pub const PERMISSIONS_READ_ONLY: &str = "read-only";

/// Whether `mode` names a permission mode. A session keeps the mode it
/// starts with.
pub fn valid_permissions(mode: &str) -> bool {
    matches!(mode, "ask" | "full-access" | PERMISSIONS_READ_ONLY)
}

/// Who runs a session's turns, with which model, and how tools are
/// approved. An empty provider is codex, ev's own loop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub permissions: String,
}

/// Text a client submitted, with the id the client chose for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Input {
    /// The compaction-paused turn this input resumes; refused unless that
    /// turn is still paused. Ordinary input clears a pause without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implementation: Option<PlanImplementation>,
    /// The presented revision a queued plan comment was written against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_revision: Option<Box<str>>,
    /// Asks for one compaction of the conversation and no model answer;
    /// see [`Input::check_compact`] for the shape it requires.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
    /// The running turn this steering input is for: refused unless that
    /// turn runs, and withdrawn when it ends before reading it. See
    /// [`Input::check_turn`] for the shape it requires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Box<str>>,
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
    /// Who wrote the text when a person did not: [`INPUT_FROM_PARENT`],
    /// [`INPUT_FROM_NOTIFICATION`], [`INPUT_FROM_GOAL`] or [`INPUT_FROM_SCHEDULE`]. The server sets
    /// it; the input command
    /// has no such field. Empty, as in journals older than the field, it
    /// reads as a person's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// The schedule behind [`INPUT_FROM_SCHEDULE`], set by the server.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schedule: String,
}

// who wrote an input's text, as its message records it in `from`; a
// message without `from` is a person's.
/// A parent session's task or stop request.
pub const INPUT_FROM_PARENT: &str = "parent";
/// Prefix of server-authored delegated input: assistant session/incarnation.
pub const INPUT_FROM_DELEGATED_PREFIX: &str = "delegated/";

/// Decode the immutable server-owned source of a delegated input.
pub fn delegated_input_source(from: &str) -> Option<(&str, &str)> {
    let (session, incarnation) = from
        .strip_prefix(INPUT_FROM_DELEGATED_PREFIX)?
        .split_once('/')?;
    (crate::is_lower_hex(session, 32) && crate::is_lower_hex(incarnation, 32))
        .then_some((session, incarnation))
}
/// A scheduled prompt written by the server.
pub const INPUT_FROM_SCHEDULE: &str = "schedule";
/// Server-owned receipt of an explicit shell command, never ordinary input.
pub const INPUT_FROM_HUMAN_SHELL: &str = "human_shell";
/// A shell receipt was handed to its dedicated worker.
pub const HUMAN_SHELL_CONSUMED: &str = "handed to the shell worker";
/// An incomplete shell receipt must not be run as text or started again.
pub const HUMAN_SHELL_UNSTARTED: &str = "the shell command could not be started safely";
/// The wrapper of a plan a person accepted, around the plan a model wrote.
pub const INPUT_FROM_PLAN: &str = "plan";
/// A voice assistant's delegation, with the person's transcript.
pub const INPUT_FROM_VOICE: &str = "voice";
/// A notification action's text, which the server wrote.
pub const INPUT_FROM_NOTIFICATION: &str = "notification";
/// A goal's resume or continuation prompt, which the server wrote around
/// the objective, with the auditor's reason when one judged the turn.
pub const INPUT_FROM_GOAL: &str = "goal";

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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Voice {
    pub action: String,
    pub role: String,
    pub text: String,
    pub by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utterance_id: Option<String>,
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

/// An input removed from the queue without a conversation message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Discard {
    pub input: String,
    pub reason: String,
}

impl Discard {
    /// Shell and compaction handoffs also use the journal's discard record.
    pub(crate) fn consumed(&self, input: &Input) -> bool {
        (input.from == INPUT_FROM_HUMAN_SHELL && self.reason == HUMAN_SHELL_CONSUMED)
            || (input.compact && self.reason == COMPACT_REQUESTED)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TurnStart {
    pub id: String,
    /// This turn runs only a literal shell command, without a model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub human_shell: bool,
    /// A harness boundary delivered with this turn; absent in legacy journals.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notice: String,
}

/// Client-visible reasoning from one model request, independent of native replay.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Reasoning {
    pub turn: String,
    /// Wall time from the start of the request to the first output item.
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One conversation message: a user message names the input it
/// delivered, and a tool message reports whether the tool failed.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[allow(clippy::struct_excessive_bools)] // independent flags mirror the wire protocol.
pub struct Message {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub delegation: String,
    /// The received peer mail this user message delivers; its text is
    /// attributed data, never a human request.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mail: String,
    pub role: String,
    /// The provider's assistant message phase, when available.
    #[serde(
        default,
        deserialize_with = "crate::model::deserialize_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub phase: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: String,
    /// A direct controller command rendered as a tool row, not a model message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub human_shell: bool,
    #[serde(default)]
    pub input: String,
    /// Server-recorded origin of a delivered input.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub from: WorkInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_answer: Option<Box<crate::async_question::Correlation>>,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub interrupted: bool,
    /// A call closed before it ran, because new input arrived.
    #[serde(default)]
    pub skipped: bool,
    /// What a tool call did, from servers that record it; boxed, as
    /// most messages have none.
    #[serde(default)]
    pub facts: Option<Box<Facts>>,
    /// The model call that produced an assistant message, from servers
    /// that record it.
    #[serde(default)]
    pub call: Option<ModelCall>,
    /// When a tool call ran, from servers that record it.
    #[serde(default)]
    pub run: Option<Run>,
    /// The refs and file links of an answer, from journals recorded with
    /// annotations on; dropped when malformed.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub marks: Vec<Mark>,
    /// The images of a user message; dropped when malformed.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub attachments: Vec<Attachment>,
    /// The exact location of skill context generated by the server.
    #[serde(default)]
    pub skill: String,
    /// Builtin planning context, not a prompt or skill.
    #[serde(default)]
    pub planning: bool,
    /// Marks a user message that ev wrote with what was said in a voice
    /// conversation that ended; its text starts with [`VOICE_HEADER`].
    #[serde(default)]
    pub voice: bool,
}

/// Delivered inputs nobody typed just then: ev wrote them, or a schedule ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkInput {
    Goal,
    Plan,
    Schedule,
    #[default]
    #[serde(other)]
    Other,
}

impl WorkInput {
    /// What a feed calls such an input instead of showing it as the
    /// reader's own message.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Goal => Some("Goal continuation"),
            Self::Plan => Some("Implement the accepted plan"),
            Self::Schedule => Some("Scheduled run"),
            Self::Other => None,
        }
    }
}

/// The text the model reads for a scheduled run: it must not take one for
/// the person speaking now.
pub fn scheduled_message(schedule: &str, instruction: &str) -> String {
    format!(
        "[ev schedule {schedule}: an unattended scheduled run of an instruction the person approved earlier. They are not speaking now.]\n\n{instruction}"
    )
}

/// How many seconds a timer waits for its session to be idle, unless it is
/// given an end.
pub const TIMER_WAIT: i64 = 7 * 86_400;

/// A ticker's interval as it reads after "every": `hour`, `3 minutes`.
pub fn schedule_period(seconds: i64) -> String {
    let (size, unit) = [(86_400, "day"), (3600, "hour"), (60, "minute")]
        .into_iter()
        .find(|(size, _)| seconds % size == 0)
        .unwrap_or((1, "second"));
    match seconds / size {
        1 => unit.into(),
        count => format!("{count} {unit}s"),
    }
}

/// The instruction alone, of a text [`scheduled_message`] made.
pub fn scheduled_instruction(text: &str) -> &str {
    text.strip_prefix("[ev schedule ")
        .and_then(|rest| rest.split_once("]\n\n"))
        .map_or(text, |(_, instruction)| instruction)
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Mark {
    pub kind: String,
    pub src: [usize; 2],
    pub text: [usize; 2],
    /// The shell id a ref names.
    #[serde(default, rename = "ref")]
    pub reference: String,
    /// The calls a ref resolved to: the run, then its polls.
    #[serde(default)]
    pub calls: Vec<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub end_line: usize,
    /// Why a link shows as plain words.
    #[serde(default)]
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
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct ModelCall {
    #[serde(deserialize_with = "server_time")]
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
    /// Whether the answer carried its cache counts, which tells a zero
    /// in `usage` from a count the provider left out. This and the three
    /// fields after it come from servers and adapters that say: one that
    /// is absent is unknown, not zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_reported: Option<CacheReported>,
    /// How many images, the earliest, the request left out to fit its
    /// image limits. A change from the call before rewrote the history
    /// after the first of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images_left_out: Option<u64>,
    /// How the request marked its cache breakpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_breakpoints: Option<Breakpoints>,
    /// How many message records the session held when it built the
    /// request, which sent none after them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_end: Option<usize>,
}

impl ModelCall {
    pub fn end(&self) -> Time {
        self.start + chrono::Duration::milliseconds(self.duration_ms)
    }
}

/// When a tool ran: after its approval and after the calls before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct Run {
    #[serde(deserialize_with = "server_time")]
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
/// may add `tests`, a file change may add `diff`, and a subagent wait
/// may add `subagents`; unknown kinds are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Facts {
    pub shell: Option<ShellFacts>,
    /// A test run the shell command reported; dropped when malformed.
    #[serde(deserialize_with = "lenient")]
    pub tests: Option<TestFacts>,
    pub edit: Option<EditFacts>,
    /// The hunks of a file change; dropped when malformed.
    #[serde(deserialize_with = "lenient")]
    pub diff: Option<DiffFacts>,
    pub read: Option<ReadFacts>,
    pub search: Option<SearchFacts>,
    pub subagent: Option<SubagentFacts>,
    /// All results named by a multi-child Wait; `subagent` still names the first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<SubagentFacts>,
    pub plan: Option<Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<PlanProposal>,
}

/// One observation of a shell process; `exit_code` is `None` while it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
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
pub const TEST_FAIL: &str = "fail";
pub const TEST_SKIP: &str = "skip";

/// A test run a shell command reported: the cases of each file (or
/// package) and the totals.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TestFacts {
    /// go, cargo, pytest, jest, or vitest.
    pub runner: String,
    pub files: Vec<TestFile>,
    pub totals: TestTotals,
}

/// One file, package, or test binary; `tests` may count more cases than
/// `cases` lists when the runner does not list passing ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TestTotals {
    pub tests: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

/// A file that `edit_file` or `write_file` changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EditFacts {
    pub path: String,
    pub added: u64,
    pub removed: u64,
    pub created: bool,
    /// The content before and after the change, by hash.
    pub before_hash: String,
    pub after_hash: String,
    /// The bounded first version retained by the server for net changes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub before: String,
}

/// How a session changed one file, from before its first change to now:
/// `net` when the server can vouch for it, and `note` when the reader
/// should know more, such as a change made elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct FileChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub human_edits: Option<u32>,
    pub path: String,
    pub edits: u64,
    pub created: bool,
    pub added: u64,
    pub removed: u64,
    pub net: Option<DiffFacts>,
    /// In the summary view, whether the file has net line counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_available: Option<bool>,
    pub note: String,
}

/// How a file changed, as unified hunks numbered as the lines of the file
/// before and after; `more` counts the lines left out past the limit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct DiffFacts {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub more: u64,
}

/// One changed region with its context. A range starts at its first
/// line, from 1, or at the line before it when empty. Each line starts
/// with ' ' for context, '-' when removed, or '+' when added.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ReadFacts {
    pub path: String,
    pub start: u64,
    pub end: u64,
    pub total: u64,
}

/// The results of `glob_files` or `grep_files`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SearchFacts {
    pub matches: u64,
    pub files: u64,
    pub limited: bool,
}

/// The child session of a `subagent` call and how its turn ended.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SubagentFacts {
    pub child: String,
    pub machine: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DelegationReason>,
}

// plan step statuses.
pub const STEP_PENDING: &str = "pending";
pub const STEP_IN_PROGRESS: &str = "in_progress";
pub const STEP_DONE: &str = "done";

/// The work a session set out to do, as a `plan` call wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default)]
pub struct Plan {
    pub title: String,
    pub goal: String,
    pub steps: Vec<Step>,
}

/// One step of a plan: `pending`, `in_progress`, or `done`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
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

    /// The step in progress, or else the first pending one.
    pub fn current(&self) -> Option<&Step> {
        let open = |status| self.steps.iter().find(|s| s.status == status);
        open(STEP_IN_PROGRESS).or_else(|| open(STEP_PENDING))
    }
}

/// A model request to run a tool. `arguments` is a JSON object.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

/// A tool call waiting for a decision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Approval {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub delegation: String,
    pub id: String,
    pub call_id: String,
    pub tool: String,
    #[serde(default)]
    pub effect: String,
    /// A person must decide even in full-access, including through a
    /// parent's approval relay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
}

/// One tool call of the code-mode call `parent`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeModeCall {
    pub parent: String,
    pub call: ToolCall,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deferred: Option<DeferredRead>,
}

/// Admission facts for one explicitly demanded local read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredRead {
    pub recipe: u32,
    pub stage: u32,
    pub demanded_at: Time,
}

/// Observed worker lifetime; recovery leaves these facts unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    try_from = "DeferredExecutionRecord"
)]
pub enum DeferredExecution {
    NotStarted {},
    Finished {
        queue_ms: u64,
        finished_at: Time,
        joined_at: Time,
        cleanup_ms: u64,
    },
}

/// [`DeferredExecution`] as recorded: newer fields are ignored, but a read
/// that never started cannot carry lifetime facts.
#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DeferredExecutionRecord {
    NotStarted {
        start: Option<IgnoredAny>,
        queue_ms: Option<IgnoredAny>,
        finished_at: Option<IgnoredAny>,
        joined_at: Option<IgnoredAny>,
        cleanup_ms: Option<IgnoredAny>,
    },
    Finished {
        queue_ms: u64,
        finished_at: Time,
        joined_at: Time,
        cleanup_ms: u64,
    },
}

impl TryFrom<DeferredExecutionRecord> for DeferredExecution {
    type Error = &'static str;
    fn try_from(record: DeferredExecutionRecord) -> Result<Self, Self::Error> {
        match record {
            DeferredExecutionRecord::NotStarted {
                start: None,
                queue_ms: None,
                finished_at: None,
                joined_at: None,
                cleanup_ms: None,
            } => Ok(Self::NotStarted {}),
            DeferredExecutionRecord::NotStarted { .. } => {
                Err("a not-started read cannot carry lifetime facts")
            }
            DeferredExecutionRecord::Finished {
                queue_ms,
                finished_at,
                joined_at,
                cleanup_ms,
            } => Ok(Self::Finished {
                queue_ms,
                finished_at,
                joined_at,
                cleanup_ms,
            }),
        }
    }
}

/// The result of the nested call `call` of the code-mode call `parent`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeModeResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<DeferredExecution>,
    pub parent: String,
    pub call: String,
    pub text: String,
    pub failed: bool,
    /// The turn ended before a result arrived; the outcome is unknown.
    pub interrupted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facts: Option<Box<Facts>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
    #[serde(
        deserialize_with = "lenient_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Decision {
    pub approval: String,
    pub approved: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Questions an `ask` call puts to the reader; the turn waits for an
/// answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Question {
    pub id: String,
    pub call_id: String,
    #[serde(default)]
    pub questions: Vec<Query>,
}

/// One question with the options the model offers; the reader may always
/// answer in their own words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Query {
    pub question: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub options: Vec<QueryOption>,
    /// More than one option may be chosen.
    #[serde(default)]
    pub multiple: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct QueryOption {
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// A suggestion, never an implicit selection.
    #[serde(default)]
    pub recommended: bool,
}

impl Query {
    /// A reply in words: the titles of the chosen options, then the
    /// reader's own text; empty when it says nothing.
    pub fn describe(&self, reply: &Reply) -> String {
        let titles = reply
            .options
            .iter()
            .filter_map(|&i| self.options.get(i).map(|o| o.title.trim()));
        let text = Some(reply.text.trim()).filter(|t| !t.is_empty());
        titles.chain(text).collect::<Vec<_>>().join(", ")
    }
}

/// Answers a question with one reply per query; without replies it
/// withdraws the question and gives the reason.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Answer {
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Reply>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Where an answer the standing assistant gave came from; the server
    /// writes it and the answer command has no such field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated: Option<serde_json::Value>,
}

/// The chosen option indexes and the reader's own words; either may be
/// empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<usize>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct TurnEnd {
    /// Goal whose work this turn was opened for, if still current.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal_stall: String,
    /// The ended work was a direct shell command, not a model request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub human_shell: bool,
    #[serde(default)]
    pub reason: EndReason,
    pub id: String,
    pub status: String,
    #[serde(default)]
    pub error: String,
    /// The provider connection to repair, for the `Credentials` reason.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub connection: String,
    #[serde(default)]
    pub usage: Usage,
}

/// Why a turn ended in a way that needs its own recovery; reasons from
/// newer servers read as `Other`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EndReason {
    #[default]
    None,
    /// The summary of earlier messages failed; history is kept and the
    /// session waits for a person.
    Compaction,
    /// The turn's connection has no API key, so nothing was sent; the end
    /// names the connection.
    Credentials,
    #[serde(other)]
    Other,
}

/// Tokens of one model call or of several; the cached input and the
/// reasoning are parts of the input and output, when servers say. The
/// cost is in US dollars, when the provider reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_input_tokens: i64,
    /// Input tokens written to the provider's prompt cache, when it says.
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_write_tokens: i64,
    pub reasoning_tokens: i64,
    pub cost_usd: f64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_input_tokens += other.cached_input_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
        self.cost_usd += other.cost_usd;
    }

    pub fn total(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }
}

/// Replaces the messages before `start` with `summary` in the model's
/// context; the log keeps them. Newer servers time the summarizing call
/// and estimate the context's tokens before and after.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Compact {
    pub summary: String,
    pub start: usize,
    #[serde(default)]
    pub call: Option<ModelCall>,
    #[serde(default)]
    pub before_tokens: usize,
    #[serde(default)]
    pub after_tokens: usize,
}

/// What a running turn is doing, such as "responding".
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Status {
    /// Boxed: rare, and live frames would otherwise grow every event.
    #[serde(default)]
    pub compaction: Option<Box<CompactionProgress>>,
    #[serde(default)]
    pub activity: String,
}

/// Transient progress restored by the authoritative live frame.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Hash, Serialize)]
#[serde(default)]
pub struct CompactionProgress {
    pub turn: String,
    pub started: String,
    pub attempt: usize,
    pub phase: String,
    pub retry_at: Option<String>,
    pub error: Option<String>,
}

/// Continues the text the model streams in turn `turn`: `delta` starts
/// at byte `offset` of the text of the current model call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Live {
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub controller: String,
    #[serde(default)]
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
        // an offset near the end of usize marks frames that cannot fit.
        let Some(end) = t.offset.checked_add(t.delta.len()) else {
            self.gap = true;
            return false;
        };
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Control {
    pub client: String,
}

/// A durable change to a child task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DelegationChange {
    pub action: String,
    pub tree_budget: bool,
    pub max_active_subagents: Option<u32>,
    pub child: String,
    pub call: String,
    pub machine: String,
    pub task: String,
    pub cwd: String,
    pub permissions: String,
    pub status: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DelegationReason>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stop: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_launch: Option<RemoteLaunch>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub remote_reservation_ready: bool,
    /// The items the child must answer, which its delivery checks the
    /// report for; absent from a start that names none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
}

/// The durable launch boundary for a remote delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteLaunch {
    Pending,
    /// A child request may have been sent.
    Admitting,
}

/// A machine-readable reason for a known terminal delegation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationReason {
    /// Scoped target discovery was saturated before child admission.
    DiscoveryBusy,
}

impl DelegationReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryBusy => "discovery_busy",
        }
    }
}

/// The ordered fold of one child launch and its result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "budget, pause, delivery, and stop are independent journal facts"
)]
pub struct DelegationState {
    pub tree_budget: bool,
    pub max_active_subagents: Option<u32>,
    pub child: String,
    pub call: String,
    pub machine: String,
    pub task: String,
    pub cwd: String,
    pub permissions: String,
    pub status: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<DelegationReason>,
    pub paused: bool,
    pub delivered: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_launch: Option<RemoteLaunch>,
    /// The root may reserve a slot while the launch is still `Pending`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_reservation_ready: bool,
    /// The items the child must answer; see [`DelegationChange::owns`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
}
// the statuses of a delegation before its child ends, which then takes
// the status of a turn: TURN_DONE, TURN_FAILED, or TURN_INTERRUPTED.
pub const DELEGATION_STARTING: &str = "starting";
pub const DELEGATION_RUNNING: &str = "running";
pub const DELEGATION_UNREACHABLE: &str = "unreachable";

/// Who runs a child that names no machine, in the result the model reads.
const DELEGATION_HERE: &str = "this machine";
/// The most of a child's report that the parent's model reads in its
/// delivery: 8 KiB, the room a peer message gets. It holds a report that
/// leads with its outcome, and bounds ten results at 80 KiB of the
/// parent's context where the stored cap of 64 KiB each allows 640 KiB.
pub const DELEGATION_REPORT_BOUND: usize = 8 << 10;
/// How much of that bound holds the end of a report whose child did not
/// end `done`: the error that ended its turn is the last thing in it.
const DELEGATION_REPORT_TAIL: usize = 1 << 10;
/// What follows the status of a paused delegation in its call's result.
const DELEGATION_PAUSED: &str = " (paused)";
/// What starts the line that ends the model's copy of a report that does
/// not mention every item its child owns.
const DELEGATION_UNMENTIONED: &str = "\n\n[owned items the report does not mention: ";

impl DelegationState {
    pub fn terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            TURN_DONE | TURN_FAILED | TURN_INTERRUPTED
        )
    }

    fn machine_name(&self) -> &str {
        if self.machine.is_empty() {
            DELEGATION_HERE
        } else {
            &self.machine
        }
    }

    /// The message that delivers the result: who ran the child and how it
    /// ended, then its whole report. The journal holds this text, which
    /// the fold checks byte for byte, so a client built before the model's
    /// copy was clipped still folds it.
    pub fn result_text(&self) -> String {
        format!(
            "Subagent {} on {} ({}):\n{}",
            self.child,
            self.machine_name(),
            self.status,
            self.text
        )
    }

    /// What the model reads in place of [`DelegationState::result_text`]
    /// when the report is over [`DELEGATION_REPORT_BOUND`]: the start of
    /// the report, the end too of a child that did not end `done`, and a
    /// line that says what was left out. `None` for a report it reads
    /// whole.
    pub fn clipped_result_text(&self) -> Option<String> {
        let report = self.text.as_str();
        if report.len() <= DELEGATION_REPORT_BOUND {
            return None;
        }
        let tail = if self.status == TURN_DONE {
            report.len()
        } else {
            report.ceil_char_boundary(report.len() - DELEGATION_REPORT_TAIL)
        };
        let kept = DELEGATION_REPORT_BOUND - (report.len() - tail);
        let head = &report[..report.floor_char_boundary(kept)];
        let mut text = format!(
            "Subagent {} on {} ({}):\n{head}",
            self.child,
            self.machine_name(),
            self.status
        );
        if tail < report.len() {
            let _ = write!(
                text,
                "\n[{} bytes omitted]\n{}",
                tail - head.len(),
                &report[tail..]
            );
        }
        // the parent stored the report, so the child's id is the handle
        // and the offset is where this copy stops.
        let _ = write!(
            text,
            "\n\n[report clipped: {} of {} bytes delivered; the full report is the final answer of session {}: read the rest with session_read, report true, after {}]",
            head.len() + report.len() - tail,
            report.len(),
            self.child,
            head.len()
        );
        Some(text)
    }

    /// What the model reads in place of [`DelegationState::result_text`]:
    /// the report (clipped if long), the known failure reason, and any
    /// owned items the report does not mention. `None` when the model
    /// reads the delivery as the journal holds it.
    ///
    /// The check is no parse: an item counts as mentioned when its exact
    /// text occurs anywhere in the report. The child is told to begin
    /// with a line per item that repeats it, so a missing item is one the
    /// child did not acknowledge; a mention proves no answer.
    pub fn model_result_text(&self) -> Option<String> {
        let mut unmentioned = self
            .owns
            .iter()
            .filter(|item| !self.text.contains(item.as_str()));
        let first = unmentioned.next();
        if first.is_none() && self.reason.is_none() {
            return self.clipped_result_text();
        }
        let mut text = self
            .clipped_result_text()
            .unwrap_or_else(|| self.result_text());
        if let Some(reason) = self.reason {
            let _ = write!(text, "\n\n[reason: {}]", reason.as_str());
        }
        if let Some(first) = first {
            let _ = write!(text, "{DELEGATION_UNMENTIONED}\"{first}\"");
            for item in unmentioned {
                let _ = write!(text, ", \"{item}\"");
            }
            text.push(']');
        }
        Some(text)
    }

    /// Whether `text` is what [`DelegationState::result_text`] writes,
    /// compared without building it.
    pub fn is_result_text(&self, text: &str) -> bool {
        let rest = text
            .strip_prefix("Subagent ")
            .and_then(|t| t.strip_prefix(self.child.as_str()))
            .and_then(|t| t.strip_prefix(" on "))
            .and_then(|t| t.strip_prefix(self.machine_name()))
            .and_then(|t| t.strip_prefix(" ("))
            .and_then(|t| t.strip_prefix(self.status.as_str()))
            .and_then(|t| t.strip_prefix("):\n"));
        rest == Some(self.text.as_str())
    }

    /// The result its spawning call shows: the status, marked when the
    /// delegation is paused, then what the child last reported.
    pub fn call_text(&self) -> String {
        let paused = if self.paused && !self.delivered {
            DELEGATION_PAUSED
        } else {
            ""
        };
        format!("{}{paused}\n\n{}", self.status, self.text)
    }

    /// Whether `text` is what [`DelegationState::call_text`] writes.
    pub fn is_call_text(&self, text: &str) -> bool {
        let paused = if self.paused && !self.delivered {
            DELEGATION_PAUSED
        } else {
            ""
        };
        text.strip_prefix(self.status.as_str())
            .and_then(|t| t.strip_prefix(paused))
            .and_then(|t| t.strip_prefix("\n\n"))
            == Some(self.text.as_str())
    }
}

/// Whether the result of a `subagent` call, as
/// [`DelegationState::call_text`] writes it, says the child still works.
pub fn delegation_pending(text: &str) -> bool {
    let status = text.lines().next().unwrap_or_default();
    matches!(
        status.strip_suffix(DELEGATION_PAUSED).unwrap_or(status),
        DELEGATION_STARTING | DELEGATION_RUNNING | DELEGATION_UNREACHABLE
    )
}

/// A human save, distinct from a model tool call.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FileEdit {
    pub client: String,
    pub edit: EditFacts,
}

/// Maximum decoded text size for native file reads and saves.
pub const MAX_FILE_BYTES: usize = 2560 * 1024;

/// Wire budget for one text, which can expand sixfold in JSON, plus metadata.
pub const FILE_JSON_BYTES: usize = MAX_FILE_BYTES * 6 + (64 << 10);

/// A combined file response may include both working text and Git HEAD.
pub const FILE_WITH_HEAD_JSON_BYTES: usize = FILE_JSON_BYTES + MAX_FILE_BYTES * 6;

/// Exact UTF-8 file bytes and an opaque optimistic concurrency token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContent {
    pub path: String,
    pub content: String,
    pub version: String,
    /// Git HEAD text from the file's executing host; absent when unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_head: Option<String>,
}

/// The immutable managed-workspace target recorded before provisioning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceIntent {
    pub materialization: String,
    pub alias: String,
    pub endpoint: String,
    pub endpoint_hash: String,
    pub repository: String,
    pub request_hash: String,
    pub base_ref: String,
    pub id: String,
    pub path: String,
    pub branch: String,
}

/// A session's own volume and its inputs, every commit resolved before the
/// session was recorded, like a container spec pinned to image digests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SessionVolume {
    pub handle: String,
    pub request_hash: String,
    /// The sources as they were asked for, when the session was recorded
    /// before they were resolved. `inputs` is then empty until the
    /// `workspace_sources` record.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requested: Vec<VolumeInput>,
    pub inputs: Vec<VolumeInput>,
}

/// The pod a session's tools run in: its provider, a context of the
/// server's Kubernetes, Docker, or SSH configuration, the pod's namespace,
/// name and image, its CPU, memory and workspace limits as Kubernetes
/// quantities, and what the context's settings add: claims or volumes
/// mounted at paths, such as caches, and environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SessionPod {
    /// `kubernetes` for a pod, `docker` for a container, `ssh` for a
    /// machine reached over SSH.
    pub provider: String,
    /// The `compute` entry of the server's settings that placed the pod,
    /// whose settings, such as `idle`, apply to it while it runs; for a
    /// context that `compute` does not list, the context.
    pub pool: String,
    pub context: String,
    pub namespace: String,
    pub name: String,
    pub image: String,
    pub cpu: String,
    pub memory: String,
    pub disk: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mounts: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Pod spec fields that place the pod, such as `nodeSelector` or
    /// `runtimeClassName`; see [`POD_SPEC_FIELDS`].
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub spec: serde_json::Map<String, serde_json::Value>,
    /// The workspace inside the instance, `HOME/work` under a directory
    /// its provider gave the session, which only an `ssh` pod records;
    /// empty for the session's `cwd`, as on Kubernetes and Docker. See
    /// [`pod_workspace_path`].
    #[serde(skip_serializing_if = "String::is_empty")]
    pub workspace: String,
}

/// Fixed workspace of the offline microVM supervisor.
pub const MICROVM_WORKSPACE: &str = "/data/ev-microvm/workspace";
pub const MICROVM_PROVIDER: &str = "microvm";

/// Host-independent launch pins. Local asset paths and transient generation
/// handles are deliberately not part of session history.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MicrovmSpec {
    pub version: u16,
    pub worker_version: u16,
    pub firecracker_sha256: String,
    pub kernel_sha256: String,
    pub rootfs_sha256: String,
    pub boot_args: String,
    pub cpus: u8,
    pub memory_mib: u32,
    pub disk_bytes: u64,
}

impl MicrovmSpec {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.version == 1
            && (1..=2).contains(&self.worker_version)
            && [
                &self.firecracker_sha256,
                &self.kernel_sha256,
                &self.rootfs_sha256,
            ]
            .into_iter()
            .all(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
            && self.boot_args.len() <= 4096
            && !self.boot_args.chars().any(char::is_control)
            && !self
                .boot_args
                .split_ascii_whitespace()
                .any(|s| s.starts_with("ev_microvm_generation="))
            && (1..=32).contains(&self.cpus)
            && (128..=65_536).contains(&self.memory_mib)
            && (1..=64 << 30).contains(&self.disk_bytes)
    }

    #[must_use]
    pub fn image(&self) -> String {
        format!("sha256:{}", self.rootfs_sha256)
    }
}

impl SessionPod {
    /// The workspace inside the instance: its own, or the session's `cwd`.
    #[must_use]
    pub fn workspace<'a>(&'a self, cwd: &'a str) -> &'a str {
        if self.workspace.is_empty() {
            cwd
        } else {
            &self.workspace
        }
    }

    /// Where the pod runs, for people: `pod NAMESPACE/NAME on CONTEXT`,
    /// `container NAME on CONTEXT` for Docker, or `machine NAME on HOST`
    /// for a machine reached over SSH.
    #[must_use]
    pub fn place(&self) -> String {
        match self.provider.as_str() {
            "docker" => format!("container {} on {}", self.name, self.context),
            "ssh" => format!("machine {} on {}", self.name, self.context),
            _ => format!("pod {}/{} on {}", self.namespace, self.name, self.context),
        }
    }

    /// Where the pod runs and from which image; a machine over SSH runs
    /// no image, so it names its workspace instead.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.provider == "ssh" {
            format!("{} ({})", self.place(), self.workspace)
        } else {
            format!("{} ({})", self.place(), self.image)
        }
    }
}

/// One pool of `GET /v1/compute-pools`: where the server can run pods, as its
/// settings list it, and whether it can now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ComputePool {
    pub name: String,
    /// `kubernetes`, `docker`, or `ssh`; empty when its settings are invalid.
    pub provider: String,
    pub context: String,
    /// Its labels and ev's: `provider`, `pool`, and `os`.
    pub labels: BTreeMap<String, String>,
    /// Whether only a request naming it may use it.
    pub explicit: bool,
    /// How long its pods may sit idle, such as `30m`; empty for no limit.
    pub idle: String,
    /// `ok`, or why a new pod cannot start there now: its settings, a
    /// missing worker, or an unreachable context.
    pub status: String,
    /// How many open sessions run their pods there.
    pub sessions: usize,
}

/// The pod spec fields a context's settings may set: where and how the pod
/// runs, never what ev runs in it or how it is hardened.
pub const POD_SPEC_FIELDS: &[&str] = &[
    "affinity",
    "imagePullSecrets",
    "nodeSelector",
    "priorityClassName",
    "runtimeClassName",
    "schedulerName",
    "tolerations",
    "topologySpreadConstraints",
];

/// Whether `value` is a DNS label, as Kubernetes names namespaces and claims.
pub fn dns_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

/// Whether a pod may mount a claim at `path`: a clean absolute path, not
/// `/`, that neither covers nor lies inside the worker's `/ev`.
pub fn pod_mount_path(path: &str) -> bool {
    use std::path::{Component, Path};
    path.len() <= 1024
        && Path::new(path).is_absolute()
        && path != "/"
        && !path.ends_with('/')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        && !overlaps(path, "/ev")
}

/// The last component of a pod's own workspace; its parent is the pod's
/// home, where ev's worker lives.
pub const POD_WORKSPACE: &str = "work";

/// Whether a pod may keep its own workspace at `path`: `HOME/work` for a
/// home that is a clean absolute path, not `/`, of POSIX portable file name
/// characters, as the home is written into the instance's shell commands.
pub fn pod_workspace_path(path: &str) -> bool {
    path.len() <= 1024
        && pod_home(path).is_some_and(|home| {
            home.strip_prefix('/').is_some_and(|rest| {
                rest.split('/').all(|part| {
                    !part.is_empty()
                        && part != "."
                        && part != ".."
                        && part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
                })
            })
        })
}

/// The home of a pod whose own workspace is `workspace`: its parent, when
/// the workspace is `HOME/work`.
pub fn pod_home(workspace: &str) -> Option<&str> {
    workspace
        .strip_suffix(POD_WORKSPACE)?
        .strip_suffix('/')
        .filter(|home| !home.is_empty())
}

/// Whether one path contains the other, component by component.
pub fn overlaps(a: &str, b: &str) -> bool {
    let (a, b) = (std::path::Path::new(a), std::path::Path::new(b));
    a.starts_with(b) || b.starts_with(a)
}

/// A request to run a session's tools in a pod: in the pool `context`
/// names, or in the first pool, by name, whose labels have the values `on`
/// asks for; with an optional explicit image or a checkout-derived hint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PodRequest {
    /// The pool to run in, listed under `compute` or `pods` in the
    /// server's settings, or a context of the server, with its defaults.
    /// Empty when `on` chooses the pool.
    pub context: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub image: String,
    /// Best-effort devcontainer image; an explicit image takes precedence.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub image_hint: String,
    /// Labels the chosen pool must have, as `--on key=value`. Servers
    /// without the `compute` capability refuse the field; a request
    /// without it keeps the bytes, and so the identity, it had before.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub on: BTreeMap<String, String>,
}

impl PodRequest {
    /// Image precedence for providers that accept checkout hints.
    pub fn effective_image(&self) -> &str {
        if self.image.is_empty() {
            &self.image_hint
        } else {
            &self.image
        }
    }
}

/// One input, copied to a named directory below the session volume. Recorded
/// historical inputs may use `.` for the root; new requests must use names.
/// Inputs contain a Git repository at an explicit branch and optional commit, a directory of
/// a volume, or a directory on the server. The server pins Git inputs to their
/// resolved commit before recording the session. Inputs are creation-time copies,
/// never live attachments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VolumeInput {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub commit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub volume: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// An absolute directory on the server, copied when the session starts.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub directory: String,
    /// A GitHub pull request by its web address. The server records it
    /// with the base repository as `repository`, `pull/N` as `branch`,
    /// the head as `commit`, and the volume of its captured discussion.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pull_request: String,
    /// A Jira issue by its browse URL; the recorded input also has the
    /// SHA-256 handle of its capture in `volume`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jira: String,
    /// A GitHub issue by its web address; the recorded input also has the
    /// SHA-256 handle of its capture in `volume`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub github_issue: String,
}

impl VolumeInput {
    /// Parses `NAME=git:ENDPOINT#BRANCH[#COMMIT]`,
    /// `NAME=volume:HANDLE[/PATH]`, `NAME=dir:PATH` or
    /// `NAME=github-pr:URL`, `NAME=github-issue:URL`, or `NAME=jira:https://SITE/browse/KEY`.
    /// A `dir:` path is kept as written; Git's `@`
    /// characters are never treated as separators.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (name, source) = spec.split_once('=').ok_or_else(|| {
            "input needs NAME=git:ENDPOINT#BRANCH[#COMMIT], NAME=volume:HANDLE[/PATH], NAME=dir:PATH, NAME=github-pr:URL, NAME=github-issue:URL or NAME=jira:https://SITE/browse/KEY".to_owned()
        })?;
        let mut input = Self {
            name: name.into(),
            ..Self::default()
        };
        if let Some(url) = source.strip_prefix("jira:") {
            if !valid_input_name(name, false) || jira_issue_url(url).is_none() {
                return Err(
                    "expected NAME=jira:https://SITE/browse/KEY with a valid input name".into(),
                );
            }
            url.clone_into(&mut input.jira);
            return Ok(input);
        }
        if let Some(url) = source.strip_prefix("github-issue:") {
            if !valid_input_name(name, false) || github_issue_url(url).is_none() {
                return Err(
                    "expected NAME=github-issue:https://HOST/OWNER/NAME/issues/NUMBER with a valid input name".into(),
                );
            }
            url.clone_into(&mut input.github_issue);
            return Ok(input);
        }
        if let Some(url) = source.strip_prefix("github-pr:") {
            if input.name.is_empty() || github_pull_url(url).is_none() {
                return Err(format!(
                    "input {spec:?} needs github-pr:https://HOST/OWNER/NAME/pull/NUMBER"
                ));
            }
            url.clone_into(&mut input.pull_request);
            return Ok(input);
        }
        if let Some(directory) = source.strip_prefix("dir:") {
            if input.name.is_empty() || directory.is_empty() {
                return Err(format!("input {spec:?} is incomplete"));
            }
            directory.clone_into(&mut input.directory);
            return Ok(input);
        }
        if let Some(volume) = source.strip_prefix("volume:") {
            let (handle, path) = volume.split_once('/').unwrap_or((volume, ""));
            input.volume = handle.into();
            input.path = path.trim_end_matches('/').into();
        } else if let Some(git) = source.strip_prefix("git:") {
            let mut parts = git.split('#');
            input.repository = parts.next().unwrap_or_default().into();
            input.branch = parts.next().unwrap_or_default().into();
            if let Some(commit) = parts.next() {
                if !crate::is_lower_hex(commit, 40) {
                    return Err(format!(
                        "input {spec:?} needs a full 40-character lowercase hexadecimal Git commit"
                    ));
                }
                input.commit = commit.into();
            }
            if input.repository.is_empty() || input.branch.is_empty() || parts.next().is_some() {
                return Err(format!("input {spec:?} needs git:ENDPOINT#BRANCH[#COMMIT]"));
            }
        } else {
            return Err(
                "input has an unknown source; use git:, volume:, dir:, github-pr:, github-issue: or jira:".into(),
            );
        }
        if input.name.is_empty() || (input.repository.is_empty() && input.volume.is_empty()) {
            return Err(format!("input {spec:?} is incomplete"));
        }
        Ok(input)
    }
}

/// Parses a GitHub pull request address into its URL, owner, repository, and number.
/// Tabs such as `/files`, queries, and fragments are allowed. Only the server
/// can decide whether the host and repository are authorized.
#[must_use]
pub fn github_pull_url(raw: &str) -> Option<(url::Url, String, String, u64)> {
    let raw = raw.trim();
    raw.strip_prefix("https://")?;
    let url = url::Url::parse(raw).ok()?;
    let mut parts = url.path_segments()?;
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next()? != "pull" || !valid_github_segment(owner) || !valid_github_segment(name) {
        return None;
    }
    let number = parts.next()?.parse().ok().filter(|n| *n > 0)?;
    let (owner, name) = (owner.to_owned(), name.to_owned());
    Some((url, owner, name, number))
}

/// Parses a credential-free GitHub issue address, with an exact issue
/// path. HTTP is allowed only for loopback IPs used by test servers.
#[must_use]
pub fn github_issue_url(raw: &str) -> Option<(url::Url, String, String, u64)> {
    let (scheme, address) = raw.split_once("://")?;
    let (authority, path) = address.split_once('/')?;
    if raw.len() > 2048
        || authority.is_empty()
        || authority.contains(['@', '\\', '%'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    let loopback = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(_) => false,
    };
    if !(scheme == "https" || (scheme == "http" && loopback))
        || url.path().strip_prefix('/') != Some(path)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next()? != "issues" || !valid_github_segment(owner) || !valid_github_segment(name) {
        return None;
    }
    let number = parts.next()?;
    if parts.next().is_some() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = number.parse().ok().filter(|n| *n > 0)?;
    Some((url, owner.to_owned(), name.to_owned(), number))
}

/// A GitHub owner or repository name.
#[must_use]
pub fn valid_github_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 100
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Parses an exact browse path and returns the URL and its validated issue key.
/// HTTP is allowed only for loopback IPs, as in the Jira service configuration.
#[must_use]
pub fn jira_issue_url(raw: &str) -> Option<(url::Url, &str)> {
    let (scheme, address) = raw.split_once("://")?;
    let (authority, path) = address.split_once('/')?;
    let key = path.strip_prefix("browse/")?;
    if raw.len() > 2048
        || !valid_jira_issue_key(key)
        || authority.is_empty()
        || authority.contains(['@', '\\', '%'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    let loopback = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(_) => false,
    };
    ((scheme == "https" || (scheme == "http" && loopback))
        && url.path().strip_prefix('/') == Some(path)
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some((url, key))
}

#[must_use]
pub fn valid_jira_issue_key(key: &str) -> bool {
    key.len() <= 64
        && key.split_once('-').is_some_and(|(project, issue)| {
            project.starts_with(|c: char| c.is_ascii_alphabetic())
                && project
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !issue.is_empty()
                && issue.bytes().all(|b| b.is_ascii_digit())
        })
}

/// Whether `name` can name a recorded input: historical `.` alone, or one
/// path segment that tools can type without quoting. New admission passes
/// `sole = false` so even a single input occupies a named subdirectory.
pub fn valid_input_name(name: &str, sole: bool) -> bool {
    (name == "." && sole)
        || (!name.is_empty()
            && name.len() <= 64
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
}

/// A volume as the API reports it. `copy_mode` says how files of other
/// volumes were copied in: `reflink` shares extents with them, `copy`
/// duplicated bytes, and `none` means its files were written directly, as in
/// an empty or pulled volume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VolumeInfo {
    pub handle: String,
    pub copy_mode: String,
    pub labels: std::collections::BTreeMap<String, String>,
    pub created: String,
    pub path: String,
}

/// The source commit pinned before materialization.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceBase {
    #[serde(default)]
    pub recipe_key: String,
    pub commit: String,
}

/// A discovered skill's metadata, not its instructions or resources.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: String,
}

/// Every source of a session, pinned to the versions it runs with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceSources {
    pub inputs: Vec<VolumeInput>,
}

/// The completed workspace binding and the catalog available to its agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceReady {
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub instruction_sources: Vec<InstructionSource>,
    pub id: String,
    pub path: String,
    pub branch: String,
    pub commit: String,
    #[serde(default)]
    pub skills: Vec<Skill>,
}

/// How far a managed workspace's provisioning has come, as a session
/// listing reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceState {
    pub recipe_key: String,
    pub commit: String,
    pub ready: bool,
    pub error: Option<WorkspaceError>,
}

/// A safe provisioning failure recorded by the server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceError {
    pub phase: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[cfg(test)]
mod tests {

    #[test]
    fn shared_texts_leave_nothing_behind_once_dropped() {
        let kept = super::Kept::<str>::default();
        let first: std::sync::Arc<str> = "first".into();
        let shared = super::share(&kept, 1, first.clone());
        assert!(std::sync::Arc::ptr_eq(&shared, &first));
        // an equal text under the same hash is the kept one; another under
        // that hash is its own.
        let again = super::share(&kept, 1, "first".into());
        assert!(std::sync::Arc::ptr_eq(&again, &first));
        let other = super::share(&kept, 1, "other".into());
        assert_eq!(&*other, "other");
        assert_eq!(kept.lock().unwrap()[&1].len(), 2);
        // a weak reference holds a text's memory: once no prompt holds a
        // text, keeping any other drops what the table had of it.
        drop((first, shared, again, other));
        let later = super::share(&kept, 2, "later".into());
        let table = kept.lock().unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table[&2].len(), 1);
        drop(later);
    }
    use super::*;

    #[test]
    fn reply_description_keeps_choice_order_and_skips_missing_options() {
        let query = Query {
            options: [" A ", "B", " "]
                .map(|title| QueryOption {
                    title: title.into(),
                    ..QueryOption::default()
                })
                .into(),
            ..Query::default()
        };
        for (options, text, expected) in [
            (vec![1, 99, 0], "  more  ", "B, A, more"),
            (vec![2, 0], " ", ", A"),
            (vec![99], " ", ""),
        ] {
            assert_eq!(
                query.describe(&Reply {
                    options,
                    text: text.into()
                }),
                expected
            );
        }
    }

    #[test]
    fn a_pod_request_without_labels_keeps_its_bytes() {
        // the bytes are the request's identity, which a retry must match.
        let plain = PodRequest {
            context: "kind-ev".into(),
            ..PodRequest::default()
        };
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"context":"kind-ev"}"#
        );
        let chosen = PodRequest {
            on: BTreeMap::from([("arch".into(), "arm64".into()), ("gpu".into(), "l4".into())]),
            ..PodRequest::default()
        };
        let text = serde_json::to_string(&chosen).unwrap();
        assert_eq!(text, r#"{"context":"","on":{"arch":"arm64","gpu":"l4"}}"#);
        assert_eq!(serde_json::from_str::<PodRequest>(&text).unwrap(), chosen);
    }

    #[test]
    fn commentary_before_tool_calls_is_available_to_label_the_run() {
        let preamble: Event = serde_json::from_str(
            r#"{"seq":5,"time":"2026-06-01T12:00:00Z","type":"message","message":{"role":"assistant","phase":"commentary","text":"Run the pairing tests on the new branch."}}"#,
        )
        .unwrap();
        let calls: Event = serde_json::from_str(
            r#"{"seq":6,"time":"2026-06-01T12:00:01Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"shell","arguments":{"command":"cargo test"}}]}}"#,
        )
        .unwrap();
        let preamble = serde_json::to_value(preamble.message.unwrap()).unwrap();
        assert_eq!(calls.message.unwrap().tool_calls.len(), 1);
        assert_eq!(preamble["phase"], "commentary");
        assert_eq!(preamble["text"], "Run the pairing tests on the new branch.");
    }

    #[test]
    fn event_payloads_accept_newer_fields() {
        for line in [
            r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"thinking","thinking":{"op":"end","turn":"t","segment":"s","duration_ms":5,"truncated":false,"interrupted":false,"deferred_ms":3}}"#,
            r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"project.associate","project_association":{"request_id":"r","expected_revision":0,"project_id":"p","reason":"x"}}"#,
            r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"codemode.result","codemode_result":{"parent":"p","call":"c","text":"","execution":{"state":"not_started","waited_ms":1}}}"#,
            r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"codemode.result","codemode_result":{"parent":"p","call":"c","text":"","execution":{"state":"finished","queue_ms":1,"finished_at":"2026-06-01T12:00:00Z","joined_at":"2026-06-01T12:00:00Z","cleanup_ms":0,"waited_ms":1}}}"#,
        ] {
            serde_json::from_str::<Event>(line).expect(line);
        }
    }

    #[test]
    fn a_ping_may_say_why_its_stream_attaches_again() {
        let ping = |raw: &str| serde_json::from_str::<Event>(raw).unwrap().ping;
        let slow = ping(
            r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"reason":"slow","missed":2}}"#,
        );
        assert_eq!(
            slow.as_deref(),
            Some(&Ping {
                reason: AttachReason::Slow,
                missed: 2,
            })
        );
        let newer =
            ping(r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"reason":"moved"}}"#);
        assert_eq!(newer.unwrap().reason, AttachReason::Other);
        // a payload this client cannot read leaves the ping a keep-alive.
        let odd = r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"missed":"x"}}"#;
        assert_eq!(ping(odd), None);
        assert_eq!(
            ping(r#"{"time":"2026-11-13T10:00:00Z","type":"ping"}"#),
            None
        );
    }

    #[test]
    fn a_missing_credential_end_names_its_connection() {
        // the shape a client had before the reason existed.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum OldReason {
            None,
            Compaction,
            #[serde(other)]
            Other,
        }
        #[derive(Deserialize)]
        struct OldEnd {
            reason: OldReason,
            status: String,
            error: String,
        }
        let raw = r#"{"id":"t","status":"error","error":"no key","reason":"credentials","connection":"local","usage":{}}"#;
        let end: TurnEnd = serde_json::from_str(raw).unwrap();
        assert_eq!(end.reason, EndReason::Credentials);
        assert_eq!(end.connection, "local");
        assert_eq!(
            serde_json::to_value(&end).unwrap()["connection"],
            serde_json::json!("local")
        );
        // the older client reads the reason as `Other`, ignores the
        // connection, and keeps the error.
        let old: OldEnd = serde_json::from_str(raw).unwrap();
        assert_eq!(old.reason, OldReason::Other);
        assert_eq!(
            (old.status.as_str(), old.error.as_str()),
            ("error", "no key")
        );
        for (known, reason) in [
            ("none", OldReason::None),
            ("compaction", OldReason::Compaction),
        ] {
            let raw = format!(r#"{{"reason":"{known}","status":"","error":""}}"#);
            assert_eq!(serde_json::from_str::<OldEnd>(&raw).unwrap().reason, reason);
        }
    }

    #[test]
    fn turn_ends_of_old_journals_decode_and_keep_their_shape() {
        // what servers wrote before an end could name a connection.
        for (raw, reason) in [
            (r#"{"id":"t","status":"done"}"#, EndReason::None),
            (
                r#"{"id":"t","status":"error","error":"e","reason":"","usage":{}}"#,
                EndReason::Other,
            ),
            (
                r#"{"id":"t","status":"error","error":"e","reason":"compaction","usage":{}}"#,
                EndReason::Compaction,
            ),
            (
                r#"{"id":"t","status":"error","error":"e","reason":"from-a-newer-server"}"#,
                EndReason::Other,
            ),
        ] {
            let end: TurnEnd = serde_json::from_str(raw).expect(raw);
            assert_eq!(end.reason, reason, "{raw}");
            assert_eq!(end.connection, "", "{raw}");
            // an end that names no connection encodes as it always did.
            assert!(
                serde_json::to_value(&end)
                    .unwrap()
                    .get("connection")
                    .is_none()
            );
        }
    }

    #[test]
    fn a_pod_says_where_it_runs_for_each_provider() {
        let mut pod = SessionPod {
            context: "kind-ev".into(),
            namespace: "ev".into(),
            name: "ev-abc".into(),
            image: "rust:1".into(),
            ..SessionPod::default()
        };
        assert_eq!(pod.describe(), "pod ev/ev-abc on kind-ev (rust:1)");
        pod.provider = "docker".into();
        pod.namespace.clear();
        assert_eq!(pod.describe(), "container ev-abc on kind-ev (rust:1)");
        pod.provider = "ssh".into();
        pod.context = "dev@box".into();
        pod.workspace = "/home/dev/.cache/ev/pods/ev-abc/work".into();
        assert_eq!(pod.place(), "machine ev-abc on dev@box");
        assert_eq!(
            pod.describe(),
            "machine ev-abc on dev@box (/home/dev/.cache/ev/pods/ev-abc/work)"
        );
    }

    #[test]
    fn usage_adds_reported_costs() {
        let mut total: Usage = serde_json::from_str(
            r#"{"input_tokens":164,"output_tokens":14,"cost_usd":0.000014936}"#,
        )
        .unwrap();
        total.add(serde_json::from_str(r#"{"input_tokens":10,"output_tokens":2}"#).unwrap());
        assert_eq!((total.input_tokens, total.output_tokens), (174, 16));
        assert!((total.cost_usd - 0.000_014_936).abs() < 1e-12);
    }

    #[test]
    fn cache_writes_are_kept_only_when_reported() {
        let model = |text: &str| -> crate::model::Usage { serde_json::from_str(text).unwrap() };
        let mut usage = model(r#"{"input_tokens":10,"output_tokens":1}"#);
        // a record without cache writes keeps its bytes.
        assert_eq!(
            serde_json::to_string(&usage).unwrap(),
            r#"{"input_tokens":10,"output_tokens":1}"#
        );
        usage.add(model(r#"{"input_tokens":5,"cache_write_tokens":4}"#));
        let recorded = serde_json::to_string(&usage).unwrap();
        assert!(recorded.contains(r#""cache_write_tokens":4"#), "{recorded}");
        let presented: Usage = serde_json::from_str(&recorded).unwrap();
        assert_eq!(presented.cache_write_tokens, 4);
    }

    /// The fast path must decode every time as chrono does, and leave
    /// every text it does not take to chrono.
    #[test]
    fn server_times_decode_as_chrono_does() {
        let mut texts: Vec<String> = [
            "2026-10-18T22:21:56.587848+02:00",
            "2026-10-18T22:21:56Z",
            "2026-10-18T22:21:56.5Z",
            "2026-10-18T22:21:56.123456789-07:30",
            "2026-10-18T22:21:56.1234567891Z",
            "2026-10-18T22:21:56.Z",
            "2026-10-18T22:21:60Z",
            "2026-10-18T22:21:59.999999999+23:59",
            "2026-10-18T22:21:59-00:00",
            "2026-10-18T24:00:00Z",
            "2026-02-29T00:00:00Z",
            "2024-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-10-18t22:21:56z",
            "2026-10-18 22:21:56Z",
            "2026-10-18T22:21:56+0200",
            "2026-10-18T22:21:56+24:00",
            "2026-10-18T22:21:56+02:60",
            "0000-01-01T00:00:00Z",
            "9999-12-31T23:59:59.999999999Z",
            "+2026-10-18T22:21:56Z",
            "2026-1-18T22:21:56Z",
            "2026-10-18T22:21:5aZ",
            "",
        ]
        .map(String::from)
        .to_vec();
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..20_000 {
            let digits = usize::try_from(next(11)).unwrap();
            let fraction = if digits == 0 {
                String::new()
            } else {
                format!(".{:010}", next(10u64.pow(10)))[..=digits].to_string()
            };
            let offset = match next(3) {
                0 => "Z".to_string(),
                1 => format!("+{:02}:{:02}", next(26), next(62)),
                _ => format!("-{:02}:{:02}", next(26), next(62)),
            };
            texts.push(format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}{offset}",
                next(10_000),
                next(14),
                next(33),
                next(26),
                next(62),
                next(62),
            ));
        }
        for text in texts {
            let json = serde_json::to_string(&text).unwrap();
            let fast = server_time(&mut serde_json::Deserializer::from_str(&json))
                .map_err(|e| e.to_string());
            let chrono = serde_json::from_str::<Time>(&json).map_err(|e| e.to_string());
            assert_eq!(fast, chrono, "{text}");
            if let Ok(time) = fast {
                assert_eq!(time.offset(), chrono.unwrap().offset(), "{text}");
            }
        }
        assert!(parse_server_time(b"2026-10-18T22:21:56.587848+02:00").is_some());
        let wrong = serde_json::from_str::<Event>(r#"{"time":5,"type":"ping"}"#).unwrap_err();
        assert!(
            wrong
                .to_string()
                .contains("expected an RFC 3339 formatted date and time string"),
            "{wrong}"
        );
    }
}

/// A controller changes the session mode without starting a turn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Planning {
    pub enabled: bool,
    #[serde(default)]
    pub client: String,
}

/// The known document remains accessible after leaving planning mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanningState {
    pub enabled: bool,
    pub path: String,
    pub proposal: Option<PlanProposal>,
}

/// The saved revision explicitly presented by the native planning loop.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "serde_json::Value")]
pub struct PlanProposal {
    pub version: String,
}

/// Immutable evidence of the saved plan the user requested to implement.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "serde_json::Value")]
pub struct PlanImplementation {
    pub version: String,
    pub content: String,
    /// audited execution intent; false or omitted only for historical handoffs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub goal: bool,
}

impl TryFrom<serde_json::Value> for PlanProposal {
    type Error = String;
    fn try_from(value: serde_json::Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .filter(|o| o.len() == 1)
            .ok_or("proposal must be an object containing only version")?;
        Ok(Self {
            version: object
                .get("version")
                .and_then(serde_json::Value::as_str)
                .ok_or("proposal version must be a string")?
                .into(),
        })
    }
}
impl TryFrom<serde_json::Value> for PlanImplementation {
    type Error = String;
    fn try_from(value: serde_json::Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .filter(|o| {
                o.keys()
                    .all(|key| matches!(key.as_str(), "version" | "content" | "goal"))
            })
            .ok_or(
                "implementation must be an object containing version, content, and optionally goal",
            )?;
        let goal = object.get("goal").map_or(Ok(false), |value| {
            value
                .as_bool()
                .ok_or("implementation goal must be a boolean")
        })?;
        Ok(Self {
            goal,
            version: object
                .get("version")
                .and_then(serde_json::Value::as_str)
                .ok_or("implementation version must be a string")?
                .into(),
            content: object
                .get("content")
                .and_then(serde_json::Value::as_str)
                .ok_or("implementation content must be a string")?
                .into(),
        })
    }
}

pub const MAX_PLAN_BYTES: usize = 256 * 1024;
/// The most text an input may carry, which a client can refuse before sending.
pub const MAX_INPUT_TEXT: usize = 1 << 20;
pub const IMPLEMENT_PLAN_TEXT: &str = "Implement the saved plan.";
/// The reason of the `discard` with which a turn retires the compaction
/// request it carries out. Any other discard of one means it never ran.
pub const COMPACT_REQUESTED: &str = "compaction requested";
/// How a compaction request reads where it has no text of its own.
pub const COMPACT_LABEL: &str = "/compact";

impl Input {
    /// Feedback is for one reviewed proposal and can only start a planning turn.
    pub fn check_plan_revision(&self) -> Result<(), String> {
        let Some(revision) = &self.plan_revision else {
            return Ok(());
        };
        if revision.is_empty()
            || self.mode != QUEUE
            || self.text.trim().is_empty()
            || self.resume.is_some()
            || self.turn.is_some()
            || self.implementation.is_some()
            || self.review.is_some()
            || self.voice.is_some()
            || self.compact
            || !self.attachments.is_empty()
        {
            return Err(
                "plan feedback requires a revision, queued text, and no other metadata".into(),
            );
        }
        Ok(())
    }

    /// A compaction request is queued and carries nothing else: its turn
    /// sends no message, so text or metadata would be lost.
    pub fn check_compact(&self) -> Result<(), String> {
        if !self.compact {
            return Ok(());
        }
        if self.mode != QUEUE
            || !self.text.is_empty()
            || self.resume.is_some()
            || self.implementation.is_some()
            || self.review.is_some()
            || self.voice.is_some()
            || !self.attachments.is_empty()
        {
            return Err(
                "a compaction request requires queue mode, no text, and no other metadata".into(),
            );
        }
        Ok(())
    }
    /// Input bound to a turn steers it and nothing else: it never starts
    /// a turn, so it carries no request that needs one.
    pub fn check_turn(&self) -> Result<(), String> {
        let Some(turn) = &self.turn else {
            return Ok(());
        };
        if turn.is_empty()
            || self.mode != STEER
            || self.compact
            || self.resume.is_some()
            || self.implementation.is_some()
        {
            return Err("input bound to a turn requires steer mode and no other request".into());
        }
        Ok(())
    }
    pub fn check_implementation(&self) -> Result<(), String> {
        let Some(plan) = &self.implementation else {
            return Ok(());
        };
        if plan.goal && plan.content.len() > crate::MAX_GOAL_OBJECTIVE_BYTES {
            return Err("plan implementation requires a plan of at most 16 KiB; shorten and present it again".into());
        }
        if self.mode != STEER
            || self.text != IMPLEMENT_PLAN_TEXT
            || self.resume.is_some()
            || self.review.is_some()
            || self.voice.is_some()
            || !self.attachments.is_empty()
            || plan.version.is_empty()
            || plan.content.trim().is_empty()
            || plan.content.len() > MAX_PLAN_BYTES
            || plan.content.contains('\0')
        {
            return Err("implementation requires a saved nonempty plan of at most 256 KiB, steer mode, fixed text, and no other metadata".into());
        }
        Ok(())
    }
}

/// A session described in a few words by a routine that reads its log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Label {
    #[serde(default)]
    pub title: String,
    /// What the session is for, in a sentence or two; empty from older
    /// servers.
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub briefing: String,
    /// One of `working`, `waiting`, `done`, `blocked`.
    #[serde(default)]
    pub state: String,
    /// What is left to do; empty when nothing is.
    #[serde(default)]
    pub next: String,
    #[serde(default)]
    pub timeline: Vec<Milestone>,
    /// The source prefix covered by accepted observations.
    #[serde(default)]
    pub through: u64,
}

/// A durable sidebar milestone linked to a recorded source event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Milestone {
    pub id: String,
    pub seq: u64,
    pub time: Time,
    pub title: String,
    pub detail: String,
}

/// An immutable observer relationship, separate from task delegation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Companion {
    pub root: String,
}

/// One atomic publication; milestone identities are upserted, not replaced.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Observation {
    pub companion: String,
    pub exchange: String,
    pub base: u64,
    pub through: u64,
    pub label: Label,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    /// The companion's model call that produced it; older servers record
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<ObservationCall>,
}

/// The model call behind a publication. The session's log keeps it, since
/// the companion's own log, which holds the call, can be removed.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ObservationCall {
    pub model: String,
    pub usage: crate::model::Usage,
}

/// What the model calls of a session's companion used. It stands apart
/// from the session's usage, which is the sum of its turns. The usage is
/// kept as recorded, so a cost that no call reported is left out, not 0.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CompanionUsage {
    /// The publications that recorded their call.
    pub calls: u64,
    pub usage: crate::model::Usage,
    /// The same per model, in the order each was first used.
    pub models: Vec<CompanionModelUsage>,
}

/// The share of one model in a [`CompanionUsage`].
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CompanionModelUsage {
    pub model: String,
    pub calls: u64,
    pub usage: crate::model::Usage,
}

impl CompanionUsage {
    pub fn is_empty(&self) -> bool {
        self.calls == 0
    }

    pub(crate) fn add(&mut self, call: &ObservationCall) {
        self.calls += 1;
        self.usage.add(call.usage);
        // a companion uses one model until its role is assigned another.
        if let Some(model) = self.models.iter_mut().find(|m| m.model == call.model) {
            model.calls += 1;
            model.usage.add(call.usage);
        } else {
            self.models.push(CompanionModelUsage {
                model: call.model.clone(),
                calls: 1,
                usage: call.usage,
            });
        }
    }
}

/// The host-derived observer identity of a companion for `root`.
pub fn companion_id(root: &str) -> String {
    derived_id(&[b"ev companion\0", root.as_bytes()])
}

pub(crate) fn derived_id(parts: &[&[u8]]) -> String {
    use sha2::{Digest as _, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
    }
    let digest = hash.finalize();
    let mut id = String::with_capacity(32);
    for &byte in &digest[..16] {
        id.push(char::from(HEX[usize::from(byte >> 4)]));
        id.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    id
}

#[cfg(test)]
mod input_tests {
    use super::VolumeInput;

    #[test]
    fn git_commit_pins_require_lowercase_hexadecimal() {
        for commit in ["A".repeat(40), "aA".repeat(20), "g".repeat(40)] {
            assert!(
                VolumeInput::parse(&format!("app=git:https://host/app.git#main#{commit}")).is_err()
            );
        }
        assert!(
            VolumeInput::parse(&format!(
                "app=git:https://host/app.git#main#{}",
                "a1".repeat(20)
            ))
            .is_ok()
        );
    }

    #[test]
    fn directory_inputs_need_a_name() {
        assert!(super::VolumeInput::parse("=dir:/srv/app").is_err());
        assert!(super::VolumeInput::parse("app=dir:/srv/app").is_ok());
    }

    #[test]
    fn jira_inputs_require_an_exact_browse_address_without_secrets() {
        let url = "https://acme.atlassian.net/browse/PAY-123";
        let parsed = VolumeInput::parse(&format!("ticket=jira:{url}")).unwrap();
        assert_eq!(parsed.jira, url);
        assert_eq!(parsed.volume, "");
        for bad in [
            "https://token@acme.atlassian.net/browse/PAY-123",
            "https://acme.atlassian.net/browse/PAY-123?token=query",
            "https://acme.atlassian.net/browse/PAY-123#token",
            "https://acme.atlassian.net/browse/PAY-123?",
            "https://acme.atlassian.net/browse/PAY-123#",
            "https://acme.atlassian.net/other/../browse/PAY-123",
            "https://acme.atlassian.net/browse/PAY%2D123",
            "https://acme.atlassian.net/browse/PAY-123/",
            "http://acme.atlassian.net/browse/PAY-123",
        ] {
            let error = VolumeInput::parse(&format!("ticket=jira:{bad}")).unwrap_err();
            assert!(!error.contains(bad));
        }
        let serialized =
            serde_json::to_value(VolumeInput::parse("src=git:/repo#main").unwrap()).unwrap();
        assert_eq!(
            serialized,
            serde_json::json!({"name":"src","repository":"/repo","branch":"main"})
        );
    }

    #[test]
    fn github_issue_inputs_require_an_exact_credential_free_address() {
        let url = "https://github.example.test:8443/owner/repo/issues/42";
        let input = VolumeInput::parse(&format!("ticket=github-issue:{url}")).unwrap();
        assert_eq!(input.github_issue, url);
        assert_eq!(
            serde_json::to_value(input).unwrap(),
            serde_json::json!({"name":"ticket","github_issue":url})
        );
        for bad in [
            "https://token@github.com/o/r/issues/42",
            "https://github.com/o/r/issues/42?token=query",
            "https://github.com/o/r/issues/42#token",
            "https://github.com/o/r/issues/42/",
            "https://github.com/o/r/pull/42",
            "https://github.com/o/r/issues/0",
            "https://github.com/o/r/issues/+42",
            "https://github.com/o/%72/issues/42",
            "https://github.com/other/../o/r/issues/42",
            "http://github.com/o/r/issues/42",
        ] {
            let error = VolumeInput::parse(&format!("ticket=github-issue:{bad}")).unwrap_err();
            assert!(!error.contains(bad));
        }
        assert!(VolumeInput::parse(&format!(".=github-issue:{url}")).is_err());
        assert!(
            VolumeInput::parse("ticket=github-issue:http://127.0.0.1:1234/o/r/issues/42").is_ok()
        );
    }

    #[test]
    fn pull_request_inputs_name_a_web_address() {
        let input =
            super::VolumeInput::parse("pr=github-pr:https://github.com/cirocosta/ev/pull/123")
                .unwrap();
        assert_eq!(
            input.pull_request,
            "https://github.com/cirocosta/ev/pull/123"
        );
        assert!(input.repository.is_empty() && input.branch.is_empty());
        let tab = "https://github.example:8443/o/a.b-c_d/pull/123/files?diff=split#top";
        let input = super::VolumeInput::parse(&format!("pr=github-pr:{tab}")).unwrap();
        assert_eq!(input.pull_request, tab);
        let (url, owner, repo, number) = super::github_pull_url(tab).unwrap();
        assert_eq!(url.host_str(), Some("github.example"));
        assert_eq!(
            (owner.as_str(), repo.as_str(), number),
            ("o", "a.b-c_d", 123)
        );
        for suffix in ["?diff=split", "#top", "/files?diff=split#top"] {
            let link = format!("https://github.com/o/r/pull/42{suffix}");
            let (url, owner, repo, number) = super::github_pull_url(&link).unwrap();
            assert_eq!(url.as_str(), link);
            assert_eq!((owner.as_str(), repo.as_str(), number), ("o", "r", 42));
        }
        for bad in [
            "cirocosta/ev#123",
            "http://github.com/o/r/pull/1",
            "https://github.com/o/r",
            "https://github.com/o/r/issues/1",
            "https://github.com/o/r/issues/1?view=compact",
            "https://github.com/o/r/issues/1#top",
            "https://github.com/o/r/pull/0",
            "https://github.com/o/r/pull/18446744073709551616",
            "https://github.com/o/../pull/1",
            "https://[bad]/o/r/pull/1",
        ] {
            assert!(
                super::VolumeInput::parse(&format!("pr=github-pr:{bad}")).is_err(),
                "{bad}"
            );
        }
        assert!(super::VolumeInput::parse("=github-pr:https://github.com/o/r/pull/1").is_err());
    }
}

#[cfg(test)]
mod diagram_reference_tests {
    #[test]
    fn repair_references_decode_with_legacy_defaults() {
        for refs in ["", ",\"message_seq\":3,\"replacement_seq\":5"] {
            let json = format!(
                r#"{{"turn":"t","target":"hash","block":1,"language":"svg","attempt":1,"status":"corrected"{refs}}}"#
            );
            let repair: super::DiagramRepair = serde_json::from_str(&json).unwrap();
            assert_eq!(
                (repair.message_seq, repair.replacement_seq),
                if refs.is_empty() { (0, 0) } else { (3, 5) }
            );
        }
    }
}
