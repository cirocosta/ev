//! Native session tools over the server's GitHub service.
use super::{Access, Kind, OperationRequest, Service, writes};
use ev_mcp::{Builtin, Error, Result, ToolDefinition, ToolResult, tool_name};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const SERVER: &str = "ev_github";
/// How often a watch looks again. Each look is about ten requests, of the
/// 5000 an hour GitHub allows an account.
const WATCH_POLL: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(30)
};
const MAX_WAIT: u64 = 3600;

pub(crate) struct GithubMcp {
    service: Arc<Service>,
    session: String,
    preview: Mutex<Option<(String, Value, Access)>>,
    /// Whether a wait should end early, for input that is waiting for it.
    yields: Box<dyn Fn() -> bool + Send + Sync>,
    /// Whether the session may write and read job logs without asking a person.
    unasked: Box<dyn Fn() -> bool + Send + Sync>,
}

impl GithubMcp {
    pub(crate) fn new(service: Arc<Service>, session: String) -> Self {
        Self {
            service,
            session,
            preview: Mutex::new(None),
            yields: Box::new(|| false),
            unasked: Box::new(|| false),
        }
    }

    pub(crate) fn yielding_to(mut self, yields: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.yields = Box::new(yields);
        self
    }

    pub(crate) fn unasked_if(mut self, unasked: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.unasked = Box::new(unasked);
        self
    }

    fn remember_preview(
        &self,
        tool: &str,
        args: &Value,
        repo: &str,
        description: &str,
        cancel: &AtomicBool,
    ) -> Result<String> {
        let (owner, name) = repository(repo).map_err(|e| Error(e.to_string()))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let review = (tool == "submit_review")
            .then(|| write_args(args, "review.create"))
            .transpose()?;
        let prepare = async {
            let access = self.service.approval_access(owner, name).await?;
            // a person is not asked about a review that cannot be sent. one
            // already recorded answers with its status instead.
            if let Some((_, request)) = &review
                && !self.service.recorded(&request.id)?
            {
                let login = request.review_login.as_deref().unwrap_or_default();
                if !login.eq_ignore_ascii_case(&access.login) {
                    return Err(crate::SessionError::invalid(format!(
                        "review_login is {login}, but this server's GitHub account is {}; nothing was sent",
                        access.login
                    )));
                }
                self.service
                    .check_review(&access, request, &mut Value::Null)
                    .await?;
            }
            crate::Result::Ok(access)
        };
        let access = runtime.block_on(async {
            tokio::select! {
                access = prepare => access.map_err(|e| Error(e.to_string())),
                () = cancelled(cancel) => Err(Error("GitHub approval preview cancelled".into())),
            }
        })?;
        let base = |url: &str| -> Result<String> {
            let mut url = reqwest::Url::parse(url).map_err(|e| Error(e.to_string()))?;
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            Ok(url.as_str().trim_end_matches('/').to_owned())
        };
        let preview = format!(
            "{description} in {}/{repo} as {} via {}\n{}",
            base(&access.settings.web_url)?,
            serde_json::to_string(&access.login)?,
            base(&access.settings.api_url)?,
            serde_json::to_string_pretty(args)?
        );
        *crate::lock(&self.preview) = Some((tool.into(), args.clone(), access));
        Ok(preview)
    }

    fn take_preview(&self, tool: &str, args: &Value) -> Result<Access> {
        crate::lock(&self.preview)
            .take()
            .filter(|(name, payload, _)| name == tool && payload == args)
            .map(|(_, _, access)| access)
            .ok_or_else(|| {
                Error("GitHub approval preview is missing or changed; nothing was sent".into())
            })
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
            "list_pull_requests" => service.list(owner, repo, Kind::Pull, state, page).await,
            "list_labels" => service.labels(owner, repo, page).await,
            "get_issue" => {
                let mut result = service.issue(owner, repo, number).await?;
                discussion(&mut result, a);
                Ok(result)
            }
            "get_pull_request" => {
                let mut result = service.pull(owner, repo, number).await?;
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
            "get_pull_ready_context" => service.pull_ready(owner, repo, number).await,
            "get_operation" => {
                service
                    .observe_operation(owner, repo, a.operation_id.as_deref().unwrap_or_default())
                    .await
            }
            "list_pull_files" => {
                let mut result = service.pull_files(owner, repo, number, page).await?;
                if let Some(items) = result["items"].as_array_mut() {
                    for item in items {
                        if a.patches != Some(true) && item["path"].as_str() != a.path.as_deref() {
                            item.as_object_mut().expect("file row").remove("patch");
                        }
                    }
                }
                if a.patches == Some(true) {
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
                loop {
                    let read = async {
                        let access = service.access(owner, repo).await?;
                        self.watch(&access, number, a).await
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
                    match read {
                        Ok(now) if last || now["changed"] == true => return Ok(now),
                        Err(error) if last || writes::definitive_error(&error) => {
                            return Err(error);
                        }
                        // the same, or a failure that may pass: look again.
                        _ => self.pause(deadline.min(Instant::now() + WATCH_POLL)).await,
                    }
                }
            }
            _ => Err(crate::SessionError::invalid("unknown GitHub read")),
        }
    }

    async fn yielded(&self) {
        while !(self.yields)() {
            tokio::time::sleep(Duration::from_millis(100)).await;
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

    async fn watch(&self, access: &Access, number: u64, args: &ReadArgs) -> crate::Result<Value> {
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
            service.checks_for_head(access, number, pins.0, false),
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
            return Ok(json!({
                "repository": access.repository(), "number": number, "changed": false,
                "version": version, "head_sha": pins.0, "base_sha": pins.1,
                "checks": checks["summary"], "observed_at": crate::now(),
            }));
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
    Ok(super::hex(&Sha256::digest(serde_json::to_vec(&seen)?))[..16].to_owned())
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
    let first = fetch_discussion_page(service, access, path, 1).await?;
    let page = first.last_page().filter(|&page| page > 1).unwrap_or(1);
    let answer = if page == 1 {
        first
    } else {
        fetch_discussion_page(service, access, path, page).await?
    };
    let next = answer.next_page().filter(|&next| next > page);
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
    number: Option<u64>,
    page: Option<u32>,
    state: Option<String>,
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
        "List one page of repository pull requests.",
        &["state", "page"],
        &[],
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
        "Get a PR with head_sha, the target branch at item.base.ref, repository merge_methods, mergeability (null while unknown), and recent discussion. Select a section (comments, reviews, or threads) and page through earlier activity.",
        &["number", "section", "page"],
        &["number"],
    ),
    (
        "list_pull_files",
        "List a page of PR changed files, pinned to head and base. Set patches to include every patch on that page that fits the reply; read one marked omitted by its exact path, and one marked too_large from the checkout.",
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
        "Read an Actions job log window; omit offsets to start near the failure. Use before or offset to navigate. Its text enters the model context and session journal, so ask sessions ask first and read-only sessions refuse it.",
        &["job_id", "offset", "before"],
        &["job_id"],
    ),
    (
        "get_pull_ready_context",
        "Get the PR and viewer node IDs required to mark a PR ready.",
        &["number"],
        &["number"],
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
        "Merge a PR only when the user asked for a merge. Set commit_id to the head SHA you checked and base to the target branch from get_pull_request. Use get_checks for that head. GitHub guarantees the head, not the base. ev checks the base just before sending and again after a successful merge, and reports a different or unverified base. GitHub refuses a method the repository does not allow",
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
        "Submit a formal PR review at the named commit as review_login, with its inline comments in one write. Inline comments also need base_sha. Refused before approval if the head or that base changed, or if a comment is outside the diff",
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
        "Resolve or reopen a PR review thread",
    ),
    (
        "update_issue_labels",
        "issue.labels.update",
        "Add or remove issue labels",
    ),
    ("add_pull_labels", "pull.labels.add", "Add PR labels"),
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
        "wait_seconds" => json!({"type":"integer","minimum":0,"maximum":MAX_WAIT}),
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
        "expected_login" => {
            json!({"type":"string","description":"If supplied, the GitHub viewer must still match this login at write admission."})
        }
        "expect" => {
            json!({"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"additionalProperties":false})
        }
        "section" => {
            json!({"type":"string","enum":["issue","pull","comments","reviews","threads"]})
        }
        "side" => json!({"type":"string","enum":["LEFT","RIGHT"]}),
        "comments" => {
            json!({"type":"array","minItems":1,"description":"Inline comments on source lines of the diff: RIGHT for added or unchanged lines, LEFT for deleted ones. start_line begins a range that ends at line, in one hunk.","items":{"type":"object","additionalProperties":false,"required":["path","side","line","body"],"properties":{"path":property("path"),"side":property("side"),"start_line":property("line"),"line":property("line"),"body":property("body")}}})
        }
        "base_sha" => {
            json!({"type":"string","description":"The base_sha list_pull_files gave with the diff. Required with comments."})
        }
        "event" => json!({"type":"string","enum":["COMMENT","APPROVE","REQUEST_CHANGES"]}),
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
    let properties: Map<_, _> = common
        .iter()
        .chain(fields)
        .map(|&key| (key.into(), property(key)))
        .collect();
    let required: Vec<_> = common.iter().chain(required).copied().collect();
    ToolDefinition {
        name: tool_name(SERVER, tool),
        description,
        parameters: json!({"type":"object","additionalProperties":false,"required":required,"properties":properties}),
    }
}

fn write_args(args: &Value, kind: &str) -> Result<(String, OperationRequest)> {
    let mut fields = args
        .as_object()
        .cloned()
        .ok_or_else(|| Error("expected an object".into()))?;
    let repo: String = serde_json::from_value(fields.remove("repository").unwrap_or_default())?;
    repository(&repo).map_err(|e| Error(e.to_string()))?;
    if fields.contains_key("id") || fields.contains_key("kind") {
        return Err(Error(
            "use operation_id; the tool selects the write kind".into(),
        ));
    }
    let id = fields.remove("operation_id").unwrap_or_default();
    fields.insert("id".into(), id);
    fields.insert("kind".into(), json!(kind));
    let request = serde_json::from_value(Value::Object(fields))?;
    writes::validate(&request).map_err(|e| Error(e.to_string()))?;
    Ok((repo, request))
}

fn read_args(tool: &str, args: &Value) -> Result<ReadArgs> {
    let (_, _, fields, required) = READS
        .iter()
        .find(|r| r.0 == tool)
        .ok_or_else(|| Error("unknown GitHub tool".into()))?;
    let keys = args
        .as_object()
        .ok_or_else(|| Error("expected an object".into()))?;
    if keys
        .keys()
        .any(|key| key != "repository" && !fields.contains(&key.as_str()))
        || required
            .iter()
            .any(|key| keys.get(*key).is_none_or(Value::is_null))
    {
        return Err(Error("unexpected or missing GitHub arguments".into()));
    }
    let out: ReadArgs = serde_json::from_value(args.clone())?;
    repository(&out.repository).map_err(|e| Error(e.to_string()))?;
    let section = out.section.as_deref();
    let valid_section = match (tool, section) {
        ("get_body", Some("issue" | "pull")) => out.number.is_some() && out.comment_id.is_none(),
        ("get_body", Some("comments" | "threads")) => {
            out.comment_id.is_some() && out.number.is_none()
        }
        ("get_body", Some("reviews")) => out.number.is_some() && out.comment_id.is_some(),
        ("get_discussion_page" | "get_pull_request", Some("comments" | "reviews" | "threads"))
        | ("get_issue", Some("comments"))
        | (_, None) => true,
        _ => false,
    };
    if out.number == Some(0)
        || out.page == Some(0)
        || out.job_id == Some(0)
        || out.comment_id == Some(0)
        || !valid_section
        || out.wait_seconds.is_some_and(|wait| wait > MAX_WAIT)
        || (out.page.is_some_and(|page| page > 1)
            && matches!(tool, "get_issue" | "get_pull_request")
            && out.section.is_none())
        || (out.offset.is_some() && out.before.is_some())
        || (out.path.is_some() && out.patches.is_some())
        || (tool == "get_body"
            && out.offset.is_some_and(|offset| offset > 0)
            && out.body_version.is_none())
    {
        return Err(Error(
            "invalid number, page, job, log window, body_version, or wait_seconds (0-3600)".into(),
        ));
    }
    Ok(out)
}

/// The repository and the action of a call that is more than a plain read.
fn action(tool: &str, args: &Value) -> Option<Result<(String, &'static str)>> {
    if let Some(&(_, kind, description)) = WRITES.iter().find(|entry| entry.0 == tool) {
        return Some(write_args(args, kind).map(|(repo, _)| (repo, description)));
    }
    (tool == "get_job_log").then(|| {
        let read = read_args(tool, args)?;
        Ok((
            read.repository,
            "Read an Actions job log window into the model context and session journal",
        ))
    })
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
            let (fields, required) = writes::write_fields(kind).expect("GitHub write kind");
            tools.insert(tool.into(), definition(tool, format!("{description}. Full-access sessions send it without asking, ask sessions ask first, and read-only sessions refuse it. Set operation_id before submitting; check get_operation if delivery is uncertain. Use ev attribution on generated GitHub content."), fields, required, true));
        }
        tools
    }

    fn effect(&self, tool: &str, args: &Value) -> Result<Option<String>> {
        if let Some(needed) = action(tool, args) {
            return needed.map(|(repo, description)| Some(format!("{description} in {repo}")));
        }
        read_args(tool, args).map(|_| None)
    }

    fn approval_preview(
        &self,
        tool: &str,
        args: &Value,
        cancel: &AtomicBool,
    ) -> Option<Result<String>> {
        let needed = action(tool, args).filter(|_| !(self.unasked)())?;
        Some(needed.and_then(|(repo, description)| {
            self.remember_preview(tool, args, &repo, description, cancel)
        }))
    }

    fn call(&self, tool: &str, args: &Value, cancel: &AtomicBool) -> Result<ToolResult> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let value = if let Some(&(_, kind, description)) =
            WRITES.iter().find(|entry| entry.0 == tool)
        {
            let (repo, request) = write_args(args, kind)?;
            let (owner, name) = repository(&repo).map_err(|e| Error(e.to_string()))?;
            let id = request.id.clone();
            let approved = match self.take_preview(tool, args) {
                // no one was asked, but the account, the destination, and a
                // review's diff are still checked while the call can be stopped.
                Err(_) if (self.unasked)() => {
                    self.remember_preview(tool, args, &repo, description, cancel)?;
                    self.take_preview(tool, args)?
                }
                approved => approved?,
            };
            // Once claimed, let the durable write service settle the request.
            runtime
                .block_on(self.service.submit_with_settings(
                    owner,
                    name,
                    &self.session,
                    request,
                    Some(&approved),
                    Some(cancel),
                ))
                .map_err(|e| Error(format!("{e}; query get_operation for {id} before retrying")))?
        } else {
            // what a person approved stays tied to the account and window shown.
            let approved = if tool == "get_job_log" && !(self.unasked)() {
                Some(self.take_preview(tool, args)?)
            } else {
                None
            };
            let args = read_args(tool, args)?;
            let limit = Duration::from_secs(60 + args.wait_seconds.unwrap_or_default());
            let read = async {
                let Some(approved) = approved else {
                    return self.read(tool, &args).await;
                };
                let access = self
                    .service
                    .recheck_approval(&approved.owner, &approved.name, &approved)
                    .await?;
                self.log_window(&access, &args).await
            };
            runtime.block_on(async {
                tokio::select! {
                    value = tokio::time::timeout(limit, read) => match value {
                        Ok(value) => value.map_err(|e| Error(e.to_string())),
                        Err(_) => Err(Error("GitHub read exceeded its deadline; no snapshot was returned".into())),
                    },
                    () = cancelled(cancel) => Err(Error("GitHub read cancelled".into())),
                }
            })?
        };
        reply(value)
    }
}

async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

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
        });
    }
    if text.len() > 2 << 20 {
        return Err(Error("GitHub result exceeds 2 MiB; narrow the read".into()));
    }
    let summary = json!({"omitted":true,"repository":value["repository"],"head_sha":value["head_sha"],"base_sha":value["base_sha"],"complete":false,"next":value["next"],"version":value["version"],"changed":value["changed"],"check_coverage":value["checks"]["coverage"],"phase":value["phase"],"id":value["id"],"note":"Result too large for direct text; use codemode to select fields from data. Do not repeat a mutation to retrieve its result; use get_operation."});
    Ok(ToolResult {
        text: summary.to_string(),
        failed: false,
        data: Some(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::tests::{Fixture, Reply, github, home, merge, run, service};

    const PULL: &str = "/repos/o/r/pulls/3";
    const MERGE: &str = "/repos/o/r/pulls/3/merge";
    const COMMENT: &str = "/repos/o/r/issues/7/comments";

    fn held_write_fixture() -> Fixture {
        Fixture::start(|world, req, url| {
            let reply = if req.path == "/user" && world.extra["fail_recheck"] == true {
                Reply::Json(503, json!({"message": "Unavailable"}))
            } else {
                merge::route(world, req, url)
            };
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
            "base":"main", "commit_id":"1".repeat(40), "merge_method":"squash"})
    }

    fn interrupt_before_claim(
        tool: &str,
        args: &Value,
        read: &str,
        method: &str,
        write: &str,
        fail_recheck: bool,
    ) {
        let fixture = held_write_fixture();
        let home = home();
        let service = Arc::new(service(&fixture, home.path(), "t1"));
        let mcp = GithubMcp::new(service.clone(), "s".into());
        let cancel = AtomicBool::new(false);
        mcp.approval_preview(tool, args, &cancel).unwrap().unwrap();
        fixture.world.lock().unwrap().extra = json!({"hold": read, "fail_recheck": fail_recheck});
        if read == "/user" {
            // Force the approval recheck to read the account again.
            crate::lock(&service.logins).clear();
        }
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
        fixture.world.lock().unwrap().extra["fail_recheck"] = json!(false);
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
        for fail_recheck in [false, true] {
            interrupt_before_claim(
                "post_comment",
                &args,
                "/user",
                "POST",
                COMMENT,
                fail_recheck,
            );
        }
    }

    #[test]
    fn interrupt_before_claim_stops_merge() {
        interrupt_before_claim(
            "merge_pull_request",
            &merge_args(),
            PULL,
            "PUT",
            MERGE,
            false,
        );
    }

    #[test]
    fn interrupt_after_claim_lets_merge_settle() {
        let fixture = held_write_fixture();
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let cancel = AtomicBool::new(false);
        let args = merge_args();
        mcp.approval_preview("merge_pull_request", &args, &cancel)
            .unwrap()
            .unwrap();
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
