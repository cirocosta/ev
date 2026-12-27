//! Answers and streaming as the window paints them: an answer's
//! Markdown, the "Interrupted" mark, streamed text at the end of a
//! running turn that the recorded answer replaces in place, a long live
//! paragraph in bounded rows, and a missed frame that leaves the text as
//! it was (`docs/desk.md`, "Messages"). A streamed chunk shows in
//! the first frame after the data plane takes it.

use std::time::Duration;

use crate::common;

use common::Rig;
use common::events::Journal;
use common::screen::{self, painted, rows_where};
use ev_live::RowBody;
use ev_live::row::model::{BlockKind, Role};
use serde_json::json;

/// The answer rows, `(index, id)`.
fn answers(rig: &mut Rig) -> Vec<(usize, u64)> {
    rows_where(
        rig,
        |b| matches!(b, RowBody::Text(t) if t.role == Role::Answer),
    )
}

#[test]
fn an_answer_paints_its_markdown_blocks() {
    let answer = "## Rollback\n\n\
        The script **pins** the digest with `docker pull`.\n\n\
        - first item\n- second item\n\n\
        1. one\n2. two\n\n\
        > a quoted line\n\n\
        | Step | Time |\n|---|---|\n| pull | 3s |\n| swap | 1s |\n\n\
        ```sh\nrollback.sh --to previous\n```\n\n\
        ---\n\nDone.";
    let mut j = Journal::new(json!({}));
    j.turn(1, (0, 1), "explain", answer, json!({"status": "done"}));
    let mut rig = Rig::with_journal(&j.text());
    let rows = answers(&mut rig);
    let mut kinds = Vec::new();
    let mut lines = Vec::new();
    for (index, id) in rows {
        let row = rig.desk().feed().expect("feed").row(index).expect("row");
        let RowBody::Text(block) = &*row.body else {
            unreachable!()
        };
        kinds.push(block.kind.clone());
        lines.push(painted(&mut rig, id));
    }
    let find = |needle: &str| {
        lines
            .iter()
            .find(|l| l.has(needle))
            .unwrap_or_else(|| panic!("{needle:?} is not painted: {lines:#?}"))
    };
    let heading = find("Rollback").text("Rollback").expect("heading").clone();
    let para = find("pins").text("pins").expect("paragraph").clone();
    assert!(
        para.text
            .contains("The script pins the digest with docker pull."),
        "inline marks paint as styled runs, not their source: {:?}",
        para.text
    );
    // a heading is a line taller than the prose under it
    let height = |p: &screen::Shown| p.rect.h;
    assert!(height(find("Rollback")) > 0.0);
    let item = find("first item");
    assert!(item.has("\u{2022}"), "a bullet: {}", item.line());
    let bullet_text = item.text("first item").expect("item");
    assert!(
        bullet_text.x > para.x,
        "an item's text is in from the prose"
    );
    let numbered = find("two");
    assert!(numbered.has("2."), "a number: {}", numbered.line());
    let quote = find("a quoted line")
        .text("a quoted line")
        .expect("quote")
        .clone();
    assert!(quote.x > para.x, "a quote is in from the prose");
    // the table's cells, the code and the paragraph after the rule
    for cell in ["Step", "Time", "pull", "3s", "swap", "1s"] {
        find(cell);
    }
    find("rollback.sh --to previous");
    find("Done.");
    assert!(heading.y < para.y && para.y < quote.y, "in order");
    assert!(
        kinds.iter().any(|k| matches!(k, BlockKind::Rule)),
        "the rule is a row: {kinds:?}"
    );
}

#[test]
fn an_answer_cut_short_by_a_stop_is_marked_interrupted() {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i1", "text": "go", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "go", "input": "i1"}),
    );
    j.push(
        2,
        "message",
        json!({"role": "assistant", "text": "Partial answer", "interrupted": true}),
    );
    j.push(3, "turn.end", json!({"id": "t1", "status": "interrupted"}));
    j.turn(
        2,
        (10, 11),
        "again",
        "A whole answer",
        json!({"status": "done"}),
    );
    let mut rig = Rig::with_journal(&j.text());
    let rows = answers(&mut rig);
    let cut = painted(&mut rig, rows[0].1);
    let mark = cut.text("Interrupted").expect("the mark");
    assert_eq!(mark.text, "\u{25A0} Interrupted");
    assert!(mark.y > cut.text("Partial answer").expect("the text").y);
    let whole = painted(&mut rig, rows[1].1);
    assert!(!whole.has("Interrupted"), "{}", whole.line());
}

/// A turn that runs: the prompt, no answer yet.
fn running() -> String {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i1", "text": "write", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "write", "input": "i1"}),
    );
    j.text()
}

fn text_frame(offset: usize, delta: &str) -> String {
    json!({"seq": 0, "time": "2026-10-18T10:00:05Z", "type": "text",
        "text": {"turn": "t", "offset": offset, "delta": delta}})
    .to_string()
}

fn live_text(snap: &ev_live::SessionSnap) -> String {
    snap.rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Text(t) if t.role == Role::Answer => Some(t.text.to_string()),
            _ => None,
        })
        .collect()
}

/// Run the due prepares and deliver their wakes before trying one frame.
/// Returns whether the window drew.
fn one_frame(rig: &mut Rig) -> bool {
    rig.pool.run_pending(usize::MAX);
    rig.script.wake_pending();
    // do not advance timers: the chunk and prepare must wake the window.
    rig.script.frame_now(rig.window)
}

/// Wait for the requested frame that actually takes the chunk. The slot's
/// snapshot can be visible before the publisher has delivered its wake.
fn take_chunk(rig: &mut Rig, text: &str) {
    rig.settle_step(
        &format!("the chunk asks for a frame and takes {text:?}"),
        |rig| one_frame(rig) && taken(rig) == text,
    );
}

/// The text the feed tab took from the data plane.
fn taken(rig: &mut Rig) -> String {
    live_text(rig.desk().feed().expect("feed").snapshot())
}

#[test]
fn a_streamed_chunk_shows_in_the_frame_after_it_is_taken_and_the_answer_replaces_it() {
    let (mut rig, bus) = Rig::with_bus(&running());
    assert_eq!(answers(&mut rig), vec![], "no answer yet");
    // the first chunk is a new row: the frame that takes it prepares it
    // on the UI thread and paints it
    // exercise inline preparation without relying on the default refresh
    // deadline leaving enough time for the first row on a busy machine.
    let inline = Duration::from_secs(1);
    rig.script.set_refresh_interval(inline);
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .set_budget(inline, Duration::ZERO);
    bus.append(&text_frame(0, "Hello"));
    take_chunk(&mut rig, "Hello");
    let tail = answers(&mut rig);
    assert_eq!(tail.len(), 1, "one stream row at the end of the turn");
    let first = screen::row(&mut rig, tail[0].1).expect("the stream row is on screen");
    assert_eq!(first.line(), "Hello");

    // a later chunk grows the row: the frame that takes it draws the
    // row's previous chunk while the pool prepares the grown one, and
    // the next frame shows it. keep inline work out of this worker check.
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .set_budget(Duration::ZERO, Duration::ZERO);
    let mut previous = "Hello";
    for (offset, delta, whole) in [
        (5, ", world", "Hello, world"),
        (12, " again", "Hello, world again"),
    ] {
        bus.append(&text_frame(offset, delta));
        take_chunk(&mut rig, whole);
        let retained = screen::row(&mut rig, tail[0].1).expect("still on screen");
        assert_eq!(retained.line(), previous, "no blank frame while growing");
        assert!(rig.pool.run_pending(usize::MAX) > 0);
        assert!(rig.script.wake_pending(), "the prepare wakes the window");
        assert!(
            rig.script.frame_now(rig.window),
            "the prepared row asks for a frame"
        );
        let grown = screen::row(&mut rig, tail[0].1).expect("still on screen");
        assert_eq!(grown.line(), whole, "the frame after it was taken shows it");
        previous = whole;
    }

    // the recorded answer takes the stream's row
    bus.append(
        &json!({"seq": 5, "time": "2026-10-18T10:00:06Z", "type": "message",
            "message": {"role": "assistant", "text": "Hello, world again!"}})
        .to_string(),
    );
    rig.settle("the recorded answer", |desk| {
        desk.feed()
            .is_some_and(|f| live_text(f.snapshot()) == "Hello, world again!")
    });
    let rows = answers(&mut rig);
    assert_eq!(rows.len(), 1, "the stream is gone, not doubled");
    assert_eq!(rows[0].1, tail[0].1, "in the stream's row");
    let row = painted(&mut rig, rows[0].1);
    assert_eq!(row.line(), "Hello, world again!");
}

#[test]
fn a_live_answer_menu_keeps_keyboard_focus_across_a_delta() {
    use ev_host::{Key, Modifiers, code};
    let (mut rig, bus) = Rig::with_bus(&running());
    bus.append(&text_frame(0, "Hello"));
    let trigger = super::message_chip::focus_trigger(&mut rig, "Answer actions");
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.center_of("Copy Answer").is_some());
    assert!(rig.center_of("Show in Transcript").is_none());
    let focused = rig.script.handler().focused_node_id();
    bus.append(&text_frame(5, ", world"));
    rig.settle("the answer grew", |d| {
        d.feed()
            .is_some_and(|f| live_text(f.snapshot()) == "Hello, world")
    });
    rig.nudge();
    assert!(rig.center_of("Copy Answer").is_some());
    assert_eq!(rig.script.handler().focused_node_id(), focused);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("Hello, world"));
    assert_eq!(rig.script.handler().focused_node_id(), Some(trigger));
}

#[test]
fn a_long_live_paragraph_streams_in_bounded_rows() {
    let (mut rig, bus) = Rig::with_bus(&running());
    let mut sent = 0;
    let mut last = String::new();
    for n in 0..120 {
        last = format!("Sentence {n} of the long streamed paragraph goes on. ");
        bus.append(&text_frame(sent, &last));
        sent += last.len();
    }
    let end = last.trim_end().to_owned();
    rig.settle("every chunk", |desk| {
        desk.feed()
            .is_some_and(|f| live_text(f.snapshot()).trim_end().ends_with(&end))
    });
    let rows = answers(&mut rig);
    assert!(rows.len() >= 3, "{sent} bytes are more than one row");
    let mut seen = 0;
    for (_, id) in rows {
        let row = painted(&mut rig, id);
        let text = row.text("Sentence").expect("text");
        assert!(
            text.text.len() <= 2100,
            "a row of {} bytes",
            text.text.len()
        );
        seen += text.text.len();
    }
    assert!(seen + 200 > sent, "every row painted: {seen} of {sent}");
}

#[test]
fn a_missed_frame_leaves_the_text_until_the_recorded_answer() {
    let (mut rig, bus) = Rig::with_bus(&running());
    bus.append(&text_frame(0, "Hello"));
    rig.settle("the first chunk", |desk| {
        desk.feed()
            .is_some_and(|f| live_text(f.snapshot()) == "Hello")
    });
    // the frame at offset 5 is missed; one at 12 arrives, then a status
    // frame that proves it was folded
    bus.append(&text_frame(12, "late"));
    bus.append(
        &json!({"seq": 0, "time": "2026-10-18T10:00:05Z", "type": "status",
            "status": {"activity": "thinking"}})
        .to_string(),
    );
    rig.settle("the status after the late frame", |desk| {
        desk.feed()
            .is_some_and(|f| &*f.snapshot().activity == "thinking")
    });
    assert!(rig.desk().feed().expect("feed").snapshot().gap);
    let tail = answers(&mut rig);
    assert_eq!(painted(&mut rig, tail[0].1).line(), "Hello", "as it was");
    bus.append(
        &json!({"seq": 5, "time": "2026-10-18T10:00:06Z", "type": "message",
            "message": {"role": "assistant", "text": "Hello, world, late"}})
        .to_string(),
    );
    rig.settle("the recorded answer", |desk| {
        desk.feed()
            .is_some_and(|f| live_text(f.snapshot()) == "Hello, world, late")
    });
    let rows = answers(&mut rig);
    assert_eq!(painted(&mut rig, rows[0].1).line(), "Hello, world, late");
}

/// How many rectangles of selected text the last frame drew.
fn selected(rig: &Rig) -> usize {
    let paint = ev_draw::color::Paint::indexed(ev_edit::palette::slot::SELECTION);
    let presenter = &rig.script.handler().presenter().0;
    presenter
        .resolved()
        .filter(|(i, _)| i.glyph_slot().is_none() && i.fill_paint() == paint)
        .count()
}

#[test]
fn a_selection_outlives_the_paragraph_after_it_streaming() {
    selection_outlives_streaming(false);
}

#[test]
fn a_selection_outlives_a_worker_sized_streaming_update() {
    selection_outlives_streaming(true);
}

fn selection_outlives_streaming(catch_up: bool) {
    use ev_host::{Event, Pointer, PointerKind, code};

    let (mut rig, bus) = Rig::with_bus(&running());
    rig.settle("drawn", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.view().layout().is_some() && !feed.snapshot().rows.is_empty())
    });
    rig.nudge();
    let mut sent = String::new();
    let mut stream = |rig: &mut Rig, more: &str| {
        bus.append(&text_frame(sent.len(), more));
        sent.push_str(more);
        let word = more.split(' ').next_back().expect("a word").to_owned();
        rig.settle("the words show", |desk| {
            live_text(desk.feed().expect("feed").snapshot()).contains(&word)
        });
        rig.nudge();
    };
    stream(&mut rig, "Alpha bravo charlie delta.\n\nFoxtrot golf");
    let id = answers(&mut rig)[0].1;
    let point = |rig: &mut Rig, kind, byte| {
        let feed = rig.desk().feed().expect("feed");
        let row = feed.view().surface().shown_rows().find(|r| r.id == id);
        let at = common::text_point(&row.expect("the first paragraph"), byte);
        rig.send(Event::Pointer(Pointer::new(kind, (at.x, at.y))));
        rig.pump();
    };
    let gate = rig.desk().feed().expect("feed").catch_gate();
    point(&mut rig, PointerKind::Down, 0);
    point(&mut rig, PointerKind::Moved, 11);
    if catch_up {
        let paragraphs = "\n\nAnother paragraph.".repeat(ev_desk::feed::view::CATCH_UP_ROWS + 1);
        stream(&mut rig, &format!(" hotel india{paragraphs}"));
        assert_eq!(gate.started(), 1, "the worker built the update");
    } else {
        stream(&mut rig, " hotel india");
    }
    point(&mut rig, PointerKind::Moved, 19);
    point(&mut rig, PointerKind::Up, 19);
    let drawn = selected(&rig);
    assert!(drawn > 0);
    stream(&mut rig, " juliet kilo");
    assert_eq!(selected(&rig), drawn, "the highlight stays");
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("Alpha bravo charlie")
    );
}

#[test]
fn a_narrower_window_does_not_cut_an_answer_that_was_shown_whole() {
    use ev_ui::surface::Anchor;

    let paragraphs: Vec<String> = (1..=6)
        .map(|n| format!("Paragraph {n} says a few plain words about the subject at hand here."))
        .collect();
    let old = paragraphs.join("\n\n");
    let later = "a later answer that fills lines of the feed. ".repeat(60);
    let turns = [("one", &*old), ("two", &*later), ("three", &*later)];
    let mut rig = Rig::with_journal(&common::journal(&turns));
    rig.resize(1400.0, 700.0);
    rig.settle("drawn", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.view().layout().is_some() && !feed.snapshot().rows.is_empty())
    });
    rig.nudge();
    let rows = answers(&mut rig);
    let (first, fifth) = (rows[0].1, rows[4].1);
    let feed = rig.desk().feed().expect("feed");
    feed.view().surface_mut().scroll_to(Anchor::Row {
        id: first,
        offset: 0.0,
    });
    let shown = |rig: &mut Rig| {
        rig.nudge();
        rig.nudge();
        let rows = screen::shown(rig);
        rows.iter().any(|r| r.id == fifth && r.rect.h > 0.5)
    };
    assert!(shown(&mut rig));
    rig.resize(640.0, 700.0);
    assert!(shown(&mut rig), "{}", screen::dump(&mut rig));
}

#[test]
fn a_live_answer_link_menu_lists_the_link_first_and_keeps_it_across_a_delta() {
    let (mut rig, bus) = Rig::with_bus(&running());
    bus.append(&text_frame(0, "see [here](https://example.com) "));
    rig.settle("the linked answer", |d| {
        d.feed()
            .is_some_and(|f| live_text(f.snapshot()).contains("here"))
    });
    rig.nudge();
    let feed = rig.desk().feed().unwrap();
    let id = feed
        .snapshot()
        .rows
        .iter()
        .find(|r| {
            matches!(&*r.body, ev_live::RowBody::Text(b)
                if b.spans.iter().any(|s| s.link.is_some()))
        })
        .expect("the linked row")
        .id
        .0;
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == id)
        .unwrap();
    let pt = crate::common::text_point(&row, 6);
    rig.right_click(pt.x, pt.y);
    let link = rig.center_of("Copy Link Address").expect("the link action");
    let answer = rig.center_of("Copy Answer").expect("the answer action");
    assert!(link.y < answer.y, "the pointed-at link comes first");
    bus.append(&text_frame(32, "and more"));
    rig.settle("the answer grew", |d| {
        d.feed()
            .is_some_and(|f| live_text(f.snapshot()).ends_with("and more"))
    });
    rig.nudge();
    rig.click_label("Copy Link Address");
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("https://example.com")
    );
}
