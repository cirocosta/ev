//! Session selection and bounded cross-machine reads shared by CLI commands.
use std::convert::Infallible;
use std::fmt::Write as _;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};

use ev_client::{Client, Server, SessionInfo};

use crate::{Error, Result};

pub fn select(
    mut sessions: Vec<SessionInfo>,
    reference: &str,
    cwd: Option<&str>,
    machine: &str,
) -> Result<Option<SessionInfo>> {
    if reference == "last" {
        return Ok(sessions
            .into_iter()
            .filter(|session| {
                session.status != "closed"
                    && session.parent.is_none()
                    // it has a word of its own.
                    && session.assistant.is_none()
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
    sessions.retain(|session| session.id.starts_with(reference));
    if sessions.len() > 1 {
        let machine = match machine {
            "" => "local",
            vm if vm.starts_with("vm:") => "selected VM",
            name => name,
        };
        return Err(ambiguous(
            reference,
            sessions.iter().map(|s| (machine, s.id.as_str())),
            |_| true,
        ));
    }
    Ok(sessions.pop())
}

/// Names only session IDs and their machines; titles and directories can be private.
pub fn ambiguous<'a>(
    reference: &str,
    candidates: impl IntoIterator<Item = (&'a str, &'a str)>,
    addressable: impl Fn(&str) -> bool,
) -> Error {
    const SHOWN: usize = 3;
    let mut matches: Vec<_> = candidates.into_iter().collect();
    matches.sort_unstable();
    matches.dedup();
    let groups = || matches.chunk_by(|a, b| a.0 == b.0);
    let across = if matches!(matches.as_slice(), [(first, _), .., (last, _)] if first != last) {
        " across machines"
    } else {
        ""
    };
    let mut message = format!("session prefix {} is ambiguous{across}", label(reference));
    // show one from each machine first, even if the first has many matches.
    let examples = groups()
        .map(|g| &g[0])
        .chain(groups().flat_map(|g| &g[1..]));
    let mut command = None;
    for &(machine, id) in examples.take(SHOWN) {
        let dns = dns_name(machine);
        let name = if dns {
            format!("{machine:?}")
        } else {
            label(machine)
        };
        let _ = write!(message, "\n  {} on {name}", label(id));
        if command.is_none()
            && (dns || machine == "local")
            && ev_protocol::peer::valid_session(id)
            && addressable(machine)
        {
            command = Some((machine, id));
        }
    }
    if matches.len() > SHOWN {
        let _ = write!(message, "\n  {} more", matches.len() - SHOWN);
    }
    if let Some((machine, id)) = command {
        if machine != "local" {
            message
                .push_str("\nIf no saved profile shadows this machine name, read one match with");
        }
        let _ = write!(message, "\n  ev show --remote {machine} {id}");
    }
    Error::Usage(message)
}

fn dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
}

fn label(value: &str) -> String {
    let mut chars = value.chars();
    let mut text: String = chars.by_ref().take(64).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    format!("{text:?}")
}

/// How many servers are listed at once.
const LISTERS: usize = 4;
/// How many listings may be requested ahead of the next one shown, so a
/// slow server holds back a bounded number of finished listings.
const LOOKAHEAD: usize = 2 * LISTERS;

type Listing<T = Vec<SessionInfo>> = std::result::Result<T, ev_client::Error>;

/// Every server's listing, in the order of `servers`.
pub fn lists(servers: &[Server]) -> Vec<(Server, Listing)> {
    let mut rows = Vec::with_capacity(servers.len());
    let Ok(()) = ordered::<Infallible, _>(servers, usize::MAX, Client::list, |server, sessions| {
        rows.push((server.clone(), sessions));
        Ok(())
    });
    rows
}

/// Shows each server's listing to `visit` in the order of `servers`, as soon
/// as it and every listing before it have arrived. An error from `visit`
/// ends the visits and returns at once; the workers finish the requests
/// already handed out and request nothing more.
pub fn visit_lists<'s, E, T: Send + 'static>(
    servers: &'s [Server],
    list: impl Fn(&Client) -> Listing<T> + Clone + Send + 'static,
    visit: impl FnMut(&'s Server, Listing<T>) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    ordered(servers, LOOKAHEAD, list, visit)
}

/// What `visit_lists` does, handing out a request only when it is fewer
/// than `lookahead` places ahead of the next listing to visit.
fn ordered<'s, E, T: Send + 'static>(
    servers: &'s [Server],
    lookahead: usize,
    list: impl Fn(&Client) -> Listing<T> + Clone + Send + 'static,
    mut visit: impl FnMut(&'s Server, Listing<T>) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    let (senders, results): (Vec<_>, Vec<_>) =
        servers.iter().map(|_| mpsc::sync_channel(1)).unzip();
    let mut jobs = servers
        .iter()
        .map(|server| server.client.clone())
        .zip(senders);
    // holds at most `lookahead` jobs, since the visits below hand out the rest.
    let (work, queue) = mpsc::channel::<(Client, SyncSender<Listing<T>>)>();
    let queue = Arc::new(Mutex::new(queue));
    // each worker takes the next server once it is done, so a slow server
    // holds up only its own worker rather than every server after it. the
    // workers are not joined: one still waiting on a server must not hold
    // up a caller that stopped visiting.
    for _ in 0..LISTERS.min(servers.len()) {
        let queue = Arc::clone(&queue);
        let list = list.clone();
        std::thread::spawn(move || {
            loop {
                let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
                let Ok((client, sender)) = next else { return };
                // a listing that panics is left out, and its worker lives on.
                let listing = std::panic::AssertUnwindSafe(|| list(&client));
                if let Ok(listing) = std::panic::catch_unwind(listing) {
                    // a caller that stopped visiting has dropped the receiver.
                    let _ = sender.send(listing);
                }
            }
        });
    }
    for job in jobs.by_ref().take(lookahead) {
        let _ = work.send(job);
    }
    for (server, result) in servers.iter().zip(results) {
        if let Ok(sessions) = result.recv() {
            visit(server, sessions)?;
        }
        if let Some(job) = jobs.next() {
            let _ = work.send(job);
        }
    }
    Ok(())
}

/// Match a displayed field against one phrase, folding the query once per listing.
pub fn search_phrase(phrase: &str) -> impl Fn(&str) -> bool {
    let phrase = phrase.trim();
    let folded = unicase::UniCase::new(phrase).to_folded_case();
    move |field| {
        field.contains(phrase)
            || unicase::UniCase::new(field)
                .to_folded_case()
                .contains(&folded)
    }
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
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;
    fn session(id: &str, cwd: &str, status: &str, time: &str) -> SessionInfo {
        serde_json::from_value(json!({"id":id,"cwd":cwd,"status":status,"updated":time})).unwrap()
    }
    #[test]
    fn last_is_directory_specific_and_skips_closed_or_child_sessions() {
        let mut child = session("child", "/here", "idle", "2026-10-23T10:00:00Z");
        child.parent = serde_json::from_value(json!({"session":"parent","call":"call"})).unwrap();
        let rows = vec![
            session("new-other", "/other", "idle", "2026-10-23T12:00:00Z"),
            session("closed", "/here", "closed", "2026-10-23T11:00:00Z"),
            child,
            session("wanted", "/here", "idle", "2026-10-23T09:00:00Z"),
        ];
        assert_eq!(
            select(rows.clone(), "last", Some("/here"), "local")
                .unwrap()
                .unwrap()
                .id,
            "wanted"
        );
        assert_eq!(
            select(rows, "last", None, "local").unwrap().unwrap().id,
            "new-other"
        );
    }
    #[test]
    fn prefixes_are_unique_and_missing_sessions_are_distinct_from_errors() {
        let rows = vec![
            session("abc2", "/b", "closed", "2026-10-23T11:00:00Z"),
            session("abc1", "/a", "idle", "2026-10-23T12:00:00Z"),
        ];
        assert!(select(rows.clone(), "abc", None, "local").is_err());
        assert!(
            select(rows.clone(), "missing", None, "local")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            select(rows, "abc2", None, "local").unwrap().unwrap().status,
            "closed"
        );
    }
    #[test]
    fn last_keeps_input_order_when_timestamps_tie() {
        let rows = vec![
            session("older", "/a", "idle", "2026-10-23T11:00:00Z"),
            session("first", "/a", "idle", "2026-10-23T12:00:00Z"),
            session("second", "/a", "idle", "2026-10-23T12:00:00Z"),
        ];
        assert_eq!(
            select(rows, "last", Some("/a"), "local")
                .unwrap()
                .unwrap()
                .id,
            "first"
        );
    }

    /// Long enough for what must happen; a hang fails instead of stalling.
    const WAIT: Duration = Duration::from_secs(10);
    /// How long nothing more must happen. Under load this can only pass
    /// a broken build, never fail a working one.
    const QUIET: Duration = Duration::from_millis(200);

    /// Servers that each answer one listing, saying when their request
    /// arrives and how many listings had been visited by then.
    struct Fakes {
        started: mpsc::Sender<(usize, usize)>,
        visited: Arc<AtomicUsize>,
    }

    impl Fakes {
        fn new() -> (Self, mpsc::Receiver<(usize, usize)>) {
            let (started, arrivals) = mpsc::channel();
            let visited = Arc::default();
            (Self { started, visited }, arrivals)
        }

        /// A server that answers once its gate opens, if it has one: one
        /// session named after it, or a refusal.
        fn server(&self, index: usize, ok: bool, gate: Option<mpsc::Receiver<()>>) -> Server {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let started = self.started.clone();
            let visited = Arc::clone(&self.visited);
            std::thread::spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                while line != "\r\n" {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                let _ = started.send((index, visited.load(SeqCst)));
                if let Some(gate) = gate {
                    let _ = gate.recv();
                }
                let (status, body) = if ok {
                    let row = json!([{"id": index.to_string(), "cwd": "/", "status": "idle",
                        "updated": "2026-10-23T10:00:00Z"}]);
                    ("200 OK", row.to_string())
                } else {
                    (
                        "503 Service Unavailable",
                        json!({"error": "held"}).to_string(),
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = (&socket).write_all(response.as_bytes());
            });
            Server {
                machine: index.to_string(),
                client: ev_client::Client::new(ev_client::Endpoint::Tcp(address), "test"),
                local: index == 0,
                host: None,
                build: String::new(),
            }
        }

        /// Visits `servers` on another thread, as `ev sessions` does: each
        /// visit reports the machine and its sessions, or `None` for a
        /// refusal, and an error from the local server ends the visits.
        fn visit(
            &self,
            servers: Vec<Server>,
        ) -> (
            mpsc::Receiver<Visit>,
            mpsc::Receiver<std::result::Result<(), String>>,
        ) {
            let (seen, visits) = mpsc::channel();
            let (finished, outcome) = mpsc::channel();
            let visited = Arc::clone(&self.visited);
            std::thread::spawn(move || {
                let result = visit_lists(&servers, Client::list, |server, sessions| {
                    visited.fetch_add(1, SeqCst);
                    let ids = match sessions {
                        Ok(sessions) => Some(sessions.into_iter().map(|s| s.id).collect()),
                        Err(error) if server.local => return Err(error.to_string()),
                        Err(_) => None,
                    };
                    let _ = seen.send((server.machine.clone(), ids));
                    Ok(())
                });
                let _ = finished.send(result);
            });
            (visits, outcome)
        }
    }

    fn gate() -> (mpsc::Sender<()>, Option<mpsc::Receiver<()>>) {
        let (open, gate) = mpsc::channel();
        (open, Some(gate))
    }

    /// A machine and its session IDs, or `None` for a refusal.
    type Visit = (String, Option<Vec<String>>);

    fn row(machine: &str) -> Visit {
        (machine.into(), Some(vec![machine.into()]))
    }

    /// Adds requests to `seen` until each of `indices` is among them.
    fn requested(
        arrivals: &mpsc::Receiver<(usize, usize)>,
        seen: &mut Vec<(usize, usize)>,
        indices: impl IntoIterator<Item = usize>,
    ) {
        for index in indices {
            while !seen.iter().any(|(i, _)| *i == index) {
                seen.push(arrivals.recv_timeout(WAIT).expect("a request"));
            }
        }
    }

    #[test]
    fn rows_show_while_a_later_server_is_held() {
        let (fakes, _arrivals) = Fakes::new();
        let (open, held) = gate();
        let servers = vec![
            fakes.server(0, true, None),
            fakes.server(1, true, None),
            fakes.server(2, true, None),
            fakes.server(3, false, held),
        ];
        let (visits, outcome) = fakes.visit(servers);
        let early: Vec<_> = (0..3).map(|_| visits.recv_timeout(WAIT).unwrap()).collect();
        assert_eq!(early, [row("0"), row("1"), row("2")]);
        drop(open);
        assert_eq!(visits.recv_timeout(WAIT).unwrap(), ("3".into(), None));
        assert_eq!(outcome.recv_timeout(WAIT).unwrap(), Ok(()));
        assert!(visits.try_recv().is_err());
    }

    #[test]
    fn a_held_middle_server_keeps_later_rows_in_order() {
        let (fakes, arrivals) = Fakes::new();
        let (open, held) = gate();
        let servers = vec![
            fakes.server(0, true, None),
            fakes.server(1, false, held),
            fakes.server(2, true, None),
            fakes.server(3, true, None),
        ];
        let (visits, outcome) = fakes.visit(servers);
        assert_eq!(visits.recv_timeout(WAIT).unwrap(), row("0"));
        // the servers after it are asked meanwhile, but shown after it.
        requested(&arrivals, &mut Vec::new(), [2, 3]);
        drop(open);
        let rest: Vec<_> = (0..3).map(|_| visits.recv_timeout(WAIT).unwrap()).collect();
        assert_eq!(rest, [("1".into(), None), row("2"), row("3")]);
        assert_eq!(outcome.recv_timeout(WAIT).unwrap(), Ok(()));
    }

    #[test]
    fn a_held_server_lets_a_bounded_number_of_listings_run_ahead() {
        let (fakes, arrivals) = Fakes::new();
        let (open_first, mut first) = gate();
        let (open_fifth, mut fifth) = gate();
        let servers: Vec<_> = (0..20)
            .map(|index| match index {
                0 => fakes.server(index, true, first.take()),
                4 => fakes.server(index, true, fifth.take()),
                _ => fakes.server(index, true, None),
            })
            .collect();
        let (visits, outcome) = fakes.visit(servers);
        // a held server holds up only its own worker.
        let mut seen = Vec::new();
        requested(&arrivals, &mut seen, [4]);
        drop(open_fifth);
        requested(&arrivals, &mut seen, 0..LOOKAHEAD);
        assert!(
            arrivals.recv_timeout(QUIET).is_err(),
            "asked past the lookahead"
        );
        drop(open_first);
        let shown: Vec<_> = (0..20)
            .map(|_| visits.recv_timeout(WAIT).unwrap())
            .collect();
        let order: Vec<_> = (0..20).map(|index| row(&index.to_string())).collect();
        assert_eq!(shown, order);
        assert_eq!(outcome.recv_timeout(WAIT).unwrap(), Ok(()));
        seen.extend(arrivals.try_iter());
        assert_eq!(seen.len(), 20);
        for (index, visited) in seen {
            assert!(
                index < visited + LOOKAHEAD,
                "{index} asked after {visited} shown"
            );
        }
    }

    #[test]
    fn a_failed_visit_returns_without_waiting_for_requests_in_flight() {
        let (fakes, arrivals) = Fakes::new();
        let (open_first, mut first) = gate();
        let (_held, mut second) = gate();
        let servers: Vec<_> = (0..20)
            .map(|index| match index {
                0 => fakes.server(index, false, first.take()),
                1 => fakes.server(index, true, second.take()),
                _ => fakes.server(index, true, None),
            })
            .collect();
        let (visits, outcome) = fakes.visit(servers);
        // every worker but the held ones waits for room.
        let mut seen = Vec::new();
        requested(&arrivals, &mut seen, 0..LOOKAHEAD);
        drop(open_first);
        assert!(outcome.recv_timeout(WAIT).unwrap().is_err());
        assert!(visits.try_recv().is_err());
        assert!(
            arrivals.recv_timeout(QUIET).is_err(),
            "asked after the visits ended"
        );
        seen.extend(arrivals.try_iter());
        assert_eq!(seen.len(), LOOKAHEAD);
    }

    #[test]
    fn lists_collects_every_listing_in_order() {
        let (fakes, arrivals) = Fakes::new();
        let (open, mut held) = gate();
        let servers: Vec<_> = (0..6)
            .map(|index| {
                fakes.server(
                    index,
                    index != 3,
                    if index == 0 { held.take() } else { None },
                )
            })
            .collect();
        let listing = std::thread::spawn(move || lists(&servers));
        // a held server holds up neither the others nor the ones after them.
        requested(&arrivals, &mut Vec::new(), 1..6);
        drop(open);
        let rows = listing.join().unwrap();
        let machines: Vec<_> = rows
            .iter()
            .map(|(server, _)| server.machine.as_str())
            .collect();
        assert_eq!(machines, ["0", "1", "2", "3", "4", "5"]);
        let ok: Vec<_> = rows.iter().map(|(_, sessions)| sessions.is_ok()).collect();
        assert_eq!(ok, [true, true, true, false, true, true]);
    }

    #[test]
    fn listings_that_panic_are_left_out() {
        let servers: Vec<_> = (0..2 * LISTERS)
            .map(|index| Server {
                machine: index.to_string(),
                client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
                local: false,
                host: None,
                build: String::new(),
            })
            .collect();
        let (finished, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let mut visits = 0;
            let Ok(()) = ordered::<Infallible, Vec<SessionInfo>>(
                &servers,
                usize::MAX,
                |_| panic!("a bug"),
                |_, _| {
                    visits += 1;
                    Ok(())
                },
            );
            let _ = finished.send(visits);
        });
        // every worker panics, more than once, and the listing still ends.
        assert_eq!(outcome.recv_timeout(WAIT).unwrap(), 0);
    }

    #[test]
    fn one_server_is_visited_alone() {
        let (fakes, _arrivals) = Fakes::new();
        let (visits, outcome) = fakes.visit(vec![fakes.server(0, true, None)]);
        assert_eq!(visits.recv_timeout(WAIT).unwrap(), row("0"));
        assert_eq!(outcome.recv_timeout(WAIT).unwrap(), Ok(()));
    }

    #[test]
    fn listing_cells_cannot_insert_rows_or_terminal_controls() {
        assert_eq!(single_line("title\n\x1b[2J\tmore"), "title  [2J more");
    }
}
