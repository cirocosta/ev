//! the real client's reconnect cursor, from an owned loopback socket to painted rows.

use std::future::Future;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use crate::common::{Rig, calm, rest::assert_rests, screen, wakes::Notifications};
use ev_client::Endpoint;
use ev_desk::{
    app::Setup,
    staged_feed::{ID, Journal},
};
use ev_live::{ClientConfig, ClientSource, Firehose, Params, Status};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::fake_server;
use fake_server::FakeServer;

const BOUND: Duration = Duration::from_secs(20);
const MARKERS: [&str; 4] = [
    "cursor-old-request",
    "cursor-old-answer",
    "cursor-new-request",
    "cursor-new-answer",
];

fn wait<T>(server: &FakeServer, future: impl Future<Output = T>) -> T {
    server.block_on(async { tokio::time::timeout(BOUND, future).await.expect("barrier") })
}

fn observed(server: &FakeServer, activity: &mut watch::Receiver<u64>, done: impl Fn() -> bool) {
    wait(server, async {
        loop {
            if done() {
                return;
            }
            activity.changed().await.expect("fixture alive");
        }
    });
}

fn journals() -> (Vec<String>, Vec<String>) {
    let mut journal = Journal::new(json!({"id": ID, "title": "Cursor proof"}));
    journal.turn(1, (0, 1), MARKERS[0], MARKERS[1], json!({"status": "done"}));
    let old: Vec<String> = journal.text().lines().map(str::to_owned).collect();
    journal.turn(2, (2, 3), MARKERS[2], MARKERS[3], json!({"status": "done"}));
    let all: Vec<String> = journal.text().lines().map(str::to_owned).collect();
    let mut state = ev_protocol::State::default();
    for (at, line) in all.iter().enumerate() {
        let event: ev_protocol::Event = serde_json::from_str(line).expect("event");
        assert_eq!(event.seq, at as u64 + 1);
        state.apply(&event).expect("admitted journal");
    }
    (old, all)
}

fn request(address: SocketAddr, method: &str, path: &str, body: &str) -> TcpStream {
    assert!(address.ip().is_loopback());
    let mut stream = TcpStream::connect_timeout(&address, BOUND).expect("owned listener");
    stream.set_read_timeout(Some(BOUND)).expect("read bound");
    stream.set_write_timeout(Some(BOUND)).expect("write bound");
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Ev-Client: cursor-proof\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        .expect("request");
    stream
}

#[test]
fn loopback_refuses_effects_before_scripted_success_routes() {
    let server = FakeServer::start("alpha");
    let address = server.listen_loopback_read_only();
    let path = "/scripted-effect";
    for method in ["POST", "PUT", "DELETE"] {
        server.set_route(method, path, 200, json!({"seq": 999}));
        let mut stream = request(address, method, path, "");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("response");
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        assert!(response.contains("read_only"), "{response}");
    }
    server.set_journal(ID, journals().0);
    let mut claim = request(
        address,
        "POST",
        &format!("/v1/sessions/{ID}/commands"),
        r#"{"type":"control.claim"}"#,
    );
    let mut response = String::new();
    claim.read_to_string(&mut response).expect("claim refusal");
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert_eq!(server.seen().len(), 4);
    assert_eq!(server.controller(ID), "");
}

#[test]
fn held_replay_captures_the_appended_suffix_before_live() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let (old, all) = journals();
    let n = old.len();
    let m = all.len();
    server.set_journal(ID, old);
    let held = server.hold_next_events(ID);
    let stream = request(
        address,
        "GET",
        &format!("/v1/sessions/{ID}/events?after={n}"),
        "",
    );
    wait(&server, held.entered).expect("held response entered");
    for line in &all[n..] {
        server.push(ID, line);
    }
    held.release.send(()).expect("release response");
    let mut reader = BufReader::new(stream);
    let mut replayed = Vec::new();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).expect("response line"), 0);
        // HTTP headers and chunk lengths are not journal records.
        if !line.starts_with('{') {
            continue;
        }
        let record: Value = serde_json::from_str(&line).expect("record");
        if record["type"] == "live" {
            break;
        }
        replayed.push(record["seq"].as_u64().expect("seq"));
    }
    assert_eq!(replayed, ((n as u64 + 1)..=m as u64).collect::<Vec<_>>());
    drop(reader);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!("owned fixture streams drained: {}", server.open_streams());
}

#[test]
fn held_responses_end_when_release_or_the_client_is_dropped() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    server.set_journal(ID, journals().0);
    for cancel_client in [false, true] {
        let held = server.hold_next_events(ID);
        let mut stream = request(
            address,
            "GET",
            &format!("/v1/sessions/{ID}/events?after=0"),
            "",
        );
        wait(&server, held.entered).expect("held response entered");
        assert_eq!(server.open_streams(), 1);
        if cancel_client {
            drop(stream);
            observed(&server, &mut activity, || server.open_streams() == 0);
            // peer cancellation must finish even while the release is owned.
            drop(held.release);
        } else {
            drop(held.release);
            let mut response = Vec::new();
            stream.read_to_end(&mut response).expect("handler ended");
            assert!(response.is_empty(), "held headers were never sent");
            observed(&server, &mut activity, || server.open_streams() == 0);
        }
    }
}

fn prepared(desk: &mut ev_desk::app::Desk) -> bool {
    desk.feed().is_some_and(|f| {
        f.view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty())
    })
}

fn painted_markers(rig: &mut Rig) -> Vec<&'static str> {
    let viewport = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .shown_viewport();
    let mut painted = Vec::new();
    for row in screen::shown(rig) {
        if MARKERS.iter().any(|marker| row.has(marker)) {
            assert!(
                row.rect.y >= viewport.y && row.rect.y + row.rect.h <= viewport.y + viewport.h,
                "marker row must fit completely inside the actual viewport: {row:?}, {viewport:?}"
            );
        }
        for text in row.texts {
            for marker in MARKERS {
                painted.extend(text.text.match_indices(marker).map(|_| marker));
            }
        }
    }
    painted
}

fn window(address: SocketAddr, n: u64) -> (Rig, Notifications) {
    let mut config = ClientConfig::new("ev-desk-cursor-test");
    config.local = Endpoint::Tcp(address.to_string());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![ev_live::SessionKey::new("alpha", ID)];
    setup.clock = Arc::new(|| 1_792_324_800_000);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    firehose.pause_live();
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    notifications.until(&mut rig, "old journal and catalogs prepared", |desk| {
        !desk.sidebar().is_empty()
            && desk.hub().projects().generation() == 1
            && !desk.hub().projects_asking()
            && desk
                .feed()
                .is_some_and(|f| f.snapshot().seq == n && f.snapshot().status == Status::Live)
            && prepared(desk)
    });
    rig.nudge();
    (rig, notifications)
}

#[test]
fn a_dropped_stream_resumes_after_the_exact_cursor_and_paints_each_row_once() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let (old, all) = journals();
    let suffix = old.len();
    let n = suffix as u64;
    let m = all.len() as u64;
    server.set_journal(ID, old);
    server.set_sessions(&[fake_server::session(
        ID,
        "Cursor proof",
        "idle",
        "2026-10-18T10:00:03Z",
    )]);
    let (mut rig, notifications) = window(address, n);
    assert_eq!(
        painted_markers(&mut rig),
        MARKERS[..2],
        "{}",
        screen::dump(&mut rig)
    );
    let slot = rig.desk().feed().expect("feed").slot().clone();
    let epoch = slot.load().reset_epoch;
    let path = format!("/v1/sessions/{ID}/events");
    let held = server.hold_next_events(ID);
    server.drop_streams();
    observed(&server, &mut activity, || {
        server.seen_where("GET", &path).len() >= 2
    });
    wait(&server, held.entered).expect("resumed response entered");
    let requests = server.seen_where("GET", &path);
    eprintln!(
        "cursor requests: {:?}",
        requests.iter().map(|r| &r.path).collect::<Vec<_>>()
    );
    assert_eq!(
        requests.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        [format!("{path}?after=0"), format!("{path}?after={n}")]
    );
    for line in &all[suffix..] {
        server.push(ID, line);
    }
    rig.nudge();
    assert_eq!(
        painted_markers(&mut rig),
        MARKERS[..2],
        "{}",
        screen::dump(&mut rig)
    );
    let before = slot.generation();
    held.release.send(()).expect("release resumed replay");
    wait(&server, async {
        loop {
            let generation = slot.generation();
            let snapshot = slot.load();
            if generation > before && snapshot.seq == m && snapshot.status == Status::Live {
                break;
            }
            slot.changed(generation).await;
        }
    });
    let published = slot.load().generation;
    notifications.until(
        &mut rig,
        "resumed publication consumed and prepared",
        |desk| {
            desk.feed()
                .is_some_and(|f| f.snapshot().generation >= published)
                && prepared(desk)
        },
    );
    assert_eq!(
        painted_markers(&mut rig),
        MARKERS,
        "{}",
        screen::dump(&mut rig)
    );
    assert_eq!(rig.desk().feed().expect("feed").snapshot().seq, m);
    eprintln!("painted once at seq{m}: {:?}", painted_markers(&mut rig));
    assert_eq!(
        slot.load().reset_epoch,
        epoch,
        "resume did not reset the journal"
    );
    assert_rests(&mut rig, "cursor-resumed rows painted");
    assert_eq!(server.open_streams(), 1);
    // dropping Desk invokes Hub's existing cancellation and runtime shutdown.
    drop(rig);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!("owned fixture streams drained: {}", server.open_streams());
}
