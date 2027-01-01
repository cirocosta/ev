use crate::model::{Breakpoints, CacheReported};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::sync::Arc;

mod companion;
mod delegation;
mod facts;
mod links;
mod plan;
#[cfg(test)]
mod tests;
mod workspace;

pub use companion::*;
pub use delegation::*;
pub use facts::*;
pub use links::*;
pub use plan::*;
pub use workspace::*;

/// A point in time as the server writes it: RFC 3339 with an offset.
pub type Time = DateTime<FixedOffset>;

/// Decodes a [`Time`] as chrono does, reading the shape the server
/// writes (`2026-10-18T22:21:56.587848+02:00`, or `Z`) without chrono's
/// general parser; anything else goes through chrono.
pub fn server_time<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Time, D::Error> {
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
/// them all: code mode can defer these, the tool set schedules them
/// independently, and a pod session's call to one leaves its workspace clean.
pub const READ_ONLY_TOOLS: &[&str] = &["read_file", "glob_files", "grep_files"];
/// Stable built-in GitHub read names, also used when validating journal replay.
pub fn independent_github_read(tool: &str) -> bool {
    matches!(
        tool,
        "get_discussion_page"
            | "get_body"
            | "list_issues"
            | "list_pull_requests"
            | "search_issues"
            | "list_labels"
            | "get_issue"
            | "get_pull_request"
            | "list_pull_files"
            | "get_checks"
            | "get_job_log"
    )
}

pub fn deferred_local_read(name: &str) -> bool {
    name == "skill" || READ_ONLY_TOOLS.contains(&name)
}

pub fn deferred_read_name(name: &str) -> bool {
    deferred_local_read(name)
        || name
            .strip_prefix("mcp__ev_github__")
            .is_some_and(independent_github_read)
}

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
    pub labels_set: Option<Box<RecordedLabelEdit>>,
    #[serde(default)]
    pub delegation: Option<Box<DelegationChange>>,
    #[serde(default)]
    pub delegation_budget: Option<Box<crate::SubagentReservation>>,
    #[serde(default)]
    pub file_edit: Option<Box<FileEdit>>,
    #[serde(default)]
    pub shell_lifecycle: Option<Box<crate::ShellLifecycle>>,
    #[serde(
        default,
        rename = "workspace_base",
        skip_serializing,
        deserialize_with = "refuse_retired_workspace_base"
    )]
    pub retired_workspace_base: (),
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

/// a journal can still contain retired id/name labels. preserve its revision
/// and reserve the request id without treating the old edit as a clear.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct RecordedLabelEdit {
    pub(crate) edit: crate::session_labels::SetLabels,
    #[serde(skip)]
    retired: bool,
}

impl RecordedLabelEdit {
    pub fn answers(&self, request: &crate::session_labels::SetLabels) -> bool {
        !self.retired && self.edit == *request
    }
}

impl<'de> Deserialize<'de> for RecordedLabelEdit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut raw = serde_json::Value::deserialize(d)?;
        let retired = retired_labels(&raw["labels"]);
        if retired {
            raw["labels"] = serde_json::Value::Array(Vec::new());
        }
        let edit =
            crate::session_labels::SetLabels::deserialize(raw).map_err(serde::de::Error::custom)?;
        Ok(Self { edit, retired })
    }
}

fn recorded_labels<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<crate::session_labels::Label>>, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    if retired_labels(&raw) {
        return Ok(Some(Vec::new()));
    }
    Option::deserialize(raw).map_err(serde::de::Error::custom)
}

fn retired_labels(raw: &serde_json::Value) -> bool {
    raw.as_array().is_some_and(|labels| {
        !labels.is_empty()
            && labels.len() <= 32
            && labels.iter().all(|label| {
                label.as_object().is_some_and(|fields| fields.len() == 2)
                    && label["id"].as_str().is_some_and(|id| {
                        crate::is_lower_hex(id.strip_prefix("project:").unwrap_or(id), 32)
                    })
                    && label["name"].as_str().is_some_and(|name| {
                        name.len() <= 256
                            && !name.trim().is_empty()
                            && !name.chars().any(char::is_control)
                    })
            })
            && labels
                .windows(2)
                .all(|pair| pair[0]["id"].as_str() < pair[1]["id"].as_str())
    })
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
    #[serde(
        default,
        deserialize_with = "recorded_labels",
        skip_serializing_if = "Option::is_none"
    )]
    pub labels: Option<Vec<crate::session_labels::Label>>,
    /// The server allocated this session's directory.
    #[serde(default)]
    pub general: bool,
    /// The session is a chapter of the server's assistant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Assistant>,
    #[serde(default)]
    pub fork: Option<Fork>,
    #[serde(
        default,
        rename = "workspace",
        skip_serializing,
        deserialize_with = "refuse_retired_workspace"
    )]
    pub retired_workspace: (),
    /// The volume this session runs in and the inputs copied into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<SessionVolume>,
    /// Explicit refusal of journal ownership from retired execution backends.
    #[serde(
        default,
        rename = "pod",
        skip_serializing,
        deserialize_with = "refuse_retired_pod"
    )]
    pub retired_pod: (),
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
    #[serde(
        default,
        rename = "discovery",
        skip_serializing,
        deserialize_with = "refuse_retired_discovery"
    )]
    pub retired_discovery: (),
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

/// Who runs a session's turns, and with which model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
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
    /// [`INPUT_FROM_NOTIFICATION`], [`INPUT_FROM_GITHUB_REVIEW`],
    /// [`INPUT_FROM_GOAL`] or [`INPUT_FROM_SCHEDULE`]. The server sets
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
/// External data from a GitHub review, never a person's instructions.
pub const INPUT_FROM_GITHUB_REVIEW: &str = "github_review";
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
    pub(crate) fn finish_in_progress(&mut self) {
        for step in &mut self.steps {
            if step.status == STEP_IN_PROGRESS {
                step.status = STEP_DONE.into();
            }
        }
    }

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
    /// Longest gap between progress events within a provider call this turn.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub provider_silence_ms: u64,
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
    /// A retry announced by a live frame, not replayed from the journal.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub provider_retry: Option<Box<ProviderRetry>>,
}

#[cfg(test)]
#[test]
fn an_unknown_retry_reason_keeps_the_live_status() {
    let status: Status = serde_json::from_value(serde_json::json!({
        "activity": "retrying",
        "provider_retry": {"attempt": 2, "limit": 5, "delay_ms": 8000, "reason": "from_the_future"}
    }))
    .unwrap();
    assert_eq!(status.activity, "retrying");
    assert!(status.provider_retry.is_none());
}

/// Safe retry details: no provider-controlled strings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProviderRetry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub attempt: usize,
    pub limit: Option<usize>,
    pub delay_ms: u64,
    pub reason: RetryReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryReason {
    RateLimited,
    Overloaded,
    Connection,
    Transport,
    Http(u16),
    Provider,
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

/// A discovered skill's metadata, not its instructions or resources.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: String,
}

/// The most text an input may carry, which a client can refuse before sending.
pub const MAX_INPUT_TEXT: usize = 1 << 20;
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
