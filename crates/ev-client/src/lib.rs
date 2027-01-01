//! A blocking client of an ev server: the local socket, or a tailnet
//! machine over TCP. It reads sessions, and, only when asked, takes
//! control of one to send input, interrupt a turn, or
//! answer a question.
//!
//! Calls block, so the viewer runs them on threads of their own.

mod children;
mod discovery;
pub use discovery::{Server, default_socket, discover, discover_fresh, machine_client};
mod ids;
mod inputs;
pub use ids::{new_client_id, new_input_id};

mod file;
pub use file::{WorkingFile, WorkspaceFiles};
mod follow;
mod http;
mod management;
mod notify;
mod peers;
mod prepared;
mod schedules;
pub use schedules::{
    ScheduleBudget, ScheduleControl, ScheduleCreate, ScheduleCursor, ScheduleOccurrence,
    SchedulePage, SchedulePutOff, ScheduleReceipt, ScheduleRevision, ScheduleStatus,
};
mod volumes;
pub use ev_protocol::CreateSession as Create;
pub use ev_protocol::machine::Disk;
pub use ev_protocol::{SESSION_INPUTS_CAPABILITY, VolumeInfo, VolumeInput};
pub use volumes::VolumeSessionCreate;
pub mod pairing;
pub mod provider_metrics;
pub mod provider_settings;
pub use provider_metrics::{ProviderMetricPoint, ProviderMetricRow, ProviderMetrics};
mod assistants;
mod batch_follow;
mod bodies;
pub use assistants::{AssistantCatalogEntry, new_assistant_id};
mod limits;
mod raw_follow;
#[cfg(test)]
mod scripted;
mod sessions;
mod shared;
pub use batch_follow::{FollowCursor, decode_chunk};
pub use bodies::{
    Activity, Archive, ArchiveReview, Checkout, Close, Counts, Ended, Git, Host, Info,
    LABEL_BLOCKED, Label, Machine, MachineReport, Models, PlanProgress, Project, Provider,
    SESSION_CLOSED, SESSION_IDLE, SESSION_QUESTION, SESSION_RUNNING, SessionActivity, SessionInfo,
    SessionShells, Shell, Span,
};
pub use ev_protocol::command::SubmitOptions;
pub use inputs::SubmitError;
pub use limits::raise_open_files;
pub use raw_follow::ConnectionStatus;
pub use sessions::{SessionListing, SessionPage, SessionPageRequest};
pub use shared::Transport;
pub mod remotes;
mod ssh;
mod stop;
pub use stop::Stop;
mod terminal;
pub use terminal::{TerminalConnection, TerminalInput};
pub mod room;
mod voice;
mod websocket;
pub use ssh::{SSHAlias, SSHAliases, SSHOperation, SSHRequest};

use std::fmt;
use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::Duration;

use ev_protocol::command::{self, Command};
use ev_protocol::{Answer, Change, Input};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use follow::{Signal, read_events};
pub use http::{Conn, Endpoint, get_on};
pub use notify::{Act, Action, Notification, NotifySignal, Target, Verdict};
pub use voice::*;

const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How long closing may take: a pod session copies its workspace back first.
const CLOSE: Duration = Duration::from_hours(1);
// a refresh waits for a model call, maybe behind a scheduled one; the
// server gives up after 3 minutes and says so.
const LABEL_TIMEOUT: Duration = Duration::from_secs(200);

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
    /// The server refused the request with an error, code and optional reason.
    Refused {
        status: u16,
        code: String,
        text: String,
        reason: Option<String>,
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
    /// Whether the request may not have reached the server, or met a status a
    /// proxy answers with during a cut, so the same request may be sent again.
    pub fn transient(&self) -> bool {
        match self {
            Self::Io(_) => true,
            Self::Refused { status, .. } => follow::transient(*status),
            _ => false,
        }
    }

    /// Whether a failed write may have reached its owner and taken effect.
    /// A proxy can supply a code on a transient or server-error response.
    pub fn write_may_have_succeeded(&self) -> bool {
        match self {
            Self::Io(_) | Self::Decode(_) => true,
            Self::Refused { status, code, .. } => {
                follow::transient(*status) || *status >= 500 || code.is_empty()
            }
            Self::Invalid(_) => false,
        }
    }

    /// The refusal code only when a write is known not to have taken effect.
    pub fn write_refusal_code(&self) -> Option<&str> {
        match self {
            Self::Refused {
                status: 400..=499,
                code,
                ..
            } if !self.write_may_have_succeeded() => Some(code),
            _ => None,
        }
    }

    /// The machine-readable code of a refusal, such as `not_found`.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Refused { code, .. } => Some(code),
            _ => None,
        }
    }
    /// The optional machine-readable reason for a refusal.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Error::Refused { reason, .. } => reason.as_deref(),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
    code: String,
    reason: Option<serde_json::Value>,
}

/// A connection to one server on behalf of one client id.
#[derive(Debug, Clone)]
pub struct Client {
    endpoint: Endpoint,
    id: String,
}

const SESSIONS: &str = "/v1/sessions";
const ASSISTANT: &str = "/v1/assistant";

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

    /// Asks the connected server's trusted Unix socket for its phone address.
    pub fn local_pairing(&self) -> Result<Option<pairing::Target>, Error> {
        self.require_pairing_socket()?;
        self.get_json("/v1/pairing")
    }

    /// Asks for the TCP credential for a separately validated address override.
    /// Falls back to the tokenless tailnet target when there is no TCP bind.
    pub fn local_pairing_for_override(&self) -> Result<Option<pairing::Target>, Error> {
        self.require_pairing_socket()?;
        self.get_json("/v1/pairing?override=true")
    }

    fn require_pairing_socket(&self) -> Result<(), Error> {
        if matches!(self.endpoint, Endpoint::Socket(_)) {
            Ok(())
        } else {
            Err(Error::Invalid(
                "phone pairing requires the local socket".into(),
            ))
        }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The id this client sends as `X-Ev-Client`, which `control` frames
    /// name when it controls a session.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Takes control of a session from whoever has it. Claiming again is
    /// harmless, so a cut request is sent again.
    pub fn claim(&self, session: &str) -> Result<(), Error> {
        let claim = Command::Claim(command::Claim::default());
        self.post_again(&commands(session), &encode(&claim)?)
    }

    /// Sends a frozen input and preserves uncertainty across attempts. An
    /// unfenced input or takeover is not resent after an ambiguous failure.
    pub fn submit<'a>(
        &self,
        session: &str,
        input: &Input,
        options: impl Into<SubmitOptions<'a>>,
    ) -> Result<command::Accepted, SubmitError> {
        let options = options.into();
        let command = inputs::submit(input, options)?;
        let body = encode(&command).map_err(SubmitError::rejected)?;
        let path = commands(session);
        let mut retry = inputs::Retry::new(options.is_guarded() && !options.take_control);
        loop {
            match self
                .post_bytes(&path, &body)
                .and_then(|body| inputs::accepted(&body, &command))
            {
                Ok(answer) => return Ok(answer),
                Err(error) => {
                    if let Some(delay) = retry.failure(error)? {
                        std::thread::sleep(delay);
                    }
                }
            }
        }
    }

    /// Reads the journal-derived status of an input on its owner.
    pub fn input_status(&self, session: &str, input: &str) -> Result<command::InputStatus, Error> {
        let path = inputs::path(session, input)?;
        let response = self.get_json(&path)?;
        inputs::status(response, input)
    }

    /// Sends `command` to `session` with the default deadline, once, and
    /// answers its acceptance. A command the methods here do not wrap,
    /// such as a `goal.*` one, goes through this.
    pub fn command(&self, session: &str, command: &Command) -> Result<command::Accepted, Error> {
        let path = commands(session);
        inputs::accepted(&self.exchange("POST", &path, command)?, command)
    }

    /// Sends `command` like [`Self::command`], for a caller that needs
    /// only to know it was accepted.
    fn accepted(&self, session: &str, command: &Command) -> Result<(), Error> {
        self.exchange("POST", &commands(session), command).map(drop)
    }

    /// POSTs a request that is safe to repeat, again after a transport error
    /// or a status a proxy answers with during a cut. Three attempts keep it
    /// bounded: callers hold a request worker or a one-shot submit meanwhile.
    fn post_again(&self, path: &str, body: &[u8]) -> Result<(), Error> {
        let mut tries = 0;
        loop {
            match self.post_bytes(path, body) {
                Err(Error::Io(_)) if tries < 2 => tries += 1,
                Err(Error::Refused { status, .. }) if tries < 2 && follow::transient(status) => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(200 * tries));
                }
                result => return result.map(drop),
            }
        }
    }

    /// Returns the bounded list of outstanding question cards on this owner.
    pub fn questions(
        &self,
        session: &str,
    ) -> Result<Vec<ev_protocol::async_question::Detail>, Error> {
        check_question_id(session)?;
        self.get_json(&format!("/v1/sessions/{session}/questions"))
    }

    pub fn question(
        &self,
        session: &str,
        question: &str,
    ) -> Result<ev_protocol::async_question::Detail, Error> {
        check_question_id(session)?;
        check_question_id(question)?;
        self.get_json(&format!("/v1/sessions/{session}/questions/{question}"))
    }

    /// Send once. After uncertain delivery retry this same request on the same owner.
    pub fn question_operation(
        &self,
        request: &ev_protocol::async_question::Request,
    ) -> Result<ev_protocol::async_question::Receipt, Error> {
        let session = &request.target.session;
        let question = &request.target.question;
        check_question_id(session)?;
        check_question_id(question)?;
        let action = request.action.name();
        let path = format!("/v1/sessions/{session}/questions/{question}/{action}");
        decode(&path, &self.exchange("POST", &path, request)?)
    }

    /// Removes accepted input that has not yet been delivered. Already
    /// delivered or discarded input succeeds without changing the session.
    pub fn discard(&self, session: &str, input: &str) -> Result<(), Error> {
        let discard = command::Discard {
            input: input.to_owned(),
        };
        self.accepted(session, &Command::Discard(discard))
    }

    /// Switches the model or the effort from the next turn on.
    pub fn configure(&self, session: &str, change: &Change) -> Result<(), Error> {
        let configure = command::Configure {
            expected_incarnation: None,
            provider: change.provider.clone(),
            model: change.model.clone(),
            effort: change.effort.clone(),
        };
        self.accepted(session, &Command::Configure(configure))
    }

    /// Sets a session's title or description: `None` keeps a field and an
    /// empty one clears it, unless a newer title than `expect` replaced it.
    pub fn set_meta(&self, session: &str, meta: &command::Meta) -> Result<(), Error> {
        self.accepted(session, &Command::Meta(meta.clone()))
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
        self.read_changes(session, "")
    }

    /// Net line counts for each file. Older servers may also return the hunks.
    pub fn changes_summary(&self, session: &str) -> Result<Vec<ev_protocol::FileChange>, Error> {
        self.read_changes(session, "?view=summary")
    }

    /// One recorded net patch. Relative paths use the attached session's cwd.
    /// An unrecorded path has no row.
    pub fn file_change(
        &self,
        session: &str,
        cwd: &str,
        path: &str,
    ) -> Result<Option<ev_protocol::FileChange>, Error> {
        let mut files = self.read_changes(session, &format!("/file?path={}", escape(path)))?;
        let expected = std::path::Path::new(cwd).join(path);
        match files.pop() {
            Some(file) if std::path::Path::new(&file.path) != expected || !files.is_empty() => Err(
                Error::Decode("unexpected file in single-file changes response".into()),
            ),
            file => Ok(file),
        }
    }

    fn read_changes(
        &self,
        session: &str,
        query: &str,
    ) -> Result<Vec<ev_protocol::FileChange>, Error> {
        #[derive(serde::Deserialize)]
        struct Changes {
            #[serde(default)]
            files: Vec<ev_protocol::FileChange>,
        }
        let changes: Changes = self.get_json(&format!("/v1/sessions/{session}/changes{query}"))?;
        Ok(changes.files)
    }

    /// Starts a session, or answers the one with the same id.
    pub fn create(&self, request: &Create) -> Result<SessionInfo, Error> {
        check_create(request)?;
        let info: SessionInfo = self.send(SESSIONS, request)?;
        check_created(request, &info)?;
        Ok(info)
    }

    /// The server's assistant: its one lasting conversation, which the
    /// server creates on first use.
    pub fn assistant(&self) -> Result<SessionInfo, Error> {
        let info: SessionInfo = decode(
            ASSISTANT,
            &self.exchange("PUT", ASSISTANT, &serde_json::json!({}))?,
        )?;
        check_assistant(&info)?;
        Ok(info)
    }

    /// Copies history through an exact persisted message without claiming control.
    pub fn fork(&self, source: &str, id: &str, seq: u64) -> Result<SessionInfo, Error> {
        self.fork_with(source, id, seq, None)
    }

    /// Copies history only from the selected source incarnation.
    pub fn fork_guarded(
        &self,
        source: &str,
        id: &str,
        seq: u64,
        expected: &str,
    ) -> Result<SessionInfo, Error> {
        if expected.trim().is_empty() {
            return Err(Error::Invalid("empty expected incarnation".into()));
        }
        self.fork_with(source, id, seq, Some(expected))
    }

    fn fork_with(
        &self,
        source: &str,
        id: &str,
        seq: u64,
        expected: Option<&str>,
    ) -> Result<SessionInfo, Error> {
        let info = self.send(
            &format!("/v1/sessions/{}/forks", escape(source)),
            &ev_protocol::ForkSession {
                id: id.into(),
                seq,
                expected_incarnation: expected.map(str::to_owned),
                labels: None,
            },
        )?;
        check_session_id(id, &info)?;
        Ok(info)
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
        let path = format!("/v1/sessions/{}/archive", escape(session));
        let bytes = encode(close)?;
        let body = http::Body {
            content_type: "application/json",
            source: http::Source::Bytes(&bytes),
            progress: &mut |_| {},
        };
        let wait = (CLOSE, CLOSE);
        let response = http::request(&self.endpoint, "PUT", &path, &self.id, Some(body), wait)?;
        answer(response, &path).map(drop)
    }

    /// Confirms teardown already committed by archive, preserving its decisions.
    /// This cannot archive an open session, change retention, or approve a review.
    pub fn confirm_archive_cleanup(&self, session: &str) -> Result<(), Error> {
        self.delete(&format!(
            "/v1/sessions/{}/archive/workspace",
            escape(session)
        ))
    }

    /// Finish an existing archive only for the selected session incarnation.
    /// Never fall back to an ID-only request on an older server.
    pub fn confirm_archive_cleanup_guarded(
        &self,
        session: &str,
        incarnation: &str,
    ) -> Result<(), Error> {
        let path = incarnation_path(session, incarnation, "archive/workspace")?;
        let response = http::request(
            &self.endpoint,
            "DELETE",
            &path,
            &self.id,
            None,
            (CLOSE, CLOSE),
        )?;
        answer(response, &path).map(drop)
    }

    /// Stops a turn, if it still runs.
    pub fn interrupt(&self, session: &str, turn: &str) -> Result<(), Error> {
        self.accepted(session, &interrupt(turn))
    }

    /// Stops the named turn only in the selected session incarnation.
    pub fn interrupt_guarded(
        &self,
        session: &str,
        turn: &str,
        incarnation: &str,
        take_control: bool,
    ) -> Result<(), Error> {
        let request = guarded_interrupt(turn, incarnation, take_control, None)?;
        self.accepted(session, &request)
    }

    /// Stops a turn only while the named input remains the latest delivered input.
    pub fn interrupt_input(
        &self,
        session: &str,
        turn: &str,
        incarnation: &str,
        input: &str,
    ) -> Result<(), Error> {
        let request = guarded_interrupt(turn, incarnation, false, Some(input))?;
        self.accepted(session, &request)
    }

    /// Changes planning mode without sending input or creating the document.
    pub fn set_planning(&self, session: &str, enabled: bool) -> Result<(), Error> {
        let planning = command::Planning {
            enabled,
            expected_incarnation: None,
        };
        self.accepted(session, &Command::Planning(planning))
    }

    /// Answers a question, if it still waits.
    pub fn answer(&self, session: &str, answer: &Answer) -> Result<(), Error> {
        let answer = command::AnswerCommand {
            guard: None,
            question: answer.question.clone(),
            answers: answer.answers.clone(),
            reason: answer.reason.clone(),
            take_control: false,
        };
        self.accepted(session, &Command::Answer(answer))
    }

    /// Uploads only to the selected session incarnation. Progress reports bytes written.
    pub fn upload_guarded(
        &self,
        session: &str,
        incarnation: &str,
        mime: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
    ) -> Result<ev_protocol::Attachment, Error> {
        let path = guarded_upload_path(session, incarnation)?;
        self.upload_path(&path, mime, bytes, progress, None)
    }

    /// Like [`Self::upload_guarded`], with a fresh [`Stop`] for this upload.
    /// Stopping ends the wait even during a write. The server may already
    /// have stored the image.
    pub fn upload_guarded_until(
        &self,
        session: &str,
        incarnation: &str,
        mime: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
        stop: &Stop,
    ) -> Result<ev_protocol::Attachment, Error> {
        let path = guarded_upload_path(session, incarnation)?;
        let result = self.upload_path(&path, mime, bytes, progress, Some(stop));
        stop.release();
        result
    }

    fn upload_path(
        &self,
        path: &str,
        mime: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
        stop: Option<&Stop>,
    ) -> Result<ev_protocol::Attachment, Error> {
        let body = http::Body {
            content_type: mime,
            source: http::Source::Bytes(bytes),
            progress,
        };
        let waits = (image_wait(&self.endpoint, bytes.len()), HEAD_TIMEOUT);
        let response = http::upload(&self.endpoint, path, &self.id, body, waits, stop)?;
        decode(path, &answer(response, path)?)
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
        let response = http::request_with_deadline(
            &self.endpoint,
            "GET",
            INFO,
            &self.id,
            None,
            (timeout, timeout),
            Some(timeout),
        )?;
        decode_info(&answer(response, INFO)?)
    }

    /// The server's timing histograms and counts since it started.
    pub fn timing(&self) -> Result<ev_protocol::timing::Timing, Error> {
        self.get_json("/v1/server/timing")
    }

    pub fn list(&self) -> Result<Vec<SessionInfo>, Error> {
        self.list_at(SESSIONS)
    }

    fn list_at(&self, path: &str) -> Result<Vec<SessionInfo>, Error> {
        // go encodes an empty list as null.
        let list: Option<Vec<SessionInfo>> = self.get_json(path)?;
        Ok(list.unwrap_or_default())
    }

    /// One session as the listing shows it, without listing the others.
    pub fn session(&self, id: &str) -> Result<SessionInfo, Error> {
        let info = self.get_json(&format!("{SESSIONS}/{}", escape(id)))?;
        check_session_id(id, &info)?;
        Ok(info)
    }

    /// Like [`Self::session`], with a total deadline for reading the response.
    pub fn session_with_timeout(&self, id: &str, timeout: Duration) -> Result<SessionInfo, Error> {
        let info = self.get_json_with_timeout(&format!("{SESSIONS}/{}", escape(id)), timeout)?;
        check_session_id(id, &info)?;
        Ok(info)
    }

    /// Lists the sessions like `list`, keeping the answer in `last`, and
    /// answers `last` again when the server says nothing changed since:
    /// the same allocation, so a reader can tell it apart by its address.
    /// A server without an `ETag` answers in full every time.
    pub fn list_again(&self, last: &mut Listed) -> Result<std::sync::Arc<Vec<SessionInfo>>, Error> {
        let tag = last.tag.as_deref();
        let mut response = http::get_unless(&self.endpoint, SESSIONS, &self.id, tag, HEAD_TIMEOUT)?;
        if response.status == 304 && tag.is_some() {
            return Ok(last.sessions.clone());
        }
        let tag = response.etag.take();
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
        self.get_json_bounded(path, timeout, MAX_RESPONSE)
    }

    fn get_json_bounded<T: DeserializeOwned>(
        &self,
        path: &str,
        timeout: Duration,
        max_bytes: u64,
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
        decode(path, &answer_bounded(response, path, 200, max_bytes)?)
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
        let response = http::post(&self.endpoint, path, &self.id, body, HEAD_TIMEOUT)?;
        answer(response, path)
    }

    /// Opens a stream of NDJSON lines, which may stay quiet for up to
    /// `SILENCE` between lines, and which `stop` may end.
    pub(crate) fn stream(
        &self,
        path: &str,
        stop: Option<&Stop>,
    ) -> Result<Box<dyn BufRead + Send>, Error> {
        Ok(self.stream_response(path, stop)?.body)
    }

    pub(crate) fn stream_response(
        &self,
        path: &str,
        stop: Option<&Stop>,
    ) -> Result<http::Response, Error> {
        let waits = (HEAD_TIMEOUT, SILENCE);
        let response = match stop {
            Some(stop) => http::get_until(&self.endpoint, path, &self.id, waits, stop)?,
            None => http::get(&self.endpoint, path, &self.id, waits.0, waits.1)?,
        };
        if response.status != 200 {
            let mut body = Vec::new();
            response.body.take(64 << 10).read_to_end(&mut body)?;
            return Err(refusal(response.status, &body));
        }
        Ok(response)
    }
}

/// How long uploading an image of `length` bytes may take in all: a slow
/// link gets a second for each 64 KiB.
pub(crate) fn image_deadline(length: usize) -> Duration {
    HEAD_TIMEOUT + Duration::from_secs((length >> 16) as u64)
}

/// How long the blocking upload of an image waits for the answer to begin.
/// Over a remote endpoint that wait covers sending the image too; the
/// others time each write by itself.
fn image_wait(endpoint: &Endpoint, length: usize) -> Duration {
    match endpoint {
        Endpoint::Remote { .. } => image_deadline(length),
        Endpoint::Socket(_) | Endpoint::Tcp(_) => HEAD_TIMEOUT,
    }
}

/// The route of `session`'s commands.
fn check_question_id(id: &str) -> Result<(), Error> {
    if ev_protocol::async_question::valid_id(id) {
        Ok(())
    } else {
        Err(Error::Invalid(
            "session and question IDs need 32 lowercase hexadecimal characters".into(),
        ))
    }
}

fn commands(session: &str) -> String {
    format!("/v1/sessions/{}/commands", escape(session))
}
fn interrupt(turn: &str) -> Command {
    // no turn to name interrupts whichever runs.
    let expect = (!turn.is_empty()).then(|| command::ExpectTurn {
        turn: turn.to_owned(),
        last_input: None,
    });
    Command::Interrupt(command::Interrupt {
        expect,
        ..command::Interrupt::default()
    })
}

fn guarded_interrupt(
    turn: &str,
    incarnation: &str,
    take_control: bool,
    last_input: Option<&str>,
) -> Result<Command, Error> {
    if last_input.is_some_and(|id| id.trim().is_empty()) {
        return Err(Error::Invalid("input must be nonempty".into()));
    }
    if turn.trim().is_empty() || incarnation.trim().is_empty() {
        return Err(Error::Invalid(
            "turn and incarnation must be nonempty".into(),
        ));
    }
    Ok(Command::Interrupt(command::Interrupt {
        expect: Some(command::ExpectTurn {
            turn: turn.into(),
            last_input: last_input.map(str::to_owned),
        }),
        expected_incarnation: Some(incarnation.into()),
        take_control,
        ..Default::default()
    }))
}

/// Check creation intent before dispatch.
fn check_create(request: &Create) -> Result<(), Error> {
    if request.general && (!request.cwd.is_empty() || request.parent.is_some()) {
        return Err(Error::Invalid(
            "a General session cannot specify a directory or parent".into(),
        ));
    }
    Ok(())
}

/// Checks that an answer is the default assistant's.
fn check_assistant(info: &SessionInfo) -> Result<(), Error> {
    if info
        .assistant
        .as_ref()
        .is_some_and(|chapter| chapter.owner.is_default())
    {
        Ok(())
    } else {
        Err(Error::Decode(
            "the answer is not the standing assistant".into(),
        ))
    }
}

/// Checks a creation answer against its request.
fn check_created(request: &Create, info: &SessionInfo) -> Result<(), Error> {
    check_session_id(&request.id, info)?;
    // the server validates immutable creation intent; the summary may report
    // a later organizational move when retrying that exact creation request.
    if request.general && (!info.general || !std::path::Path::new(&info.cwd).is_absolute()) {
        return Err(Error::Decode(
            "General session result does not match the request; retry with the same ID".into(),
        ));
    }
    Ok(())
}

fn check_session_id(id: &str, info: &SessionInfo) -> Result<(), Error> {
    if info.id != id {
        return Err(Error::Decode(
            "session result ID does not match the request".into(),
        ));
    }
    Ok(())
}

fn answer(response: http::Response, path: &str) -> Result<Vec<u8>, Error> {
    answer_status(response, path, 200)
}

fn answer_status(response: http::Response, path: &str, expected: u16) -> Result<Vec<u8>, Error> {
    answer_bounded(response, path, expected, MAX_RESPONSE)
}

fn answer_bounded(
    response: http::Response,
    path: &str,
    expected: u16,
    max_bytes: u64,
) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    response.body.take(max_bytes + 1).read_to_end(&mut body)?;
    if body.len() as u64 > max_bytes {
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

/// The path of the server's description.
pub(crate) const INFO: &str = "/v1/info";

/// Decodes `/v1/info`. When the answer does not decode, its API and
/// build are read from the same body: a server of another API is told as
/// that, whatever else of its answer this client cannot read, and a
/// server of the same API is named by its build. Nothing of the body is
/// repeated.
pub(crate) fn decode_info(body: &[u8]) -> Result<Info, Error> {
    decode_info_named(body).map_err(|failed| failed.error)
}

/// An answer of `/v1/info` that did not decode, with the server's name
/// when the answer gave one, so the failure is told on that machine.
#[derive(Debug)]
pub struct InfoFailed {
    pub error: Error,
    pub name: Option<String>,
}

/// [`decode_info`], keeping the name the answer gave.
pub(crate) fn decode_info_named(body: &[u8]) -> Result<Info, InfoFailed> {
    // the routine case parses once; the caller checks the API
    let typed = match serde_json::from_slice::<Info>(body) {
        Ok(info) => return Ok(info),
        Err(err) => err,
    };
    // only `api` decides; the labels are read when they are strings, so
    // a newer server whose `build` or `name` changed shape still gets
    // the version message
    let header = serde_json::from_slice::<serde_json::Value>(body).ok();
    let field = |key: &str| header.as_ref().and_then(|v| v.get(key));
    let label = |key: &str| {
        field(key)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let build = label("build").unwrap_or_default();
    let error = match field("api").and_then(serde_json::Value::as_u64) {
        Some(api) if api != u64::from(ev_protocol::API) => api_mismatch(api, &build),
        Some(api) => Error::Decode(format!(
            "{INFO} of an ev server of the same API {api}{} does not decode: {typed}",
            labeled(&build)
        )),
        None => Error::Decode(format!("{INFO}: {typed}")),
    };
    Err(InfoFailed {
        error,
        name: label("name"),
    })
}

/// The error of a server that speaks API `api` of build `build` (empty
/// when it gave none) to this client: it names the side that is behind,
/// since there is no compatibility decoding to fall back on.
pub(crate) fn api_mismatch(api: u64, build: &str) -> Error {
    let ours = u64::from(ev_protocol::API);
    let behind = if api < ours {
        "update the ev server"
    } else {
        "update this client"
    };
    Error::Invalid(format!(
        "the ev server{} speaks API {api}, and this client speaks API {ours}; {behind}",
        labeled(build)
    ))
}

/// ` (build <build>)`, or nothing for a server that gave no build.
fn labeled(build: &str) -> String {
    if build.is_empty() {
        String::new()
    } else {
        format!(" (build {build})")
    }
}

/// The error of a stream that ended, which only a lost connection does.
fn ended(what: &str) -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        format!("the {what} ended"),
    ))
}

/// The most one line of a watch stream may hold before its newline: a
/// notification snapshot of every notification is one line.
const MAX_STREAM_LINE: usize = 16 << 20;

/// Appends `chunk` to `pending`, the unfinished line of the `what`
/// stream, and calls `each` with every line now complete, newline
/// included; the rest stays in `pending` for the next chunk. A line
/// longer than [`MAX_STREAM_LINE`], whole or unfinished, is an error
/// before any of it is delivered. After a break `pending` holds the
/// unread rest, whole lines too, so the caller stops reading. Lines are
/// borrowed, and the buffer shifts once per chunk rather than per line.
fn split_lines<T>(
    pending: &mut Vec<u8>,
    chunk: &[u8],
    what: &str,
    mut each: impl FnMut(&[u8]) -> ControlFlow<T>,
) -> Result<ControlFlow<T>, Error> {
    let too_large = || Error::Decode(format!("{what} line too large"));
    // `pending` holds no newline, so only the new bytes need a scan.
    let mut scan = pending.len();
    pending.extend_from_slice(chunk);
    let mut start = 0;
    let mut flow = ControlFlow::Continue(());
    while flow.is_continue()
        && let Some(at) = pending[scan..].iter().position(|b| *b == b'\n')
    {
        let newline = scan + at;
        if newline - start > MAX_STREAM_LINE {
            return Err(too_large());
        }
        flow = each(&pending[start..=newline]);
        start = newline + 1;
        scan = start;
    }
    pending.drain(..start);
    if flow.is_continue() && pending.len() > MAX_STREAM_LINE {
        return Err(too_large());
    }
    Ok(flow)
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(value).map_err(|err| Error::Decode(err.to_string()))
}

fn guarded_upload_path(session: &str, incarnation: &str) -> Result<String, Error> {
    incarnation_path(session, incarnation, "blobs")
}

fn incarnation_path(session: &str, incarnation: &str, resource: &str) -> Result<String, Error> {
    if [session, incarnation]
        .iter()
        .any(|id| id.trim().is_empty() || matches!(*id, "." | ".."))
    {
        return Err(Error::Invalid("invalid session id or incarnation".into()));
    }
    Ok(format!(
        "/v1/sessions/{}/incarnations/{}/{resource}",
        escape(session),
        escape(incarnation)
    ))
}

/// Percent-encodes a path segment or a query value, such as a file path
/// or a project key, leaving only unreserved characters as they are.
fn escape(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0F)]));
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
            reason: match e.reason {
                Some(serde_json::Value::String(reason)) => Some(reason),
                _ => None,
            },
        },
        Err(_) => Error::Refused {
            status,
            code: String::new(),
            text: String::from_utf8_lossy(body).trim().to_string(),
            reason: None,
        },
    }
}

#[cfg(test)]
mod tests;
