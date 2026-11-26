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
