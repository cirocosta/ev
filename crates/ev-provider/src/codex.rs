use crate::{
    Breakpoints, Cache, CacheReported, Error, Message, Progress, Provider, ReasoningEffort, Replay,
    Request, Response, Stats, ToolCall, Usage,
    auth::{CodexAuth, Credentials, Owner},
    images::{self, Budget, Parts},
    sse,
};
use reqwest::{
    StatusCode,
    header::{HeaderValue, RETRY_AFTER},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

#[derive(Clone)]
pub struct Config {
    pub model: String,
    pub effort: String,
    pub home: PathBuf,
    pub codex_home: PathBuf,
    pub version: String,
}
/// How long a Codex reply may send no bytes before its attempt ends. Any byte
/// resets it. Silence during long reasoning is not known to carry keepalives,
/// and ending a healthy reply wastes a billed rerun, while a longer wait only
/// delays noticing a rare stall.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Request bodies at least this large go out compressed with zstd: a
/// request carries the whole conversation, often hundreds of kilobytes
/// of text that compresses about fourfold.
const COMPRESS_FROM: usize = 32 << 10;
/// Cleared for the rest of the process once the endpoint refuses zstd.
static COMPRESS: AtomicBool = AtomicBool::new(true);
/// Forget a refusal of the encoding, which outlives the call that saw it.
#[cfg(test)]
pub(crate) fn allow_compression() {
    COMPRESS.store(true, Ordering::Relaxed);
}
#[cfg(test)]
std::thread_local! {
    static COMPRESSION_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
pub(crate) fn compression_attempts() -> usize {
    COMPRESSION_ATTEMPTS.get()
}
/// How many attempts a provider may answer in one compaction.
const COMPACTION_MAX_ATTEMPTS: usize = 3;
const TURN_STATE_HEADER: &str = "x-codex-turn-state";

/// One native Codex turn. The endpoint, credential owner and routing
/// state belong to this instance, even though HTTP connections are pooled.
pub struct Codex {
    config: Config,
    runtime: &'static tokio::runtime::Runtime,
    client: reqwest::Client,
    endpoint: String,
    wall_time: fn() -> SystemTime,
    owner: Mutex<Option<Owner>>,
    route: OnceLock<HeaderValue>,
    budget: Option<(usize, usize)>,
    history_effort: Option<ReasoningEffort>,
    /// What earlier calls sent, by message.
    sent: std::sync::Mutex<Vec<Option<Encoded>>>,
}
pub(crate) const LEGACY_EFFORTS: &[&str] = &["", "auto", "minimal"];

impl Codex {
    pub fn new(mut config: Config) -> Result<Self, Error> {
        if config.model.is_empty() {
            return Err(Error::Protocol("missing Codex model".into()));
        }
        if let Some(efforts) = crate::catalog::codex_efforts(&config.model) {
            if !efforts.contains(&config.effort.as_str())
                && !LEGACY_EFFORTS.contains(&config.effort.as_str())
            {
                return Err(Error::Protocol(
                    "reasoning effort is unsupported for the Codex model".into(),
                ));
            }
            // old saved settings used minimal before the model exposed its levels.
            if config.effort == "minimal" {
                "low".clone_into(&mut config.effort);
            }
        }
        let history_effort = crate::catalog::codex_effort_updates(&config.model).then(|| {
            // The pinned models that accept updates default to low.
            match config.effort.as_str() {
                "" | "auto" | "low" => ReasoningEffort::Low,
                "medium" => ReasoningEffort::Medium,
                "high" => ReasoningEffort::High,
                "xhigh" => ReasoningEffort::XHigh,
                "max" => ReasoningEffort::Max,
                _ => unreachable!("validated Codex effort"),
            }
        });
        let shared = crate::shared()?;
        Ok(Self {
            config,
            runtime: &shared.runtime,
            client: shared.codex.clone(),
            endpoint: "https://chatgpt.com/backend-api/codex/responses".into(),
            wall_time: SystemTime::now,
            owner: Mutex::default(),
            route: OnceLock::new(),
            budget: None,
            history_effort,
            sent: std::sync::Mutex::default(),
        })
    }
    #[cfg(test)]
    pub(crate) fn with_wall_time(mut self, wall_time: fn() -> SystemTime) -> Self {
        self.wall_time = wall_time;
        self
    }
    #[must_use]
    pub fn with_context_budget(mut self, budget: (usize, usize)) -> Self {
        self.budget = Some(budget);
        self
    }
    /// A loopback endpoint for deterministic integration tests.
    #[cfg(test)]
    pub(crate) fn with_test_endpoint(mut self, endpoint: &str) -> Result<Self, Error> {
        let url = url::Url::parse(endpoint)
            .map_err(|_| Error::Protocol("invalid test endpoint".into()))?;
        if !crate::config::safe_url(endpoint)
            || !url.host_str().is_some_and(|s| {
                s == "localhost" || s.parse::<std::net::IpAddr>().is_ok_and(|i| i.is_loopback())
            })
        {
            return Err(Error::Protocol(
                "test endpoint must use a loopback host".into(),
            ));
        }
        self.endpoint = endpoint.into();
        Ok(self)
    }
    #[cfg(test)]
    pub(crate) fn set_read_timeout(&mut self, timeout: Duration) {
        let _enter = self.runtime.enter();
        self.client = crate::client_builder()
            .read_timeout(timeout)
            .build()
            .unwrap();
    }
    pub fn body(&self, request: &Request) -> Result<Value, Error> {
        body(
            &self.config.model,
            &self.config.effort,
            self.history_effort.is_some(),
            request,
        )
    }
    /// The JSON a call sends for `request`: the encoding of `body`, with
    /// a compaction trigger when `compact`. It reuses the encoding of each
    /// message an earlier call of this provider sent unchanged, such as
    /// the history before a turn's newest tool results.
    pub fn encode(&self, request: &Request, compact: bool) -> Result<Vec<u8>, Error> {
        let envelope = envelope(
            &self.config.model,
            &self.config.effort,
            self.history_effort.is_some(),
            request,
        )?;
        self.encode_with_envelope(&envelope, request, compact)
    }
    fn encode_with_envelope(
        &self,
        envelope: &Value,
        request: &Request,
        compact: bool,
    ) -> Result<Vec<u8>, Error> {
        let mut sent = crate::lock(&self.sent);
        encode(
            &self.config.model,
            self.history_effort.is_some(),
            envelope,
            request,
            compact,
            &mut sent,
        )
    }
    fn credentials(&self, auth: &CodexAuth, cancel: &AtomicBool) -> Result<Credentials, Error> {
        let credentials = auth.credentials(false, cancel)?;
        let incoming = credentials.owner();
        let mut owner = crate::lock(&self.owner);
        if let Some(known) = owner.as_mut() {
            if !known.accept(incoming) {
                return Err(Error::Credentials(
                    "Codex login changed during this turn. Send a new message to start a new turn with the current login."
                        .into(),
                ));
            }
        } else {
            *owner = Some(incoming);
        }
        Ok(credentials)
    }
    async fn execute(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
        compact: bool,
    ) -> Result<Response, Error> {
        crate::check_cancel(cancel)?;
        let envelope = envelope(
            &self.config.model,
            &self.config.effort,
            self.history_effort.is_some(),
            request,
        )?;
        let auth = CodexAuth {
            codex_home: self.config.codex_home.clone(),
        };
        let credentials = self.credentials(&auth, cancel)?;
        let json = bytes::Bytes::from(self.encode_with_envelope(&envelope, request, compact)?);
        let images_left_out = images::images_left_out(request, None);
        let start = Instant::now();
        let limit = if compact {
            COMPACTION_MAX_ATTEMPTS
        } else {
            crate::MAX_ATTEMPTS
        };
        let compressed = if COMPRESS.load(Ordering::Relaxed) {
            compress(&json)?.map(bytes::Bytes::from)
        } else {
            None
        };
        let mut call = Call {
            codex: self,
            session: &request.session,
            compact,
            cancel,
            json,
            compressed,
            plain_resent: false,
            auth,
            credentials,
            retries: crate::Retries::of(request, limit).with_delay(retry_delay),
            stats: Stats::default(),
        };
        let mut usage = Usage::default();
        loop {
            let mut stream =
                Stream::new(&self.config.model, progress, start, compact, self.wall_time);
            let mut trace = Trace::default();
            let result = call.attempt(&mut stream, &mut trace).await;
            let attempt_usage = stream.usage;
            let reported = stream.reported;
            let observed = stream.observed;
            match result.and_then(|()| stream.into_response()) {
                Ok(mut response) => {
                    usage.add(response.usage);
                    response.usage = usage;
                    call.stats.first_output = response.stats.first_output;
                    // the service caches by the request's key, with no marks.
                    call.stats.cache = Some(Cache {
                        reported,
                        images_left_out,
                        breakpoints: Breakpoints::Unmarked,
                    });
                    response.stats = call.stats;
                    return Ok(response);
                }
                Err(error) => {
                    usage.add(attempt_usage);
                    call.recover(error, &trace, observed, progress)
                        .await
                        .map_err(|error| error.with_usage(usage))?;
                }
            }
        }
    }
}

/// One model call over all of its attempts.
struct Call<'a> {
    codex: &'a Codex,
    session: &'a str,
    compact: bool,
    cancel: &'a AtomicBool,
    /// The body, shared and not copied by each attempt's request.
    json: bytes::Bytes,
    compressed: Option<bytes::Bytes>,
    /// A refusal blamed the encoding, so the body went out again as plain
    /// JSON. Its success proves that the endpoint refuses compression.
    plain_resent: bool,
    auth: CodexAuth,
    credentials: Credentials,
    retries: crate::Retries,
    stats: Stats,
}

/// What the headers of an attempt's last response named.
#[derive(Default)]
struct Trace {
    request_id: Option<String>,
    route: Option<HeaderValue>,
}

impl Trace {
    fn of(response: &reqwest::Response) -> Self {
        let headers = response.headers();
        Self {
            request_id: crate::request_id(headers),
            route: headers
                .get(TURN_STATE_HEADER)
                .filter(|value| value.to_str().is_ok_and(|state| !state.is_empty()))
                .cloned(),
        }
    }
}

impl Call<'_> {
    fn request(&self, zstd: bool) -> reqwest::RequestBuilder {
        let codex = self.codex;
        let mut send = codex
            .client
            .post(&codex.endpoint)
            .bearer_auth(&self.credentials.token)
            .header("Accept", "text/event-stream")
            .header("Content-Type", "application/json")
            .header(
                "User-Agent",
                format!("cirocosta/ev/{}", codex.config.version),
            )
            .header("OpenAI-Beta", "responses=experimental")
            .header("originator", "ev")
            .header("chatgpt-account-id", &self.credentials.account)
            .header("session-id", self.session);
        if let Some(route) = codex.route.get() {
            send = send.header(TURN_STATE_HEADER, route.clone());
        }
        if self.compact {
            send = send.header("x-codex-beta-features", "remote_compaction_v2");
        }
        match &self.compressed {
            Some(compressed) if zstd => send
                .header("Content-Encoding", "zstd")
                .body(compressed.clone()),
            _ => send.body(self.json.clone()),
        }
    }

    /// Send the request and read its stream. It goes out again at once if
    /// the endpoint refuses only its encoding.
    async fn attempt(&mut self, stream: &mut Stream<'_>, trace: &mut Trace) -> Result<(), Error> {
        let mut zstd =
            self.compressed.is_some() && !self.plain_resent && COMPRESS.load(Ordering::Relaxed);
        loop {
            *trace = Trace::default();
            let response = tokio::select! {
                () = crate::cancelled(self.cancel) => return Err(Error::Cancelled),
                response = self.request(zstd).send() => response?,
            };
            let status = response.status();
            if self.plain_resent && status.is_success() {
                COMPRESS.store(false, Ordering::Relaxed);
            }
            *trace = Trace::of(&response);
            if status == StatusCode::OK {
                return self.read(response, stream, trace).await;
            }
            self.refused(response, zstd, stream).await?;
            zstd = false;
            self.credentials = self.codex.credentials(&self.auth, self.cancel)?;
        }
    }

    async fn read(
        &self,
        response: reqwest::Response,
        stream: &mut Stream<'_>,
        trace: &Trace,
    ) -> Result<(), Error> {
        if response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.starts_with("text/event-stream"))
        {
            return Err(Error::Protocol(
                "Codex did not return an event stream".into(),
            ));
        }
        if let Some(route) = &trace.route {
            self.codex.route.get_or_init(|| {
                let mut route = route.clone();
                route.set_sensitive(true);
                route
            });
        }
        sse::read(response, self.cancel, |data| stream.consume(data)).await
    }

    /// The error of a refusal, or `Ok` after the wait it asked for when plain
    /// JSON may be accepted in its place.
    async fn refused(
        &mut self,
        response: reqwest::Response,
        zstd: bool,
        stream: &mut Stream<'_>,
    ) -> Result<(), Error> {
        let status = response.status();
        let now = (self.codex.wall_time)();
        let advised = response
            .headers()
            .get_all(RETRY_AFTER)
            .iter()
            .filter_map(|hint| parse_retry_after(hint.to_str().ok()?, now))
            .max();
        let delay = advised.unwrap_or_default();
        let can_resend = delay <= crate::RATE_LIMIT_MAX_DELAY;
        // a 415 conclusively rejects the encoding, even when no resend follows.
        let unsupported_encoding = zstd && status == StatusCode::UNSUPPORTED_MEDIA_TYPE;
        if unsupported_encoding {
            COMPRESS.store(false, Ordering::Relaxed);
        }
        let (value, bad_encoding) = if unsupported_encoding && can_resend {
            // the status alone is enough to attempt plain JSON.
            drop(response);
            (Value::Null, false)
        } else {
            let body = crate::refusal_bytes(response, self.cancel).await?;
            let value = serde_json::from_slice(&body).unwrap_or_default();
            let bad_encoding =
                zstd && status == StatusCode::BAD_REQUEST && encoding_refused(&value, &body);
            (value, bad_encoding)
        };
        if !(can_resend && (unsupported_encoding || bad_encoding)) {
            // only a bad request can refuse context; a 5xx may still carry that code.
            return Err(crate::fault_with_context(
                status.as_u16(),
                &value,
                advised,
                status == StatusCode::BAD_REQUEST && !bad_encoding,
            ));
        }
        self.plain_resent |= bad_encoding;
        // encoding negotiation uses no model attempt, but it
        // must wait for server advice before sending plain.
        if !delay.is_zero() {
            (stream.progress)(Progress::Retry {
                attempt: self.retries.sent + self.retries.unsent + 1,
                delay,
                error: format!(
                    "HTTP {} rejected the compressed request; resend as plain JSON",
                    status.as_u16()
                ),
                limit: (self.retries.unsent == 0).then_some(self.retries.limit),
                reason: ev_protocol::RetryReason::Http(status.as_u16()),
            });
            self.stats.retry_wait += crate::wait_retry(delay, self.cancel).await?;
        }
        Ok(())
    }

    /// Wait until another attempt may follow `error`, or return the error
    /// that ends the call. `observed` is whether the attempt had output.
    async fn recover(
        &mut self,
        error: Error,
        trace: &Trace,
        observed: bool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), Error> {
        let error = self.mask(error, trace);
        // a context refusal after output must not trigger session compaction.
        if observed && !self.compact && matches!(error.cause(), Error::ContextLimit(_)) {
            return Err(Error::Protocol(format!(
                "Codex completion failed after output: {error}"
            )));
        }
        if matches!(&error, Error::Provider { status: 401, .. }) {
            // the codex cli owns its login; ev cannot refresh it.
            return Err(self
                .auth
                .credentials(true, self.cancel)
                .err()
                .unwrap_or(error));
        }
        self.retries
            .retry(error, progress, self.cancel, &mut self.stats)
            .await?;
        self.credentials = self.codex.credentials(&self.auth, self.cancel)?;
        Ok(())
    }

    /// `error` with its request id, and without the call's secrets.
    fn mask(&self, error: Error, trace: &Trace) -> Error {
        let error = crate::with_request_id(error, trace.request_id.as_deref());
        let routes = [self.codex.route.get(), trace.route.as_ref()];
        routes
            .into_iter()
            .flatten()
            .filter_map(|route| route.to_str().ok())
            .fold(
                crate::chat::mask(error, &self.credentials.token),
                crate::chat::mask,
            )
    }
}
impl Provider for Codex {
    fn model(&self) -> &str {
        &self.config.model
    }
    fn supports_commentary_phase(&self) -> bool {
        true
    }
    fn supports_native_replay(&self) -> bool {
        true
    }
    fn history_effort(&self) -> Option<ReasoningEffort> {
        self.history_effort
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        self.runtime
            .block_on(self.execute(request, cancel, progress, false))
    }
    fn compact(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        self.runtime
            .block_on(self.execute(request, cancel, progress, true))
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        self.budget.or_else(|| {
            Some(crate::catalog::budget(
                &self.config.home,
                "codex",
                "codex",
                &self.config.model,
            ))
        })
    }
    fn replay_size(&self, message: &Message) -> usize {
        message
            .replay
            .as_ref()
            .filter(|r| {
                r.model == self.config.model && ["", "codex"].contains(&r.provider.as_str())
            })
            .map_or(0, |r| {
                r.items
                    .iter()
                    .filter(|i| {
                        matches!(
                            i["type"].as_str(),
                            Some("compaction" | "compaction_summary")
                        )
                    })
                    .map(crate::replay_item_size)
                    .sum()
            })
    }
}
fn encoding_refused(value: &Value, body: &[u8]) -> bool {
    let error = value.get("error").unwrap_or(value);
    match error["code"].as_str() {
        Some(
            "unsupported_content_encoding" | "invalid_content_encoding" | "decompression_failed",
        ) => {
            return true;
        }
        Some("invalid_model" | "model_not_found") => return false,
        _ => {}
    }
    if let Some(param) = error["param"].as_str() {
        if param.eq_ignore_ascii_case("model") {
            return false;
        }
        if param.eq_ignore_ascii_case("content-encoding") {
            return true;
        }
    }
    let message = error["message"].as_str().or_else(|| value.as_str());
    let message = if value.is_null() {
        std::str::from_utf8(body).ok()
    } else {
        message
    };
    message.is_some_and(|message| {
        let message = message.trim().to_ascii_lowercase();
        [
            "unsupported content-encoding",
            "unsupported content encoding",
            "invalid content-encoding",
            "invalid content encoding",
        ]
        .iter()
        .any(|prefix| message.starts_with(prefix))
            || [
                "could not decompress",
                "failed to decompress",
                "cannot decompress",
            ]
            .iter()
            .any(|prefix| message.starts_with(prefix))
                && (message.contains("body") || message.contains("zstd"))
    })
}

fn retry_delay(attempt: usize, error: &Error) -> Option<Duration> {
    match error {
        // these capacity denials require server advice; a blind retry can keep hitting the same limit.
        Error::Provider {
            status: 0 | 503,
            code,
            retry_after,
            ..
        } if matches!(
            code.as_str(),
            "policy_capacity_unavailable" | "server_is_overloaded"
        ) =>
        {
            retry_after.filter(|hint| *hint <= crate::RATE_LIMIT_MAX_DELAY)
        }
        _ => {
            let delay = crate::retry_delay(attempt, error)?;
            // the shared policy caps delays. do not dispatch before valid
            // advice just because this call cannot wait that long.
            if let Error::Provider {
                retry_after: Some(hint),
                ..
            } = error
                && *hint > delay
            {
                return None;
            }
            Some(delay)
        }
    }
}

fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    // streamed advice must be valid field text before trimming HTTP whitespace.
    if !value
        .bytes()
        .all(|byte| byte == b'\t' || (b' '..=b'~').contains(&byte))
    {
        return None;
    }
    let value = value.trim_matches([' ', '\t']);
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        // an unrepresentably large bound is still above any retry budget.
        return Some(value.parse().map_or(Duration::MAX, Duration::from_secs));
    }
    Some(
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .unwrap_or_default(),
    )
}

fn stream_retry_after(value: &Value, now: SystemTime) -> Option<Duration> {
    let error = value.get("error").unwrap_or(value);
    error
        .get("headers")?
        .as_object()?
        .iter()
        .filter_map(|(name, value)| {
            if !name.eq_ignore_ascii_case(RETRY_AFTER.as_str()) {
                return None;
            }
            if let Some(hint) = value.as_str() {
                return parse_retry_after(hint, now);
            }
            value.as_u64().map(Duration::from_secs).or_else(|| {
                // serde represents JSON numbers above u64 as floats.
                let seconds = value.as_f64()?;
                (seconds.is_sign_positive() && Duration::try_from_secs_f64(seconds).is_err())
                    .then_some(Duration::MAX)
            })
        })
        .max()
}

fn body(model: &str, effort: &str, typed: bool, request: &Request) -> Result<Value, Error> {
    let mut body = envelope(model, effort, typed, request)?;
    let mut input = Vec::new();
    let mut images = Budget::new(request);
    for message in images::messages(request) {
        let left_out = images.left_out(&message);
        items(model, typed, &message, left_out, &images, &mut input)?;
    }
    body["input"] = Value::Array(input);
    body["tools"] = serde_json::to_value(tools(request))?;
    Ok(body)
}
/// The tools of a request, borrowed, with their keys in the order of a
/// `Value`: every call sends them, and a copy of each schema is many maps.
fn tools(request: &Request) -> Vec<impl Serialize> {
    #[derive(Serialize)]
    struct Tool<'a> {
        description: &'a str,
        name: &'a str,
        parameters: &'a Value,
        strict: bool,
        r#type: &'a str,
    }
    let tools = request.tools.iter();
    tools
        .map(|tool| Tool {
            description: &tool.description,
            name: &tool.name,
            parameters: &tool.parameters,
            strict: false,
            r#type: "function",
        })
        .collect()
}
/// The zstd body a call sends for `json`, if it is worth compressing.
pub fn compress(json: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    if json.len() < COMPRESS_FROM {
        return Ok(None);
    }
    #[cfg(test)]
    COMPRESSION_ATTEMPTS.set(COMPRESSION_ATTEMPTS.get() + 1);
    // level 1 compresses a 15 MiB body in 9 ms instead of 11-14 ms at
    // level 3, for 1.5% more bytes; a reused context saved nothing.
    zstd::bulk::compress(json, 1).map(Some).map_err(Error::Io)
}
/// The body without its input and its tools, which go where those are null.
fn envelope(model: &str, effort: &str, typed: bool, request: &Request) -> Result<Value, Error> {
    let output_limit = request.output_limit()?;
    let key = if request.cache_key.is_empty() {
        &request.session
    } else {
        &request.cache_key
    };
    let instructions = if request.instructions.is_empty() {
        "You are a helpful coding assistant."
    } else {
        &request.instructions
    };
    let mut body = json!({
        "model": model,
        "prompt_cache_key": key,
        "instructions": instructions,
        "input": null,
        "store": false,
        "stream": true,
        "parallel_tool_calls": true,
        "include": ["reasoning.encrypted_content"],
        "tools": null,
    });
    if typed && let Some(base) = request.reasoning_base {
        body["reasoning"] = json!({"effort":base,"summary":"auto"});
    } else if !effort.is_empty() && effort != "auto" {
        body["reasoning"] = json!({"effort":effort,"summary":"auto"});
    }
    if let Some(limit) = output_limit {
        body["max_output_tokens"] = json!(limit);
    }
    Ok(body)
}
/// The input items of one message of `images::messages`, without its first
/// `left_out` images. Whether every other image could be read.
fn items(
    model: &str,
    typed: bool,
    message: &Message,
    left_out: usize,
    images: &Budget,
    input: &mut Vec<Value>,
) -> Result<bool, Error> {
    let complete = message_items(model, message, left_out, images, input)?;
    if typed && let Some(effort) = message.reasoning_effort {
        input.push(json!({"type":"configuration_update","reasoning":{"effort":effort}}));
    }
    Ok(complete)
}

fn message_items(
    model: &str,
    message: &Message,
    left_out: usize,
    images: &Budget,
    input: &mut Vec<Value>,
) -> Result<bool, Error> {
    let replay = message.replay.as_ref().filter(|r| {
        r.model == model && ["", "codex", "codex-output"].contains(&r.provider.as_str())
    });
    let full = replay.is_some_and(|r| r.provider == "codex-output" && message.role == "assistant");
    if let Some(replay) = replay {
        for raw in &replay.items {
            if raw["type"] == "configuration_update" {
                continue;
            }
            let mut raw = raw.clone();
            if let Some(metadata) = raw
                .get_mut("internal_chat_message_metadata_passthrough")
                .and_then(Value::as_object_mut)
            {
                // keep the producer's token count in the capture only.
                metadata.remove("content_token_count");
            }
            if full
                && raw["type"] == "function_call"
                && raw.get("arguments").is_none()
                && let Some(call) = message
                    .tool_calls
                    .iter()
                    .find(|c| raw["call_id"].as_str() == Some(c.id.as_str()))
            {
                raw["arguments"] = Value::String(serde_json::to_string(&call.arguments)?);
            }
            input.push(raw);
        }
    }
    if full {
        return Ok(true);
    }
    if message.role == "tool" {
        input.push(json!({"type":"function_call_output","call_id":message.tool_call_id,"output":message.text}));
        return Ok(true);
    }
    let Parts {
        values: content,
        complete,
    } = images.parts(message, left_out, false, None, model);
    if !content.is_empty() {
        let mut value = json!({"type":"message","role":message.role});
        value["content"] = Value::Array(content);
        if !message.phase.is_empty() {
            value["phase"] = json!(message.phase);
        }
        input.push(value);
    }
    let argument_overrides = replay
        .filter(|r| r.provider == "codex")
        .map_or(&[][..], |r| r.argument_overrides.as_slice());
    for call in &message.tool_calls {
        let arguments = if let Some((_, arguments)) =
            argument_overrides.iter().find(|(id, _)| id == &call.id)
        {
            std::borrow::Cow::Borrowed(arguments.as_str())
        } else {
            std::borrow::Cow::Owned(serde_json::to_string(&call.arguments)?)
        };
        input.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":arguments}));
    }
    Ok(complete)
}
/// What an earlier call of the provider sent for one message of
/// `images::messages`, which a call sends again while the message is
/// equal and leaves out as many of its images, which depends on the images
/// after it. A message with an image that could not be read has none.
pub(crate) struct Encoded {
    /// Shared with the request that sent it, so a later request holding the
    /// same `Arc` reuses it without comparing.
    pub(crate) message: Arc<Message>,
    /// Its items in the request, encoded and joined by commas.
    pub(crate) items: Vec<u8>,
    /// How many of its images, the earliest, are notes in `items`.
    pub(crate) left_out: usize,
    /// Only shown images need a reader. Never retain the reader itself.
    pub(crate) reader: Option<std::sync::Weak<dyn crate::BlobReader>>,
    /// An image-only chat message can have a note that takes a breakpoint.
    pub(crate) image_note: bool,
}
impl Encoded {
    pub(crate) fn available(&self, request: &Request) -> bool {
        let Some(previous) = &self.reader else {
            return true;
        };
        request.blobs.as_ref().is_some_and(|reader| {
            previous.ptr_eq(&Arc::downgrade(reader))
                && self.message.attachments[self.left_out..]
                    .iter()
                    .all(|image| reader.can_reuse(&image.r#ref))
        })
    }
}
/// What `sent` holds for `message` at `index`, if a request leaving out
/// `left_out` of its images sends the same again.
pub(crate) fn reused<'a>(
    sent: &'a [Option<Encoded>],
    index: usize,
    message: &Arc<Message>,
    left_out: usize,
) -> Option<&'a Encoded> {
    sent.get(index)
        .and_then(Option::as_ref)
        .filter(|sent| sent.left_out == left_out)
        .filter(|sent| Arc::ptr_eq(&sent.message, message) || *sent.message == **message)
}
/// Room for the JSON of `request` with the messages in `sent`.
pub(crate) fn capacity(request: &Request, sent: &[Option<Encoded>]) -> usize {
    // allow for the fixed fields and roughly a KiB of schema per tool.
    // counting the exact JSON here would serialize the envelope twice.
    let tools = request
        .tools
        .iter()
        .map(|tool| tool.description.len() + 1024)
        .sum::<usize>();
    let cached = sent
        .iter()
        .flatten()
        .map(|e| e.items.len() + 1)
        .sum::<usize>();
    // a new tool result can otherwise double a multi-MiB cached body.
    // allow some room for JSON escapes. projected tool images can shift
    // the cache positions, so this is only a capacity hint.
    let appended = request
        .messages
        .iter()
        .skip(sent.len())
        .map(|message| message.text.len())
        .sum::<usize>();
    512 + request.instructions.len() + tools + cached + appended + appended / 8
}
/// The JSON of `body(request)`, followed by a compaction trigger when
/// `compact`, as `serde_json::to_vec` writes it, reusing what `sent`
/// holds for each message equal to the one before at its position.
fn encode(
    model: &str,
    typed: bool,
    envelope: &Value,
    request: &Request,
    compact: bool,
    sent: &mut Vec<Option<Encoded>>,
) -> Result<Vec<u8>, Error> {
    let mut json = Vec::with_capacity(capacity(request, sent));
    let mut first = true;
    json.push(b'{');
    for (key, value) in envelope.as_object().expect("the body is an object") {
        if !std::mem::take(&mut first) {
            json.push(b',');
        }
        serde_json::to_writer(&mut json, key)?;
        json.push(b':');
        if key == "tools" {
            serde_json::to_writer(&mut json, &tools(request))?;
            continue;
        }
        if key != "input" {
            serde_json::to_writer(&mut json, value)?;
            continue;
        }
        json.push(b'[');
        let start = json.len();
        let mut images = Budget::new(request);
        let mut index = 0;
        for message in images::messages(request) {
            let left_out = images.left_out(&message);
            if let Some(sent) =
                reused(sent, index, &message, left_out).filter(|entry| entry.available(request))
            {
                join(&mut json, start, &sent.items);
            } else {
                let mut values = Vec::new();
                let complete = items(model, typed, &message, left_out, &images, &mut values)?;
                // write straight into the request. cache just the item's
                // bytes, excluding any comma after the preceding message.
                if !values.is_empty() && json.len() > start {
                    json.push(b',');
                }
                let offset = json.len();
                for value in &values {
                    if json.len() > offset {
                        json.push(b',');
                    }
                    serde_json::to_writer(&mut json, value)?;
                }
                let entry = complete.then(|| Encoded {
                    reader: images.reader(&message, left_out, None),
                    image_note: false,
                    message,
                    items: json[offset..].to_vec(),
                    left_out,
                });
                if index < sent.len() {
                    sent[index] = entry;
                } else {
                    sent.push(entry);
                }
            }
            index += 1;
        }
        sent.truncate(index);
        if compact {
            join(
                &mut json,
                start,
                &serde_json::to_vec(&json!({"type":"compaction_trigger"}))?,
            );
        }
        json.push(b']');
    }
    json.push(b'}');
    Ok(json)
}
/// Append encoded items to an array whose items begin at `start`.
fn join(json: &mut Vec<u8>, start: usize, items: &[u8]) {
    if items.is_empty() {
        return;
    }
    if json.len() > start {
        json.push(b',');
    }
    json.extend_from_slice(items);
}
#[derive(Default)]
struct Item {
    value: Option<Value>,
    complete: bool,
    arguments: String,
    parts: BTreeMap<u64, String>,
    unindexed_part: Option<String>,
}
impl Item {
    fn into_replay(self, full: bool, overrides: &mut Vec<(String, String)>) -> Option<Value> {
        let mut value = self.value?;
        if self.complete && (full || value["type"] == "reasoning") {
            return Some(value);
        }
        if value["type"] == "function_call"
            && let Some(Value::String(arguments)) = value.get_mut("arguments").map(Value::take)
            && let Value::String(id) = value["call_id"].take()
        {
            overrides.push((id, arguments));
        }
        None
    }
    fn has_deltas(&self) -> bool {
        !self.parts.is_empty() || self.unindexed_part.is_some()
    }
    fn append_text(&self, text: &mut String) -> Result<(), Error> {
        let content = self
            .value
            .as_ref()
            .and_then(|item| item["content"].as_array());
        if let Some(part) = &self.unindexed_part {
            let has_positional_text = content.is_some_and(|parts| {
                parts.iter().any(|part| {
                    ["text", "refusal"]
                        .iter()
                        .any(|key| part[key].as_str().is_some_and(|text| !text.is_empty()))
                })
            });
            if !self.parts.is_empty() || has_positional_text {
                return Err(Error::Protocol(
                    "Codex text deltas mix indexed and unindexed parts".into(),
                ));
            }
            text.push_str(part);
            return Ok(());
        }
        let mut deltas = self.parts.iter().peekable();
        if let Some(parts) = content {
            for (index, part) in parts.iter().enumerate() {
                if let Some((_, delta)) =
                    deltas.next_if(|(part_index, _)| **part_index == index as u64)
                {
                    text.push_str(delta);
                } else {
                    text.push_str(part["text"].as_str().unwrap_or_default());
                    text.push_str(part["refusal"].as_str().unwrap_or_default());
                }
            }
        }
        text.extend(deltas.map(|(_, delta)| delta.as_str()));
        Ok(())
    }
}
fn check_output_index(index: usize) -> Result<(), Error> {
    if index >= 256 {
        return Err(Error::Protocol("Codex output index exceeds limit".into()));
    }
    Ok(())
}
#[allow(clippy::struct_excessive_bools)] // independent protocol bookkeeping, output and mode flags.
struct Stream<'a> {
    model: &'a str,
    progress: &'a mut dyn FnMut(Progress),
    items: BTreeMap<usize, Item>,
    // older streams omit the indexes needed to associate deltas with an item.
    legacy_text: String,
    usage: Usage,
    /// Whether `usage` counted the cache.
    reported: CacheReported,
    observed: bool,
    complete: bool,
    thinking: bool,
    start: Instant,
    wall_time: fn() -> SystemTime,
    first: Option<Duration>,
    compact: bool,
    /// The stream's total bytes and events, both bounded.
    bytes: usize,
    events: usize,
}
impl<'a> Stream<'a> {
    fn new(
        model: &'a str,
        progress: &'a mut dyn FnMut(Progress),
        start: Instant,
        compact: bool,
        wall_time: fn() -> SystemTime,
    ) -> Self {
        Self {
            model,
            progress,
            items: BTreeMap::new(),
            legacy_text: String::new(),
            usage: Usage::default(),
            reported: CacheReported::default(),
            observed: false,
            complete: false,
            thinking: false,
            start,
            wall_time,
            first: None,
            compact,
            bytes: 0,
            events: 0,
        }
    }
    fn thinking(&mut self) {
        if !self.thinking {
            self.thinking = true;
            (self.progress)(Progress::Thinking);
        }
    }
    fn note_output(&mut self) {
        self.observed = true;
        self.first.get_or_insert_with(|| self.start.elapsed());
    }
    fn item(&mut self, index: usize, mut value: Value, complete: bool) -> Result<(), Error> {
        check_output_index(index)?;
        let Some(object) = value.as_object_mut() else {
            return Err(Error::Protocol("invalid Codex output item".into()));
        };
        if object
            .get("arguments")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() > 4 << 20)
        {
            return Err(Error::Protocol(
                "function arguments exceed byte limit".into(),
            ));
        }
        let arguments = if object.get("type").and_then(Value::as_str) == Some("function_call")
            && let Some(Value::String(arguments)) = object.remove("arguments")
        {
            arguments
        } else {
            String::new()
        };
        let kind = value["type"].as_str();
        let output = match kind {
            Some("reasoning" | "function_call") => true,
            Some("message") => value["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| {
                    ["text", "refusal"]
                        .iter()
                        .any(|kind| part[*kind].as_str().is_some_and(|text| !text.is_empty()))
                })
            }),
            _ => false,
        };
        let reasoning_started = !complete && kind == Some("reasoning");
        let item = self.items.entry(index).or_default();
        if !complete && item.complete {
            return Ok(());
        }
        if complete || kind != Some("message") {
            item.parts.clear();
            item.unindexed_part = None;
        }
        item.value = Some(value);
        item.complete = complete;
        item.arguments = arguments;
        // an item envelope counts for timing even before visible content.
        self.first.get_or_insert_with(|| self.start.elapsed());
        if output {
            self.observed = true;
        }
        if reasoning_started {
            self.thinking();
        }
        Ok(())
    }
    fn text_delta(&mut self, value: &Value, delta: &str) -> Result<(), Error> {
        if let Some(output) = value.get("output_index") {
            let output = output
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .ok_or_else(|| Error::Protocol("invalid Codex output index".into()))?;
            check_output_index(output)?;
            let item = self.items.entry(output).or_default();
            if item.complete
                || item
                    .value
                    .as_ref()
                    .is_some_and(|value| value["type"] != "message")
            {
                // finished items and known non-message items cannot accept text.
                return Ok(());
            }
            let part = match value.get("content_index") {
                Some(content) => {
                    let content = content
                        .as_u64()
                        .ok_or_else(|| Error::Protocol("invalid Codex content index".into()))?;
                    item.parts.entry(content).or_default()
                }
                None => item.unindexed_part.get_or_insert_with(String::new),
            };
            part.push_str(delta);
        } else {
            self.legacy_text.push_str(delta);
        }
        self.note_output();
        (self.progress)(Progress::Text(delta.into()));
        Ok(())
    }
    fn consume(&mut self, data: &[u8]) -> Result<bool, Error> {
        self.bytes += data.len();
        self.events += 1;
        if self.bytes > 64 << 20 || self.events > 100_000 {
            return Err(Error::Protocol("Codex stream exceeds limit".into()));
        }
        let mut value = sse::event(data)?;
        let kind = value["type"]
            .as_str()
            .ok_or_else(|| Error::Protocol("missing Codex event type".into()))?;
        match kind {
            "response.output_text.delta" | "response.refusal.delta" => {
                if let Some(delta) = value["delta"].as_str().filter(|delta| !delta.is_empty()) {
                    self.text_delta(&value, delta)?;
                }
            }
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                self.note_output();
                self.thinking();
                if let Some(delta) = value["delta"].as_str()
                    && !delta.is_empty()
                {
                    (self.progress)(Progress::Reasoning(delta.into()));
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                let index = value["output_index"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| Error::Protocol("missing Codex output index".into()))?;
                let complete = kind == "response.output_item.done";
                self.item(index, value["item"].take(), complete)?;
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                self.record_arguments(&value, kind)?;
            }
            "response.completed" => {
                (self.usage, self.reported) = usage(&value["response"]["usage"]);
                if let Some(output) = value["response"].get_mut("output") {
                    self.items.clear();
                    self.legacy_text.clear();
                    if !output.is_null() {
                        for (index, item) in output
                            .as_array_mut()
                            .ok_or_else(|| Error::Protocol("invalid Codex terminal output".into()))?
                            .iter_mut()
                            .enumerate()
                        {
                            self.item(index, item.take(), true)?;
                        }
                    }
                }
                self.complete = true;
                return Ok(true);
            }
            "response.failed" | "response.incomplete" | "error" => {
                let reported_usage = if value["response"]["usage"].is_null() && kind == "error" {
                    &value["usage"]
                } else {
                    &value["response"]["usage"]
                };
                (self.usage, self.reported) = usage(reported_usage);
                let fault = if value["response"]["error"].is_null() {
                    &value
                } else {
                    &value["response"]["error"]
                };
                if kind == "response.incomplete" {
                    return Err(Error::Protocol(format!(
                        "Codex response incomplete: {}",
                        value["response"]["incomplete_details"]["reason"]
                    )));
                }
                let mut error =
                    crate::fault(0, fault, stream_retry_after(fault, (self.wall_time)()));
                error = crate::with_request_id(error, value["request_id"].as_str());
                return Err(error);
            }
            _ => {}
        }
        Ok(false)
    }
    fn record_arguments(&mut self, value: &Value, kind: &str) -> Result<(), Error> {
        let index = value["output_index"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::Protocol("missing Codex output index".into()))?;
        let item = self
            .items
            .get_mut(&index)
            .filter(|i| {
                i.value
                    .as_ref()
                    .is_some_and(|value| value["type"] == "function_call")
            })
            .ok_or_else(|| Error::Protocol("function arguments have no preceding call".into()))?;
        if kind == "response.function_call_arguments.done" {
            item.arguments = value["arguments"].as_str().unwrap_or_default().into();
        } else {
            item.arguments
                .push_str(value["delta"].as_str().unwrap_or_default());
        }
        if item.arguments.len() > 4 << 20 {
            return Err(Error::Protocol(
                "function arguments exceed byte limit".into(),
            ));
        }
        Ok(())
    }
    fn into_compaction_response(self) -> Result<Response, Error> {
        let mut checkpoint = None;
        for item in self.items.into_values() {
            let Some(value) = item.value else { continue };
            match value["type"].as_str() {
                Some("message" | "reasoning") => {}
                Some("compaction" | "compaction_summary") => {
                    if checkpoint.is_some()
                        || value["encrypted_content"]
                            .as_str()
                            .is_none_or(|v| v.trim().is_empty())
                    {
                        return Err(Error::Protocol(
                            "Codex compaction requires exactly one valid encrypted checkpoint"
                                .into(),
                        ));
                    }
                    checkpoint = Some(value);
                }
                _ => {
                    return Err(Error::Protocol(
                        "Codex compaction returned unexpected output item".into(),
                    ));
                }
            }
        }
        let checkpoint = checkpoint.ok_or_else(|| {
            Error::Protocol("Codex compaction requires exactly one completed checkpoint".into())
        })?;
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                replay: Some(Replay {
                    provider: "codex".into(),
                    model: self.model.into(),
                    items: vec![checkpoint],
                    ..Replay::default()
                }),
                ..Message::default()
            },
            usage: self.usage,
            stats: Stats::default(),
        })
    }
    fn into_response(mut self) -> Result<Response, Error> {
        if !self.complete {
            return Err(Error::Protocol(
                "Codex stream has no terminal response".into(),
            ));
        }
        if self.compact {
            return self.into_compaction_response();
        }
        let mut message = Message {
            role: "assistant".into(),
            ..Message::default()
        };
        let completed_message = self.items.values().any(|item| {
            item.complete
                && item
                    .value
                    .as_ref()
                    .is_some_and(|value| value["type"] == "message")
        });
        let mut full = !self.items.is_empty();
        for item in self.items.values_mut() {
            full &= item.complete;
            let Some(value) = &mut item.value else {
                item.append_text(&mut message.text)?;
                // text without a message frame has no phase of its own.
                message.phase.clear();
                continue;
            };
            match value["type"].as_str() {
                Some("message") => {
                    message.phase = value["phase"].as_str().unwrap_or_default().into();
                    if completed_message || item.has_deltas() {
                        item.append_text(&mut message.text)?;
                    }
                }
                Some("function_call") => {
                    let arguments = serde_json::from_str(&item.arguments).map_err(|_| {
                        Error::Protocol("Codex function arguments are invalid JSON".into())
                    })?;
                    let id = value["call_id"].as_str().unwrap_or_default();
                    let name = value["name"].as_str().unwrap_or_default();
                    // replay finds a call's arguments by its id.
                    if id.is_empty()
                        || name.is_empty()
                        || message.tool_calls.iter().any(|call| call.id == id)
                    {
                        return Err(Error::Protocol(
                            "Codex tool calls require unique IDs and nonempty names".into(),
                        ));
                    }
                    let call = ToolCall {
                        id: id.into(),
                        name: name.into(),
                        arguments,
                    };
                    // only store arguments that replay cannot reconstruct exactly.
                    if serde_json::to_string(&call.arguments)? != item.arguments {
                        value["arguments"] = Value::String(std::mem::take(&mut item.arguments));
                    }
                    message.tool_calls.push(call);
                }
                _ => {}
            }
        }
        if !completed_message {
            if message.text.is_empty() {
                message.text = self.legacy_text;
            } else {
                message.text.push_str(&self.legacy_text);
            }
        }
        full &= completed_message || message.text.is_empty();
        let mut argument_overrides = Vec::new();
        let items: Vec<_> = self
            .items
            .into_values()
            .filter_map(|item| item.into_replay(full, &mut argument_overrides))
            .collect();
        if !items.is_empty() || !argument_overrides.is_empty() {
            message.replay = Some(Replay {
                provider: if full { "codex-output" } else { "codex" }.into(),
                model: self.model.into(),
                items,
                argument_overrides,
            });
        }
        Ok(Response {
            message,
            usage: self.usage,
            stats: Stats {
                first_output: self.first.unwrap_or_default(),
                ..Stats::default()
            },
        })
    }
}
/// The usage of a terminal event, and whether it counted the cache.
fn usage(value: &Value) -> (Usage, CacheReported) {
    let details = &value["input_tokens_details"];
    let cached = details["cached_tokens"].as_i64();
    let written = details["cache_write_tokens"].as_i64();
    let usage = Usage {
        input_tokens: value["input_tokens"].as_i64().unwrap_or_default(),
        output_tokens: value["output_tokens"].as_i64().unwrap_or_default(),
        cached_input_tokens: cached.unwrap_or_default(),
        cache_write_tokens: written.unwrap_or_default(),
        reasoning_tokens: value["output_tokens_details"]["reasoning_tokens"]
            .as_i64()
            .unwrap_or_default(),
        ..Usage::default()
    };
    let reported = CacheReported {
        read: cached.is_some(),
        write: written.is_some(),
    };
    (usage, reported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_distinguishes_nonnegative_delays_from_malformed_values() {
        let before_date = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_776);
        for date in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            assert_eq!(
                parse_retry_after(date, before_date),
                Some(Duration::from_secs(1))
            );
            assert_eq!(
                parse_retry_after(date, before_date + Duration::from_secs(2)),
                Some(Duration::ZERO)
            );
        }
        assert_eq!(parse_retry_after(" 0 ", before_date), Some(Duration::ZERO));
        assert_eq!(
            parse_retry_after("120", before_date),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            parse_retry_after("18446744073709551616", before_date),
            Some(Duration::MAX)
        );
        for invalid in [
            "",
            "-1",
            "+1",
            "1.5",
            "soon",
            "Sun, 32 Nov 1994 08:49:37 GMT",
        ] {
            assert_eq!(parse_retry_after(invalid, before_date), None, "{invalid}");
        }
    }
    use crate::{Attachment, Replay};

    /// What a fresh build sends: the encoding of `body`.
    fn fresh(request: &Request, compact: bool) -> Vec<u8> {
        let mut body = body("gpt-test", "high", false, request).unwrap();
        if compact {
            body["input"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"compaction_trigger"}));
        }
        serde_json::to_vec(&body).unwrap()
    }

    #[test]
    fn appending_a_tool_result_does_not_double_a_cached_request() {
        let mut request = Request {
            messages: vec![Arc::new(Message {
                role: "user".into(),
                text: "a".repeat(1 << 20),
                ..Message::default()
            })],
            ..Request::default()
        };
        let mut sent = Vec::new();
        let envelope = envelope("gpt-test", "high", false, &request).unwrap();
        encode("gpt-test", false, &envelope, &request, false, &mut sent).unwrap();
        request.messages.push(Arc::new(Message {
            role: "tool".into(),
            tool_call_id: "c1".into(),
            text: "line 1234\n".repeat(5120),
            ..Message::default()
        }));
        let bytes = encode("gpt-test", false, &envelope, &request, false, &mut sent).unwrap();
        assert_eq!(bytes, fresh(&request, false));
        assert!(
            bytes.capacity() < bytes.len() + (64 << 10),
            "capacity {} for {} bytes",
            bytes.capacity(),
            bytes.len()
        );
    }

    #[test]
    fn encoding_reuses_only_equal_messages_and_matches_a_fresh_body() {
        let text = |role: &str, text: &str| Message {
            role: role.into(),
            text: text.into(),
            ..Message::default()
        };
        let image = |name: &str| Attachment {
            r#ref: "0".repeat(64),
            name: name.into(),
            mime: "image/png".into(),
            size: 1,
            ..Attachment::default()
        };
        let call = Message {
            role: "assistant".into(),
            phase: "commentary".into(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "shell".into(),
                arguments: json!({"command":"ls","é":"\u{0}"}),
            }],
            ..Message::default()
        };
        let replayed = Message {
            role: "assistant".into(),
            text: "seen".into(),
            tool_calls: call.tool_calls.clone(),
            replay: Some(Replay {
                provider: "codex-output".into(),
                model: "gpt-test".into(),
                items: vec![json!({"type":"function_call","call_id":"c1","name":"shell"})],
                ..Replay::default()
            }),
            ..Message::default()
        };
        let result = Message {
            role: "tool".into(),
            tool_call_id: "c1".into(),
            text: "out".into(),
            attachments: vec![image("shot")],
            ..Message::default()
        };
        let mut request = Request {
            session: "s".into(),
            instructions: "be brief".into(),
            messages: [
                text("user", "hello"),
                call.clone(),
                result.clone(),
                replayed,
                text("user", "next"),
            ]
            .map(Arc::new)
            .into(),
            ..Request::default()
        };
        let mut sent = Vec::new();
        let mut check = |request: &Request, compact: bool| {
            let envelope = envelope("gpt-test", "high", false, request).unwrap();
            let encoded =
                encode("gpt-test", false, &envelope, request, compact, &mut sent).unwrap();
            assert_eq!(
                String::from_utf8(encoded).unwrap(),
                String::from_utf8(fresh(request, compact)).unwrap()
            );
        };
        check(&request, false);
        check(&request, false);
        // a call appends results; compaction sends the same history.
        request.messages.push(Arc::new(call.clone()));
        request.messages.push(Arc::new(result));
        check(&request, false);
        check(&request, true);
        // an earlier message changes in place, keeping its size; the
        // encoder's shared copy makes this a new message.
        Arc::make_mut(&mut request.messages[0]).text = "hallo".into();
        check(&request, false);
        Arc::make_mut(&mut request.messages[1]).tool_calls[0].arguments =
            json!({"command":"la","é":"\u{0}"});
        check(&request, false);
        // messages shift, and enough images arrive to age the first.
        request.messages.remove(0);
        for n in 0..9 {
            request.messages.push(Arc::new(Message {
                attachments: vec![image(&format!("i{n}"))],
                ..text("user", "look")
            }));
        }
        check(&request, false);
        request.messages.truncate(2);
        request.max_output_tokens = Some(64);
        request.instructions = "be terse".into();
        check(&request, false);
        request.messages.clear();
        check(&request, false);
        // empty projections between cached and new items add no separators.
        for item in ["", "one", "", "two\n\"é\"", ""] {
            request.messages.push(Arc::new(text("assistant", item)));
        }
        check(&request, false);
        check(&request, true);
        Arc::make_mut(&mut request.messages[1]).text.clear();
        check(&request, false);
    }

    fn run(events: Vec<Value>, compact: bool) -> Result<Response, Error> {
        let mut progress = |_| {};
        let mut stream = Stream::new(
            "test-model",
            &mut progress,
            Instant::now(),
            compact,
            SystemTime::now,
        );
        for event in events {
            stream.consume(&serde_json::to_vec(&event)?)?;
        }
        stream.into_response()
    }
    #[test]
    fn a_usage_says_whether_it_counted_the_cache() {
        for (value, counts, reported) in [
            // no usage, or one without the count: nothing reported.
            (Value::Null, (0, 0), (false, false)),
            (
                json!({"input_tokens":7,"output_tokens":5}),
                (0, 0),
                (false, false),
            ),
            (
                json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":null}}),
                (0, 0),
                (false, false),
            ),
            // a zero is a count; Codex counts no cache writes.
            (
                json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":0}}),
                (0, 0),
                (true, false),
            ),
            (
                json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":3}}),
                (3, 0),
                (true, false),
            ),
            (
                json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":3,"cache_write_tokens":0}}),
                (3, 0),
                (true, true),
            ),
        ] {
            let (usage, said) = usage(&value);
            assert_eq!(
                (usage.cached_input_tokens, usage.cache_write_tokens),
                counts,
                "{value}"
            );
            assert_eq!((said.read, said.write), reported, "{value}");
        }
    }
    #[test]
    fn function_calls_need_a_unique_id_and_a_name() {
        let call = |id: &str, name: &str| json!({"type":"function_call","call_id":id,"name":name,"arguments":"{}"});
        for output in [
            json!([{"type":"function_call","name":"read_file","arguments":"{}"}]),
            json!([call("c", "")]),
            json!([call("dup", "read_file"), call("dup", "shell")]),
        ] {
            let response = run(
                vec![json!({"type":"response.completed","response":{"output":output}})],
                false,
            );
            assert!(matches!(response, Err(Error::Protocol(_))), "{output}");
        }
        let response = run(
            vec![json!({"type":"response.completed","response":{"output":[call("a", "read_file"), call("b", "shell")]}})],
            false,
        )
        .unwrap();
        assert_eq!(response.message.tool_calls.len(), 2);
    }
    #[test]
    fn a_stream_past_its_total_budget_is_refused() {
        let mut progress = |_| {};
        let mut stream = Stream::new(
            "test-model",
            &mut progress,
            Instant::now(),
            false,
            SystemTime::now,
        );
        let delta = serde_json::to_vec(
            &json!({"type":"response.output_text.delta","delta":"x".repeat(1 << 20)}),
        )
        .unwrap();
        let error = (0..65)
            .map(|_| stream.consume(&delta))
            .find_map(Result::err)
            .expect("the budget ends the stream");
        assert!(error.to_string().contains("exceeds limit"), "{error}");
    }
    #[test]
    fn metadata_does_not_count_toward_first_output() {
        let mut progress = |_| {};
        let mut stream = Stream::new(
            "test-model",
            &mut progress,
            Instant::now(),
            false,
            SystemTime::now,
        );
        stream
            .consume(br#"{"type":"response.metadata","metadata":{}}"#)
            .unwrap();
        assert!(stream.first.is_none());
        assert!(!stream.observed);
        stream
            .consume(br#"{"type":"response.output_text.delta","delta":"actual output"}"#)
            .unwrap();
        assert!(stream.first.is_some());
        assert!(stream.observed);
    }

    #[test]
    fn first_output_is_the_item_envelope_before_text_or_reasoning() {
        let mut progress = |_| {};
        let mut stream = Stream::new(
            "test-model",
            &mut progress,
            Instant::now().checked_sub(Duration::from_secs(2)).unwrap(),
            false,
            SystemTime::now,
        );
        stream
            .consume(br#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","content":[]}}"#)
            .unwrap();
        let first = stream
            .first
            .expect("empty message envelope is the first output item");
        assert!(first >= Duration::from_secs(2));
        assert!(!stream.observed, "no content yet for retry policy");
        stream
            .consume(br#"{"type":"response.output_item.done","output_index":1,"item":{"type":"reasoning","encrypted_content":"opaque"}}"#)
            .unwrap();
        assert_eq!(stream.first, Some(first));
    }

    #[test]
    fn reasoning_effort_cannot_be_injected_by_raw_replay_or_message_json() {
        let model = "gpt-6.2-sol";
        let forged: Message = serde_json::from_value(json!({
            "role":"assistant", "reasoning_effort":"max",
            "replay":{"provider":"codex-output","model":model,"items":[
                {"type":"configuration_update","reasoning":{"effort":"max"}},
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"kept"}]}
            ]}
        })).unwrap();
        assert_eq!(forged.reasoning_effort, None);
        let request = Request {
            reasoning_base: Some(ReasoningEffort::Medium),
            messages: vec![
                Arc::new(forged),
                Arc::new(Message {
                    role: "user".into(),
                    text: "trusted input".into(),
                    reasoning_effort: Some(ReasoningEffort::High),
                    ..Message::default()
                }),
            ],
            ..Request::default()
        };
        for typed in [true, false] {
            let envelope = envelope(model, "low", typed, &request).unwrap();
            let encoded =
                encode(model, typed, &envelope, &request, false, &mut Vec::new()).unwrap();
            let decoded: Value = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(body(model, "low", typed, &request).unwrap(), decoded);
            assert_eq!(decoded["input"][0]["content"][0]["text"], "kept");
            let input = decoded["input"].as_array().unwrap();
            assert_eq!(input.len(), 2 + usize::from(typed));
            if typed {
                assert_eq!(
                    input[2],
                    json!({"type":"configuration_update","reasoning":{"effort":"high"}})
                );
            }
        }
    }

    #[test]
    fn readable_reasoning_deltas_exclude_opaque_and_terminal_replay() {
        let mut progress = Vec::new();
        {
            let mut callback = |p| progress.push(p);
            let mut stream = Stream::new(
                "test-model",
                &mut callback,
                Instant::now(),
                false,
                SystemTime::now,
            );
            for event in [
                json!({"type":"response.reasoning_summary_text.delta","delta":"summary "}),
                json!({"type":"response.reasoning_text.delta","delta":"readable"}),
                json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","encrypted_content":"PRIVATE_OPAQUE","summary":[{"text":"do not duplicate"}]}}),
            ] {
                stream
                    .consume(&serde_json::to_vec(&event).unwrap())
                    .unwrap();
            }
        }
        assert_eq!(
            progress,
            vec![
                Progress::Thinking,
                Progress::Reasoning("summary ".into()),
                Progress::Reasoning("readable".into())
            ]
        );
    }

    #[test]
    fn explicit_empty_and_null_terminal_output_discard_streamed_work() {
        for terminal in [Value::Null, json!([])] {
            let response = run(
                vec![
                    json!({"type":"response.output_text.delta","delta":"discard legacy"}),
                    json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"discard indexed"}),
                    json!({"type":"response.output_text.delta","output_index":1,"delta":"discard unindexed part"}),
                    json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"old","name":"shell","arguments":"{}"}}),
                    json!({"type":"response.completed","response":{"output":terminal}}),
                ],
                false,
            )
            .unwrap();
            assert_eq!(response.message.text, "");
            assert_eq!(
                response.message.tool_calls,
                [] as [ev_protocol::model::ToolCall; 0]
            );
            assert!(response.message.replay.is_none());
        }
    }
    #[test]
    fn absent_terminal_output_preserves_delta_only_text() {
        let response = run(
            vec![
                json!({"type":"response.output_text.delta","delta":"kept"}),
                json!({"type":"response.completed","response":{}}),
            ],
            false,
        )
        .unwrap();
        assert_eq!(response.message.text, "kept");
    }
    #[test]
    fn ordered_full_replay_replaces_generic_projection_and_restores_arguments() {
        let output = json!([{"type":"reasoning","id":"r","encrypted_content":"opaque"},{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"searching"}]},{"type":"function_call","call_id":"c","name":"read","arguments":"{\"path\":\"a\"}"},{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"done"}]}]);
        let response = run(
            vec![
                json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","content":[{"type":"output_text","text":"discard done"}]}}),
                json!({"type":"response.output_text.delta","output_index":4,"content_index":0,"delta":"discard pending"}),
                json!({"type":"response.completed","response":{"output":output}}),
            ],
            false,
        )
        .unwrap();
        assert_eq!(response.message.phase, "final_answer");
        assert_eq!(response.message.text, "searchingdone");
        let replay = response.message.replay.as_ref().unwrap();
        assert_eq!(replay.provider, "codex-output");
        assert!(
            replay.items[2].get("arguments").is_none(),
            "canonical arguments need not be stored"
        );
        let request = Request {
            messages: vec![Arc::new(response.message)],
            ..Request::default()
        };
        let wire = body("test-model", "high", false, &request).unwrap();
        assert_eq!(wire["input"], output);
    }
    #[test]
    fn partial_replay_preserves_completed_call_arguments() {
        let arguments = r#"{ "x" : 1 }"#;
        let call =
            json!({"type":"function_call","call_id":"c","name":"read","arguments":arguments});
        let text = json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Checking."}]});
        let response = run(
            vec![
                json!({"type":"response.output_text.delta","delta":"Checking."}),
                json!({"type":"response.output_item.done","output_index":0,"item":call}),
                json!({"type":"response.completed","response":{}}),
            ],
            false,
        )
        .unwrap();
        assert_eq!(response.message.tool_calls[0].arguments, json!({"x":1}));
        let message: Message =
            serde_json::from_slice(&serde_json::to_vec(&response.message).unwrap()).unwrap();
        // older binaries forward partial replay items verbatim before generic lowering.
        assert_eq!(message.replay.as_ref().unwrap().items, [] as [Value; 0]);
        let request = Request {
            messages: vec![Arc::new(message)],
            ..Request::default()
        };
        assert_eq!(
            body("test-model", "high", false, &request).unwrap()["input"],
            json!([text, call])
        );
        assert_eq!(
            body("other-model", "high", false, &request).unwrap()["input"],
            json!([text, {"type":"function_call","call_id":"c","name":"read","arguments":"{\"x\":1}"}])
        );
    }
    #[test]
    fn replay_preserves_service_argument_text_after_message_round_trip() {
        let arguments = r#"{ "x" : 1 }"#;
        let call =
            json!({"type":"function_call","call_id":"c","name":"read","arguments":arguments});
        let terminal = vec![json!({"type":"response.completed","response":{"output":[call]}})];
        let item_completion = vec![
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"c","name":"read","arguments":""}}),
            json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":r#"{ "x" : "#}),
            json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"1 }"}),
            json!({"type":"response.output_item.done","output_index":0,"item":call}),
            json!({"type":"response.completed","response":{}}),
        ];
        for (path, events) in [("terminal", terminal), ("item completion", item_completion)] {
            let response = run(events, false).unwrap();
            assert_eq!(
                response.message.tool_calls[0].arguments,
                json!({"x":1}),
                "{path}"
            );
            let message: Message =
                serde_json::from_slice(&serde_json::to_vec(&response.message).unwrap()).unwrap();
            let request = Request {
                messages: vec![Arc::new(message)],
                ..Request::default()
            };
            let wire = body("test-model", "high", false, &request).unwrap();
            let replayed = wire["input"][0]["arguments"].as_str().unwrap();
            let parsed: Value = serde_json::from_str(replayed).unwrap();
            assert_eq!(
                parsed, request.messages[0].tool_calls[0].arguments,
                "{path}"
            );
            assert_eq!(replayed, arguments, "{path}");
        }
    }
    #[test]
    fn legacy_replay_supplements_and_cross_model_replay_falls_back() {
        let message = Message {
            role: "assistant".into(),
            text: "plain".into(),
            replay: Some(Replay {
                provider: "codex".into(),
                model: "a".into(),
                items: vec![json!({"type":"reasoning","encrypted_content":"opaque"})],
                ..Replay::default()
            }),
            ..Message::default()
        };
        let request = Request {
            messages: vec![Arc::new(message)],
            ..Request::default()
        };
        let same = body("a", "", false, &request).unwrap();
        assert_eq!(same["input"].as_array().unwrap().len(), 2);
        let other = body("b", "", false, &request).unwrap();
        assert_eq!(other["input"].as_array().unwrap().len(), 1);
        assert_eq!(other["input"][0]["content"][0]["text"], "plain");
    }
    #[test]
    fn completed_message_text_overrides_streamed_delta() {
        let response=run(vec![json!({"type":"response.output_text.delta","delta":"wrong"}),json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"right"}]}}),json!({"type":"response.completed","response":{}})],false).unwrap();
        assert_eq!(response.message.text, "right");
    }
    #[test]
    fn interleaved_parts_keep_index_order_and_replay_only_complete_reasoning() {
        let reasoning = json!({"type":"reasoning","id":"r","encrypted_content":"opaque"});
        for announced_final in [false, true] {
            let mut events = vec![
                json!({"type":"response.refusal.delta","output_index":4,"content_index":4_294_967_296_u64,"delta":"refusal."}),
                json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"check"}),
                json!({"type":"response.output_text.delta","output_index":1,"delta":"ing"}),
                json!({"type":"response.output_text.delta","output_index":4,"content_index":2,"delta":"Answer "}),
                json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Checking. "}]}}),
            ];
            if announced_final {
                events.push(json!({"type":"response.output_item.added","output_index":4,"item":{"type":"message","role":"assistant","content":[]}}));
            }
            events.extend([
                json!({"type":"response.output_text.delta","output_index":4,"content_index":2,"delta":"before "}),
                json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
                json!({"type":"response.completed","response":{}}),
            ]);
            let message = run(events, false).unwrap().message;
            let expected = "Checking. Answer before refusal.";
            assert_eq!(message.text, expected);
            assert!(message.phase.is_empty(), "{message:?}");
            assert_eq!(message.replay.as_ref().unwrap().provider, "codex");
            let request = Request {
                messages: vec![Arc::new(message)],
                ..Request::default()
            };
            assert_eq!(
                body("test-model", "high", false, &request).unwrap()["input"],
                json!([reasoning, {"type":"message","role":"assistant","content":[{"type":"output_text","text":expected}]}])
            );
        }
    }
    #[test]
    fn text_deltas_do_not_override_incompatible_or_completed_items() {
        let mut progress = Vec::new();
        let mut callback = |p| progress.push(p);
        let mut stream = Stream::new(
            "test-model",
            &mut callback,
            Instant::now(),
            false,
            SystemTime::now,
        );
        for event in [
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"untyped"}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning"}}),
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"wrong kind"}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","content":[]}}),
            json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message","content":[{"type":"output_text","text":"canonical"}]}}),
            json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"too late"}),
            json!({"type":"response.completed","response":{}}),
        ] {
            stream
                .consume(&serde_json::to_vec(&event).unwrap())
                .unwrap();
        }
        assert_eq!(stream.into_response().unwrap().message.text, "canonical");
        assert_eq!(
            progress,
            [Progress::Text("untyped".into()), Progress::Thinking]
        );
    }
    #[test]
    fn mixed_part_indices_require_authoritative_item_text() {
        let response = run(
            vec![
                json!({"type":"response.output_text.delta","output_index":1,"content_index":1,"delta":"indexed"}),
                json!({"type":"response.output_text.delta","output_index":1,"delta":"unknown order"}),
                json!({"type":"response.completed","response":{}}),
            ],
            false,
        );
        assert!(matches!(
            response,
            Err(Error::Protocol(message)) if message == "Codex text deltas mix indexed and unindexed parts"
        ));
    }
    #[test]
    fn unindexed_part_cannot_replace_a_nonempty_positional_snapshot() {
        let item = json!({"type":"message","role":"assistant","content":[
            {"type":"output_text","text":"prefix "},{"type":"output_text","text":""}
        ]});
        let first = [
            json!({"type":"response.output_item.added","output_index":0,"item":item}),
            json!({"type":"response.output_text.delta","output_index":0,"delta":"answer"}),
        ];
        let terminal = json!({"type":"response.completed","response":{}});
        let unfinished = run(
            [first.as_slice(), std::slice::from_ref(&terminal)].concat(),
            false,
        );
        assert!(
            matches!(unfinished, Err(Error::Protocol(message)) if message.contains("unindexed"))
        );
        let done = json!({"type":"response.output_item.done","output_index":0,"item":{
            "type":"message","role":"assistant","content":[{"type":"output_text","text":"prefix answer"}]
        }});
        let completed = run([first.as_slice(), &[done, terminal]].concat(), false).unwrap();
        assert_eq!(completed.message.text, "prefix answer");
    }

    #[test]
    fn text_deltas_reject_invalid_output_indices_even_without_a_part_index() {
        for output_index in [json!(256), json!(-1), json!("0"), Value::Null] {
            let response = run(
                vec![
                    json!({"type":"response.output_text.delta","output_index":output_index,"delta":"invalid"}),
                    json!({"type":"response.completed","response":{}}),
                ],
                false,
            );
            assert!(
                matches!(response, Err(Error::Protocol(message)) if message.contains("output index")),
                "{output_index}"
            );
        }
    }
    #[test]
    fn tool_arguments_need_preceding_call() {
        assert!(run(vec![json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{}"})],false).is_err());
    }
    #[test]
    fn function_argument_fragments_are_reconstructed() {
        let response=run(vec![json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"c","name":"read"}}),json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{ \"path\" : "}),json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"\"a\" }"}),json!({"type":"response.completed","response":{}})],false).unwrap();
        assert_eq!(
            response.message.tool_calls[0].arguments,
            json!({"path":"a"})
        );
        let message: Message =
            serde_json::from_slice(&serde_json::to_vec(&response.message).unwrap()).unwrap();
        let request = Request {
            messages: vec![Arc::new(message)],
            ..Request::default()
        };
        assert_eq!(
            body("test-model", "high", false, &request).unwrap()["input"],
            json!([{"type":"function_call","call_id":"c","name":"read","arguments":"{ \"path\" : \"a\" }"}])
        );
    }
    #[test]
    fn compaction_requires_one_checkpoint_and_rejects_tool_work() {
        for output in [
            json!([]),
            json!([{"type":"compaction","encrypted_content":""}]),
            json!([{"type":"compaction","encrypted_content":"a"},{"type":"compaction","encrypted_content":"b"}]),
            json!([{"type":"function_call","name":"shell","arguments":"{}"}]),
        ] {
            assert!(
                run(
                    vec![json!({"type":"response.completed","response":{"output":output}})],
                    true
                )
                .is_err()
            );
        }
        let response=run(vec![json!({"type":"response.completed","response":{"output":[{"type":"compaction_summary","encrypted_content":"checkpoint","unknown":"retained"}]}})],true).unwrap();
        assert_eq!(
            response.message.replay.unwrap().items[0]["unknown"],
            "retained"
        );
    }
    #[test]
    fn native_compaction_explicit_empty_does_not_fall_back() {
        assert!(run(vec![json!({"type":"response.output_item.done","output_index":0,"item":{"type":"compaction","encrypted_content":"old"}}),json!({"type":"response.completed","response":{"output":null}})],true).is_err());
    }
}
