//! Native model transports, machine credentials, and the Claude Code adapter.
pub mod audit;
pub mod auth;
pub mod catalog;
pub mod chat;
pub mod claude;
pub mod codex;
pub mod config;
pub mod dictation;
mod images;
pub mod metrics;
mod sse;

pub use ev_protocol::model::{
    Attachment, Breakpoints, CacheReported, Message, ReasoningEffort, Replay, ToolCall, ToolSpec,
    Usage,
};
pub use images::images_left_out;
use std::{
    fmt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// This process's environment as text. `std::env::vars` panics on a variable
/// that is not UTF-8, which any program may export; those are left out.
pub fn environment() -> impl Iterator<Item = (String, String)> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
}

/// Counts the bytes of compact JSON without retaining the encoded value.
pub fn json_len(value: &impl serde::Serialize) -> Result<usize, serde_json::Error> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

fn replay_item_size(item: &serde_json::Value) -> usize {
    json_len(item).expect("JSON values serialize to a counting writer")
}

#[cfg(test)]
#[test]
fn json_len_matches_compact_json_bytes() {
    use serde_json::json;

    for value in [
        json!(null),
        json!({}),
        json!([]),
        json!(""),
        json!({"items": ["quoted \"text\", backslash \\, newline\n, tab\t, control\u{0000}, café 日本語 🦀", [], {"number": -1.25}]}),
    ] {
        assert_eq!(json_len(&value).unwrap(), value.to_string().len());
    }
}

pub trait BlobReader: Send + Sync {
    fn read(&self, reference: &str) -> Result<Vec<u8>, Error>;
    /// True only when this reader still authorizes the same bytes that
    /// it returned for this reference earlier in the turn.
    fn can_reuse(&self, _reference: &str) -> bool {
        false
    }
}
impl<F: Fn(&str) -> Result<Vec<u8>, Error> + Send + Sync> BlobReader for F {
    fn read(&self, reference: &str) -> Result<Vec<u8>, Error> {
        self(reference)
    }
}
#[derive(Clone, Default)]
pub struct Request {
    pub session: String,
    pub cache_key: String,
    pub instructions: String,
    /// Shared with the session's decoded history, so a request copies no
    /// message; change one by replacing its `Arc`.
    pub messages: Vec<Arc<Message>>,
    pub tools: Vec<ToolSpec>,
    pub blobs: Option<Arc<dyn BlobReader>>,
    pub single_attempt: bool,
    /// Includes reasoning tokens. None uses the transport's default limit.
    pub max_output_tokens: Option<u32>,
    /// The stable envelope effort of a Codex session that sends typed updates.
    pub reasoning_base: Option<ReasoningEffort>,
}
impl Request {
    fn output_limit(&self) -> Result<Option<u32>, Error> {
        if self
            .max_output_tokens
            .is_some_and(|limit| !(16..=2_147_483_647).contains(&limit))
        {
            return Err(Error::Protocol(
                "output token limit must be between 16 and 2147483647".into(),
            ));
        }
        Ok(self.max_output_tokens)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Text(String),
    Thinking,
    Reasoning(String),
    /// Discard the failed attempt's streamed output before retrying.
    Retry {
        attempt: usize,
        delay: Duration,
        error: String,
        limit: Option<usize>,
        reason: ev_protocol::RetryReason,
    },
}
#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub first_output: Duration,
    pub retries: usize,
    pub retry_wait: Duration,
    /// What the adapter says of the prompt cache for the attempt that
    /// answered; none from an adapter that does not say.
    pub cache: Option<Cache>,
}
/// What a call records of the prompt cache, from its last attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cache {
    /// Whether the answer counted the cache. The usage of a call sums
    /// its attempts; this is of the one that answered.
    pub reported: CacheReported,
    /// `images_left_out` of the request.
    pub images_left_out: usize,
    /// How the request that was answered marked breakpoints.
    pub breakpoints: Breakpoints,
}
#[derive(Debug, Clone, Default)]
pub struct Response {
    pub message: Message,
    pub usage: Usage,
    pub stats: Stats,
}
#[derive(Debug)]
pub enum Error {
    Cancelled,
    CompactionUnsupported,
    ContextLimit(String),
    Credentials(String),
    /// The connection has no API key to send. `variable` names the
    /// environment variable that also supplies one, when one does.
    MissingKey {
        connection: String,
        variable: &'static str,
    },
    Protocol(String),
    Transport(String),
    /// No connection formed, so nothing was sent.
    Connect(String),
    Provider {
        status: u16,
        code: String,
        message: String,
        retry_after: Option<Duration>,
    },
    Io(std::io::Error),
    Json(serde_json::Error),
    Conflict,
    Partial {
        usage: Usage,
        source: Box<Error>,
    },
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("provider request cancelled"),
            Self::CompactionUnsupported => {
                f.write_str("provider does not support native compaction")
            }
            Self::ContextLimit(s)
            | Self::Credentials(s)
            | Self::Protocol(s)
            | Self::Transport(s)
            | Self::Connect(s) => f.write_str(s),
            Self::MissingKey {
                connection,
                variable,
            } => {
                // the repair, in the words of docs/remote.md.
                write!(
                    f,
                    "connection {connection} has no API key; save one in the viewer's settings or with PUT /v1/providers/{connection}/credentials"
                )?;
                if !variable.is_empty() {
                    write!(f, ", or set {variable} in the server's environment")?;
                }
                Ok(())
            }
            Self::Provider {
                status,
                code,
                message,
                ..
            } => {
                f.write_str("provider")?;
                if *status != 0 {
                    write!(f, " HTTP {status}")?;
                }
                if !code.is_empty() {
                    write!(f, " ({code})")?;
                }
                write!(f, ": {message}")
            }
            Self::Io(e) => e.fmt(f),
            Self::Json(e) => e.fmt(f),
            Self::Conflict => f.write_str("provider settings changed; reload before saving"),
            Self::Partial { source, .. } => source.fmt(f),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Partial { source, .. } => Some(source.as_ref()),
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}
impl Error {
    pub fn usage(&self) -> Usage {
        match self {
            Self::Partial { usage, .. } => *usage,
            _ => Usage::default(),
        }
    }
    pub fn cause(&self) -> &Self {
        match self {
            Self::Partial { source, .. } => source.cause(),
            other => other,
        }
    }
    pub(crate) fn with_usage(self, usage: Usage) -> Self {
        if usage == Usage::default() {
            self
        } else {
            Self::Partial {
                usage,
                source: Box::new(self),
            }
        }
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
const TRANSPORT_TIMED_OUT: &str = "provider transport timed out";
impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // invalid headers/URLs will never succeed on another identical attempt.
        if e.is_builder() {
            return Self::Protocol("invalid provider HTTP request configuration".into());
        }
        // request URLs can contain secrets; only expose the error category.
        if e.is_connect() {
            return Self::Connect("provider connection failed".into());
        }
        let kind = if e.is_timeout() {
            TRANSPORT_TIMED_OUT
        } else if e.is_body() {
            "provider stream read failed"
        } else {
            "provider transport failed"
        };
        Self::Transport(kind.into())
    }
}
pub trait Provider: Send + Sync {
    fn model(&self) -> &str;
    /// Whether this adapter preserves the commentary phase of an assistant response.
    fn supports_commentary_phase(&self) -> bool {
        false
    }
    /// The effective effort when this provider supports typed history updates.
    fn history_effort(&self) -> Option<ReasoningEffort> {
        None
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error>;
    fn compact(
        &self,
        _request: &Request,
        _cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        Err(Error::CompactionUnsupported)
    }
    /// Whether this adapter consumes matching opaque native checkpoints.
    /// An adapter that returns true must also compact histories containing
    /// those checkpoints. Text fallback refuses to quote opaque replay.
    fn supports_native_replay(&self) -> bool {
        false
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        None
    }
    fn replay_size(&self, _message: &Message) -> usize {
        0
    }
}

#[derive(Clone)]
pub struct Factory {
    pub home: PathBuf,
    pub codex_home: PathBuf,
    pub version: String,
    pub environment: std::collections::BTreeMap<String, String>,
}
impl Factory {
    /// The provider settings store for this factory's directories.
    #[must_use]
    pub fn store(&self) -> config::Store {
        config::Store::new(
            self.home.clone(),
            self.codex_home.clone(),
            self.environment.clone(),
        )
    }
    pub fn provider(
        &self,
        name: &str,
        model: &str,
        effort: &str,
    ) -> Result<Box<dyn Provider>, Error> {
        self.provider_with_cancel(name, model, effort, &AtomicBool::new(false))
    }
    /// Model selection for a new session turn, using provider configuration alone.
    pub fn configured_session_model(&self, name: &str, model: &str) -> Option<(String, String)> {
        self.configured_session_projection(name, model)
            .map(|(provider, model, _)| (provider, model))
    }
    /// Resolve the model and native replay capability from one configuration snapshot.
    pub fn configured_session_projection(
        &self,
        name: &str,
        model: &str,
    ) -> Option<(String, String, bool)> {
        let captured = self
            .store()
            .connection(session_connection_name(name))
            .ok()?;
        let model = selected_session_model(&captured, model)?.to_owned();
        let native_replay = captured.adapter == "codex";
        Some((captured.id, model, native_replay))
    }
    pub fn provider_with_cancel(
        &self,
        name: &str,
        model: &str,
        effort: &str,
        cancel: &AtomicBool,
    ) -> Result<Box<dyn Provider>, Error> {
        check_cancel(cancel)?;
        let store = self.store();
        let captured = store.connection(session_connection_name(name))?;
        store.session_enabled(&captured)?;
        if captured.adapter == "claude" {
            return Err(Error::Protocol(
                "Claude Code requires the hosted turn runtime".into(),
            ));
        }
        let selected = selected_session_model(&captured, model)
            .ok_or_else(|| Error::Protocol("connection does not support native sessions".into()))?;
        if captured.adapter == "codex" {
            let budget = catalog::budget(&self.home, &captured.id, &captured.adapter, selected);
            return Ok(metrics::wrap(
                Box::new(
                    codex::Codex::new(codex::Config {
                        model: selected.into(),
                        effort: effort.into(),
                        home: self.home.clone(),
                        codex_home: self.codex_home.clone(),
                        version: self.version.clone(),
                    })?
                    .with_context_budget(budget),
                ),
                &captured.id,
                effort,
            ));
        }
        self.chat_provider(&store, &captured, selected, cancel)
            .map(|provider| metrics::wrap(provider, &captured.id, effort))
    }
    fn chat_provider(
        &self,
        store: &config::Store,
        captured: &config::Connection,
        selected: &str,
        cancel: &AtomicBool,
    ) -> Result<Box<dyn Provider>, Error> {
        let base = match captured.adapter.as_str() {
            "router" => "https://ai-model-router-api.eu.foundations.prod.int.hellofresh.io/v1",
            "openrouter" => "https://openrouter.ai/api/v1",
            "chat" => captured.base_url.as_str(),
            _ => {
                return Err(Error::Protocol(
                    "connection does not support native sessions".into(),
                ));
            }
        };
        let key = store.key_for(captured)?;
        let mut cfg = chat::Config::new(
            captured.id.clone(),
            selected.into(),
            format!("{}/chat/completions", base.trim_end_matches('/')),
            Arc::new(move || Ok(key.clone())),
        );
        cfg.version.clone_from(&self.version);
        cfg.default_output_tokens = default_output_tokens(&captured.adapter, selected);
        cfg.cache_control = caches_by_breakpoint(&captured.adapter, selected);
        let metadata = catalog::describe_remote(
            &self.home,
            &captured.id,
            &captured.adapter,
            selected,
            base,
            cancel,
        )?;
        cfg.vision = metadata.vision;
        (cfg.context_tokens, cfg.auto_compact_tokens) = catalog::budget_with_window(
            &self.home,
            &captured.id,
            &captured.adapter,
            selected,
            metadata.context_tokens,
        );
        if captured.adapter == "openrouter" {
            cfg.headers.insert(
                "HTTP-Referer".into(),
                "https://github.com/cirocosta/ev".into(),
            );
            cfg.headers.insert("X-Title".into(), "ev".into());
        }
        Ok(Box::new(chat::Chat::new(cfg)?))
    }
}

fn session_connection_name(name: &str) -> &str {
    if name.is_empty() { "codex" } else { name }
}

fn selected_session_model<'a>(
    connection: &'a config::Connection,
    model: &'a str,
) -> Option<&'a str> {
    let fallback = match connection.adapter.as_str() {
        "codex" => return Some(config::codex_model(connection, model)),
        "router" => "Smart",
        "openrouter" | "chat" => "z-ai/glm-5.3-flash",
        "claude" => return (!model.is_empty()).then_some(model),
        _ => return None,
    };
    Some(if model.is_empty() {
        connection.models.first().map_or(fallback, String::as_str)
    } else {
        model
    })
}

fn default_output_tokens(adapter: &str, model: &str) -> Option<u32> {
    // LiteLLM otherwise defaults Claude to 4096, including thinking.
    match (adapter, model) {
        ("router", "Heavy") => Some(128_000),
        ("router", "Smart" | "Fast") => Some(131_072),
        _ => None,
    }
}

/// Whether `model` on a chat connection of `adapter` is an Anthropic
/// model, which caches a prompt only where the request marks it: named
/// `anthropic/...` on `openrouter`, and `Heavy` or `claude-...` on `router`.
fn caches_by_breakpoint(adapter: &str, model: &str) -> bool {
    match adapter {
        "openrouter" => model.starts_with("anthropic/"),
        "router" => model == "Heavy" || model.starts_with("claude-"),
        _ => false,
    }
}
pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
/// Wakes provider calls to see a cancel flag just set. A call checks its
/// flag again every `RECHECK` too, for a flag set without this signal.
pub fn wake_cancelled() {
    #[cfg(test)]
    WAKES.fetch_add(1, Ordering::AcqRel);
    CANCELS.notify_waiters();
}
/// Signals so far, so a test can tell whether another test's woke a call.
#[cfg(test)]
pub(crate) static WAKES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CANCELS: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// How often a provider call checks again for a cancel flag set without
/// a signal.
pub(crate) const RECHECK: Duration = Duration::from_millis(250);
/// Resolves once `cancel` is set and a signal or a recheck shows it.
/// Hold one for a whole call: each new one registers again.
pub async fn cancelled(cancel: &AtomicBool) {
    loop {
        let signal = CANCELS.notified();
        tokio::pin!(signal);
        // registered before the check, so a signal after it is not lost.
        signal.as_mut().enable();
        if cancel.load(Ordering::Acquire) {
            return;
        }
        tokio::select! {
            () = signal => {}
            () = tokio::time::sleep(RECHECK) => {}
        }
    }
}
/// Threads of the runtime the providers share: they run every pooled
/// connection's transport and TLS, so one would serialize the streams of
/// every concurrent call. A call's own future runs on its caller.
fn workers() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4))
}
fn runtime() -> Result<tokio::runtime::Runtime, Error> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers())
        .thread_name("ev-provider")
        .enable_all()
        .build()
        .map_err(Error::Io)
}
pub(crate) fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
}
pub(crate) fn client() -> Result<reqwest::Client, Error> {
    Ok(client_builder().build()?)
}
/// The runtime and HTTP clients the model providers share. A session makes
/// a provider for each turn; with one pool, a turn's first request reuses
/// the connection an earlier turn left open instead of a new TCP and TLS
/// handshake. Pooled connections live on the runtime that opened them, so
/// it outlives every provider.
pub(crate) struct Shared {
    pub runtime: tokio::runtime::Runtime,
    pub client: reqwest::Client,
    /// For Codex calls, bounded by `codex::IDLE_TIMEOUT`. `client` has no such
    /// bound: a slow local model may be silent while it reads a prompt.
    pub codex: reqwest::Client,
}
pub(crate) fn shared() -> Result<&'static Shared, Error> {
    static SHARED: std::sync::OnceLock<Shared> = std::sync::OnceLock::new();
    // one caller builds the runtime; the others wait rather than build
    // one of their own and drop it.
    static BUILDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some(shared) = SHARED.get() {
        return Ok(shared);
    }
    let _building = lock(&BUILDING);
    if let Some(shared) = SHARED.get() {
        return Ok(shared);
    }
    let runtime = runtime()?;
    let (client, codex) = {
        let _enter = runtime.enter();
        (
            client()?,
            client_builder().read_timeout(codex::IDLE_TIMEOUT).build()?,
        )
    };
    Ok(SHARED.get_or_init(|| Shared {
        runtime,
        client,
        codex,
    }))
}
/// How long a call waits out failed connections: a bound for runs no one is
/// watching. An interrupt ends the wait sooner.
const RETRY_BUDGET: Duration = Duration::from_secs(600);
/// The longest wait between attempts after a transport failure.
const TRANSPORT_MAX_DELAY: Duration = Duration::from_secs(30);
/// How many attempts a provider may answer in one ordinary call.
pub(crate) const MAX_ATTEMPTS: usize = 5;
/// How many sent attempts a call may have made for a timeout to be retried, so
/// a second timeout ends it: each can wait out the whole idle timeout, and a
/// peer this silent rarely recovers soon.
const TIMED_OUT_ATTEMPTS: usize = 2;
/// What one call may still retry. An attempt that reached the provider may be
/// billed, so `limit` counts those. A connection that never formed sent nothing
/// and costs only time, so an outage is bounded by `RETRY_BUDGET`.
pub(crate) struct Retries {
    limit: usize,
    sent: usize,
    unsent: usize,
    started: Option<Instant>,
    delay: fn(usize, &Error) -> Option<Duration>,
}
impl Retries {
    /// At most `limit` sent attempts, or one if `request` asks for that.
    pub(crate) fn of(request: &Request, limit: usize) -> Self {
        Self {
            limit: if request.single_attempt { 1 } else { limit },
            sent: 0,
            unsent: 0,
            started: None,
            delay: retry_delay,
        }
    }
    /// Uses the adapter's interpretation of its own failure codes.
    pub(crate) fn with_delay(mut self, delay: fn(usize, &Error) -> Option<Duration>) -> Self {
        self.delay = delay;
        self
    }
    /// Show and wait out the delay before another attempt after `error`,
    /// or give `error` back to end the call.
    pub(crate) async fn retry(
        &mut self,
        mut error: Error,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
        stats: &mut Stats,
    ) -> Result<(), Error> {
        let Some(delay) = self.next(&error) else {
            let attempts = self.sent + self.unsent;
            let stopped = format!(
                "; automatic recovery stopped after {attempts} attempts; try again shortly"
            );
            // whether an error can be retried does not depend on the attempt,
            // and past an outage `attempts` is too large for its backoff.
            if attempts > 1
                && (self.delay)(1, &error).is_some()
                && let Error::Provider { message, .. }
                | Error::Transport(message)
                | Error::Connect(message) = &mut error
            {
                message.push_str(&stopped);
            }
            return Err(error);
        };
        progress(Progress::Retry {
            attempt: self.sent + self.unsent + 1,
            delay,
            error: error.to_string(),
            // Connection failures have a time budget, not an attempt cap.
            limit: (self.unsent == 0).then(|| self.sent_limit(&error)),
            reason: retry_reason(&error),
        });
        stats.retry_wait += wait_retry(delay, cancel).await?;
        stats.retries += 1;
        Ok(())
    }
    /// The wait before another attempt after `error`, if one should follow.
    fn next(&mut self, error: &Error) -> Option<Duration> {
        if self.limit <= 1 {
            return None;
        }
        if let Error::Connect(_) = error {
            self.unsent += 1;
            let delay = (self.delay)(self.unsent, error)?;
            let started = *self.started.get_or_insert_with(Instant::now);
            return (started.elapsed() + delay < RETRY_BUDGET).then_some(delay);
        }
        // this attempt connected, so any outage is over.
        self.started = None;
        self.sent += 1;
        if self.sent >= self.sent_limit(error) {
            return None;
        }
        (self.delay)(self.sent, error)
    }

    fn sent_limit(&self, error: &Error) -> usize {
        if matches!(error, Error::Transport(m) if m.starts_with(TRANSPORT_TIMED_OUT)) {
            self.limit.min(TIMED_OUT_ATTEMPTS)
        } else {
            self.limit
        }
    }
}

fn retry_reason(error: &Error) -> ev_protocol::RetryReason {
    use ev_protocol::RetryReason;
    match error {
        Error::Provider { status, code, .. } => match (*status, code.as_str()) {
            (429, _) => RetryReason::Http(429),
            (_, "429" | "rate_limit_exceeded" | "rate_limit_error") => RetryReason::RateLimited,
            (529, _) | (_, "server_is_overloaded" | "overloaded_error") => RetryReason::Overloaded,
            (100..=599, _) => RetryReason::Http(*status),
            _ => RetryReason::Provider,
        },
        Error::Connect(_) => RetryReason::Connection,
        Error::Transport(_) => RetryReason::Transport,
        _ => RetryReason::Provider,
    }
}

pub(crate) fn retry_delay(attempt: usize, error: &Error) -> Option<Duration> {
    if let Error::Transport(_) | Error::Connect(_) = error {
        return Some(Duration::from_millis(200 << (attempt - 1).min(8)).min(TRANSPORT_MAX_DELAY));
    }
    match error {
        Error::Provider { code, .. } if quota_used_up(code) => None,
        Error::Provider {
            status,
            code,
            retry_after,
            ..
        } if *status == 429
            || matches!(
                code.as_str(),
                "rate_limit_exceeded"
                    | "rate_limit_error"
                    | "server_is_overloaded"
                    | "overloaded_error"
            )
            || code.parse::<u16>().is_ok_and(|n| n == 429) =>
        {
            // a rate limit lasts seconds to a minute, and agents running in
            // parallel share it: back off long enough to outlast it, and no
            // less than the provider asks, up to the longest wait
            let backoff = Duration::from_secs(2 << (attempt - 1));
            Some(
                retry_after
                    .map_or(backoff, |hint| hint.max(backoff))
                    .min(RATE_LIMIT_MAX_DELAY),
            )
        }
        Error::Provider {
            status,
            code,
            retry_after,
            ..
        } if (500..600).contains(status)
            || matches!(
                code.as_str(),
                "server_error" | "internal_server_error" | BROKEN_CALL
            )
            || code.parse::<u16>().is_ok_and(|n| (500..600).contains(&n)) =>
        {
            Some(
                retry_after
                    .unwrap_or(Duration::from_millis(200 << (attempt - 1)))
                    .min(Duration::from_secs(10)),
            )
        }
        _ => None,
    }
}

pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The longest wait before retrying a rate-limited request.
const RATE_LIMIT_MAX_DELAY: Duration = Duration::from_secs(60);
/// The model wrote a tool call that its own provider could not read. This is
/// Groq's code for it, with a 400 or in the stream. The model writes another
/// call when asked again.
pub(crate) const BROKEN_CALL: &str = "tool_use_failed";
/// An Anthropic account past its spend cap: a 429 of the same type as a rate
/// limit, that keeps failing until the cap resets.
const SPEND_CAP: &str = "enforced_spend_limit_reached";
/// A Gemini project past a daily quota, which is refused until the next day.
/// Google sends a delay with that too, but it says nothing of the quota's end.
pub(crate) const DAILY_QUOTA: &str = "daily_quota_exhausted";
/// 429 codes that waiting cannot fix: the account is out of quota.
const QUOTA_CODES: [&str; 5] = [
    "insufficient_quota",
    "usage_limit_reached",
    SPEND_CAP,
    DAILY_QUOTA,
    "exceeded_current_quota_error", // Kimi
];
/// Whether another attempt must fail too: the account has no balance or quota
/// left, or its plan leaves out the model.
pub(crate) fn quota_used_up(code: &str) -> bool {
    QUOTA_CODES.contains(&code)
        // Z.ai sends these numbers with a 429; 1302 and 1305 are its rate
        // limit and its overload, which pass.
        || matches!(code.parse(), Ok(1113_u16 | 1308..=1321))
}
/// How long to wait each time for Alibaba's tokens per minute, so that the
/// attempts together outlast the minute.
const TOKEN_THROTTLE_DELAY: Duration = Duration::from_secs(15);
/// Whether this is Alibaba's limit on tokens per minute. It sends `OpenAI`'s
/// code and words for a used-up quota, and only the link to its own
/// explanation tells the two apart.
fn token_throttle(code: &str, error: &serde_json::Value) -> bool {
    code == "insufficient_quota"
        && error["message"]
            .as_str()
            .is_some_and(|message| message.contains("error-code#token-limit"))
}

/// A response's `Retry-After` in seconds, at most the longest wait.
pub(crate) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let secs = headers
        .get("Retry-After")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(secs).min(RATE_LIMIT_MAX_DELAY))
}
/// The wait that Google puts in the body of a refusal, such as `"58s"` or
/// `"34.07s"`: Gemini sends it there and not as a `Retry-After` header.
fn google_retry_delay(error: &serde_json::Value) -> Option<Duration> {
    let secs = google_details(error, "RetryInfo").find_map(|detail| {
        detail["retryDelay"]
            .as_str()?
            .strip_suffix('s')?
            .parse()
            .ok()
    })?;
    Some(
        Duration::try_from_secs_f64(secs)
            .ok()?
            .min(RATE_LIMIT_MAX_DELAY),
    )
}
/// Whether a daily quota is among those that Google says a request exceeded.
fn over_daily_quota(error: &serde_json::Value) -> bool {
    google_details(error, "QuotaFailure")
        .filter_map(|detail| detail["violations"].as_array())
        .flatten()
        .filter_map(|violation| violation["quotaId"].as_str())
        .any(|quota| quota.contains("PerDay"))
}
/// The parts of a Google error with this `google.rpc` type.
fn google_details<'a>(
    error: &'a serde_json::Value,
    kind: &'a str,
) -> impl Iterator<Item = &'a serde_json::Value> {
    error["details"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |detail| {
            detail["@type"]
                .as_str()
                .and_then(|name| name.rsplit('/').next())
                .and_then(|name| name.strip_prefix("google.rpc."))
                == Some(kind)
        })
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    fn provider(status: u16, code: &str, retry_after: Option<Duration>) -> Error {
        Error::Provider {
            status,
            code: code.into(),
            message: String::new(),
            retry_after,
        }
    }

    #[test]
    fn rate_limits_back_off_long_enough_to_outlast_them() {
        let limited = provider(429, "", None);
        let delays: Vec<_> = (1..=4).map(|a| retry_delay(a, &limited)).collect();
        let s = Duration::from_secs;
        assert_eq!(delays, [Some(s(2)), Some(s(4)), Some(s(8)), Some(s(16))]);
        // a provider's own hint wins when longer, up to a minute; a
        // shorter one does not cut the backoff
        assert_eq!(retry_delay(1, &provider(429, "", Some(s(30)))), Some(s(30)));
        assert_eq!(retry_delay(3, &provider(429, "", Some(s(1)))), Some(s(8)));
        assert_eq!(retry_delay(1, &provider(429, "", Some(s(0)))), Some(s(2)));
        // an exhausted quota fails at once
        assert_eq!(
            retry_delay(1, &provider(429, "insufficient_quota", None)),
            None
        );
        assert_eq!(
            retry_delay(1, &provider(429, "usage_limit_reached", None)),
            None
        );
        assert_eq!(
            retry_delay(1, &provider(429, "", Some(s(600)))),
            Some(s(60))
        );
        assert_eq!(retry_delay(2, &provider(400, "429", None)), Some(s(4)));
        // overloaded servers keep their short retries
        assert_eq!(
            retry_delay(1, &provider(503, "", None)),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            retry_delay(1, &provider(503, "", Some(s(600)))),
            Some(s(10))
        );
        assert_eq!(retry_delay(1, &provider(400, "bad_request", None)), None);
    }

    #[test]
    fn overload_backoff_and_diagnostics_are_actionable() {
        let error = fault(
            0,
            &serde_json::json!({"error":{"code":"server_is_overloaded","message":"Our servers are currently overloaded."},"request_id":"req-123"}),
            None,
        );
        assert_eq!(
            error.to_string(),
            "provider (server_is_overloaded): Our servers are currently overloaded. [request ID: req-123]"
        );
        assert_eq!(
            (1..=4).map(|a| retry_delay(a, &error)).collect::<Vec<_>>(),
            [
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(4)),
                Some(Duration::from_secs(8)),
                Some(Duration::from_secs(16)),
            ]
        );
        let typed = fault(
            403,
            &serde_json::json!({"error":{"code":null,"type":"permission_error","message":"Not allowed"}}),
            None,
        );
        assert_eq!(
            typed.to_string(),
            "provider HTTP 403 (permission_error): Not allowed"
        );
        assert_eq!(retry_delay(1, &typed), None);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-request-id", "req-header".parse().unwrap());
        assert_eq!(
            with_request_id(typed, request_id(&headers).as_deref()).to_string(),
            "provider HTTP 403 (permission_error): Not allowed [request ID: req-header]"
        );
        let secret = "credential-prefix".repeat(30);
        let echoed = with_request_id(provider(503, "", None), Some(&secret));
        let masked = crate::chat::mask(echoed, &secret).to_string();
        assert!(!masked.contains("credential-prefix"));
        assert!(masked.contains("omitted"));
    }

    #[test]
    fn only_a_limit_that_passes_is_tried_again() {
        let wait = |error: serde_json::Value| {
            retry_delay(1, &fault(429, &serde_json::json!({"error":error}), None))
        };
        // the codes that Kimi and Z.ai send for a used-up balance or plan.
        let kimi = serde_json::json!({"type":"exceeded_current_quota_error","message":"Account balance is insufficient"});
        assert_eq!(wait(kimi), None);
        for code in ["1113", "1308", "1311", "1321"] {
            assert_eq!(wait(serde_json::json!({"code":code})), None, "{code}");
        }
        let backoff = Some(Duration::from_secs(2));
        let kimi = serde_json::json!({"type":"rate_limit_reached_error"});
        assert_eq!(wait(kimi), backoff);
        for code in ["1302", "1305"] {
            assert_eq!(wait(serde_json::json!({"code":code})), backoff, "{code}");
        }
        // Alibaba's limit on tokens per minute has the code of a used-up quota.
        let quota = |message: &str| {
            wait(
                serde_json::json!({"code":"insufficient_quota","type":"insufficient_quota","message":message}),
            )
        };
        let throttled = "Allocated quota exceeded, please increase your quota limit. For details, see: https://www.alibabacloud.com/help/en/model-studio/error-code#token-limit";
        assert_eq!(quota(throttled), Some(Duration::from_secs(15)));
        assert_eq!(quota("You exceeded your current quota"), None);
    }

    #[test]
    fn symbolic_transients_do_not_make_permanent_failures_retryable() {
        for code in ["rate_limit_exceeded", "rate_limit_error"] {
            assert_eq!(
                retry_delay(1, &provider(0, code, None)),
                Some(Duration::from_secs(2))
            );
        }
        for code in [
            "insufficient_quota",
            "usage_limit_reached",
            "invalid_api_key",
            "authentication_error",
            "permission_error",
            "invalid_request_error",
            "unknown_error",
        ] {
            assert_eq!(retry_delay(1, &provider(0, code, None)), None, "{code}");
        }
        assert_eq!(
            retry_delay(1, &provider(503, "insufficient_quota", None)),
            None
        );
    }

    #[test]
    fn sent_attempts_are_counted_and_an_outage_is_timed() {
        let transport = || Error::Transport(String::new());
        let connect = || Error::Connect(String::new());
        let drops = |limit| {
            let mut retries = Retries::of(&Request::default(), limit);
            (0..9)
                .take_while(|_| retries.next(&transport()).is_some())
                .count()
        };
        // 5 attempts make 4 retries.
        assert_eq!(drops(MAX_ATTEMPTS), 4);
        assert_eq!(drops(3), 2);
        assert_eq!(drops(1), 0);

        // a request ID may follow the message by now.
        let timed_out = Error::Transport(format!("{TRANSPORT_TIMED_OUT} [request ID: x]"));
        let mut silent = Retries::of(&Request::default(), MAX_ATTEMPTS);
        assert!(silent.next(&timed_out).is_some());
        assert_eq!(silent.next(&timed_out), None);

        let mut outage = Retries::of(&Request::default(), MAX_ATTEMPTS);
        let waits: Vec<_> = (0..12).map(|_| outage.next(&connect()).unwrap()).collect();
        assert_eq!(waits[0], Duration::from_millis(200));
        assert_eq!(waits[11], TRANSPORT_MAX_DELAY);
        // the budget ends the outage, whatever it counted.
        outage.started = Instant::now().checked_sub(RETRY_BUDGET);
        assert_eq!(outage.next(&connect()), None);
        // sent attempts have their own count, however long the call took.
        assert!(outage.next(&provider(503, "", None)).is_some());
        // and one that connected ended that outage.
        assert!(outage.next(&connect()).is_some());
        let single = Request {
            single_attempt: true,
            ..Request::default()
        };
        assert_eq!(Retries::of(&single, MAX_ATTEMPTS).next(&connect()), None);
    }

    #[test]
    fn a_spend_cap_is_not_a_rate_limit() {
        let capped = serde_json::json!({"type":"error","error":{"type":"rate_limit_error","message":"You have reached your API usage limits","details":{"error_code":"enforced_spend_limit_reached"}}});
        assert_eq!(retry_delay(1, &fault(429, &capped, None)), None);
        let raw = capped.to_string();
        let relayed = serde_json::json!({"error":{"code":429,"message":"Provider returned error","metadata":{"raw":raw}}});
        assert_eq!(retry_delay(1, &fault(429, &relayed, None)), None);
        let limited =
            serde_json::json!({"error":{"type":"rate_limit_error","message":"slow down"}});
        assert!(retry_delay(1, &fault(429, &limited, None)).is_some());
        let batch = serde_json::json!([limited, capped]);
        assert_eq!(retry_delay(1, &fault(429, &batch, None)), None);
    }

    #[test]
    fn only_google_rpc_details_override_rate_limit_retries() {
        let wait = |name: &str, kind: &str| {
            let body = serde_json::json!({"error":{"details":[{
                "@type":format!("{name}.{kind}"),
                "violations":[{"quotaId":"RequestsPerDay"}],
                "retryDelay":"39s"
            }]}});
            retry_delay(1, &fault(429, &body, None))
        };
        for name in ["google.rpc", "types.example.org/google.rpc"] {
            assert_eq!(wait(name, "RetryInfo"), Some(Duration::from_secs(39)));
            assert_eq!(wait(name, "QuotaFailure"), None);
        }
        for kind in ["RetryInfo", "QuotaFailure"] {
            assert_eq!(
                wait("types.example.org/other.rpc", kind),
                Some(Duration::from_secs(2))
            );
        }
    }

    #[test]
    fn a_wait_that_google_puts_in_the_body_is_kept() {
        // Gemini's compatible endpoint wraps the refusal in an array.
        let refused = |quota: &str, delay: &str| {
            serde_json::json!([{"error":{"code":429,"message":"You exceeded your current quota","status":"RESOURCE_EXHAUSTED","details":[
                {"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":quota}]},
                {"@type":"type.googleapis.com/google.rpc.Help","links":[]},
                {"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":delay}
            ]}}])
        };
        let minute = "GenerateRequestsPerMinutePerProjectPerModel-FreeTier";
        let wait =
            |delay: &str, header| retry_delay(1, &fault(429, &refused(minute, delay), header));
        let s = Duration::from_secs_f64;
        assert_eq!(wait("58s", None), Some(s(58.0)));
        assert_eq!(wait("34.5s", None), Some(s(34.5)));
        assert_eq!(wait("600s", None), Some(RATE_LIMIT_MAX_DELAY));
        // a shorter one, or none that can be read, leaves the backoff.
        for delay in ["0s", "", "s", "-1s", "NaNs", "infs", "1e400s", "soon"] {
            assert_eq!(wait(delay, None), Some(s(2.0)), "{delay}");
        }
        // a header speaks for the whole response.
        assert_eq!(wait("58s", Some(s(7.0))), Some(s(7.0)));
        // no wait of a minute outlasts a daily quota.
        let day = refused("GenerateRequestsPerDayPerProjectPerModel-FreeTier", "1s");
        assert_eq!(retry_delay(1, &fault(429, &day, None)), None);
        let bare = serde_json::json!({"error":{"code":429,"details":"slow down"}});
        assert_eq!(retry_delay(1, &fault(429, &bare, None)), Some(s(2.0)));
    }

    #[test]
    fn upstream_details_are_selected_and_bounded_without_truncating_secrets() {
        let secret = "credential".repeat(300);
        let error = fault(
            403,
            &serde_json::json!({"error":{"message":"Provider returned error","metadata":{"raw":{"error":{"message":secret},"headers":{"Authorization":"do not expose"}}}}}),
            None,
        );
        let message = crate::chat::mask(error, &secret).to_string();
        assert!(message.contains("omitted (detail exceeds 2048 bytes)"));
        assert!(!message.contains("credential"));
        assert!(!message.contains("Authorization"));
        assert!(!message.contains("do not expose"));
    }

    #[test]
    fn retry_after_is_read_in_seconds_up_to_a_minute() {
        let h = |v: &str| {
            let mut m = reqwest::header::HeaderMap::new();
            m.insert("Retry-After", v.parse().unwrap());
            retry_after(&m)
        };
        let s = Duration::from_secs;
        assert_eq!(h("45"), Some(s(45)));
        assert_eq!(h(" 7 "), Some(s(7)));
        assert_eq!(h("600"), Some(s(60)));
        // a date leaves the ordinary backoff, and a clock ahead of it no instant retry.
        assert_eq!(h("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert_eq!(h("soon"), None);
        assert_eq!(retry_after(&reqwest::header::HeaderMap::new()), None);
    }
}
pub(crate) async fn wait_retry(delay: Duration, cancel: &AtomicBool) -> Result<Duration, Error> {
    let start = Instant::now();
    tokio::select! { () = cancelled(cancel) => Err(Error::Cancelled), () = tokio::time::sleep(delay) => Ok(start.elapsed()) }
}
fn diagnostic_id(value: &str) -> String {
    // truncating an echoed credential would prevent the later full-token redaction.
    if value.len() > 200 {
        return "omitted (provider ID exceeds 200 bytes)".into();
    }
    value.chars().filter(|c| !c.is_control()).collect()
}

pub(crate) fn request_id(headers: &reqwest::header::HeaderMap) -> Option<String> {
    ["x-request-id", "request-id", "x-amzn-requestid"]
        .into_iter()
        .find_map(|name| headers.get(name)?.to_str().ok().map(diagnostic_id))
}

pub(crate) fn with_request_id(mut error: Error, id: Option<&str>) -> Error {
    if let Some(id) = id {
        if let Error::Json(source) = error {
            error = Error::Protocol(format!("invalid provider JSON: {source}"));
        }
        let message = match &mut error {
            Error::Provider { message, .. }
            | Error::ContextLimit(message)
            | Error::Protocol(message)
            | Error::Transport(message) => Some(message),
            _ => None,
        };
        if let Some(message) = message
            && !message.contains("[request ID:")
        {
            message.push_str(" [request ID: ");
            message.push_str(&diagnostic_id(id));
            message.push(']');
        }
    }
    error
}

pub(crate) fn fault(
    status: u16,
    value: &serde_json::Value,
    retry_after: Option<Duration>,
) -> Error {
    fault_with_context(status, value, retry_after, true)
}

pub(crate) fn fault_with_context(
    status: u16,
    body: &serde_json::Value,
    retry_after: Option<Duration>,
    recognize_context: bool,
) -> Error {
    // Gemini's compatible endpoint wraps the refusal in an array.
    let value = body.get(0).unwrap_or(body);
    // the words may be `error` itself, with the code beside them.
    let e = value.get("error").filter(|e| e.is_object());
    let prose = value.get("error").and_then(serde_json::Value::as_str);
    let e = e.unwrap_or(value);
    let mut code = e
        .get("code")
        .filter(|v| !v.is_null())
        .or_else(|| e.get("type"))
        .map_or(String::new(), |v| {
            v.as_str().map_or_else(|| v.to_string(), str::to_owned)
        });
    // the code may be its own field or inside a relayed JSON string.
    if body.to_string().contains(SPEND_CAP) {
        code = SPEND_CAP.into();
    } else if over_daily_quota(e) {
        code = DAILY_QUOTA.into();
    }
    let mut retry_after = retry_after.or_else(|| google_retry_delay(e));
    if token_throttle(&code, e) {
        code = "rate_limit_exceeded".into();
        retry_after = retry_after.or(Some(TOKEN_THROTTLE_DELAY));
    }
    let mut message = e
        .get("message")
        .and_then(serde_json::Value::as_str)
        .or(prose)
        .unwrap_or("model request failed")
        .to_owned();
    // Mistral gives the reasons in place of the words.
    let detail = value.get("detail").or_else(|| e.pointer("/message/detail"));
    if let Some(provider) = e
        .pointer("/metadata/provider_name")
        .and_then(serde_json::Value::as_str)
    {
        message.push_str("; upstream provider: ");
        message.push_str(&diagnostic_id(provider));
    }
    if let Some(raw) = e.pointer("/metadata/raw") {
        // expose selected structured reasons, not a raw dump of upstream traffic.
        let decoded = raw
            .as_str()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
        let raw = decoded.as_ref().unwrap_or(raw);
        let detail = raw.get("error").unwrap_or(raw);
        for (field, label) in [
            ("message", "upstream message"),
            ("code", "upstream code"),
            ("type", "upstream type"),
        ] {
            if let Some(value) = detail.get(field).and_then(serde_json::Value::as_str) {
                message.push_str("; ");
                message.push_str(label);
                message.push_str(": ");
                // omit rather than truncate, so credential redaction cannot miss a prefix.
                message.push_str(if value.len() > 2048 {
                    "omitted (detail exceeds 2048 bytes)"
                } else {
                    value
                });
            }
        }
    }
    if let Some(detail) = detail.and_then(refusal_detail) {
        message.push_str(": ");
        // as above, omit rather than truncate.
        message.push_str(if detail.len() > 2048 {
            "omitted (detail exceeds 2048 bytes)"
        } else {
            &detail
        });
    }
    if let Some(id) = value
        .get("request_id")
        .or_else(|| e.get("request_id"))
        .and_then(serde_json::Value::as_str)
    {
        message.push_str(" [request ID: ");
        message.push_str(&diagnostic_id(id));
        message.push(']');
    }
    if recognize_context
        && [
            "context_length_exceeded",
            "context_window_exceeded",
            "input_too_long",
        ]
        .contains(&code.as_str())
    {
        return Error::ContextLimit(message);
    }
    Error::Provider {
        status,
        code,
        message,
        retry_after,
    }
}

/// Codex gives a reason in words. `FastAPI` can also echo the request in
/// validation errors. Keep only the diagnostic fields because chat reads
/// these words when deciding whether to shorten or retry a request.
fn refusal_detail(detail: &serde_json::Value) -> Option<String> {
    use serde_json::{Map, Value, json};
    let reason = |item: &Value| {
        let mut fields: Map<_, _> = ["code", "type", "msg", "message", "reason"]
            .into_iter()
            .filter_map(|key| {
                let value = item.get(key)?;
                (value.is_string() || value.is_number()).then(|| (key.to_owned(), value.clone()))
            })
            .collect();
        // where in the request the fault is, such as ["body", "top_k"].
        let plain = |at: &Value| at.is_string() || at.is_number();
        let path = item.get("loc").and_then(Value::as_array);
        if let Some(path) = path.filter(|path| path.iter().all(plain)) {
            fields.insert("loc".into(), json!(path));
        }
        (!fields.is_empty()).then_some(Value::Object(fields))
    };
    match detail {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let reasons: Vec<_> = items.iter().filter_map(reason).collect();
            (!reasons.is_empty()).then(|| Value::Array(reasons).to_string())
        }
        _ => reason(detail).map(|value| value.to_string()),
    }
}

#[cfg(test)]
mod integration_tests;

/// The JSON body of a refused request, or null when it cannot be read in
/// full: the status decides the error and the body only details it.
pub(crate) async fn refusal_body(
    response: reqwest::Response,
    cancel: &AtomicBool,
) -> Result<serde_json::Value, Error> {
    let bytes = refusal_bytes(response, cancel).await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or_default())
}

pub(crate) async fn refusal_bytes(
    response: reqwest::Response,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, Error> {
    match read_response(response, 64 << 10, cancel).await {
        Err(Error::Cancelled) => Err(Error::Cancelled),
        result => Ok(result.unwrap_or_default()),
    }
}

pub(crate) async fn read_response(
    mut response: reqwest::Response,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let cancelled = cancelled(cancel);
    tokio::pin!(cancelled);
    loop {
        let chunk = tokio::select! {()=&mut cancelled=>return Err(Error::Cancelled),chunk=response.chunk()=>chunk?};
        let Some(chunk) = chunk else {
            break;
        };
        bytes.extend_from_slice(&chunk);
        if bytes.len() > limit {
            return Err(Error::Protocol(
                "provider response exceeds size limit".into(),
            ));
        }
    }
    Ok(bytes)
}
