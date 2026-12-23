//! What an approval shows of another session: its title and, for an answer,
//! the question, read from that owner's own records. Built once to ask and
//! again to apply, so nothing that changed in between runs. Another session
//! wrote those words, so each is cut short and quoted with its controls
//! escaped.
use super::{Inner, Result, Session, SessionError, records};
use bytes::Bytes;
use ev_protocol::Query;
use ev_tools::{cap_at, sessions::AnswerReply};
use std::fmt::Write as _;

/// Short enough that four questions and their replies fit one approval.
const TITLE: usize = 120;
const QUESTION: usize = 300;
const OPTION: usize = 80;

fn quoted(text: &str, max: usize) -> String {
    format!("{:?}", cap_at(text, max))
}

pub(super) fn session(id: &str, title: &str) -> String {
    format!("session {id}, titled {}", quoted(title, TITLE))
}

/// The queries of the blocking question `id`.
pub(super) fn blocking(lines: &[Bytes], id: &str) -> Option<Vec<Query>> {
    let record = records(lines, id)
        .find(|record| record["type"] == "question" && record["question"]["id"] == id)?;
    serde_json::from_value(record["question"]["questions"].clone()).ok()
}

/// The queries of the async card `id`.
pub(super) fn card(lines: &[Bytes], id: &str) -> Option<Vec<Query>> {
    let record = records(lines, id).find(|record| {
        record["async_question"]["kind"] == "posted" && record["async_question"]["id"] == id
    })?;
    serde_json::from_value(record["async_question"]["questions"].clone()).ok()
}

pub(super) fn answers(queries: Option<Vec<Query>>, replies: &[AnswerReply]) -> String {
    let Some(queries) = queries else {
        return "\n(no such question can be read there)".into();
    };
    let mut out = String::new();
    for (at, reply) in replies.iter().enumerate() {
        let query = queries.get(at);
        let asked = query.map_or_else(
            || "(none)".into(),
            |query| quoted(&query.question, QUESTION),
        );
        let chosen: Vec<_> = reply
            .options
            .iter()
            .map(|&index| {
                query
                    .and_then(|query| query.options.get(index))
                    .map_or_else(
                        || format!("(no option {index})"),
                        |option| quoted(&option.title, OPTION),
                    )
            })
            .collect();
        // writing to a string cannot fail.
        let _ = write!(
            out,
            "\nquestion {}: {asked}\n  chosen: {}\n  written answer: {:?}",
            at + 1,
            if chosen.is_empty() {
                "none".into()
            } else {
                chosen.join(", ")
            },
            reply.text,
        );
    }
    out
}

impl Session {
    /// `render` over the committed title and records of session `id`, which
    /// it neither loads nor recovers.
    pub(super) fn review(&self, id: &str, render: impl Fn(&str, &[Bytes]) -> String) -> String {
        let read = self.manager().and_then(|manager| {
            manager.passive(id, |summary, lines| render(&summary.title, lines))
        });
        read.unwrap_or_else(|error| format!("session {id} cannot be read: {}", error.message))
    }

    /// Refuses a write when `render` no longer says what was approved.
    pub(super) fn unchanged(
        owner: &Inner,
        approved: &str,
        render: impl Fn(&str, &[Bytes]) -> String,
    ) -> Result<()> {
        let title = crate::peers::summary(&owner.state).title;
        if render(&title, owner.journal.lines()) == approved {
            Ok(())
        } else {
            Err(SessionError::conflict(
                "the target changed since this was approved; propose it again",
            ))
        }
    }
}
