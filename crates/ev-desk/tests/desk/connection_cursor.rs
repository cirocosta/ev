//! the real client's reconnect cursor, from an owned loopback socket to painted rows.

use std::collections::HashSet;
use std::future::Future;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use crate::common::{Rig, calm, ink, rest::assert_rests, screen, wakes::Notifications};
use ev_client::Endpoint;
use ev_desk::{
    app::Setup,
    staged_feed::{ID, Journal},
};
use ev_live::{ClientConfig, ClientSource, Firehose, Params, SessionSnap, Slot, Status};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::fake_server;
use fake_server::{Attempt, FakeServer};

const BOUND: Duration = Duration::from_secs(20);
const MARKERS: [&str; 4] = [
    "cursor-old-request",
    "cursor-old-answer",
    "cursor-new-request",
    "cursor-new-answer",
];
const RESET_MARKERS: [&str; 6] = [
    MARKERS[0],
    MARKERS[1],
    MARKERS[2],
    MARKERS[3],
    "reset-replacement-request",
    "reset-replacement-answer",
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
    (old, admitted(&journal))
}

fn admitted(journal: &Journal) -> Vec<String> {
    let lines: Vec<String> = journal.text().lines().map(str::to_owned).collect();
    let mut state = ev_protocol::State::default();
    for (at, line) in lines.iter().enumerate() {
        let event: ev_protocol::Event = serde_json::from_str(line).expect("event");
        assert_eq!(event.seq, at as u64 + 1);
        state.apply(&event).expect("admitted journal");
    }
    lines
}

fn replacement() -> Vec<String> {
    let mut journal = Journal::new(json!({"id": ID, "title": "Replacement journal"}));
    journal.turn(
        9,
        (4, 5),
        RESET_MARKERS[4],
        RESET_MARKERS[5],
        json!({"status": "done"}),
    );
    admitted(&journal)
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

fn painted_markers(rig: &mut Rig, markers: &[&'static str]) -> Vec<&'static str> {
    let viewport = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .shown_viewport();
    let mut painted = Vec::new();
    for row in screen::shown(rig) {
        if markers.iter().any(|marker| row.has(marker)) {
            assert!(
                row.rect.y >= viewport.y && row.rect.y + row.rect.h <= viewport.y + viewport.h,
                "marker row must fit completely inside the actual viewport: {row:?}, {viewport:?}"
            );
        }
        for text in row.texts {
            for &marker in markers {
                painted.extend(text.text.match_indices(marker).map(|_| marker));
            }
        }
    }
    painted
}

fn published(
    server: &FakeServer,
    slot: &Slot<SessionSnap>,
    before: u64,
    check: impl Fn(&SessionSnap) -> bool,
) -> u64 {
    wait(server, async {
        loop {
            let generation = slot.generation();
            let snapshot = slot.load();
            if generation > before && check(&snapshot) {
                return snapshot.generation;
            }
            slot.changed(generation).await;
        }
    })
}

fn consumed(rig: &mut Rig, notifications: &Notifications, generation: u64) {
    notifications.until(rig, "publication consumed and prepared", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().generation >= generation)
            && prepared(desk)
    });
}

fn window(address: SocketAddr, n: u64) -> (Rig, Notifications) {
    window_when(address, n, |desk| {
        !desk.sidebar().is_empty()
            && desk
                .feed()
                .is_some_and(|f| f.snapshot().status == Status::Live)
    })
}

fn unready_window(address: SocketAddr) -> (Rig, Notifications) {
    let mut config = ClientConfig::new("ev-desk-cursor-test");
    config.local = Endpoint::Tcp(address.to_string());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.restored.sidebar_open = true;
    setup.open = vec![ev_live::SessionKey::new("alpha", ID)];
    setup.clock = Arc::new(|| 1_792_324_800_000);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    firehose.pause_live();
    let notifications = Notifications::new();
    let rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    (rig, notifications)
}

fn window_when(
    address: SocketAddr,
    n: u64,
    ready: impl Fn(&mut ev_desk::app::Desk) -> bool,
) -> (Rig, Notifications) {
    let (mut rig, notifications) = unready_window(address);
    notifications.until(&mut rig, "old journal and catalogs prepared", |desk| {
        desk.hub().projects().generation() == 1
            && !desk.hub().projects_asking()
            && desk.feed().is_some_and(|f| f.snapshot().seq == n)
            && ready(desk)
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
        painted_markers(&mut rig, &MARKERS),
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
        painted_markers(&mut rig, &MARKERS),
        MARKERS[..2],
        "{}",
        screen::dump(&mut rig)
    );
    let before = slot.generation();
    held.release.send(()).expect("release resumed replay");
    let published = published(&server, &slot, before, |s| {
        s.seq == m && s.status == Status::Live
    });
    consumed(&mut rig, &notifications, published);
    assert_eq!(
        painted_markers(&mut rig, &MARKERS),
        MARKERS,
        "{}",
        screen::dump(&mut rig)
    );
    assert_eq!(rig.desk().feed().expect("feed").snapshot().seq, m);
    eprintln!(
        "painted once at seq{m}: {:?}",
        painted_markers(&mut rig, &MARKERS)
    );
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

fn assert_reset_paint(rig: &mut Rig, expected: &[&str]) {
    assert_eq!(
        painted_markers(rig, &RESET_MARKERS),
        expected,
        "{}",
        screen::dump(rig)
    );
}

#[test]
fn a_refused_cursor_keeps_old_paint_until_the_gated_zero_replay_replaces_it() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let old = journals().1;
    let n = old.len() as u64;
    server.set_journal(ID, old);
    server.set_sessions(&[fake_server::session(
        ID,
        "Cursor proof",
        "idle",
        "2026-10-18T10:00:03Z",
    )]);
    let (mut rig, notifications) = window(address, n);
    assert_reset_paint(&mut rig, &MARKERS);
    let slot = rig.desk().feed().expect("feed").slot().clone();
    let epoch = slot.load().reset_epoch;
    let before = slot.generation();
    let path = format!("/v1/sessions/{ID}/events");
    // the refusal does not consume the gate for the successful response.
    server.script(ID, [Attempt::Cursor]);
    let held = server.hold_next_events(ID);
    server.drop_streams();
    observed(&server, &mut activity, || {
        server.seen_where("GET", &path).len() >= 3
    });
    wait(&server, held.entered).expect("zero-cursor response entered");
    let requests: Vec<_> = server
        .seen_where("GET", &path)
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(
        requests,
        [
            format!("{path}?after=0"),
            format!("{path}?after={n}"),
            format!("{path}?after=0")
        ]
    );
    eprintln!("refused-cursor requests: {requests:?}");
    let reset = published(&server, &slot, before, |s| {
        s.status == Status::Replaying && s.reset_epoch == epoch + 1 && s.seq == n
    });
    consumed(&mut rig, &notifications, reset);
    assert_reset_paint(&mut rig, &MARKERS);
    assert_rests(&mut rig, "old rows retained after the real cursor refusal");
    let replacement = replacement();
    let m = replacement.len() as u64;
    assert!(
        m < n,
        "replacement must prove a shorter journal replaces the old one"
    );
    // only the held after=0 socket exists now; the old socket cannot see this journal.
    assert_eq!(server.open_streams(), 1);
    server.set_journal(ID, replacement);
    rig.nudge();
    assert_reset_paint(&mut rig, &MARKERS);
    let before = slot.generation();
    held.release.send(()).expect("release replacement replay");
    let replay = published(&server, &slot, before, |s| {
        s.status == Status::Live && s.reset_epoch == epoch + 1 && s.seq == m
    });
    consumed(&mut rig, &notifications, replay);
    assert_reset_paint(&mut rig, &RESET_MARKERS[4..]);
    let snapshot = slot.load();
    assert_eq!(snapshot.events, m, "only replacement events were folded");
    assert_eq!(
        snapshot
            .rows
            .iter()
            .map(|r| r.id)
            .collect::<HashSet<_>>()
            .len(),
        snapshot.rows.len(),
        "replacement row identities are unique"
    );
    eprintln!(
        "replacement painted once at seq{m}, epoch{}: {:?}",
        snapshot.reset_epoch,
        painted_markers(&mut rig, &RESET_MARKERS)
    );
    assert_rests(&mut rig, "replacement replay painted");
    assert_eq!(server.open_streams(), 1);
    drop(rig);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!(
        "owned fixture streams drained after reset: {}",
        server.open_streams()
    );
}

fn draws(desk: &mut ev_desk::app::Desk) -> Vec<(ev_draw::image::ImageKey, f32, f32)> {
    desk.feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .flat_map(|row| {
            row.chunk.into_iter().flat_map(move |chunk| {
                chunk.images().iter().map(move |draw| {
                    (
                        draw.key,
                        row.rect.x + draw.rect.x + draw.rect.w / 2.0,
                        row.rect.y + draw.rect.y + draw.rect.h / 2.0,
                    )
                })
            })
        })
        .collect()
}

fn assert_live_image_opens(rig: &mut Rig, x: f32, y: f32) {
    rig.click(x, y);
    assert!(
        rig.desk().preview().is_some(),
        "same point opens while live"
    );
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    assert!(rig.desk().preview().is_none());
}

#[test]
fn a_cursor_reset_retires_ready_and_held_workspace_rasters_before_replay() {
    const READY: &str = "ready.png";
    const SHARED: &str = "shared.png";
    let server = FakeServer::start("alpha");
    let address = server.listen_loopback_read_only();
    let journal = |text| {
        let mut journal = Journal::new(json!({"id": ID, "cwd": "/w"}));
        journal.turn(1, (0, 1), "image-request", text, json!({"status": "done"}));
        admitted(&journal)
    };
    let old = journal("old-image-answer\n\n![Ready](ready.png)\n\n![Held](shared.png)");
    let n = old.len() as u64;
    server.set_journal(ID, old);
    server.set_sessions(&[fake_server::session(
        ID,
        "Raster reset",
        "idle",
        "2026-10-18T10:00:03Z",
    )]);
    server.set_image(ID, READY, Some("/w"), &crate::common::png(60, 30));
    server.set_image(ID, SHARED, Some("/w"), &crate::common::png(80, 50));
    let mut held = server.hold_next_image(ID, SHARED);
    let (mut rig, notifications) = window(address, n);
    rig.settle("old image read entered its gate", |_| {
        held.entered.try_recv().is_ok()
    });
    notifications.until(&mut rig, "ready raster painted beside held image", |desk| {
        prepared(desk) && draws(desk).len() == 1
    });
    let (key, x, y) = draws(rig.desk())[0];
    assert_eq!(rig.images.resolve(key).unwrap().size(), (60, 30));
    assert_live_image_opens(&mut rig, x, y);

    let slot = rig.desk().feed().unwrap().slot().clone();
    let epoch = slot.load().reset_epoch;
    let before = slot.generation();
    server.script(ID, [Attempt::Cursor]);
    let replay = server.hold_next_events(ID);
    server.drop_streams();
    wait(&server, replay.entered).expect("replacement replay entered");
    let reset = published(&server, &slot, before, |s| {
        s.status == Status::Replaying && s.reset_epoch == epoch + 1 && s.seq == n
    });
    consumed(&mut rig, &notifications, reset);
    assert_eq!(
        painted_markers(&mut rig, &["old-image-answer"]),
        ["old-image-answer"]
    );
    assert!(
        draws(rig.desk()).is_empty(),
        "ready raster retired even though old text remains"
    );
    assert!(!rig.images.contains(key));
    rig.click(x, y);
    assert!(
        rig.desk().preview().is_none(),
        "old raster cannot open during reset"
    );

    let path = format!("/v1/sessions/{ID}/document/image");
    assert_eq!(server.seen_where("GET", &path).len(), 2);
    let replacement = journal("new-image-answer\n\n![Replacement](shared.png)");
    server.set_journal(ID, replacement);
    server.set_image(ID, SHARED, Some("/w"), &crate::common::png(100, 40));
    // the held response captured the old bytes before the fixture was updated.
    held.release
        .send(())
        .expect("release old image during reset");
    let mut fresh = server.hold_next_image(ID, SHARED);
    replay.release.send(()).expect("release replacement replay");
    let generation = published(&server, &slot, reset, |s| {
        s.status == Status::Live && s.reset_epoch == epoch + 1
    });
    consumed(&mut rig, &notifications, generation);
    rig.settle("replacement image read entered its gate", |_| {
        fresh.entered.try_recv().is_ok()
    });
    assert!(
        draws(rig.desk()).is_empty(),
        "old completion cannot satisfy the replacement row"
    );
    fresh.release.send(()).expect("release replacement image");
    notifications.until(&mut rig, "replacement raster painted", |desk| {
        prepared(desk) && !draws(desk).is_empty()
    });
    let markers = ["old-image-answer", "new-image-answer"];
    assert_eq!(painted_markers(&mut rig, &markers), [markers[1]]);
    let replacement_draws = draws(rig.desk());
    assert_eq!(replacement_draws.len(), 1);
    assert_eq!(
        rig.images.resolve(replacement_draws[0].0).unwrap().size(),
        (100, 40)
    );
    assert_eq!(server.seen_where("GET", &path).len(), 3);
    assert!(
        server
            .seen_where("GET", &format!("/v1/sessions/{ID}/image"))
            .is_empty()
    );
}

#[test]
fn an_undecodable_message_paints_its_error_and_later_rows_without_reconnecting() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let mut lines = journals().1;
    let n = lines.len() as u64;
    // the original journal was admitted; corrupt only an optional answer,
    // keeping the turn structure and the contiguous sequence intact.
    let mut message: Value = serde_json::from_str(&lines[4]).expect("original message");
    assert_eq!(message["seq"], 5);
    assert_eq!(message["type"], "message");
    assert_eq!(message["message"]["role"], "assistant");
    assert_eq!(message["message"]["text"], MARKERS[1]);
    message["message"]["text"] = json!(7);
    lines[4] = message.to_string();
    assert!(serde_json::from_str::<ev_protocol::Event>(&lines[4]).is_err());
    eprintln!("synthetic unreadable event: {}", lines[4]);
    server.set_journal(ID, lines);
    server.set_sessions(&[fake_server::session(
        ID,
        "Cursor proof",
        "idle",
        "2026-10-18T10:00:03Z",
    )]);
    let (mut rig, _notifications) = window(address, n);
    assert_eq!(
        painted_markers(&mut rig, &MARKERS),
        [MARKERS[0], MARKERS[2], MARKERS[3]],
        "{}",
        screen::dump(&mut rig)
    );
    let shown = screen::shown(&mut rig);
    let notes: Vec<_> = shown
        .iter()
        .filter(|row| row.has("Could not read event "))
        .collect();
    assert_eq!(notes.len(), 1, "{}", screen::dump(&mut rig));
    let note = notes[0];
    let body = note
        .text("Could not read event 5:")
        .expect("correct sequence");
    assert!(body.text.contains("integer `7`"), "{}", body.text);
    assert!(body.text.contains("expected a string"), "{}", body.text);
    for text in &note.texts {
        assert_eq!(text.ink, Some(ev_desk::theme::slots::FAILED), "{text:?}");
    }
    let snapshot = rig.desk().feed().expect("feed").snapshot().clone();
    assert_eq!(
        (snapshot.seq, &snapshot.status, snapshot.reset_epoch),
        (n, &Status::Live, 0)
    );
    assert_eq!(
        snapshot
            .rows
            .iter()
            .map(|r| r.id)
            .collect::<HashSet<_>>()
            .len(),
        snapshot.rows.len(),
        "row identities are unique"
    );
    assert_eq!(
        snapshot
            .rows
            .iter()
            .filter(|r| matches!(&*r.body,
        ev_live::RowBody::Note(note) if note.kind == ev_live::row::NoteKind::Error))
            .count(),
        1
    );
    let viewport = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .shown_viewport();
    assert!(
        note.rect.x >= viewport.x
            && note.rect.y >= viewport.y
            && note.rect.x + note.rect.w <= viewport.x + viewport.w
            && note.rect.y + note.rect.h <= viewport.y + viewport.h,
        "the entire error note must fit: {note:?}, {viewport:?}"
    );
    assert_rests(&mut rig, "unreadable note and later rows painted");
    let path = format!("/v1/sessions/{ID}/events");
    let requests: Vec<_> = server
        .seen_where("GET", &path)
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(requests, [format!("{path}?after=0")]);
    eprintln!(
        "unreadable paint at seq{n}, no resume: {requests:?}; {}",
        note.line()
    );
    assert_eq!(server.open_streams(), 1);
    drop(rig);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!(
        "owned fixture streams drained after unreadable event: {}",
        server.open_streams()
    );
}

fn next_record(reader: &mut BufReader<TcpStream>) -> Value {
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).expect("response line"), 0);
        if line.starts_with('{') {
            return serde_json::from_str(&line).expect("record");
        }
    }
}

#[test]
fn a_live_gate_flushes_durable_records_and_cancels_or_releases_without_leaks() {
    enum End {
        DropRelease,
        PeerClose,
        Kill,
        Live,
    }
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let lines = journals().0;
    let n = lines.len() as u64;
    server.set_journal(ID, lines);
    for end in [End::DropRelease, End::PeerClose, End::Kill, End::Live] {
        let held = server.hold_next_live(ID);
        let mut reader = BufReader::new(request(
            address,
            "GET",
            &format!("/v1/sessions/{ID}/events?after=0"),
            "",
        ));
        wait(&server, held.entered).expect("replay flushed before live gate entered");
        assert_eq!(server.open_streams(), 1);
        for seq in 1..=n {
            assert_eq!(next_record(&mut reader)["seq"], seq);
        }
        match end {
            End::PeerClose => {
                drop(reader);
                observed(&server, &mut activity, || server.open_streams() == 0);
                drop(held.release);
            }
            End::DropRelease => {
                drop(held.release);
                let mut tail = String::new();
                reader.read_to_string(&mut tail).expect("handler ended");
                assert!(
                    tail.trim().is_empty(),
                    "no live frame after dropped release: {tail}"
                );
                observed(&server, &mut activity, || server.open_streams() == 0);
            }
            End::Kill => {
                server.drop_streams();
                let mut tail = String::new();
                reader.read_to_string(&mut tail).expect("handler ended");
                assert!(tail.trim().is_empty(), "no live frame after kill: {tail}");
                observed(&server, &mut activity, || server.open_streams() == 0);
                drop(held.release);
            }
            End::Live => {
                held.release.send(()).expect("release live frame");
                assert_eq!(next_record(&mut reader)["type"], "live");
                drop(reader);
                observed(&server, &mut activity, || server.open_streams() == 0);
            }
        }
    }
}

fn assert_chrome_painted(rig: &Rig, label: &str) {
    let geometry = rig.script.handler().geometry();
    let node = (0..geometry.len())
        .filter_map(|at| geometry.node(at))
        .find(|n| n.label() == label && n.rect().x >= 272.0 && n.rect().y >= 40.0)
        .unwrap_or_else(|| panic!("missing chrome label: {label}"));
    assert!(
        !ink::glyphs_in(rig, node.rect()).is_empty(),
        "missing ink for {label}"
    );
}

fn closed_journal() -> Vec<String> {
    let mut journal = Journal::new(json!({"id": ID, "title": "Interrupted closed replay"}));
    journal.turn(1, (0, 1), MARKERS[0], MARKERS[1], json!({"status": "done"}));
    journal.turn(2, (2, 3), MARKERS[2], MARKERS[3], json!({"status": "done"}));
    journal.bare(4, "close");
    admitted(&journal)
}

fn assert_closed_rows(rig: &mut Rig, rows: &[(ev_live::RowId, u32)]) {
    assert!(
        prepared(rig.desk()),
        "closed history has no pending prepares"
    );
    let snapshot = rig.desk().feed().expect("feed").snapshot();
    assert!(
        snapshot.closed,
        "transport recovery must not reopen the session"
    );
    assert_eq!(
        snapshot
            .rows
            .iter()
            .map(|r| (r.id, r.rev))
            .collect::<Vec<_>>(),
        rows
    );
    assert_eq!(
        painted_markers(rig, &MARKERS),
        MARKERS,
        "{}",
        screen::dump(rig)
    );
}

fn open_turns(rig: &mut Rig) {
    let heads = screen::rows_where(rig, |b| matches!(b, ev_live::RowBody::Turn(_)));
    for (at, _) in heads {
        if rig.desk().feed().expect("feed").fold_open(at) == Some(false) {
            assert!(rig.desk().toggle_fold(at).is_some_and(|(_, open)| open));
            rig.nudge();
        }
        assert_eq!(rig.desk().feed().expect("feed").fold_open(at), Some(true));
    }
}

#[test]
fn loss_before_a_closed_replays_live_frame_is_painted_and_recovery_keeps_it_closed() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let lines = closed_journal();
    let n = lines.len() as u64;
    server.set_journal(ID, lines);
    server.set_sessions(&[fake_server::session(
        ID,
        "Interrupted closed replay",
        "closed",
        "2026-10-18T10:00:04Z",
    )]);
    // this is an interrupted closed replay, before Live; a completed
    // closed follow normally ends and does not poll the closed session.
    let before_live = server.hold_next_live(ID);
    let (mut rig, notifications) = window_when(address, n, |desk| {
        // closed directory rows are intentionally hidden from the sidebar.
        !desk.hub().directory().load().rows.is_empty()
            && desk
                .feed()
                .is_some_and(|f| f.snapshot().closed && f.snapshot().status == Status::Replaying)
    });
    wait(&server, before_live.entered).expect("durable close flushed before live");
    open_turns(&mut rig);
    let slot = rig.desk().feed().expect("feed").slot().clone();
    let rows: Vec<_> = slot.load().rows.iter().map(|r| (r.id, r.rev)).collect();
    assert_closed_rows(&mut rig, &rows);
    assert_chrome_painted(&rig, ev_desk::chrome::composer::CLOSED);
    let before = slot.generation();
    let recovery = server.hold_next_events(ID);
    server.drop_streams();
    let lost = published(&server, &slot, before, |s| {
        matches!(s.status, Status::Lost(_))
    });
    consumed(&mut rig, &notifications, lost);
    let why = match &slot.load().status {
        Status::Lost(why) => Arc::clone(why),
        other => panic!("expected the consumed transport loss: {other:?}"),
    };
    rig.desk().show_details();
    rig.nudge();
    assert_chrome_painted(&rig, "Reconnecting");
    assert_chrome_painted(&rig, &why);
    rig.desk().toggle_details();
    rig.nudge();
    assert_chrome_painted(&rig, ev_desk::chrome::composer::CLOSED);
    assert_closed_rows(&mut rig, &rows);
    assert_rests(&mut rig, "closed rows and actual transport loss consumed");
    wait(&server, recovery.entered).expect("held recovery after durable close");
    drop(before_live.release);
    let path = format!("/v1/sessions/{ID}/events");
    let requests: Vec<_> = server
        .seen_where("GET", &path)
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(
        requests,
        [format!("{path}?after=0"), format!("{path}?after={n}")]
    );
    let before = slot.generation();
    recovery.release.send(()).expect("release recovery Live");
    let live = published(&server, &slot, before, |s| {
        s.status == Status::Live && s.seq == n
    });
    consumed(&mut rig, &notifications, live);
    assert_eq!(slot.load().reset_epoch, 0);
    assert_closed_rows(&mut rig, &rows);
    assert_chrome_painted(&rig, ev_desk::chrome::composer::CLOSED);
    rig.desk().show_details();
    rig.nudge();
    assert_chrome_painted(&rig, "Archived");
    rig.desk().toggle_details();
    rig.nudge();
    assert_rests(&mut rig, "interrupted closed replay recovered");
    eprintln!(
        "interrupted close before Live: {requests:?}; painted loss={why}; recovered Live seq{n}, closed=true, epoch0"
    );
    // this resumed response did not replay close, so it may stay open.
    assert_eq!(server.open_streams(), 1);
    drop(rig);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!(
        "owned fixture streams drained after closed recovery: {}",
        server.open_streams()
    );
}

fn empty_ready(desk: &mut ev_desk::app::Desk) -> bool {
    !desk.sidebar().is_empty()
        && desk.hub().projects().generation() == 1
        && !desk.hub().projects_asking()
        && desk.feed().is_some_and(|f| {
            f.snapshot().seq == 0
                && f.snapshot().rows.is_empty()
                && f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        })
}

fn assert_ordinary_composer(rig: &mut Rig, draft: &str) {
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.snapshot().closed);
    assert_eq!(feed.composer.field.text(), draft);
    assert_chrome_painted(rig, "Send a message, or / for commands");
    assert!(rig.center_of(ev_desk::chrome::composer::CLOSED).is_none());
}

#[test]
fn a_session_available_on_the_retry_paints_without_a_missing_state() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    let lines = journals().1;
    let n = lines.len() as u64;
    server.set_journal(ID, lines);
    server.set_sessions(&[fake_server::session(
        ID,
        "Pending session",
        "idle",
        "2026-10-18T10:00:00Z",
    )]);
    // availability is an actual 404 followed by 200, not journal creation.
    server.script(ID, [Attempt::NotFound]);
    let response = server.hold_next_events(ID);
    let (mut rig, notifications) = unready_window(address);
    wait(&server, response.entered)
        .expect("first miss consumed, successful retry held before headers");
    notifications.until(&mut rig, "empty connecting view and catalogs", empty_ready);
    rig.nudge();
    let slot = rig.desk().feed().expect("feed").slot().clone();
    assert_eq!(slot.load().status, Status::Connecting);
    assert_eq!(
        rig.desk().feed().expect("feed").snapshot().status,
        Status::Connecting
    );
    let path = format!("/v1/sessions/{ID}/events");
    let requests: Vec<_> = server
        .seen_where("GET", &path)
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(
        requests,
        [format!("{path}?after=0"), format!("{path}?after=0")]
    );
    rig.desk().show_details();
    rig.nudge();
    assert_chrome_painted(&rig, "Connecting");
    assert!(rig.center_of("Closed").is_none());
    rig.desk().toggle_details();
    rig.nudge();
    rig.cmd('l', ev_host::code::L);
    rig.type_text("grace draft");
    assert_ordinary_composer(&mut rig, "grace draft");
    let before = slot.generation();
    response
        .release
        .send(())
        .expect("release available session");
    let live = published(&server, &slot, before, |s| {
        s.status == Status::Live && s.seq == n
    });
    consumed(&mut rig, &notifications, live);
    assert_eq!(slot.load().reset_epoch, 0);
    assert_eq!(
        painted_markers(&mut rig, &MARKERS),
        MARKERS,
        "{}",
        screen::dump(&mut rig)
    );
    assert_ordinary_composer(&mut rig, "grace draft");
    assert_rests(&mut rig, "session available during grace");
    eprintln!(
        "availability 404 -> held200 stayed Connecting; {requests:?}; Live seq{n}/epoch0, draft retained"
    );
    assert_eq!(server.open_streams(), 1);
    drop(rig);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!(
        "owned fixture streams drained after availability: {}",
        server.open_streams()
    );
}

#[test]
fn a_persistently_unknown_session_reaches_missing_via_the_normal_grace() {
    let server = FakeServer::start("alpha");
    let mut activity = server.observe_activity();
    let address = server.listen_loopback_read_only();
    // the catalog can name a pending session whose event journal does not exist.
    server.set_sessions(&[fake_server::session(
        ID,
        "Pending session",
        "idle",
        "2026-10-18T10:00:00Z",
    )]);
    let (mut rig, notifications) = unready_window(address);
    notifications.until(&mut rig, "empty view and catalogs", empty_ready);
    rig.nudge();
    rig.cmd('l', ev_host::code::L);
    rig.type_text("unknown session draft");
    assert_ordinary_composer(&mut rig, "unknown session draft");
    let slot = rig.desk().feed().expect("feed").slot().clone();
    let path = format!("/v1/sessions/{ID}/events");
    observed(&server, &mut activity, || {
        server.seen_where("GET", &path).len() > 1
    });
    // request count proves retry, not an unexpired grace period. Missing
    // may already be current if the test thread was delayed.
    let missing = server.block_on(async {
        tokio::time::timeout(Duration::from_secs(90), async {
            loop {
                let (snapshot, generation) = slot.load_with_generation();
                if let Status::MissingReason(why) = &snapshot.status {
                    assert_eq!(&**why, "no such session (404)");
                    return snapshot.generation;
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("normal missing grace publication")
    });
    notifications.until(&mut rig, "actual Missing publication consumed", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().generation >= missing)
            && empty_ready(desk)
    });
    let snapshot = rig.desk().feed().expect("feed").snapshot();
    assert!(
        matches!(&snapshot.status, Status::MissingReason(why) if &**why == "no such session (404)")
    );
    assert_eq!(
        (snapshot.seq, snapshot.reset_epoch, snapshot.closed),
        (0, 0, false)
    );
    rig.desk().show_details();
    rig.nudge();
    assert!(rig.center_of("Closed").is_none());
    assert_chrome_painted(&rig, "Stopped");
    assert_chrome_painted(&rig, "no such session (404)");
    rig.desk().toggle_details();
    rig.nudge();
    assert_ordinary_composer(&mut rig, "unknown session draft");
    let requests = server.seen_where("GET", &path);
    assert!(requests.len() > 1);
    assert!(requests.iter().all(|r| r.path == format!("{path}?after=0")));
    assert_rests(&mut rig, "normal grace reached Missing");
    eprintln!(
        "normal404 grace -> MissingReason, seq0/epoch0/closed=false after {} requests; Stopped + original reason declarations/ink, ordinary draft retained",
        requests.len()
    );
    drop(rig);
    observed(&server, &mut activity, || server.open_streams() == 0);
    eprintln!(
        "owned fixture streams drained after persistent absence: {}",
        server.open_streams()
    );
}
