//! The GitHub tools' arguments: what each takes, and what to say when a call
//! gets them wrong.
use super::{MAX_WAIT_SECONDS, SERVER, repository};
use crate::github::{Kind, OperationRequest, writes};
use ev_mcp::{Error, Result, ToolDefinition, nearest, tool_name};
use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadArgs {
    pub(super) repository: String,
    pub(super) query: Option<String>,
    pub(super) kind: Option<Kind>,
    pub(super) number: Option<u64>,
    pub(super) page: Option<u32>,
    pub(super) state: Option<String>,
    pub(super) head: Option<String>,
    pub(super) path: Option<String>,
    pub(super) patches: Option<bool>,
    pub(super) job_id: Option<u64>,
    pub(super) comment_id: Option<u64>,
    pub(super) offset: Option<u64>,
    pub(super) before: Option<u64>,
    pub(super) body_version: Option<String>,
    pub(super) operation_id: Option<String>,
    pub(super) wait_seconds: Option<u64>,
    pub(super) seen: Option<String>,
    pub(super) section: Option<String>,
}

/// A tool that only reads, and the fields its arguments hold besides the
/// repository.
pub(super) struct ReadTool {
    pub(super) name: &'static str,
    description: &'static str,
    fields: &'static [&'static str],
    required: &'static [&'static str],
}

/// A tool that sends the write `kind`, whose fields `writes` defines.
pub(super) struct WriteTool {
    pub(super) name: &'static str,
    kind: &'static str,
    pub(super) description: &'static str,
}

pub(super) const READS: &[ReadTool] = &[
    ReadTool {
        name: "get_discussion_page",
        description: "Read a live GitHub discussion page, including beyond an incomplete snapshot: comments, reviews, or threads (raw inline comment rows). Follow next; use get_body for full text.",
        fields: &["number", "section", "page"],
        required: &["number", "section"],
    },
    ReadTool {
        name: "get_body",
        description: "Read a body in UTF-8 byte windows. For issue or pull provide number; for comments or threads provide comment_id; for reviews provide both. For remaining text pass next_offset back as offset, with body_version; an edited body is refused, so start again.",
        fields: &["section", "number", "comment_id", "offset", "body_version"],
        required: &["section"],
    },
    ReadTool {
        name: "list_issues",
        description: "List one page of repository issues (not PRs).",
        fields: &["state", "page"],
        required: &[],
    },
    ReadTool {
        name: "list_pull_requests",
        description: "List PRs, optionally filtered by head (owner:branch).",
        fields: &["state", "page", "head"],
        required: &[],
    },
    ReadTool {
        name: "search_issues",
        description: "Search one repository's issues and pull requests (both unless kind is set) with GitHub syntax: words, exact phrases, and qualifiers like is:open, author:, label:, in:title, and sort:updated-desc. The repository sets the scope: omit org:, user:, and any repo: that names another repository.",
        fields: &["query", "kind", "page"],
        required: &["query"],
    },
    ReadTool {
        name: "list_labels",
        description: "List one page of repository GitHub labels.",
        fields: &["page"],
        required: &[],
    },
    ReadTool {
        name: "get_issue",
        description: "Get an issue and its top-level comments. Set section to comments and page through earlier activity.",
        fields: &["number", "section", "page"],
        required: &["number"],
    },
    ReadTool {
        name: "get_pull_request",
        description: "Get a PR with head_sha, merge_base_sha, and base_sha (GitHub’s recorded base SHA, not necessarily the live branch tip or merge base), the target branch at item.base.ref, repository merge_methods, mergeability (null while unknown), and recent discussion. Page through comments, reviews, or threads, or use section=status for review, merge and check status without discussion.",
        fields: &["number", "section", "page"],
        required: &["number"],
    },
    ReadTool {
        name: "list_pull_files",
        description: "List a page of PR changed files. base_sha is GitHub’s recorded base SHA, not necessarily the live branch tip or merge base. With path, search all pages and return only that file with its patch (patches may also be true), or report that it did not change. Set patches to include every patch on that page that fits the reply; read one marked omitted by its exact path, and one marked too_large from the checkout.",
        fields: &["number", "page", "path", "patches"],
        required: &["number"],
    },
    ReadTool {
        name: "get_checks",
        description: "Get check runs and commit statuses for a PR head, with Actions job attempts when available. Check coverage and verify the SHA. This does not prove branch protection requirements.",
        fields: &["number"],
        required: &["number"],
    },
    ReadTool {
        name: "get_job_log",
        description: "Read an Actions job log window; omit offsets to start near the failure. Use before or offset to navigate. Its text enters the model context and session journal.",
        fields: &["job_id", "offset", "before"],
        required: &["job_id"],
    },
    ReadTool {
        name: "get_operation",
        description: "Observe an earlier GitHub operation by operation ID in its repository. Never dispatches writes. Unknown does not mean nothing was sent.",
        fields: &["operation_id"],
        required: &["operation_id"],
    },
    ReadTool {
        name: "watch_pull_request",
        description: "Read PR discussion and checks for its pinned head, with a version of what they show. Pass that version back as seen, with wait_seconds, to wait in this one call until something changes: a push, a comment or review, a conflict, a failed check, or all checks passing. changed: false means nothing did. New input from the user ends the wait at once, with interrupted: true and no fresh read. Do not infer branch protection or merge readiness. No background work.",
        fields: &["number", "wait_seconds", "seen"],
        required: &["number"],
    },
];

pub(super) const WRITES: &[WriteTool] = &[
    WriteTool {
        name: "create_issue",
        kind: "issue.create",
        description: "Create an issue",
    },
    WriteTool {
        name: "update_issue",
        kind: "issue.update",
        description: "Edit or change the state of an issue",
    },
    WriteTool {
        name: "create_pull_request",
        kind: "pull.create",
        description: "Create a PR from an already-pushed branch; does not push",
    },
    WriteTool {
        name: "update_pull_request",
        kind: "pull.update",
        description: "Edit or change the state of a PR; does not merge",
    },
    WriteTool {
        name: "merge_pull_request",
        kind: "pull.merge",
        description: "Merge a PR only when the user asked for a merge. Marks a draft ready first. Set head_sha to the head SHA you checked and base to the target branch from get_pull_request. Omit checks or set it to any to merge without reading checks. Use passed when the user asked to merge once checks pass. GitHub guarantees the head, not the base. ev checks the base just before sending and again after a successful merge, and reports a different or unverified base. GitHub refuses a method the repository does not allow",
    },
    WriteTool {
        name: "post_comment",
        kind: "comment.create",
        description: "Post a top-level issue or PR conversation comment",
    },
    WriteTool {
        name: "update_comment",
        kind: "comment.update",
        description: "Edit an existing top-level issue or PR conversation comment",
    },
    WriteTool {
        name: "submit_review",
        kind: "review.create",
        description: "Submit a formal PR review at head_sha, with its inline comments in one write. Inline comments also need base_sha. Refused if the head or that base changed, or if a comment is outside the diff",
    },
    WriteTool {
        name: "post_inline_comment",
        kind: "review_comment.create",
        description: "Post an inline PR review comment at a pinned diff line",
    },
    WriteTool {
        name: "reply_to_review_thread",
        kind: "review_comment.reply",
        description: "Reply to an inline PR review comment; does not resolve the thread",
    },
    WriteTool {
        name: "set_thread_resolution",
        kind: "review_thread.set_resolution",
        description: "Resolve or reopen a PR review thread by its root comment_id",
    },
    WriteTool {
        name: "update_issue_labels",
        kind: "issue.labels.update",
        description: "Add or remove labels on an issue or PR",
    },
    WriteTool {
        name: "mark_pull_ready",
        kind: "pull.mark_ready",
        description: "Mark a draft PR ready for review; does not request reviewers",
    },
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
    let mut properties: Map<_, _> = common_fields(write)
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

impl ReadTool {
    pub(super) fn definition(&self) -> ToolDefinition {
        let description = self.description.into();
        definition(self.name, description, self.fields, self.required, false)
    }
}

impl WriteTool {
    pub(super) fn definition(&self) -> ToolDefinition {
        let (fields, required) = self.schema();
        definition(self.name, self.description.into(), &fields, &required, true)
    }

    /// The fields it offers, and those it requires.
    fn schema(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let (fields, required) = writes::write_fields(self.kind).expect("write kind");
        let visible = |keys: &[&'static str]| {
            keys.iter()
                .filter_map(|&key| match key {
                    "commit_id" => Some("head_sha"),
                    key if UNADVERTISED.contains(&key) => None,
                    "number" if self.kind == "review_thread.set_resolution" => None,
                    _ => Some(key),
                })
                .collect::<Vec<_>>()
        };
        (visible(fields), visible(required))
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

pub(super) fn write_args(args: &Value, write: &WriteTool) -> Result<(String, OperationRequest)> {
    let tool = write.name;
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
        args.insert("kind".into(), json!(write.kind));
        let request = serde_json::from_value(Value::Object(args))
            .map_err(|_| Error::Message("an argument does not match the tool schema".into()))?;
        writes::validate(&request).map_err(|e| Error::Message(e.to_string()))?;
        Ok((repo, request))
    })();
    result.map_err(|error| {
        // Diagnose invalid requests without making the schema a second admission gate.
        let (fields, required) = write.schema();
        let mut keys = keys.clone();
        keys.retain(|key, _| !UNADVERTISED.contains(&key.as_str()));
        let mut errors = field_errors(tool, &keys, &fields, &required, true);
        if errors.is_empty() {
            errors.push(error.to_string().replace("commit_id", "head_sha"));
        }
        argument_error(tool, &errors)
    })
}

/// The values `key` takes, or null when it is not one of a few.
fn choices(tool: &str, key: &str) -> Value {
    if key == "section" {
        section_choices(tool)
    } else {
        property(key)["enum"].take()
    }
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

fn common_fields(write: bool) -> &'static [&'static str] {
    if write {
        &["repository", "operation_id"]
    } else {
        &["repository"]
    }
}

/// What is wrong with the arguments `keys` of `tool`, one line for each field.
fn field_errors(
    tool: &str,
    keys: &Map<String, Value>,
    fields: &[&str],
    needs: &[&str],
    write: bool,
) -> Vec<String> {
    let allowed = || common_fields(write).iter().chain(fields).copied();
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
        if let Some(expected) = expected(tool, key, value) {
            let got = received(key, value);
            errors.push(format!("{key} received {got}; use {expected}"));
        }
    }
    let missing = required().filter(|key| !keys.contains_key(*key));
    errors.extend(missing.map(|key| format!("{key} is missing; supply {}", needed(tool, key))));
    errors
}

/// A field's value as an error quotes it, short and without written text.
fn received(key: &str, value: &Value) -> String {
    match value {
        Value::Array(_) => "an array".into(),
        Value::Object(_) => "an object".into(),
        Value::String(_) if matches!(key, "body" | "title") => "text (not echoed)".into(),
        Value::String(s) => format!("{:?}", ev_tools::cap_at(s, 96)),
        _ => value.to_string(),
    }
}

/// What `key` takes in place of `value`, unless it takes that.
fn expected(tool: &str, key: &str, value: &Value) -> Option<String> {
    let text = value.as_str();
    let (valid, expected) = match key {
        "repository" => (
            text.is_some_and(|s| repository(s).is_ok()),
            "owner/name".into(),
        ),
        "kind" | "section" | "merge_method" | "checks" | "side" | "event" => {
            let choices = choices(tool, key);
            let names = choices.as_array().expect("choices");
            if names.contains(value) {
                return None;
            }
            let names = names.iter().filter_map(Value::as_str);
            let nearest = nearest(text.unwrap_or_default(), names).unwrap_or_default();
            return Some(format!("one of {choices}; nearest is {nearest:?}"));
        }
        "head_sha" | "base_sha" => (
            text.is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "a full 40-character hexadecimal commit SHA".into(),
        ),
        "base" | "head" | "title" => (
            text.is_some_and(|s| !s.trim().is_empty()),
            "nonempty text".into(),
        ),
        "operation_id" => (
            text.is_some_and(|s| ev_protocol::is_lower_hex(s, 32)),
            "32 lowercase hex characters".into(),
        ),
        _ => return expected_type(key, value),
    };
    (!valid).then_some(expected)
}

/// What `key`'s schema takes in place of `value`, unless it takes that.
fn expected_type(key: &str, value: &Value) -> Option<String> {
    let schema = property(key);
    let (valid, expected) = match schema["type"].as_str()? {
        "integer" => {
            let min = schema["minimum"].as_u64().unwrap_or(0);
            let max = schema["maximum"].as_u64().unwrap_or(if key == "page" {
                u64::from(u32::MAX)
            } else {
                u64::MAX
            });
            (
                value.as_u64().is_some_and(|n| (min..=max).contains(&n)),
                format!("an integer in {min}..={max}"),
            )
        }
        "string" => (value.is_string(), "a string".into()),
        "boolean" => (value.is_boolean(), "true or false".into()),
        "object" => (value.is_object(), "an object".into()),
        "array" => {
            let item = schema["items"]["type"].as_str().unwrap_or("valid");
            let valid_item = if item == "object" {
                Value::is_object
            } else {
                Value::is_string
            };
            let may_be_empty = schema["minItems"].is_null();
            (
                value.as_array().is_some_and(|rows| {
                    (may_be_empty || !rows.is_empty()) && rows.iter().all(valid_item)
                }),
                format!("an array of {item} values matching the tool schema"),
            )
        }
        _ => return None,
    };
    (!valid).then_some(expected)
}

/// What to supply for the missing field `key`.
fn needed(tool: &str, key: &str) -> String {
    match key {
        "repository" => "owner/name".into(),
        "operation_id" => "32 lowercase hex characters".into(),
        "head_sha" => "a full 40-character head SHA".into(),
        "base" => "the target branch from get_pull_request".into(),
        _ => {
            let choices = choices(tool, key);
            if choices.is_array() {
                choices.to_string()
            } else {
                let schema = property(key);
                schema["type"].as_str().unwrap_or("a valid value").into()
            }
        }
    }
}

pub(super) fn read_args(tool: &str, args: &Value) -> Result<ReadArgs> {
    let read = READS.iter().find(|read| read.name == tool).ok_or_else(|| {
        Error::Message(format!(
            "Unknown GitHub tool {tool:?}; nothing was sent. Use {}",
            nearest(
                tool,
                READS
                    .iter()
                    .map(|read| read.name)
                    .chain(WRITES.iter().map(|write| write.name))
            )
            .unwrap_or_default()
        ))
    })?;
    let keys = argument_object(tool, args)?;
    let mut errors = field_errors(tool, keys, read.fields, read.required, false);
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
