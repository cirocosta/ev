use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "aaaaaaaabbbbbbbbbbbbbbbbbbbbbbbb";
const BEFORE: &str = "2026-11-20T00:00:00Z";
const AFTER: &str = "2026-11-21T00:00:00Z";

fn row(id: &str) -> serde_json::Value {
    json!({"id":id,"cwd":"/here","status":"idle","updated":BEFORE})
}

// Each reply names its expected path. A refused connection or unexpected
// extra request cannot look like a successful fallback.
type Reply = (String, &'static str, String);

fn script(replies: Vec<Reply>) -> (Client, JoinHandle<()>) {
    let (client, worker, _) = script_with_listener(replies);
    (client, worker)
}

fn script_with_listener(replies: Vec<Reply>) -> (Client, JoinHandle<()>, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let keep_open = listener.try_clone().unwrap();
    let worker = thread::spawn(move || {
        for (path, status, body) in replies {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "missing GET {path}");
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(err) => panic!("accept failed: {err}"),
                }
            };
            // macOS can inherit nonblocking mode from the listener.
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim_end(), format!("GET {path} HTTP/1.1"));
            while line != "\r\n" {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            }
            if status.is_empty() {
                socket.shutdown(Shutdown::Both).unwrap();
            } else {
                write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        }
    });
    (
        Client::new(Endpoint::Tcp(address.to_string()), "test"),
        worker,
        keep_open,
    )
}

fn exact(status: &'static str, body: &impl ToString) -> Reply {
    (format!("/v1/sessions/{ID}"), status, body.to_string())
}

fn list(rows: &serde_json::Value) -> Reply {
    ("/v1/sessions".into(), "200 OK", rows.to_string())
}

fn locate(replies: Vec<Reply>, remote: &str, reference: &str) -> Result<Located> {
    let (client, worker) = script(replies);
    let directory = (reference == "last").then_some("/here");
    let result = App::locate_from(client, remote, reference, directory);
    worker.join().unwrap();
    result
}

#[test]
fn listed_chapters_keep_the_owner_and_previous_session() {
    let mut entry = row(ID);
    let header = json!({"chapter": 3, "owner": "b".repeat(32), "previous": OTHER});
    entry["assistant"] = header.clone();
    let (_, session, _) = locate(vec![exact("200 OK", &entry)], "", ID).unwrap();
    let mut listed = ListedSession {
        machine: "local",
        session,
    };
    assert_eq!(listed.json()["assistant"], header);
    listed.session.assistant = None;
    assert!(listed.json().get("assistant").is_none());
}

#[test]
fn exact_uses_one_row_including_closed_child_sessions() {
    let mut child = row(ID);
    child["status"] = json!("closed");
    child["parent"] = json!({"session":OTHER,"call":"call"});
    for name in ["", "fixture"] {
        let (_, result, machine) = locate(vec![exact("200 OK", &child)], name, ID).unwrap();
        assert_eq!(result.id, ID);
        assert_eq!(result.status, "closed");
        assert_eq!(result.parent.unwrap().session, OTHER);
        assert_eq!(machine, name);
    }
}

#[test]
fn exact_lookup_distinguishes_missing_row_from_missing_route() {
    let missing = exact(
        "404 Not Found",
        &json!({"code":"not_found","error":"no session"}),
    );
    let error = locate(vec![missing], "fixture", ID).unwrap_err();
    assert_eq!(error.to_string(), format!("no session {ID:?}"));

    let missing_route = exact("404 Not Found", &json!({"error":"fixture route missing"}));
    let error = locate(vec![missing_route], "", ID).unwrap_err();
    assert!(matches!(
        error,
        Error::Client(ev_client::Error::Refused { status: 404, .. })
    ));
}

#[test]
fn exact_does_not_retry_real_errors_or_accept_mismatched_rows() {
    for (status, expected) in [
        ("401 Unauthorized", 401),
        ("403 Forbidden", 403),
        ("500 Internal Server Error", 500),
    ] {
        let error = locate(
            vec![exact(
                status,
                &json!({"code":"fixture_error","error":"real refusal"}),
            )],
            "fixture",
            ID,
        )
        .unwrap_err();
        assert!(
            matches!(error, Error::Client(ev_client::Error::Refused { status, .. }) if status == expected)
        );
        assert_eq!(error.to_string(), "real refusal");
    }
    for body in [
        json!({"code":"invalid","error":"some other invalid request"}),
        json!({"code":"other","error":"session journal must be a regular file"}),
        json!({"error":"session journal must be a regular file"}),
    ] {
        assert!(matches!(
            locate(vec![exact("400 Bad Request", &body)], "fixture", ID),
            Err(Error::Client(ev_client::Error::Refused { status: 400, .. }))
        ));
    }
    for body in ["{", r#"{"status":"idle"}"#, &row(OTHER).to_string()] {
        assert!(matches!(
            locate(vec![exact("200 OK", &body)], "fixture", ID),
            Err(Error::Client(ev_client::Error::Decode(_)))
        ));
    }
}

#[test]
fn exact_disconnect_does_not_request_the_catalogue() {
    let (client, worker, listener) = script_with_listener(vec![exact("", &"")]);
    let lookup = thread::spawn(move || App::locate_from(client, "fixture", ID, None));
    worker.join().unwrap();

    // The scripted worker closed the exact response, but the port is
    // still listening. A fallback cannot pass as an identical I/O error
    // by dialing a stopped fixture.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let finished = lookup.is_finished();
        match listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(_) => panic!("the exact-row disconnect triggered another request"),
            Err(error) => panic!("accept failed: {error}"),
        }
        if finished {
            break;
        }
        assert!(Instant::now() < until, "the exact lookup did not return");
        thread::sleep(Duration::from_millis(2));
    }
    assert!(matches!(
        lookup.join().unwrap(),
        Err(Error::Client(ev_client::Error::Io(_)))
    ));
}

#[test]
fn prefix_and_last_keep_their_catalogue_semantics() {
    let prefix = &ID[..8];
    let found = locate(vec![list(&json!([row(ID)]))], "fixture", prefix).unwrap();
    assert_eq!(found.1.id, ID);
    let ambiguous =
        locate(vec![list(&json!([row(ID), row(OTHER)]))], "fixture", prefix).unwrap_err();
    assert!(matches!(ambiguous, Error::Usage(_)));

    // Length alone does not qualify a non-canonical ID for the one-row route.
    let uppercase = ID.to_ascii_uppercase();
    assert_eq!(
        locate(vec![list(&json!([]))], "fixture", &uppercase)
            .unwrap_err()
            .to_string(),
        format!("no session {uppercase:?}")
    );

    let mut elsewhere = row(OTHER);
    elsewhere["cwd"] = json!("/elsewhere");
    elsewhere["updated"] = json!(AFTER);
    assert_eq!(
        locate(vec![list(&json!([row(ID), elsewhere]))], "", "last")
            .unwrap()
            .1
            .id,
        ID
    );
}

fn info() -> Reply {
    (
        "/v1/info".into(),
        "200 OK",
        json!({"api":ev_protocol::API,"name":"local"}).to_string(),
    )
}

fn machines(peers: &[(&str, &Client)]) -> Reply {
    let mut rows = Vec::new();
    for (name, client) in peers {
        let Endpoint::Tcp(address) = client.endpoint() else {
            panic!("fixture must use TCP")
        };
        rows.push(json!({"name":name,"url":format!("http://{address}")}));
    }
    ("/v1/machines".into(), "200 OK", json!(rows).to_string())
}

#[test]
fn default_lookup_keeps_local_precedence_and_foreign_fallback() {
    // When local has the ID, it does not even ask for other machines.
    assert_eq!(
        locate(vec![exact("200 OK", &row(ID))], "", ID).unwrap().2,
        ""
    );
    let missing = || {
        exact(
            "404 Not Found",
            &json!({"code":"not_found","error":"no session"}),
        )
    };
    let non_journal = exact(
        "400 Bad Request",
        &json!({"code":"invalid","error":"session journal must be a regular file"}),
    );
    assert_eq!(
        locate(
            vec![non_journal.clone(), list(&json!([row(ID)]))],
            "fixture",
            ID
        )
        .unwrap()
        .1
        .id,
        ID
    );
    assert_eq!(
        locate(vec![non_journal.clone(), list(&json!([]))], "fixture", ID)
            .unwrap_err()
            .to_string(),
        format!("no session {ID:?}")
    );
    for replies in [vec![missing()], vec![non_journal, list(&json!([]))]] {
        let (peer, worker) = script(vec![list(&json!([row(ID)]))]);
        let mut replies = replies;
        replies.extend([info(), machines(&[("peer", &peer)])]);
        let (client, local) = script(replies);
        let (client, found, machine) = App::locate_from(client, "", ID, None).unwrap();
        local.join().unwrap();
        worker.join().unwrap();
        assert_eq!(client.endpoint(), peer.endpoint());
        assert_eq!(found.id, ID);
        assert_eq!(machine, "peer");
    }

    let (a, wait_a) = script(vec![list(&json!([row(ID)]))]);
    let (b, wait_b) = script(vec![list(&json!([row(OTHER)]))]);
    let (client, local) = script(vec![
        list(&json!([])),
        info(),
        machines(&[("a", &a), ("b", &b)]),
    ]);
    let prefix = &ID[..8];
    let error = App::locate_from(client, "", prefix, None).unwrap_err();
    local.join().unwrap();
    wait_a.join().unwrap();
    wait_b.join().unwrap();
    assert_eq!(
        error.to_string(),
        format!(
            "session prefix {prefix:?} is ambiguous across machines\n  {ID:?} on \"a\"\n  {OTHER:?} on \"b\""
        )
    );
}

#[test]
fn ambiguous_prefix_shows_distinct_matches_in_machine_and_id_order() {
    let machine = "remote\n\u{202e}line";
    let mut rows: Vec<_> = (1..=5).rev().map(|i| row(&format!("aa{i:030x}"))).collect();
    rows.push(rows[0].clone());
    let expected = format!(
        "session prefix \"aa\" is ambiguous\n  \"aa{one:030x}\" on {machine:?}\n  \"aa{two:030x}\" on {machine:?}\n  \"aa{three:030x}\" on {machine:?}\n  2 more",
        one = 1,
        two = 2,
        three = 3,
    );
    for _ in 0..2 {
        let message = locate(vec![list(&json!(rows))], machine, "aa")
            .unwrap_err()
            .to_string();
        assert_eq!(message, expected);
        rows.reverse();
    }

    let unsafe_name = locate(vec![list(&json!(rows))], "alpha.one; whoami", "aa").unwrap_err();
    assert!(!unsafe_name.to_string().contains("ev show --remote"));

    let long = "a".repeat(1024);
    let mut first = row(&format!("{long}one"));
    first["cwd"] = json!("/private/workspace");
    first["title"] = json!("private prompt");
    let error = locate(
        vec![list(&json!([first, row(&format!("{long}two"))]))],
        &long,
        &long,
    )
    .unwrap_err();
    let text = error.to_string();
    assert!(text.len() < 500 && text.contains('…'), "{text}");
    assert!(!text.contains("private"), "{text}");
}

#[test]
fn an_ambiguous_peer_lists_matches_from_both_catalogues() {
    let third = "aaaaaaaacccccccccccccccccccccccc";
    let fourth = "aaaaaaaadddddddddddddddddddddddd";
    for reverse in [false, true] {
        let (a, wait_a) = script(vec![list(&json!([row(ID), row(fourth)]))]);
        let (b, wait_b) = script(vec![list(&json!([row(ID), row(OTHER), row(third)]))]);
        let mut peers = [("alpha.one", &a), ("alpha.two", &b)];
        if reverse {
            peers.reverse();
        }
        let (client, local) = script(vec![list(&json!([])), info(), machines(&peers)]);
        let error = App::locate_from(client, "", &ID[..8], None).unwrap_err();
        local.join().unwrap();
        wait_a.join().unwrap();
        wait_b.join().unwrap();
        assert!(matches!(error, Error::Usage(_)));
        let message = error.to_string();
        assert_eq!(
            message.lines().take(5).collect::<Vec<_>>(),
            [
                "session prefix \"aaaaaaaa\" is ambiguous across machines",
                &format!("  {ID:?} on \"alpha.one\""),
                &format!("  {ID:?} on \"alpha.two\""),
                &format!("  {fourth:?} on \"alpha.one\""),
                "  2 more",
            ],
        );
        assert!(
            message
                .lines()
                .any(|line| line.trim() == format!("ev show --remote alpha.one {ID}")),
            "{message}"
        );
        assert!(message.contains("saved profile"), "{message}");
    }
}

#[test]
fn the_same_exact_id_on_two_peers_remains_ambiguous() {
    let (a, wait_a) = script(vec![list(&json!([row(ID)]))]);
    let (b, wait_b) = script(vec![list(&json!([row(ID)]))]);
    let common = "x".repeat(63);
    let (first, second) = (format!("{common}.one.test"), format!("{common}.two.test"));
    let (client, local) = script(vec![
        exact(
            "404 Not Found",
            &json!({"code":"not_found","error":"not here"}),
        ),
        info(),
        machines(&[(&first, &a), (&second, &b)]),
    ]);
    let error = App::locate_from(client, "", ID, None).unwrap_err();
    local.join().unwrap();
    wait_a.join().unwrap();
    wait_b.join().unwrap();
    let message = error.to_string();
    assert!(
        message.contains(&format!("{ID:?} on {first:?}")),
        "{message}"
    );
    assert!(
        message.contains(&format!("{ID:?} on {second:?}")),
        "{message}"
    );
    assert!(matches!(error, Error::Usage(_)));
}
