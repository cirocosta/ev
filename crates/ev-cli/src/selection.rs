//! Session selection and bounded cross-machine reads shared by CLI commands.
use ev_client::{Server, SessionInfo};

use crate::{Error, Result};

pub fn select(
    mut sessions: Vec<SessionInfo>,
    reference: &str,
    cwd: Option<&str>,
) -> Result<Option<SessionInfo>> {
    if reference.is_empty() || reference == "last" {
        sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
        return Ok(sessions.into_iter().find(|session| {
            session.status != "closed"
                && session.parent.is_none()
                && cwd.is_none_or(|cwd| session.cwd == cwd)
        }));
    }
    let mut matches = sessions
        .into_iter()
        .filter(|session| session.id.starts_with(reference));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(Error::Usage(format!(
            "session prefix {reference:?} is ambiguous"
        )));
    }
    Ok(first)
}

pub fn lists(
    servers: &[Server],
) -> Vec<(
    Server,
    std::result::Result<Vec<SessionInfo>, ev_client::Error>,
)> {
    let mut rows = Vec::new();
    for batch in servers.chunks(4) {
        std::thread::scope(|scope| {
            let handles = batch
                .iter()
                .map(|server| scope.spawn(move || (server.clone(), server.client.list())))
                .collect::<Vec<_>>();
            for handle in handles {
                if let Ok(row) = handle.join() {
                    rows.push(row);
                }
            }
        });
    }
    rows
}

pub fn single_line(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn session(id: &str, cwd: &str, status: &str, time: &str, parent: &Value) -> SessionInfo {
        serde_json::from_value(
            json!({"id":id,"cwd":cwd,"status":status,"updated":time,"parent":parent}),
        )
        .unwrap()
    }
    #[test]
    fn last_is_directory_specific_and_skips_closed_or_child_sessions() {
        let rows = vec![
            session(
                "new-other",
                "/other",
                "idle",
                "2026-10-23T12:00:00Z",
                &Value::Null,
            ),
            session(
                "closed",
                "/here",
                "closed",
                "2026-10-23T11:00:00Z",
                &Value::Null,
            ),
            session(
                "child",
                "/here",
                "idle",
                "2026-10-23T10:00:00Z",
                &json!({"session":"parent","call":"call"}),
            ),
            session(
                "wanted",
                "/here",
                "idle",
                "2026-10-23T09:00:00Z",
                &Value::Null,
            ),
        ];
        assert_eq!(
            select(rows, "last", Some("/here")).unwrap().unwrap().id,
            "wanted"
        );
    }
    #[test]
    fn prefixes_are_unique_and_missing_sessions_are_distinct_from_errors() {
        let rows = vec![
            session("abc2", "/b", "closed", "2026-10-23T11:00:00Z", &Value::Null),
            session("abc1", "/a", "idle", "2026-10-23T12:00:00Z", &Value::Null),
        ];
        assert!(select(rows.clone(), "abc", None).is_err());
        assert!(select(rows.clone(), "missing", None).unwrap().is_none());
        assert_eq!(
            select(rows, "abc2", None).unwrap().unwrap().status,
            "closed"
        );
    }
    #[test]
    fn last_keeps_input_order_when_timestamps_tie() {
        let rows = vec![
            session("older", "/a", "idle", "2026-10-23T11:00:00Z", &Value::Null),
            session("first", "/a", "idle", "2026-10-23T12:00:00Z", &Value::Null),
            session("second", "/a", "idle", "2026-10-23T12:00:00Z", &Value::Null),
        ];
        for reference in ["", "last"] {
            assert_eq!(
                select(rows.clone(), reference, Some("/a"))
                    .unwrap()
                    .unwrap()
                    .id,
                "first"
            );
        }
    }
    #[test]
    fn listing_cells_cannot_insert_rows_or_terminal_controls() {
        assert_eq!(single_line("title\n\x1b[2J\tmore"), "title  [2J more");
    }
}
