//! A memory panel prepares the spans of the rows it shows, not of every
//! fact: 40 of a 200-fact list, the rest once "Show N more" asks for
//! them. A new snapshot prepares again only the rows whose fact changed,
//! known by id and text, wherever the fact moved in the list.

use crate::memory_rig::{self, Store, fact};

use std::time::{Duration, Instant};

use crate::common::Rig;
use ev_protocol::{LEVEL_SESSION, Version};

/// Fact `n`'s text: a code span, so its row has spans to prepare.
fn text(n: usize, edit: &str) -> String {
    format!("Fact {n}{edit} needs the `subprocess` harness.")
}

/// Fact `n` as the row shows it, without the backticks.
fn shown(n: usize, edit: &str) -> String {
    format!("Fact {n}{edit} needs the subprocess harness.")
}

fn store() -> Store {
    Store {
        facts: (0..200)
            .map(|n| fact(&format!("f{n}"), LEVEL_SESSION, &text(n, "")))
            .collect(),
        ..Store::default()
    }
}

fn says(rig: &Rig, label: &str) -> bool {
    rig.rect_of(label).is_some()
}

/// Turns the wheel over the Details view until `label` is in view.
fn scroll_to(rig: &mut Rig, label: &str) {
    use ev_host::{Event, Pointer, PointerKind, Scroll, ScrollUnit};
    for _ in 0..80 {
        let (_, y, _, h) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label:?}"));
        if y + h < Rig::window_size().1 - 8.0 {
            return;
        }
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (700.0, 400.0),
        )));
        rig.pump();
        rig.send(Event::Scroll(
            Scroll::new((0.0, -200.0), ScrollUnit::Pixels).with_position((700.0, 400.0)),
        ));
        rig.pump();
    }
    panic!("{label:?} never came into view");
}

#[test]
fn a_panel_prepares_the_rows_it_shows_and_only_those_that_changed() {
    let (mut rig, server) = memory_rig::details(store());
    assert!(says(&rig, &shown(0, "")));
    assert!(says(&rig, "Show 160 more"));
    assert_eq!(rig.desk().memory_rows_prepared(), 40, "the rows shown");
    // another client edits a fact that shows and one that does not
    {
        let mut store = server.store.lock().expect("store");
        for n in [3, 150] {
            store.facts[n].text = text(n, " (edited)");
            let version = Version {
                fact: store.facts[n].clone(),
                change: "update".into(),
                seq: 10 + n as u64,
                ..Version::default()
            };
            store.stream.push_back(version);
        }
    }
    let started = Instant::now();
    while !says(&rig, &shown(3, " (edited)")) {
        assert!(started.elapsed() < Duration::from_secs(20), "never edited");
        std::thread::sleep(Duration::from_millis(5));
        rig.pump();
    }
    assert_eq!(
        rig.desk().memory_rows_prepared(),
        41,
        "the edited row that shows, and no other"
    );
    scroll_to(&mut rig, "Show 160 more");
    rig.click_label("Show 160 more");
    rig.pump();
    assert!(says(&rig, &shown(150, " (edited)")));
    assert_eq!(
        rig.desk().memory_rows_prepared(),
        41 + 160,
        "the 160 rows the list grew by, and none of the first 40 again"
    );
}
