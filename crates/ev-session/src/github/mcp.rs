//! Native session tools over the server's GitHub service.
use super::{Access, Kind, PullPins, Service, WatchCache, writes};
use arguments::{READS, ReadArgs, WRITES, read_args, write_args};
use ev_mcp::{Builtin, Error, Result, ToolDefinition, ToolResult};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::time::{Duration, Instant};

mod arguments;

const SERVER: &str = "ev_github";
/// How often a watch looks again. A single-page poll makes seven repository
/// reads, plus an account lookup if the login cache is cold. Pagination can
/// add requests. Unchanged tagged reads usually return 304.
const WATCH_POLL: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(30)
};
const MAX_WAIT_SECONDS: u64 = 3600;

pub(crate) struct GithubMcp {
    service: Arc<Service>,
    session: String,
    /// Whether a wait should end early, for input that is waiting for it.
    yields: Box<dyn Fn() -> bool + Send + Sync>,
}

impl GithubMcp {
    pub(crate) fn new(service: Arc<Service>, session: String) -> Self {
        Self {
            service,
            session,
            yields: Box::new(|| false),
        }
    }

    pub(crate) fn yielding_to(mut self, yields: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.yields = Box::new(yields);
        self
    }

    async fn read(&self, tool: &str, a: &ReadArgs) -> crate::Result<Value> {
        let (owner, repo) = repository(&a.repository)?;
        let page = a.page.unwrap_or(1);
        let number = a.number.unwrap_or(0);
        let state = a.state.as_deref().unwrap_or("open");
        let service = &self.service;
        match tool {
            "list_issues" => service.list(owner, repo, Kind::Issue, state, page).await,
            "list_pull_requests" => {
                let head = a.head.as_deref();
                service
                    .list_filtered(owner, repo, Kind::Pull, state, page, head)
                    .await
            }
            "search_issues" => {
                let query = a.query.as_deref().unwrap_or_default();
                service
                    .search_issues(owner, repo, query, a.kind, page)
                    .await
            }
            "list_labels" => service.labels(owner, repo, page).await,
            "get_issue" => {
                let mut result = service.issue(owner, repo, number).await?;
                discussion(&mut result, a);
                Ok(result)
            }
            "get_pull_request" => self.pull_request(owner, repo, number, a).await,
            "get_discussion_page" => self.discussion_page(owner, repo, number, a).await,
            "get_body" => self.body_window(owner, repo, number, a).await,
            "get_checks" => service.checks(owner, repo, number).await,
            "get_job_log" => {
                let access = service.access(owner, repo).await?;
                self.log_window(&access, a).await
            }
            "get_operation" => {
                service
                    .observe_operation(owner, repo, a.operation_id.as_deref().unwrap_or_default())
                    .await
            }
            "list_pull_files" => self.pull_files(owner, repo, number, a).await,
            "watch_pull_request" => self.wait_for_change(owner, repo, number, a).await,
            _ => Err(crate::SessionError::invalid("unknown GitHub read")),
        }
    }

    async fn pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        a: &ReadArgs,
    ) -> crate::Result<Value> {
        let service = &self.service;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let (access, mut result) = tokio::time::timeout_at(deadline, async {
            let access = service.access(owner, repo).await?;
            let result = if a.section.as_deref() == Some("status") {
                service.pull_status(&access, number).await?
            } else {
                service.pull_detail(&access, number).await?
            };
            Ok::<_, crate::SessionError>((access, result))
        })
        .await
        .map_err(|_| crate::SessionError::unavailable(READ_DEADLINE))??;
        if a.section.as_deref() == Some("status") {
            return Ok(result);
        }
        let merge_base = self.merge_base(&access, &result, deadline).await;
        match merge_base {
            Ok(sha) => result["merge_base_sha"] = json!(sha),
            Err(error) => {
                result["merge_base_sha"] = Value::Null;
                result["merge_base_note"] = json!(ev_tools::cap_at(&error.message, 512));
            }
        }
        discussion(&mut result, a);
        Ok(result)
    }

    /// The commit a pull request's diff starts from, which it does not name.
    async fn merge_base(
        &self,
        access: &Access,
        pull: &Value,
        deadline: tokio::time::Instant,
    ) -> crate::Result<String> {
        let service = &self.service;
        let compare = format!(
            "/compare/{}...{}",
            pull["base_sha"].as_str().unwrap_or_default(),
            pull["head_sha"].as_str().unwrap_or_default()
        );
        let key = format!("{} {} {compare}", access.credential, access.repository());
        let cached = {
            let mut cache = crate::lock(&service.merge_bases);
            if cache.len() >= 128 && !cache.contains_key(&key) {
                cache.clear();
            }
            Arc::clone(cache.entry(key).or_default())
        };
        let compare_deadline = deadline.min(tokio::time::Instant::now() + Duration::from_secs(5));
        tokio::time::timeout_at(
            compare_deadline,
            cached.get_or_try_init(|| async {
                let answer = service
                    .get(
                        access,
                        &compare,
                        &[("per_page", "1".into())],
                        "the pull request merge base",
                    )
                    .await?;
                answer.body["merge_base_commit"]["sha"]
                    .as_str()
                    .filter(|sha| !sha.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        crate::SessionError::unavailable(
                            "GitHub's compare response had no merge_base_commit.sha",
                        )
                    })
            }),
        )
        .await
        .unwrap_or_else(|_| {
            Err(crate::SessionError::unavailable(
                "GitHub compare exceeded its deadline",
            ))
        })
        .cloned()
    }

    async fn discussion_page(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        a: &ReadArgs,
    ) -> crate::Result<Value> {
        let service = &self.service;
        let page = a.page.unwrap_or(1);
        let access = service.access(owner, repo).await?;
        let section = a.section.as_deref().unwrap_or_default();
        let path = match section {
            "comments" => format!("/issues/{number}/comments"),
            "reviews" => format!("/pulls/{number}/reviews"),
            "threads" => format!("/pulls/{number}/comments"),
            _ => return Err(crate::SessionError::invalid("unknown discussion section")),
        };
        let answer = fetch_discussion_page(service, &access, &path, page).await?;
        let next = answer.next_page().filter(|next| *next > page);
        let items: Vec<_> = discussion_rows(answer.body)?
            .iter()
            .map(|row| {
                let mut item = if section == "reviews" {
                    super::review(row)
                } else {
                    super::comment(row, &access.login)
                };
                if section == "threads" {
                    for key in [
                        "in_reply_to_id",
                        "path",
                        "side",
                        "line",
                        "start_line",
                        "original_line",
                        "commit_id",
                        "original_commit_id",
                    ] {
                        item[key] = row[key].clone();
                    }
                }
                trim_body(&mut item, 512, &mut false);
                item
            })
            .collect();
        Ok(
            json!({"repository":a.repository,"number":number,"section":section,"page":page,"next":next,"items":items}),
        )
    }

    async fn body_window(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        a: &ReadArgs,
    ) -> crate::Result<Value> {
        let service = &self.service;
        let access = service.access(owner, repo).await?;
        let path = match a.section.as_deref() {
            Some("issue") => format!("/issues/{number}"),
            Some("pull") => format!("/pulls/{number}"),
            Some("comments") => {
                format!("/issues/comments/{}", a.comment_id.unwrap_or_default())
            }
            Some("reviews") => format!(
                "/pulls/{number}/reviews/{}",
                a.comment_id.unwrap_or_default()
            ),
            Some("threads") => {
                format!("/pulls/comments/{}", a.comment_id.unwrap_or_default())
            }
            _ => return Err(crate::SessionError::invalid("unknown body section")),
        };
        let answer = service
            .get(&access, &path, &[], "the discussion item")
            .await?;
        let body = match answer.body.get("body") {
            Some(Value::Null) => "",
            Some(Value::String(body)) => body,
            _ => {
                return Err(crate::SessionError::unavailable(
                    "GitHub returned an unreadable body",
                ));
            }
        };
        let body = if a.section.as_deref() == Some("reviews") {
            super::strip_review_wrapper(body).to_owned()
        } else {
            super::strip_marker(body)
        };
        // reviews carry no edit time, so the text names its own version.
        let version = format!("{:x}", Sha256::digest(&body));
        if a.body_version.as_ref().is_some_and(|v| *v != version) {
            return Err(crate::SessionError::conflict(
                "the body was edited since that window; read it again from offset 0",
            ));
        }
        let start = usize::try_from(a.offset.unwrap_or(0)).unwrap_or(usize::MAX);
        if start > body.len() || !body.is_char_boundary(start) {
            return Err(crate::SessionError::invalid(
                "offset is not a UTF-8 boundary in this body",
            ));
        }
        let end = body.floor_char_boundary(start.saturating_add(8192).min(body.len()));
        Ok(
            json!({"repository":a.repository,"body":&body[start..end],"offset":start,"next_offset":(end < body.len()).then_some(end),"body_version":version,"updated_at":answer.body["updated_at"]}),
        )
    }

    async fn pull_files(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        a: &ReadArgs,
    ) -> crate::Result<Value> {
        let service = &self.service;
        let mut result = service
            .pull_files(owner, repo, number, a.page.unwrap_or(1), a.path.as_deref())
            .await?;
        if let Some(items) = result["items"].as_array_mut() {
            for item in items {
                if a.patches != Some(true) && item["path"].as_str() != a.path.as_deref() {
                    item.as_object_mut().expect("file row").remove("patch");
                }
            }
        }
        if a.patches == Some(true) && a.path.is_none() {
            fit_patches(&mut result)?;
        }
        Ok(result)
    }

    /// Watch a pull request until it differs from the version `a` has seen.
    async fn wait_for_change(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        a: &ReadArgs,
    ) -> crate::Result<Value> {
        let service = &self.service;
        let deadline = Instant::now() + Duration::from_secs(a.wait_seconds.unwrap_or_default());
        if a.seen.is_none() {
            self.pause(deadline).await;
        }
        let cache = Arc::new(Mutex::new(WatchCache::default()));
        loop {
            let read = async {
                let access = service
                    .access_with_refresh(
                        owner,
                        repo,
                        service.settings()?,
                        false,
                        Some(cache.clone()),
                    )
                    .await?;
                self.watch(&access, number, a, deadline).await
            };
            let read = tokio::select! {
                biased;
                // only reads are dropped here, so nothing is left half done.
                () = self.yielded(), if a.seen.is_some() => return Ok(json!({
                    "repository": a.repository, "number": number,
                    "version": a.seen, "changed": null, "interrupted": true,
                    "note": "New input ended the wait; the pull request was not read again.",
                })),
                read = read => read,
            };
            let last = a.seen.is_none() || Instant::now() >= deadline;
            match &read {
                Ok(now) if last || now["changed"] == true => return read,
                Err(error) if writes::definitive_error(error) => return read,
                Err(_) if last => {
                    return crate::lock(&cache).wait_error().map_or(read, Err);
                }
                _ => {}
            }
            let blocked = {
                let mut cache = crate::lock(&cache);
                if read.is_ok() {
                    cache.next_poll();
                }
                cache.blocked_until
            };
            let next = Instant::now() + WATCH_POLL;
            let next = next.max(blocked.unwrap_or(next));
            self.pause(deadline.min(next)).await;
            // Do not make a final probe while GitHub still says to wait.
            if blocked.is_some_and(|until| until >= deadline)
                && Instant::now() >= deadline
                && !(self.yields)()
            {
                return read.map_err(|error| crate::lock(&cache).wait_error().unwrap_or(error));
            }
        }
    }

    async fn yielded(&self) {
        while !(self.yields)() {
            tokio::time::sleep(crate::RECHECK).await;
        }
    }

    async fn pause(&self, until: Instant) {
        tokio::select! {
            () = tokio::time::sleep_until(until.into()) => {}
            () = self.yielded() => {}
        }
    }

    async fn log_window(&self, access: &Access, args: &ReadArgs) -> crate::Result<Value> {
        let job = args.job_id.unwrap_or_default();
        self.service
            .job_log_window(access, job, args.offset, args.before, Some(8 << 10))
            .await
    }

    async fn watch(
        &self,
        access: &Access,
        number: u64,
        args: &ReadArgs,
        deadline: Instant,
    ) -> crate::Result<Value> {
        let service = &self.service;
        let path = format!("/pulls/{number}");
        let pull = service.get(access, &path, &[], "the pull request").await?;
        let pins = PullPins::of(&pull.body)?;
        let conversations = format!("/issues/{number}/comments");
        let reviews = format!("{path}/reviews");
        let inline = format!("{path}/comments");
        let (comments, reviews, inline, checks) = tokio::try_join!(
            recent_page(service, access, &conversations),
            recent_page(service, access, &reviews),
            recent_page(service, access, &inline),
            service.checks_for_head(
                access,
                number,
                pins.head,
                false,
                args.seen.as_ref().map(|_| deadline)
            ),
        )?;
        service
            .check_pull_pins(
                access,
                &path,
                pins,
                "the pull request changed during the watch; take a new snapshot",
            )
            .await?;
        let version = watch_version(
            &pull.body,
            &comments.rows,
            &reviews.rows,
            &inline.rows,
            &checks,
        )?;
        let changed = args.seen.as_ref().map(|seen| *seen != version);
        if changed == Some(false) {
            let mut same = json!({
                "repository": access.repository(), "number": number, "changed": false,
                "version": version, "head_sha": pins.head, "base_sha": pins.base,
                "checks": checks["summary"], "observed_at": crate::now(),
            });
            // `partial` alone does not say which source could not be read.
            if checks["missing"].as_array().is_some_and(|m| !m.is_empty()) {
                same["checks_missing"] = checks["missing"].clone();
            }
            return Ok(same);
        }
        let mut item = super::summary(&pull.body, Kind::Pull);
        item["body"] = json!(super::strip_marker(super::text(&pull.body, "body")));
        item["head"] = super::branch(&pull.body["head"]);
        item["base"] = super::branch(&pull.body["base"]);
        item["mergeable_state"] = pull.body["mergeable_state"].clone();
        let mut result = json!({
            "repository": access.repository(), "item": item,
            "head_sha": pins.head, "base_sha": pins.base, "observed_at": crate::now(), "checks": checks,
            "comments": comments.rows.iter().map(|row| super::comment(row, &access.login)).collect::<Vec<_>>(),
            "reviews": reviews.rows.iter().map(super::review).collect::<Vec<_>>(),
            "threads": super::capture::threads(&inline.rows, &access.login, &[], false),
            "discussion_upstream": {"comments": comments.coverage(), "reviews": reviews.coverage(), "threads": inline.coverage()},
            "thread_resolution": "not_checked; use get_pull_request for resolution and full anchors",
            "complete": comments.complete() && reviews.complete() && inline.complete(),
        });
        result["version"] = json!(version);
        if let Some(changed) = changed {
            result["changed"] = json!(changed);
        }
        discussion_window(&mut result, args, 20, false);
        Ok(result)
    }
}

/// Names what someone waiting on a pull request would act on: its revision,
/// state and conflicts, its discussion, and checks that failed or all passed.
/// Checks that only start or progress leave it the same.
fn watch_version(
    pull: &Value,
    comments: &[Value],
    reviews: &[Value],
    inline: &[Value],
    checks: &Value,
) -> crate::Result<String> {
    let rows = |rows: &[Value]| -> Vec<Value> {
        rows.iter()
            .map(|row| json!([row["id"], row["updated_at"], row["state"]]))
            .collect()
    };
    let failed: Vec<_> = ["check_runs", "statuses"]
        .into_iter()
        .filter_map(|key| checks[key].as_array())
        .flatten()
        .filter(|row| super::checks::failing(super::text(row, "outcome")))
        .map(|row| json!([row["name"], row["id"]]))
        .collect();
    let seen = json!([
        [pull["state"], pull["draft"], pull["merged_at"]],
        [
            pull["head"]["sha"],
            pull["base"]["sha"],
            pull["base"]["ref"]
        ],
        pull["mergeable_state"] == "dirty",
        [rows(comments), rows(reviews), rows(inline)],
        [json!(failed), json!(checks["summary"] == "passed")],
    ]);
    Ok(crate::hex(&Sha256::digest(serde_json::to_vec(&seen)?))[..16].to_owned())
}

struct RecentPage {
    page: u32,
    next: Option<u32>,
    rows: Vec<Value>,
}

impl RecentPage {
    fn complete(&self) -> bool {
        self.page == 1 && self.next.is_none()
    }
    fn coverage(&self) -> Value {
        json!({"page":self.page,"next":self.next,"prior_pages_omitted":self.page > 1})
    }
}

/// Watch and explicit reads share a page size so their cursors agree.
async fn fetch_discussion_page(
    service: &Service,
    access: &Access,
    path: &str,
    page: u32,
) -> crate::Result<super::Answer> {
    service
        .get(
            access,
            path,
            &[("per_page", "20".into()), ("page", page.to_string())],
            "discussion",
        )
        .await
}

fn discussion_rows(body: Value) -> crate::Result<Vec<Value>> {
    match body {
        Value::Array(rows) => Ok(rows),
        _ => Err(crate::SessionError::unavailable(
            "GitHub returned an unreadable discussion page",
        )),
    }
}

async fn recent_page(service: &Service, access: &Access, path: &str) -> crate::Result<RecentPage> {
    let mut page = 1;
    let mut answer = fetch_discussion_page(service, access, path, page).await?;
    // Page one's cached last link can lag when the previous last page fills.
    // Follow the destination's fresh link too, if it points farther ahead.
    for _ in 0..2 {
        let Some(later) = answer
            .last_page()
            .or_else(|| answer.next_page())
            .filter(|&p| p > page)
        else {
            break;
        };
        page = later;
        answer = fetch_discussion_page(service, access, path, page).await?;
    }
    // An unchanged first page can still point past the end after deletion.
    let mut stepped_back = false;
    while page > 1 && answer.body.as_array().is_some_and(Vec::is_empty) {
        stepped_back = true;
        page -= 1;
        answer = fetch_discussion_page(service, access, path, page).await?;
    }
    let next = answer
        .next_page()
        .filter(|&next| !stepped_back && next > page);
    let rows = discussion_rows(answer.body)?;
    Ok(RecentPage { page, next, rows })
}

fn repository(full: &str) -> crate::Result<(&str, &str)> {
    super::split_repository(full)
        .ok_or_else(|| crate::SessionError::invalid("repository must be owner/name"))
}

impl Builtin for GithubMcp {
    fn name(&self) -> &'static str {
        SERVER
    }

    fn tools(&self) -> BTreeMap<String, ToolDefinition> {
        let reads = READS
            .iter()
            .map(|tool| (tool.name.into(), tool.definition()));
        let writes = WRITES
            .iter()
            .map(|tool| (tool.name.into(), tool.definition()));
        reads.chain(writes).collect()
    }

    fn independent_read(&self, tool: &str) -> bool {
        ev_protocol::independent_github_read(tool)
    }

    fn effect(&self, tool: &str, args: &Value) -> Result<Option<String>> {
        if let Some(write) = WRITES.iter().find(|write| write.name == tool) {
            return write_args(args, write)
                .map(|(repo, _)| Some(format!("{} in {repo}", write.description)));
        }
        read_args(tool, args).map(|_| None)
    }

    fn call(&self, tool: &str, args: &Value, cancel: &AtomicBool) -> Result<ToolResult> {
        // Drive each call on its own caller; the shared worker keeps pooled
        // transports alive between calls.
        static RUNTIME: std::sync::OnceLock<std::io::Result<tokio::runtime::Runtime>> =
            std::sync::OnceLock::new();
        let runtime = RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .thread_name("ev-github")
                    .enable_all()
                    .build()
            })
            .as_ref()
            .map_err(|error| Error::Message(error.to_string()))?;
        let value = if let Some(write) = WRITES.iter().find(|write| write.name == tool) {
            let (repo, request) = write_args(args, write)?;
            let (owner, name) = repository(&repo).map_err(|e| Error::Message(e.to_string()))?;
            let id = request.id.clone();
            let number = request.number;
            // Once claimed, let the durable write service settle the request.
            let inspect = format!(
                "Call get_operation with repository={repo:?}, operation_id={id:?}; do not resend this write."
            );
            let mut result = runtime
                .block_on(self.service.submit_cancellable(
                    owner,
                    name,
                    &self.session,
                    request,
                    Some(cancel),
                ))
                .map_err(|e| {
                    let message = match e.reason {
                        Some(super::write_reason::DELIVERY_UNCERTAIN) => format!("{e}\nWrite delivery is uncertain. {inspect}"),
                        Some(super::write_reason::CREATE_APPLIED_LABELS_UNSENT) => format!("{e}\n{inspect}"),
                        Some(super::write_reason::REPLAY) => e.to_string(),
                        Some(super::write_reason::APPLIED) => format!("{e}\nGitHub applied the write; do not resend it. Read the target in repository={repo:?} to verify the change."),
                        Some(super::write_reason::REFUSED) => format!("{e}\nGitHub did not apply the write. Resolve the refusal before calling {tool} for repository={repo:?}."),
                        None | Some(super::write_reason::NOT_SENT) => format!("{e}\nNo write was sent by this call. Resolve the reported problem before calling {tool} for repository={repo:?}."),
                        Some(_) => format!("{e}\nWrite outcome was not classified. {inspect}"),
                    };
                    Error::Message(format!("{message}\noperation_id={id}"))
                })?;
            if result["phase"] == "unknown" {
                result["next_step"] = json!(format!("Write delivery is uncertain. {inspect}"));
            }
            write_result(&result, &id, number)
        } else {
            let args = read_args(tool, args)?;
            let limit = Duration::from_secs(60 + args.wait_seconds.unwrap_or_default());
            let read = self.read(tool, &args);
            runtime.block_on(async {
                let bounded = async {
                    // A PR read budgets the required detail and optional compare
                    // separately, so the outer timeout cannot discard the detail.
                    let value = if tool == "get_pull_request" {
                        read.await
                    } else {
                        tokio::time::timeout(limit, read)
                            .await
                            .map_err(|_| Error::Message(READ_DEADLINE.into()))?
                    };
                    value.map_err(|e| Error::Message(e.to_string()))
                };
                tokio::select! {
                    biased;
                    () = ev_provider::cancelled(cancel) => Err(Error::Cancelled("GitHub read cancelled")),
                    value = bounded => value,
                }
            })?
        };
        reply(value)
    }
}

fn write_result(status: &Value, id: &str, number: Option<u64>) -> Value {
    let mut out = json!({"phase": status["phase"], "operation_id": id});
    if let Some(number) = number {
        out["number"] = json!(number);
    }
    for (from, to) in [
        ("number", "number"),
        ("html_url", "url"),
        ("state", "state"),
        ("head_sha", "head_sha"),
        ("head", "head"),
        ("base", "base"),
        ("base_sha", "base_sha"),
        ("draft", "draft"),
        ("resolved", "resolved"),
        ("merged", "merged"),
        ("sha", "merge_commit_sha"),
        ("label_steps", "label_steps"),
        ("warning", "warning"),
    ] {
        if !status["receipt"][from].is_null() {
            out[to] = status["receipt"][from].clone();
        }
    }
    if status["receipt"]["ready_outcome"].is_string() {
        out["draft"] = json!(false);
        out["state"] = json!("open");
    }
    for key in ["error", "next_step"] {
        if !status[key].is_null() {
            out[key] = status[key].clone();
        }
    }
    out
}

const READ_DEADLINE: &str = "GitHub read exceeded its deadline; no snapshot was returned";

fn discussion(result: &mut Value, args: &ReadArgs) {
    discussion_window(result, args, 10, true);
}

fn discussion_window(result: &mut Value, args: &ReadArgs, page_size: usize, trim_replies: bool) {
    let mut next = Map::new();
    let mut trimmed = false;
    trim_body(&mut result["item"], 8 << 10, &mut trimmed);
    if let Some(object) = result.as_object_mut() {
        object.remove("commits");
        for key in ["comments", "reviews", "threads"] {
            let Some(source) = object.get_mut(key) else {
                continue;
            };
            if args
                .section
                .as_deref()
                .is_some_and(|section| section != key)
            {
                object.remove(key);
                continue;
            }
            let Some(rows) = source.as_array_mut() else {
                continue;
            };
            if key == "threads" {
                rows.sort_by_key(latest_comment);
            }
            let page = args.page.unwrap_or(1);
            let end = rows.len().saturating_sub(
                usize::try_from(page - 1)
                    .unwrap_or(usize::MAX)
                    .saturating_mul(page_size),
            );
            let start = end.saturating_sub(page_size);
            let mut window: Vec<_> = rows.drain(start..end).collect();
            if start > 0 {
                next.insert(key.into(), json!(page.saturating_add(1)));
            }
            for row in &mut window {
                trim_body(row, 768, &mut trimmed);
                trim_comments(row, trim_replies, &mut trimmed);
            }
            *rows = window;
        }
    }
    result["discussion_next"] = json!(next);
    if result["complete"] == false {
        result["discussion_coverage_note"] = json!(
            "Snapshot did not read every upstream page. Use get_discussion_page and follow next; do not treat omitted activity as absent."
        );
    }
    result["discussion_text_omitted"] = json!(trimmed);
}

fn latest_comment(thread: &Value) -> u64 {
    let comments = thread["comments"].as_array().into_iter().flatten();
    let ids = comments.filter_map(|comment| comment["id"].as_u64());
    ids.max().unwrap_or_default()
}

/// Shorten the comments of a thread and, if asked, leave out its middle
/// replies: the root keeps the anchor and the last ones are the most recent.
fn trim_comments(row: &mut Value, trim_replies: bool, trimmed: &mut bool) {
    let Some(comments) = row.get_mut("comments").and_then(Value::as_array_mut) else {
        return;
    };
    let omits = trim_replies && comments.len() > 4;
    if omits {
        comments.drain(1..comments.len() - 3);
        *trimmed = true;
    }
    for comment in comments {
        if let Some(fields) = comment.as_object_mut() {
            fields.remove("diff_hunk");
        }
        trim_body(comment, 512, trimmed);
    }
    if omits {
        row["replies_omitted"] = json!(true);
    }
}

fn trim_body(row: &mut Value, limit: usize, trimmed: &mut bool) {
    if let Some(body) = row["body"].as_str().filter(|body| body.len() > limit) {
        row["body"] = json!(ev_tools::cap_at(body, limit));
        row["body_truncated"] = json!(true);
        *trimmed = true;
    }
}

/// Drops the patches that would take the reply over the size the model reads,
/// keeping the smaller ones after a large one.
fn fit_patches(result: &mut Value) -> crate::Result<()> {
    let mut patches = Vec::new();
    for item in result["items"].as_array_mut().into_iter().flatten() {
        patches.push(item["patch"].take());
    }
    result["patches_omitted"] = json!(patches.len());
    let mut size = serde_json::to_vec(result)?.len();
    let mut omitted = 0;
    for (item, patch) in result["items"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(patches)
    {
        if patch.is_null() {
            continue;
        }
        let added = serde_json::to_vec(&patch)?.len();
        if size + added <= ev_tools::MAX_OUTPUT {
            size += added;
            item["patch"] = patch;
        } else {
            item["patch_state"] = json!("omitted");
            omitted += 1;
        }
    }
    result["patches_omitted"] = json!(omitted);
    Ok(())
}

fn reply(value: Value) -> Result<ToolResult> {
    let text = serde_json::to_string(&value)?;
    if text.len() <= ev_tools::MAX_OUTPUT {
        return Ok(ToolResult {
            text,
            failed: false,
            data: Some(value),
            images: Vec::new(),
        });
    }
    if text.len() > 2 << 20 {
        return Err(Error::Message(
            "GitHub result exceeds 2 MiB; narrow the read".into(),
        ));
    }
    let summary = json!({"omitted":true,"repository":value["repository"],"head_sha":value["head_sha"],"base_sha":value["base_sha"],"complete":false,"next":value["next"],"version":value["version"],"changed":value["changed"],"check_coverage":value["checks"]["coverage"],"phase":value["phase"],"id":value["id"],"note":"Result too large for direct text; use codemode to select fields from data. Do not repeat a mutation to retrieve its result; use get_operation."});
    Ok(ToolResult {
        text: summary.to_string(),
        failed: false,
        data: Some(value),
        images: Vec::new(),
    })
}

#[cfg(test)]
mod tests;
