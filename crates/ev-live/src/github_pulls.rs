//! Pull reads and writes stay on the endpoint that resolved the worktree.
use std::sync::Arc;

use ev_protocol::{
    git_review::GitHubRepository,
    github_pulls::{PullConversation, PullFiles, PullOperation, PullPage, PullWrite},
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
    Files(Scope, u64, u32),
    Write(Scope, PullWrite),
    /// Asks what became of the write of this id, and sends nothing.
    Operation(Scope, String),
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
    Conversation(Box<PullConversation>),
    Files(PullFiles),
    Written(PullOperation),
    /// The server that answers now has no such write.
    NeverWritten,
    /// The read of one conversation produced no conversation. The kind says
    /// whether the owner confirmed that this pull request is unavailable or
    /// whether the read may succeed again.
    ConversationFailed(ConversationFailure),
}

/// Why a conversation read produced no conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationFailure {
    pub kind: ConversationFailureKind,
    /// The server's words, shown beside the reader.
    pub message: String,
}

/// The owner's word on one conversation read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationFailureKind {
    /// GitHub has no such pull request, or the credential cannot see it.
    Missing,
    /// GitHub refused the credential access to this pull request.
    Forbidden,
    /// A timeout, rate limit, or transport failure: the last read may still
    /// be current, so the reader keeps it and offers a retry.
    Transient,
}

impl ConversationFailure {
    /// Classifies a client failure at the GitHub boundary. Only the
    /// server's own stable codes count as a confirmed denial: a status or a
    /// message is not enough, because a proxy or a secondary rate limit can
    /// answer with the same 403.
    pub fn from_client_error(error: &ev_client::Error) -> Self {
        let kind = match error {
            ev_client::Error::Refused { code, .. } if code == "not_found" => {
                ConversationFailureKind::Missing
            }
            ev_client::Error::Refused { code, .. } if code == "forbidden" => {
                ConversationFailureKind::Forbidden
            }
            _ => ConversationFailureKind::Transient,
        };
        let message = match error {
            ev_client::Error::Refused { text, .. } if !text.is_empty() => text.clone(),
            other => other.to_string(),
        };
        Self { kind, message }
    }

    /// Whether the failure is the owner's last word for this conversation.
    pub fn is_final(&self) -> bool {
        !matches!(self.kind, ConversationFailureKind::Transient)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::Error;

    fn refused(status: u16, code: &str) -> Error {
        Error::Refused {
            status,
            code: code.to_string(),
            text: format!("server says {code}"),
            reason: None,
        }
    }

    #[test]
    fn a_confirmed_code_clears_a_conversation_but_a_transient_one_does_not() {
        let missing = ConversationFailure::from_client_error(&refused(404, "not_found"));
        assert_eq!(missing.kind, ConversationFailureKind::Missing);
        assert!(missing.is_final());

        let forbidden = ConversationFailure::from_client_error(&refused(403, "forbidden"));
        assert_eq!(forbidden.kind, ConversationFailureKind::Forbidden);
        assert!(forbidden.is_final());

        // a 403 can be a secondary rate limit; only its code can confirm an
        // access denial, and the server classifies that limit first.
        let limited = ConversationFailure::from_client_error(&refused(403, "unavailable"));
        assert_eq!(limited.kind, ConversationFailureKind::Transient);
        assert!(!limited.is_final());
        assert_eq!(limited.message, "server says unavailable");

        let timeout = ConversationFailure::from_client_error(&Error::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out",
        )));
        assert_eq!(timeout.kind, ConversationFailureKind::Transient);
        assert!(!timeout.is_final());
    }
}
