//! The machine page: reached from the sidebar's machine filter, it shows
//! the machine's memory in the same panel as a session's Details, and
//! "Back to app" closes it.

use crate::common;
use crate::memory_rig::{self, HINT, Store, fact};

use std::time::{Duration, Instant};

use common::Rig;
use ev_desk::chrome::machine::MEMORY_HELP;
use ev_draw::geom::Rect;
use ev_live::MemoryRequest;
use ev_protocol::{LEVEL_MACHINE, LEVEL_SESSION};

fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map(|n| n.rect())
}

fn labelled(rig: &Rig, label: &str) -> bool {
    node(rig, label).is_some()
}

fn click(rig: &mut Rig, label: &str) {
    let rect = node(rig, label).unwrap_or_else(|| panic!("no {label:?}"));
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

fn until(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let started = Instant::now();
    loop {
        rig.pump();
        if done(rig) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const MACHINE_FACT: &str = "The deploy host is reached over the VPN.";
const SESSION_FACT: &str = "This session keeps the old greeting.";

fn store() -> Store {
    Store {
        facts: vec![
            fact("m1", LEVEL_MACHINE, MACHINE_FACT),
            fact("s1", LEVEL_SESSION, SESSION_FACT),
        ],
        ..Store::default()
    }
}

#[test]
fn the_machine_filter_opens_the_page_of_its_machine_with_its_memory() {
    let (mut rig, _server) = memory_rig::rig(store());
    until(&mut rig, "the machine is listed", |rig| {
        labelled(rig, "All machines")
    });
    // the filter offers the page once it is set to a machine
    click(&mut rig, "All machines");
    assert!(!labelled(&rig, "Machine page"), "no machine chosen yet");
    click(&mut rig, "alpha");
    click(&mut rig, "alpha");
    click(&mut rig, "Machine page");
    assert_eq!(rig.desk().machine_page(), Some("alpha"));
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.pump();
    assert!(labelled(&rig, MEMORY_HELP));
    assert!(labelled(&rig, MACHINE_FACT), "the machine's fact");
    assert!(!labelled(&rig, SESSION_FACT), "not a session's");
    common::rest::assert_rests(&mut rig, "the machine page");
    click(&mut rig, "Back to app");
    assert_eq!(rig.desk().machine_page(), None);
    assert!(!labelled(&rig, MACHINE_FACT), "the page is gone");
}

#[test]
fn a_fact_remembered_on_the_page_belongs_to_the_machine() {
    let (mut rig, server) = memory_rig::rig(store());
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.pump();
    click(&mut rig, "Remember something");
    assert!(labelled(&rig, HINT));
    rig.type_text("Builds run on the M4 runner.");
    rig.enter(false);
    until(&mut rig, "the fact is listed", |rig| {
        labelled(rig, "Builds run on the M4 runner.")
    });
    let draft = server
        .writes()
        .into_iter()
        .find_map(|w| match w {
            MemoryRequest::Add(draft) => Some(draft),
            _ => None,
        })
        .expect("an add");
    assert_eq!(
        (draft.level.as_str(), draft.scope.as_str()),
        (LEVEL_MACHINE, "")
    );
    until(&mut rig, "the notice", |rig| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .any(|n| n.label().contains("Remembered for this machine"))
    });
}
