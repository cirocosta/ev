//! Read-only pull request responses from the server's GitHub integration.

use serde::Deserialize;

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
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct PullDescription {
    #[serde(flatten)]
    pub summary: PullSummary,
    pub body: String,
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
    }
}
