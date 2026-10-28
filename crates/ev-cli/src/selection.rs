//! Session selection and bounded cross-machine reads shared by CLI commands.
use std::sync::atomic::{AtomicUsize, Ordering};

use ev_client::{Server, SessionInfo};

use crate::{Error, Result};

pub fn select(
    sessions: Vec<SessionInfo>,
    reference: &str,
    cwd: Option<&str>,
) -> Result<Option<SessionInfo>> {
    if reference.is_empty() || reference == "last" {
        return Ok(sessions
            .into_iter()
            .filter(|session| {
                session.status != "closed"
                    && session.parent.is_none()
                    && cwd.is_none_or(|cwd| session.cwd == cwd)
            })
            .reduce(|latest, session| {
                // equal timestamps keep the first eligible input, as the stable sort did.
                if session.updated > latest.updated {
                    session
                } else {
                    latest
                }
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

/// How many servers are listed at once.
const LISTERS: usize = 4;

pub fn lists(
    servers: &[Server],
) -> Vec<(
    Server,
    std::result::Result<Vec<SessionInfo>, ev_client::Error>,
)> {
    // each worker takes the next server once it is done, so a slow server
    // holds up only its own worker rather than every server after it.
    let next = AtomicUsize::new(0);
    let mut rows: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..LISTERS.min(servers.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut rows = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(server) = servers.get(index) else {
                            return rows;
                        };
                        rows.push((index, server.clone(), server.client.list()));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .filter_map(|worker| worker.join().ok())
            .flatten()
            .collect()
    });
    rows.sort_unstable_by_key(|(index, ..)| *index);
    rows.into_iter()
        .map(|(_, server, sessions)| (server, sessions))
        .collect()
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
    fn last_matches_stable_sort_across_orderings_and_eligibility() {
        let choices = [
            session("older", "/a", "idle", "2026-10-23T11:00:00Z", &Value::Null),
            session("first", "/a", "idle", "2026-10-23T12:00:00Z", &Value::Null),
            session("second", "/a", "idle", "2026-10-23T12:00:00Z", &Value::Null),
            session(
                "closed",
                "/a",
                "closed",
                "2026-10-23T13:00:00Z",
                &Value::Null,
            ),
            session("other", "/b", "idle", "2026-10-23T13:00:00Z", &Value::Null),
            session(
                "child",
                "/a",
                "idle",
                "2026-10-23T13:00:00Z",
                &json!({"session":"parent","call":"call"}),
            ),
        ];
        for length in 0..=4 {
            for mut ordering in 0..choices.len().pow(length) {
                let rows: Vec<_> = (0..length)
                    .map(|_| {
                        let row = choices[ordering % choices.len()].clone();
                        ordering /= choices.len();
                        row
                    })
                    .collect();
                for cwd in [None, Some("/a"), Some("/b"), Some("/missing")] {
                    let mut sorted = rows.clone();
                    sorted.sort_by_key(|row| std::cmp::Reverse(row.updated));
                    let expected = sorted.into_iter().find(|row| {
                        row.status != "closed"
                            && row.parent.is_none()
                            && cwd.is_none_or(|cwd| row.cwd == cwd)
                    });
                    for reference in ["", "last"] {
                        let actual = select(rows.clone(), reference, cwd).unwrap();
                        assert_eq!(
                            actual.map(|row| row.id),
                            expected.as_ref().map(|row| row.id.clone()),
                            "reference={reference:?}, cwd={cwd:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_slow_server_holds_up_only_its_own_listing() {
        use std::io::{BufRead, BufReader, Write};
        use std::time::{Duration, Instant};
        const SLOW: Duration = Duration::from_millis(1500);
        // the first and the fifth are slow, as hung peers would be.
        let servers: Vec<_> = (0..6)
            .map(|index| {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let address = listener.local_addr().unwrap().to_string();
                std::thread::spawn(move || {
                    let (socket, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(&socket);
                    let mut line = String::new();
                    while line != "\r\n" {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                    }
                    if index % 4 == 0 {
                        std::thread::sleep(SLOW);
                    }
                    (&socket)
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")
                        .unwrap();
                });
                Server {
                    machine: index.to_string(),
                    client: ev_client::Client::new(ev_client::Endpoint::Tcp(address), "test"),
                    local: false,
                    host: None,
                    build: String::new(),
                }
            })
            .collect();
        let start = Instant::now();
        let rows = lists(&servers);
        let elapsed = start.elapsed();
        let machines: Vec<_> = rows.iter().map(|(server, _)| &server.machine).collect();
        assert_eq!(machines, ["0", "1", "2", "3", "4", "5"]);
        assert!(rows.iter().all(|(_, sessions)| sessions.is_ok()));
        assert!(elapsed < SLOW * 2, "{elapsed:?}");
    }

    #[test]
    fn listing_cells_cannot_insert_rows_or_terminal_controls() {
        assert_eq!(single_line("title\n\x1b[2J\tmore"), "title  [2J more");
    }
}
