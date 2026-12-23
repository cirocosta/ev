//! A transport shared by many calls and follows to one server: one
//! `reqwest::Client` per endpoint, created once. The async calls here do
//! what the blocking ones of [`crate::Client`] do, on the caller's
//! runtime, so they can be cancelled by dropping them and never occupy a
//! thread while they wait.
//!
//! A request opens its own connection (the client keeps no idle ones):
//! a connection the server closed while it sat idle would otherwise fail
//! the next request, and a command is not always safe to send again.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use ev_protocol::command::{self, Command};
use ev_protocol::{Answer, Decision, Input};
use tokio::sync::Semaphore;

use crate::raw_follow::network_error;
use crate::{
    Client, Endpoint, Error, HEAD_TIMEOUT, Info, LABEL_TIMEOUT, Label, Listed, Machine, SESSIONS,
    Server, SessionInfo, SubmitError, commands, decide, discovery, encode, escape,
    guarded_interrupt, guarded_upload_path, interrupt, refusal,
};

/// The most a listing may hold; the blocking client's 16 MiB would refuse
/// the 50,000 sessions a busy server keeps.
const MAX_LISTING: usize = 128 << 20;
/// The most a page of journal lines may hold: 8 MiB of whole lines, or one
/// line, which no journal lets grow to this.
const RECORDS_BYTES: usize = 64 << 20;
/// Bodies at least this large decode on the blocking pool, so a listing
/// does not stall the runtime's workers.
const DECODE_OFF_WORKER: usize = 256 << 10;
/// How many follows may wait for a response head at once. A server's
/// accept queue is short (128 on macOS); a burst of connects beyond it
/// would be refused.
const CONNECTING: usize = 64;

pub(crate) struct Shared {
    pub(crate) http: reqwest::Client,
    pub(crate) origin: String,
    pub(crate) token: String,
    pub(crate) id: String,
    pub(crate) connecting: Semaphore,
}

/// The connection state of one server, shared by every call and follow
/// to it. Cloning is cheap.
#[derive(Clone)]
pub struct Transport {
    pub(crate) shared: Arc<Shared>,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transport")
            .field("origin", &self.shared.origin)
            .finish_non_exhaustive()
    }
}

/// What a request that got no answer in time says. Not the follow's
/// words: a reader of a save's failure must not be told about a stream.
fn request_timeout() -> Error {
    Error::Io(io::Error::new(
        io::ErrorKind::TimedOut,
        "the request timed out",
    ))
}

/// What a request got back.
pub(crate) struct Reply {
    pub(crate) status: u16,
    etag: Option<String>,
    pub(crate) body: Bytes,
}

impl Client {
    /// Cancellation-aware local phone lookup with a short, whole-response deadline.
    pub async fn local_pairing_async(&self) -> Result<Option<crate::pairing::Target>, Error> {
        self.require_pairing_socket()?;
        let transport = self.transport()?;
        let reply = transport
            .exchange_within(
                transport.request(reqwest::Method::GET, "/v1/pairing"),
                16 << 10,
                Duration::from_secs(3),
            )
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        serde_json::from_slice(&reply.body)
            .map_err(|_| Error::Decode("invalid pairing response".into()))
    }

    /// The shared transport of this client's server, for the async calls
    /// and follows of [`Transport`]. Create it once per server and keep
    /// it: it holds the HTTP client.
    pub fn transport(&self) -> Result<Transport, Error> {
        let builder = crate::raw_follow::builder().pool_max_idle_per_host(0);
        let (builder, origin, token) = match self.endpoint() {
            Endpoint::Socket(path) => (
                builder.unix_socket(path.clone()),
                "http://localhost".to_owned(),
                String::new(),
            ),
            Endpoint::Tcp(address) => (builder, format!("http://{address}"), String::new()),
            Endpoint::Remote { url, token } => (builder, url.clone(), token.clone()),
        };
        let http = builder.build().map_err(network_error)?;
        Ok(Transport {
            shared: Arc::new(Shared {
                http,
                origin,
                token,
                id: self.id().to_owned(),
                connecting: Semaphore::new(CONNECTING),
            }),
        })
    }
}

impl Transport {
    /// The id sent as `X-Ev-Client`.
    pub fn id(&self) -> &str {
        &self.shared.id
    }

    pub(crate) fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let shared = &self.shared;
        let request = shared
            .http
            .request(method, format!("{}{path}", shared.origin))
            .header("X-Ev-Client", &shared.id);
        if shared.token.is_empty() {
            request
        } else {
            request.bearer_auth(&shared.token)
        }
    }

    /// Sends `request` and reads its whole answer, at most `limit` bytes,
    /// inside `HEAD_TIMEOUT`.
    async fn exchange(
        &self,
        request: reqwest::RequestBuilder,
        limit: usize,
    ) -> Result<Reply, Error> {
        self.exchange_within(request, limit, HEAD_TIMEOUT).await
    }

    /// [`Transport::exchange`] with its own deadline.
    pub(crate) async fn exchange_within(
        &self,
        request: reqwest::RequestBuilder,
        limit: usize,
        deadline: Duration,
    ) -> Result<Reply, Error> {
        let work = async {
            let mut response = request.send().await.map_err(network_error)?;
            let status = response.status().as_u16();
            let etag = response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(network_error)? {
                if body.len() + chunk.len() > limit {
                    return Err(Error::Decode("response too large".into()));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Reply {
                status,
                etag,
                body: body.into(),
            })
        };
        tokio::time::timeout(deadline, work)
            .await
            .map_err(|_| request_timeout())?
    }

    pub(crate) async fn get_json<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
    ) -> Result<T, Error> {
        self.get_json_bounded(path, 16 << 20).await
    }

    async fn get_json_bounded<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<T, Error> {
        let reply = self
            .exchange(self.request(reqwest::Method::GET, path), max_bytes)
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        decode_off_worker(path, reply.body).await
    }

    /// `GET /v1/info`.
    pub async fn info(&self) -> Result<Info, Error> {
        self.info_named().await.map_err(|failed| failed.error)
    }

    /// `GET /v1/info`, with the server's name when an answer that does
    /// not decode still gave one.
    pub async fn info_named(&self) -> Result<Info, crate::InfoFailed> {
        let failed = |error| crate::InfoFailed { error, name: None };
        let reply = self
            .exchange(self.request(reqwest::Method::GET, crate::INFO), 16 << 20)
            .await
            .map_err(failed)?;
        if reply.status != 200 {
            return Err(failed(refusal(reply.status, &reply.body)));
        }
        crate::decode_info_named(&reply.body)
    }

    /// `GET /v1/server/machine`: what runs under ev on the server's
    /// machine, its sessions' background commands and the directories
    /// they work in.
    pub async fn machine(&self) -> Result<crate::MachineReport, Error> {
        self.get_json("/v1/server/machine").await
    }

    /// The machines of the tailnet, from the local server; `refresh` skips
    /// the server's cache. A server without a tailnet refuses with
    /// `not_found`.
    pub async fn machines(&self, refresh: bool) -> Result<Vec<Machine>, Error> {
        let path = if refresh {
            "/v1/machines?refresh=true"
        } else {
            "/v1/machines"
        };
        let list: Option<Vec<Machine>> = self.get_json(path).await?;
        Ok(list.unwrap_or_default())
    }

    /// Lists the sessions as [`Client::list_again`] does: `last` keeps the
    /// answer and its `ETag`, a `304` costs no body, and the answer is the
    /// same allocation as before when nothing changed. A listing that is
    /// large decodes on the blocking pool.
    pub async fn list_again(&self, last: &mut Listed) -> Result<Arc<Vec<SessionInfo>>, Error> {
        let tag = last.tag.clone();
        let mut request = self.request(reqwest::Method::GET, SESSIONS);
        if let Some(tag) = &tag {
            request = request.header(reqwest::header::IF_NONE_MATCH, tag);
        }
        let mut reply = self.exchange(request, MAX_LISTING).await?;
        if reply.status == 304 && tag.is_some() {
            return Ok(last.sessions.clone());
        }
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        let tag = reply.etag.take();
        let decoded: Option<Vec<SessionInfo>> = decode_off_worker(SESSIONS, reply.body).await?;
        let sessions = Arc::new(decoded.unwrap_or_default());
        *last = match tag {
            Some(_) => Listed {
                tag,
                sessions: sessions.clone(),
            },
            None => Listed::default(),
        };
        Ok(sessions)
    }

    /// Posts a command body once.
    async fn post(&self, session: &str, body: Bytes) -> Result<(), Error> {
        self.post_answer(session, body).await.map(drop)
    }

    /// Posts a command body once and returns the server's answer.
    async fn post_answer(&self, session: &str, body: Bytes) -> Result<Bytes, Error> {
        self.exchange_json(reqwest::Method::POST, &commands(session), body)
            .await
    }

    /// Sends `command` to `session` once and answers its acceptance, as
    /// [`Client::command`] does: for a command the methods here do not
    /// wrap, such as a `goal.*` one.
    pub async fn command(
        &self,
        session: &str,
        command: &Command,
    ) -> Result<command::Accepted, Error> {
        let answer = self.post_answer(session, encode(command)?.into()).await?;
        crate::inputs::accepted(&answer, command, false)
    }

    /// Sets a session's title or description, once, as
    /// [`Client::set_meta`] does: `None` keeps a field and an empty one
    /// clears it, unless a newer title than `expect` replaced it.
    pub async fn set_meta(&self, session: &str, meta: &command::Meta) -> Result<(), Error> {
        self.post(session, encode(&Command::Meta(meta.clone()))?.into())
            .await
    }

    /// Uploads an image to a session, for an input to name, and answers
    /// how the server describes it, as [`Client::upload`] does: a POST of
    /// the raw bytes to `/v1/sessions/{session}/blobs` with `mime` as the
    /// content type. `progress` learns how many bytes were handed to the
    /// connection, in chunks of 64 KiB. The deadline grows with the size,
    /// a second for each 64 KiB past the first.
    pub async fn upload(
        &self,
        session: &str,
        mime: &str,
        bytes: Arc<[u8]>,
        progress: impl Fn(usize) + Send + Sync + 'static,
    ) -> Result<ev_protocol::Attachment, Error> {
        let path = format!("/v1/sessions/{session}/blobs");
        self.upload_path(&path, mime, bytes, progress).await
    }

    /// Uploads only to the selected session incarnation; older servers reject this route.
    pub async fn upload_guarded(
        &self,
        session: &str,
        incarnation: &str,
        mime: &str,
        bytes: Arc<[u8]>,
        progress: impl Fn(usize) + Send + Sync + 'static,
    ) -> Result<ev_protocol::Attachment, Error> {
        let path = guarded_upload_path(session, incarnation)?;
        self.upload_path(&path, mime, bytes, progress).await
    }

    async fn upload_path(
        &self,
        path: &str,
        mime: &str,
        bytes: Arc<[u8]>,
        progress: impl Fn(usize) + Send + Sync + 'static,
    ) -> Result<ev_protocol::Attachment, Error> {
        const CHUNK: usize = 64 << 10;
        // shared with the caller, not copied.
        let bytes = Bytes::from_owner(bytes);
        let length = bytes.len();
        let mut sent = 0;
        let chunks: Vec<Bytes> = (0..length)
            .step_by(CHUNK)
            .map(|from| bytes.slice(from..length.min(from + CHUNK)))
            .collect();
        let body = reqwest::Body::wrap_stream(futures_util::stream::iter(chunks.into_iter().map(
            move |chunk| {
                sent += chunk.len();
                progress(sent);
                Ok::<_, std::io::Error>(chunk)
            },
        )));
        let request = self
            .request(reqwest::Method::POST, path)
            .header(reqwest::header::CONTENT_TYPE, mime)
            .header(reqwest::header::CONTENT_LENGTH, length)
            .body(body);
        let deadline = HEAD_TIMEOUT + Duration::from_secs((length / CHUNK) as u64);
        let reply = self.exchange_within(request, 16 << 20, deadline).await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        crate::decode(path, &reply.body)
    }

    /// Regenerates the AI title and summary without changing personal
    /// metadata, once, as [`Client::refresh_label`] does: the same route,
    /// no body, and the long deadline the model's call needs.
    pub async fn refresh_label(&self, session: &str) -> Result<Label, Error> {
        let path = format!("/v1/sessions/{}/label", escape(session));
        let request = self.request(reqwest::Method::POST, &path);
        let reply = self
            .exchange_within(request, 16 << 20, LABEL_TIMEOUT)
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        crate::decode(&path, &reply.body)
    }

    /// Sets a session's personal labels and returns the owner's receipt.
    pub async fn set_labels(
        &self,
        session: &str,
        request: &ev_protocol::session_labels::SetLabels,
    ) -> Result<ev_protocol::session_labels::Receipt, Error> {
        let path = format!("{SESSIONS}/{}/labels", escape(session));
        self.send_json(reqwest::Method::PUT, &path, request).await
    }

    /// Sends `body` as JSON with `method` to `path` once and decodes the
    /// answer, as [`Client::send`] and [`Client::exchange`] do.
    pub(crate) async fn send_json<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<T, Error> {
        let reply = self
            .exchange_json(method, path, encode(body)?.into())
            .await?;
        decode_off_worker(path, reply).await
    }

    /// [`Transport::send_json`] for an answer the caller drops, which may
    /// be empty.
    pub(crate) async fn send_unit(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<(), Error> {
        self.exchange_json(method, path, encode(body)?.into())
            .await
            .map(drop)
    }

    async fn exchange_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Bytes,
    ) -> Result<Bytes, Error> {
        let request = self
            .request(method, path)
            .header("Content-Type", "application/json")
            .body(body);
        let reply = self.exchange(request, 16 << 20).await?;
        if reply.status == 200 {
            Ok(reply.body)
        } else {
            Err(refusal(reply.status, &reply.body))
        }
    }

    /// One session's listing entry, as [`Client::session`] reads it.
    pub async fn session(&self, id: &str) -> Result<SessionInfo, Error> {
        let info = self
            .get_json(&format!("{SESSIONS}/{}", crate::escape(id)))
            .await?;
        crate::check_session_id(id, &info)?;
        Ok(info)
    }

    /// Ends and archives a session, once, as [`Client::close`] does: a
    /// pod session copies its workspace back first, so the call waits as
    /// long as that may take, and a cut request is not sent again.
    pub async fn close(&self, session: &str, close: &crate::Close) -> Result<(), Error> {
        if let Some(review) = &close.review {
            review.validate().map_err(|e| Error::Invalid(e.into()))?;
        }
        let path = format!("{SESSIONS}/{}/archive", crate::escape(session));
        let request = self
            .request(reqwest::Method::PUT, &path)
            .header("Content-Type", "application/json")
            .body(encode(close)?);
        let reply = self
            .exchange_within(request, 16 << 20, crate::CLOSE)
            .await?;
        if reply.status == 200 {
            Ok(())
        } else {
            Err(refusal(reply.status, &reply.body))
        }
    }

    /// Confirms the cleanup an archive left pending, as
    /// [`Client::confirm_archive_cleanup`] does.
    pub async fn confirm_archive_cleanup(&self, session: &str) -> Result<(), Error> {
        let path = format!("{SESSIONS}/{}/archive/workspace", crate::escape(session));
        let reply = self
            .exchange_within(
                self.request(reqwest::Method::DELETE, &path),
                16 << 20,
                crate::CLOSE,
            )
            .await?;
        if reply.status == 200 {
            Ok(())
        } else {
            Err(refusal(reply.status, &reply.body))
        }
    }

    /// Permanently removes an archived session's history, once, as
    /// [`Client::delete_session`] does.
    pub async fn delete_session(&self, session: &str) -> Result<(), Error> {
        let path = format!("{SESSIONS}/{}", crate::escape(session));
        let reply = self
            .exchange(self.request(reqwest::Method::DELETE, &path), 16 << 20)
            .await?;
        if reply.status == 200 {
            Ok(())
        } else {
            Err(refusal(reply.status, &reply.body))
        }
    }

    /// Sends a frozen input and preserves uncertainty across attempts. An
    /// unfenced input or takeover is not resent after an ambiguous failure.
    pub async fn submit<'a>(
        &self,
        session: &str,
        input: &Input,
        options: impl Into<crate::SubmitOptions<'a>>,
    ) -> Result<command::Accepted, SubmitError> {
        let options = options.into();
        let command = crate::inputs::submit(input, options)?;
        let body = Bytes::from(encode(&command).map_err(SubmitError::rejected)?);
        let mut retry = crate::inputs::Retry::new(options.is_guarded() && !options.take_control);
        loop {
            match self
                .post_answer(session, body.clone())
                .await
                .and_then(|answer| crate::inputs::accepted(&answer, &command, true))
            {
                Ok(answer) => return Ok(answer),
                Err(error) => {
                    if let Some(delay) = retry.failure(error)? {
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }

    /// Reads the journal-derived status of an input on its owner.
    pub async fn input_status(
        &self,
        session: &str,
        input: &str,
    ) -> Result<command::InputStatus, Error> {
        let path = crate::inputs::path(session, input)?;
        let response = self.get_json(&path).await?;
        crate::inputs::status(response, input)
    }

    /// Takes control of a session; claiming again is harmless, so a cut
    /// request is sent again as [`Client::claim`] does.
    pub async fn claim(&self, session: &str) -> Result<(), Error> {
        let body = encode(&Command::Claim(command::Claim::default()))?.into();
        self.retry_command_io(session, body).await
    }

    /// Answers an approval, once: a lost answer is reported, not resent.
    pub async fn decide(&self, session: &str, decision: &Decision) -> Result<(), Error> {
        self.post(session, encode(&decide(decision))?.into()).await
    }

    /// Answers a question, once.
    pub async fn answer(&self, session: &str, answer: &Answer) -> Result<(), Error> {
        let answer = command::AnswerCommand {
            question: answer.question.clone(),
            answers: answer.answers.clone(),
            reason: answer.reason.clone(),
            take_control: false,
        };
        self.post(session, encode(&Command::Answer(answer))?.into())
            .await
    }

    /// One nonblocking question card and the target its operations
    /// name, as [`Client::question`] reads it.
    pub async fn question(
        &self,
        session: &str,
        question: &str,
    ) -> Result<ev_protocol::async_question::Detail, Error> {
        crate::check_question_id(session)?;
        crate::check_question_id(question)?;
        self.get_json(&format!("{SESSIONS}/{session}/questions/{question}"))
            .await
    }

    /// Sends a card's operation once, as [`Client::question_operation`]
    /// does. After an uncertain outcome send this same request again: the
    /// owner answers a repeated operation ID with its first receipt.
    pub async fn question_operation(
        &self,
        request: &ev_protocol::async_question::Request,
    ) -> Result<ev_protocol::async_question::Receipt, Error> {
        let session = &request.target.session;
        let question = &request.target.question;
        crate::check_question_id(session)?;
        crate::check_question_id(question)?;
        let action = request.action.name();
        let path = format!("{SESSIONS}/{session}/questions/{question}/{action}");
        let body = encode(request)?.into();
        let answer = self
            .exchange_json(reqwest::Method::POST, &path, body)
            .await?;
        crate::decode(&path, &answer)
    }

    /// Removes accepted input a turn has not delivered yet, like
    /// [`Client::discard`]: input already delivered or discarded succeeds
    /// and changes nothing, so a cut request is sent again.
    pub async fn discard(&self, session: &str, input: &str) -> Result<(), Error> {
        let body = encode(&Command::Discard(command::Discard {
            input: input.to_owned(),
        }))?
        .into();
        self.retry_command_io(session, body).await
    }

    async fn retry_command_io(&self, session: &str, body: Bytes) -> Result<(), Error> {
        let mut tries = 0u32;
        loop {
            match self.post(session, body.clone()).await {
                Err(Error::Io(_)) if tries < 2 => tries += 1,
                result => return result,
            }
        }
    }

    /// Switches the model or the effort from the next turn on, once.
    pub async fn configure(
        &self,
        session: &str,
        change: &ev_protocol::Change,
    ) -> Result<(), Error> {
        let configure = command::Configure {
            expected_incarnation: None,
            provider: change.provider.clone(),
            model: change.model.clone(),
            effort: change.effort.clone(),
        };
        self.post(session, encode(&Command::Configure(configure))?.into())
            .await
    }

    /// Reads Git history or tree contents on this transport's host.
    pub async fn git_review(
        &self,
        query: &ev_protocol::git_review::Query,
    ) -> Result<ev_protocol::git_review::Answer, Error> {
        self.send_json(reqwest::Method::POST, "/v1/git/review", query)
            .await
    }

    pub async fn github_pull_page(
        &self,
        repo: &ev_protocol::git_review::GitHubRepository,
        page: u32,
        revalidate: bool,
        paging: Option<&str>,
    ) -> Result<ev_protocol::github_pulls::PullPage, Error> {
        let plain = format!(
            "/v1/github/repos/{}/{}/pulls?page={page}",
            crate::escape(&repo.owner),
            crate::escape(&repo.name)
        );
        if page > 1 && paging.is_none() {
            return self.get_json(&plain).await;
        }
        let mut path = format!("{plain}&warm=1");
        if revalidate {
            path.push_str("&refresh=1");
        }
        if let Some(paging) = paging {
            path.push_str("&paging=");
            path.push_str(&crate::escape(paging));
        }
        let reply = self
            .exchange(self.request(reqwest::Method::GET, &path), 16 << 20)
            .await?;
        match reply.status {
            200 => decode_off_worker(&path, reply.body).await,
            503 if serde_json::from_slice::<serde_json::Value>(&reply.body)
                .is_ok_and(|error| error["reason"] == "github_warm_pulls_disabled") =>
            {
                self.get_json(&plain).await
            }
            status => Err(refusal(status, &reply.body)),
        }
    }

    pub async fn github_pull_conversation(
        &self,
        repo: &ev_protocol::git_review::GitHubRepository,
        number: u64,
    ) -> Result<ev_protocol::github_pulls::PullConversation, Error> {
        self.get_json(&format!(
            "/v1/github/repos/{}/{}/pulls/{number}",
            crate::escape(&repo.owner),
            crate::escape(&repo.name)
        ))
        .await
    }

    /// What became of a write, without sending it: a server that does not
    /// know it refuses with `not_found`.
    pub async fn github_pull_operation(
        &self,
        repo: &ev_protocol::git_review::GitHubRepository,
        id: &str,
    ) -> Result<ev_protocol::github_pulls::PullOperation, Error> {
        use ev_protocol::github_pulls::{PullOperation, PullPhase};
        #[derive(serde::Deserialize)]
        struct Observation {
            #[serde(flatten)]
            operation: PullOperation,
            observed_receipt: Option<serde_json::Value>,
        }
        let mut read: Observation = self
            .get_json(&format!(
                "/v1/github/repos/{}/{}/operations/{}",
                crate::escape(&repo.owner),
                crate::escape(&repo.name),
                crate::escape(id),
            ))
            .await?;
        // The observation reports positive evidence without settling the ledger.
        if read.observed_receipt.is_some() {
            read.operation.phase = PullPhase::Applied;
            read.operation.error = None;
        }
        Ok(read.operation)
    }

    /// Sends one write, or learns what became of it when its id was sent
    /// before. The server asks GitHub more than once on the way, so it has
    /// longer than a read.
    pub async fn github_pull_write(
        &self,
        repo: &ev_protocol::git_review::GitHubRepository,
        write: &ev_protocol::github_pulls::PullWrite,
    ) -> Result<ev_protocol::github_pulls::PullOperation, Error> {
        let path = format!(
            "/v1/github/repos/{}/{}/operations",
            crate::escape(&repo.owner),
            crate::escape(&repo.name)
        );
        let request = self
            .request(reqwest::Method::POST, &path)
            .header("Content-Type", "application/json")
            .body(Bytes::from(encode(write)?));
        let reply = self
            .exchange_within(request, 1 << 20, Duration::from_secs(90))
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        decode_off_worker(&path, reply.body).await
    }

    pub async fn github_pull_files(
        &self,
        repo: &ev_protocol::git_review::GitHubRepository,
        number: u64,
        page: u32,
    ) -> Result<ev_protocol::github_pulls::PullFiles, Error> {
        self.get_json(&format!(
            "/v1/github/repos/{}/{}/pulls/{number}/files?page={page}",
            crate::escape(&repo.owner),
            crate::escape(&repo.name)
        ))
        .await
    }

    /// Immediate folders on this host, on a trusted local transport.
    pub async fn host_directories(
        &self,
        path: &str,
    ) -> Result<ev_protocol::HostDirectories, Error> {
        self.get_json(&format!("/v1/directories?path={}", crate::escape(path)))
            .await
    }

    /// One directory of the session's workspace, as [`Client::files`]
    /// lists it: without git status when the server sends it separately
    /// (`git_deferred`: see [`Transport::file_status`]).
    pub async fn files(
        &self,
        session: &str,
        path: &str,
    ) -> Result<ev_protocol::DirectoryListing, Error> {
        self.get_json(&crate::file::files_path(session, path)).await
    }

    /// Git status of the names in a directory listed with `git_deferred`,
    /// as [`Client::file_status`] asks for it.
    pub async fn file_status(
        &self,
        session: &str,
        path: &str,
    ) -> Result<ev_protocol::DirectoryStatus, Error> {
        self.get_json(&crate::file::status_path(session, path))
            .await
    }

    /// Reads existing server-accessible text of the session's workspace,
    /// as [`Client::file`] does: the same route, a relative path against
    /// the session's directory, and the same refusals (a file that is
    /// binary, not UTF-8 or over the server's text limit is refused `invalid`).
    pub async fn file(&self, session: &str, path: &str) -> Result<ev_protocol::FileContent, Error> {
        self.get_json_bounded(
            &crate::file::file_path(session, path, false),
            ev_protocol::FILE_WITH_HEAD_JSON_BYTES,
        )
        .await
    }

    /// Read only the selected journal incarnation, with no legacy fallback.
    pub async fn transcript(&self, session: &str, expected: &str) -> Result<String, Error> {
        let path = crate::incarnation_path(session, expected, "transcript")?;
        let reply = self
            .exchange(
                self.request(reqwest::Method::GET, &path),
                ev_protocol::MAX_FILE_BYTES,
            )
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        if reply.body.contains(&0) {
            return Err(Error::Decode("invalid transcript text".into()));
        }
        std::str::from_utf8(&reply.body)
            .map(str::to_owned)
            .map_err(|_| Error::Decode("invalid transcript text".into()))
    }

    /// The journal lines after `after` of the selected incarnation, as
    /// stored: one page, and nothing at the journal's end.
    pub async fn records(
        &self,
        session: &str,
        expected: &str,
        after: u64,
    ) -> Result<bytes::Bytes, Error> {
        let path = crate::incarnation_path(session, expected, "records")?;
        let reply = self
            .exchange(
                self.request(reqwest::Method::GET, &format!("{path}?after={after}")),
                RECORDS_BYTES,
            )
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        Ok(reply.body)
    }

    /// Read working text without Git, as [`Client::file_working`] does.
    pub async fn file_working(
        &self,
        session: &str,
        path: &str,
    ) -> Result<crate::WorkingFile, Error> {
        self.get_json_bounded(
            &crate::file::file_path(session, path, true),
            ev_protocol::FILE_WITH_HEAD_JSON_BYTES,
        )
        .await
    }

    /// Read working text, or `None` if the server confirms `known_version`.
    /// A server without conditional reads returns the full working file.
    pub async fn file_working_if_changed(
        &self,
        session: &str,
        path: &str,
        known_version: &str,
    ) -> Result<Option<crate::WorkingFile>, Error> {
        let working = crate::file::file_path(session, path, true);
        let route = format!("{working}&known_version={}", escape(known_version));
        let reply = self
            .exchange_within(
                self.request(reqwest::Method::GET, &route),
                ev_protocol::FILE_WITH_HEAD_JSON_BYTES,
                Duration::from_secs(4),
            )
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        decode_off_worker(&route, reply.body).await
    }

    /// Fetch the optional baseline for a working version, as [`Client::file_head`] does.
    pub async fn file_head(
        &self,
        session: &str,
        working: &crate::WorkingFile,
    ) -> Result<Option<String>, Error> {
        let Some(version) = &working.head_version else {
            return Ok(working.file.git_head.clone());
        };
        self.file_head_for(session, &working.file.path, version)
            .await
    }

    /// Fetch HEAD using the original path and `head_version` without keeping
    /// the working text alive for the follow-up.
    pub async fn file_head_for(
        &self,
        session: &str,
        path: &str,
        version: &str,
    ) -> Result<Option<String>, Error> {
        let reply: crate::file::FileHead = self
            .get_json(&crate::file::file_head_path(session, path, version))
            .await?;
        Ok(reply.git_head)
    }

    /// Bounded encoded attachment bytes. Dropping the future cancels the read.
    pub async fn blob(&self, session: &str, reference: &str) -> Result<Arc<[u8]>, Error> {
        let route = format!(
            "/v1/sessions/{}/blobs/{}",
            escape(session),
            escape(reference)
        );
        let request = self.request(reqwest::Method::GET, &route);
        // match the server's attachment upload ceiling, not the smaller
        // workspace image limit.
        let reply = self.exchange(request, 16 << 20).await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        Ok(Arc::from(reply.body.as_ref()))
    }

    /// Bounded encoded raster bytes, with the captured workspace root
    /// checked by the server before it opens the asset.
    pub async fn image(&self, session: &str, root: &str, path: &str) -> Result<Arc<[u8]>, Error> {
        use crate::file::{IMAGE_TIMEOUT, MAX_IMAGE_BYTES};

        // a peer without the scoped route must refuse without reading a file.
        let route = format!(
            "/v1/sessions/{}/document/image?path={}&expected_root={}",
            escape(session),
            escape(path),
            escape(root),
        );
        let request = self.request(reqwest::Method::GET, &route);
        let reply = self
            .exchange_within(request, MAX_IMAGE_BYTES, IMAGE_TIMEOUT)
            .await?;
        if reply.status != 200 {
            return Err(refusal(reply.status, &reply.body));
        }
        Ok(Arc::from(reply.body.as_ref()))
    }

    /// Each file the session changed, from before its first change to
    /// now, as [`Client::changes`] reads it: the server computes the net
    /// diffs when asked, so the answer is as new as the request.
    pub async fn changes(&self, session: &str) -> Result<Vec<ev_protocol::FileChange>, Error> {
        #[derive(serde::Deserialize)]
        struct Changes {
            #[serde(default)]
            files: Vec<ev_protocol::FileChange>,
        }
        let route = format!("/v1/sessions/{}/changes", crate::escape(session));
        let changes: Changes = self.get_json(&route).await?;
        Ok(changes.files)
    }

    /// The versioned save of [`Client::save_file`], once: it is never
    /// sent again, because a lost answer may hide a save that happened.
    /// `file.version` is the token a read answered; a file that changed
    /// since is refused `conflict`, and the answer is the saved
    /// snapshot with its new version.
    pub async fn save_file(
        &self,
        session: &str,
        file: &ev_protocol::FileContent,
    ) -> Result<ev_protocol::FileContent, Error> {
        let route = format!("/v1/sessions/{}/file", crate::escape(session));
        self.send_json(
            reqwest::Method::PUT,
            &route,
            &crate::file::SaveFile::from(file),
        )
        .await
    }

    /// `GET /v1/models`: the models and efforts a session may switch to.
    pub async fn models(&self) -> Result<crate::Models, Error> {
        self.get_json("/v1/models").await
    }

    /// `GET /v1/projects`: the catalog of work projects, as
    /// [`Client::work_projects`] reads it.
    pub async fn work_projects(&self) -> Result<Vec<ev_protocol::WorkProject>, Error> {
        self.get_json("/v1/projects").await
    }

    /// Starts a session, or answers the one with the same id, as
    /// [`Client::create`] does: the same checks of the request and of a
    /// session's answer, without blocking a thread.
    pub async fn create(&self, request: &crate::Create) -> Result<SessionInfo, Error> {
        crate::check_create(request)?;
        let info: SessionInfo = self
            .send_json(reqwest::Method::POST, SESSIONS, request)
            .await?;
        crate::check_created(request, &info)?;
        Ok(info)
    }

    /// The server's assistant, as [`Client::assistant`] asks for it.
    pub async fn assistant(&self) -> Result<SessionInfo, Error> {
        let info: SessionInfo = self
            .send_json(
                reqwest::Method::PUT,
                crate::ASSISTANT,
                &serde_json::json!({}),
            )
            .await?;
        if info.assistant.is_none() {
            return Err(Error::Decode("the answer is not an assistant".into()));
        }
        Ok(info)
    }

    /// Stops a turn (empty `turn`: whichever runs), once.
    pub async fn interrupt(&self, session: &str, turn: &str) -> Result<(), Error> {
        self.post(session, encode(&interrupt(turn))?.into()).await
    }

    /// Stops the named turn only in the selected session incarnation.
    pub async fn interrupt_guarded(
        &self,
        session: &str,
        turn: &str,
        incarnation: &str,
        take_control: bool,
    ) -> Result<(), Error> {
        let request = guarded_interrupt(turn, incarnation, take_control, None)?;
        self.post(session, encode(&request)?.into()).await
    }

    /// The local server and the machines it knows, as [`crate::discover`]
    /// finds them, asking `self`, the local server's transport, without
    /// blocking a thread. `fresh` probes the tailnet again.
    pub async fn discover(&self, local: &Client, fresh: bool) -> Result<Vec<Server>, Error> {
        let info = self.info().await?;
        self.discover_from(local, info, fresh).await
    }

    /// [`Transport::discover`] for a caller that has the local server's
    /// `info` already, such as to name the machine of an API mismatch.
    pub async fn discover_from(
        &self,
        local: &Client,
        info: Info,
        fresh: bool,
    ) -> Result<Vec<Server>, Error> {
        discovery::check_api(&info)?;
        let machines = if fresh {
            match self.machines(true).await {
                Err(error) if error.code() == Some("not_found") => Vec::new(),
                result => result?,
            }
        } else {
            self.machines(false).await.unwrap_or_default()
        };
        Ok(discovery::servers_from(local, info, machines))
    }
}

/// Decodes `body`, on the blocking pool when it is large.
async fn decode_off_worker<T: serde::de::DeserializeOwned + Send + 'static>(
    path: &str,
    body: Bytes,
) -> Result<T, Error> {
    if body.len() < DECODE_OFF_WORKER {
        return crate::decode(path, &body);
    }
    let owned = path.to_owned();
    tokio::task::spawn_blocking(move || crate::decode(&owned, &body))
        .await
        .map_err(|error| Error::Decode(format!("{path}: decoding failed: {error}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request that gets no answer says the request timed out, not
    /// that an event stream did: a save's reader sees these words.
    #[tokio::test]
    async fn a_request_that_is_not_answered_names_the_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        // accepts and never answers
        let _silent = tokio::spawn(async move {
            let held = listener.accept().await;
            std::future::pending::<()>().await;
            drop(held);
        });
        let client = Client::new(Endpoint::Tcp(address.to_string()), "test");
        let transport = client.transport().expect("transport");
        let request = transport.request(reqwest::Method::GET, "/v1/info");
        let error = transport
            .exchange_within(request, 1024, Duration::from_millis(50))
            .await
            .map(|_| ())
            .unwrap_err();
        let words = error.to_string();
        assert!(words.contains("the request timed out"), "{words}");
        assert!(!words.contains("event stream"), "{words}");
    }

    /// A card is read from its route, and an operation goes to its
    /// action's route with the request as its body; a refusal keeps its
    /// code, so a caller can tell `not_controller` apart.
    #[tokio::test]
    async fn question_operations_use_the_cards_routes() {
        use ev_protocol::async_question::{Action, Request};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let session = "0123456789abcdef0123456789abcdef";
        let question = "fedcba9876543210fedcba9876543210";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let detail = format!(
            r#"{{"target":{{"owner":{{"server_id":"{session}","account_id":"{question}"}},"session":"{session}","lineage":"l","question":"{question}"}},"card":{{"seq":4,"post":{{"id":"{question}","turn":"t","call_id":"c","questions":[{{"question":"Who reads it?"}}]}},"status":"open","answer":null,"answers":null,"attempt":null}}}}"#
        );
        let receipt =
            format!(r#"{{"seq":7,"question":"{question}","operation_id":"op","input":"in"}}"#);
        let replies = [
            ("200 OK", detail),
            ("200 OK", receipt),
            (
                "409 Conflict",
                r#"{"code":"not_controller","error":"another client controls the session"}"#
                    .to_owned(),
            ),
        ];
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for (status, body) in replies {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut head = vec![0; 8192];
                let n = socket.read(&mut head).await.expect("read");
                let text = String::from_utf8_lossy(&head[..n]).into_owned();
                let line = text.lines().next().unwrap_or("").to_owned();
                let sent = text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
                asked.push((line, sent));
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.expect("write");
            }
            asked
        });
        let client = Client::new(Endpoint::Tcp(address.to_string()), "test");
        let transport = client.transport().expect("transport");
        let read = transport.question(session, question).await.expect("card");
        assert_eq!(read.card.seq, 4);
        let request = Request {
            target: read.target.clone(),
            operation_id: "op".into(),
            action: Action::Reply {
                answers: Vec::new(),
            },
            take_control: false,
        };
        let receipt = transport
            .question_operation(&request)
            .await
            .expect("receipt");
        assert_eq!((receipt.seq, receipt.input.as_deref()), (7, Some("in")));
        let refused = transport.question_operation(&request).await.unwrap_err();
        assert_eq!(refused.code(), Some("not_controller"));
        let asked = server.await.expect("server");
        assert!(
            asked[0]
                .0
                .starts_with(&format!("GET /v1/sessions/{session}/questions/{question} ")),
            "{asked:?}"
        );
        assert!(
            asked[1].0.starts_with(&format!(
                "POST /v1/sessions/{session}/questions/{question}/reply "
            )),
            "{asked:?}"
        );
        let sent: Request = serde_json::from_str(&asked[1].1).expect("request body");
        assert_eq!(sent, request);
        // a malformed id never reaches the server.
        assert!(transport.question("nope", question).await.is_err());
    }

    /// The changes of a session are read from its route, and a body with
    /// no list reads as no files.
    #[tokio::test]
    async fn changes_read_the_session_route() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for body in [
                r#"{"files":[{"path":"/w/a.rs","edits":2,"added":3,"removed":1,"note":"It is gone now."}]}"#,
                "{}",
            ] {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut head = vec![0; 4096];
                let n = socket.read(&mut head).await.expect("read");
                let line = String::from_utf8_lossy(&head[..n]);
                asked.push(line.lines().next().unwrap_or("").to_owned());
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.expect("write");
            }
            asked
        });
        let client = Client::new(Endpoint::Tcp(address.to_string()), "test");
        let transport = client.transport().expect("transport");
        let files = transport.changes("s1").await.expect("changes");
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].path.as_str(), files[0].added), ("/w/a.rs", 3));
        assert_eq!(files[0].note, "It is gone now.");
        assert_eq!(
            transport.changes("s1").await.expect("empty"),
            Vec::<ev_protocol::FileChange>::new()
        );
        let asked = server.await.expect("server");
        assert!(
            asked[0].starts_with("GET /v1/sessions/s1/changes "),
            "{asked:?}"
        );
    }
}
