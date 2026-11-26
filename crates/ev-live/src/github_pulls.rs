//! Pull reads stay on the endpoint that resolved the worktree.
use std::sync::Arc;

use ev_protocol::{
    git_review::GitHubRepository,
    github_pulls::{PullConversation, PullPage},
};

use crate::DirectoryRoute;

#[derive(Clone, Debug, PartialEq)]
pub struct Scope {
    pub repository: GitHubRepository,
    pub machine: Arc<str>,
    pub route: DirectoryRoute,
}

pub enum Request {
    Resolve(String),
    Page(Scope, PageRequest),
    Conversation(Scope, u64),
}

pub enum PageRequest {
    First { revalidate: bool },
    More { page: u32, paging: Option<String> },
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Resolved(Scope),
    Page(PullPage),
    PagingConflict(String),
    Conversation(PullConversation),
}
