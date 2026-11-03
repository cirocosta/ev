//! A blocking client of an ev server: the local socket, or a tailnet
//! machine over TCP. It reads sessions, and, only when asked, takes
//! control of one to send input, interrupt a turn, decide an approval, or
//! answer a question.
//!
//! Calls block, so the viewer runs them on threads of their own.

mod work_projects;
pub use work_projects::WorkProject;
mod children;
mod discovery;
pub use discovery::{Server, default_socket, discover, discover_fresh, machine_client};
mod ids;
pub use ids::{new_client_id, new_input_id};
#[cfg(test)]
mod general_tests;

mod file;
pub use file::WorkspaceFiles;
mod follow;
mod http;
mod management;
mod memory;
mod notify;
mod peers;
mod prepared;
mod volumes;
pub use ev_protocol::machine::Disk;
pub use ev_protocol::{ComputePool, VolumeInfo, VolumeInput};
pub use volumes::{PodRequest, VolumeSessionCreate};
pub mod provider_metrics;
pub mod provider_settings;
pub use provider_metrics::{ProviderMetricPoint, ProviderMetricRow, ProviderMetrics};
mod raw_follow;
mod wire;
pub use raw_follow::ConnectionStatus;
pub use wire::{
    Activity, Archive, ArchiveReview, Checkout, Close, Counts, Create, Ended, Git, Host, Info,
    LABEL_BLOCKED, Label, Machine, MachineReport, Milestone, Models, PendingApproval, PlanProgress,
    Project, Provider, SESSION_APPROVAL, SESSION_CLOSED, SESSION_IDLE, SESSION_QUESTION,
    SESSION_RUNNING, SessionActivity, SessionInfo, SessionShells, Shell, SideAnswer, Span,
};
pub mod remotes;
mod ssh;
mod voice;
pub use ssh::{SSHAlias, SSHAliases, SSHOperation, SSHRequest};

use std::fmt;
use std::io::{BufRead, Read};
use std::time::Duration;

use ev_protocol::{Answer, Change, Decision, Input, MetaChange};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use follow::{Signal, read_events, read_events_pipelined};
pub use http::Endpoint;
pub use memory::{FactChange, FactDraft, MemoryList, Proposal, Tidy};
pub use notify::{
    Act, Action, Notification, NotifySignal, Target, Verdict, VerdictEvidence, VerdictUsage,
};
pub use voice::*;

const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How long closing may take: a pod session copies its workspace back first.
const CLOSE: Duration = Duration::from_hours(1);
// a refresh waits for a model call, maybe behind a scheduled one; the
// server gives up after 3 minutes and says so.
const LABEL_TIMEOUT: Duration = Duration::from_secs(200);
/// A side question's answer: the server gives up after 90 seconds.
const SIDE_TIMEOUT: Duration = Duration::from_secs(120);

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
    sessions: std::sync::Arc<Vec<SessionInfo>>,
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
        let path = format!("/v1/sessions/{session}/inputs");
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
        self.delete(&format!("/v1/sessions/{session}/inputs/{}", escape(input)))
    }

    /// Switches the model or the effort from the next turn on.
    pub fn configure(&self, session: &str, change: &Change) -> Result<(), Error> {
        self.exchange("PATCH", &format!("/v1/sessions/{session}/settings"), change)
            .map(drop)
    }

    /// Changes organizational grouping with session-controller admission.
    /// Retain this exact request on an uncertain response; do not generate another id.
    pub fn associate_project(
        &self,
        session: &str,
        request: &ev_protocol::ProjectAssociation,
    ) -> Result<ev_protocol::ProjectAssociationAck, Error> {
        let path = format!("/v1/sessions/{}/project", escape(session));
        decode(&path, &self.exchange("PUT", &path, request)?)
    }

    /// Sets a session's title or description, which needs no control:
    /// `None` keeps a field and an empty one clears it.
    pub fn set_meta(&self, session: &str, change: &MetaChange) -> Result<(), Error> {
        self.exchange("PATCH", &format!("/v1/sessions/{session}/meta"), change)
            .map(drop)
    }

    /// Returns a custom title to auto only if no newer edit replaced it.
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
        self.exchange(
            "PATCH",
            &format!("/v1/sessions/{}/meta", escape(session)),
            &reset,
        )
        .map(drop)
    }

    /// Asks a side question from the session's recorded context: the server
    /// answers without steering the session or writing its log.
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
        decode(&path, &answer(response, &path)?)
    }

    /// Regenerates the AI title and summary without changing personal
    /// metadata.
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
        decode(&path, &answer(response, &path)?)
    }

    /// The models and efforts a session may switch to.
    pub fn models(&self) -> Result<Models, Error> {
        self.get_json("/v1/models")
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
        if request.general && !request.cwd.is_empty() {
            return Err(Error::Invalid(
                "a General session cannot specify a directory".into(),
            ));
        }
        let info: SessionInfo = self.send(SESSIONS, request)?;
        // the server validates immutable creation intent; the summary may report
        // a later organizational move when retrying that exact creation request.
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

    /// Permanently removes archived history.
    pub fn delete_session(&self, session: &str) -> Result<(), Error> {
        self.delete(&format!("/v1/sessions/{session}"))
    }

    /// Ends and archives a session: its turn stops, it takes no more
    /// input, and `close` says what happens to an ev-managed owner
    /// workspace.
    pub fn close(&self, session: &str, close: &Close) -> Result<(), Error> {
        if let Some(review) = &close.review {
            review.validate().map_err(|e| Error::Invalid(e.into()))?;
        }
        self.post_bytes_waiting(
            &format!("/v1/sessions/{session}/close"),
            &encode(close)?,
            CLOSE,
        )
        .map(drop)
    }

    /// Confirms teardown already committed by archive, preserving its decisions.
    /// This cannot archive an open session, change retention, or approve a review.
    pub fn confirm_archive_cleanup(&self, session: &str) -> Result<(), Error> {
        self.delete(&format!(
            "/v1/sessions/{}/archive/workspace",
            escape(session)
        ))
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
        let path = format!(
            "/v1/sessions/{session}/approvals/{}",
            escape(&decision.approval)
        );
        self.exchange("PUT", &path, &Approved::from(decision))
            .map(drop)
    }

    /// Sets, edits, pauses, resumes, or clears the session's goal. A set
    /// with an id the caller chose once is safe to send again; without one,
    /// the server picks it.
    pub fn goal(&self, session: &str, change: &ev_protocol::GoalChange) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Set<'a> {
            #[serde(skip_serializing_if = "str::is_empty")]
            id: &'a str,
            objective: &'a str,
            #[serde(skip_serializing_if = "is_zero")]
            budget: u32,
        }
        #[derive(Serialize)]
        struct Edit<'a> {
            #[serde(skip_serializing_if = "str::is_empty")]
            objective: &'a str,
            #[serde(skip_serializing_if = "is_zero")]
            budget: u32,
        }
        let path = format!("/v1/sessions/{session}/goal");
        let (objective, budget) = (change.objective.as_str(), change.budget);
        match change.action.as_str() {
            "set" => {
                let set = Set {
                    id: &change.id,
                    objective,
                    budget,
                };
                self.exchange("PUT", &path, &set).map(drop)
            }
            "edit" => self
                .exchange("PATCH", &path, &Edit { objective, budget })
                .map(drop),
            action @ ("pause" | "resume") => self
                .exchange(
                    "PATCH",
                    &path,
                    &serde_json::json!({"paused": action == "pause"}),
                )
                .map(drop),
            "clear" => self.delete(&path),
            action => Err(Error::Invalid(format!("unknown goal action {action:?}"))),
        }
    }

    /// Changes planning mode without sending input or creating the document.
    pub fn set_planning(&self, session: &str, enabled: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body {
            enabled: bool,
        }
        self.exchange(
            "PUT",
            &format!("/v1/sessions/{session}/planning"),
            &Body { enabled },
        )
        .map(drop)
    }

    /// Answers a question, if it still waits.
    pub fn answer(&self, session: &str, answer: &Answer) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            answers: &'a [ev_protocol::Reply],
            #[serde(skip_serializing_if = "str::is_empty")]
            reason: &'a str,
        }
        let path = format!(
            "/v1/sessions/{session}/questions/{}",
            escape(&answer.question)
        );
        let body = Body {
            answers: &answer.answers,
            reason: &answer.reason,
        };
        self.exchange("PUT", &path, &body).map(drop)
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
        self.info_with_timeout(HEAD_TIMEOUT)
    }

    /// A bounded readiness probe; connection setup retains its own transport limit.
    pub fn info_with_timeout(&self, timeout: Duration) -> Result<Info, Error> {
        self.get_json_with_timeout("/v1/info", timeout)
    }

    pub fn list(&self) -> Result<Vec<SessionInfo>, Error> {
        // go encodes an empty list as null.
        let list: Option<Vec<SessionInfo>> = self.get_json(SESSIONS)?;
        Ok(list.unwrap_or_default())
    }

    /// Lists the sessions like `list`, keeping the answer in `last`, and
    /// answers `last` again when the server says nothing changed since:
    /// the same allocation, so a reader can tell it apart by its address.
    /// A server without an `ETag` answers in full every time.
    pub fn list_again(&self, last: &mut Listed) -> Result<std::sync::Arc<Vec<SessionInfo>>, Error> {
        let tag = last.tag.as_deref();
        let response = http::get_unless(&self.endpoint, SESSIONS, &self.id, tag, HEAD_TIMEOUT)?;
        if response.status == 304 && tag.is_some() {
            return Ok(last.sessions.clone());
        }
        let tag = response.etag.clone();
        let decoded: Option<Vec<SessionInfo>> = decode(SESSIONS, &answer(response, SESSIONS)?)?;
        let sessions = std::sync::Arc::new(decoded.unwrap_or_default());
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
    /// RFC 3339 time.
    pub fn activity(&self, since: &str) -> Result<Activity, Error> {
        self.get_json(&format!("/v1/activity?since={since}"))
    }

    /// What runs on the server's machine.
    pub fn machine(&self) -> Result<MachineReport, Error> {
        self.get_json("/v1/server/machine")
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

    /// Sends `body` as JSON with `method` and answers the response body.
    pub(crate) fn exchange(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Vec<u8>, Error> {
        let bytes = encode(body)?;
        let response = http::request(
            &self.endpoint,
            method,
            path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                source: http::Source::Bytes(&bytes),
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        answer(response, path)
    }

    /// Sends a DELETE with no body.
    pub(crate) fn delete(&self, path: &str) -> Result<(), Error> {
        let response = http::request(
            &self.endpoint,
            "DELETE",
            path,
            &self.id,
            None,
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        answer(response, path).map(drop)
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

/// A decision on an approval the route names: whether, and why.
#[derive(Serialize)]
pub(crate) struct Approved<'a> {
    approved: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    reason: &'a str,
}
impl<'a> From<&'a Decision> for Approved<'a> {
    fn from(decision: &'a Decision) -> Self {
        Self {
            approved: decision.approved,
            reason: &decision.reason,
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes references to skip predicates.
fn is_zero(value: &u32) -> bool {
    *value == 0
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

#[cfg(test)]
mod tests;
