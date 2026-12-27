//! Action vocabulary for the built-in GitHub MCP. Other servers stay generic.

use std::borrow::Cow;

use ev_protocol::{ToolCall, ToolResult};
use serde_json::Value;

use super::tools::{argument, phrase, succeeded};

/// Small action shapes used in the corner of the GitHub mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GithubGlyph {
    Search,
    ListIssues,
    ListPulls,
    Pull,
    Issue,
    Body,
    Diff,
    Checks,
    Log,
    Watch,
    Receipt,
    Discussion,
    Comment,
    Edit,
    CommentEdit,
    InlineComment,
    Reply,
    Review,
    Thread,
    OpenPull,
    OpenIssue,
    Ready,
    Merge,
    Label,
    IssueLabels,
    PullLabels,
}

type Words = (&'static str, &'static str, &'static str);
const PREFIX: &str = "mcp__ev_github__";
const WATCH: &str = "watch_pull_request";

/// The vocabulary of a recognized GitHub action.
#[derive(Clone, Copy)]
pub struct GithubTool {
    pub glyph: GithubGlyph,
    words: Words,
    requested: Option<&'static str>,
}

const fn read(glyph: GithubGlyph, words: Words) -> GithubTool {
    GithubTool {
        glyph,
        words,
        requested: None,
    }
}

const fn write(glyph: GithubGlyph, words: Words, requested: &'static str) -> GithubTool {
    GithubTool {
        glyph,
        words,
        requested: Some(requested),
    }
}

/// Matches only exact names of known tools on the built-in GitHub server.
#[must_use]
pub fn github_tool(name: &str) -> Option<GithubTool> {
    let key = name.strip_prefix(PREFIX)?;
    read_tool(key).or_else(|| write_tool(key))
}

fn read_tool(key: &str) -> Option<GithubTool> {
    use GithubGlyph::{
        Body, Checks, Diff, Discussion, Issue, Label, ListIssues, ListPulls, Log, Pull, Receipt,
        Search, Watch,
    };
    Some(match key {
        "search_issues" => read(
            Search,
            ("search GitHub", "Searching GitHub", "Searched GitHub"),
        ),
        "list_issues" => read(
            ListIssues,
            ("list issues", "Listing issues", "Listed issues"),
        ),
        "list_pull_requests" => read(ListPulls, ("list PRs", "Listing PRs", "Listed PRs")),
        "get_pull_request" => read(Pull, ("read PR", "Reading PR", "Read PR")),
        "get_issue" => read(Issue, ("read issue", "Reading issue", "Read issue")),
        "get_body" => read(Body, ("read body", "Reading body", "Read body")),
        "list_pull_files" => read(
            Diff,
            (
                "read changed files",
                "Reading changed files",
                "Read changed files",
            ),
        ),
        "get_checks" => read(
            Checks,
            ("read CI checks", "Reading CI checks", "Read CI checks"),
        ),
        "get_job_log" => read(
            Log,
            (
                "read Actions log",
                "Reading Actions log",
                "Read Actions log",
            ),
        ),
        WATCH => read(Watch, ("watch PR", "Watching PR", "Watched PR")),
        "get_operation" => read(
            Receipt,
            (
                "read GitHub operation",
                "Reading GitHub operation",
                "Read GitHub operation",
            ),
        ),
        "get_pull_ready_context" => read(
            Pull,
            (
                "read PR readiness context",
                "Reading PR readiness context",
                "Read PR readiness context",
            ),
        ),
        "get_discussion_page" => read(
            Discussion,
            ("read discussion", "Reading discussion", "Read discussion"),
        ),
        "list_labels" => read(Label, ("list labels", "Listing labels", "Listed labels")),
        _ => return None,
    })
}

fn write_tool(key: &str) -> Option<GithubTool> {
    use GithubGlyph::{
        Comment, CommentEdit, Edit, InlineComment, IssueLabels, Merge, OpenIssue, OpenPull,
        PullLabels, Ready, Reply, Review, Thread,
    };
    Some(match key {
        "post_comment" => write(
            Comment,
            ("post comment", "Posting comment", "Posted comment"),
            "Requested comment",
        ),
        "update_comment" => write(
            CommentEdit,
            ("edit comment", "Editing comment", "Edited comment"),
            "Requested comment edit",
        ),
        "post_inline_comment" => write(
            InlineComment,
            (
                "post inline comment",
                "Posting inline comment",
                "Posted inline comment",
            ),
            "Requested inline comment",
        ),
        "reply_to_review_thread" => write(
            Reply,
            (
                "reply to review thread",
                "Replying to review thread",
                "Replied to review thread",
            ),
            "Requested review reply",
        ),
        "set_thread_resolution" => write(
            Thread,
            (
                "set thread resolution",
                "Setting thread resolution",
                "Set thread resolution",
            ),
            "Requested thread resolution change",
        ),
        "submit_review" => write(
            Review,
            (
                "submit PR review",
                "Submitting PR review",
                "Submitted PR review",
            ),
            "Requested PR review",
        ),
        "create_pull_request" => write(
            OpenPull,
            ("open PR", "Opening PR", "Opened PR"),
            "Requested PR creation",
        ),
        "update_pull_request" => write(
            Edit,
            ("update PR", "Updating PR", "Updated PR"),
            "Requested PR update",
        ),
        "mark_pull_ready" => write(
            Ready,
            ("mark PR ready", "Marking PR ready", "Marked PR ready"),
            "Requested PR readiness change",
        ),
        "merge_pull_request" => write(
            Merge,
            ("merge PR", "Merging PR", "Merged PR"),
            "Requested PR merge",
        ),
        "create_issue" => write(
            OpenIssue,
            ("open issue", "Opening issue", "Opened issue"),
            "Requested issue creation",
        ),
        "update_issue" => write(
            Edit,
            ("update issue", "Updating issue", "Updated issue"),
            "Requested issue update",
        ),
        "add_pull_labels" => write(
            PullLabels,
            ("add PR labels", "Adding PR labels", "Added PR labels"),
            "Requested PR labels",
        ),
        "update_issue_labels" => write(
            IssueLabels,
            (
                "update issue labels",
                "Updating issue labels",
                "Updated issue labels",
            ),
            "Requested issue labels",
        ),
        _ => return None,
    })
}

impl GithubTool {
    pub(super) fn verb(self, call: &ToolCall, result: Option<&ToolResult>) -> Cow<'static, str> {
        let (attempt, active, done) = self.words(call);
        let done = if let Some(requested) = self.requested {
            let reply = json_reply(result);
            if reply.as_ref().is_some_and(rejected) {
                return Cow::Owned(format!("Attempted to {attempt}"));
            }
            reply
                .as_ref()
                .and_then(|r| self.applied_verb(r, done))
                .unwrap_or(requested)
        } else if watch_interrupted(call, result) {
            return Cow::Borrowed("Attempted to watch PR");
        } else {
            done
        };
        phrase(result, (attempt, active, done))
    }

    fn words(self, call: &ToolCall) -> Words {
        if self.glyph == GithubGlyph::Body {
            match argument(call, "section") {
                "pull" => (
                    "read PR description",
                    "Reading PR description",
                    "Read PR description",
                ),
                "issue" => (
                    "read issue description",
                    "Reading issue description",
                    "Read issue description",
                ),
                "comments" | "threads" => (
                    "read comment body",
                    "Reading comment body",
                    "Read comment body",
                ),
                "reviews" => (
                    "read review body",
                    "Reading review body",
                    "Read review body",
                ),
                _ => self.words,
            }
        } else {
            self.words
        }
    }

    fn applied_verb(self, value: &Value, done: &'static str) -> Option<&'static str> {
        if value["phase"] != "applied" {
            return None;
        }
        // Old journals hold the full operation. New writes return a compact
        // receipt with the operation ID and effect fields at the top level.
        let (receipt, compact) = match value.get("receipt") {
            Some(receipt) if receipt.is_object() => (receipt, false),
            None if compact_operation(value) => (value, true),
            _ => return None,
        };
        match self.glyph {
            GithubGlyph::Merge => (receipt["merged"] == true).then_some(done),
            GithubGlyph::Ready => match receipt["ready_outcome"].as_str() {
                Some("marked_ready") => Some(done),
                Some("ready_on_github") => Some("Confirmed PR ready"),
                Some("already_ready") => Some("PR was already ready"),
                None if compact && receipt["draft"] == false && receipt["state"] == "open" => {
                    Some("Confirmed PR ready")
                }
                _ => None,
            },
            GithubGlyph::Thread => receipt["resolved"].as_bool().map(|resolved| {
                if resolved {
                    "Confirmed thread resolved"
                } else {
                    "Confirmed thread open"
                }
            }),
            _ => Some(done),
        }
    }

    pub(super) fn rejection(self, result: &ToolResult) -> Option<String> {
        self.requested?;
        let value = json_reply(Some(result)).filter(rejected)?;
        Some(
            value["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }

    pub(super) fn hint(self, call: &ToolCall) -> String {
        let number = |field: &str| {
            call.arguments
                .get(field)
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
        };
        if self.glyph == GithubGlyph::Log {
            return number("job_id").map_or_else(String::new, |n| format!("job #{n}"));
        }
        if let Some(n) = number("number") {
            return format!("#{n}");
        }
        // Only show a repository slug, never a free-form argument or a result body.
        let repo = argument(call, "repository");
        let slug = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        };
        if repo.len() <= 96
            && repo
                .split_once('/')
                .is_some_and(|(owner, name)| slug(owner) && slug(name))
        {
            repo.to_owned()
        } else {
            String::new()
        }
    }
}

pub(super) fn watch_interrupted(call: &ToolCall, result: Option<&ToolResult>) -> bool {
    // A watch interrupted by new input finishes with a JSON envelope and no new read.
    call.name.strip_prefix(PREFIX) == Some(WATCH)
        && json_reply(result).is_some_and(|r| r["interrupted"] == true)
}

fn rejected(value: &Value) -> bool {
    value["phase"] == "rejected"
}

fn compact_operation(value: &Value) -> bool {
    value["operation_id"].as_str().is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn json_reply(result: Option<&ToolResult>) -> Option<Value> {
    // Historical and truncated results may not contain an authoritative receipt.
    // Bound JSON inspection; a plain success flag is not proof of a mutation.
    succeeded(result)
        .filter(|r| r.text.len() <= 64 * 1024)
        .and_then(|r| serde_json::from_str(&r.text).ok())
}
