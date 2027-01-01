//! What a client may ask to write, and the request that carries it to
//! GitHub.
use super::{super::marker, merge, review::review_state};
use crate::{Result, SessionError, valid_id};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The longest title and body the server sends.
pub(super) const MAX_TITLE: usize = 256;

pub(super) const MAX_BODY: usize = 60_000;

/// A write a client asks for. Fields not used by its kind must be absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationRequest {
    pub id: String,
    /// Operation name, for example `comment.create`. See `write_fields`
    /// for the accepted names and the fields each operation requires.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_login: Option<String>,
    /// The viewer an interactive client based its write on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// `open` or `closed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
    /// For an edit, the values it was made from. A remote value that
    /// differs is a conflict. GitHub has no compare-and-swap for these
    /// edits: the check runs just before the request, not with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `LEFT` or `RIGHT` in the diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// A source line on that side, not a diff position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    /// The base an inline review's diff was read against. A moved or changed
    /// base can put other text at the same lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<Vec<String>>,
    /// `squash`, `merge` or `rebase`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<String>,
    /// A review's inline comments, posted with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<Vec<crate::github::ReviewComment>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

impl OperationRequest {
    pub(super) fn uses_startup_admission(&self) -> bool {
        self.explicit_labels()
            || self.labeled_create()
            || matches!(
                self.kind.as_str(),
                "review_thread.set_resolution" | "review.create" | "pull.merge"
            )
    }
}

pub(super) fn upstream(request: &OperationRequest) -> (Method, String, Value) {
    let marked = |body: &Option<String>| {
        let body = body.as_deref().unwrap_or_default().trim_end();
        let separator = if body.is_empty() { "" } else { "\n\n" };
        format!("{body}{separator}{}", marker(&request.id))
    };
    let mut fields = serde_json::Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            fields.insert(key.into(), value);
        }
    };
    let number = request.number.unwrap_or_default();
    let comment = request.comment_id.unwrap_or_default();
    let (method, path) = match request.kind.as_str() {
        "review.create" => {
            put(
                "body",
                Some(json!(format!(
                    "{}\n\n{}",
                    marker(&request.id),
                    request.body.as_deref().unwrap_or_default()
                ))),
            );
            put("commit_id", request.commit_id.clone().map(Value::from));
            put("event", request.event.clone().map(Value::from));
            put(
                "comments",
                request.comments.as_ref().map(|comments| {
                    comments
                        .iter()
                        .map(crate::github::ReviewComment::upstream)
                        .collect()
                }),
            );
            (Method::POST, format!("/pulls/{number}/reviews"))
        }
        "comment.create" => {
            put("body", Some(json!(marked(&request.body))));
            (Method::POST, format!("/issues/{number}/comments"))
        }
        "comment.update" => {
            put("body", request.body.clone().map(Value::from));
            (Method::PATCH, format!("/issues/comments/{comment}"))
        }
        "review_comment.create" => {
            put("body", Some(json!(marked(&request.body))));
            put("path", request.path.as_deref().map(Value::from));
            put("side", request.side.as_deref().map(Value::from));
            put("line", request.line.map(Value::from));
            put("commit_id", request.commit_id.as_deref().map(Value::from));
            (Method::POST, format!("/pulls/{number}/comments"))
        }
        "review_comment.reply" => {
            put("body", Some(json!(marked(&request.body))));
            (
                Method::POST,
                format!("/pulls/{number}/comments/{comment}/replies"),
            )
        }
        "issue.create" | "pull.create" => {
            put("title", request.title.clone().map(Value::from));
            put("body", Some(json!(marked(&request.body))));
            put("head", request.head.clone().map(Value::from));
            put("base", request.base.clone().map(Value::from));
            put("draft", request.draft.map(Value::from));
            let path = if request.kind == "issue.create" {
                "/issues"
            } else {
                "/pulls"
            };
            (Method::POST, path.into())
        }
        _ => {
            put("title", request.title.clone().map(Value::from));
            put("body", request.body.clone().map(Value::from));
            put("state", request.state.clone().map(Value::from));
            let path = if request.kind == "issue.update" {
                "issues"
            } else {
                "pulls"
            };
            (Method::PATCH, format!("/{path}/{number}"))
        }
    };
    (method, path, Value::Object(fields))
}

pub(super) fn validate_id(id: &str) -> Result<()> {
    if !valid_id(id) {
        return Err(SessionError::invalid(
            "operation ids are 32 lowercase hex characters",
        ));
    }
    Ok(())
}

pub(in crate::github) fn validate(request: &OperationRequest) -> Result<()> {
    validate_id(&request.id)?;
    validate_fields(request)?;
    let r = request;
    let mut names = std::collections::HashSet::new();
    for name in r.labels.iter().chain(&r.add).chain(&r.remove).flatten() {
        if name.trim().is_empty()
            || name.len() > 256
            || name.chars().any(char::is_control)
            || !names.insert(name.to_lowercase())
            || names.len() > 20
        {
            return Err(SessionError::invalid(
                "use at most 20 distinct nonblank label names (up to 256 bytes each, no control characters)",
            ));
        }
    }
    if r.explicit_labels() && names.is_empty() {
        return Err(SessionError::invalid(
            "a label operation needs at least one name",
        ));
    }
    let updates = r.kind == "issue.update" || r.kind == "pull.update";
    if updates && r.title.is_none() && r.body.is_none() && r.state.is_none() {
        return Err(SessionError::invalid(
            "an update changes the title, body or state",
        ));
    }
    if r.state
        .as_deref()
        .is_some_and(|s| s != "open" && s != "closed")
    {
        return Err(SessionError::invalid("state is open or closed"));
    }
    if r.title
        .as_deref()
        .is_some_and(|t| t.trim().is_empty() || t.chars().count() > MAX_TITLE)
    {
        return Err(SessionError::invalid(format!(
            "a title has 1 to {MAX_TITLE} characters"
        )));
    }
    if r.body
        .as_deref()
        .is_some_and(|b| b.chars().count() > MAX_BODY)
    {
        return Err(SessionError::invalid(format!(
            "a body has at most {MAX_BODY} characters"
        )));
    }
    let branch_ok = |branch: &Option<String>| {
        branch.as_deref().is_none_or(|b| {
            b.len() <= 255 && !b.chars().any(|c| c.is_control() || c.is_whitespace())
        })
    };
    if !branch_ok(&r.head) || !branch_ok(&r.base) {
        return Err(SessionError::invalid("head and base are branch names"));
    }
    Ok(())
}

pub(super) type FieldNames = &'static [&'static str];

pub(in crate::github) fn write_fields(kind: &str) -> Result<(FieldNames, FieldNames)> {
    // the fields each kind takes, and those it needs.
    let fields: (FieldNames, FieldNames) = match kind {
        "issue.create" => (&["title", "body", "labels"], &["title"]),
        "pull.create" => (
            &["title", "body", "head", "base", "draft", "labels"],
            &["title", "head", "base"],
        ),
        "issue.labels.update" => (&["number", "add", "remove"], &["number"]),
        "pull.labels.add" => (&["number", "add"], &["number", "add"]),
        "issue.update" | "pull.update" => {
            (&["number", "title", "body", "state", "expect"], &["number"])
        }
        "comment.create" => (&["number", "body", "expected_login"], &["number", "body"]),
        "comment.update" => (&["comment_id", "body", "expect"], &["comment_id", "body"]),
        "review.create" => (
            &[
                "number",
                "commit_id",
                "base_sha",
                "event",
                "body",
                "review_login",
                "expected_login",
                "comments",
            ],
            &["number", "commit_id", "event"],
        ),
        "review_comment.create" => {
            let anchor = &["number", "body", "path", "side", "line", "commit_id"];
            (anchor, anchor)
        }
        "review_comment.reply" => (
            &["number", "comment_id", "body"],
            &["number", "comment_id", "body"],
        ),
        "pull.merge" => (
            &[
                "number",
                "commit_id",
                "base",
                "merge_method",
                "checks",
                "expected_login",
            ],
            &["number", "commit_id", "base", "merge_method"],
        ),
        "pull.mark_ready" => {
            let fields = &["number", "pull_node_id", "viewer_node_id"];
            (fields, &["number"])
        }
        "review_thread.set_resolution" => (
            &["number", "comment_id", "thread_id", "resolved"],
            &["comment_id", "resolved"],
        ),
        _ => return Err(SessionError::invalid("unknown write kind")),
    };
    Ok(fields)
}

pub(super) fn check_review_summary(r: &OperationRequest) -> Result<()> {
    if r.kind == "review.create"
        && r.event.as_deref() != Some("APPROVE")
        && r.body.as_deref().is_none_or(|body| body.trim().is_empty())
    {
        return Err(SessionError::invalid("a review summary is required"));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // one line per field, in one table
pub(super) fn validate_fields(r: &OperationRequest) -> Result<()> {
    let (takes, needs) = write_fields(&r.kind)?;
    if r.expected_login
        .as_ref()
        .is_some_and(|login| login.trim().is_empty())
    {
        return Err(SessionError::invalid("expected_login must be nonempty"));
    }
    if r.checks
        .as_deref()
        .is_some_and(|mode| !matches!(mode, "passed" | "any"))
    {
        return Err(SessionError::invalid("checks must be passed or any"));
    }
    check_review_summary(r)?;
    let full_sha = |sha: &Option<String>| {
        sha.as_deref()
            .is_some_and(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    if (r.comments.is_some() || r.base_sha.is_some()) && !full_sha(&r.base_sha) {
        return Err(SessionError::invalid(
            "inline comments need base_sha, the full base SHA list_pull_files gave with the diff",
        ));
    }
    let filled = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let fields = [
        (
            "number",
            r.number.is_some(),
            r.number.is_some_and(|n| n > 0),
        ),
        (
            "comment_id",
            r.comment_id.is_some(),
            r.comment_id.is_some_and(|n| {
                n > 0 && (r.kind != "review_thread.set_resolution" || i64::try_from(n).is_ok())
            }),
        ),
        (
            "thread_id",
            r.thread_id.is_some(),
            r.thread_id
                .as_deref()
                .is_some_and(crate::github::capture::valid_thread_id),
        ),
        ("resolved", r.resolved.is_some(), r.resolved.is_some()),
        (
            "pull_node_id",
            r.pull_node_id.is_some(),
            r.pull_node_id
                .as_deref()
                .is_some_and(crate::github::capture::valid_thread_id),
        ),
        (
            "viewer_node_id",
            r.viewer_node_id.is_some(),
            r.viewer_node_id
                .as_deref()
                .is_some_and(crate::github::capture::valid_thread_id),
        ),
        ("title", r.title.is_some(), filled(&r.title)),
        (
            "body",
            r.body.is_some(),
            filled(&r.body) || r.event.as_deref() == Some("APPROVE"),
        ),
        (
            "event",
            r.event.is_some(),
            review_state(r.event.as_deref()).is_some(),
        ),
        (
            "review_login",
            r.review_login.is_some(),
            filled(&r.review_login),
        ),
        (
            "expected_login",
            r.expected_login.is_some(),
            filled(&r.expected_login),
        ),
        ("state", r.state.is_some(), r.state.is_some()),
        ("head", r.head.is_some(), filled(&r.head)),
        ("base", r.base.is_some(), filled(&r.base)),
        ("draft", r.draft.is_some(), r.draft.is_some()),
        ("labels", r.labels.is_some(), r.labels.is_some()),
        ("add", r.add.is_some(), r.add.is_some()),
        ("remove", r.remove.is_some(), r.remove.is_some()),
        (
            "merge_method",
            r.merge_method.is_some(),
            r.merge_method
                .as_deref()
                .is_some_and(|method| merge::METHODS.contains(&method)),
        ),
        (
            "checks",
            r.checks.is_some(),
            matches!(r.checks.as_deref(), Some("passed" | "any")),
        ),
        ("expect", r.expect.is_some(), r.expect.is_some()),
        ("comments", r.comments.is_some(), r.comments.is_some()),
        (
            "path",
            r.path.is_some(),
            r.path.as_deref().is_some_and(valid_path),
        ),
        (
            "side",
            r.side.is_some(),
            matches!(r.side.as_deref(), Some("LEFT" | "RIGHT")),
        ),
        ("line", r.line.is_some(), r.line.is_some_and(|n| n > 0)),
        ("commit_id", r.commit_id.is_some(), full_sha(&r.commit_id)),
        ("base_sha", r.base_sha.is_some(), full_sha(&r.base_sha)),
    ];
    if let Some((field, ..)) = fields
        .iter()
        .find(|(field, present, _)| *present && !takes.contains(field))
    {
        return Err(SessionError::invalid(format!(
            "{} does not take {field}",
            r.kind
        )));
    }
    if let Some((field, ..)) = fields
        .iter()
        .find(|(field, _, valid)| needs.contains(field) && !*valid)
    {
        return Err(SessionError::invalid(format!("{} needs {field}", r.kind)));
    }
    r.comments.as_deref().map_or(Ok(()), |comments| {
        crate::github::review::validate_comments(comments, MAX_BODY)
    })
}

pub(in crate::github) fn valid_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 4096 && !path.contains('\0')
}

/// The digest of what a write asks for, to tell a retry from a reuse.
pub(super) fn fingerprint(repository: &str, request: &OperationRequest) -> Result<String> {
    let bytes = serde_json::to_vec(&(repository.to_ascii_lowercase(), request))?;
    Ok(crate::hex(&Sha256::digest(&bytes)))
}
