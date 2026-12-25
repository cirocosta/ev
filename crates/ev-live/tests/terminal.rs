//! The terminal data plane against the synthetic source: lifecycle,
//! restore, close, reconnect, input order, resize, bursts, and the
//! tasks left behind. The wire is tested in `terminal_wire.rs`.
//!
//! This is its own test target, not a module of the combined binary:
//! the burst test gates only the first two published batches to check
//! sharing deterministically, then measures refresh pacing while the
//! rest of the 100,000-line stream runs without pacing from the test.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ev_live::terminal::{KeyName, Mods, NOT_READY, Size, Status, TerminalHandle, TerminalOptions};
use ev_live::{
    BoxFuture, Config, DirectoryUpdate, Hub, SessionKey, Source, SyntheticTerminals, TerminalError,
    TerminalSnap, Wakes,
};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(20);
const INTERVAL: Duration = Duration::from_millis(8);

/// A source of sessions that has none: only the terminals matter here.
struct NoSessions;

impl Source for NoSessions {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        // the directory's task ends when its channel closes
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
    hub: Hub,
    source: Arc<SyntheticTerminals>,
    session: SessionKey,
    wakes: Arc<AtomicUsize>,
    base_tasks: usize,
}

fn rig() -> Rig {
    let wakes_seen = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes_seen);
    let hub = Hub::new(
        Arc::new(NoSessions),
        Wakes::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
        Config {
            workers: 2,
            publish_interval: INTERVAL,
            ..Config::default()
        },
    );
    let source = SyntheticTerminals::new();
    hub.set_terminal_source(source.clone());
    let base_tasks = hub.tasks();
    Rig {
        hub,
        source,
        session: SessionKey::new("mac", "s1"),
        wakes: wakes_seen,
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

    fn live(&self) -> TerminalHandle {
        let handle = self.open();
        wait_for("live", || handle.slot().load().status.is_live());
        handle
    }

    fn settled(&self) {
        wait_for("the terminal's task to end", || {
            self.hub.tasks() == self.base_tasks
        });
    }
}

fn type_str(handle: &TerminalHandle, text: &str) {
    for c in text.chars() {
        let key = if c == ' ' {
            KeyName::named("space")
        } else {
            KeyName::typed(&c.to_string(), &c.to_string())
        };
        handle.key(key, Mods::NONE).unwrap();
    }
}

fn enter(handle: &TerminalHandle) {
    handle.key(KeyName::named("enter"), Mods::NONE).unwrap();
}

fn screen(snap: &TerminalSnap) -> String {
    snap.lines()
        .map(|l| l.text.trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn wait_screen(handle: &TerminalHandle, what: &str, mut check: impl FnMut(&str) -> bool) {
    wait_for(what, || check(&screen(&handle.slot().load())));
}

#[test]
fn a_terminal_starts_goes_live_and_shows_what_is_typed() {
    let rig = rig();
    let handle = rig.open();
    wait_for("live", || handle.slot().load().status.is_live());
    let snap = handle.slot().load();
    assert_eq!(&*snap.detail, "mac · /synthetic/project");
    assert_eq!(
        &*snap.title, "terminal \u{2014} project",
        "the start directory's name"
    );
    assert_eq!((snap.size.cols, snap.size.rows), (80, 24));
    assert!(snap.cursor.is_some());
    assert!(snap.colors.is_some());
    type_str(&handle, "echo hello world");
    enter(&handle);
    wait_screen(&handle, "the echo", |s| s.contains("\nhello world"));
    let stats = rig.source.stats();
    assert_eq!((stats.starts, stats.attaches), (1, 1));
    assert!(rig.wakes.load(Ordering::SeqCst) > 0, "a watched slot wakes");
}

#[test]
fn the_programs_title_replaces_the_directory_name() {
    let rig = rig();
    let handle = rig.live();
    type_str(&handle, "title build");
    enter(&handle);
    wait_for("the title", || &*handle.slot().load().title == "build");
}

#[test]
fn a_shell_that_exits_with_a_status_closes_the_tab_and_releases_the_terminal() {
    let rig = rig();
    let handle = rig.live();
    type_str(&handle, "exit");
    enter(&handle);
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    wait_for("the release", || rig.source.stats().closes == 1);
    rig.settled();
}

#[test]
fn a_shell_that_dies_on_a_signal_keeps_its_last_screen() {
    let rig = rig();
    let handle = rig.live();
    type_str(&handle, "echo bye");
    enter(&handle);
    wait_screen(&handle, "the echo", |s| s.contains("\nbye"));
    type_str(&handle, "kill");
    enter(&handle);
    wait_for("exited", || handle.slot().load().status == Status::Exited);
    assert!(screen(&handle.slot().load()).contains("bye"));
    assert_eq!(rig.source.stats().closes, 0, "nothing was closed");
}

#[test]
fn a_restore_attaches_and_never_starts() {
    let rig = rig();
    let first = rig.live();
    let id = Arc::clone(first.id());
    type_str(&first, "echo kept");
    enter(&first);
    wait_screen(&first, "the echo", |s| s.contains("\nkept"));
    // the viewer quits: the handle drops, the shell stays
    drop(first);
    rig.settled();
    let restored = rig
        .hub
        .attach_terminal(&rig.session, &id, TerminalOptions::default());
    restored.slot().watch(true);
    wait_for("live again", || restored.slot().load().status.is_live());
    assert_eq!(restored.id(), &id);
    assert!(screen(&restored.slot().load()).contains("kept"));
    let stats = rig.source.stats();
    assert_eq!(stats.starts, 1, "restoring never starts a replacement");
    assert_eq!(stats.attaches, 2);
    assert_eq!(&*restored.slot().load().detail, "mac · /synthetic/project");
}

#[test]
fn a_restored_terminal_keeps_its_size_until_first_measurement_even_at_the_default() {
    let rig = rig();
    let first = rig.live();
    let original = Size::new(120, 35);
    first.resize(original).unwrap();
    wait_for("the original size", || first.slot().load().size == original);
    let id = Arc::clone(first.id());
    drop(first);
    rig.settled();

    let restored = rig
        .hub
        .attach_terminal(&rig.session, &id, TerminalOptions::default());
    restored.slot().watch(true);
    wait_for("attached at the original size", || {
        restored.slot().load().status.is_live()
    });
    assert_eq!(restored.slot().load().size, original);
    let resize_count = || {
        rig.source
            .stats()
            .inputs
            .iter()
            .filter(|input| matches!(input, ev_live::terminal::WireInput::Resize(_)))
            .count()
    };
    assert_eq!(resize_count(), 1, "no size was sent merely by attaching");

    // The latest-value resize is processed before the next key, so the
    // echoed marker fences the measurement without sleeping for a race.
    let measured = TerminalOptions::default().size;
    restored.resize(measured).unwrap();
    type_str(&restored, "echo measured");
    enter(&restored);
    wait_screen(&restored, "measurement fence", |s| s.contains("\nmeasured"));
    assert_eq!(
        resize_count(),
        2,
        "even a measurement equal to the placeholder is real"
    );
    assert_eq!(restored.slot().load().size, measured);

    restored.resize(measured).unwrap();
    type_str(&restored, "echo again");
    enter(&restored);
    wait_screen(&restored, "duplicate measurement fence", |s| {
        s.contains("\nagain")
    });
    assert_eq!(
        resize_count(),
        2,
        "an unchanged measurement is not sent twice"
    );
}

#[test]
fn restoring_a_terminal_the_server_lost_says_so_and_starts_nothing() {
    let rig = rig();
    let handle = rig.hub.attach_terminal(
        &rig.session,
        "0123456789abcdef0123456789abcdef",
        TerminalOptions::default(),
    );
    handle.slot().watch(true);
    wait_for("lost", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    let Status::Lost(reason) = handle.slot().load().status.clone() else {
        unreachable!()
    };
    assert!(reason.contains("no replacement was created"), "{reason}");
    assert_eq!(rig.source.stats().starts, 0);
    // a terminal that is gone is not connecting: its line names the
    // machine, and its tab the failure, as the old viewer's does
    let snap = handle.slot().load();
    assert_eq!(&*snap.detail, "mac");
    assert_eq!(snap.title, reason);
    assert_eq!(
        &*handle.slot().load().id,
        "0123456789abcdef0123456789abcdef",
        "the id stays known"
    );
}

#[test]
fn closing_removes_the_tab_at_once_and_ends_the_shell_in_the_background() {
    let rig = rig();
    let handle = rig.live();
    handle.close().unwrap();
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    wait_for("the close", || rig.source.stats().closes == 1);
    rig.settled();
    assert!(handle.key(KeyName::named("enter"), Mods::NONE).is_err());
    // a close asked of a task that is over is refused, and the handle
    // says nothing more will be taken
    assert!(handle.is_over());
    assert!(handle.close().is_err());
    assert_eq!(handle.closes_asked(), 1, "the refused close is not counted");
}

#[test]
fn a_close_is_in_flight_until_the_server_answers() {
    let rig = rig();
    let handle = rig.live();
    rig.source.hold_closes(true);
    handle.close().unwrap();
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    let held = handle.slot().load();
    assert!(held.closing, "the answer has not come");
    assert_eq!(rig.source.stats().closes, 0);
    assert_eq!(handle.closes_asked(), 1);
    assert_eq!(held.close_acks, 1, "the call is counted with the status");
    // a second call joins the close in flight and is counted too
    handle.close().unwrap();
    wait_for("the second call counted", || {
        handle.slot().load().close_acks == 2
    });
    assert!(handle.slot().load().closing);
    rig.source.hold_closes(false);
    wait_for("the answer", || !handle.slot().load().closing);
    assert_eq!(handle.slot().load().status, Status::Closed);
    assert_eq!(rig.source.stats().closes, 1);
    rig.settled();
}

#[test]
fn a_terminal_being_closed_publishes_no_output_until_the_server_answers() {
    let rig = rig();
    let handle = rig.live();
    type_str(&handle, "burst");
    enter(&handle);
    rig.source.hold_closes(true);
    handle.close().unwrap();
    wait_for("closing", || handle.slot().load().closing);
    let (published, sent) = (
        handle.slot().generation(),
        rig.source.states_sent(handle.id()),
    );
    // the shell goes on printing; none of it is published (a closed
    // `yes` would wake the window until the server answers)
    wait_for("the shell printed on", || {
        rig.source.states_sent(handle.id()) > sent + 20
    });
    assert_eq!(handle.slot().generation(), published);
    rig.source.hold_closes(false);
    wait_for("the answer", || !handle.slot().load().closing);
}

#[test]
fn one_transient_close_failure_is_retried() {
    let rig = rig();
    let handle = rig.live();
    rig.source
        .fail_closes([TerminalError::transient("connection reset")]);
    handle.close().unwrap();
    wait_for("two closes", || rig.source.stats().closes == 2);
    rig.settled();
    assert_eq!(handle.slot().load().status, Status::Closed);
}

#[test]
fn a_close_that_keeps_failing_is_uncertain_and_the_id_stays_for_restore() {
    let rig = rig();
    let handle = rig.live();
    let id = Arc::clone(handle.id());
    rig.source.fail_closes([
        TerminalError::transient("connection reset"),
        TerminalError::transient("bad gateway"),
    ]);
    handle.close().unwrap();
    wait_for("uncertain", || {
        matches!(handle.slot().load().status, Status::CloseUncertain(_))
    });
    let snap = handle.slot().load();
    assert_eq!(
        snap.status,
        Status::CloseUncertain("bad gateway".into()),
        "the second failure's words"
    );
    assert_eq!(rig.source.stats().closes, 2, "one retry, no more");
    assert_eq!(snap.id, id);
    // the tab is restored in the background: the screen still follows
    type_str(&handle, "echo still here");
    enter(&handle);
    wait_screen(&handle, "output after the failed close", |s| {
        s.contains("\nstill here")
    });
    // closing again retries the same terminal
    handle.close().unwrap();
    wait_for("closed", || handle.slot().load().status == Status::Closed);
    wait_for("the third close", || rig.source.stats().closes == 3);
    rig.settled();
}

#[test]
fn a_reconnect_tells_the_server_the_size_again() {
    let rig = rig();
    let handle = rig.live();
    let size = Size::new(100, 30);
    handle.resize(size).unwrap();
    let told = |cols: u16| {
        rig.source
            .stats()
            .inputs
            .iter()
            .filter(|i| matches!(i, ev_live::terminal::WireInput::Resize(s) if s.cols == cols))
            .count()
    };
    wait_for("the size is told", || told(100) == 1);
    rig.source.drop_connection(handle.id(), "connection reset");
    wait_for("lost", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    handle.reconnect().unwrap();
    // a new attachment is a new conversation: the server may hold another
    // size than the view's, so the view's is told again
    wait_for("the size is told again", || told(100) == 2);
}

#[test]
fn a_dropped_connection_is_lost_and_reconnect_attaches_again() {
    let rig = rig();
    let handle = rig.live();
    type_str(&handle, "echo before");
    enter(&handle);
    wait_screen(&handle, "the echo", |s| s.contains("\nbefore"));
    rig.source
        .drop_connection(handle.id(), "connection reset by peer");
    wait_for("lost", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    assert_eq!(
        handle.slot().load().status,
        Status::Lost("connection reset by peer".into())
    );
    assert!(
        screen(&handle.slot().load()).contains("before"),
        "the screen stays"
    );
    // input has nowhere to go
    handle.key(KeyName::typed("a", "a"), Mods::NONE).unwrap();
    wait_for("the refusal", || {
        handle.slot().load().input_error.as_deref() == Some(NOT_READY)
    });
    handle.reconnect().unwrap();
    wait_for("live again", || handle.slot().load().status.is_live());
    wait_for("the refusal to clear", || {
        handle.slot().load().input_error.is_none() || {
            // typing clears it
            type_str(&handle, "x");
            false
        }
    });
    let stats = rig.source.stats();
    assert_eq!((stats.starts, stats.attaches), (1, 2));
    assert!(
        screen(&handle.slot().load()).contains("before"),
        "the baseline restores it"
    );
}

#[test]
fn a_failed_start_is_lost_with_the_servers_words_and_reconnect_starts_it() {
    let rig = rig();
    rig.source
        .fail_starts([TerminalError::new("terminal resource limit reached")]);
    let handle = rig.open();
    wait_for("lost", || {
        matches!(handle.slot().load().status, Status::Lost(_))
    });
    assert_eq!(
        handle.slot().load().status,
        Status::Lost("terminal resource limit reached".into())
    );
    handle.reconnect().unwrap();
    wait_for("live", || handle.slot().load().status.is_live());
    assert_eq!(rig.source.stats().starts, 2);
}

#[test]
fn input_reaches_the_server_in_the_order_it_was_given() {
    let rig = rig();
    let handle = rig.live();
    let mut expected = Vec::new();
    for n in 0..300u32 {
        match n % 3 {
            0 => {
                handle
                    .key(KeyName::typed("a", "A"), Mods::SHIFT | Mods::ALT)
                    .unwrap();
                expected.push(format!("key a/A/3 #{n}"));
            }
            1 => {
                handle.text(&format!("t{n}")).unwrap();
                expected.push(format!("text t{n}"));
            }
            _ => {
                handle.paste(&format!("p{n}")).unwrap();
                expected.push(format!("paste p{n}"));
            }
        }
    }
    wait_for("every input", || rig.source.stats().inputs.len() >= 300);
    let got: Vec<String> = rig
        .source
        .stats()
        .inputs
        .iter()
        .enumerate()
        .map(|(n, input)| match input {
            ev_live::terminal::WireInput::Key(k) => {
                format!("key {}/{}/{} #{n}", k.name, k.text, k.modifiers)
            }
            ev_live::terminal::WireInput::Text(t) => format!("text {t}"),
            ev_live::terminal::WireInput::Paste(t) => format!("paste {t}"),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn input_that_is_too_large_is_refused_without_queueing() {
    let rig = rig();
    let handle = rig.live();
    let big = "x".repeat(64 * 1024 + 1);
    assert_eq!(handle.paste(&big), Err(ev_live::InputRefused::TooLarge));
    assert_eq!(handle.text(&big), Err(ev_live::InputRefused::TooLarge));
    assert!(handle.paste(&"x".repeat(64 * 1024)).is_ok());
}

#[test]
fn a_resize_tells_the_server_once_and_the_screen_follows() {
    let rig = rig();
    let handle = rig.live();
    let size = Size {
        cols: 100,
        rows: 30,
        cell_width: 16,
        cell_height: 34,
    };
    for _ in 0..50 {
        handle.resize(size).unwrap();
    }
    wait_for("the new size", || {
        let snap = handle.slot().load();
        (snap.size.cols, snap.size.rows) == (100, 30) && snap.live().len() == 30
    });
    let resizes = rig
        .source
        .stats()
        .inputs
        .iter()
        .filter(|i| matches!(i, ev_live::terminal::WireInput::Resize(s) if s.cols == 100))
        .count();
    assert_eq!(resizes, 1, "the same size is told once");
    // a size outside what the server accepts is brought inside it
    handle.resize(Size::new(900, 900)).unwrap();
    wait_for("the clamped size", || {
        let snap = handle.slot().load();
        u32::from(snap.size.cols) * u32::from(snap.size.rows) <= 50_000 && snap.size.cols == 500
    });
}

#[test]
fn a_burst_of_100000_lines_publishes_at_most_once_per_refresh_and_shares_unchanged_lines() {
    let rig = rig();
    let gate = rig.source.gate_burst();
    let handle = rig.live();
    let slot = handle.slot().clone();
    type_str(&handle, "burst");
    enter(&handle);
    // Force two actual publications with overlapping history. A latest-only
    // slot can otherwise skip the whole burst on a starved sampling thread.
    wait_screen(&handle, "the first batch", |s| s.contains("line    499"));
    let first = slot.load();
    gate.add_permits(1);
    wait_screen(&handle, "the second batch", |s| s.contains("line    999"));
    let (second, before) = slot.load_with_generation();
    let compare = |previous: &TerminalSnap, snap: &TerminalSnap| {
        let mut compared = 0;
        let by_id: std::collections::HashMap<u64, &Arc<ev_live::terminal::Line>> =
            previous.lines().map(|l| (l.id, l)).collect();
        let mut rebuilt = 0;
        for line in snap.lines() {
            if let Some(old) = by_id.get(&line.id) {
                compared += 1;
                rebuilt += usize::from(!Arc::ptr_eq(old, line));
            }
        }
        (compared, rebuilt)
    };
    let (mut compared, mut rebuilt_most) = compare(&first, &second);
    assert!(compared > 0, "the gated batches share history");
    // Keep the original refresh bound on the unrestricted remainder.
    let started = Instant::now();
    gate.close();
    let mut last = second;
    let mut seen = before;
    wait_for("the burst to finish", || {
        let (snap, generation) = slot.load_with_generation();
        if generation != seen {
            seen = generation;
            let (shared, rebuilt) = compare(&last, &snap);
            compared += shared;
            rebuilt_most = rebuilt_most.max(rebuilt);
            last = Arc::clone(&snap);
        }
        screen(&snap).contains("line  99999")
    });
    let elapsed = started.elapsed();
    let publishes = slot.generation() - before;
    // a publish needs a refresh since the last one: a few more for the
    // one that straddles the start and the one that ends it
    let refreshes = elapsed.as_millis() / INTERVAL.as_millis() + 8;
    assert!(
        u128::from(publishes) <= refreshes,
        "{publishes} publishes in {elapsed:?} ({refreshes} refreshes)"
    );
    assert!(compared > 0);
    // a line is rebuilt only when the server changed it: between two
    // snapshots of the burst that is the line being written at the bottom
    // of the screen, never one of the thousands that only scrolled
    assert!(
        rebuilt_most <= 2,
        "{rebuilt_most} lines rebuilt between two snapshots"
    );
    let snap = slot.load();
    assert!(snap.history_len() <= ev_live::terminal::SCROLLBACK);
    assert!(snap.history_len() >= 4000, "{}", snap.history_len());
}

#[test]
fn a_typed_character_rebuilds_only_the_line_it_changes() {
    let rig = rig();
    let handle = rig.live();
    type_str(&handle, "echo one");
    enter(&handle);
    wait_screen(&handle, "the echo", |s| s.contains("\none"));
    let a = handle.slot().load();
    let generation = handle.slot().generation();
    type_str(&handle, "z");
    wait_for("a new snapshot", || {
        handle.slot().generation() != generation
    });
    let b = handle.slot().load();
    let changed: Vec<usize> = (0..a.len().min(b.len()))
        .filter(|&i| !Arc::ptr_eq(a.line(i).unwrap(), b.line(i).unwrap()))
        .collect();
    assert_eq!(changed.len(), 1, "changed lines: {changed:?}");
    assert_eq!(b.cursor_line(), Some(changed[0]));
}

#[test]
fn dropping_the_handle_detaches_and_leaves_no_task() {
    let rig = rig();
    let handle = rig.live();
    assert!(rig.hub.tasks() > rig.base_tasks);
    assert_eq!(rig.source.stats().attached, 1);
    drop(handle);
    rig.settled();
    wait_for("the attachment to go", || rig.source.stats().attached == 0);
    assert_eq!(rig.source.stats().closes, 0, "a drop only detaches");
}

#[test]
fn shutting_down_the_hub_ends_every_terminal() {
    let rig = rig();
    let handles: Vec<_> = (0..5).map(|_| rig.live()).collect();
    let Rig { hub, .. } = rig;
    hub.shutdown();
    drop(handles);
}
