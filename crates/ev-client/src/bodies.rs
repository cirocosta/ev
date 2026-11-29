//! The JSON bodies exchanged with the server: answers and request bodies.

use ev_protocol::machine::Disk;
use ev_protocol::{Meta, Parent, Question, Time};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{Verdict, provider_settings};

/// `GET /v1/info`.
/// Only `api`, `build`, and `name` are populated for a server on another API version.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Info {
    /// Absolute directory containing the server's session journals.
    #[serde(default)]
    pub sessions_directory: String,
    #[serde(default, deserialize_with = "present_owner_domain")]
    pub owner_domain: Option<ev_protocol::OwnerDomain>,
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

impl Info {
    /// Read the server identity before interpreting version-specific fields.
    pub(crate) fn decode(path: &str, body: &[u8]) -> Result<Self, crate::Error> {
        #[derive(Deserialize)]
        struct Identity {
            api: u32,
            #[serde(default)]
            build: String,
            #[serde(default)]
            name: String,
        }

        let Identity { api, build, name } = crate::decode(path, body)?;
        if api == ev_protocol::API {
            crate::decode(path, body)
        } else {
            Ok(Self {
                api,
                build,
                name,
                ..Self::default()
            })
        }
    }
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

/// `PUT /v1/sessions/ID/archive`: the default removes an ev-managed owner
/// workspace without a review.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Close {
    /// Retain the managed workspace.
    pub keep_workspace: bool,
    /// One-request consent to discard; callers must never persist it.
    pub force: bool,
    /// Context approved before the managed workspace is removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<ArchiveReview>,
}

/// The immutable, approved context retained after workspace cleanup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArchiveReview {
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<Time>,
}

impl ArchiveReview {
    pub fn validate(&self) -> Result<(), &'static str> {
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
    /// The effective organizational association, including durable moves.
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_revision: u64,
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
    /// Why this row stands in for a journal that cannot be read, which the
    /// server keeps rather than delete.
    #[serde(default)]
    pub damaged: String,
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
    /// The provider, model and effort configured for the next turn.
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    /// The permission mode, fixed when the session started; empty from
    /// older servers.
    #[serde(default)]
    pub permissions: String,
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
    /// The session's last recorded goal state, if any.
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

/// A session's latest plan: its title and ordered steps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PlanProgress {
    pub title: String,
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
    /// The model used for an empty selection; absent on older servers.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Connection-specific choices; absent on older servers.
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
    /// Model-specific choices; absent on older servers.
    #[serde(default)]
    pub model_efforts: BTreeMap<String, Vec<String>>,
}

impl Models {
    pub fn efforts_of(&self, provider: &str) -> &[String] {
        self.provider(provider)
            .and_then(|p| p.efforts.as_deref())
            .unwrap_or(&self.efforts)
    }

    pub fn efforts_for(&self, provider: &str, model: &str) -> &[String] {
        self.provider(provider)
            .and_then(|p| {
                let model = if model.is_empty() {
                    p.default_model
                        .as_deref()
                        .or_else(|| p.models.first().map(String::as_str))
                        .unwrap_or_default()
                } else {
                    model
                };
                p.model_efforts
                    .get(model)
                    .map(Vec::as_slice)
                    .or(p.efforts.as_deref())
            })
            .unwrap_or(&self.efforts)
    }

    fn provider(&self, provider: &str) -> Option<&Provider> {
        let provider = if provider.is_empty() {
            "codex"
        } else {
            provider
        };
        self.providers.iter().find(|p| p.name == provider)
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

pub use ev_protocol::Label;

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

/// `GET /v1/server/machine`: what runs under ev on a server's machine.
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

// absence is legacy compatibility; a present null is not an identity.
fn present_owner_domain<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ev_protocol::OwnerDomain>, D::Error> {
    ev_protocol::OwnerDomain::deserialize(deserializer).map(Some)
}
