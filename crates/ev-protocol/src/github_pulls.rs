//! Pull requests as the server's GitHub integration reads and writes them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullPage {
    pub repository: String,
    pub page: Option<u32>,
    pub items: Vec<PullSummary>,
    pub next: Option<u32>,
    pub paging: Option<String>,
    pub has_more: Option<bool>,
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullSummary {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub author: Author,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Author {
    pub login: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullConversation {
    pub repository: String,
    pub item: PullDescription,
    pub comments: Vec<Comment>,
    pub reviews: Vec<Comment>,
    pub threads: Vec<Thread>,
    pub complete: bool,
    pub head_sha: Option<String>,
    pub base_sha: Option<String>,
    /// The account the server reads GitHub with.
    pub viewer: Option<Author>,
    /// Absent when the server does not send commits or could not read them.
    pub commits: Option<PullCommits>,
    /// Absent when the head's checks are not known; a known head without
    /// checks has a total of zero.
    pub checks: Option<PullChecks>,
    /// The ways this repository merges, as [`PullChange::Merge`] names them.
    #[serde(default)]
    pub merge_methods: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullDescription {
    #[serde(flatten)]
    pub summary: PullSummary,
    pub body: String,
    pub head: Option<Branch>,
    pub base: Option<Branch>,
    pub labels: Option<Vec<String>>,
    /// Users and teams whose review is requested.
    pub requested_reviewers: Option<Vec<String>>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub merged_at: Option<String>,
    pub merged_by: Option<Author>,
    pub closed_at: Option<String>,
    /// GitHub's word on merging it now: `clean`, `unstable`, `blocked`,
    /// `behind`, `dirty`, `draft`, or `unknown` while it still computes.
    pub mergeable_state: Option<String>,
    #[serde(default)]
    pub actions: PullActions,
}

/// What the server's account may do. An older server names fewer.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PullActions {
    pub comment: bool,
    pub approve: bool,
    pub merge: bool,
}

/// One write to a pull request. Sent again under the same `id`, it answers
/// what became of the first and is never applied twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PullWrite {
    pub id: String,
    pub number: u64,
    /// The GitHub account the reader saw when asking for this write. Left
    /// out for a server without [`crate::PULL_WRITE_VIEWER_CAPABILITY`],
    /// which refuses a field it does not know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_login: Option<String>,
    #[serde(flatten)]
    pub change: PullChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
pub enum PullChange {
    #[serde(rename = "comment.create")]
    Comment { body: String },
    /// A review of one commit, by the account named.
    #[serde(rename = "review.create")]
    Review {
        event: ReviewEvent,
        commit_id: String,
        review_login: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        body: String,
    },
    /// A merge of one head into one branch: a later push, or another base,
    /// stops it.
    #[serde(rename = "pull.merge")]
    Merge {
        commit_id: String,
        base: String,
        merge_method: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ReviewEvent {
    #[serde(rename = "APPROVE")]
    Approve,
}

/// What became of a write.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PullOperation {
    pub id: String,
    pub phase: PullPhase,
    pub error: Option<PullRefusal>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PullPhase {
    Applied,
    /// Refused, or not sent: nothing changed.
    Rejected,
    /// Not known to be either; asking again may tell.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PullRefusal {
    pub message: String,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Branch {
    #[serde(rename = "ref")]
    pub name: Option<String>,
    /// `owner:branch`, which names the fork of a head.
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullCommits {
    /// Every commit of the pull request; `items` holds the latest of them.
    pub total: u64,
    pub items: Vec<PullCommit>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullCommit {
    pub sha: String,
    pub subject: String,
    pub author: Option<String>,
    pub committed_at: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullChecks {
    /// Every check of the head; `items` may hold fewer.
    pub total: u64,
    pub items: Vec<PullCheck>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullCheck {
    pub name: String,
    /// The server's outcome word: `passed`, `failed`, `pending`, ...
    pub outcome: String,
    pub url: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Comment {
    pub author: Author,
    pub body: String,
    pub state: Option<String>,
    /// When GitHub recorded the comment. The server writes this for issue
    /// comments and inline review comments.
    pub created_at: Option<String>,
    /// When GitHub recorded the review. A review carries this instead of
    /// `created_at`, and nothing at all if the server did not send one.
    pub submitted_at: Option<String>,
}

impl Comment {
    /// When the entry was written, from whichever field the payload has.
    /// A payload written before the reader showed times has neither.
    pub fn time(&self) -> Option<&str> {
        self.created_at.as_deref().or(self.submitted_at.as_deref())
    }
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Thread {
    pub path: String,
    pub line: Option<u64>,
    pub original_line: Option<u64>,
    pub outdated: bool,
    pub resolved: Option<bool>,
    pub html_url: Option<String>,
    pub comments: Vec<Comment>,
}

/// One page pinned by the owner before and after the GitHub read.
#[derive(Debug, Deserialize, PartialEq)]
pub struct PullFiles {
    pub repository: String,
    pub number: u64,
    pub page: u32,
    pub next: Option<u32>,
    pub head_sha: String,
    pub base_sha: String,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub items: Vec<PullFile>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullFile {
    pub path: String,
    pub previous_path: Option<String>,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    pub patch: Option<String>,
    pub patch_state: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_write_names_its_kind_beside_its_fields() {
        let write = |change| {
            serde_json::to_value(PullWrite {
                id: "a".into(),
                number: 3,
                expected_login: Some("me".into()),
                change,
            })
            .unwrap()
        };
        assert_eq!(
            write(PullChange::Comment { body: "hi".into() }),
            json!({"id": "a", "number": 3, "expected_login":"me", "kind": "comment.create", "body": "hi"})
        );
        assert_eq!(
            write(PullChange::Review {
                event: ReviewEvent::Approve,
                commit_id: "c".into(),
                review_login: "me".into(),
                body: String::new(),
            }),
            json!({"id": "a", "number": 3, "expected_login":"me", "kind": "review.create", "event": "APPROVE",
                "commit_id": "c", "review_login": "me"})
        );
        assert_eq!(
            write(PullChange::Merge {
                commit_id: "c".into(),
                base: "main".into(),
                merge_method: "squash".into(),
            }),
            json!({"id": "a", "number": 3, "expected_login":"me", "kind": "pull.merge", "commit_id": "c", "base": "main",
                "merge_method": "squash"})
        );
    }

    #[test]
    fn a_write_still_on_its_way_is_not_known() {
        for (phase, read) in [
            ("applied", PullPhase::Applied),
            ("rejected", PullPhase::Rejected),
            ("unknown", PullPhase::Unknown),
            ("queued", PullPhase::Unknown),
            ("claimed", PullPhase::Unknown),
        ] {
            let status: PullOperation =
                serde_json::from_value(json!({"id": "a", "phase": phase, "error": null})).unwrap();
            assert_eq!(status.phase, read, "{phase}");
        }
    }

    fn conversation(comments: &serde_json::Value, reviews: &serde_json::Value) -> PullConversation {
        serde_json::from_value(json!({
            "repository": "example/ev",
            "item": {
                "number": 42,
                "title": "Keep the route",
                "state": "open",
                "author": {"login": "maya"},
                "body": "The description.",
            },
            "comments": comments,
            "reviews": reviews,
            "threads": [{
                "path": "src/review.rs",
                "line": 42,
                "original_line": 41,
                "outdated": false,
                "resolved": null,
                "html_url": "https://github.com/example/ev/pull/42#discussion_r1",
                "comments": [{"author": {"login": "sam"}, "body": "A reply."}],
            }],
            "complete": true,
        }))
        .expect("a pull conversation")
    }

    #[test]
    fn times_come_from_the_field_the_server_writes_for_each_kind() {
        let read: PullConversation = serde_json::from_value(json!({
            "repository": "example/ev",
            "item": {
                "number": 42,
                "title": "Keep the route",
                "state": "open",
                "author": {"login": "maya"},
                "body": "The description.",
            },
            // the live server writes these keys in comment(), review() and
            // the threads' comment(): created_at for comments, submitted_at
            // for reviews
            "comments": [{
                "author": {"login": "eli"},
                "body": "A note.",
                "created_at": "2026-10-18T14:03:00Z",
                "updated_at": "2026-10-18T14:05:00Z",
                "html_url": "https://github.com/example/ev/pull/42#issuecomment-1",
                "editable": false,
            }],
            "reviews": [{
                "author": {"login": "riley"},
                "state": "APPROVED",
                "body": "",
                "submitted_at": "2026-10-19T08:30:00Z",
                "commit_id": "0123456789abcdef0123456789abcdef01234567",
                "html_url": "https://github.com/example/ev/pull/42#pullrequestreview-1",
            }],
            "threads": [{
                "path": "src/review.rs",
                "line": 42,
                "outdated": false,
                "resolved": false,
                "html_url": "https://github.com/example/ev/pull/42#discussion_r1",
                "comments": [{
                    "author": {"login": "riley"},
                    "body": "Keep this check.",
                    "created_at": "2026-10-20T09:00:00Z",
                    "diff_hunk": "@@ -1,1 +1,1 @@",
                }],
            }],
            "complete": true,
        }))
        .expect("a conversation with times");
        assert_eq!(read.comments[0].time(), Some("2026-10-18T14:03:00Z"));
        assert_eq!(read.reviews[0].time(), Some("2026-10-19T08:30:00Z"));
        assert_eq!(
            read.threads[0].comments[0].time(),
            Some("2026-10-20T09:00:00Z")
        );
    }

    #[test]
    fn payloads_written_before_times_still_read() {
        let read = conversation(
            &json!([{"author": {"login": "eli"}, "body": "A note."}]),
            &json!([{"author": {"login": "riley"}, "state": "COMMENTED", "body": ""}]),
        );
        assert_eq!(read.comments[0].time(), None);
        assert_eq!(read.reviews[0].time(), None);
        assert_eq!(read.threads[0].comments[0].time(), None);
        assert_eq!(read.item.summary.title, "Keep the route");
        // absent is unknown, never empty
        assert!(read.checks.is_none() && read.commits.is_none());
        assert!(read.item.labels.is_none() && read.item.requested_reviewers.is_none());
        assert!(read.item.head.is_none() && read.item.base.is_none());
    }
}
