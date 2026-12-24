//! The terminal data plane against a fake server that speaks the wire
//! protocol (HTTP routes and the attach WebSocket) through the real
//! `ev-client` terminal API: what the viewer asks of a server, in what
//! order, and what it shows of what the server sends.

use crate::fake_terminal;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_client::{Client, Endpoint};
use ev_live::terminal::synthetic::default_colors;
use ev_live::terminal::{KeyName, Mods, Size, Status, TerminalHandle, TerminalOptions};
use ev_live::{
    BoxFuture, ClientTerminals, Config, DirectoryUpdate, Hub, SessionKey, Source, TerminalSnap,
    Wakes,
};
use ev_protocol::terminal::{self as wire, Command, Frame, Input};
use fake_terminal::{FakeTerminals, Fault};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(20);
const INTERVAL: Duration = Duration::from_millis(8);
const ID: &str = "00112233445566778899aabbccddeeff";

struct NoSessions;

impl Source for NoSessions {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            cancel.cancelled().await;
            drop(out);
        })
    }
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < WAIT, "timed out after {WAIT:?}: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct Rig {
    server: FakeTerminals,
    hub: Hub,
    session: SessionKey,
    base_tasks: usize,
}

fn rig() -> Rig {
    let server = FakeTerminals::start();
    let hub = Hub::new(
        Arc::new(NoSessions),
        Wakes::new(|| {}),
        Config {
            workers: 2,
            publish_interval: INTERVAL,
            ..Config::default()
        },
    );
    let client = Client::new(Endpoint::Socket(server.path().into()), "test-client");
    hub.set_terminal_source(Arc::new(ClientTerminals::fixed(client)));
    let base_tasks = hub.tasks();
    Rig {
        server,
        hub,
        session: SessionKey::new("mac", "s1"),
        base_tasks,
    }
}

impl Rig {
    fn open(&self) -> TerminalHandle {
        let handle = self
            .hub
            .open_terminal(&self.session, TerminalOptions::default());
        handle.slot().watch(true);
        handle
    }

    /// Opens a terminal and lets the server answer its first state.
    fn live(&self) -> TerminalHandle {
        let handle = self.open();
        let id = handle.id().to_string();
        wait_for("the attachment", || self.server.attached(&id) == 1);
        self.server
            .send(&id, &Frame::State(baseline(1, 1, &["$ "])));
        wait_for("live", || handle.slot().load().status.is_live());
        handle
    }

    fn settled(&self) {
        wait_for("the terminal's task to end", || {
            self.hub.tasks() == self.base_tasks
        });
    }
}

fn row(id: u64, version: u64, text: &str) -> wire::Row {
    wire::Row {
        id,
        version,
        width: 40,
        copy_width: u16::try_from(text.len()).unwrap(),
        continues: false,
        spacer: false,
        runs: if text.is_empty() {
            Vec::new()
        } else {
            vec![wire::Run {
                x: 0,
                width: u16::try_from(text.len()).unwrap(),
                text: text.into(),
                glyphs: Vec::new(),
                fg: 0,
                bg: 1,
                flags: 0,
            }]
        },
    }
}

/// A baseline of a 40 x `lines.len()` screen whose rows are `lines`.
fn baseline(attachment: u64, revision: u64, lines: &[&str]) -> wire::State {
    wire::State {
        attachment,
        epoch: 1,
        revision,
        base: 0,
        size: wire::Size {
            cols: 40,
            rows: u16::try_from(lines.len()).unwrap(),
            cell_width: 0,
            cell_height: 0,
        },
        history_drop: 0,
        history_add: Vec::new(),
        live: (1..=lines.len() as u64).collect(),
        rows: lines
            .iter()
            .enumerate()
            .map(|(i, t)| row(i as u64 + 1, 1, t))
            .collect(),
        cursor: wire::Cursor {
            row: 0,
            col: 2,
            shape: 1,
        },
        title: String::new(),
        reverse: false,
        colors: default_colors(true),
    }
}

fn screen(snap: &TerminalSnap) -> String {
    snap.lines()
        .map(|l| l.text.trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The commands that carry input (the client's `Seen` reports have no
/// sequence).
fn inputs(server: &FakeTerminals, id: &str) -> Vec<Command> {
    server
        .commands(id)
        .into_iter()
        .filter(|c| c.sequence != 0)
        .collect()
}

#[test]
fn a_terminal_is_started_for_the_session_attached_and_fed_keys_in_order() {
    let rig = rig();
    let handle = rig.open();
    let id = handle.id().to_string();
    assert_eq!(handle.slot().load().status, Status::Connecting);
    wait_for("the attachment", || rig.server.attached(&id) == 1);
    // the viewer asked the server of the session, with the viewer's size
    // and appearance, before it attached
    let seen = rig.server.seen();
    assert_eq!(seen[0].method, "POST");
    assert!(
        seen[0].path.ends_with("?appearance=dark"),
        "{}",
        seen[0].path
    );
    assert_eq!(seen[0].body["id"], id.as_str());
    assert_eq!(seen[0].body["session"], "s1");
    assert_eq!(seen[0].body["size"]["cols"], 80);
    assert_eq!(seen[0].body["size"]["rows"], 24);
    assert_eq!(seen[1].method, "ATTACH");
    assert_eq!(&*handle.slot().load().detail, "mac · /work/s1");

    // input before the first state has nowhere to go
    handle.key(KeyName::typed("x", "x"), Mods::NONE).unwrap();
    wait_for("the refusal", || {
        handle.slot().load().input_error.as_deref() == Some(ev_live::terminal::NOT_READY)
    });
    assert_eq!(inputs(&rig.server, &id).len(), 0);

    rig.server.send(
        &id,
        &Frame::State(baseline(7, 1, &["$ ls", "src", "Cargo.toml"])),
    );
    wait_for("live", || handle.slot().load().status.is_live());
    assert_eq!(screen(&handle.slot().load()), "$ ls\nsrc\nCargo.toml");
    assert_eq!(handle.slot().load().cursor.unwrap().col, 2);
    assert_eq!(
        handle
            .slot()
            .load()
            .colors
            .as_ref()
            .unwrap()
            .resolve(wire::INDEX + 1),
        0x00cc_6666
    );

    handle
        .key(KeyName::typed("c", "C"), Mods::SHIFT | Mods::CONTROL)
        .unwrap();
    handle.text("日本").unwrap();
    handle.paste("a\nb").unwrap();
    handle.key(KeyName::named("enter"), Mods::NONE).unwrap();
    handle.key(KeyName::named("up"), Mods::ALT).unwrap();
    wait_for("every input", || inputs(&rig.server, &id).len() == 5);
    let got = inputs(&rig.server, &id);
    // one attachment, the sequence counting up from one
    assert!(got.iter().all(|c| c.attachment == 7), "{got:?}");
    assert_eq!(
        got.iter().map(|c| c.sequence).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    let inputs: Vec<_> = got.into_iter().map(|c| c.input).collect();
    assert_eq!(
        inputs[0],
        Input::Key(wire::Key {
            name: "c".into(),
            text: "C".into(),
            modifiers: 5
        })
    );
    assert_eq!(inputs[1], Input::Text("日本".into()));
    assert_eq!(inputs[2], Input::Paste("a\nb".into()));
    assert_eq!(
        inputs[3],
        Input::Key(wire::Key {
            name: "enter".into(),
            text: String::new(),
            modifiers: 0
        })
    );
    assert_eq!(
        inputs[4],
        Input::Key(wire::Key {
            name: "up".into(),
            text: String::new(),
            modifiers: 2
        })
    );
}

#[test]
fn a_shell_that_exits_with_a_status_closes_the_tab_and_the_record_is_released() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    rig.server.send(&id, &Frame::Exit { code: Some(0) });
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    wait_for("the release", || !rig.server.exists(&id));
    assert_eq!(rig.server.seen_where("DELETE").len(), 1);
    rig.settled();
}

#[test]
fn a_shell_that_dies_on_a_signal_keeps_its_screen_and_nothing_is_deleted() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    rig.server.send(&id, &Frame::Exit { code: None });
    wait_for("exited", || handle.slot().load().status == Status::Exited);
    assert_eq!(screen(&handle.slot().load()), "$");
    assert!(rig.server.exists(&id));
    assert!(rig.server.seen_where("DELETE").is_empty());
}

#[test]
fn a_restore_looks_and_attaches_and_never_creates() {
    let rig = rig();
    rig.server.add(ID, "s1", "/Users/you/project");
    let handle = rig
        .hub
        .attach_terminal(&rig.session, ID, TerminalOptions::default());
    handle.slot().watch(true);
    wait_for("the attachment", || rig.server.attached(ID) == 1);
    rig.server
        .send(ID, &Frame::State(baseline(3, 1, &["restored"])));
    wait_for("live", || handle.slot().load().status.is_live());
    let snap = handle.slot().load();
    assert_eq!(&*snap.detail, "mac · /Users/you/project");
    assert_eq!(&*snap.title, "terminal \u{2014} project");
    let methods: Vec<_> = rig.server.seen().into_iter().map(|s| s.method).collect();
    assert_eq!(methods, ["GET", "ATTACH"], "no POST: nothing was started");
}

#[test]
fn a_restore_of_a_terminal_the_server_lost_reports_it_and_creates_nothing() {
    let rig = rig();
    let handle = rig
        .hub
        .attach_terminal(&rig.session, ID, TerminalOptions::default());
    handle.slot().watch(true);
    wait_for("lost", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    assert_eq!(
        handle.slot().load().status,
        Status::Lost(
            "terminal no longer exists; the server may have restarted; no replacement was created"
                .into()
        )
    );
    assert!(rig.server.seen_where("POST").is_empty());
    assert_eq!(&*handle.slot().load().id, ID);
}

#[test]
fn closing_deletes_the_terminal_and_one_transient_failure_is_retried() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    rig.server
        .fault("DELETE", [Fault::Refuse(503, "unavailable", "try again")]);
    handle.close().unwrap();
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    wait_for("deleted", || !rig.server.exists(&id));
    assert_eq!(rig.server.seen_where("DELETE").len(), 2, "one retry");
    rig.settled();
    assert_eq!(rig.server.open_sockets(), 0);
}

#[test]
fn a_close_that_fails_twice_is_uncertain_and_closing_again_retries_the_same_terminal() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    rig.server.fault(
        "DELETE",
        [
            Fault::Drop,
            Fault::Refuse(503, "unavailable", "server busy"),
        ],
    );
    handle.close().unwrap();
    wait_for("uncertain", || {
        matches!(handle.slot().load().status, Status::CloseUncertain(_))
    });
    assert_eq!(
        handle.slot().load().status,
        Status::CloseUncertain("server busy".into())
    );
    assert_eq!(rig.server.seen_where("DELETE").len(), 2);
    assert!(rig.server.exists(&id), "the terminal and its id stay");
    assert_eq!(&*handle.slot().load().id, id.as_str());
    // still attached: the restored tab follows the screen
    rig.server.send(
        &id,
        &Frame::State({
            let mut s = baseline(1, 2, &["$ after"]);
            s.base = 1;
            s.colors = Vec::new();
            s.rows = vec![row(1, 2, "$ after")];
            s
        }),
    );
    wait_for("the new screen", || {
        screen(&handle.slot().load()) == "$ after"
    });
    handle.close().unwrap();
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    wait_for("deleted", || !rig.server.exists(&id));
    assert_eq!(rig.server.seen_where("DELETE").len(), 3);
    rig.settled();
}

#[test]
fn a_cut_connection_is_lost_and_reconnecting_attaches_the_same_terminal() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    rig.server.drop_attachments(&id);
    wait_for("lost", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    assert_eq!(screen(&handle.slot().load()), "$", "the screen stays");
    handle.reconnect().unwrap();
    wait_for("the second attachment", || {
        rig.server.attachments_total(&id) == 2
    });
    rig.server
        .send(&id, &Frame::State(baseline(9, 5, &["$ again"])));
    wait_for("live again", || handle.slot().load().status.is_live());
    assert_eq!(screen(&handle.slot().load()), "$ again");
    let posts = rig.server.seen_where("POST").len();
    assert_eq!(posts, 1, "reconnecting never creates a terminal");
}

#[test]
fn a_disconnect_after_an_uncertain_close_can_reconnect() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    rig.server.fault(
        "DELETE",
        [
            Fault::Drop,
            Fault::Refuse(503, "unavailable", "server busy"),
        ],
    );
    handle.close().unwrap();
    wait_for("uncertain close", || {
        matches!(handle.slot().load().status, Status::CloseUncertain(_))
    });

    rig.server.drop_attachments(&id);
    wait_for("lost after the uncertain close", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    handle.reconnect().unwrap();
    wait_for("the second attachment", || {
        rig.server.attachments_total(&id) == 2
    });
    rig.server
        .send(&id, &Frame::State(baseline(9, 5, &["$ again"])));
    wait_for("live again", || handle.slot().load().status.is_live());
    handle.key(KeyName::typed("x", "x"), Mods::NONE).unwrap();
    wait_for("input reaches the reattached terminal", || {
        inputs(&rig.server, &id)
            .iter()
            .any(|c| matches!(&c.input, Input::Key(key) if key.text == "x"))
    });
    assert_eq!(rig.server.seen_where("POST").len(), 1);
    assert_eq!(rig.server.seen_where("DELETE").len(), 2);
}

#[test]
fn a_resize_is_told_once_with_the_cell_size() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    let size = Size {
        cols: 120,
        rows: 40,
        cell_width: 16,
        cell_height: 34,
    };
    for _ in 0..20 {
        handle.resize(size).unwrap();
    }
    wait_for("the resize", || {
        inputs(&rig.server, &id)
            .iter()
            .any(|c| matches!(c.input, Input::Resize(s) if s.cols == 120))
    });
    std::thread::sleep(Duration::from_millis(50));
    let resizes: Vec<_> = inputs(&rig.server, &id)
        .into_iter()
        .filter_map(|c| match c.input {
            Input::Resize(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(
        resizes.last().copied(),
        Some(wire::Size {
            cols: 120,
            rows: 40,
            cell_width: 16,
            cell_height: 34
        })
    );
    assert_eq!(resizes.len(), 1, "the starting size is not told again");
}

#[test]
fn a_delta_that_does_not_fit_asks_for_a_baseline_and_keeps_the_screen() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    let mut bad = baseline(1, 9, &["wrong"]);
    bad.base = 5;
    bad.colors = Vec::new();
    rig.server.send(&id, &Frame::State(bad));
    wait_for("the resync", || {
        inputs(&rig.server, &id)
            .iter()
            .any(|c| matches!(c.input, Input::Resync))
    });
    assert_eq!(
        screen(&handle.slot().load()),
        "$",
        "the replica kept what it had"
    );
    rig.server
        .send(&id, &Frame::State(baseline(1, 10, &["fixed"])));
    wait_for("the baseline", || screen(&handle.slot().load()) == "fixed");
}

#[test]
fn a_burst_of_states_publishes_at_most_once_per_refresh_and_shares_old_lines() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    let slot = handle.slot().clone();
    let send_delta = |step: u64| {
        let revision = step + 2;
        let first = 100 + step * 1000;
        let mut state = baseline(1, revision, &["$"]);
        state.base = revision - 1;
        state.colors.clear();
        state.history_drop = if step >= 5 { 1000 } else { 0 };
        state.history_add = (first..first + 1000).collect();
        state.rows = (0..1000)
            .map(|n| row(first + n, 1, &format!("line {}", step * 1000 + n)))
            .collect();
        state.rows.push(row(1, revision, &format!("$ step {step}")));
        rig.server.send(&id, &Frame::State(state));
    };
    let observe_step = |step| {
        let expected = format!("$ step {step}");
        let mut observed = None;
        wait_for("the requested screen row", || {
            let snap = slot.load();
            if snap
                .live()
                .first()
                .is_some_and(|line| line.text.trim_end() == expected)
            {
                observed = Some(snap);
            }
            observed.is_some()
        });
        observed.expect("the observed terminal snapshot")
    };

    // Ensure two publications share real scrollback even if the reader
    // misses every intermediate snapshot during the following burst.
    for step in 0..5 {
        send_delta(step);
    }
    let full = observe_step(4);
    send_delta(5);
    let advanced = observe_step(5);
    assert_eq!(full.history_len(), 5000);
    assert_eq!(advanced.history_len(), 5000);
    for i in 0..4000 {
        let old = full.line(i + 1000).unwrap();
        let new = advanced.line(i).unwrap();
        assert!(
            Arc::ptr_eq(old, new),
            "retained history row {i} was rebuilt"
        );
    }
    assert_eq!(full.live()[0].id, advanced.live()[0].id);
    assert_ne!(full.live()[0].revision, advanced.live()[0].revision);
    assert!(!Arc::ptr_eq(&full.live()[0], &advanced.live()[0]));

    // 60 rapid deltas of 1,000 new lines each (60,000 lines through
    // a 5,000-line scrollback). No requirement to observe every refresh.
    let before = slot.generation();
    let started = Instant::now();
    for step in 6..66 {
        send_delta(step);
    }
    let snap = observe_step(65);
    let elapsed = started.elapsed();
    let publishes = slot.generation() - before;
    // Allow the same slack for scheduling and the initial generation.
    let refreshes = elapsed.as_millis() / INTERVAL.as_millis() + 8;
    assert!(
        u128::from(publishes) <= refreshes,
        "{publishes} publishes in {elapsed:?}"
    );
    assert_eq!(snap.history_len(), 5000);
    assert_eq!(snap.line(0).unwrap().text.trim_end(), "line 61000");
    assert_eq!(snap.line(4999).unwrap().text.trim_end(), "line 65999");
}

#[test]
fn dropping_the_handle_detaches_without_deleting_and_leaves_no_task() {
    let rig = rig();
    let handle = rig.live();
    let id = handle.id().to_string();
    drop(handle);
    rig.settled();
    wait_for("the socket to close", || rig.server.open_sockets() == 0);
    assert!(rig.server.exists(&id), "the shell keeps running");
    assert!(rig.server.seen_where("DELETE").is_empty());
}
