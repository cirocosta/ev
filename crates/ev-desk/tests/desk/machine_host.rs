//! The machine page's host rows: load, memory, disk and sessions, each
//! with its value and a chart of its last 2 minutes, the server build,
//! the system under the title; a poll that fails keeps the last report
//! with the error. The poll runs only while the page shows (the idle
//! guard, `idle_window.rs`, holds that a page between polls rests).

use crate::common;
use crate::machine_rig::{self, Server};

use common::Rig;

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == text)
}

/// The page of `alpha`, its first poll shown.
fn page() -> (Rig, Server) {
    let (mut rig, server) = machine_rig::rig();
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the first poll is in", |desk| {
        desk.machine_page_polls() >= 1
    });
    rig.pump();
    (rig, server)
}

#[test]
fn the_host_rows_show_their_values_charts_and_the_server_build() {
    let (mut rig, _server) = page();
    for label in ["load", "memory", "disk", "sessions"] {
        assert!(says(&rig, label), "the row {label}");
    }
    assert!(says(&rig, "2.0 of 8 CPUs"));
    assert!(says(&rig, "12.0 of 16.0 GB"));
    assert!(says(&rig, "75.0 of 100.0 GB \u{b7} 25.0 GB available"));
    assert!(
        says(&rig, "1 idle, 1 shell"),
        "the directory's session and the shell"
    );
    assert!(says(&rig, "Server build 2026.11.1"));
    assert!(
        says(&rig, "macos/arm64 \u{b7} up 1d 1h"),
        "the system under the title"
    );
    let quads = rig.desk().machine_chart_quads();
    assert!(
        quads.iter().all(|n| *n > 0),
        "every chart is drawn: {quads:?}"
    );
}

#[test]
fn a_failed_poll_keeps_the_last_report_with_the_error() {
    let (mut rig, server) = page();
    server.go_down();
    rig.desk().refresh_machine_page();
    rig.settle("the failed poll is in", |desk| {
        desk.machine_page_polls() >= 2
    });
    rig.pump();
    assert!(says(&rig, "connection refused"), "the error shows");
    assert!(says(&rig, "2.0 of 8 CPUs"), "the last report stays");
    assert!(says(
        &rig,
        "Server build 2026.11.1 \u{b7} last-known (disconnected)"
    ));
}

#[test]
fn the_poll_runs_only_while_the_page_shows() {
    let (mut rig, server) = machine_rig::rig();
    assert_eq!(server.polls(), 0, "no page, no poll");
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the first poll is in", |desk| {
        desk.machine_page_polls() >= 1
    });
    // a held request is the poller's alone: it ends unanswered only when
    // its poller does. a count of the hub's tasks also falls when another ends
    server.hold();
    rig.desk().poll_machine_page();
    rig.settle("a poll waits for its answer", |_| server.held() == 1);
    rig.click_label("Back to app");
    assert_eq!(rig.desk().machine_page(), None);
    rig.settle("the poll ended with the page", |_| server.held() == 0);
}
