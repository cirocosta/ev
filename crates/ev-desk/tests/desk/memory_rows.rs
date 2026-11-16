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

/// `journal` with `turns` more turns after it, each a prompt and a long
/// answer, so its first turn is far above the end of the feed.
fn with_turns(journal: &str, turns: usize) -> String {
    use serde_json::json;
    let mut lines: Vec<String> = journal.lines().map(str::to_owned).collect();
    let mut seq = lines.len() as u64;
    let long = "A line of the answer that takes room in the feed. ".repeat(30);
    for n in 0..turns {
        let mut push = |line: serde_json::Value| {
            seq += 1;
            let mut line = line;
            line["seq"] = json!(seq);
            line["time"] = json!("2026-10-18T10:01:00Z");
            lines.push(line.to_string());
        };
        let input = format!("i{}", n + 1);
        let turn = format!("t{}", n + 1);
        push(json!({"type":"input","input":{"id":input,"text":"more","mode":"queue"}}));
        push(json!({"type":"turn.start","turn_start":{"id":turn}}));
        push(json!({"type":"message","message":{"role":"user","text":"more","input":input}}));
        push(json!({"type":"message","message":{"role":"assistant","text":long}}));
        push(
            json!({"type":"turn.end","turn_end":{"id":turn,"status":"done",
            "usage":{"input_tokens":10,"output_tokens":5}}}),
        );
    }
    lines.join("\n")
}

#[test]
fn recalled_in_this_session_shows_where_the_session_recalled_the_fact() {
    let journal = with_turns(
        &memory_rig::recalling(&[("m1", LEVEL_SESSION, "A recalled fact.")]),
        30,
    );
    let (mut rig, _server) = memory_rig::details_with(
        store(&[("m1", LEVEL_SESSION, "A recalled fact.")]),
        &journal,
    );
    // the feed's row of the recall, in the first turn
    let at = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .position(|r| matches!(r.body.as_ref(), ev_live::row::RowBody::Memory(_)))
            .expect("the recall is a row")
    };
    let in_view = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .and_then(|f| f.view().layout().map(|l| l.rows_in_view.contains(&at)))
            .unwrap_or(false)
    };
    assert!(!in_view(&mut rig), "the recall is far above the end");
    let link = node(&rig, "Recalled in this session").expect("the words are a link");
    rig.click(link.x + link.w / 2.0, link.y + link.h / 2.0);
    rig.settle("the feed shows the recall", |desk| {
        desk.feed()
            .and_then(|f| f.view().layout().map(|l| l.rows_in_view.contains(&at)))
            .unwrap_or(false)
    });
    // the conversation shows, and the Details view stays open behind it
    assert!(rig.desk().conversation_shown());
    rig.desk().show_details();
    rig.nudge();
    // the view shown again watches its panel anew: wait for the listing
    rig.settle("the panel is listed again", |desk| desk.memory_listed());
    rig.pump();
    assert!(
        node(&rig, "Recalled in this session").is_some(),
        "Details is still open"
    );
}

#[test]
fn the_forgot_line_quotes_the_fact_without_its_marks() {
    let (mut rig, _server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, MARKED)]));
    let row = node(&rig, SHOWN).expect("the fact");
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (row.x + 4.0, row.y + row.h / 2.0),
    )));
    rig.pump();
    let forget = node(&rig, "Forget").expect("the X");
    rig.click(forget.x + forget.w / 2.0, forget.y + forget.h / 2.0);
    let line = format!("Forgot \u{201c}{SHOWN}\u{201d}");
    let started = std::time::Instant::now();
    while node(&rig, &line).is_none() {
        assert!(started.elapsed().as_secs() < 20, "never forgot");
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
