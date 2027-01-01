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
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod access;
mod attachments;
pub mod capture;
mod checks;
mod files;
mod issue_input;
mod logs;
pub(crate) mod mcp;
mod refusal;
mod review;
mod rows;
mod search;
mod submitted;
mod transport;
mod warm;
mod write_reason;
mod writes;
pub use attachments::{MAX_IMAGE_BYTES, PreviewRequest};

pub(crate) use access::Access;
use access::{GH_DEADLINE, GH_PROGRAMS, Settings, credential, secure_url};
use refusal::refusal_with_query_hint;
pub(crate) use refusal::{check, rate_limited, refusal, transport_error};
use rows::{
    actions, branch, comment, preview_comment, preview_revision, requested_reviewers, review,
    review_wrapper, strip_review_wrapper, summary, viewer,
};
pub(crate) use rows::{marker, strip_marker, user};
pub(crate) use transport::{Answer, Transport};
use transport::{BoundedReadError, next_page, read_bounded, read_bounded_classified, send_read};

pub use review::ReviewComment;
pub use submitted::{ReviewPoll, ReviewSnapshot, ReviewSource, SubmittedReview};
pub use writes::{OperationRequest, Phase};

/// The settings file, `$EV_HOME/github.json`.
pub const SETTINGS_FILE: &str = "github.json";
/// One request to GitHub may take this long, connection included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Badge counts are optional, so they get less of the metadata read's time.
const OPEN_COUNTS_TIMEOUT: Duration = Duration::from_secs(1);
/// Pages a detail read follows for one kind of discussion.
const DISCUSSION_PAGES: u32 = 10;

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

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn split_repository(full: &str) -> Option<(&str, &str)> {
    let (owner, name) = full.split_once('/')?;
    (valid_segment(owner) && valid_segment(name)).then_some((owner, name))
}

#[cfg(test)]
pub(crate) mod tests;
