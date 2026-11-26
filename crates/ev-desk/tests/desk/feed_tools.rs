//! Tool calls as the window paints them: the verb by outcome, a call
//! skipped for new input, the output preview and its controls, the cap
//! of an expanded result, diffs and when they open, test runs, the plan,
//! subagents, recalled memories and remote tools (`docs/ev-view/feed.md`,
//! "Tool calls").

use std::fmt::Write as _;

use crate::common;

use common::Rig;
use common::events::Journal;
use common::screen::{self, click_on, painted, rows_where};
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;
use ev_ui::slot;
use serde_json::{Value, json};

/// The journal of a protocol fixture.
fn fixture(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    std::fs::read_to_string(format!("{dir}/{name}.jsonl")).expect("fixture")
}

/// One turn of `calls`: each `(id, name, arguments, result)` is a call and,
/// when `result` is not null, its result message; the turn ends when
/// `end` is set.
fn calls(calls: &[(&str, &str, Value, Value)], end: bool) -> String {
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
    for (id, name, arguments, result) in calls {
        j.push(
            1,
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": name, "arguments": arguments}]}),
        );
        if !result.is_null() {
            let mut result = result.clone();
            result["role"] = json!("tool");
            result["tool_call_id"] = json!(id);
            j.push(2, "message", result);
        }
    }
    if end {
        j.push(3, "message", json!({"role": "assistant", "text": "done"}));
        j.push(4, "turn.end", json!({"id": "t1", "status": "done"}));
    }
    j.text()
}

/// The tool rows, `(index, id)`, in order.
fn tools(rig: &mut Rig) -> Vec<(usize, u64)> {
    rows_where(rig, |b| matches!(b, RowBody::Tool(_)))
}

fn group_head(rig: &mut Rig) -> screen::Shown {
    let id = rows_where(rig, |b| matches!(b, RowBody::Group(_)))[0].1;
    painted(rig, id)
}

#[test]
fn the_verb_follows_the_outcome_and_a_skipped_call_says_why() {
    let path = json!({"path": "/w/src/a.rs", "old": "a", "new": "b"});
    let mut rig = Rig::with_journal(&calls(
        &[
            ("c1", "edit_file", path.clone(), json!({"text": "ok"})),
            (
                "c2",
                "edit_file",
                path.clone(),
                json!({"text": "no such file", "failed": true}),
            ),
            (
                "c3",
                "edit_file",
                path.clone(),
                json!({"text": "x", "skipped": true}),
            ),
        ],
        true,
    ));
    let rows = tools(&mut rig);
    let lines: Vec<_> = rows.iter().map(|&(_, id)| painted(&mut rig, id)).collect();
    // the verb is the first text from the left
    let verb = |at: usize| {
        lines[at]
            .texts
            .iter()
            .min_by(|a, b| a.x.total_cmp(&b.x))
            .expect("texts")
            .clone()
    };
    assert_eq!(verb(0).text, "Edited", "{}", lines[0].line());
    assert_eq!(verb(1).text, "Attempted to edit", "{}", lines[1].line());
    assert_eq!(verb(2).text, "Skipped editing", "{}", lines[2].line());
    assert!(lines[0].has("./src/a.rs"), "the hint: {}", lines[0].line());
    // a failure says why in the failure color; a skip uses secondary text
    let failed = lines[1].text("no such file").expect("the reason");
    assert_eq!(failed.ink, Some(ev_desk::theme::slots::FAILED));
    assert_eq!(verb(1).ink, Some(ev_desk::theme::slots::FAILED));
    let skipped = lines[2].text("skipped for new input").expect("the reason");
    assert_eq!(skipped.ink, Some(slot::TEXT_DIM));
    // the verb is in the group title's ink, the hint in its tally's
    let head = group_head(&mut rig);
    assert_eq!(verb(0).ink, head.texts[0].ink, "verb and group title");
    assert_eq!(verb(0).ink, Some(slot::TEXT));
    let hint = lines[0].text("./src/a.rs").expect("hint");
    let tally = head.texts.last().expect("tally");
    assert_eq!(hint.ink, tally.ink, "hint and group tally: {}", head.line());
    assert_eq!(hint.ink, Some(slot::TEXT_DIM));

    // while it runs
    let mut rig = Rig::with_journal(&calls(&[("c1", "edit_file", path, Value::Null)], false));
    let id = tools(&mut rig)[0].1;
    let running = painted(&mut rig, id);
    assert!(
        running.texts.iter().any(|t| t.text == "Editing"),
        "{}",
        running.line()
    );
}

#[test]
fn a_long_result_previews_15_lines_and_opens_to_the_whole_and_back() {
    let text = (1..=200).fold(String::new(), |mut all, n| {
        let _ = writeln!(all, "line {n}");
        all
    });
    let mut rig = Rig::with_journal(&calls(
        &[(
            "c1",
            "read_file",
            json!({"path": "/w/a.txt"}),
            json!({"text": text}),
        )],
        true,
    ));
    let call = tools(&mut rig)[0].1;
    click_on(&mut rig, call, Hit::Fold);
    let outputs = rows_where(&mut rig, |b| matches!(b, RowBody::Output(_)));
    let first = painted(&mut rig, outputs[0].1);
    let block = first.text("line 1").expect("the preview");
    assert_eq!(block.lines, 15, "15 lines: {}", block.text);
    assert!(block.text.ends_with("line 15"), "{}", block.text);
    assert!(first.has("Show full output"), "{}", first.line());
    assert!(
        !screen::shown(&mut rig).iter().any(|s| s.has("line 16")),
        "nothing after the preview"
    );
    // the whole: every chunk, the last ends with "Show less"
    click_on(&mut rig, outputs[0].1, Hit::ShowMore);
    let outputs = rows_where(&mut rig, |b| matches!(b, RowBody::Output(_)));
    let last = painted(&mut rig, outputs.last().expect("chunks").1);
    assert!(last.has("line 200"), "{}", last.line());
    assert!(last.has("Show less"), "{}", last.line());
    click_on(&mut rig, outputs.last().expect("chunks").1, Hit::ShowMore);
    let first = painted(&mut rig, outputs[0].1);
    assert!(
        first.has("Show full output"),
        "folded again: {}",
        first.line()
    );
}

#[test]
fn an_expanded_result_stops_at_20000_bytes_and_says_how_many_remain() {
    // 30,000 bytes in lines of 100
    let line = format!("{}\n", "x".repeat(99));
    let text = line.repeat(300);
    let mut rig = Rig::with_journal(&calls(
        &[(
            "c1",
            "read_file",
            json!({"path": "/w/big.txt"}),
            json!({"text": text}),
        )],
        true,
    ));
    let call = tools(&mut rig)[0].1;
    click_on(&mut rig, call, Hit::Fold);
    let outputs = rows_where(&mut rig, |b| matches!(b, RowBody::Output(_)));
    click_on(&mut rig, outputs[0].1, Hit::ShowMore);
    let outputs = rows_where(&mut rig, |b| matches!(b, RowBody::Output(_)));
    let mut laid = 0;
    let mut note = None;
    for (_, id) in &outputs {
        let row = painted(&mut rig, *id);
        if let Some(block) = row.text("xxxx") {
            // the glyphs: a line of 99 may wrap, and newlines draw none
            laid += block.text.len();
        }
        if let Some(t) = row.text("more characters") {
            assert_eq!(t.ink, Some(slot::TEXT_DIM));
            note = Some(t.text.clone());
        }
    }
    assert!(
        (19_700..=20_000).contains(&laid),
        "{laid} characters of 30,000 laid out"
    );
    assert_eq!(
        note.as_deref(),
        // 29,999 bytes: the result loses its last newline
        Some("\u{2026} 9,999 more characters not shown"),
        "the count of what remains"
    );
}

fn edit(path: &str) -> (Value, Value) {
    (
        json!({"path": path, "old": "old", "new": "new one\nnew two"}),
        json!({"text": "ok", "facts": {
            "edit": {"path": path, "added": 2, "removed": 1},
            "diff": {"path": path, "hunks": [
                {"old_start": 10, "old_lines": 3, "new_start": 10, "new_lines": 4,
                 "lines": [" keep", "-old", "+new one", "+new two", " tail"]}]}}}),
    )
}

#[test]
fn a_diff_has_old_and_new_numbers_and_opens_when_the_file_is_in_the_sessions_directory() {
    let (inside, inside_result) = edit("/w/a.rs");
    let (outside, outside_result) = edit("/elsewhere/b.rs");
    let mut rig = Rig::with_journal(&calls(
        &[
            ("c1", "edit_file", inside, inside_result),
            ("c2", "edit_file", outside, outside_result),
        ],
        true,
    ));
    let diffs = rows_where(&mut rig, |b| matches!(b, RowBody::Diff(_)));
    assert_eq!(diffs.len(), 2);
    // the diff of the file inside is on screen without a click
    let open = painted(&mut rig, diffs[0].1);
    // line by line: the gutter's numbers and the code at the same top
    let gutter = open.text("10  10").expect("the numbers").clone();
    let code = open.text("keep").expect("the code").clone();
    let line_of = |placed: &screen::Placed, top: f32| {
        placed
            .rows
            .iter()
            .find(|(t, _)| (t - top).abs() < 1.0)
            .map(|(_, text)| text.trim_end().to_owned())
    };
    let pairs: Vec<(Option<String>, Option<String>)> = code
        .rows
        .iter()
        .map(|(top, text)| (line_of(&gutter, *top), Some(text.clone())))
        .collect();
    let want = [
        (" ", "@@ -10,3 +10,4 @@"),
        ("10  10", "keep"),
        ("11", "old"),
        ("    11", "new one"),
        ("    12", "new two"),
        ("12  13", "tail"),
    ];
    for ((numbers, text), (want_numbers, want_text)) in pairs.iter().zip(want) {
        assert_eq!(text.as_deref(), Some(want_text));
        assert_eq!(
            numbers.as_deref().map(str::trim_end),
            Some(want_numbers.trim_end()),
            "the numbers of {want_text:?}: {pairs:?}"
        );
    }
    // the call names where the change starts, once
    let first = tools(&mut rig)[0].1;
    let call = painted(&mut rig, first);
    let hint = call.text("./a.rs").expect("the path");
    assert_eq!(hint.text, "./a.rs:11", "{}", call.line());
    // the other starts closed: its rows are under a closed call
    let call = tools(&mut rig)[1].1;
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .reveal(call);
    rig.nudge();
    assert!(
        screen::row(&mut rig, diffs[1].1).is_none(),
        "the outside diff is folded"
    );
    click_on(&mut rig, call, Hit::Fold);
    assert!(painted(&mut rig, diffs[1].1).has("new two"));
}

#[test]
fn a_test_run_shows_its_count_a_row_per_file_and_case_and_the_failure_open() {
    let mut rig = Rig::with_journal(&fixture("tests"));
    let head = rows_where(&mut rig, |b| matches!(b, RowBody::Tests(_)))[0].1;
    assert_eq!(
        painted(&mut rig, head).texts[0].text,
        "Ran 3 tests, 1 failed"
    );
    let file = rows_where(&mut rig, |b| matches!(b, RowBody::TestFile(_)))[0].1;
    assert!(painted(&mut rig, file).has("example.com/calc"));
    let cases = rows_where(&mut rig, |b| matches!(b, RowBody::TestCase(_)));
    let cases: Vec<_> = cases.iter().map(|&(_, id)| painted(&mut rig, id)).collect();
    for name in ["TestAdd", "TestSub", "TestMul"] {
        assert!(cases.iter().any(|c| c.has(name)), "{name}: {cases:#?}");
    }
    let failed = cases.iter().find(|c| c.has("TestMul")).expect("TestMul");
    assert!(
        failed.has("Mul(2, 3) = 5, want 6"),
        "the failure starts open with its message: {}",
        failed.line()
    );
}

#[test]
fn the_plan_is_a_checklist_open_while_the_turn_runs_and_folded_after() {
    let all = fixture("plan");
    // the turn as it runs: up to the first plan's result
    let running: String = all.lines().take(6).collect::<Vec<_>>().join("\n");
    let mut rig = Rig::with_journal(&running);
    let plan = rows_where(&mut rig, |b| matches!(b, RowBody::Plan(_)))[0].1;
    let row = painted(&mut rig, plan);
    assert!(row.has("Go module") && row.has("0/3"), "{}", row.line());
    for step in ["write module", "write test", "run test"] {
        assert!(
            row.has(step),
            "{step} is listed while it runs: {}",
            row.line()
        );
    }
    // the whole turn: the same row, updated, folded to its title
    let mut rig = Rig::with_journal(&all);
    let plans = rows_where(&mut rig, |b| matches!(b, RowBody::Plan(_)));
    assert_eq!(plans.len(), 1, "one row for every plan call");
    let row = painted(&mut rig, plans[0].1);
    assert!(row.has("Go module") && row.has("3/3"), "{}", row.line());
    assert!(!row.has("write test"), "folded after: {}", row.line());
    click_on(&mut rig, plans[0].1, Hit::Fold);
    assert!(painted(&mut rig, plans[0].1).has("write test"));
}

#[test]
fn a_subagent_row_says_what_was_delegated_and_how_it_stands() {
    let mut rig = Rig::with_journal(&fixture("subagent"));
    let call = tools(&mut rig)
        .into_iter()
        .find(|&(index, _)| {
            matches!(&*rig.desk().feed().expect("feed").row(index).expect("row").body,
                RowBody::Tool(t) if &*t.name == "subagent")
        })
        .expect("the subagent call")
        .1;
    let line = painted(&mut rig, call);
    assert_eq!(line.texts[0].text, "Scheduled agent", "{}", line.line());
    assert!(line.has("xps \u{b7} Run `nproc`"), "{}", line.line());
    click_on(&mut rig, call, Hit::Fold);
    let child = rows_where(&mut rig, |b| matches!(b, RowBody::Child(_)))[0].1;
    let row = painted(&mut rig, child);
    assert!(
        row.has("Run `nproc` on this machine"),
        "the task: {}",
        row.line()
    );
    assert!(row.has("done \u{b7} xps"), "the status: {}", row.line());
    assert!(row.has("Open"), "{}", row.line());

    // a wait on an agent
    let mut rig = Rig::with_journal(&fixture("edge"));
    let wait = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Tool(t) if &*t.name == "subagent"),
    )[0]
    .1;
    let line = painted(&mut rig, wait);
    assert_eq!(line.texts[0].text, "Waited for", "{}", line.line());
    assert!(line.has("xps \u{b7} agent 5d78c9487205"), "{}", line.line());
}

#[test]
fn recalled_memories_show_the_facts_the_model_was_shown() {
    let mut rig = Rig::with_journal(&fixture("recall"));
    let memory = rows_where(&mut rig, |b| matches!(b, RowBody::Memory(_)))[0].1;
    let row = painted(&mut rig, memory);
    assert_eq!(row.texts[0].text, "Recalled 1 memory", "{}", row.line());
    let fact = rows_where(&mut rig, |b| matches!(b, RowBody::MemoryFact(_)))[0].1;
    let row = painted(&mut rig, fact);
    assert!(row.has("project"), "the fact's level: {}", row.line());
    assert!(row.has("Tests require UTC"), "the fact: {}", row.line());
    assert!(rig.rect_of("View more (1)").is_none());
}

#[test]
fn recall_disclosure_follows_the_last_visible_fact() {
    use ev_desk::staged_feed::{FeedWorld, journal};

    let journal = journal(FeedWorld::Recalls).text();
    let short = journal
        .lines()
        .map(|line| {
            let mut event: serde_json::Value = serde_json::from_str(line).unwrap();
            if let Some(facts) = event
                .pointer_mut("/message/memory/facts")
                .and_then(serde_json::Value::as_array_mut)
            {
                facts.truncate(4);
            }
            event.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = Rig::with_journal(&short);
    let control = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryMore(_)))[0];
    let facts = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryFact(_)));
    screen::reveal(&mut rig, control.1);
    let third = screen::row(&mut rig, facts[2].1).unwrap().rect;
    let more = rig.rect_of("View more (1)").unwrap();
    assert!(more.1 >= third.y + third.h);
    rig.click(more.0 + more.2 / 2.0, more.1 + more.3 / 2.0);
    let fourth = screen::row(&mut rig, facts[3].1).unwrap();
    let text = fourth.text("Recorded test note 4.").unwrap();
    let bottom_line = text.y + text.rows.last().unwrap().0;
    let less = rig.rect_of("View less").unwrap();
    assert!(less.1 > bottom_line, "{less:?} precedes {text:?}");
}

#[test]
fn recall_disclosures_are_independent_and_preserve_historical_text() {
    use ev_desk::staged_feed::{FeedWorld, journal};
    use ev_host::{Key, Modifiers};

    let (mut rig, bus) = Rig::with_bus(&journal(FeedWorld::Recalls).text());
    let heads = rows_where(&mut rig, |body| matches!(body, RowBody::Memory(_)));
    let controls = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryMore(_)));
    let facts = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryFact(_)));
    assert_eq!(heads.len(), 2);
    assert_eq!(controls.len(), 2);
    let first_hidden = facts[3];
    let last_first = facts
        .iter()
        .take_while(|(at, _)| *at < heads[1].0)
        .last()
        .unwrap();
    let head = painted(&mut rig, heads[0].1);
    assert!(head.has("Recalled 256 memories"));
    assert!(head.has("13 other memories available"));
    assert!(screen::row(&mut rig, first_hidden.1).is_none());

    screen::reveal(&mut rig, controls[0].1);
    let prepares = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .stats()
            .prepares_inline
    };
    let baseline = prepares(&mut rig);
    let before = rig
        .rect_of("View more (253)")
        .expect("disclosure is a button");
    rig.click(before.0 + before.2 / 2.0, before.1 + before.3 / 2.0);
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[0].0),
        Some(true)
    );
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[1].0),
        Some(false)
    );
    assert!(screen::row_with(&mut rig, "Recorded test note 4.").is_some());
    let added = prepares(&mut rig) - baseline;
    assert!(added < 64, "opening prepared {added} rows on the UI thread");
    assert!(
        screen::row(&mut rig, last_first.1).is_none(),
        "the long tail stays out of view"
    );
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Row {
            id: last_first.1,
            offset: 0.0,
        });
    rig.nudge();
    assert!(screen::row(&mut rig, last_first.1).is_some_and(|row| row.has("Final recorded byte.")));

    // an incoming event does not rebuild the reader's separate folds.
    bus.append(
        r#"{"seq":8,"time":"2026-10-18T10:00:08Z","type":"turn.start","turn_start":{"id":"t2"}}"#,
    );
    rig.settle("the next turn arrives", |desk| {
        desk.feed().is_some_and(|feed| feed.snapshot().seq >= 8)
    });
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[0].0),
        Some(true)
    );
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[1].0),
        Some(false)
    );

    screen::reveal(&mut rig, last_first.1);
    let button = rig.rect_of("View less").expect("expanded disclosure");
    rig.click(button.0 + button.2 / 2.0, button.1 + button.3 / 2.0);
    rig.rect_of("View more (253)")
        .expect("collapse keeps the preview button visible");
    // Keyboard activation works without tabbing back to the preview control.
    rig.key(Key::Enter, Modifiers::NONE, 0);
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[0].0),
        Some(true)
    );

    screen::reveal(&mut rig, last_first.1);
    let before = rig.rect_of("View less").expect("expanded disclosure");
    rig.click(before.0 + before.2 / 2.0, before.1 + before.3 / 2.0);
    assert!(screen::row(&mut rig, first_hidden.1).is_none());
    rig.rect_of("View more (253)")
        .expect("collapse keeps the button visible");
}

#[test]
fn a_delayed_recall_collapse_does_not_steal_composer_focus() {
    use ev_desk::staged_feed::{FeedWorld, journal};
    use ev_host::{Button, Event, Pointer, PointerKind};

    let mut rig = Rig::with_journal(&journal(FeedWorld::Recalls).text());
    let control = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryMore(_)))[0];
    let turn = rows_where(&mut rig, |body| matches!(body, RowBody::Turn(_)))[0];
    let second = rows_where(&mut rig, |body| matches!(body, RowBody::Memory(_)))[1].0;
    let last = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryFact(_)))
        .into_iter()
        .take_while(|(at, _)| *at < second)
        .last()
        .unwrap();
    rig.desk().toggle_fold(control.0).unwrap();
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Row {
            id: last.1,
            offset: 0.0,
        });
    rig.nudge();
    let (x, y, w, h) = rig.rect_of("View less").unwrap();
    let point = (x + w / 2.0, y + h / 2.0);
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Down, point)
            .with_button(Button::Left)
            .with_clicks(1),
    ));
    rig.pump();
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Up, point)
            .with_button(Button::Left)
            .with_clicks(1),
    ));
    rig.script.frame_now(rig.window);
    assert_eq!(rig.desk().feed().unwrap().fold_open(control.0), Some(false));
    // Clip the preview before its control can be declared again.
    rig.desk().toggle_fold(turn.0).unwrap();
    rig.nudge();
    assert!(rig.rect_of("View more (253)").is_none());
    let composer = rig.composer_rect();
    rig.click(composer.x + composer.w / 2.0, composer.y + composer.h / 2.0);
    let focus = rig.script.handler().focused_node_id().unwrap();
    screen::reveal(&mut rig, control.1);
    assert!(rig.rect_of("View more (253)").is_some());
    assert_eq!(rig.script.handler().focused_node_id(), Some(focus));
}

#[test]
fn visible_recalled_facts_copy_and_hidden_selection_cannot_be_reused() {
    use ev_desk::staged_feed::{FeedWorld, journal};
    use ev_host::{Event, Pointer, PointerKind, code};

    let mut rig = Rig::with_journal(&journal(FeedWorld::Recalls).text());
    let control = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryMore(_)))[0];
    let first_hidden = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryFact(_)))[3];
    rig.desk()
        .toggle_fold(control.0)
        .expect("expand first recall");
    let fact = painted(&mut rig, first_hidden.1);
    assert!(fact.has("Recorded test note 4."));
    let points = {
        let feed = rig.desk().feed().unwrap();
        let surface = feed.view().surface();
        let point = |byte| {
            let row = surface
                .shown_rows()
                .find(|row| row.id == first_hidden.1)
                .unwrap();
            common::text_point(&row, byte)
        };
        (point(0), point(18))
    };
    rig.drag_text(points.0, points.1);
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("Recorded test note")
    );

    // Move off the feed without moving keyboard focus. The fallback copy
    // under the pointer must not obscure what the selection itself does.
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (10.0, 12.0),
    )));
    rig.desk()
        .toggle_fold(control.0)
        .expect("collapse first recall");
    rig.nudge();
    rig.script.host_mut().clipboard = None;
    rig.cmd('c', code::C);
    assert!(rig.script.host().clipboard.is_none());
}

#[test]
fn recall_drag_copy_keeps_a_grapheme_at_a_piece_boundary() {
    let prefix = "a".repeat(1199);
    let mut journal = Journal::new(json!({}));
    journal.push(1, "turn.start", json!({"id": "t1"}));
    journal.push(
        2,
        "message",
        json!({
            "role": "user",
            "text": "[ev memory] Recorded synthetic fact.",
            "memory": {"facts": [{
                "id": "memory-1",
                "level": "project",
                "text": format!("{prefix}e\u{301}zthen"),
            }]},
        }),
    );
    journal.push(
        3,
        "message",
        json!({"role": "user", "text": "Review the changes."}),
    );

    let mut rig = Rig::with_journal(&journal.text());
    rig.resize(1400.0, 1200.0);
    let pieces = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryFact(_)));
    assert_eq!(pieces.len(), 2);
    rig.settle("both pieces are painted", |desk| {
        let surface = desk.feed().unwrap().view().surface();
        pieces.iter().all(|(_, id)| {
            surface
                .shown_rows()
                .any(|row| row.id == *id && row.chunk.is_some())
        })
    });
    let (left, right) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let piece = |index: usize, expected| {
            let row = surface
                .shown_rows()
                .find(|row| row.id == pieces[index].1)
                .unwrap();
            let text = row
                .chunk
                .unwrap()
                .texts()
                .iter()
                .find(|t| t.selection_start == Some(0))
                .unwrap();
            assert_eq!(text.shaped.source(), Some(expected));
            row
        };
        (
            common::text_point(&piece(0, prefix.as_str()), 1197),
            common::text_point(&piece(1, "e\u{301}zthen"), 4),
        )
    };
    for (start, end) in [(left, right), (right, left)] {
        rig.drag_text(start, end);
        rig.cmd('c', ev_host::code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("aae\u{301}z"));
    }
}

#[test]
fn an_open_recall_restores_by_its_recorded_row_id() {
    use ev_desk::staged_feed::{FeedWorld, journal};

    let journal = journal(FeedWorld::Recalls).text();
    let records = tempfile::tempdir().expect("records");
    let open = || {
        let (mut rig, _) = Rig::with_records(&journal, records.path());
        rig.settle("recall journal is live", |desk| {
            desk.feed()
                .is_some_and(|feed| matches!(feed.snapshot().status, ev_live::Status::Live))
        });
        rig
    };
    let id = {
        let mut rig = open();
        let first = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryMore(_)))[0];
        assert_eq!(rig.desk().toggle_fold(first.0), Some((first.1, true)));
        rig.nudge();
        rig.desk().shutdown();
        first.1
    };
    let mut rig = open();
    let controls = rows_where(&mut rig, |body| matches!(body, RowBody::MemoryMore(_)));
    assert_eq!(controls[0].1, id);
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[0].0),
        Some(true)
    );
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(controls[1].0),
        Some(false)
    );
}

#[test]
fn a_remote_tool_reads_tool_on_server_and_the_mcp_tools_have_their_labels() {
    let mut rig = Rig::with_journal(&calls(
        &[
            (
                "c1",
                "mcp__github__create_issue",
                json!({"title": "x"}),
                json!({"text": "ok"}),
            ),
            (
                "c2",
                "mcp_search",
                json!({"query": "issues"}),
                json!({"text": "ok"}),
            ),
            (
                "c3",
                "mcp_select_tool",
                json!({"tool": "create_issue", "server": "github"}),
                json!({"text": "ok"}),
            ),
        ],
        true,
    ));
    let lines: Vec<_> = tools(&mut rig)
        .iter()
        .map(|&(_, id)| painted(&mut rig, id).line())
        .collect();
    assert!(lines[0].contains("create_issue on github"), "{lines:#?}");
    assert!(lines[1].contains("Searched tools | issues"), "{lines:#?}");
    assert!(
        lines[2].contains("Selected | create_issue on github"),
        "{lines:#?}"
    );
}
