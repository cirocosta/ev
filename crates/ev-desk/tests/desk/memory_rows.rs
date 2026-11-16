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
