//! A monitoring window: the reader of one pull request, and nothing else.
//!
//! These fixtures never touch a native window: the real Desk runs on the
//! scripted host against a fake server, as the other Desk tests do.

use std::sync::Arc;
use std::time::Duration;

use ev_desk::app::Setup;
use ev_desk::cli::Launch;
use ev_desk::instance::Request;
use ev_desk::monitor::Monitor;
use ev_desk::views::View;
use ev_desk::wiring::Mail;
use ev_host::{Event, Host, Pointer, PointerKind, Scroll, ScrollUnit};
use ev_live::{ClientConfig, ClientSource, Firehose};
use serde_json::json;

use crate::common::{Rig, calm};
use crate::fake_server::{FakeServer, machine};

/// The routes of `example/<name>` and its pull request 42, as the inbox
/// fixture serves them: the checkout resolves the repository, and the pull
/// carries a discussion body and `comments`.
fn pulls(server: &FakeServer, name: &str, comments: &[&str]) -> String {
    let path = format!("/v1/github/repos/example/{name}/pulls");
    server.set_route(
        "POST",
        "/v1/git/review",
        200,
        json!({"kind":"repository","value":{"root":format!("/{name}"),"refs":[]}}),
    );
    server.set_git_hub_repository(json!({
        "kind":"git_hub_repository",
        "value":{"web_url":"https://github.com","owner":"example","name":name}
    }));
    let item = json!({
        "number":42,
        "title":format!("Fix {name}"),
        "state":"open",
        "author":{"login":"maya"}
    });
    let mut detail = item.clone();
    detail["body"] = json!(format!("Discussion on {name}"));
    server.set_route(
        "GET",
        &format!("{path}/42"),
        200,
        json!({
            "repository":format!("example/{name}"),
            "item":detail,
            "comments":comments
                .iter()
                .map(|body| json!({"author":{"login":"maya"},"body":body}))
                .collect::<Vec<_>>(),
            "reviews":[],
            "threads":[],
            "complete":true
        }),
    );
    server.set_route(
        "GET",
        &path,
        200,
        json!({"repository":format!("example/{name}"),"items":[item],"next":null}),
    );
    path
}

fn target(name: &str, number: u64) -> Monitor {
    Monitor::new("", &format!("/{name}"), &format!("example/{name}"), number).expect("target")
}

fn rig(server: &FakeServer, target: Monitor) -> Rig {
    let mut setup = Setup::new(Arc::new(ClientSource::new(
        ClientConfig::new("monitor-fixture").socket(server.path()),
    )));
    setup.launch = Launch::Monitor(target);
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig
}

fn wait_label(rig: &mut Rig, label: &str) {
    for _ in 0..250 {
        rig.nudge();
        if rig.center_of(label).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (labels, shown, tabs) = {
        let desk = rig.desk();
        let labels: Vec<String> = desk
            .views()
            .iter()
            .map(|view| view.label().to_owned())
            .collect();
        (labels, desk.views().shown, desk.tabs().len())
    };
    panic!("missing {label}: views {labels:?} shown {shown:?} tabs {tabs}");
}

/// The handoff a second launch of `target` sends.
fn handoff(target: &Monitor) -> Mail {
    let repository = target.repository();
    let (owner, name) = repository.split_once('/').expect("owner/name");
    Mail::Request(Request::Monitor {
        machine: target.machine().to_owned(),
        root: target.root().to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
        number: target.number(),
    })
}

#[test]
fn a_monitoring_window_opens_only_its_pull_request() {
    let server = FakeServer::start("alpha");
    let pulls = pulls(&server, "monitored", &[]);
    let wanted = target("monitored", 42);
    let mut rig = rig(&server, wanted.clone());
    wait_label(&mut rig, "#42 Fix monitored");
    assert!(
        rig.center_of("Discussion on monitored").is_some(),
        "the conversation was read"
    );
    assert_eq!(rig.desk().monitor().map(Monitor::number), Some(42));
    assert_eq!(rig.desk().monitor(), Some(&wanted));
    // no session, no inbox: one view, the pull request's.
    assert!(rig.desk().tabs().is_empty(), "no session tab opened");
    let labels: Vec<&str> = rig.desk().views().iter().map(View::label).collect();
    assert_eq!(labels, vec!["#42 Fix monitored"]);
    // the pull request was read once, from the repository the window named.
    assert_eq!(server.seen_where("GET", &format!("{pulls}/42")).len(), 1);
}

#[test]
fn a_monitoring_window_refuses_another_repository() {
    let server = FakeServer::start("alpha");
    // the checkout resolves `example/actual`, but the window was opened for
    // `example/expected`.
    let pulls = pulls(&server, "actual", &[]);
    let mut rig = rig(&server, target("expected", 42));
    wait_label(
        &mut rig,
        "This checkout resolves to a different GitHub repository than this window's pull request.",
    );
    assert!(
        rig.center_of("Discussion on actual").is_none(),
        "another repository's pull request is never read"
    );
    assert!(
        server.seen_where("GET", &format!("{pulls}/42")).is_empty(),
        "the conversation route was never asked"
    );
    // it is still the window for that target, not a workbench.
    assert_eq!(rig.desk().monitor().map(Monitor::number), Some(42));
    assert!(rig.desk().tabs().is_empty());
}

#[test]
fn a_monitoring_window_reads_the_machine_it_names() {
    let here = FakeServer::start("alpha");
    let there = FakeServer::start("ssh:beta");
    here.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(there.path())),
    ]);
    let pulls = pulls(&there, "remote", &[]);
    let target = Monitor::new("ssh:beta", "/remote", "example/remote", 42).expect("target");
    let mut rig = rig(&here, target);
    wait_label(&mut rig, "#42 Fix remote");
    assert!(
        rig.center_of("Discussion on remote").is_some(),
        "the conversation was read on the named machine"
    );
    assert_eq!(there.seen_where("GET", &format!("{pulls}/42")).len(), 1);
    assert!(
        here.seen_where("POST", "/v1/git/review").is_empty(),
        "this machine never resolved the remote checkout"
    );
}

#[test]
fn a_monitoring_window_answers_only_its_own_pull_request() {
    let server = FakeServer::start("alpha");
    let pulls = pulls(&server, "monitored", &[]);
    let detail = format!("{pulls}/42");
    let mut rig = rig(&server, target("monitored", 42));
    wait_label(&mut rig, "#42 Fix monitored");
    let reads = server.seen_where("GET", &detail).len();
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    assert_eq!(rig.script.host().activations(), 0, "nothing asked yet");
    // the same instance key would carry another pull request, another
    // repository, or another root: none of them is this window's target.
    for elsewhere in [
        target("monitored", 43),
        Monitor::new("", "/monitored", "example/other", 42).expect("target"),
        Monitor::new("", "/elsewhere", "example/monitored", 42).expect("target"),
        Monitor::new("other-machine", "/monitored", "example/monitored", 42).expect("target"),
    ] {
        inbox.push(handoff(&elsewhere), &waker);
        rig.pump();
        assert_eq!(
            rig.script.host().activations(),
            0,
            "{elsewhere:?} is not this window's target"
        );
        assert_eq!(rig.desk().views().iter().count(), 1, "no second tab opened");
    }
    // its own target, with the reader open: the window comes forward and
    // keeps that reader as it is.
    let reader = rig.desk().views().shown.expect("the reader is on screen");
    inbox.push(handoff(&target("monitored", 42)), &waker);
    rig.pump();
    assert_eq!(
        rig.script.host().activations(),
        1,
        "its own target comes forward"
    );
    assert_eq!(rig.desk().views().shown, Some(reader), "the same reader");
    assert!(rig.center_of("Discussion on monitored").is_some());
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        reads,
        "an open reader is not read again"
    );

    // the reader was closed: the matching handoff opens exactly that reader
    // again, from the target the window was started for.
    rig.desk().close_view(reader);
    rig.pump();
    assert!(rig.desk().views().is_empty(), "the reader is closed");
    assert_eq!(rig.desk().views().shown, None);
    // another target still opens nothing, even with no reader to focus.
    inbox.push(handoff(&target("monitored", 43)), &waker);
    rig.pump();
    assert!(
        rig.desk().views().is_empty(),
        "another target opens nothing"
    );
    assert_eq!(rig.script.host().activations(), 1, "and raises nothing");
    let mut held = server.hold_next_route(&detail);
    inbox.push(handoff(&target("monitored", 42)), &waker);
    rig.settle("the reopened reader asked for its conversation", |_| {
        held.entered.try_recv().is_ok()
    });
    assert_eq!(rig.desk().views().len(), 1, "exactly one reader");
    let reopened = rig.desk().views().shown.expect("the reader is on screen");
    assert_eq!(
        rig.script.host().activations(),
        2,
        "focus happens while the read is held"
    );
    // repeats while that read is held reuse the reader and its one request.
    inbox.push(handoff(&target("monitored", 42)), &waker);
    inbox.push(handoff(&target("monitored", 42)), &waker);
    rig.pump();
    assert_eq!(rig.desk().views().len(), 1, "repeats open no second reader");
    assert_eq!(rig.desk().views().shown, Some(reopened));
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        reads + 1,
        "one read is held, not duplicated"
    );
    held.release.send(()).unwrap();
    wait_label(&mut rig, "#42 Fix monitored");
    assert!(
        rig.center_of("Discussion on monitored").is_some(),
        "the reopened reader shows the conversation"
    );
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        reads + 1,
        "the held read completed once"
    );
}

#[test]
fn a_matching_handoff_keeps_the_open_reader_and_its_reading_position() {
    let server = FakeServer::start("alpha");
    let comments: Vec<String> = (0..40).map(|index| format!("Note {index}")).collect();
    let comments: Vec<&str> = comments.iter().map(String::as_str).collect();
    let pulls = pulls(&server, "monitored", &comments);
    let detail = format!("{pulls}/42");
    let mut rig = rig(&server, target("monitored", 42));
    wait_label(&mut rig, "#42 Fix monitored");
    wait_label(&mut rig, "Note 0");
    let reader = rig.desk().views().shown.expect("the reader is on screen");
    let before = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("a later note is laid out");
    let anchor = rig
        .rect_of("Discussion on monitored")
        .map(|(x, y, w, h)| (x + w / 2.0, y + h / 2.0))
        .expect("the body text is laid out");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (anchor.0, anchor.1),
    )));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4000.0), ScrollUnit::Pixels).with_position(anchor),
    ));
    rig.pump();
    let scrolled = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("the later note stays laid out");
    assert!(scrolled < before, "the conversation scrolled");

    let reads = server.seen_where("GET", &detail).len();
    let waker = rig.script.host().waker();
    rig.desk()
        .inbox()
        .clone()
        .push(handoff(&target("monitored", 42)), &waker);
    rig.pump();
    assert_eq!(
        rig.script.host().activations(),
        1,
        "the window comes forward"
    );
    assert_eq!(rig.desk().views().shown, Some(reader), "the same reader");
    assert_eq!(rig.desk().views().len(), 1, "no second reader opened");
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        reads,
        "an open reader is not read again"
    );
    let held = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("the note is still laid out");
    assert!(
        (held - scrolled).abs() < 1.0,
        "the reading position is kept"
    );
}
