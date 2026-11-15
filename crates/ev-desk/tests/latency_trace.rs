//! The latency marks of `ev_live::trace` go the whole way on both paths
//! they cover, and print where the time goes (`--nocapture`):
//!
//! - a streamed change, from the source's batch to the frame that painted
//!   it, over a fixture session whose turns the test appends;
//! - an open request, from the instance socket to the tab's first rows,
//!   over the showcase's sources.
//!
//! Nothing here asserts a time: the window's clock is the scripted host's
//! and the frames are drawn when the test pumps, so the hops of the
//! window (taken, presented) include the test's own polling.
//!
//! This is its own test target, not a module of `desk`: it starts and
//! stops the process-wide recording of `ev_live::trace`, and the windows
//! of other tests in the same process would add marks to it (the
//! showcase's sessions have the same ids in every test).

#[path = "desk/common/mod.rs"]
mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm, journal, more_turns};
use ev_desk::instance::{Identity, Instance, Request, Role};
use ev_desk::showcase;
use ev_live::trace;

/// The marks are one recording for the process: one test at a time.
static ONE: Mutex<()> = Mutex::new(());

#[test]
fn a_streamed_change_is_marked_at_every_hop() {
    let _one = ONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // a fixture session whose events the test appends one turn at a time:
    // nothing streams on a clock
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi there")]));
    let session = trace::session(&rig.desk().feed().expect("a tab").key().id);
    trace::start();
    for turn in 1..=60 {
        let text = format!("answer {turn}");
        bus.append(&more_turns(turn, &[("question", text.as_str())]));
        rig.settle("the turn went the whole way", |_| {
            trace::deltas(&trace::marks(), session).len() >= 5 * turn
        });
    }
    let rows = trace::deltas(&trace::take(), session);
    println!(
        "a streamed change ({} changes):\n{}",
        rows.len(),
        trace::table(trace::DELTA_HOPS, &rows)
    );
    assert!(rows.len() >= 300);
}

#[test]
fn an_open_request_is_marked_at_every_hop() {
    let _one = ONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scratch = tempfile::Builder::new()
        .prefix("evl")
        .tempdir_in("/tmp")
        .expect("a scratch directory");
    let path = |name: &str| scratch.path().join(name);
    let identity = Identity::new(
        &path("state/ev.sock"),
        &path("settings.json"),
        &path("codex"),
        &path("home"),
    )
    .expect("an identity");
    let Ok(Role::Owner(owner)) = Instance::acquire(&identity) else {
        panic!("the scratch instance is free");
    };
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    firehose.pause_live();
    setup.owner = Some(owner);
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    let Ok(Role::Other(launch)) = Instance::acquire(&identity) else {
        panic!("the window owns the instance");
    };
    let keys: Vec<Arc<str>> = (0..20)
        .map(|n| Arc::clone(&rig.firehose.key(n).expect("a session").id))
        .collect();
    trace::start();
    for id in &keys {
        launch
            .send(Request::Open {
                session: id.to_string(),
            })
            .expect("the window takes the request");
        rig.settle("the session's rows are on screen", |desk| {
            desk.feed().is_some_and(|f| {
                *f.key().id == **id
                    && f.view()
                        .layout()
                        .is_some_and(|l| !l.rows_in_view.is_empty())
            })
        });
        // one more frame paints what the last one laid out
        rig.nudge();
    }
    let rows = trace::opens(&trace::take());
    println!(
        "an open request ({} opens):\n{}",
        rows.len(),
        trace::table(trace::OPEN_HOPS, &rows)
    );
    assert_eq!(rows.len(), keys.len());
}
