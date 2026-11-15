//! The row of slash chips holds more chips than fit the box. The old
//! viewer clipped the row with a fade and left the rest unreachable; this
//! one scrolls the row so the highlighted chip is always inside it.

mod common;

use common::Rig;
use ev_host::{Key, Modifiers, code};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn calm() -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    text.lines().take(10).collect::<Vec<_>>().join("\n")
}

/// Whether the dump line of the button named `label` says its rectangle
/// reaches past the clip of an ancestor.
fn cut(rig: &Rig, label: &str) -> Option<bool> {
    let json = rig.script.handler().layout_json();
    let line = json.lines().find(|l| {
        l.contains("\"kind\":\"button\"") && l.contains(&format!("\"name\":\"{label}\""))
    })?;
    Some(line.contains("\"cut\":"))
}

#[test]
fn the_highlighted_chip_is_always_inside_the_row() {
    let mut rig = Rig::with_journal(&calm());
    rig.cmd('l', code::L);
    rig.type_text("/");
    let labels: Vec<String> = rig
        .desk()
        .feed()
        .expect("feed")
        .composer
        .slash_items()
        .expect("chips")
        .iter()
        .take(12)
        .map(|s| s.label.clone())
        .collect();
    assert_eq!(labels.len(), 12);
    assert_eq!(cut(&rig, &labels[0]), Some(false), "the first chip fits");
    let last = &labels[11];
    assert_eq!(
        cut(&rig, last),
        Some(true),
        "the twelfth does not fit at first"
    );
    // Down walks the row; each chip it lands on is whole, and a click on
    // it takes it (the row can be scrolled both ways)
    for label in &labels[1..] {
        rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
        assert_eq!(
            cut(&rig, label),
            Some(false),
            "{label} is highlighted and must be inside the row"
        );
    }
    // back to the first: wraps around, and the row scrolls back
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(cut(&rig, &labels[0]), Some(false), "wrapped to the first");
}
