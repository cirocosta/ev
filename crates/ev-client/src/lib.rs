//! A blocking client of an ev server: the local socket, or a tailnet
//! machine over TCP. It reads sessions, and, only when asked, takes
//! control of one to send input, interrupt a turn, decide an approval, or
//! answer a question.
//!
//! Calls block, so the viewer runs them on threads of their own.

mod catalog;
mod work_projects;
pub use work_projects::WorkProject;
mod children;
#[cfg(test)]
mod general_tests;
pub use catalog::ProjectDefinition;

mod file;
pub use file::WorkspaceFiles;
mod follow;
mod http;
mod management;
mod memory;
mod notify;
mod peers;
pub use peers::PEERS_CAPABILITY;
mod projects;
mod volumes;
pub use ev_protocol::machine::Disk;
pub use ev_protocol::{VolumeInfo, VolumeInput};
pub use volumes::{PodRequest, VolumeSessionCreate};
pub mod provider_metrics;
pub mod provider_settings;
pub use provider_metrics::{ProviderMetricBucket, ProviderMetricRow, ProviderMetrics};
mod raw_follow;
pub use raw_follow::ConnectionStatus;
mod routines;
pub use management::MCPMutation;
pub mod remotes;
mod ssh;
mod voice;
pub use projects::{ConfiguredProject, ProjectCreate};
pub use ssh::{SSHAlias, SSHAliases, SSHOperation, SSHRequest};

use std::fmt;
use std::io::{BufRead, Read};
use std::path::PathBuf;
use std::time::Duration;

use ev_protocol::{Answer, Change, Decision, Input, Meta, MetaChange, Parent, Question, Time};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use follow::{Signal, read_events};
pub use http::Endpoint;
pub use memory::{FactChange, FactDraft, MemoryList, Proposal, Tidy};
pub use notify::{
    Action, Notification, NotifySignal, Target, Verdict, VerdictEvidence, VerdictUsage,
};
pub use routines::{
    LastRun, Preview, Routine, RoutineRun, RoutineSpec, Schedule, Trigger, WorkflowSource,
};
pub use voice::*;

/// The API versions whose read endpoints this client understands.
const APIS: [u32; 5] = [3, 4, 5, 6, 7];

const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How long closing may take: a pod session copies its workspace back first.
const CLOSE: Duration = Duration::from_hours(1);
// a refresh waits for a model call, maybe behind a scheduled one; the
// server gives up after 3 minutes and says so.
const LABEL_TIMEOUT: Duration = Duration::from_secs(200);
/// A side question's answer: the server gives up after 90 seconds.
const SIDE_TIMEOUT: Duration = Duration::from_secs(120);

/// A side question's answer; it belongs to no turn of the session.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SideAnswer {
    #[serde(default)]
    pub text: String,
}
const MAX_RESPONSE: u64 = 16 << 20;
// one frame cannot exceed a full journal, including its closing headroom.
const MAX_EVENT_LINE: usize = (64 << 20) + (1 << 20) + (256 << 10);
/// How long a stream may stay quiet, keep-alives included, before the
/// connection counts as lost. The server pings every 15 s.
const SILENCE: Duration = Duration::from_secs(45);

/// A request that failed.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The server refused the request with `{"error","code"}`.
    Refused {
        status: u16,
        code: String,
        text: String,
    },
    Decode(String),
    /// The request could not be made, such as for a server URL this
    /// client does not support.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(err) => write!(f, "{err}"),
            Error::Refused { status, text, .. } => write!(f, "{text} ({status})"),
            Error::Decode(text) => write!(f, "unexpected response: {text}"),
            Error::Invalid(text) => write!(f, "{text}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

impl Error {
    /// The machine-readable code of a refusal, such as `not_found`.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Refused { code, .. } => Some(code),
            _ => None,
        }
    }
}

/// `GET /v1/info`.
#[derive(Debug, Clone, Deserialize)]
pub struct Info {
    #[serde(default)]
    pub service_providers: Vec<provider_settings::ProviderInfo>,
    #[serde(default)]
    pub service_defaults: Option<provider_settings::Defaults>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub defaults: ev_protocol::Settings,
    pub api: u32,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub host: Option<Host>,
}

/// Facts about a server's machine (API 4).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Host {
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub cpus: u32,
    #[serde(default)]
    pub load1: f64,
    /// Bytes; zero when the machine does not report it.
    #[serde(default)]
    pub mem_total: u64,
    #[serde(default)]
    pub mem_available: u64,
    /// Capacity of the filesystem containing server state; absent when unavailable
    /// or when an older server does not report it.
    #[serde(default)]
    pub disk: Option<Disk>,
    /// Seconds since the machine booted; zero when unknown.
    #[serde(default)]
    pub uptime: u64,
    #[serde(default)]
    pub sessions: Counts,
    #[serde(default)]
    pub shells: u32,
    #[serde(default)]
    pub dir: String,
    /// The git checkouts in `dir` and two levels under it, from servers
    /// that report them.
    #[serde(default)]
    pub checkouts: Option<Vec<Checkout>>,
}

/// A git work tree on a server's machine and its origin remote, such as
/// `github.com/cirocosta/ev`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Checkout {
    pub dir: String,
    pub repo: String,
}

/// The loaded sessions of a server by status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Counts {
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub approval: u32,
    #[serde(default)]
    pub idle: u32,
}

// session statuses, as the server reports them.
pub const SESSION_IDLE: &str = "idle";
pub const SESSION_RUNNING: &str = "running";
pub const SESSION_APPROVAL: &str = "approval";
pub const SESSION_QUESTION: &str = "question";
pub const SESSION_CLOSED: &str = "closed";

// the label state of a session that cannot go on without the reader.
pub const LABEL_BLOCKED: &str = "blocked";

/// The folded archive workspace disposition.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Archive {
    pub keep_workspace: bool,
    pub complete: bool,
}

/// The immutable, approved context retained after workspace cleanup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArchiveReview {
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub learning: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<Time>,
}

impl ArchiveReview {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.summary.trim().is_empty() {
            return Err("Enter a summary before archiving.");
        }
        if self.summary.len() > 16384 || self.draft.len() > 16384 {
            return Err("Summary and draft must each fit within 16 KiB.");
        }
        if self.labels.len() > 12 {
            return Err("Use at most 12 labels.");
        }
        let mut seen = std::collections::HashSet::new();
        for label in &self.labels {
            if label.trim().is_empty() || label != label.trim() || label.chars().count() > 40 {
                return Err("Labels must be trimmed, nonempty, and at most 40 characters.");
            }
            if !seen.insert(label) {
                return Err("Use each label only once.");
            }
        }
        Ok(())
    }
}

/// One entry of `GET /v1/sessions`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionInfo {
    #[serde(default)]
    pub fork: Option<ev_protocol::Fork>,
    #[serde(default)]
    pub aside: Option<ev_protocol::Aside>,
    #[serde(default)]
    pub aside_closing: bool,
    /// Explicit association, or the stable effective mapping for legacy sessions.
    #[serde(default)]
    pub project_id: Option<String>,
    /// A chat with a server-allocated working directory.
    #[serde(default)]
    pub general: bool,
    /// The managed workspace the session runs in, from servers with
    /// projects.
    #[serde(default)]
    pub workspace: Option<ev_protocol::WorkspaceIntent>,
    #[serde(default)]
    pub provisioning: Option<ev_protocol::WorkspaceState>,
    /// The volume the session runs in and its inputs.
    #[serde(default)]
    pub volume: Option<ev_protocol::SessionVolume>,
    /// The pod that runs the session's tools, when it has one.
    #[serde(default)]
    pub pod: Option<ev_protocol::SessionPod>,
    /// Absent on legacy archives, whose cleanup can still be retried.
    #[serde(default)]
    pub archive: Option<Archive>,
    #[serde(default)]
    pub review: Option<ArchiveReview>,
    pub id: String,
    pub cwd: String,
    #[serde(default)]
    pub title: String,
    pub status: String,
    /// The immutable session event's time; absent from older servers.
    #[serde(default)]
    pub created: Option<Time>,
    pub updated: Time,
    #[serde(default)]
    pub controller: String,
    #[serde(default)]
    pub shells: u32,
    #[serde(default)]
    pub parent: Option<Parent>,
    /// The origin remote of the checkout at `cwd`, such as
    /// `github.com/cirocosta/ev`; empty from older servers.
    #[serde(default)]
    pub repo: String,
    /// What the server's label routine last wrote of the session.
    #[serde(default)]
    pub label: Option<Label>,
    /// The title and description people set, which win over the label's.
    #[serde(default)]
    pub meta: Option<Meta>,
    /// The progress of the session's latest plan, from servers that list
    /// it.
    #[serde(default)]
    pub plan: Option<PlanProgress>,
    /// The model and effort of the next turn, from servers that list them.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    /// The running turn, which an interrupt names.
    #[serde(default)]
    pub turn: String,
    /// What the running turn does, such as `responding`.
    #[serde(default)]
    pub activity: String,
    /// When the running turn started.
    #[serde(default)]
    pub started: Option<Time>,
    /// How the last finished turn ended.
    #[serde(default)]
    pub ended: Option<Ended>,
    /// The approval that waits for the reader.
    #[serde(default)]
    pub approval: Option<PendingApproval>,
    /// The question that waits for the reader.
    #[serde(default)]
    pub question: Option<Question>,
    /// Jev's verdict on the last turn, or `checking` while one is due.
    #[serde(default)]
    pub jev: Option<Verdict>,
    /// The routine of the user that started the session.
    #[serde(default)]
    pub routine: Option<RoutineRun>,
    /// The session's goal, `auditing` while Jev judges its last turn.
    #[serde(default)]
    pub goal: Option<ev_protocol::Goal>,
}

impl SessionInfo {
    /// The title a person set, else the label's; `None` when neither is,
    /// and a client falls back on `title`, the start of the first input.
    pub fn named(&self) -> Option<&str> {
        let person = self.meta.as_ref().and_then(|m| m.title.as_ref());
        person
            .map(|e| e.text.as_str())
            .or_else(|| self.label.as_ref().map(|l| l.title.as_str()))
            .filter(|t| !t.is_empty())
    }

    /// The title a person set, the label's, or the first line of the first
    /// input, which may be empty.
    pub fn display_title(&self) -> &str {
        self.named()
            .unwrap_or_else(|| self.title.lines().next().unwrap_or_default())
    }

    /// Whether the last turn failed.
    pub fn failed(&self) -> bool {
        self.ended
            .as_ref()
            .is_some_and(|e| ev_protocol::turn_failed(&e.status))
    }
}

/// How a turn ended: `done`, `interrupted`, or `failed` with its error.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Ended {
    /// The turn that ended, from servers that name it.
    #[serde(default)]
    pub turn: String,
    pub time: Time,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub error: String,
}

/// A waiting approval as a listing shows it: the tool, what it would
/// change, and its call's arguments in one line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PendingApproval {
    pub id: String,
    pub tool: String,
    pub effect: String,
    pub hint: String,
    /// A person must decide even in full-access; older servers omit it.
    pub required: bool,
}

/// Ordered plan steps, with summary fields retained for older servers.
/// Detailed steps are authoritative when present.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PlanProgress {
    pub title: String,
    pub done: u32,
    pub total: u32,
    pub current: String,
    pub steps: Vec<ev_protocol::Step>,
}

/// `POST /v1/sessions`: a new session. Empty settings take the server's
/// defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Create {
    /// Optional organizational project, independent of execution resources.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub id: String,
    pub cwd: String,
    /// Execution environment supplied only to a trusted local server.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// Allocate a persistent directory instead of using an explicit cwd.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub general: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub permissions: String,
}

/// `GET /v1/models`: what a session may switch to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Models {
    /// The models of the first provider, from servers that predate
    /// providers too.
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub efforts: Vec<String>,
    /// What may run a session's turns. Historical empty names mean Codex.
    #[serde(default)]
    pub providers: Vec<Provider>,
}

/// A choice of what runs a session's turns, with its models, the default
/// first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Provider {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub models: Vec<String>,
    /// Connection-specific choices; absent on older servers.
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
}

impl Models {
    pub fn efforts_of(&self, provider: &str) -> &[String] {
        let provider = if provider.is_empty() {
            "codex"
        } else {
            provider
        };
        self.providers
            .iter()
            .find(|p| p.name == provider)
            .and_then(|p| p.efforts.as_deref())
            .unwrap_or(&self.efforts)
    }

    /// The models of `provider` (Codex for a historical empty name),
    /// or `models` from a server that lists no providers.
    pub fn of(&self, provider: &str) -> &[String] {
        if self.providers.is_empty() {
            return &self.models;
        }
        let provider = if provider.is_empty() {
            "codex"
        } else {
            provider
        };
        self.providers
            .iter()
            .find(|p| p.name == provider)
            .map_or(&[], |p| &p.models)
    }
}

pub use ev_protocol::{Label, Milestone};

/// `GET /v1/activity`: what the sessions of a server did after `since`,
/// by the server's clock.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Activity {
    pub now: Time,
    pub since: Time,
    #[serde(default)]
    pub sessions: Vec<SessionActivity>,
}

/// One session of an activity report.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionActivity {
    #[serde(flatten)]
    pub info: SessionInfo,
    #[serde(default)]
    pub spans: Vec<Span>,
}

/// A stretch of a session's time: a `turn`, a `tool` call, or an
/// `approval`. `end` is `None` while it lasts.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Span {
    pub kind: String,
    pub start: Time,
    #[serde(default)]
    pub end: Option<Time>,
    /// The tool of a tool span.
    #[serde(default)]
    pub name: String,
}

/// One entry of `GET /v1/machines`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Machine {
    /// Host-local SSH forward from trusted discovery, never a general URL.
    #[serde(default)]
    pub unix: String,
    #[serde(default)]
    pub diagnostic: String,
    pub name: String,
    #[serde(default)]
    pub dns: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub online: bool,
    /// The machine of the server that answered.
    #[serde(default, rename = "self")]
    pub this: bool,
    /// The probed address of its ev server, empty when it runs none.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub host: Option<Host>,
    /// The build of its ev server, from servers that say.
    #[serde(default)]
    pub build: String,
}

/// `GET /v1/machine`: what runs under ev on a server's machine.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct MachineReport {
    #[serde(default)]
    pub sessions: Option<Vec<SessionShells>>,
    #[serde(default)]
    pub projects: Option<Vec<Project>>,
}

/// A loaded session and the shell processes it keeps.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionShells {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub shells: Option<Vec<Shell>>,
}

/// One background command. `processes`, `cpu_ms`, and `rss` add up the
/// live processes of its group, which can outlive the command.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Shell {
    pub id: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub started: Option<Time>,
    #[serde(default)]
    pub processes: u32,
    #[serde(default)]
    pub cpu_ms: u64,
    #[serde(default)]
    pub rss: u64,
}

/// A directory that sessions work in, and its git state.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Project {
    pub dir: String,
    #[serde(default)]
    pub sessions: u32,
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub git: Option<Git>,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Git {
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    #[serde(default)]
    pub dirty: u32,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
    code: String,
}

/// A connection to one server on behalf of one client id.
#[derive(Debug, Clone)]
pub struct Client {
    endpoint: Endpoint,
    id: String,
}

const SESSIONS: &str = "/v1/sessions";

/// What a server listed last and the `ETag` it gave that answer.
#[derive(Debug, Default)]
pub struct Listed {
    tag: Option<String>,
    sessions: Vec<SessionInfo>,
}

impl Client {
    pub fn new(endpoint: Endpoint, id: impl Into<String>) -> Self {
        Self {
            endpoint,
            id: id.into(),
        }
    }

    /// A client of the server at a URL such as `http://100.70.24.49:7448`.
    /// Only plain HTTP is supported: the tailnet already encrypts.
    pub fn from_url(url: &str, id: impl Into<String>) -> Result<Self, Error> {
        let addr = url
            .strip_prefix("http://")
            .map(|rest| rest.trim_end_matches('/'))
            .filter(|addr| !addr.is_empty() && !addr.contains('/'))
            .ok_or_else(|| Error::Invalid(format!("unsupported server URL {url:?}")))?;
        // an address needs its port; HTTP's default is 80.
        let parsed = url::Url::parse(&format!("http://{addr}"))
            .map_err(|_| Error::Invalid(format!("unsupported server URL {url:?}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| Error::Invalid(format!("unsupported server URL {url:?}")))?;
        let port = parsed.port_or_known_default().unwrap_or(80);
        Ok(Self::new(Endpoint::Tcp(format!("{host}:{port}")), id))
    }

    /// Connects to an explicitly saved HTTP or HTTPS origin. Credentials and
    /// paths in URLs are rejected; credentials belong in the bearer token.
    pub fn remote(url: &str, token: &str, id: impl Into<String>) -> Result<Self, Error> {
        let parsed =
            url::Url::parse(url).map_err(|_| Error::Invalid("invalid remote URL".into()))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || !matches!(parsed.path(), "" | "/")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(Error::Invalid("remote URL must be an HTTP or HTTPS origin without credentials, a path, query, or fragment".into()));
        }
        if token.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
            return Err(Error::Invalid("invalid bearer token".into()));
        }
        Ok(Self::new(
            Endpoint::Remote {
                url: parsed.as_str().trim_end_matches('/').to_owned(),
                token: token.to_owned(),
            },
            id,
        ))
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The id this client sends as `X-Ev-Client`, which `control` frames
    /// name when it controls a session.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Takes control of a session from whoever has it.
    pub fn claim(&self, session: &str) -> Result<(), Error> {
        self.post_bytes(&format!("/v1/sessions/{session}/claim"), b"")
            .map(drop)
    }

    /// Sends input. The server accepts an input id once, so a request
    /// that failed in transit is sent again with the same id.
    pub fn submit(&self, session: &str, input: &Input) -> Result<(), Error> {
        let path = format!("/v1/sessions/{session}/input");
        let body = encode(input)?;
        let mut tries = 0;
        loop {
            match self.post_bytes(&path, &body) {
                Err(Error::Io(_)) if tries < 2 => tries += 1,
                result => return result.map(drop),
            }
        }
    }

    /// Removes accepted input that has not yet been delivered. Already
    /// delivered or discarded input succeeds without changing the session.
    pub fn discard(&self, session: &str, input: &str) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            input: &'a str,
        }
        self.post(&format!("/v1/sessions/{session}/discard"), &Body { input })
    }

    /// Switches the model or the effort from the next turn on.
    pub fn configure(&self, session: &str, change: &Change) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{session}/settings"), change)
    }

    /// Sets a session's title or description, which needs no control:
    /// `None` keeps a field and an empty one clears it.
    pub fn set_meta(&self, session: &str, change: &MetaChange) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{session}/meta"), change)
    }

    /// Returns a custom title to auto only if no newer edit replaced it.
    /// A server that predates the condition refuses its unknown field.
    pub fn reset_title(&self, session: &str, expected: &ev_protocol::Edited) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Reset<'a> {
            title: &'a str,
            if_title: &'a ev_protocol::Edited,
        }
        let reset = Reset {
            title: "",
            if_title: expected,
        };
        match self.post(&format!("/v1/sessions/{}/meta", escape(session)), &reset) {
            Err(Error::Refused {
                status: 400,
                ref text,
                ..
            }) if text.contains("if_title") => Err(Error::Invalid(
                "Update ev on this machine to replace a custom title".into(),
            )),
            result => result,
        }
    }

    /// Asks a side question from the session's recorded context: the server
    /// answers without steering the session or writing its log. A server
    /// that predates side questions answers 404 without a code.
    pub fn side_question(&self, session: &str, question: &str) -> Result<SideAnswer, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            question: &'a str,
        }
        let path = format!("/v1/sessions/{}/side-question", escape(session));
        let body = encode(&Body { question })?;
        let response = http::request_with_deadline(
            &self.endpoint,
            "POST",
            &path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                source: http::Source::Bytes(&body),
                progress: &mut |_| {},
            }),
            (SIDE_TIMEOUT, HEAD_TIMEOUT),
            Some(SIDE_TIMEOUT),
        )?;
        match answer(response, &path) {
            Ok(body) => decode(&path, &body),
            Err(Error::Refused {
                status: 404,
                ref code,
                ..
            }) if code.is_empty() => Err(Error::Invalid(
                "Update ev on this machine to ask side questions".into(),
            )),
            Err(err) => Err(err),
        }
    }

    /// Regenerates the AI title and summary without changing personal
    /// metadata. A server that predates refreshes answers 404 without a
    /// code (an unknown session has one).
    pub fn refresh_label(&self, session: &str) -> Result<Label, Error> {
        let path = format!("/v1/sessions/{}/label", escape(session));
        let response = http::request_with_deadline(
            &self.endpoint,
            "POST",
            &path,
            &self.id,
            None,
            (LABEL_TIMEOUT, HEAD_TIMEOUT),
            Some(LABEL_TIMEOUT),
        )?;
        match answer(response, &path) {
            Ok(body) => decode(&path, &body),
            Err(Error::Refused {
                status: 404,
                ref code,
                ..
            }) if code.is_empty() => Err(Error::Invalid(
                "Update ev on this machine to refresh AI labels".into(),
            )),
            Err(err) => Err(err),
        }
    }

    /// The models and efforts a session may switch to; empty lists from a
    /// server without them.
    pub fn models(&self) -> Result<Models, Error> {
        Ok(optional(self.get_json("/v1/models"))?.unwrap_or_default())
    }

    /// Each file a session changed, from before its first change to now.
    pub fn changes(&self, session: &str) -> Result<Vec<ev_protocol::FileChange>, Error> {
        #[derive(serde::Deserialize)]
        struct Changes {
            #[serde(default)]
            files: Vec<ev_protocol::FileChange>,
        }
        let changes: Changes = self.get_json(&format!("/v1/sessions/{session}/changes"))?;
        Ok(changes.files)
    }

    /// Starts a session, or answers the one with the same id.
    pub fn create(&self, request: &Create) -> Result<SessionInfo, Error> {
        if request.project_id.is_some() {
            self.require_project_catalog()?;
        }
        if request.general {
            if !request.cwd.is_empty() {
                return Err(Error::Invalid(
                    "a General session cannot specify a directory".into(),
                ));
            }
            if !self
                .info()?
                .capabilities
                .iter()
                .any(|c| c == "general-sessions")
            {
                return Err(Error::Invalid(
                    "Upgrade the executing server to start a session without a project.".into(),
                ));
            }
        }
        let info: SessionInfo = self.send(SESSIONS, request)?;
        if request.project_id.is_some() && info.project_id != request.project_id {
            return Err(Error::Decode(
                "session project does not match request; retry with the same ID".into(),
            ));
        }
        if request.general
            && (!info.general
                || info.id != request.id
                || !std::path::Path::new(&info.cwd).is_absolute())
        {
            return Err(Error::Decode(
                "General session result does not match the request; retry with the same ID".into(),
            ));
        }
        Ok(info)
    }

    /// Copies history through an exact persisted message without claiming control.
    pub fn fork(&self, source: &str, id: &str, seq: u64) -> Result<SessionInfo, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            seq: u64,
        }
        self.send(
            &format!("/v1/sessions/{}/fork", escape(source)),
            &Body { id, seq },
        )
    }

    /// Creates a journaled, tool-free conversation with a fixed reference boundary.
    pub fn aside(
        &self,
        source: &str,
        id: &str,
        seq: u64,
        input_id: &str,
        question: &str,
    ) -> Result<SessionInfo, Error> {
        self.send(
            &format!("/v1/sessions/{}/aside", escape(source)),
            &serde_json::json!({
                "id":id,"seq":seq,"input":{"id":input_id,"mode":"queue","text":question}
            }),
        )
    }

    /// Accepts durable close-after-turn intent, without cancelling the answer.
    pub fn close_aside(&self, session: &str) -> Result<SessionInfo, Error> {
        self.send(
            &format!("/v1/sessions/{}/aside-close", escape(session)),
            &serde_json::json!({}),
        )
    }

    /// Permanently removes archived history. Legacy workspace flags are ignored.
    pub fn delete_session(&self, session: &str, workspace: bool, force: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body {
            workspace: bool,
            force: bool,
        }
        self.post(
            &format!("/v1/sessions/{session}/delete"),
            &Body { workspace, force },
        )
    }

    /// Ends a session: its turn stops and it takes no more input.
    /// Sends no workspace choice, so a server without `session-archive`
    /// still just closes the session.
    pub fn close(&self, session: &str) -> Result<(), Error> {
        self.post_bytes_waiting(&format!("/v1/sessions/{session}/close"), b"", CLOSE)
            .map(drop)
    }

    /// Approves retained context before removing a managed workspace.
    /// Force is one-request consent and must never be persisted by callers.
    pub fn archive_review(
        &self,
        session: &str,
        review: &ArchiveReview,
        force: bool,
    ) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            review: &'a ArchiveReview,
            keep_workspace: bool,
            force: bool,
        }
        review.validate().map_err(|e| Error::Invalid(e.into()))?;
        if !self
            .info()?
            .capabilities
            .iter()
            .any(|c| c == "archive-review")
        {
            return Err(Error::Invalid(
                "Upgrade the executing server to approve archive reviews.".into(),
            ));
        }
        self.post(
            &format!("/v1/sessions/{session}/close"),
            &Body {
                review,
                keep_workspace: false,
                force,
            },
        )
    }

    /// Archives history and handles only ev-managed owner workspaces.
    pub fn archive(&self, session: &str, keep_workspace: bool, force: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body {
            keep_workspace: bool,
            force: bool,
        }
        if !keep_workspace && !force {
            return self.close(session);
        }
        if !self
            .info()?
            .capabilities
            .iter()
            .any(|c| c == "session-archive")
        {
            return Err(Error::Invalid(
                "Upgrade the executing server to archive sessions and handle workspace cleanup."
                    .into(),
            ));
        }
        self.post_bytes_waiting(
            &format!("/v1/sessions/{session}/close"),
            &encode(&Body {
                keep_workspace,
                force,
            })?,
            CLOSE,
        )
        .map(drop)
    }

    /// Stops a turn, if it still runs.
    pub fn interrupt(&self, session: &str, turn: &str) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            turn: &'a str,
        }
        self.post(&format!("/v1/sessions/{session}/interrupt"), &Body { turn })
    }

    /// Answers an approval, if it still waits.
    pub fn decide(&self, session: &str, decision: &Decision) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{session}/decide"), decision)
    }

    /// Sets, edits, pauses, resumes, or clears the session's goal.
    pub fn goal(&self, session: &str, change: &ev_protocol::GoalChange) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{session}/goal"), change)
    }

    /// Changes planning mode without sending input or creating the document.
    pub fn set_planning(&self, session: &str, enabled: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body {
            enabled: bool,
        }
        self.post(
            &format!("/v1/sessions/{session}/planning"),
            &Body { enabled },
        )
    }

    /// Answers a question, if it still waits.
    pub fn answer(&self, session: &str, answer: &Answer) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{session}/answer"), answer)
    }

    /// Uploads an image to a session, for an input to name, and answers
    /// how the server describes it. `progress` learns how many bytes
    /// were written.
    pub fn upload(
        &self,
        session: &str,
        mime: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
    ) -> Result<ev_protocol::Attachment, Error> {
        let body = http::Body {
            content_type: mime,
            source: http::Source::Bytes(bytes),
            progress,
        };
        let path = format!("/v1/sessions/{session}/blobs");
        let response = http::upload(&self.endpoint, &path, &self.id, body, HEAD_TIMEOUT)?;
        decode(&path, &answer(response, &path)?)
    }

    /// The bytes of an image a session keeps.
    pub fn blob(&self, session: &str, reference: &str) -> Result<Vec<u8>, Error> {
        let path = format!("/v1/sessions/{session}/blobs/{reference}");
        let response = http::get(&self.endpoint, &path, &self.id, HEAD_TIMEOUT, HEAD_TIMEOUT)?;
        answer(response, &path)
    }

    pub fn info(&self) -> Result<Info, Error> {
        self.get_json("/v1/info")
    }

    pub fn list(&self) -> Result<Vec<SessionInfo>, Error> {
        // go encodes an empty list as null.
        let list: Option<Vec<SessionInfo>> = self.get_json(SESSIONS)?;
        Ok(list.unwrap_or_default())
    }

    /// Lists the sessions like `list`, keeping the answer in `last`, and
    /// answers `last` again when the server says nothing changed since.
    /// A server without an `ETag` answers in full every time.
    pub fn list_again(&self, last: &mut Listed) -> Result<Vec<SessionInfo>, Error> {
        let tag = last.tag.as_deref();
        let response = http::get_unless(&self.endpoint, SESSIONS, &self.id, tag, HEAD_TIMEOUT)?;
        if response.status == 304 && tag.is_some() {
            return Ok(last.sessions.clone());
        }
        let tag = response.etag.clone();
        let decoded: Option<Vec<SessionInfo>> = decode(SESSIONS, &answer(response, SESSIONS)?)?;
        let sessions = decoded.unwrap_or_default();
        *last = match tag {
            Some(_) => Listed {
                tag,
                sessions: sessions.clone(),
            },
            None => Listed::default(),
        };
        Ok(sessions)
    }

    /// The machines of the tailnet, from the local server. A server
    /// without a tailnet refuses with `not_found`.
    pub fn machines(&self) -> Result<Vec<Machine>, Error> {
        let list: Option<Vec<Machine>> = self.get_json("/v1/machines")?;
        Ok(list.unwrap_or_default())
    }

    /// Probe the tailnet again, bypassing the local server's discovery cache.
    pub fn refresh_machines(&self) -> Result<Vec<Machine>, Error> {
        let list: Option<Vec<Machine>> = self.get_json("/v1/machines?refresh=true")?;
        Ok(list.unwrap_or_default())
    }

    /// What the sessions did after `since`, a duration such as `1h` or an
    /// RFC 3339 time. A server without the endpoint answers `None`.
    pub fn activity(&self, since: &str) -> Result<Option<Activity>, Error> {
        optional(self.get_json(&format!("/v1/activity?since={since}")))
    }

    /// What runs on the server's machine, or `None` from a server that
    /// predates the report.
    pub fn machine(&self) -> Result<Option<MachineReport>, Error> {
        optional(self.get_json("/v1/machine"))
    }

    pub(crate) fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let response = http::get(&self.endpoint, path, &self.id, HEAD_TIMEOUT, HEAD_TIMEOUT)?;
        decode(path, &answer(response, path)?)
    }

    pub(crate) fn get_json_with_timeout<T: DeserializeOwned>(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<T, Error> {
        let response = http::request_with_deadline(
            &self.endpoint,
            "GET",
            path,
            &self.id,
            None,
            (timeout, timeout),
            Some(timeout),
        )?;
        decode(path, &answer(response, path)?)
    }

    /// Posts `body` as JSON and drops the answer.
    pub(crate) fn post(&self, path: &str, body: &impl Serialize) -> Result<(), Error> {
        self.post_bytes(path, &encode(body)?).map(drop)
    }

    /// Posts `body` as JSON and decodes the answer.
    pub(crate) fn send<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, Error> {
        decode(path, &self.post_bytes(path, &encode(body)?)?)
    }

    fn post_bytes(&self, path: &str, body: &[u8]) -> Result<Vec<u8>, Error> {
        self.post_bytes_waiting(path, body, HEAD_TIMEOUT)
    }

    fn post_bytes_waiting(
        &self,
        path: &str,
        body: &[u8],
        wait: Duration,
    ) -> Result<Vec<u8>, Error> {
        let response = http::post(&self.endpoint, path, &self.id, body, wait)?;
        answer(response, path)
    }

    /// Opens a stream of NDJSON lines, which may stay quiet for up to
    /// `SILENCE` between lines.
    pub(crate) fn stream(&self, path: &str) -> Result<Box<dyn BufRead + Send>, Error> {
        let response = http::get(&self.endpoint, path, &self.id, HEAD_TIMEOUT, SILENCE)?;
        if response.status != 200 {
            let mut body = Vec::new();
            response.body.take(64 << 10).read_to_end(&mut body)?;
            return Err(refusal(response.status, &body));
        }
        Ok(response.body)
    }
}

/// The body of a response of status 200, else the refusal it carries.
fn answer(response: http::Response, path: &str) -> Result<Vec<u8>, Error> {
    answer_status(response, path, 200)
}

fn answer_status(response: http::Response, path: &str, expected: u16) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    response
        .body
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut body)?;
    if body.len() as u64 > MAX_RESPONSE {
        return Err(Error::Decode(format!("{path}: response too large")));
    }
    if response.status != expected {
        return Err(refusal(response.status, &body));
    }
    Ok(body)
}

pub(crate) fn decode<T: DeserializeOwned>(path: &str, body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|err| Error::Decode(format!("{path}: {err}")))
}

/// The error of a stream that ended, which only a lost connection does.
fn ended(what: &str) -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        format!("the {what} ended"),
    ))
}

fn is_404(err: &Error) -> bool {
    matches!(err, Error::Refused { status: 404, .. })
}

/// An answer, or `None` from a server that predates the endpoint.
fn optional<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if is_404(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(value).map_err(|err| Error::Decode(err.to_string()))
}

/// Percent-encodes a path segment or a query value, such as a file path
/// or a project key, leaving only unreserved characters as they are.
fn escape(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn refusal(status: u16, body: &[u8]) -> Error {
    match serde_json::from_slice::<ErrorBody>(body) {
        Ok(e) => Error::Refused {
            status,
            code: e.code,
            text: e.error,
        },
        Err(_) => Error::Refused {
            status,
            code: String::new(),
            text: String::from_utf8_lossy(body).trim().to_string(),
        },
    }
}

/// The local socket: `$EV_STATE/ev.sock`, by default
/// `~/.local/state/ev/ev.sock`.
pub fn default_socket() -> PathBuf {
    if let Some(state) = std::env::var_os("EV_STATE").filter(|s| !s.is_empty()) {
        return PathBuf::from(state).join("ev.sock");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".local/state/ev/ev.sock")
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// A new input id: 32 lowercase hex characters, as the server requires.
pub fn new_input_id() -> String {
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if read.is_err() {
        // no randomness: time and process still make a collision unlikely.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = (nanos ^ u128::from(std::process::id()) << 96).to_le_bytes();
    }
    bytes
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]])
        .map(char::from)
        .collect()
}

/// A client id for this process, so the server can tell viewers apart.
pub fn new_client_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("ev-view-{:x}-{nanos:x}", std::process::id())
}

/// An ev server on a machine of the tailnet, or the local one.
#[derive(Debug, Clone)]
pub struct Server {
    pub machine: String,
    pub client: Client,
    /// Whether this is the local server, reached through the socket.
    pub local: bool,
    pub host: Option<Host>,
    /// The build of its ev server; empty when unknown.
    pub build: String,
}

/// The local server and every tailnet machine that runs one. The local
/// server answers for the tailnet; without one, or when the tailnet
/// cannot be listed, it is the only server. The viewer never starts a
/// server.
fn machine_client(machine: &Machine, id: String) -> Result<Client, Error> {
    if machine.unix.is_empty() {
        return Client::from_url(&machine.url, id);
    }
    if !machine.name.starts_with("ssh:")
        || !machine.url.is_empty()
        || !std::path::Path::new(&machine.unix).is_absolute()
    {
        return Err(Error::Invalid("invalid SSH worker endpoint".into()));
    }
    Ok(Client::new(
        Endpoint::Socket(PathBuf::from(&machine.unix)),
        id,
    ))
}

pub fn discover(local: &Client) -> Result<Vec<Server>, Error> {
    discover_with(local, false)
}

/// Discover servers without reusing the local server's discovery cache.
/// Unlike periodic discovery, report discovery failures to the caller.
/// A local server without a tailnet still returns only itself.
pub fn discover_fresh(local: &Client) -> Result<Vec<Server>, Error> {
    discover_with(local, true)
}

fn discover_with(local: &Client, fresh: bool) -> Result<Vec<Server>, Error> {
    let info = local.info()?;
    if !APIS.contains(&info.api) {
        return Err(Error::Invalid(format!(
            "the local ev server speaks API {}, and ev-view understands {APIS:?}; update one of them",
            info.api
        )));
    }
    let only_local = || Server {
        machine: if info.name.is_empty() {
            "local".into()
        } else {
            info.name.clone()
        },
        client: local.clone(),
        local: true,
        host: info.host.clone(),
        build: info.build.clone(),
    };
    // a tailnet that fails to list must not hide the local sessions.
    let machines = discovery_machines(local, fresh)?;
    let mut servers = Vec::new();
    for m in machines {
        if m.this {
            servers.insert(
                0,
                Server {
                    machine: m.name,
                    client: local.clone(),
                    local: true,
                    host: m.host,
                    build: m.build,
                },
            );
        } else if let Ok(client) = machine_client(&m, local.id.clone()) {
            // a machine without a server, or with an address this client
            // cannot use, is left out.
            servers.push(Server {
                machine: m.name,
                client,
                local: false,
                host: m.host,
                build: m.build,
            });
        }
    }
    if !servers.iter().any(|s| s.local) {
        servers.insert(0, only_local());
    }
    Ok(servers)
}

// periodic discovery keeps local sessions visible when the tailnet fails.
fn discovery_machines(local: &Client, fresh: bool) -> Result<Vec<Machine>, Error> {
    if !fresh {
        return Ok(local.machines().unwrap_or_default());
    }
    match local.refresh_machines() {
        Err(error) if error.code() == Some("not_found") => Ok(Vec::new()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_disk_is_optional_for_older_servers_and_decodes_byte_capacity() {
        for body in [r#"{"api":7}"#, r#"{"api":7,"host":{}}"#] {
            let info: Info = serde_json::from_str(body).unwrap();
            assert!(info.host.and_then(|host| host.disk).is_none());
        }
        let info: Info = serde_json::from_str(
            r#"{"api":7,"host":{"disk":{"path":"/server/state","total":1000,"available":250}}}"#,
        )
        .unwrap();
        assert_eq!(
            info.host.unwrap().disk.unwrap(),
            Disk {
                path: "/server/state".into(),
                total: 1000,
                available: 250
            }
        );
    }

    #[test]
    fn tailnet_urls_use_the_default_http_port() {
        for (url, address) in [
            ("http://127.0.0.1", "127.0.0.1:80"),
            ("http://127.0.0.1:8080/", "127.0.0.1:8080"),
            ("http://[::1]", "[::1]:80"),
            ("http://box.tail.ts.net:9000", "box.tail.ts.net:9000"),
        ] {
            let client = Client::from_url(url, "test").unwrap();
            assert!(
                matches!(&client.endpoint, Endpoint::Tcp(a) if a == address),
                "{url}"
            );
        }
    }

    fn serve_discovery(
        replies: Vec<(&'static str, u16, &'static str)>,
    ) -> (Client, std::thread::JoinHandle<()>) {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let server = std::thread::spawn(move || {
            for (path, status, body) in replies {
                let (mut conn, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                write!(
                    conn,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (client, server)
    }

    #[test]
    fn refresh_machines_requests_fresh_discovery() {
        let (client, server) = serve_discovery(vec![
            ("/v1/machines", 200, "[]"),
            (
                "/v1/machines?refresh=true",
                200,
                r#"[{"name":"xps","dns":"","os":"linux","online":true,"url":"http://127.0.0.1:7448"}]"#,
            ),
        ]);
        assert_eq!(client.machines().unwrap().len(), 0);
        assert_eq!(client.refresh_machines().unwrap()[0].name, "xps");
        server.join().unwrap();
    }

    #[test]
    fn discover_fresh_reports_failure_and_allows_retry() {
        let (client, server) = serve_discovery(vec![
            ("/v1/info", 200, r#"{"api":7,"name":"fixture"}"#),
            (
                "/v1/machines?refresh=true",
                503,
                r#"{"error":"tailnet unavailable","code":"unavailable"}"#,
            ),
            ("/v1/info", 200, r#"{"api":7,"name":"fixture"}"#),
            (
                "/v1/machines?refresh=true",
                200,
                r#"[{"name":"xps","dns":"","os":"linux","online":true,"url":"http://127.0.0.1:7448"}]"#,
            ),
        ]);
        assert!(
            discover_fresh(&client)
                .unwrap_err()
                .to_string()
                .contains("tailnet unavailable")
        );
        let servers = discover_fresh(&client).unwrap();
        assert_eq!(servers.len(), 2);
        assert!(servers[0].local);
        assert_eq!(servers[1].machine, "xps");
        server.join().unwrap();
    }

    #[test]
    fn discovery_preserves_local_without_a_tailnet() {
        let (client, server) = serve_discovery(vec![
            ("/v1/info", 200, r#"{"api":7,"name":"fixture"}"#),
            (
                "/v1/machines",
                503,
                r#"{"error":"unavailable","code":"unavailable"}"#,
            ),
            ("/v1/info", 200, r#"{"api":7,"name":"fixture"}"#),
            (
                "/v1/machines?refresh=true",
                404,
                r#"{"error":"no tailnet","code":"not_found"}"#,
            ),
        ]);
        assert!(discover(&client).unwrap()[0].local);
        assert!(discover_fresh(&client).unwrap()[0].local);
        server.join().unwrap();
    }

    #[test]
    fn ssh_discovery_is_remote_despite_unix_transport() {
        let answer = |body: &str| {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        let (endpoint, server) = serve(vec![
            answer(r#"{"api":7,"name":"local"}"#),
            answer(r#"[{"name":"ssh:mini","unix":"/tmp/private/s","online":true}]"#),
        ]);
        let servers = discover(&Client::new(endpoint, "viewer")).unwrap();
        assert_eq!(servers.len(), 2);
        assert!(servers[0].local);
        assert!(!servers[1].local);
        assert_eq!(servers[1].machine, "ssh:mini");
        assert_eq!(
            servers[1].client.endpoint(),
            &Endpoint::Socket(PathBuf::from("/tmp/private/s"))
        );
        server.join().unwrap();
        assert!(Client::from_url("unix:///tmp/private/s", "viewer").is_err());
    }
    #[test]
    fn ssh_endpoint_contract_rejects_ambiguous_or_relative_paths() {
        for body in [
            r#"{"name":"mini","unix":"/tmp/s"}"#,
            r#"{"name":"ssh:mini","unix":"relative"}"#,
            r#"{"name":"ssh:mini","unix":"/tmp/s","url":"http://host:1"}"#,
        ] {
            let machine: Machine = serde_json::from_str(body).unwrap();
            assert!(machine_client(&machine, "viewer".into()).is_err());
        }
    }

    #[test]
    fn label_decodes_optional_briefing() {
        let old: Label = serde_json::from_str(r#"{"title":"Fix race","summary":"Done"}"#).unwrap();
        assert_eq!(old.briefing, "");
        let current: Label = serde_json::from_str(
            r#"{"title":"Fix race","summary":"Done","briefing":"Fixed the race. Review remains."}"#,
        )
        .unwrap();
        assert_eq!(current.briefing, "Fixed the race. Review remains.");
        assert_eq!(current.summary, old.summary);
    }

    #[test]
    fn discover_accepts_the_compaction_attempt_api() {
        let answer = |body: &str| {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        let (endpoint, server) = serve(vec![answer(r#"{"api":7,"name":"fixture"}"#), answer("[]")]);
        let servers = discover(&Client::new(endpoint, "viewer")).unwrap();
        assert_eq!(servers.len(), 1);
        assert!(servers[0].local);
        assert_eq!(servers[0].machine, "fixture");
        server.join().unwrap();
    }

    #[test]
    fn label_refresh_tells_an_old_server_from_an_unknown_session() {
        let answer = |body: &str| {
            format!(
                "HTTP/1.1 404 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        let summary = r#"{"summary":"New"}"#;
        let (endpoint, server) = serve(vec![
            answer("404 page not found\n"),
            answer(r#"{"error":"no such session","code":"not_found"}"#),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{summary}",
                summary.len()
            ),
        ]);
        let client = Client::new(endpoint, "viewer");
        let old = client.refresh_label("s").unwrap_err();
        assert_eq!(
            old.to_string(),
            "Update ev on this machine to refresh AI labels"
        );
        let unknown = client.refresh_label("s").unwrap_err();
        assert_eq!(unknown.code(), Some("not_found"), "{unknown}");
        assert_eq!(client.refresh_label("s").unwrap().summary, "New");
        server.join().unwrap();
    }

    #[test]
    fn title_reset_tells_an_old_server() {
        let body =
            r#"{"error":"invalid request: json: unknown field \"if_title\"","code":"invalid"}"#;
        let (endpoint, server) = serve(vec![format!(
            "HTTP/1.1 400 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )]);
        let client = Client::new(endpoint, "viewer");
        let err = client
            .reset_title("s", &ev_protocol::Edited::default())
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Update ev on this machine to replace a custom title"
        );
        server.join().unwrap();
    }

    #[test]
    fn effort_choices_follow_connection_with_legacy_fallback() {
        let models: Models = serde_json::from_value(serde_json::json!({
            "efforts": ["minimal", "low", "medium", "high"],
            "providers": [
                {"name":"codex"},
                {"name":"my-claude", "efforts":["low", "medium", "high"]},
                {"name":"no-effort", "efforts":[]}
            ]
        }))
        .unwrap();
        assert_eq!(models.efforts_of("my-claude"), ["low", "medium", "high"]);
        assert_eq!(models.efforts_of(""), ["minimal", "low", "medium", "high"]);
        assert_eq!(models.efforts_of("unknown"), models.efforts);
        assert_eq!(models.efforts_of("no-effort"), [] as [String; 0]);
    }

    #[test]
    fn models_follow_the_sessions_provider() {
        let provider = |name: &str, models: &[&str]| Provider {
            name: name.into(),
            models: models.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        let mut models = Models {
            models: vec!["a".into()],
            ..Models::default()
        };
        assert_eq!(models.of("claude"), ["a"], "a server without providers");
        models.providers = vec![provider("codex", &["a"]), provider("claude", &["default"])];
        assert_eq!(models.of(""), ["a"]);
        assert_eq!(models.of("claude"), ["default"]);
        assert_eq!(models.of("other"), [] as [String; 0]);
        models.providers.remove(0);
        assert_eq!(
            models.of(""),
            [] as [String; 0],
            "empty historical provider remains Codex after removal"
        );
    }

    #[test]
    fn discard_posts_the_input_id_without_claiming_control() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        client.discard("session-1", "input-1").unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/session-1/discard HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"input": "input-1"})
        );
    }

    #[test]
    fn planning_posts_only_mode_with_client_identity() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        client.set_planning("session-1", true).unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/session-1/planning HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"enabled": true})
        );
    }

    #[test]
    fn fork_posts_exact_boundary_without_claiming_control() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let response =
                r#"{"id":"target","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        let info = client
            .fork("source/1", "target", 9_007_199_254_740_993)
            .unwrap();
        assert_eq!(info.id, "target");
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/source%2F1/fork HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"id": "target", "seq": 9_007_199_254_740_993_u64})
        );
    }

    /// Serves one canned answer per request on a local port and returns
    /// the If-None-Match of each request.
    fn serve(answers: Vec<String>) -> (Endpoint, std::thread::JoinHandle<Vec<Option<String>>>) {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for answer in answers {
                let (mut conn, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut tag = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("If-None-Match:") {
                        tag = Some(value.trim().to_string());
                    }
                }
                seen.push(tag);
                conn.write_all(answer.as_bytes()).unwrap();
            }
            seen
        });
        (endpoint, server)
    }

    #[test]
    fn listing_decodes_creation_time_and_accepts_older_servers() {
        let raw = r#"{"id":"a","cwd":"/w","status":"idle","updated":"2026-10-21T12:00:00Z"}"#;
        let mut value: serde_json::Value = serde_json::from_str(raw).unwrap();
        let older: SessionInfo = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(older.created, None);
        value["created"] = "2026-10-20T12:00:00Z".into();
        let current: SessionInfo = serde_json::from_value(value).unwrap();
        assert_eq!(
            current.created.unwrap().to_rfc3339(),
            "2026-10-20T12:00:00+00:00"
        );
    }

    #[test]
    fn listing_again_reuses_an_unchanged_answer() {
        let body = r#"[{"id":"a","cwd":"/","status":"idle","created":"2026-01-02T03:04:05Z","updated":"2026-01-02T03:04:05Z"}]"#;
        let ok = |tag: &str| {
            format!(
                "HTTP/1.1 200 OK\r\n{tag}Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        let (endpoint, server) = serve(vec![
            ok("ETag: \"1\"\r\n"),
            "HTTP/1.1 304 Not Modified\r\nETag: \"1\"\r\n\r\n".into(),
            ok(""),
            ok(""),
        ]);
        let client = Client::new(endpoint, "viewer");
        let mut last = Listed::default();
        let first = client.list_again(&mut last).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(client.list_again(&mut last).unwrap(), first, "304 reuses");
        assert_eq!(client.list_again(&mut last).unwrap(), first, "untagged");
        assert_eq!(client.list_again(&mut last).unwrap(), first);
        let seen = server.join().unwrap();
        let tag = Some("\"1\"".to_string());
        assert_eq!(
            seen,
            [None, tag.clone(), tag, None],
            "an untagged answer drops the tag"
        );
    }

    #[test]
    fn delete_posts_explicit_workspace_and_force_without_claiming_control() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        client.delete_session("session-1", true, false).unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/session-1/delete HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"workspace": true, "force": false})
        );
    }

    #[test]
    fn archive_posts_explicit_keep_and_force_without_claiming_control() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut info, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(info.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /v1/info "));
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            let reply = r#"{"api":7,"capabilities":["session-archive"]}"#;
            write!(
                info,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            drop(reader);
            drop(info);
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        client.archive("session-1", true, false).unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/session-1/close HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"keep_workspace": true, "force": false})
        );
    }

    #[test]
    fn reviewed_archive_initial_request_never_keeps_or_forces_workspace() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut info, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(info.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /v1/info "));
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            let reply = r#"{"api":7,"capabilities":["archive-review"]}"#;
            write!(
                info,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            drop(reader);
            drop(info);
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        client
            .archive_review(
                "session-1",
                &ArchiveReview {
                    summary: "Retained context".into(),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/session-1/close HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"review": {"summary": "Retained context", "labels": [], "learning": false}, "keep_workspace": false, "force": false})
        );
    }

    #[test]
    fn archive_discard_requires_explicit_force() {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut info, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(info.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /v1/info "));
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            let reply = r#"{"api":7,"capabilities":["session-archive"]}"#;
            write!(
                info,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            drop(reader);
            drop(info);
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
        client.archive("session-1", false, true).unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/session-1/close HTTP/1.1\r\n"));
        assert!(
            head.to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"keep_workspace": false, "force": true})
        );
    }

    #[test]
    fn parses_tailnet_urls() {
        let c = Client::from_url("http://100.70.24.49:7448/", "x").unwrap();
        assert_eq!(c.endpoint(), &Endpoint::Tcp("100.70.24.49:7448".into()));
        assert!(Client::from_url("https://host:1", "x").is_err());
        assert!(Client::from_url("http://host:1/v1", "x").is_err());
    }

    /// An upload sends the image as it is, with its type, reports its
    /// progress, and reads the server's description.
    #[test]
    fn uploads_report_progress_and_decode_the_reply() {
        use std::io::{BufRead, BufReader, Write};
        let dir = std::env::temp_dir().join(format!("ev-up-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let socket = dir.join("s");
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            let mut body = vec![0; 200_000];
            reader.read_exact(&mut body).unwrap();
            let reply =
                r#"{"ref":"ab","name":"","mime":"image/png","size":200000,"width":4,"height":3}"#;
            write!(
                &conn,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            (head, body)
        });
        let client = Client::new(Endpoint::Socket(socket), "v");
        let image = vec![7u8; 200_000];
        let mut reports = Vec::new();
        let got = client
            .upload("s1", "image/png", &image, &mut |n| reports.push(n))
            .unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /v1/sessions/s1/blobs HTTP/1.1"));
        assert!(head.contains("Content-Type: image/png\r\n"));
        assert_eq!(body, image);
        assert_eq!(reports.last(), Some(&200_000));
        assert!(reports.len() > 1);
        assert_eq!(
            (got.reference.as_str(), got.width, got.height),
            ("ab", 4, 3)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn input_names_attachments_by_ref() {
        let mut input = Input {
            id: "i".into(),
            text: "t".into(),
            mode: "steer".into(),
            ..Input::default()
        };
        assert!(
            !String::from_utf8(encode(&input).unwrap())
                .unwrap()
                .contains("attachments")
        );
        input.attachments.push(ev_protocol::Attachment {
            reference: "ab".into(),
            name: "Screenshot 1".into(),
            ..Default::default()
        });
        let json = String::from_utf8(encode(&input).unwrap()).unwrap();
        assert!(
            json.contains(r#""attachments":[{"ref":"ab","name":"Screenshot 1""#),
            "{json}"
        );
    }

    #[test]
    fn input_ids_are_32_hex() {
        let (a, b) = (new_input_id(), new_input_id());
        assert_eq!(a.len(), 32);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(a, b);
    }

    #[test]
    fn create_preserves_provider() {
        let request = Create {
            id: "a".into(),
            cwd: "/w".into(),
            provider: "ai-model-router".into(),
            model: "picked".into(),
            ..Create::default()
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["provider"], "ai-model-router");
        assert_eq!(json["model"], "picked");
    }

    #[test]
    fn create_leaves_out_empty_settings() {
        let request = Create {
            id: "a".into(),
            cwd: "/w".into(),
            effort: "high".into(),
            ..Create::default()
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"id":"a","cwd":"/w","effort":"high"}"#
        );
    }

    #[test]
    fn a_person_s_title_wins_over_the_label() {
        let listed = |meta: &str| -> SessionInfo {
            serde_json::from_str(&format!(
                r#"{{"id":"a","cwd":"/w","title":"fix it\nnow","status":"idle",
                "updated":"2026-10-19T10:00:00Z",
                "label":{{"title":"Auto","description":"For tabs.","summary":"s","state":"done"}}
                {meta}}}"#
            ))
            .unwrap()
        };
        let named = listed(
            r#","meta":{"title":{"text":"Mine","client":"v","time":"2026-10-19T10:00:00Z"}}"#,
        );
        assert_eq!(named.display_title(), "Mine");
        let labelled = listed("");
        assert_eq!(labelled.display_title(), "Auto");
        assert_eq!(labelled.label.as_ref().unwrap().description, "For tabs.");
        let plain = SessionInfo {
            label: None,
            ..labelled
        };
        assert_eq!(plain.display_title(), "fix it");
        // a cleared field is sent empty; a kept one is left out.
        let change = MetaChange {
            title: Some(String::new()),
            ..MetaChange::default()
        };
        assert_eq!(serde_json::to_string(&change).unwrap(), r#"{"title":""}"#);
    }

    #[test]
    fn decodes_archive_lifecycle_and_legacy_absence() {
        for archive in [
            serde_json::Value::Null,
            serde_json::json!({"keep_workspace": false, "complete": false}),
            serde_json::json!({"keep_workspace": false, "complete": true}),
            serde_json::json!({"keep_workspace": true, "complete": true}),
        ] {
            let mut raw = serde_json::json!({
                "id": "a", "cwd": "/w", "status": "closed",
                "updated": "2026-10-19T10:00:00Z"
            });
            if !archive.is_null() {
                raw["archive"] = archive.clone();
            }
            let session: SessionInfo = serde_json::from_value(raw).unwrap();
            assert_eq!(session.archive, serde_json::from_value(archive).unwrap());
        }
    }

    #[test]
    fn decodes_archive_with_missing_fields() {
        for (archive, keep_workspace, complete) in [
            (serde_json::json!({"complete": true}), false, true),
            (serde_json::json!({"keep_workspace": true}), true, false),
        ] {
            let session: SessionInfo = serde_json::from_value(serde_json::json!({
                "id": "a", "cwd": "/w", "status": "closed",
                "updated": "2026-10-19T10:00:00Z",
                "archive": archive
            }))
            .unwrap();
            assert_eq!(
                session.archive,
                Some(Archive {
                    keep_workspace,
                    complete
                })
            );
        }
    }

    #[test]
    fn decodes_refusals() {
        let err = refusal(409, br#"{"error":"attach again","code":"cursor"}"#);
        assert_eq!(err.code(), Some("cursor"));
        assert_eq!(
            refusal(502, b"bad gateway\n").to_string(),
            "bad gateway (502)"
        );
    }

    #[test]
    fn decodes_plan_steps_in_listings() {
        let info: SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "a", "cwd": "/w", "status": "idle", "updated": "2026-10-18T10:00:00Z",
            "plan": {"title": "Ship", "done": 1, "total": 3, "current": "test",
                "steps": [
                    {"text": "build", "status": "done"},
                    {"text": "test", "status": "in_progress"},
                    {"text": "tag 世界", "status": "pending"}
                ]}
        }))
        .unwrap();
        let plan = info.plan.unwrap();
        assert_eq!(
            (
                plan.title.as_str(),
                plan.done,
                plan.total,
                plan.current.as_str()
            ),
            ("Ship", 1, 3, "test")
        );
        assert_eq!(
            plan.steps,
            vec![
                ev_protocol::Step {
                    text: "build".into(),
                    status: "done".into()
                },
                ev_protocol::Step {
                    text: "test".into(),
                    status: "in_progress".into()
                },
                ev_protocol::Step {
                    text: "tag 世界".into(),
                    status: "pending".into()
                },
            ]
        );
    }

    #[test]
    fn decodes_legacy_plan_summary_in_listings() {
        let info: SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "a", "cwd": "/w", "status": "idle", "updated": "2026-10-18T10:00:00Z",
            "plan": {"title": "Ship", "done": 1, "total": 3, "current": "test"}
        }))
        .unwrap();
        let plan = info.plan.unwrap();
        assert_eq!(plan.steps, []);
        assert_eq!(
            (
                plan.title.as_str(),
                plan.done,
                plan.total,
                plan.current.as_str()
            ),
            ("Ship", 1, 3, "test")
        );
        let empty: SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "a", "cwd": "/w", "status": "idle", "updated": "2026-10-18T10:00:00Z"
        }))
        .unwrap();
        assert!(empty.plan.is_none());
    }

    #[test]
    fn decodes_what_waits_in_listings() {
        let raw = r#"[{"id":"a","cwd":"/w","status":"approval","updated":"2026-10-18T10:00:00Z","model":"m","started":"2026-10-18T09:58:00Z","activity":"running shell","approval":{"id":"p","call_id":"c","tool":"shell","effect":"run make in /w","hint":"make"},"ended":{"time":"2026-10-18T09:00:00Z","status":"failed","error":"boom"}},{"id":"b","cwd":"/w","status":"question","updated":"2026-10-18T10:00:00Z","question":{"id":"q","call_id":"c","questions":[{"question":"Which?","options":[{"title":"x"}]}]}},{"id":"c","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}]"#;
        let infos: Vec<SessionInfo> = serde_json::from_str(raw).unwrap();
        let approval = infos[0].approval.as_ref().unwrap();
        assert_eq!(
            (approval.id.as_str(), approval.hint.as_str()),
            ("p", "make")
        );
        assert!(infos[0].failed() && infos[0].started.is_some());
        let question = infos[1].question.as_ref().unwrap();
        assert_eq!(question.questions[0].options[0].title, "x");
        assert!(infos[2].approval.is_none() && infos[2].ended.is_none() && !infos[2].failed());
    }

    #[test]
    fn decodes_activity() {
        let raw = r#"{"now":"2026-01-02T04:00:00Z","since":"2026-01-02T03:00:00Z","sessions":[{"id":"a","cwd":"/w","title":"t","status":"running","updated":"2026-01-02T03:59:00Z","parent":{"session":"p","call":"c"},"spans":[{"kind":"turn","start":"2026-01-02T03:10:00Z","end":"2026-01-02T03:20:00Z"},{"kind":"tool","start":"2026-01-02T03:50:00Z","name":"shell"}]}]}"#;
        let activity: Activity = serde_json::from_str(raw).unwrap();
        let s = &activity.sessions[0];
        assert_eq!(s.info.status, "running");
        assert_eq!(
            s.info.parent.as_ref().map(|p| p.session.as_str()),
            Some("p")
        );
        assert!(s.spans[0].end.is_some());
        assert_eq!((s.spans[1].end, s.spans[1].name.as_str()), (None, "shell"));
    }

    #[test]
    fn decodes_machine_reports() {
        let raw = r#"{"time":"2026-10-18T10:00:00Z","sessions":[{"id":"a","cwd":"/w","status":"idle","shells":[{"id":"sh1","command":"sleep 600","pid":42,"running":true,"started":"2026-10-18T09:59:00Z","processes":1,"cpu_ms":12,"rss":1048576}]}],"projects":[{"dir":"/w","sessions":2,"git":{"branch":"main","dirty":3}},{"dir":"/gone","sessions":1,"error":"not a git repository"}]}"#;
        let report: MachineReport = serde_json::from_str(raw).unwrap();
        let shells = report.sessions.unwrap()[0].shells.clone().unwrap();
        assert_eq!((shells[0].pid, shells[0].rss), (42, 1 << 20));
        let projects = report.projects.unwrap();
        assert_eq!(projects[0].git.as_ref().map(|g| g.dirty), Some(3));
        assert!(projects[1].git.is_none());
        let empty: MachineReport = serde_json::from_str(r#"{"sessions":null}"#).unwrap();
        assert!(empty.sessions.is_none());
    }

    #[test]
    fn decodes_machines_with_self() {
        let raw = r#"[{"name":"air","online":true,"self":true},{"name":"xps","url":"http://1.2.3.4:7448","host":{"cpus":16},"build":"v1-2-g3"}]"#;
        let machines: Vec<Machine> = serde_json::from_str(raw).unwrap();
        assert!(machines[0].this);
        assert_eq!(
            (machines[0].build.as_str(), machines[1].build.as_str()),
            ("", "v1-2-g3")
        );
        assert_eq!(machines[1].host.as_ref().map(|h| h.cpus), Some(16));
    }

    #[test]
    fn decodes_host_health() {
        let raw = r#"{"os":"linux","cpus":2,"load1":0.5,"mem_total":2048,"mem_available":512,"uptime":90,"sessions":{"running":1,"approval":0,"idle":3},"shells":2}"#;
        let host: Host = serde_json::from_str(raw).unwrap();
        assert_eq!(
            (host.mem_total, host.mem_available, host.uptime),
            (2048, 512, 90)
        );
        assert_eq!(host.sessions.running + host.sessions.idle, 4);
        let old: Host = serde_json::from_str(r#"{"os":"darwin","cpus":8}"#).unwrap();
        assert_eq!((old.mem_available, old.uptime), (0, 0));
        assert!(old.checkouts.is_none());
        let raw =
            r#"{"cpus":1,"checkouts":[{"dir":"/w/ev","repo":"github.com/c/ev"},{"dir":"/w/x"}]}"#;
        let new: Host = serde_json::from_str(raw).unwrap();
        let checkouts = new.checkouts.unwrap();
        assert_eq!(checkouts[0].repo, "github.com/c/ev");
        assert_eq!(checkouts[1].repo, "");
        let null: Host = serde_json::from_str(r#"{"checkouts":null}"#).unwrap();
        assert!(null.checkouts.is_none());
    }
}
