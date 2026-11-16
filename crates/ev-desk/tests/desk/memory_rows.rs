//! A memory panel's rows as they read: a fact's inline Markdown (code
//! spans, emphasis, links as text), and the even rhythm of rows whose
//! second line offers Restore or Undo.

use crate::common;
use crate::memory_rig::{self, Store, fact};

use common::Rig;
use ev_draw::geom::Rect;
use ev_protocol::LEVEL_SESSION;

/// The first node labelled `label` below the strip.
fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().y >= 40.0)
        .map(|n| n.rect())
}

fn store(facts: &[(&str, &str, &str)]) -> Store {
    Store {
        facts: facts
            .iter()
            .map(|(id, level, text)| fact(id, level, text))
            .collect(),
        ..Store::default()
    }
}

const MARKED: &str = "Run `cargo test` and *read* the [guide](https://example.com) first.";
const SHOWN: &str = "Run cargo test and read the guide first.";

#[test]
fn a_fact_shows_its_inline_markdown_without_the_marks() {
    let (rig, _server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, MARKED)]));
    let words = node(&rig, SHOWN).expect("the words show without their marks");
    // the row keeps the fact as written for the accessibility label
    let row = node(&rig, MARKED).expect("the row is named by the fact");
    assert!(row.contains(ev_draw::geom::Point::new(words.x, words.y)));
}

#[test]
fn a_row_that_offers_restore_is_as_tall_as_one_that_does_not() {
    // two facts the session recalled, one forgotten since: its second
    // line says so and offers Restore, the other's says it was recalled
    let journal = memory_rig::recalling(&[
        ("m-kept", LEVEL_SESSION, "A kept fact."),
        ("m-gone", LEVEL_SESSION, "A gone fact."),
    ]);
    let mut kept = store(&[
        ("m-kept", LEVEL_SESSION, "A kept fact."),
        ("m-gone", LEVEL_SESSION, "A gone fact."),
    ]);
    for f in &mut kept.facts {
        f.forgotten = f.id == "m-gone";
    }
    let (rig, _server) = memory_rig::details_with(kept, &journal);
    let plain = node(&rig, "A kept fact.").expect("the kept row");
    let gone = node(&rig, "A gone fact.").expect("the gone row");
    let restore = node(&rig, "Restore").expect("Restore is offered");
    assert!(
        (plain.h - gone.h).abs() < 0.5,
        "the rows keep one rhythm: {} and {}",
        plain.h,
        gone.h
    );
    // a word of the note line, in the label role's line
    assert!(restore.h <= 16.5, "Restore is {} tall", restore.h);
}

#[test]
fn undo_follows_the_words_of_the_forgot_line() {
    let held = "Use the subprocess harness for tool tests.";
    let (mut rig, _server) = memory_rig::details(store(&[
        ("m1", LEVEL_SESSION, held),
        ("m2", LEVEL_SESSION, "Another fact."),
    ]));
    assert!(
        rig.desk()
            .pose_memory(ev_desk::chrome::memory::Scene::Forgot)
    );
    rig.nudge();
    rig.pump();
    let geometry = rig.script.handler().geometry();
    let line = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .map(|n| n.label().to_owned())
        .find(|l| l.starts_with("Forgot "))
        .expect("a Forgot line");
    let words = node(&rig, &line).expect("the Forgot line");
    let undo = node(&rig, "Undo").expect("Undo");
    let gap = undo.x - (words.x + words.w);
    assert!(
        (gap - 8.0).abs() < 0.5,
        "Undo sits 8 after the words, not at the far right: {gap}"
    );
    assert!(undo.h <= 16.5, "Undo is {} tall", undo.h);
}
