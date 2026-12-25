//! Tool calls as the window paints them: the verb by outcome, a call
//! skipped for new input, the output preview and its controls, the cap
//! of an expanded result, diffs and when they open, test runs, the plan,
//! subagents, groups and remote tools (`docs/desk.md`,
//! "Tool calls").

use std::fmt::Write as _;

use crate::common;

use common::Rig;
use common::events::{Journal, two_groups};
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
    calls_in("/w", calls, end)
}

fn calls_in(cwd: &str, calls: &[(&str, &str, Value, Value)], end: bool) -> String {
    let mut j = Journal::new(json!({"cwd": cwd}));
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
    // the verb is in the group title's ink, the hint in secondary ink
    let head = group_head(&mut rig);
    assert_eq!(verb(0).ink, head.texts[0].ink, "verb and group title");
    assert_eq!(verb(0).ink, Some(slot::TEXT));
    let hint = lines[0].text("./src/a.rs").expect("hint");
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
fn narrow_file_calls_keep_the_filename_line_and_nearest_parent() {
    let cwd = "/assistant/state";
    let root = "/workspaces/checkout-with-a-deliberately-long-directory-name";
    let src = format!("{root}/src/lib.rs");
    let tests = format!("{root}/tests/lib.rs");
    let literal = format!("{root}/src/report:123");
    let created = format!("{root}/src/new.rs");
    // Leave room for the full labels and counts at the feed's maximum width.
    let change_root = "/workspaces/checkout-with-a-long-name";
    let written = format!("{change_root}/src/write.rs");
    let edited = format!("{change_root}/src/report:123");
    let (edit_args, edit_result) = edit(&edited);
    let mut rig = Rig::with_journal(&calls_in(
        cwd,
        &[
            (
                "c1",
                "read_file",
                json!({"path": src, "start_line": 42}),
                json!({"text": "source output"}),
            ),
            (
                "c2",
                "read_file",
                json!({"path": tests, "start_line": 73}),
                json!({"text": "test output"}),
            ),
            (
                "c3",
                "read_file",
                json!({"path": format!("{cwd}/short.rs")}),
                json!({"text": "local"}),
            ),
            (
                "c4",
                "read_file",
                json!({"path": literal}),
                json!({"text": "literal"}),
            ),
            (
                "c5",
                "write_file",
                json!({"path": created}),
                json!({"text": "ok", "facts": {"edit": {"path": created, "created": true, "added": 2}}}),
            ),
            (
                "c6",
                "write_file",
                json!({"path": written}),
                json!({"text": "ok", "facts": {"edit": {"path": written, "added": 3, "removed": 2}}}),
            ),
            ("c7", "edit_file", edit_args, edit_result),
        ],
        true,
    ));
    let ids: Vec<_> = tools(&mut rig).into_iter().map(|(_, id)| id).collect();
    rig.resize(640.0, 800.0);
    assert_narrow_file_calls(&mut rig, &ids, &src);

    rig.resize(1400.0, 800.0);
    let wide = [
        format!("{src}:42"),
        format!("{tests}:73"),
        "./short.rs".into(),
        literal,
        created,
        written,
        format!("{edited}:11"),
    ];
    for (&id, hint) in ids.iter().zip(wide) {
        let row = painted(&mut rig, id);
        assert!(
            row.texts.iter().any(|t| t.text == hint && t.lines == 1),
            "expected {hint}, painted {}",
            row.line()
        );
    }
}

fn assert_narrow_file_calls(rig: &mut Rig, ids: &[u64], src: &str) {
    let expected = [
        ("Read", "…/src/lib.rs:42", &[][..]),
        ("Read", "…/tests/lib.rs:73", &[][..]),
        ("Read", "./short.rs", &[][..]),
        ("Read", "…/src/report:123", &[][..]),
        ("Created", "…/src/new.rs", &["+2"][..]),
        ("Wrote", "…/src/write.rs", &["+3", "-2"][..]),
        // The counts leave room for the filename and line, but not the marker.
        ("Edited", "report:123:11", &["+2", "-1"][..]),
    ];
    assert_eq!(ids.len(), expected.len());
    for (&id, (verb, hint, counts)) in ids.iter().zip(expected) {
        let row = painted(rig, id);
        assert!(row.texts.iter().any(|t| t.text == verb), "{}", row.line());
        let label = row
            .texts
            .iter()
            .find(|t| t.text == hint)
            .unwrap_or_else(|| panic!("expected {hint}, painted {}", row.line()));
        assert_eq!(label.lines, 1);
        let tolerance = 0.01;
        for t in &row.texts {
            assert!(
                t.x >= row.rect.x - tolerance
                    && t.x + t.width <= row.rect.x + row.rect.w + tolerance
                    && t.y >= row.rect.y - tolerance
                    && t.y + t.height <= row.rect.y + row.rect.h + tolerance,
                "{t:?} extends outside {:?}: {}",
                row.rect,
                row.line()
            );
        }
        let mut right = label.x + label.width;
        for count in counts {
            let t = row
                .texts
                .iter()
                .find(|t| t.text == *count)
                .unwrap_or_else(|| panic!("missing {count}: {}", row.line()));
            assert!(
                right <= t.x + tolerance,
                "overlap at {count}: {}",
                row.line()
            );
            right = t.x + t.width;
        }
    }

    let first = painted(rig, ids[0]);
    let label = first.text("…/src/lib.rs:42").expect("the label");
    rig.click(label.x + 3.0, label.y + 4.0);
    assert!(
        screen::shown(rig)
            .iter()
            .any(|row| row.has("source output"))
    );
    rig.key(
        ev_host::Key::char('c'),
        ev_host::Modifiers::META,
        ev_host::code::C,
    );
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(format!("Read {src}:42").as_str())
    );
    rig.click(label.x + 3.0, label.y + 4.0);
    assert!(
        !screen::shown(rig)
            .iter()
            .any(|row| row.has("source output"))
    );
}

#[test]
fn an_unnumbered_edit_infers_a_line_after_a_literal_colon_filename() {
    let path = "/workspaces/checkout-with-a-long-name/src/report:123";
    // With no facts.diff, Live builds a replacement diff from the call.
    let mut rig = Rig::with_journal(&calls(
        &[(
            "c1",
            "edit_file",
            json!({"path": path, "old_string": "old", "new_string": "new"}),
            json!({"text": "ok"}),
        )],
        true,
    ));
    let (at, id) = tools(&mut rig)[0];
    let feed = rig.desk().feed().expect("feed");
    let call = feed.row(at).expect("call row");
    let RowBody::Tool(tool) = &*call.body else {
        panic!("expected a tool row");
    };
    assert_eq!(&*tool.hint, path);
    assert_eq!(tool.path_hint_line, None, "Live did not supply the line");
    let after = feed.row(at + 1).expect("the row after the edit");
    assert!(matches!(&*after.body, RowBody::Diff(diff) if &*diff.path == path));

    let wide = format!("{path}:1");
    for (width, is_wide) in [(1400.0, true), (640.0, false)] {
        rig.resize(width, 800.0);
        let row = painted(&mut rig, id);
        let label = row
            .texts
            .iter()
            .find(|t| t.text.ends_with("report:123:1"))
            .unwrap_or_else(|| panic!("at {width}: painted {}", row.line()));
        assert_eq!(label.lines, 1);
        if is_wide {
            assert_eq!(label.text, wide);
        } else {
            assert!(label.text.len() < wide.len(), "{}", row.line());
        }
    }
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
fn the_plan_is_a_checklist_that_stays_open_after_its_turn() {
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
    // the whole turn: the same row, updated, still listing its steps
    let mut rig = Rig::with_journal(&all);
    let plans = rows_where(&mut rig, |b| matches!(b, RowBody::Plan(_)));
    assert_eq!(plans.len(), 1, "one row for every plan call");
    let row = painted(&mut rig, plans[0].1);
    assert!(row.has("Go module") && row.has("3/3"), "{}", row.line());
    assert!(row.has("write test"), "open after: {}", row.line());
    click_on(&mut rig, plans[0].1, Hit::Fold);
    assert!(!painted(&mut rig, plans[0].1).has("write test"));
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
fn group_folds_are_independent_and_a_long_one_opens_in_bounded_work() {
    let (mut rig, bus) = Rig::with_bus(&two_groups(256).text());
    let heads = rows_where(&mut rig, |body| matches!(body, RowBody::Group(_)));
    let calls = tools(&mut rig);
    assert_eq!(heads.len(), 2);
    let last_first = calls[255];
    let head = painted(&mut rig, heads[0].1);
    assert!(head.has("Read 256 files"), "{}", head.line());
    assert!(screen::row(&mut rig, calls[0].1).is_none());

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
    click_on(&mut rig, heads[0].1, Hit::Fold);
    let open = |rig: &mut Rig, at| rig.desk().feed().unwrap().fold_open(at);
    assert_eq!(open(&mut rig, heads[0].0), Some(true));
    assert_eq!(open(&mut rig, heads[1].0), Some(false));
    assert!(screen::row(&mut rig, calls[0].1).is_some());
    let added = prepares(&mut rig) - baseline;
    assert!(added < 64, "opening prepared {added} rows on the UI thread");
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
    assert!(screen::row(&mut rig, last_first.1).is_some_and(|row| row.has("last")));

    // an incoming event does not rebuild the reader's separate folds.
    let seq = rig.desk().feed().unwrap().snapshot().seq + 1;
    let event = json!({"seq": seq, "time": "2026-10-18T10:01:09Z", "type": "turn.start",
        "turn_start": {"id": "t3"}});
    bus.append(&event.to_string());
    rig.settle("the next turn arrives", |desk| {
        desk.feed().is_some_and(|feed| feed.snapshot().seq >= seq)
    });
    assert_eq!(open(&mut rig, heads[0].0), Some(true));
    assert_eq!(open(&mut rig, heads[1].0), Some(false));
}

#[test]
fn visible_output_copies_and_a_hidden_selection_cannot_be_reused() {
    use ev_host::{Event, Pointer, PointerKind, code};

    let mut rig = Rig::with_journal(&calls(
        &[(
            "c1",
            "read_file",
            json!({"path": "/w/a.txt"}),
            json!({"text": "Recorded test note 4."}),
        )],
        true,
    ));
    let control = tools(&mut rig)[0];
    let hidden = rows_where(&mut rig, |body| matches!(body, RowBody::Output(_)))[0];
    rig.desk().toggle_fold(control.0).expect("open the call");
    assert!(painted(&mut rig, hidden.1).has("Recorded test note 4."));
    let points = {
        let feed = rig.desk().feed().unwrap();
        let surface = feed.view().surface();
        let point = |byte| {
            let row = surface.shown_rows().find(|row| row.id == hidden.1).unwrap();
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
    rig.desk().toggle_fold(control.0).expect("close the call");
    rig.nudge();
    rig.script.host_mut().clipboard = None;
    rig.cmd('c', code::C);
    assert!(rig.script.host().clipboard.is_none());
}

#[test]
fn a_drag_over_the_cut_of_a_long_line_copies_it_whole() {
    // a command's preview ends at 1,600 bytes, here inside `e\u{301}`
    let line = format!("{}e\u{301}zthen", "a".repeat(1599));
    let result = json!({"id": "sh1", "running": false, "exit_code": 0, "output": line});
    let mut rig = Rig::with_journal(&calls(
        &[(
            "c1",
            "shell",
            json!({"action": "run", "command": "cat long"}),
            json!({"text": result.to_string(), "facts": {"shell": {"id": "sh1", "exit_code": 0}}}),
        )],
        true,
    ));
    rig.resize(1400.0, 1200.0);
    let call = tools(&mut rig)[0];
    rig.desk().toggle_fold(call.0).expect("open the call");
    rig.nudge();
    // the command's own row, then what it printed
    let pieces = rows_where(&mut rig, |body| matches!(body, RowBody::Output(_)))[1..].to_vec();
    click_on(&mut rig, pieces[0].1, Hit::ShowMore);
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
        let point = |index: usize, byte| {
            let row = surface
                .shown_rows()
                .find(|row| row.id == pieces[index].1)
                .unwrap();
            common::text_point(&row, byte)
        };
        (point(0, 1597), point(1, 3))
    };
    for (start, end) in [(left, right), (right, left)] {
        rig.drag_text(start, end);
        rig.cmd('c', ev_host::code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("aae\u{301}z"));
    }
}

#[test]
fn an_open_group_restores_by_its_recorded_row_id() {
    let journal = two_groups(3).text();
    let records = tempfile::tempdir().expect("records");
    let open = || {
        let (mut rig, _) = Rig::with_records(&journal, records.path());
        rig.settle("the journal is live", |desk| {
            desk.feed()
                .is_some_and(|feed| matches!(feed.snapshot().status, ev_live::Status::Live))
        });
        rig
    };
    let id = {
        let mut rig = open();
        let first = rows_where(&mut rig, |body| matches!(body, RowBody::Group(_)))[0];
        assert_eq!(rig.desk().toggle_fold(first.0), Some((first.1, true)));
        rig.nudge();
        rig.desk().shutdown();
        first.1
    };
    let mut rig = open();
    let controls = rows_where(&mut rig, |body| matches!(body, RowBody::Group(_)));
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
