//! GitHub on behalf of the server's owner: repository-scoped reads and
//! writes that clients use without a checkout or a session, and the pull
//! request capture that a volume input records.
//!
//! The server owns the credential. It reads `github.json` in its
//! configuration directory on every request, so a replaced token or a
//! removed repository takes effect at once, and it never returns the token.
//! Without a token, or without the file, it uses the machine's GitHub CLI
//! login, from `gh auth token`.
//! Every request names a repository. A file that lists repositories limits
//! requests to those, including reads of the optional in-memory open pull
//! request page; otherwise the credential decides.
use crate::{ErrorCode, Result, SessionError, hex};
use ev_protocol::valid_github_segment as valid_segment;
use reqwest::{
    Method, StatusCode,
    header::{ETAG, HeaderMap, IF_NONE_MATCH, LINK},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod attachments;
pub mod capture;
mod checks;
mod files;
mod issue_input;
mod logs;
pub(crate) mod mcp;
mod review;
mod search;
mod submitted;
mod warm;
mod write_reason;
mod writes;
pub use attachments::{MAX_IMAGE_BYTES, PreviewRequest};

pub use review::ReviewComment;
pub use submitted::{ReviewPoll, ReviewSnapshot, ReviewSource, SubmittedReview};
pub use writes::{OperationRequest, Phase};

/// The settings file, `$EV_HOME/github.json`.
pub const SETTINGS_FILE: &str = "github.json";
/// One request to GitHub may take this long, connection included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Badge counts are optional, so they get less of the metadata read's time.
const OPEN_COUNTS_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a credential's login is reused before it is asked again.
const LOGIN_TTL: Duration = Duration::from_secs(600);
/// How long the GitHub CLI's token is reused before it is asked again: a
/// `gh auth login` or logout applies within this.
const GH_TTL: Duration = Duration::from_secs(300);
/// How long a failed ask of the GitHub CLI stands before it is tried again.
const GH_FAILURE_TTL: Duration = Duration::from_secs(30);
/// How long the GitHub CLI may take to answer before it is stopped.
const GH_DEADLINE: Duration = Duration::from_secs(5);
/// The only origins the GitHub CLI's login is sent to: GitHub.com's. Any
/// other service needs a token in the file.
const GITHUB_WEB: &str = "https://github.com";
const GITHUB_API: &str = "https://api.github.com";
/// Where the GitHub CLI is looked for: on the server's path, then where
/// installers put it, as a service's path may be short.
const GH_PROGRAMS: [&str; 4] = [
    "gh",
    "/opt/homebrew/bin/gh",
    "/usr/local/bin/gh",
    "/usr/bin/gh",
];
/// Pages a detail read follows for one kind of discussion.
const DISCUSSION_PAGES: u32 = 10;

/// What the operator configured: where GitHub is, the credential, and the
/// repositories the server may act on. Every field may be left out.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    /// Empty: the GitHub CLI's login for `web_url`'s host.
    #[serde(default)]
    token: String,
    /// None: every repository the credential reaches. Empty: none.
    #[serde(default)]
    repositories: Option<Vec<String>>,
    #[serde(default = "default_api")]
    api_url: String,
    #[serde(default = "default_web")]
    web_url: String,
    #[serde(default = "default_warm_budget")]
    warm_pull_requests_per_hour: usize,
    #[serde(skip)]
    generation: [u8; 32],
}
impl Settings {
    /// The repositories the operator named.
    fn listed(&self) -> &[String] {
        self.repositories.as_deref().unwrap_or_default()
    }

    fn check_allowed(&self, repository: &str) -> Result<()> {
        if self.repositories.is_none()
            || self
                .listed()
                .iter()
                .any(|listed| listed.eq_ignore_ascii_case(repository))
        {
            return Ok(());
        }
        Err(SessionError::new(
            ErrorCode::Forbidden,
            format!("{repository} is not a repository this server is configured for"),
        ))
    }
}
fn default_warm_budget() -> usize {
    900
}
fn default_api() -> String {
    "https://api.github.com".into()
}
fn default_web() -> String {
    "https://github.com".into()
}

/// The resolved scope of one request: the credential, whose account it is,
/// and the repository it acts on.
#[derive(Clone)]
pub(crate) struct Access {
    settings: Settings,
    watch: Option<Arc<Mutex<WatchCache>>>,
    pub(crate) login: String,
    /// A digest of the token, so a write is bound to the credential that
    /// submitted it without keeping the token itself.
    pub(crate) credential: String,
    pub(crate) owner: String,
    pub(crate) name: String,
}
impl Access {
    pub(crate) fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
    fn repo_path(&self, rest: &str) -> String {
        format!("/repos/{}/{}{rest}", self.owner, self.name)
    }
}

type WatchKey = (String, String, Vec<(String, String)>);

/// Keep representations only for one watch, discarding pages it stops reading.
#[derive(Default)]
struct WatchCache {
    answers: HashMap<WatchKey, (Answer, bool)>,
    blocked_until: Option<Instant>,
}

impl WatchCache {
    fn wait_error(&self) -> Option<SessionError> {
        let left = self.blocked_until?.checked_duration_since(Instant::now())?;
        let wait = left
            .as_secs()
            .saturating_add(u64::from(left.subsec_nanos() != 0));
        Some(SessionError::unavailable(format!(
            "GitHub asked this watch to wait. Wait at least {wait} seconds before another request."
        )))
    }

    fn next_poll(&mut self) {
        self.answers
            .retain(|(_, path, _), (_, used)| path == "/user" || std::mem::take(used));
    }
}

/// An answer from GitHub whose body is not yet decoded.
struct RawAnswer {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}
impl RawAnswer {
    /// The body as JSON, or null if it is not.
    fn decode(self) -> Answer {
        Answer {
            status: self.status,
            headers: self.headers,
            body: serde_json::from_slice(&self.bytes).unwrap_or(Value::Null),
        }
    }
}

/// An answer from GitHub.
#[derive(Clone)]
pub(crate) struct Answer {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Value,
}
impl Answer {
    /// The next page, from the `Link` header.
    fn next_page(&self) -> Option<u32> {
        next_page(&self.headers)
    }

    fn last_page(&self) -> Option<u32> {
        linked_page(&self.headers, "last")
    }
}

fn next_page(headers: &HeaderMap) -> Option<u32> {
    linked_page(headers, "next")
}

fn linked_page(headers: &HeaderMap, rel: &str) -> Option<u32> {
    let link = headers.get("link")?.to_str().ok()?;
    let relation = format!("rel=\"{rel}\"");
    link.split(',').find_map(|part| {
        let (target, metadata) = part.split_once(';')?;
        if !metadata.contains(&relation) {
            return None;
        }
        let target = target.trim().trim_start_matches('<').trim_end_matches('>');
        let query = target.split_once('?')?.1;
        query.split('&').find_map(|pair| {
            pair.strip_prefix("page=")
                .and_then(|page| page.parse::<u32>().ok())
        })
    })
}

/// Why a request to GitHub has no answer.
#[derive(Debug)]
pub(crate) enum Transport {
    /// No connection was made, so nothing was sent.
    NotSent,
    /// The request may have reached GitHub; its outcome is unknown.
    Lost(String),
}

type MergeBaseCache = Mutex<HashMap<String, Arc<tokio::sync::OnceCell<String>>>>;

// Keep only weak references: dropping a read releases its gate, and
// later reads can discard keys without an active owner or waiter.
type ReadGates<K> = Mutex<HashMap<K, std::sync::Weak<tokio::sync::Mutex<()>>>>;

async fn read_gate<K: Eq + std::hash::Hash>(
    gates: &ReadGates<K>,
    key: K,
) -> tokio::sync::OwnedMutexGuard<()> {
    let gate = {
        let mut gates = crate::lock(gates);
        gates.retain(|_, gate| gate.strong_count() != 0);
        let saved = gates.entry(key).or_default();
        saved.upgrade().unwrap_or_else(|| {
            let gate = Arc::new(tokio::sync::Mutex::new(()));
            *saved = Arc::downgrade(&gate);
            gate
        })
    };
    gate.lock_owned().await
}

pub struct Service {
    settings_path: PathBuf,
    /// Where write operations are recorded.
    state: PathBuf,
    started: chrono::DateTime<chrono::Utc>,
    client: reqwest::Client,
    mutations: reqwest::Client,
    /// Downloads from the addresses GitHub redirects to: no credential, and
    /// no redirects of its own.
    downloads: reqwest::Client,
    preview_cache: attachments::previews::PreviewCache,
    preview_key: ring::hmac::Key,
    logins: Mutex<HashMap<String, (String, Instant)>>,
    login_gates: ReadGates<String>,
    log_gates: ReadGates<logs::LogKey>,
    merge_bases: MergeBaseCache,
    /// The GitHub CLI's last answer, a token or why there is none, and
    /// when it was read. Held while the CLI is asked, so that concurrent
    /// requests share one ask.
    gh_token: tokio::sync::Mutex<Option<(std::result::Result<String, String>, Instant)>>,
    gh_programs: Vec<PathBuf>,
    gh_deadline: Duration,
    /// One dispatcher per operation id in this process; the recorded phase
    /// covers a restart.
    claims: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Bounds full-size files responses held for decoding.
    file_reads: Arc<tokio::sync::Semaphore>,
    /// Completed job logs, so paging through one downloads it once.
    kept_logs: Mutex<logs::KeptLogs>,
    /// Bounds active signed log downloads and their full-sized body buffers.
    log_downloads: tokio::sync::Semaphore,
    warm: Mutex<warm::Warm>,
    warm_reads: Arc<tokio::sync::Semaphore>,
}

impl Service {
    /// `settings_path` is the operator's file; `state` is a private
    /// directory for the write ledger.
    pub fn new(settings_path: PathBuf, state: PathBuf) -> Self {
        let build = |no_retry: bool| {
            let mut builder = reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(Duration::from_secs(10))
                // a redirect is followed by hand, without the credential.
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(concat!("ev/", env!("CARGO_PKG_VERSION")));
            builder = if no_retry {
                builder
                    .pool_max_idle_per_host(0)
                    .retry(reqwest::retry::never())
            } else {
                builder
                    .pool_idle_timeout(Duration::from_secs(45))
                    .retry(reqwest::retry::never())
            };
            builder.build().expect("build GitHub client")
        };
        Self {
            settings_path,
            state,
            started: chrono::Utc::now(),
            client: build(false),
            mutations: build(true),
            downloads: build(false),
            preview_cache: attachments::previews::PreviewCache::default(),
            preview_key: ring::hmac::Key::generate(
                ring::hmac::HMAC_SHA256,
                &ring::rand::SystemRandom::new(),
            )
            .expect("generate preview key"),
            logins: Mutex::default(),
            login_gates: Mutex::default(),
            log_gates: Mutex::default(),
            merge_bases: Mutex::default(),
            gh_token: tokio::sync::Mutex::default(),
            gh_programs: GH_PROGRAMS.iter().map(PathBuf::from).collect(),
            gh_deadline: GH_DEADLINE,
            claims: Mutex::default(),
            file_reads: Arc::new(tokio::sync::Semaphore::new(4)),
            kept_logs: Mutex::default(),
            log_downloads: tokio::sync::Semaphore::new(logs::LOG_DOWNLOADS),
            warm: Mutex::default(),
            warm_reads: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    fn settings(&self) -> Result<Settings> {
        let bytes = match ev_store::fs::read(&self.settings_path, 64 << 10) {
            Ok(bytes) => bytes,
            Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                b"{}".to_vec()
            }
            Err(error) => {
                return Err(SessionError::unavailable(format!(
                    "{SETTINGS_FILE} is unreadable: {error}"
                )));
            }
        };
        let mut settings: Settings = serde_json::from_slice(&bytes)
            .map_err(|error| SessionError::unavailable(format!("{SETTINGS_FILE}: {error}")))?;
        settings.warm_pull_requests_per_hour = settings.warm_pull_requests_per_hour.min(1200);
        for url in [&settings.api_url, &settings.web_url] {
            if !secure_url(url) {
                return Err(SessionError::unavailable(format!(
                    "{SETTINGS_FILE}: {url} must be HTTPS, or HTTP on a loopback address"
                )));
            }
        }
        settings.token = settings.token.trim().to_string();
        if settings.token.is_empty()
            && (settings.web_url.trim_end_matches('/') != GITHUB_WEB
                || settings.api_url.trim_end_matches('/') != GITHUB_API)
        {
            return Err(SessionError::unavailable(format!(
                "{SETTINGS_FILE} needs a token for {}: the GitHub CLI's login is used only for github.com",
                settings.api_url
            )));
        }
        if settings.token.chars().any(char::is_control) {
            return Err(SessionError::unavailable(format!(
                "{SETTINGS_FILE}: the token has control characters"
            )));
        }
        if settings
            .listed()
            .iter()
            .any(|repository| split_repository(repository).is_none())
        {
            return Err(SessionError::unavailable(format!(
                "{SETTINGS_FILE}: repositories are owner/name"
            )));
        }
        settings.generation = Sha256::digest(&bytes).into();
        Ok(settings)
    }

    /// `settings` with its credential: the file's token, or else the
    /// GitHub CLI's login, which `settings()` allows only for GitHub.com.
    async fn credentialed(&self, mut settings: Settings) -> Result<Settings> {
        if settings.token.is_empty() {
            settings.token = self.gh_token(false).await?;
        }
        Ok(settings)
    }

    /// The GitHub CLI's token for github.com, as `gh auth token` prints it.
    /// One ask at a time, off the runtime's workers and within a deadline;
    /// a token is reused for minutes, a failure for seconds.
    async fn gh_token(&self, fresh: bool) -> Result<String> {
        let mut cached = self.gh_token.lock().await;
        if let Some((answer, read)) = cached.as_ref() {
            let ttl = if answer.is_ok() {
                GH_TTL
            } else {
                GH_FAILURE_TTL
            };
            if read.elapsed()
                < if fresh {
                    ttl.min(Duration::from_secs(1))
                } else {
                    ttl
                }
            {
                return answer.clone().map_err(SessionError::unavailable);
            }
        }
        let answer = self.ask_gh().await;
        *cached = Some((answer.clone(), Instant::now()));
        answer.map_err(SessionError::unavailable)
    }

    async fn ask_gh(&self) -> std::result::Result<String, String> {
        for program in &self.gh_programs {
            let Ok(child) = tokio::process::Command::new(program)
                .args(["auth", "token", "--hostname", "github.com"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
            else {
                continue;
            };
            // past the deadline the wait is dropped, and the child with it,
            // which kills it.
            let Ok(Ok(out)) =
                tokio::time::timeout(self.gh_deadline, child.wait_with_output()).await
            else {
                return Err(format!(
                    "the GitHub CLI did not answer within {} seconds",
                    self.gh_deadline.as_secs_f32()
                ));
            };
            let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !token.is_empty() && !token.chars().any(char::is_control) {
                return Ok(token);
            }
        }
        Err(format!(
            "this server has no GitHub login; run `gh auth login` on its machine, \
             or add a token to {SETTINGS_FILE} in its configuration directory"
        ))
    }

    /// Resolve a worktree remote against this server's configured GitHub host.
    pub fn worktree_repository(
        &self,
        remote: &str,
    ) -> Result<ev_protocol::git_review::GitHubRepository> {
        let unavailable = || {
            SessionError::new(
                ErrorCode::Forbidden,
                "GitHub access is not configured for this repository on this server",
            )
        };
        let settings = self.settings()?;
        let web = reqwest::Url::parse(&settings.web_url).map_err(|_| unavailable())?;
        let (host, port, path) = if let Ok(url) = reqwest::Url::parse(remote) {
            if !matches!(url.scheme(), "https" | "http" | "ssh" | "git") {
                return Err(unavailable());
            }
            let port = if matches!(url.scheme(), "http" | "https") {
                url.port_or_known_default()
            } else {
                web.port_or_known_default()
            };
            (
                url.host_str().unwrap_or_default().to_owned(),
                port,
                url.path().trim_start_matches('/').to_owned(),
            )
        } else {
            let (host, path) = remote.split_once(':').ok_or_else(unavailable)?;
            let host = host.rsplit('@').next().unwrap_or_default();
            (
                host.to_owned(),
                web.port_or_known_default(),
                path.to_owned(),
            )
        };
        if !web
            .host_str()
            .is_some_and(|expected| expected.eq_ignore_ascii_case(&host))
            || port != web.port_or_known_default()
        {
            return Err(unavailable());
        }
        let path = path.trim_end_matches('/');
        let full = path.strip_suffix(".git").unwrap_or(path);
        settings.check_allowed(full).map_err(|_| unavailable())?;
        // the operator's spelling, if there is one.
        let named = settings
            .listed()
            .iter()
            .find(|repo| repo.eq_ignore_ascii_case(full))
            .map_or(full, String::as_str);
        let (owner, name) = split_repository(named).ok_or_else(unavailable)?;
        Ok(ev_protocol::git_review::GitHubRepository {
            web_url: settings.web_url.trim_end_matches('/').to_owned(),
            owner: owner.into(),
            name: name.into(),
        })
    }

    /// The scope of a request on `owner/name`: the repository must be one
    /// the operator listed, and the credential must answer as an account.
    pub(crate) async fn access(&self, owner: &str, name: &str) -> Result<Access> {
        if !valid_segment(owner) || !valid_segment(name) {
            return Err(SessionError::invalid("a repository is owner/name"));
        }
        self.access_configured(owner, name, self.settings()?).await
    }

    async fn access_configured(
        &self,
        owner: &str,
        name: &str,
        settings: Settings,
    ) -> Result<Access> {
        self.access_with_refresh(owner, name, settings, false, None)
            .await
    }

    async fn access_with_refresh(
        &self,
        owner: &str,
        name: &str,
        mut settings: Settings,
        fresh: bool,
        watch: Option<Arc<Mutex<WatchCache>>>,
    ) -> Result<Access> {
        if !valid_segment(owner) || !valid_segment(name) {
            return Err(SessionError::invalid("a repository is owner/name"));
        }
        settings.check_allowed(&format!("{owner}/{name}"))?;
        // the repository is authorized before any credential is looked for.
        if settings.token.is_empty() {
            settings.token = self.gh_token(fresh).await?;
        }
        let credential = credential(&settings);
        if let Some(watch) = &watch {
            crate::lock(watch)
                .answers
                .retain(|(scope, _, _), _| scope == &credential);
        }
        let login = self.login(&settings, &credential, watch.as_deref()).await?;
        Ok(Access {
            settings,
            watch,
            login,
            credential,
            owner: owner.into(),
            name: name.into(),
        })
    }

    async fn login(
        &self,
        settings: &Settings,
        credential: &str,
        watch: Option<&Mutex<WatchCache>>,
    ) -> Result<String> {
        if let Some((login, at)) = crate::lock(&self.logins).get(credential)
            && at.elapsed() < LOGIN_TTL
        {
            return Ok(login.clone());
        }
        let _gate = read_gate(&self.login_gates, credential.to_owned()).await;
        if let Some((login, at)) = crate::lock(&self.logins).get(credential)
            && at.elapsed() < LOGIN_TTL
        {
            return Ok(login.clone());
        }
        let answer = self
            .read_json(settings, credential, "/user", &[], watch)
            .await?;
        let answer = check(answer, "the account")?;
        let login = answer.body["login"]
            .as_str()
            .filter(|login| !login.is_empty())
            .ok_or_else(|| {
                SessionError::unavailable("GitHub did not say whose credential this is")
            })?
            .to_owned();
        crate::lock(&self.logins).insert(credential.into(), (login.clone(), Instant::now()));
        Ok(login)
    }

    /// REST reads can retry a dropped connection; writes are sent once.
    async fn request(
        &self,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> std::result::Result<Answer, Transport> {
        self.request_bytes(settings, method, path, query, body)
            .await
            .map(RawAnswer::decode)
    }

    async fn request_bytes(
        &self,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> std::result::Result<RawAnswer, Transport> {
        let read = method == Method::GET;
        Self::send_github(
            self.github_request(settings, method, path, query),
            body,
            read,
        )
        .await
    }

    async fn graphql_read(
        &self,
        settings: &Settings,
        body: &Value,
    ) -> std::result::Result<Answer, Transport> {
        self.graphql(true, settings, body).await
    }

    async fn graphql_mutation(
        &self,
        settings: &Settings,
        body: &Value,
    ) -> std::result::Result<Answer, Transport> {
        self.graphql(false, settings, body).await
    }

    async fn graphql(
        &self,
        read: bool,
        settings: &Settings,
        body: &Value,
    ) -> std::result::Result<Answer, Transport> {
        let client = if read { &self.client } else { &self.mutations };
        let request =
            Self::build_github_request(client, settings, Method::POST, graphql_path(settings), &[]);
        Self::send_github(request, Some(body), read)
            .await
            .map(RawAnswer::decode)
    }

    async fn send_github(
        mut request: reqwest::RequestBuilder,
        body: Option<&Value>,
        read: bool,
    ) -> std::result::Result<RawAnswer, Transport> {
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(serde_json::to_vec(body).unwrap_or_default());
        }
        let response = if read {
            send_read(request).await
        } else {
            request.send().await
        };
        let response = response.map_err(|error| {
            if error.is_connect() {
                Transport::NotSent
            } else {
                Transport::Lost(error.without_url().to_string())
            }
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = read_bounded(response, 16 << 20)
            .await
            .map_err(Transport::Lost)?;
        Ok(RawAnswer {
            status,
            headers,
            bytes,
        })
    }

    fn github_request(
        &self,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
    ) -> reqwest::RequestBuilder {
        let client = if method == Method::GET {
            &self.client
        } else {
            &self.mutations
        };
        Self::build_github_request(client, settings, method, path, query)
    }

    fn build_github_request(
        client: &reqwest::Client,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
    ) -> reqwest::RequestBuilder {
        let url = format!("{}{path}", settings.api_url.trim_end_matches('/'));
        client
            .request(method, &url)
            .query(query)
            .bearer_auth(settings.token.trim())
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
    }

    async fn read_json(
        &self,
        settings: &Settings,
        credential: &str,
        path: &str,
        query: &[(&str, String)],
        watch: Option<&Mutex<WatchCache>>,
    ) -> Result<Answer> {
        let Some(watch) = watch else {
            return self
                .request(settings, Method::GET, path, query, None)
                .await
                .map_err(transport_error);
        };
        if let Some(error) = crate::lock(watch).wait_error() {
            return Err(error);
        }
        let key = (
            credential.to_owned(),
            path.to_owned(),
            query
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        );
        let etag = crate::lock(watch)
            .answers
            .get(&key)
            .map(|(answer, _)| answer)
            .filter(|answer| {
                // A new discussion page changes Link but not the full page's body or ETag.
                !(answer.next_page().is_none()
                    && answer.body.as_array().is_some_and(|rows| {
                        query.iter().any(|(name, value)| {
                            *name == "per_page" && value.parse::<usize>().ok() == Some(rows.len())
                        })
                    }))
            })
            .and_then(|answer| answer.headers.get(ETAG).cloned());
        let mut request = self.github_request(settings, Method::GET, path, query);
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = send_read(request).await.map_err(|error| {
            if error.is_connect() {
                transport_error(Transport::NotSent)
            } else {
                transport_error(Transport::Lost(error.without_url().to_string()))
            }
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        // Even a dropped body can carry an authoritative backoff in the headers.
        let bytes = read_bounded(response, 16 << 20).await;
        let answer = Answer {
            status,
            headers,
            body: bytes
                .as_ref()
                .ok()
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or(Value::Null),
        };
        if let (_, Some(until)) = warm::Rate::feedback(&answer) {
            let mut cache = crate::lock(watch);
            cache.blocked_until = cache.blocked_until.max(Some(until));
        }
        bytes.map_err(|error| transport_error(Transport::Lost(error)))?;
        if status == StatusCode::NOT_MODIFIED
            && let Some((previous, used)) = crate::lock(watch).answers.get_mut(&key)
        {
            // Keep pagination metadata when a 304 doesn't repeat it.
            for name in [ETAG, LINK] {
                if let Some(value) = answer.headers.get(&name) {
                    previous.headers.insert(name, value.clone());
                }
            }
            *used = true;
            return Ok(previous.clone());
        }
        if answer.status.is_success() && !answer.body.is_null() && answer.headers.contains_key(ETAG)
        {
            crate::lock(watch)
                .answers
                .insert(key, (answer.clone(), true));
        } else if answer.status.is_success()
            || (matches!(answer.status.as_u16(), 401 | 403 | 404 | 410) && !rate_limited(&answer))
        {
            crate::lock(watch).answers.remove(&key);
        }
        Ok(answer)
    }

    /// A read of the repository: transport failures and refusals are errors.
    pub(crate) async fn get(
        &self,
        access: &Access,
        rest: &str,
        query: &[(&str, String)],
        what: &str,
    ) -> Result<Answer> {
        let answer = self
            .read_json(
                &access.settings,
                &access.credential,
                &access.repo_path(rest),
                query,
                access.watch.as_deref(),
            )
            .await?;
        if rest == "/pulls" {
            self.note_pull_list_denial(access, &answer);
        }
        let answer = check(answer, what)?;
        // `request` reads a corrupt body as null, which no read answers:
        // taken as data, it would pass for an empty item.
        if answer.body.is_null() {
            return Err(SessionError::unavailable(format!(
                "GitHub returned an unreadable answer for {what}"
            )));
        }
        Ok(answer)
    }

    /// Every page of a list, up to `pages`. The flag says whether the list
    /// ended within them.
    async fn all_pages(
        &self,
        access: &Access,
        rest: &str,
        query: &[(&str, String)],
        what: &str,
        pages: u32,
    ) -> Result<(Vec<Value>, bool)> {
        let mut items = Vec::new();
        let mut page = 1;
        for _ in 0..pages {
            let mut query = query.to_vec();
            query.push(("per_page", "100".into()));
            query.push(("page", page.to_string()));
            let answer = self.get(access, rest, &query, what).await?;
            let rows = answer.body.as_array().ok_or_else(|| {
                SessionError::unavailable(format!("GitHub returned unreadable {what}"))
            })?;
            items.extend(rows.iter().cloned());
            match answer.next_page() {
                Some(next) if next > page => page = next,
                _ => return Ok((items, true)),
            }
        }
        Ok((items, false))
    }

    /// The account, the web address, and the repositories configured.
    pub async fn connection(&self) -> Result<Value> {
        let settings = self.credentialed(self.settings()?).await?;
        let credential = credential(&settings);
        let login = self.login(&settings, &credential, None).await?;
        Ok(json!({
            "web_url": settings.web_url,
            "login": login,
            "repositories": settings.listed().iter().map(|full| {
                let (owner, name) = split_repository(full).unwrap_or_default();
                json!({"owner": owner, "name": name, "full_name": full})
            }).collect::<Vec<_>>(),
        }))
    }

    /// A repository and what the server's account may do in it.
    pub async fn repository(&self, owner: &str, name: &str) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let (viewer, counts) = tokio::try_join!(self.viewer(&access), async {
            Ok(self.bounded_open_counts(&access).await)
        })?;
        Ok(json!({
            "full_name": access.repository(),
            "viewer": viewer,
            "open_issues": counts.0,
            "open_pulls": counts.1,
        }))
    }

    pub async fn repository_viewer(&self, owner: &str, name: &str) -> Result<Value> {
        let access = self.access(owner, name).await?;
        Ok(json!({ "viewer": self.viewer(&access).await? }))
    }

    pub async fn repository_counts(&self, owner: &str, name: &str) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let (issues, pulls) = self.bounded_open_counts(&access).await;
        Ok(json!({ "open_issues": issues, "open_pulls": pulls }))
    }

    async fn bounded_open_counts(&self, access: &Access) -> (Option<u64>, Option<u64>) {
        tokio::time::timeout(OPEN_COUNTS_TIMEOUT, self.open_counts(access))
            .await
            .unwrap_or_default()
    }

    async fn open_counts(&self, access: &Access) -> (Option<u64>, Option<u64>) {
        let query = "query OpenCounts($owner:String!,$name:String!){repository(owner:$owner,name:$name){issues(first:1,states:OPEN){totalCount} pullRequests(first:1,states:OPEN){totalCount}}}";
        let body =
            json!({"query": query, "variables": {"owner": access.owner, "name": access.name}});
        let Ok(answer) = self.graphql_read(&access.settings, &body).await else {
            return (None, None);
        };
        if !answer.status.is_success() {
            return (None, None);
        }
        let repository = &answer.body["data"]["repository"];
        (
            repository["issues"]["totalCount"].as_u64(),
            repository["pullRequests"]["totalCount"].as_u64(),
        )
    }

    fn preview_generation(&self, access: &Access) -> String {
        hex(ring::hmac::sign(
            &self.preview_key,
            format!(
                "{}:{:?}:{}",
                access.credential, access.settings.generation, access.login
            )
            .as_bytes(),
        )
        .as_ref())
    }

    async fn viewer(&self, access: &Access) -> Result<Value> {
        let answer = self.get(access, "", &[], "the repository").await?;
        Ok(viewer(access, &answer.body))
    }

    /// One bounded page of the repository's label catalog.
    pub async fn labels(&self, owner: &str, name: &str, page: u32) -> Result<Value> {
        if page == 0 {
            return Err(SessionError::invalid("page must be positive"));
        }
        let access = self.access(owner, name).await?;
        let answer = self
            .get(
                &access,
                "/labels",
                &[("per_page", "100".into()), ("page", page.to_string())],
                "labels",
            )
            .await?;
        let unreadable = || SessionError::unavailable("GitHub returned unreadable labels");
        let rows = answer
            .body
            .as_array()
            .filter(|rows| rows.len() <= 100)
            .ok_or_else(unreadable)?;
        let labels = rows
            .iter()
            .map(|row| {
                let name = row["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(unreadable)?;
                let color = row["color"]
                    .as_str()
                    .filter(|color| {
                        color.len() == 6 && color.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    .ok_or_else(unreadable)?;
                let description = &row["description"];
                if !(description.is_null() || description.is_string()) {
                    return Err(unreadable());
                }
                Ok(json!({"name":name,"color":color,"description":description}))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"labels":labels,"next_page":answer.next_page().filter(|next| *next > page)}))
    }

    /// One page of issues or pull requests. `page` is GitHub's page
    /// number, the cursor a client passes back.
    pub async fn list(
        &self,
        owner: &str,
        name: &str,
        kind: Kind,
        state: &str,
        page: u32,
    ) -> Result<Value> {
        self.list_filtered(owner, name, kind, state, page, None)
            .await
    }

    async fn list_filtered(
        &self,
        owner: &str,
        name: &str,
        kind: Kind,
        state: &str,
        page: u32,
        head: Option<&str>,
    ) -> Result<Value> {
        if !matches!(state, "open" | "closed" | "all") {
            return Err(SessionError::invalid("state is open, closed or all"));
        }
        let access = self.access(owner, name).await?;
        let page = page.max(1);
        let mut items = Vec::new();
        let mut cursor = Some(page);
        // the issues endpoint lists pull requests too; a page of only those
        // shows nothing, so follow a few upstream pages for one that shows.
        for _ in 0..3 {
            let Some(current) = cursor else { break };
            let mut query = list_query(state, current).to_vec();
            if let Some(head) = head {
                query.push(("head", head.into()));
            }
            let answer = self
                .get(&access, kind.list_path(), &query, kind.plural())
                .await?;
            let rows = answer.body.as_array().ok_or_else(|| {
                SessionError::unavailable(format!("GitHub returned unreadable {}", kind.plural()))
            })?;
            items.extend(
                rows.iter()
                    .filter(|row| kind == Kind::Pull || row.get("pull_request").is_none())
                    .map(|row| summary(row, kind)),
            );
            cursor = answer.next_page().filter(|next| *next > current);
            if !items.is_empty() {
                break;
            }
        }
        Ok(json!({
            "repository": access.repository(),
            "kind": kind.singular(),
            "state": state,
            "page": page,
            "next": cursor,
            "items": items,
        }))
    }

    /// An issue with its conversation.
    pub async fn issue(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        let access = self.access(owner, name).await?;
        self.issue_detail(&access, number).await
    }

    pub async fn refresh_issue(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        let access = self
            .access_with_refresh(owner, name, self.settings()?, true, None)
            .await?;
        self.issue_detail(&access, number).await
    }

    async fn issue_detail(&self, access: &Access, number: u64) -> Result<Value> {
        let ((mut item, comments, complete), viewer) = tokio::try_join!(
            self.issue_content(access, number, true),
            self.viewer(access),
        )?;
        item["actions"] = actions(&viewer, &item, false);
        Ok(json!({
            "repository": access.repository(),
            "viewer": viewer,
            "item": item,
            "comments": comments,
            "preview_generation": self.preview_generation(access),
            "complete": complete,
        }))
    }

    async fn issue_content(
        &self,
        access: &Access,
        number: u64,
        previews: bool,
    ) -> Result<(Value, Vec<Value>, bool)> {
        let path = format!("/issues/{number}");
        let issue = self.get(access, &path, &[], "the issue").await?;
        if issue.body.get("pull_request").is_some() {
            return Err(SessionError::new(
                ErrorCode::NotFound,
                format!("#{number} is a pull request"),
            ));
        }
        let (comments, complete) = self
            .all_pages(
                access,
                &format!("/issues/{number}/comments"),
                &[],
                "comments",
                DISCUSSION_PAGES,
            )
            .await?;
        let mut item = summary(&issue.body, Kind::Issue);
        item["body"] = json!(strip_marker(text(&issue.body, "body")));
        if previews {
            item["preview_revision"] = json!(preview_revision(&issue.body));
        }
        item["locked"] = json!(issue.body["locked"].as_bool().unwrap_or(false));
        let comments = comments
            .iter()
            .map(|c| {
                if previews {
                    preview_comment(c, &access.login)
                } else {
                    comment(c, &access.login)
                }
            })
            .collect();
        Ok((item, comments, complete))
    }

    // GitHub serves live data. Do not attach the first pins if either moved
    // while reading the files or discussion.
    async fn check_pull_pins(
        &self,
        access: &Access,
        path: &str,
        before: PullPins<'_>,
        conflict_message: &str,
    ) -> Result<()> {
        let after = self.get(access, path, &[], "the pull request").await?;
        if PullPins::of(&after.body)? != before {
            return Err(SessionError::conflict(conflict_message));
        }
        Ok(())
    }

    /// A pull request with its conversation, reviews and inline threads.
    pub async fn pull(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        self.pull_detail(&self.access(owner, name).await?, number)
            .await
    }

    pub async fn refresh_pull(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        let access = self
            .access_with_refresh(owner, name, self.settings()?, true, None)
            .await?;
        self.pull_detail(&access, number).await
    }

    async fn pull_detail(&self, access: &Access, number: u64) -> Result<Value> {
        let path = format!("/pulls/{number}");
        let (pull, repository) = tokio::try_join!(
            self.get(access, &path, &[], "the pull request"),
            self.get(access, "", &[], "the repository"),
        )?;
        let viewer = viewer(access, &repository.body);
        let pins = PullPins::of(&pull.body)?;
        let paths = [
            format!("/issues/{number}/comments"),
            format!("/pulls/{number}/reviews"),
            format!("/pulls/{number}/comments"),
        ];
        let (comments, reviews, inline, (resolution, facts)) = tokio::try_join!(
            self.all_pages(access, &paths[0], &[], "comments", DISCUSSION_PAGES),
            self.all_pages(access, &paths[1], &[], "reviews", DISCUSSION_PAGES),
            self.all_pages(access, &paths[2], &[], "review comments", DISCUSSION_PAGES),
            // commits and checks ride on the thread query, so they cost no request
            async { Ok(self.resolution_with_facts(access, number).await) },
        )?;
        self.check_pull_pins(
            access,
            &path,
            pins,
            "the pull request changed while reading discussion; reload the detail",
        )
        .await?;
        let mut item = summary(&pull.body, Kind::Pull);
        item["body"] = json!(strip_marker(text(&pull.body, "body")));
        item["preview_revision"] = json!(preview_revision(&pull.body));
        item["locked"] = json!(pull.body["locked"].as_bool().unwrap_or(false));
        item["head"] = branch(&pull.body["head"]);
        item["base"] = branch(&pull.body["base"]);
        item["mergeable"] = pull.body["mergeable"].clone();
        item["mergeable_state"] = pull.body["mergeable_state"].clone();
        for key in ["additions", "deletions", "merged_at", "closed_at"] {
            item[key] = pull.body[key].clone();
        }
        if pull.body["merged_by"].is_object() {
            item["merged_by"] = user(&pull.body["merged_by"]);
        }
        item["requested_reviewers"] = requested_reviewers(&pull.body);
        let merged = item["state"] == "merged";
        item["actions"] = actions(&viewer, &item, merged);
        // GitHub refuses an approval of one's own pull request.
        item["actions"]["approve"] = json!(
            matches!(text(&item, "state"), "open" | "draft")
                && item["author"]["login"] != viewer["login"]
        );
        item["actions"]["merge"] = json!(
            text(&item, "state") == "open"
                && matches!(text(&viewer, "permission"), "admin" | "maintain" | "write")
        );
        let mut detail = json!({
            "repository": access.repository(),
            "viewer": viewer,
            "merge_methods": writes::merge::allowed(&repository.body),
            "item": item,
            "comments": comments.0.iter().map(|c| preview_comment(c, &access.login)).collect::<Vec<_>>(),
            "head_sha": pins.head,
            "base_sha": pins.base,
            "reviews": reviews.0.iter().map(review).collect::<Vec<_>>(),
            "threads": capture::threads(&inline.0, &access.login, resolution.as_deref().unwrap_or_default(), true),
            "preview_generation": self.preview_generation(access),
            "complete": comments.1 && reviews.1 && inline.1,
        });
        if let Some(commits) = facts.commits {
            detail["commits"] = commits;
        }
        // the rollup is of the last commit GitHub listed: say nothing about
        // checks unless that commit is the head these pins name
        if let Some((sha, checks)) = facts.checks
            && sha == pins.head
        {
            detail["checks"] = checks;
        }
        Ok(detail)
    }
}

/// The logins and team names whose review is still requested.
fn requested_reviewers(pull: &Value) -> Value {
    let names = |list: &str, key: &str| {
        pull[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(move |row| row[key].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let mut all = names("requested_reviewers", "login");
    all.extend(names("requested_teams", "name"));
    json!(all)
}

fn graphql_path(settings: &Settings) -> &'static str {
    if settings.api_url.trim_end_matches('/').ends_with("/api/v3") {
        "/../graphql"
    } else {
        "/graphql"
    }
}

/// Issues or pull requests.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Issue,
    Pull,
}
impl Kind {
    fn list_path(self) -> &'static str {
        match self {
            Self::Issue => "/issues",
            Self::Pull => "/pulls",
        }
    }
    fn plural(self) -> &'static str {
        match self {
            Self::Issue => "issues",
            Self::Pull => "pull requests",
        }
    }
    fn singular(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Pull => "pull",
        }
    }
}

fn list_query(state: &str, page: u32) -> [(&str, String); 5] {
    [
        ("state", state.into()),
        ("per_page", "30".into()),
        ("page", page.to_string()),
        ("sort", "updated".into()),
        ("direction", "desc".into()),
    ]
}

/// A row of a list: the same shape for both kinds. A pull request's state
/// is `draft`, `open`, `closed` or `merged`; an issue's `open` or `closed`.
fn summary(row: &Value, kind: Kind) -> Value {
    let state = match (kind, text(row, "state")) {
        (Kind::Pull, _)
            if row["merged_at"].is_string()
                || row["pull_request"]["merged_at"].is_string()
                || row["merged"] == true =>
        {
            "merged"
        }
        (Kind::Pull, "open") if row["draft"] == true => "draft",
        (_, "open") => "open",
        _ => "closed",
    };
    json!({
        "id": row["id"],
        "number": row["number"],
        "kind": kind.singular(),
        "title": text(row, "title"),
        "state": state,
        "state_reason": row["state_reason"],
        "author": user(&row["user"]),
        "comments": row["comments"],
        "created_at": row["created_at"],
        "updated_at": row["updated_at"],
        "html_url": row["html_url"],
        "labels": row["labels"].as_array().map(|labels| labels.iter().map(|l| text(l, "name")).collect::<Vec<_>>()).unwrap_or_default(),
    })
}

/// The server's account in a repository GitHub described.
fn viewer(access: &Access, repository: &Value) -> Value {
    let permissions = &repository["permissions"];
    let role = ["admin", "maintain", "push", "triage", "pull"]
        .into_iter()
        .find(|role| permissions[*role].as_bool() == Some(true))
        .unwrap_or("none");
    json!({
        "login": access.login,
        "permission": match role { "push" => "write", "pull" => "read", other => other },
        "private": repository["private"].as_bool().unwrap_or(false),
        "default_branch": repository["default_branch"],
    })
}

/// What the server's account may do with an item, from its permission and
/// the item's state. GitHub still decides; a refusal refreshes these.
fn actions(viewer: &Value, item: &Value, merged: bool) -> Value {
    let permission = text(viewer, "permission");
    let writer = matches!(permission, "admin" | "maintain" | "write");
    let author = item["author"]["login"] == viewer["login"];
    let locked = item["locked"] == true;
    json!({
        "comment": !locked || writer,
        "edit": writer || author,
        "close": (writer || author) && matches!(text(item, "state"), "open" | "draft"),
        "reopen": (writer || author) && text(item, "state") == "closed" && !merged,
    })
}

/// The commits a pull request names, by which a read tells that it moved.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PullPins<'a> {
    head: &'a str,
    base: &'a str,
}

impl<'a> PullPins<'a> {
    fn of(pull: &'a Value) -> Result<Self> {
        let head = text(&pull["head"], "sha");
        let base = text(&pull["base"], "sha");
        if head.is_empty() || base.is_empty() {
            return Err(SessionError::unavailable(
                "GitHub did not name the pull request's head and base",
            ));
        }
        Ok(Self { head, base })
    }
}

fn branch(value: &Value) -> Value {
    json!({
        "ref": value["ref"],
        "sha": value["sha"],
        "label": value["label"],
        "repository": value["repo"]["full_name"],
    })
}

pub(crate) fn user(value: &Value) -> Value {
    json!({"login": value["login"], "type": value["type"]})
}

fn preview_revision(value: &Value) -> Option<String> {
    value["body"]
        .as_str()
        .filter(|body| body.len() <= 256 << 10)
        .map(|body| format!("{:x}", Sha256::digest(body)))
}

fn preview_comment(value: &Value, login: &str) -> Value {
    let mut row = comment(value, login);
    row["preview_revision"] = json!(preview_revision(value));
    row
}

fn comment(value: &Value, login: &str) -> Value {
    json!({
        "id": value["id"],
        "author": user(&value["user"]),
        "body": strip_marker(text(value, "body")),
        "created_at": value["created_at"],
        "updated_at": value["updated_at"],
        "html_url": value["html_url"],
        "editable": text(&value["user"], "login") == login,
    })
}

fn review(value: &Value) -> Value {
    json!({
        "id": value["id"],
        "author": user(&value["user"]),
        "state": value["state"],
        "body": strip_review_wrapper(text(value, "body")),
        "preview_revision": preview_revision(value),
        "commit_id": value["commit_id"],
        "submitted_at": value["submitted_at"],
        "html_url": value["html_url"],
    })
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// The marker that identifies what one write operation created, hidden in
/// rendered Markdown. Clients read bodies without it.
pub(crate) fn marker(id: &str) -> String {
    format!("<!-- ev-operation:{id} -->")
}
fn review_wrapper(body: &str) -> Option<(&str, &str)> {
    let (line, summary) = body
        .split_once("\r\n\r\n")
        .filter(|(line, _)| !line.contains('\n'))
        .or_else(|| body.split_once("\n\n"))
        .unwrap_or((body, ""));
    let id = line
        .strip_prefix("<!-- ev-operation:")?
        .strip_suffix(" -->")?;
    (id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some((id, summary))
}

fn strip_review_wrapper(body: &str) -> &str {
    review_wrapper(body).map_or(body, |(_, summary)| summary)
}

pub(crate) fn strip_marker(body: &str) -> String {
    let Some(start) = body.rfind("<!-- ev-operation:") else {
        return body.to_owned();
    };
    let rest = &body[start..];
    match rest.find("-->") {
        Some(end) if rest[end + 3..].trim().is_empty() => body[..start].trim_end().to_owned(),
        _ => body.to_owned(),
    }
}

/// A refusal from GitHub as an error a client can branch on.
pub(crate) fn check(answer: Answer, what: &str) -> Result<Answer> {
    if answer.status.is_success() {
        return Ok(answer);
    }
    Err(refusal(&answer, what))
}

pub(crate) fn refusal(answer: &Answer, what: &str) -> SessionError {
    refusal_with_query_hint(answer, what, None)
}

fn refusal_with_query_hint(answer: &Answer, what: &str, query_hint: Option<&str>) -> SessionError {
    let status = answer.status.as_u16();
    let code = match status {
        _ if rate_limited(answer) => ErrorCode::Unavailable,
        401 | 403 => ErrorCode::Forbidden,
        404 | 410 => ErrorCode::NotFound,
        405 | 409 | 422 => ErrorCode::Invalid,
        _ => ErrorCode::Unavailable,
    };
    let details = refusal_details(&answer.body);
    let details = if details.is_empty() {
        "GitHub gave no reason".into()
    } else {
        details.join("; ")
    };
    let next = next_step(answer, query_hint);
    SessionError::new(
        code,
        format!("GitHub answered {status} for {what}: {details}. {next}."),
    )
}

/// What GitHub says of a refusal, bounded.
fn refusal_details(body: &Value) -> Vec<String> {
    // a 422's message is often only "Unprocessable Entity"; the reason,
    // such as refusing a review of one's own pull request, is in `errors`.
    let mut details = Vec::new();
    let message = text(body, "message");
    if !message.is_empty() {
        details.push(ev_tools::cap_at(message, 300));
    }
    for error in body["errors"].as_array().into_iter().flatten().take(4) {
        let parts: Vec<_> = ["resource", "field", "code", "message"]
            .into_iter()
            .filter_map(|key| error[key].as_str())
            .map(|part| ev_tools::cap_at(part, 120))
            .collect();
        if let Some(detail) = error.as_str() {
            details.push(ev_tools::cap_at(detail, 200));
        } else if !parts.is_empty() {
            details.push(parts.join(" "));
        }
    }
    details
}

/// What a person or a model can do about a refusal.
fn next_step(answer: &Answer, query_hint: Option<&str>) -> String {
    let status = answer.status.as_u16();
    let header = |name| answer.headers.get(name).and_then(|v| v.to_str().ok());
    if rate_limited(answer) {
        let wait = rate_limit_wait(answer);
        format!("Wait at least {wait} seconds before another request")
    } else if let (422, Some(hint)) = (status, query_hint) {
        hint.into()
    } else if status == 401 {
        "Check the server credential with gh auth status; renew it with gh auth login on the server if needed".into()
    } else if status == 403 {
        let granted = header("x-oauth-scopes");
        let missing = header("x-accepted-oauth-scopes").and_then(|accepted| {
            let granted = granted?;
            accepted.split(',').map(str::trim).find(|scope| {
                matches!(*scope, "repo" | "workflow" | "read:org")
                    && !granted.split(',').map(str::trim).any(|s| s == *scope)
            })
        });
        if let Some(scope) = missing {
            format!(
                "For a gh-managed credential, request the reported scope with gh auth refresh -h github.com -s {scope} and check repository permissions"
            )
        } else {
            "The cause is not confirmed; check the server account's repository access and token permissions".into()
        }
    } else if matches!(status, 301 | 302 | 307 | 308) {
        "Check whether the repository was renamed or moved and verify its current owner/name".into()
    } else if matches!(status, 404 | 410) {
        "Verify the repository and target ID, and that the server account can see them".into()
    } else {
        "Check the GitHub details and read the target again before deciding whether to retry".into()
    }
}

/// The seconds that GitHub asks a limited client to wait.
fn rate_limit_wait(answer: &Answer) -> u64 {
    let header = |name| answer.headers.get(name).and_then(|v| v.to_str().ok());
    header("retry-after")
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            (header("x-ratelimit-remaining") == Some("0"))
                .then(|| {
                    let reset = header("x-ratelimit-reset")?.parse::<i64>().ok()?;
                    Some(
                        reset
                            .saturating_sub(chrono::Utc::now().timestamp())
                            .max(1)
                            .cast_unsigned(),
                    )
                })
                .flatten()
        })
        .unwrap_or(60)
}

/// Whether GitHub refused this answer for a rate limit rather than for what
/// the request named. A secondary limit arrives as a 403 with `retry-after`
/// or a rate-limit message, so it must be classified before the generic
/// access denial of that status.
pub(crate) fn rate_limited(answer: &Answer) -> bool {
    answer.status == StatusCode::TOO_MANY_REQUESTS
        || (answer.status == StatusCode::FORBIDDEN
            && (answer
                .headers
                .get("x-ratelimit-remaining")
                .is_some_and(|value| value == "0")
                || answer.headers.contains_key("retry-after")
                || text(&answer.body, "message")
                    .to_ascii_lowercase()
                    .contains("rate limit")))
}

#[allow(clippy::needless_pass_by_value)] // used as a `map_err` callback.
pub(crate) fn transport_error(error: Transport) -> SessionError {
    match error {
        Transport::NotSent => SessionError::unavailable("GitHub is not reachable"),
        Transport::Lost(_) => SessionError::unavailable("the connection to GitHub failed"),
    }
}

enum BoundedReadError {
    Transport(reqwest::Error),
    TooLarge,
}

impl BoundedReadError {
    fn message(self) -> String {
        match self {
            Self::Transport(error) => error.without_url().to_string(),
            Self::TooLarge => "GitHub's answer exceeds its size limit".into(),
        }
    }
}

// A peer can close a pooled connection before the response headers. Only
// replay a read, not an HTTP refusal, a failed connect, or a timeout.
async fn send_read(request: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let Some(attempt) = request.try_clone() else {
        return request.send().await;
    };
    match attempt.send().await {
        Err(error) if error.is_request() && !error.is_connect() && !error.is_timeout() => {
            request.send().await
        }
        result => result,
    }
}

async fn read_bounded(
    response: reqwest::Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, String> {
    read_bounded_classified(response, limit)
        .await
        .map_err(BoundedReadError::message)
}

async fn read_bounded_classified(
    mut response: reqwest::Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, BoundedReadError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(BoundedReadError::Transport)?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(BoundedReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// The scope a credential acts in: the API address it is sent to and a
/// digest of the token. The same token at another address may answer as
/// another account, or for another copy of the repository.
fn credential(settings: &Settings) -> String {
    let mut digest = Sha256::new();
    digest.update(settings.api_url.trim_end_matches('/').as_bytes());
    digest.update([0]);
    digest.update(settings.token.trim().as_bytes());
    hex(&digest.finalize()[..8])
}

fn secure_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some_and(|host| !host.is_empty()),
        // plain HTTP only to this machine, as a test double or a tunnel.
        "http" => parsed
            .host_str()
            .and_then(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|ip| ip.is_loopback()),
        _ => false,
    }
}

fn split_repository(full: &str) -> Option<(&str, &str)> {
    let (owner, name) = full.split_once('/')?;
    (valid_segment(owner) && valid_segment(name)).then_some((owner, name))
}

#[cfg(test)]
pub(crate) mod tests;
