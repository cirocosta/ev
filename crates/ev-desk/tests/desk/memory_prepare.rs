//! A memory panel prepares the spans of the rows it shows, not of every
//! fact: 40 of a 200-fact list, the rest once "Show N more" asks for
//! them. A new snapshot prepares again only the rows whose fact changed,
//! known by id and text, wherever the fact moved in the list.

use crate::common::{Rig, memory_cache};
use ev_protocol::Version;

/// Fact `n`'s text: a code span, so its row has spans to prepare.
fn text(n: usize, edit: &str) -> String {
    format!("Fact {n}{edit} needs the `subprocess` harness.")
}

/// Fact `n` as the row shows it, without the backticks.
fn shown(n: usize, edit: &str) -> String {
    format!("Fact {n}{edit} needs the subprocess harness.")
}

fn facts() -> Vec<ev_protocol::Fact> {
    (0..200)
        .map(|n| memory_cache::fact(&format!("f{n}"), &text(n, "")))
        .collect()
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
    let (mut rig, server, initial) = memory_cache::details_held();
    let mut facts = facts();
    memory_cache::listed(&mut rig, initial, facts.clone());
    assert!(says(&rig, &shown(0, "")));
    assert!(says(&rig, "Show 160 more"));
    assert_eq!(rig.desk().memory_rows_prepared(), 40, "the rows shown");
    // another client edits a fact that shows and one that does not
    let stream = server.stream();
    for n in [3, 150] {
        facts[n].text = text(n, " (edited)");
        stream
            .send(Version {
                fact: facts[n].clone(),
                change: "update".into(),
                seq: 10 + n as u64,
                ..Version::default()
            })
            .expect("the stream is live");
    }
    let listing = server.listing();
    let slot = rig.desk().memory_panel_slot().expect("the panel watches");
    listing
        .send(memory_cache::list(facts))
        .expect("relisting waits");
    crate::common::slots::wait(&slot, |snap| {
        snap.rows
            .iter()
            .any(|r| r.fact.text == text(3, " (edited)"))
    });
    rig.nudge();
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
