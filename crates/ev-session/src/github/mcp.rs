//! Native session tools over the server's GitHub service.
use super::{Access, Kind, OperationRequest, Service, WatchCache, writes};
use ev_mcp::{Builtin, Error, Result, ToolDefinition, ToolResult, nearest, tool_name};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::time::{Duration, Instant};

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

    #[allow(clippy::too_many_lines)] // keep the read dispatch and its projections together
    async fn read(&self, tool: &str, a: &ReadArgs) -> crate::Result<Value> {
        let (owner, repo) = repository(&a.repository)?;
        let page = a.page.unwrap_or(1);
        let number = a.number.unwrap_or(0);
        let state = a.state.as_deref().unwrap_or("open");
        let service = &self.service;
        match tool {
            "list_issues" => service.list(owner, repo, Kind::Issue, state, page).await,
            "list_pull_requests" => {
                service
                    .list_filtered(owner, repo, Kind::Pull, state, page, a.head.as_deref())
                    .await
            }
            "search_issues" => {
                service
                    .search_issues(
                        owner,
                        repo,
                        a.query.as_deref().unwrap_or_default(),
                        a.kind,
                        page,
                    )
                    .await
            }
            "list_labels" => service.labels(owner, repo, page).await,
            "get_issue" => {
                let mut result = service.issue(owner, repo, number).await?;
                discussion(&mut result, a);
                Ok(result)
            }
            "get_pull_request" => {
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
                let compare = format!(
                    "/compare/{}...{}",
                    result["base_sha"].as_str().unwrap_or_default(),
                    result["head_sha"].as_str().unwrap_or_default()
                );
                let key = format!("{} {} {compare}", access.credential, access.repository());
                let cached = {
                    let mut cache = crate::lock(&service.merge_bases);
                    if cache.len() >= 128 && !cache.contains_key(&key) {
                        cache.clear();
                    }
                    Arc::clone(cache.entry(key).or_default())
                };
                let compare_deadline =
                    deadline.min(tokio::time::Instant::now() + Duration::from_secs(5));
                let merge_base = tokio::time::timeout_at(
                    compare_deadline,
                    cached.get_or_try_init(|| async {
                        let answer = service
                            .get(
                                &access,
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
                });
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
            "get_discussion_page" => {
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
            "get_body" => {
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
            "list_pull_files" => {
                let mut result = service
                    .pull_files(owner, repo, number, page, a.path.as_deref())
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
            "watch_pull_request" => {
                let deadline =
                    Instant::now() + Duration::from_secs(a.wait_seconds.unwrap_or_default());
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
                        return read
                            .map_err(|error| crate::lock(&cache).wait_error().unwrap_or(error));
                    }
                }
            }
            _ => Err(crate::SessionError::invalid("unknown GitHub read")),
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
        let pins = super::pull_pins(&pull.body)?;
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
                pins.0,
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
                "version": version, "head_sha": pins.0, "base_sha": pins.1,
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
            "head_sha": pins.0, "base_sha": pins.1, "observed_at": crate::now(), "checks": checks,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    repository: String,
    query: Option<String>,
    kind: Option<Kind>,
    number: Option<u64>,
    page: Option<u32>,
    state: Option<String>,
    head: Option<String>,
    path: Option<String>,
    patches: Option<bool>,
    job_id: Option<u64>,
    comment_id: Option<u64>,
    offset: Option<u64>,
    before: Option<u64>,
    body_version: Option<String>,
    operation_id: Option<String>,
    wait_seconds: Option<u64>,
    seen: Option<String>,
    section: Option<String>,
}

type Read = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);
const READS: &[Read] = &[
    (
        "get_discussion_page",
        "Read a live GitHub discussion page, including beyond an incomplete snapshot: comments, reviews, or threads (raw inline comment rows). Follow next; use get_body for full text.",
        &["number", "section", "page"],
        &["number", "section"],
    ),
    (
        "get_body",
        "Read a body in UTF-8 byte windows. For issue or pull provide number; for comments or threads provide comment_id; for reviews provide both. For remaining text pass next_offset back as offset, with body_version; an edited body is refused, so start again.",
        &["section", "number", "comment_id", "offset", "body_version"],
        &["section"],
    ),
    (
        "list_issues",
        "List one page of repository issues (not PRs).",
        &["state", "page"],
        &[],
    ),
    (
        "list_pull_requests",
        "List PRs, optionally filtered by head (owner:branch).",
        &["state", "page", "head"],
        &[],
    ),
    (
        "search_issues",
        "Search one repository's issues and pull requests (both unless kind is set) with GitHub syntax: words, exact phrases, and qualifiers like is:open, author:, label:, in:title, and sort:updated-desc. The repository sets the scope: omit org:, user:, and any repo: that names another repository.",
        &["query", "kind", "page"],
        &["query"],
    ),
    (
        "list_labels",
        "List one page of repository GitHub labels.",
        &["page"],
        &[],
    ),
    (
        "get_issue",
        "Get an issue and its top-level comments. Set section to comments and page through earlier activity.",
        &["number", "section", "page"],
        &["number"],
    ),
    (
        "get_pull_request",
        "Get a PR with head_sha, merge_base_sha, and base_sha (GitHub’s recorded base SHA, not necessarily the live branch tip or merge base), the target branch at item.base.ref, repository merge_methods, mergeability (null while unknown), and recent discussion. Page through comments, reviews, or threads, or use section=status for review, merge and check status without discussion.",
        &["number", "section", "page"],
        &["number"],
    ),
    (
        "list_pull_files",
        "List a page of PR changed files. base_sha is GitHub’s recorded base SHA, not necessarily the live branch tip or merge base. With path, search all pages and return only that file with its patch (patches may also be true), or report that it did not change. Set patches to include every patch on that page that fits the reply; read one marked omitted by its exact path, and one marked too_large from the checkout.",
        &["number", "page", "path", "patches"],
        &["number"],
    ),
    (
        "get_checks",
        "Get check runs and commit statuses for a PR head, with Actions job attempts when available. Check coverage and verify the SHA. This does not prove branch protection requirements.",
        &["number"],
        &["number"],
    ),
    (
        "get_job_log",
        "Read an Actions job log window; omit offsets to start near the failure. Use before or offset to navigate. Its text enters the model context and session journal.",
        &["job_id", "offset", "before"],
        &["job_id"],
    ),
    (
        "get_operation",
        "Observe an earlier GitHub operation by operation ID in its repository. Never dispatches writes. Unknown does not mean nothing was sent.",
        &["operation_id"],
        &["operation_id"],
    ),
    (
        "watch_pull_request",
        "Read PR discussion and checks for its pinned head, with a version of what they show. Pass that version back as seen, with wait_seconds, to wait in this one call until something changes: a push, a comment or review, a conflict, a failed check, or all checks passing. changed: false means nothing did. New input from the user ends the wait at once, with interrupted: true and no fresh read. Do not infer branch protection or merge readiness. No background work.",
        &["number", "wait_seconds", "seen"],
        &["number"],
    ),
];

const WRITES: &[(&str, &str, &str)] = &[
    ("create_issue", "issue.create", "Create an issue"),
    (
        "update_issue",
        "issue.update",
        "Edit or change the state of an issue",
    ),
    (
        "create_pull_request",
        "pull.create",
        "Create a PR from an already-pushed branch; does not push",
    ),
    (
        "update_pull_request",
        "pull.update",
        "Edit or change the state of a PR; does not merge",
    ),
    (
        "merge_pull_request",
        "pull.merge",
        "Merge a PR only when the user asked for a merge. Marks a draft ready first. Set head_sha to the head SHA you checked and base to the target branch from get_pull_request. Omit checks or set it to any to merge without reading checks. Use passed when the user asked to merge once checks pass. GitHub guarantees the head, not the base. ev checks the base just before sending and again after a successful merge, and reports a different or unverified base. GitHub refuses a method the repository does not allow",
    ),
    (
        "post_comment",
        "comment.create",
        "Post a top-level issue or PR conversation comment",
    ),
    (
        "update_comment",
        "comment.update",
        "Edit an existing top-level issue or PR conversation comment",
    ),
    (
        "submit_review",
        "review.create",
        "Submit a formal PR review at head_sha, with its inline comments in one write. Inline comments also need base_sha. Refused if the head or that base changed, or if a comment is outside the diff",
    ),
    (
        "post_inline_comment",
        "review_comment.create",
        "Post an inline PR review comment at a pinned diff line",
    ),
    (
        "reply_to_review_thread",
        "review_comment.reply",
        "Reply to an inline PR review comment; does not resolve the thread",
    ),
    (
        "set_thread_resolution",
        "review_thread.set_resolution",
        "Resolve or reopen a PR review thread by its root comment_id",
    ),
    (
        "update_issue_labels",
        "issue.labels.update",
        "Add or remove labels on an issue or PR",
    ),
    (
        "mark_pull_ready",
        "pull.mark_ready",
        "Mark a draft PR ready for review; does not request reviewers",
    ),
];

fn property(name: &str) -> Value {
    match name {
        "number" | "job_id" | "line" | "comment_id" | "page" => {
            json!({"type":"integer","minimum":1})
        }
        "offset" | "before" => json!({"type":"integer","minimum":0}),
        "wait_seconds" => json!({"type":"integer","minimum":0,"maximum":MAX_WAIT_SECONDS}),
        "seen" => {
            json!({"type":"string","description":"The version an earlier watch of this PR gave. The wait ends as soon as it differs."})
        }
        "draft" | "resolved" | "patches" => json!({"type":"boolean"}),
        "labels" | "add" | "remove" => json!({"type":"array","items":{"type":"string"}}),
        "operation_id" => {
            json!({"type":"string","pattern":"^[0-9a-f]{32}$","description":"32 lowercase hex characters. Keep this ID for status lookup; never change it to retry an uncertain write."})
        }
        "repository" => {
            json!({"type":"string","description":"An allowed repository as owner/name."})
        }
        "expect" => {
            json!({"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"additionalProperties":false})
        }
        "section" => {
            json!({"type":"string","enum":["issue","pull","comments","reviews","threads"]})
        }
        "kind" => json!({"type":"string","enum":["issue","pull"]}),
        "side" => json!({"type":"string","enum":["LEFT","RIGHT"]}),
        "comments" => {
            json!({"type":"array","minItems":1,"description":"Inline comments on source lines of the diff: RIGHT for added or unchanged lines, LEFT for deleted ones. start_line begins a range that ends at line, in one hunk.","items":{"type":"object","additionalProperties":false,"required":["path","side","line","body"],"properties":{"path":property("path"),"side":property("side"),"start_line":property("line"),"line":property("line"),"body":property("body")}}})
        }
        "base_sha" => {
            json!({"type":"string","description":"The base_sha list_pull_files gave with the diff. Required with comments."})
        }
        "event" => json!({"type":"string","enum":["COMMENT","APPROVE","REQUEST_CHANGES"]}),
        "checks" => json!({"type":"string","enum":["passed","any"]}),
        "merge_method" => json!({"type":"string","enum":writes::merge::METHODS}),
        _ => json!({"type":"string"}),
    }
}

fn definition(
    tool: &str,
    description: String,
    fields: &[&str],
    required: &[&str],
    write: bool,
) -> ToolDefinition {
    let common = if write {
        &["repository", "operation_id"][..]
    } else {
        &["repository"][..]
    };
    let mut properties: Map<_, _> = common
        .iter()
        .chain(fields)
        .map(|&key| (key.into(), property(key)))
        .collect();
    if fields.contains(&"section") {
        properties.get_mut("section").expect("section property")["enum"] = section_choices(tool);
    }
    let required: Vec<_> = std::iter::once("repository")
        .chain(required.iter().copied())
        .collect();
    ToolDefinition {
        name: tool_name(SERVER, tool),
        description,
        parameters: json!({"type":"object","additionalProperties":false,"required":required,"properties":properties}),
    }
}

/// Fields a write still accepts but does not offer: the server fills them in.
const UNADVERTISED: &[&str] = &[
    "review_login",
    "expected_login",
    "pull_node_id",
    "viewer_node_id",
    "thread_id",
];

fn write_schema(kind: &str) -> (Vec<&str>, Vec<&str>) {
    let (fields, required) = writes::write_fields(kind).expect("write kind");
    let visible = |keys: &[&'static str]| {
        keys.iter()
            .filter_map(|&key| match key {
                "commit_id" => Some("head_sha"),
                key if UNADVERTISED.contains(&key) => None,
                "number" if kind == "review_thread.set_resolution" => None,
                _ => Some(key),
            })
            .collect::<Vec<_>>()
    };
    (visible(fields), visible(required))
}

fn write_args(args: &Value, kind: &str) -> Result<(String, OperationRequest)> {
    let tool = WRITES
        .iter()
        .find(|row| row.1 == kind)
        .expect("write kind")
        .0;
    let keys = argument_object(tool, args)?;
    let result = (|| -> Result<_> {
        let mut args = keys.clone();
        let repo: String = serde_json::from_value(args.remove("repository").unwrap_or_default())?;
        repository(&repo).map_err(|e| Error::Message(e.to_string()))?;
        if args.contains_key("id") || args.contains_key("kind") {
            return Err(Error::Message(
                "use operation_id; the tool selects the write kind".into(),
            ));
        }
        if args.contains_key("commit_id") {
            return Err(Error::Message("unknown argument commit_id".into()));
        }
        if let Some(head) = args.remove("head_sha") {
            args.insert("commit_id".into(), head);
        }
        let id = args
            .remove("operation_id")
            .unwrap_or_else(|| json!(crate::new_id()));
        args.insert("id".into(), id);
        args.insert("kind".into(), json!(kind));
        let request = serde_json::from_value(Value::Object(args))
            .map_err(|_| Error::Message("an argument does not match the tool schema".into()))?;
        writes::validate(&request).map_err(|e| Error::Message(e.to_string()))?;
        Ok((repo, request))
    })();
    result.map_err(|error| {
        // Diagnose invalid requests without making the schema a second admission gate.
        let (fields, required) = write_schema(kind);
        let mut keys = keys.clone();
        keys.retain(|key, _| !UNADVERTISED.contains(&key.as_str()));
        let mut errors = field_errors(tool, &keys, &fields, &required, true);
        if errors.is_empty() {
            errors.push(error.to_string().replace("commit_id", "head_sha"));
        }
        argument_error(tool, &errors)
    })
}

fn section_choices(tool: &str) -> Value {
    match tool {
        "get_issue" => json!(["comments"]),
        "get_pull_request" => json!(["comments", "reviews", "threads", "status"]),
        "get_body" => json!(["issue", "pull", "comments", "reviews", "threads"]),
        _ => json!(["comments", "reviews", "threads"]),
    }
}

fn argument_error(tool: &str, errors: &[String]) -> Error {
    Error::Message(format!(
        "Nothing was sent; retry {} with corrected arguments:\n{}",
        tool_name(SERVER, tool),
        errors.join("; ")
    ))
}

fn argument_object<'a>(tool: &str, args: &'a Value) -> Result<&'a Map<String, Value>> {
    args.as_object().ok_or_else(|| {
        argument_error(
            tool,
            &["arguments must be an object, e.g. {\"repository\":\"owner/name\"}".into()],
        )
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "one shared argument contract for reads and writes"
)]
fn field_errors(
    tool: &str,
    keys: &Map<String, Value>,
    fields: &[&str],
    needs: &[&str],
    write: bool,
) -> Vec<String> {
    let common = if write {
        &["repository", "operation_id"][..]
    } else {
        &["repository"][..]
    };
    let allowed = || common.iter().chain(fields).copied();
    let required = || std::iter::once("repository").chain(needs.iter().copied());
    let mut errors = Vec::new();
    for (key, value) in keys {
        if !allowed().any(|name| name == key) {
            errors.push(format!(
                "unknown field {key:?}; did you mean {:?}?",
                nearest(key, allowed()).unwrap_or_default()
            ));
            continue;
        }
        if value.is_null() && !required().any(|name| name == key) {
            continue;
        }
        let schema = property(key);
        let got = || match value {
            Value::Array(_) => "an array".into(),
            Value::Object(_) => "an object".into(),
            Value::String(_) if matches!(key.as_str(), "body" | "title") => {
                "text (not echoed)".into()
            }
            Value::String(s) => format!("{:?}", ev_tools::cap_at(s, 96)),
            _ => value.to_string(),
        };
        let expected = match key.as_str() {
            "repository" if value.as_str().is_none_or(|s| repository(s).is_err()) => {
                Some("owner/name".into())
            }
            "kind" | "section" | "merge_method" | "checks" | "side" | "event" => {
                let choices = if key == "section" {
                    section_choices(tool)
                } else {
                    schema["enum"].clone()
                };
                (!choices.as_array().expect("choices").contains(value)).then(|| {
                    format!(
                        "one of {choices}; nearest is {:?}",
                        nearest(
                            value.as_str().unwrap_or_default(),
                            choices.as_array().unwrap().iter().filter_map(Value::as_str)
                        )
                        .unwrap_or_default()
                    )
                })
            }
            "head_sha" | "base_sha"
                if !value
                    .as_str()
                    .is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())) =>
            {
                Some("a full 40-character hexadecimal commit SHA".into())
            }
            "base" | "head" | "title" if value.as_str().is_none_or(|s| s.trim().is_empty()) => {
                Some("nonempty text".into())
            }
            "operation_id"
                if !value.as_str().is_some_and(|s| {
                    s.len() == 32
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                }) =>
            {
                Some("32 lowercase hex characters".into())
            }
            _ => match schema["type"].as_str() {
                Some("integer") => {
                    let min = schema["minimum"].as_u64().unwrap_or(0);
                    let max = schema["maximum"].as_u64().unwrap_or(if key == "page" {
                        u64::from(u32::MAX)
                    } else {
                        u64::MAX
                    });
                    (!value.as_u64().is_some_and(|n| (min..=max).contains(&n)))
                        .then(|| format!("an integer in {min}..={max}"))
                }
                Some("string") if !value.is_string() => Some("a string".into()),
                Some("boolean") if !value.is_boolean() => Some("true or false".into()),
                Some("array")
                    if !value.as_array().is_some_and(|rows| {
                        let item_type = schema["items"]["type"].as_str();
                        (schema["minItems"].is_null() || !rows.is_empty())
                            && rows.iter().all(|row| {
                                if item_type == Some("object") {
                                    row.is_object()
                                } else {
                                    row.is_string()
                                }
                            })
                    }) =>
                {
                    Some(format!(
                        "an array of {} values matching the tool schema",
                        schema["items"]["type"].as_str().unwrap_or("valid")
                    ))
                }
                Some("object") if !value.is_object() => Some("an object".into()),
                _ => None,
            },
        };
        if let Some(expected) = expected {
            errors.push(format!("{key} received {}; use {expected}", got()));
        }
    }
    for key in required() {
        if !keys.contains_key(key) {
            let schema = property(key);
            let expected = match key {
                "repository" => "owner/name".into(),
                "operation_id" => "32 lowercase hex characters".into(),
                "section" => section_choices(tool).to_string(),
                "head_sha" => "a full 40-character head SHA".into(),
                "base" => "the target branch from get_pull_request".into(),
                _ if schema["enum"].is_array() => schema["enum"].to_string(),
                _ => schema["type"].as_str().unwrap_or("a valid value").into(),
            };
            errors.push(format!("{key} is missing; supply {expected}"));
        }
    }
    errors
}

fn read_args(tool: &str, args: &Value) -> Result<ReadArgs> {
    let (_, _, fields, required) = READS.iter().find(|r| r.0 == tool).ok_or_else(|| {
        Error::Message(format!(
            "Unknown GitHub tool {tool:?}; nothing was sent. Use {}",
            nearest(
                tool,
                READS.iter().map(|r| r.0).chain(WRITES.iter().map(|w| w.0))
            )
            .unwrap_or_default()
        ))
    })?;
    let keys = argument_object(tool, args)?;
    let mut errors = field_errors(tool, keys, fields, required, false);
    let present = |key| keys.get(key).is_some_and(|v| !v.is_null());
    let section = keys.get("section").and_then(Value::as_str);
    if tool == "get_body" {
        match section {
            Some("issue" | "pull" | "reviews") if !present("number") => {
                errors.push("number is missing; supply the issue or pull request number".into());
            }
            _ => (),
        }
        match section {
            Some("comments" | "threads" | "reviews") if !present("comment_id") => {
                errors.push("comment_id is missing; supply the comment or review ID".into());
            }
            Some("issue" | "pull") if present("comment_id") => {
                errors.push("comment_id is not accepted for section issue or pull; omit it".into());
            }
            _ => (),
        }
        if matches!(section, Some("comments" | "threads")) && present("number") {
            errors.push("number is not accepted for section comments or threads; omit it".into());
        }
        if keys
            .get("offset")
            .and_then(Value::as_u64)
            .is_some_and(|n| n > 0)
            && !present("body_version")
        {
            errors.push(
                "body_version is missing; use the version from offset=0, or restart at offset=0"
                    .into(),
            );
        }
    }
    if matches!(tool, "get_issue" | "get_pull_request")
        && keys
            .get("page")
            .and_then(Value::as_u64)
            .is_some_and(|n| n > 1)
        && !present("section")
    {
        errors.push(format!(
            "section is missing for page > 1; use one of {}",
            section_choices(tool)
        ));
    }
    if present("offset") && present("before") {
        errors.push("offset and before were both supplied; omit one".into());
    }
    if !errors.is_empty() {
        return Err(argument_error(tool, &errors));
    }
    Ok(serde_json::from_value(args.clone())?)
}

impl Builtin for GithubMcp {
    fn name(&self) -> &'static str {
        SERVER
    }

    fn tools(&self) -> BTreeMap<String, ToolDefinition> {
        let mut tools = BTreeMap::new();
        for &(tool, description, fields, required) in READS {
            tools.insert(
                tool.into(),
                definition(tool, description.into(), fields, required, false),
            );
        }
        for &(tool, kind, description) in WRITES {
            let (fields, required) = write_schema(kind);
            tools.insert(
                tool.into(),
                definition(tool, description.into(), &fields, &required, true),
            );
        }
        tools
    }

    fn independent_read(&self, tool: &str) -> bool {
        ev_protocol::independent_github_read(tool)
    }

    fn effect(&self, tool: &str, args: &Value) -> Result<Option<String>> {
        if let Some(&(_, kind, description)) = WRITES.iter().find(|entry| entry.0 == tool) {
            return write_args(args, kind)
                .map(|(repo, _)| Some(format!("{description} in {repo}")));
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
        let value = if let Some(&(_, kind, _)) = WRITES.iter().find(|entry| entry.0 == tool) {
            let (repo, request) = write_args(args, kind)?;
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
                rows.sort_by_key(|thread| {
                    thread["comments"]
                        .as_array()
                        .and_then(|comments| {
                            comments
                                .iter()
                                .filter_map(|comment| comment["id"].as_u64())
                                .max()
                        })
                        .unwrap_or_default()
                });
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
                if let Some(comments) = row.get_mut("comments").and_then(Value::as_array_mut) {
                    // Keep the root reply anchor and the most recent replies.
                    if trim_replies && comments.len() > 4 {
                        comments.drain(1..comments.len() - 3);
                        row["replies_omitted"] = json!(true);
                        trimmed = true;
                    }
                    if let Some(comments) = row["comments"].as_array_mut() {
                        for comment in comments {
                            if let Some(fields) = comment.as_object_mut() {
                                fields.remove("diff_hunk");
                            }
                            trim_body(comment, 512, &mut trimmed);
                        }
                    }
                }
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
mod tests {
    use super::*;
    use crate::github::tests::{Fixture, Reply, github, home, merge, run, service};
    use std::sync::atomic::Ordering;

    const PULL: &str = "/repos/o/r/pulls/3";
    const MERGE: &str = "/repos/o/r/pulls/3/merge";
    const COMMENT: &str = "/repos/o/r/issues/7/comments";

    #[test]
    fn slim_tool_schema() {
        let fixture = Fixture::start(github);
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let tools = mcp.tools();
        assert_eq!(tools.len(), 26);
        assert_eq!(
            tools["mark_pull_ready"].parameters["required"],
            json!(["repository", "number"])
        );
        assert_eq!(
            tools["set_thread_resolution"].parameters["required"],
            json!(["repository", "comment_id", "resolved"])
        );
        for tool in tools.values() {
            for key in [
                "commit_id",
                "review_login",
                "expected_login",
                "pull_node_id",
                "viewer_node_id",
                "thread_id",
            ] {
                assert!(
                    tool.parameters["properties"].get(key).is_none(),
                    "{}: {key}",
                    tool.name
                );
            }
            assert!(
                !tool
                    .description
                    .contains("Set operation_id before submitting")
            );
        }
        assert!(
            tools["merge_pull_request"].parameters["required"]
                .as_array()
                .unwrap()
                .contains(&json!("head_sha"))
        );
        assert!(tools["create_issue"].parameters["properties"]["labels"].is_object());
    }

    #[test]
    fn slim_writes_generate_distinct_ids_and_return_no_body() {
        let fixture = Fixture::start(github);
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let args = json!({"repository":"o/r","number":7,"body":"hello"});
        let post = || {
            mcp.call("post_comment", &args, &AtomicBool::new(false))
                .unwrap()
                .data
                .unwrap()
        };
        let one = post();
        let two = post();
        assert_eq!(one["phase"], "applied");
        assert_eq!(one["number"], 7);
        assert_eq!(one["operation_id"].as_str().unwrap().len(), 32);
        assert_ne!(one["operation_id"], two["operation_id"]);
        assert!(one.get("body").is_none() && one.get("receipt").is_none());
        assert_eq!(fixture.count("POST", COMMENT), 2);
    }

    #[test]
    fn slim_status_and_head_filter_skip_discussion() {
        let fixture = Fixture::start(|world, req, url| match req.path.as_str() {
            "/repos/o/r/pulls" => {
                assert_eq!(req.query["head"], "o:topic");
                Reply::Json(200, json!([]))
            }
            "/graphql" => Reply::Json(
                200,
                json!({"data":{"repository":{"pullRequest":{
                    "number":3,"url":"https://github.com/o/r/pull/3","state":"MERGED","isDraft":false,
                    "merged":true,"mergeCommit":{"oid":"merge"},"headRefOid":"head","baseRefOid":"base",
                    "headRefName":"topic","baseRefName":"main","reviewDecision":"APPROVED","mergeStateStatus":"CLEAN",
                    "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}
                }}}}),
            ),
            _ => github(world, req, url),
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let call = |tool, args| {
            mcp.call(tool, &args, &AtomicBool::new(false))
                .unwrap()
                .data
                .unwrap()
        };
        call(
            "list_pull_requests",
            json!({"repository":"o/r","head":"o:topic"}),
        );
        let status = call(
            "get_pull_request",
            json!({"repository":"o/r","number":3,"section":"status"}),
        );
        for (key, value) in [
            ("review_decision", json!("APPROVED")),
            ("merge_state", json!("CLEAN")),
            ("checks_rollup", json!("SUCCESS")),
            ("merged", json!(true)),
            ("merge_commit_sha", json!("merge")),
            ("head_sha", json!("head")),
            ("base", json!("main")),
        ] {
            assert_eq!(status[key], value, "{status}");
        }
        assert_eq!(fixture.count("GET", "/repos/o/r/issues/3/comments"), 0);
    }

    #[test]
    fn slim_ready_and_merge_do_not_resend_a_lost_ready() {
        for (tool, lost) in [
            ("mark_pull_ready", false),
            ("merge_pull_request", false),
            ("merge_pull_request", true),
        ] {
            let fixture = Fixture::start(|world, req, url| {
                if req.path == "/graphql" {
                    if req.body["query"].as_str().unwrap().starts_with("query") {
                        return Reply::Json(
                            200,
                            json!({"data":{"viewer":{"id":"viewer"},"repository":{"pullRequest":{"id":"pull","state":"OPEN","isDraft":world.next_id == 100,"viewerCanUpdate":true}}}}),
                        );
                    }
                    assert_eq!(req.body["variables"]["input"]["pullRequestId"], "pull");
                    assert_eq!(world.next_id, 100);
                    world.next_id += 1;
                    world.extra["pull"]["draft"] = json!(false);
                    return if world.extra["lost_ready"] == true {
                        Reply::Drop
                    } else {
                        Reply::Json(
                            200,
                            json!({"data":{"markPullRequestReadyForReview":{"pullRequest":{"id":"pull","isDraft":false,"state":"OPEN"}}}}),
                        )
                    };
                }
                merge::route(world, req, url)
            });
            fixture.world.lock().unwrap().extra = json!({"pull":{"draft":true},"lost_ready":lost});
            let home = home();
            let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
            let mut args = json!({"repository":"o/r","number":3});
            if tool == "merge_pull_request" {
                args["head_sha"] = json!("1".repeat(40));
                args["base"] = json!("main");
                args["merge_method"] = json!("squash");
            }
            let call = |args: &Value| {
                mcp.call(tool, args, &AtomicBool::new(false))
                    .unwrap()
                    .data
                    .unwrap()
            };
            let result = call(&args);
            assert_eq!(
                result["phase"],
                if lost { "unknown" } else { "applied" },
                "{result}"
            );
            args["operation_id"] = result["operation_id"].clone();
            assert_eq!(call(&args)["phase"], result["phase"]);
            assert_eq!(fixture.world.lock().unwrap().next_id, 101);
            assert_eq!(
                fixture.count("PUT", MERGE),
                usize::from(tool == "merge_pull_request" && !lost)
            );
        }
    }

    #[test]
    fn slim_thread_and_labels_writes() {
        let fixture = Fixture::start(|world, req, url| {
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/repos/o/r/pulls/comments/43") => Reply::Json(
                    200,
                    json!({"id":43,"pull_request_url":format!("{url}/repos/o/r/pulls/3")}),
                ),
                ("POST", "/graphql")
                    if req.body["query"]
                        .as_str()
                        .unwrap()
                        .contains("reviewThreads") =>
                {
                    Reply::Json(
                        200,
                        json!({"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":"thread","viewerCanResolve":true,"viewerCanUnresolve":false,"isResolved":false,"comments":{"nodes":[{"fullDatabaseId":"43"}]}}]}}}}}),
                    )
                }
                ("POST", "/graphql")
                    if req.body["query"].as_str().unwrap().contains("node(id:") =>
                {
                    Reply::Json(
                        200,
                        json!({"data":{"node":{"__typename":"PullRequestReviewThread","id":"thread","isResolved":false,"viewerCanResolve":true,"repository":{"nameWithOwner":"o/r"},"pullRequest":{"number":3},"comments":{"nodes":[{"fullDatabaseId":"43"}]}}}}),
                    )
                }
                ("POST", "/graphql") => {
                    assert_eq!(req.body["variables"]["input"]["threadId"], "thread");
                    Reply::Json(
                        200,
                        json!({"data":{"resolveReviewThread":{"thread":{"id":"thread","isResolved":true}}}}),
                    )
                }
                ("POST", "/repos/o/r/issues") => Reply::Json(
                    201,
                    json!({"number":7,"state":"open","body":req.body["body"]}),
                ),
                ("POST", "/repos/o/r/issues/7/labels" | "/repos/o/r/issues/3/labels") => {
                    Reply::Json(200, json!([{"name":"bug"}]))
                }
                _ => github(world, req, url),
            }
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let call = |tool, args| {
            mcp.call(tool, &args, &AtomicBool::new(false))
                .unwrap()
                .data
                .unwrap()
        };
        let thread = call(
            "set_thread_resolution",
            json!({"repository":"o/r","comment_id":43,"resolved":true}),
        );
        assert_eq!(thread["resolved"], true, "{thread}");
        let created = call(
            "create_issue",
            json!({"repository":"o/r","title":"Bug","labels":["bug"]}),
        );
        assert_eq!(created["phase"], "applied", "{created}");
        assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/labels"), 1);
        let labeled = call(
            "update_issue_labels",
            json!({"repository":"o/r","number":3,"add":["bug"]}),
        );
        assert_eq!(labeled["phase"], "applied", "{labeled}");
        assert_eq!(fixture.count("POST", "/repos/o/r/issues/3/labels"), 1);
    }

    #[test]
    fn slim_duplicate_pr_names_existing_target() {
        let fixture = Fixture::start(|world, req, url| {
            match (req.method.as_str(), req.path.as_str()) {
                ("POST", "/repos/o/r/pulls") => Reply::Json(
                    422,
                    json!({"message":"Validation Failed","errors":[{"resource":"PullRequest","code":"custom","message":"A pull request already exists for o:topic."}]}),
                ),
                ("GET", "/repos/o/r/pulls") => {
                    assert_eq!(req.query["head"], "o:topic");
                    assert_eq!(req.query["base"], "main");
                    Reply::Json(
                        200,
                        json!([{"number":3,"html_url":"https://github.com/o/r/pull/3"}]),
                    )
                }
                _ => github(world, req, url),
            }
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let result = mcp
            .call(
                "create_pull_request",
                &json!({"repository":"o/r","title":"Test","head":"topic","base":"main"}),
                &AtomicBool::new(false),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(result["phase"], "rejected");
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("https://github.com/o/r/pull/3"),
            "{result}"
        );
        assert_eq!(result["operation_id"].as_str().unwrap().len(), 32);
    }

    #[test]
    fn search_issues_keeps_github_syntax_and_projects_one_page() {
        let fixture = Fixture::start(|world, req, url| {
            if req.path != "/search/issues" {
                return github(world, req, url);
            }
            assert_eq!(req.method, "GET");
            assert_eq!(req.authorization.as_deref(), Some("Bearer t1"));
            assert_eq!(req.query["per_page"], "25");
            let repository_url = format!("{url}/repos/O/R");
            match req.query["page"].as_str() {
                "1" => {
                    assert_eq!(
                        req.query["q"],
                        r#"repo:o/r "repo: literal + café" is:open author:@me label:"help wanted" in:title sort:updated-desc"#
                    );
                    Reply::Headers(
                        200,
                        format!("Link: <{url}/search/issues?page=2>; rel=\"next\"\r\n"),
                        json!({
                            "total_count": 50, "incomplete_results": true,
                            "items": [
                                {"repository_url": repository_url, "number": 7, "title": "One", "state": "open",
                                "user": {"login": "alice"}, "labels": [{"name": "help wanted"}], "comments": 3,
                                "updated_at": "2025-10-12T00:00:00Z", "html_url": "https://github.com/o/r/issues/7",
                                "body": format!("A short preview. {}", "é".repeat(500))},
                                {"repository_url": repository_url, "number": 8, "state": "closed", "pull_request": {"merged_at": "2025-10-10T00:00:00Z"}},
                                {"repository_url": repository_url, "number": 9, "state": "open", "draft": true, "pull_request": {}}
                            ]
                        }),
                    )
                }
                "2" => {
                    assert_eq!(
                        req.query["q"],
                        "repo:o/r is:pull-request topic Repo:\"O/R\""
                    );
                    Reply::Json(
                        200,
                        json!({"total_count":25,"incomplete_results":false,"items":[]}),
                    )
                }
                "40" => {
                    assert_eq!(req.query["q"], "repo:o/r is:issue topic");
                    Reply::Headers(
                        200,
                        format!("Link: <{url}/search/issues?page=41>; rel=\"next\"\r\n"),
                        json!({
                            "total_count":1005,"incomplete_results":false,"items":[]
                        }),
                    )
                }
                page => panic!("unexpected search page {page}"),
            }
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let tools = mcp.tools();
        let schema = &tools["search_issues"].parameters;
        assert_eq!(schema["required"], json!(["repository", "query"]));
        assert_eq!(
            schema["properties"]["kind"]["enum"],
            json!(["issue", "pull"])
        );
        let search = |args: Value| {
            assert_eq!(mcp.effect("search_issues", &args).unwrap(), None);
            mcp.call("search_issues", &args, &AtomicBool::new(false))
                .unwrap()
                .data
                .unwrap()
        };
        let result = search(
            json!({"repository":"o/r","query":r#""repo: literal + café" is:open author:@me label:"help wanted" in:title sort:updated-desc"#}),
        );
        assert_eq!(result["repository"], "o/r");
        assert_eq!(result["page"], 1);
        assert_eq!(result["total_count"], 50);
        assert_eq!(result["next"], 2);
        assert_eq!(result["incomplete_results"], true);
        assert_eq!(
            result["note"],
            "GitHub says these search results are incomplete."
        );
        assert_search_issue_row(&result["items"][0]);
        assert_eq!(result["items"][1]["kind"], "pull");
        assert_eq!(result["items"][1]["state"], "merged");
        assert_eq!(result["items"][2]["state"], "draft");
        let end =
            search(json!({"repository":"o/r","query":"topic Repo:\"O/R\"","kind":"pull","page":2}));
        assert_eq!(end["items"], json!([]));
        assert!(end["next"].is_null());
        assert!(end.get("incomplete_results").is_none());
        let capped = search(json!({"repository":"o/r","query":"topic","kind":"issue","page":40}));
        assert_eq!(capped["total_count"], 1005);
        assert!(capped["next"].is_null());
        assert_eq!(fixture.count("GET", "/search/issues"), 3);
    }

    fn assert_search_issue_row(issue: &Value) {
        assert_eq!(issue["number"], 7);
        assert_eq!(issue["kind"], "issue");
        assert_eq!(issue["title"], "One");
        assert_eq!(issue["state"], "open");
        assert_eq!(issue["author"]["login"], "alice");
        assert_eq!(issue["labels"], json!(["help wanted"]));
        assert_eq!(issue["comments"], 3);
        assert_eq!(issue["updated_at"], "2025-10-12T00:00:00Z");
        assert_eq!(issue["html_url"], "https://github.com/o/r/issues/7");
        let excerpt = issue["excerpt"].as_str().unwrap();
        assert!(excerpt.starts_with("A short preview."));
        assert!(excerpt.len() < 400);
    }

    #[test]
    fn search_issues_errors_say_how_to_retry() {
        let fixture = Fixture::start(|world, req, url| {
            if req.path != "/search/issues" {
                return github(world, req, url);
            }
            match req.query["q"].as_str() {
                "repo:o/r bad" => Reply::Json(
                    422,
                    json!({"message":"Validation Failed",
                    "errors":[{"resource":"Search","field":"q","code":"invalid","message":"Unknown search qualifier"}]}),
                ),
                "repo:o/r busy" => Reply::Headers(
                    403,
                    "Retry-After: 17\r\n".into(),
                    json!({"message":"API rate limit exceeded"}),
                ),
                "repo:o/r outside" => Reply::Json(
                    200,
                    json!({"total_count":1,"incomplete_results":false,
                    "items":[{"repository_url":format!("{url}/repos/other/r"),"title":"Do not return this"}]}),
                ),
                q => panic!("unexpected search query {q}"),
            }
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let error = |repo: &str, query: &str, page: u32| {
            mcp.call(
                "search_issues",
                &json!({"repository":format!("o/{repo}"),"query":query,"page":page}),
                &AtomicBool::new(false),
            )
            .err()
            .unwrap()
            .to_string()
        };
        for query in [
            "repo:other/r",
            "topic OR (Org:other)",
            "-USER:other",
            "repo:o/r repo:\"other/r\"",
        ] {
            assert_eq!(
                error("r", query, 1),
                "Search is scoped to repository o/r; omit org:, user:, and repo: qualifiers that name another repository."
            );
        }
        assert_eq!(
            error("r", "topic", 41),
            "GitHub search only returns the first 1,000 results; narrow the query."
        );
        assert_eq!(
            error("r", "bad", 1),
            "GitHub answered 422 for issue search: Validation Failed; Search q invalid Unknown search qualifier. Correct the query and try again."
        );
        assert_eq!(
            error("r", "busy", 1),
            "GitHub answered 403 for issue search: API rate limit exceeded. Wait at least 17 seconds before another request."
        );
        assert_eq!(
            error("r", "outside", 1),
            "GitHub issue search returned an item outside the requested repository; no results were returned."
        );
        assert_eq!(
            error("unlisted", "topic", 1),
            "o/unlisted is not a repository this server is configured for"
        );
        assert_eq!(fixture.count("GET", "/search/issues"), 3);
    }

    #[test]
    fn file_path_searches_pages_and_returns_only_one_file() {
        let fixture = Fixture::start(|world, req, url| {
            if req.path != format!("{PULL}/files") {
                return github(world, req, url);
            }
            let page = &req.query["page"];
            assert_eq!(req.query["per_page"], "100");
            let rows = if page == "1" {
                json!(
                    (0..100)
                        .map(|index| json!({"filename":format!("first-{index}"),
                    "status":"modified","additions":1,"deletions":0}))
                        .collect::<Vec<_>>()
                )
            } else {
                assert_eq!(page, "2");
                json!([{"filename":"file-2","status":"modified",
                    "additions":1,"deletions":0,"patch":"+hello"}])
            };
            if page == "1" {
                Reply::Headers(
                    200,
                    format!("Link: <{url}{PULL}/files?page=2>; rel=\"next\"\r\n"),
                    rows,
                )
            } else {
                Reply::Json(200, rows)
            }
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        for path in ["file-2", "missing"] {
            let args = json!({"repository":"o/r","number":3,"path":path,"patches":true});
            let data = mcp
                .call("list_pull_files", &args, &AtomicBool::new(false))
                .unwrap()
                .data
                .unwrap();
            assert!(data["next"].is_null(), "{data}");
            assert_eq!(data["page"], 6, "{data}");
            if path == "missing" {
                assert_eq!(data["items"], json!([]));
                assert!(data["note"].as_str().unwrap().contains("missing"));
            } else {
                assert_eq!(data["items"].as_array().unwrap().len(), 1);
                assert_eq!(data["items"][0]["path"], path);
                assert_eq!(data["items"][0]["patch"], "+hello");
            }
        }
    }

    #[test]
    fn read_errors_name_all_fields_and_recovery() {
        let error = read_args(
            "get_issue",
            &json!({"repository":"o/r", "numbre":3,
            "section":"review", "page":0}),
        )
        .err()
        .unwrap()
        .to_string();
        for expected in [
            "numbre",
            "number",
            "section",
            "review",
            "comments",
            "page",
            "0",
            "Nothing was sent",
            "get_issue",
        ] {
            assert!(error.contains(expected), "missing {expected}: {error}");
        }
        for tool in ["get_issue", "get_pull_request"] {
            let choices =
                definition(tool, String::new(), &["section"], &[], false).parameters["properties"]
                    ["section"]["enum"]
                    .clone();
            assert_eq!(
                choices,
                if tool == "get_issue" {
                    json!(["comments"])
                } else {
                    json!(["comments", "reviews", "threads", "status"])
                }
            );
        }
    }

    #[test]
    fn regression_stalled_compare_keeps_finished_pull_detail() {
        let fixture = Fixture::start(|world, request, url| {
            if request.path.starts_with("/repos/o/r/compare/") {
                return Reply::Hold;
            }
            github(world, request, url)
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let args = read_args("get_pull_request", &json!({"repository":"o/r","number":3})).unwrap();
        let result = run(async {
            tokio::time::timeout(Duration::from_secs(12), mcp.read("get_pull_request", &args)).await
        })
        .expect("optional compare exceeded its own deadline")
        .unwrap();
        assert_eq!(result["item"]["number"], 3);
        assert_eq!(result["merge_base_sha"], Value::Null);
        assert!(
            result["merge_base_note"]
                .as_str()
                .unwrap()
                .contains("deadline")
        );
    }

    #[test]
    fn merge_base_failure_keeps_pull_detail_and_is_not_cached() {
        let fixture = Fixture::start(|world, request, url| {
            if request.path.starts_with("/repos/o/r/compare/") && world.extra.is_null() {
                world.extra = json!(true);
                return Reply::Json(500, json!({"message":"compare temporarily unavailable"}));
            }
            github(world, request, url)
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let failed_compare = mcp
            .call(
                "get_pull_request",
                &json!({"repository":"o/r","number":3}),
                &AtomicBool::new(false),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(failed_compare["item"]["number"], 3);
        assert_eq!(failed_compare["merge_base_sha"], Value::Null);
        let note = failed_compare["merge_base_note"].as_str().unwrap();
        assert!(note.contains("compare temporarily unavailable"), "{note}");
        assert!(!note.contains("write"), "{note}");
        for _ in 0..2 {
            let result = mcp
                .call(
                    "get_pull_request",
                    &json!({"repository":"o/r","number":3}),
                    &AtomicBool::new(false),
                )
                .unwrap()
                .data
                .unwrap();
            assert_eq!(result["merge_base_sha"], "3".repeat(40));
            let compare = format!(
                "/repos/o/r/compare/{}...{}",
                result["base_sha"].as_str().unwrap(),
                result["head_sha"].as_str().unwrap()
            );
            assert_eq!(fixture.count("GET", &compare), 2);
        }
    }

    #[test]
    fn merge_checks_are_optional_in_schema_and_arguments() {
        let (fields, required) = writes::write_fields("pull.merge").unwrap();
        let spec = definition("merge_pull_request", String::new(), fields, required, true);
        assert_eq!(
            spec.parameters["properties"]["checks"]["enum"],
            json!(["passed", "any"])
        );
        assert!(
            !spec.parameters["required"]
                .as_array()
                .unwrap()
                .contains(&json!("checks"))
        );
        let mut args = merge_args();
        args.as_object_mut().unwrap().remove("checks");
        assert_eq!(write_args(&args, "pull.merge").unwrap().1.checks, None);
        args["checks"] = json!("invalid");
        assert!(write_args(&args, "pull.merge").is_err());
    }

    #[test]
    fn write_accepts_unused_null_fields_as_before() {
        let args = json!({"repository":"o/r","operation_id":"ab".repeat(16),
            "number":3,"body":"hello","draft":null});
        assert!(write_args(&args, "comment.create").is_ok());
    }

    #[test]
    fn merge_arguments_report_all_errors_before_dispatch() {
        let error = write_args(&json!({"repository":"o/r","operation_id":"ab".repeat(16), "number":3, "head_sha":"short", "base":"main", "merge_method":"sqash"}), "pull.merge").err().unwrap().to_string();
        for phrase in [
            "Nothing was sent",
            "merge_pull_request",
            "head_sha received \"short\"",
            "40-character",
            "sqash",
            "nearest is \"squash\"",
        ] {
            assert!(error.contains(phrase), "missing {phrase}: {error}");
        }
    }

    #[test]
    fn merge_tool_rejects_commit_id() {
        let mut args = merge_args();
        args["commit_id"] = args["head_sha"].clone();
        assert!(write_args(&args, "pull.merge").is_err());
        args.as_object_mut().unwrap().remove("head_sha");
        assert!(write_args(&args, "pull.merge").is_err());
    }

    fn held_write_fixture() -> Fixture {
        Fixture::start(|world, req, url| {
            let reply = merge::route(world, req, url);
            if world.extra["hold"] == req.path
                && let Reply::Json(status, body) = reply
            {
                return Reply::HeldHeaders(status, String::new(), body);
            }
            reply
        })
    }

    fn wait_for_request(fixture: &Fixture, method: &str, path: &str, count: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while fixture.count(method, path) < count {
            assert!(
                std::time::Instant::now() < deadline,
                "missing {method} {path}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn merge_args() -> Value {
        json!({"repository":"o/r", "operation_id":"ab".repeat(16), "number":3,
            "base":"main", "head_sha":"1".repeat(40), "merge_method":"squash", "checks":"any"})
    }

    fn interrupt_before_claim(tool: &str, args: &Value, read: &str, method: &str, write: &str) {
        let fixture = held_write_fixture();
        let home = home();
        let service = Arc::new(service(&fixture, home.path(), "t1"));
        let mcp = GithubMcp::new(service.clone(), "s".into());
        let cancel = AtomicBool::new(false);
        fixture.world.lock().unwrap().extra["hold"] = json!(read);
        let reads = fixture.count("GET", read);
        let result = std::thread::scope(|scope| {
            let call = scope.spawn(|| mcp.call(tool, args, &cancel));
            wait_for_request(&fixture, "GET", read, reads + 1);
            cancel.store(true, Ordering::Release);
            fixture.open_gate();
            call.join().unwrap()
        });
        assert_eq!(fixture.count(method, write), 0, "sent after interrupt");
        let status = result.unwrap().data.unwrap();
        assert_eq!(status["phase"], "rejected", "{status}");
        let error = status["error"]["message"].as_str().unwrap();
        assert!(
            error.contains("nothing was sent") && error.contains("new operation_id"),
            "{error}"
        );
        let restarted = super::super::tests::service(&fixture, home.path(), "t1");
        assert_eq!(run(restarted.recover()), 0);
        let id = args["operation_id"].as_str().unwrap();
        assert_eq!(run(restarted.operation(id)).unwrap()["phase"], "rejected");
        assert_eq!(fixture.count(method, write), 0);
    }

    #[test]
    fn interrupt_before_claim_stops_post_comment() {
        let args = json!({"repository":"o/r", "operation_id":"ab".repeat(16),
            "number":7, "body":"hello"});
        interrupt_before_claim("post_comment", &args, "/user", "POST", COMMENT);
    }

    #[test]
    fn interrupt_before_claim_stops_merge() {
        interrupt_before_claim("merge_pull_request", &merge_args(), PULL, "PUT", MERGE);
    }

    #[test]
    fn interrupt_after_claim_lets_merge_settle() {
        let fixture = held_write_fixture();
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let cancel = AtomicBool::new(false);
        let args = merge_args();
        fixture.world.lock().unwrap().extra["hold"] = json!(MERGE);
        let result = std::thread::scope(|scope| {
            let call = scope.spawn(|| mcp.call("merge_pull_request", &args, &cancel));
            wait_for_request(&fixture, "PUT", MERGE, 1);
            cancel.store(true, Ordering::Release);
            fixture.open_gate();
            call.join().unwrap()
        });
        let status = result.unwrap().data.unwrap();
        assert_eq!(status["phase"], "applied", "{status}");
        assert_eq!(fixture.count("PUT", MERGE), 1);
    }

    #[test]
    fn watch_and_discussion_page_use_the_same_upstream_pages() {
        let fixture = Fixture::start(|world, req, url| {
            let path = "/repos/o/r/issues/3/comments";
            if req.path != path {
                return github(world, req, url);
            }
            if req.query.get("per_page").map(String::as_str) != Some("20") {
                return Reply::Json(400, json!({"message": "expected 20 rows per page"}));
            }
            let page = req.query["page"].parse::<u32>().unwrap();
            let rows = json!([{"id": page * 20, "body": "a comment"}]);
            if page < 3 {
                Reply::Headers(
                    200,
                    format!(
                        "Link: <{url}{path}?page={}>; rel=\"next\", <{url}{path}?page=3>; rel=\"last\"\r\n",
                        page + 1
                    ),
                    rows,
                )
            } else {
                Reply::Json(200, rows)
            }
        });
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let args = serde_json::from_value(json!({"repository": "o/r", "number": 3})).unwrap();
        let watch = run(mcp.read("watch_pull_request", &args)).unwrap();
        assert_eq!(watch["discussion_upstream"]["comments"]["page"], 3);
        assert_eq!(
            watch["discussion_upstream"]["comments"]["prior_pages_omitted"],
            true
        );
        assert_eq!(watch["comments"][0]["id"], 60);

        let args = serde_json::from_value(
            json!({"repository": "o/r", "number": 3, "section": "comments", "page": 2}),
        )
        .unwrap();
        let older = run(mcp.read("get_discussion_page", &args)).unwrap();
        assert_eq!(older["items"][0]["id"], 40);
        assert_eq!(older["next"], 3);
    }
}
