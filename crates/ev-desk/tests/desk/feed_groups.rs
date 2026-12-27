//! Activity groups and thinking rows as the window paints them: when a
//! run of calls folds under a header, what ends it, the header's label,
//! preview, failures, changes and time, and a thought's head, closed by
//! default (`docs/desk.md`, "Activity groups" and "Thinking
//! rows").

use crate::common;

use common::Rig;
use common::events::Journal;
use common::screen::{self, click_on, painted, rows_where};
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;
use serde_json::{Value, json};

/// A turn's opening: its input, its start and the prompt.
fn open_turn(j: &mut Journal) {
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
}

fn end_turn(j: &mut Journal) {
    j.push(50, "message", json!({"role": "assistant", "text": "done"}));
    j.push(51, "turn.end", json!({"id": "t1", "status": "done"}));
}

fn shell(j: &mut Journal, secs: u32, id: &str, command: &str, exit: i64, run: Option<(&str, u64)>) {
    let mut result = json!({"text": "ok", "facts": {"shell": {"id": "", "exit_code": exit}}});
    if let Some((start, ms)) = run {
        result["run"] = json!({"start": start, "duration_ms": ms});
    }
    j.call(secs, id, "shell", json!({"command": command}), result);
}

fn think(j: &mut Journal, segment: &str, text: &str, end: Option<Value>) {
    j.push(
        1,
        "thinking",
        json!({"op": "delta", "turn": "t1", "segment": segment, "delta": text}),
    );
    if let Some(mut end) = end {
        end["op"] = json!("end");
        end["turn"] = json!("t1");
        end["segment"] = json!(segment);
        for flag in ["truncated", "interrupted"] {
            if end.get(flag).is_none() {
                end[flag] = json!(false);
            }
        }
        j.push(2, "thinking", end);
    }
}

/// The painted group headers, in order.
fn heads(rig: &mut Rig) -> Vec<screen::Shown> {
    rows_where(rig, |b| matches!(b, RowBody::Group(_)))
        .into_iter()
        .map(|(_, id)| painted(rig, id))
        .collect()
}

#[test]
fn a_plan_and_session_send_join_work_but_prose_ends_the_run() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    // one call alone: no header
    shell(&mut j, 1, "a", "ls", 0, None);
    j.push(
        2,
        "message",
        json!({"role": "assistant", "text": "between"}),
    );
    shell(&mut j, 3, "b", "pwd", 0, None);
    shell(&mut j, 4, "c", "date", 0, None);
    // The checklist sits inside the group without splitting the run.
    j.call(
        5,
        "p",
        "plan",
        json!({"title": "T", "steps": [{"text": "s", "status": "in_progress"}]}),
        json!({"text": "ok", "facts": {"plan": {"title": "T", "steps": [{"text": "s", "status": "in_progress"}]}}}),
    );
    shell(&mut j, 6, "d", "whoami", 0, None);
    shell(&mut j, 7, "e", "uname", 0, None);
    // outgoing mail joins the same run as the surrounding commands
    j.call(
        8,
        "s",
        "session_send",
        json!({"recipients": [{"session": "abcdef0123456789"}], "text": "hi"}),
        json!({"text": "sent"}),
    );
    shell(&mut j, 9, "f", "id", 0, None);
    end_turn(&mut j);
    let mut rig = Rig::with_journal(&j.text());
    let heads = heads(&mut rig);
    let labels: Vec<String> = heads.iter().map(|h| h.texts[0].text.clone()).collect();
    assert_eq!(
        labels,
        ["Ran 5 commands, updated the plan, used a tool"],
        "{heads:#?}"
    );
    // only the call before the prose stays outside the fold
    let calls = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)));
    let lone = painted(&mut rig, calls[0].1);
    assert!(
        screen::shown(&mut rig)
            .iter()
            .all(|r| !r.has("pwd") && !r.has("whoami"))
    );
    let first = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[0].1;
    let plan = rows_where(&mut rig, |b| matches!(b, RowBody::Plan(_)))[0].1;
    let mail = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Tool(t) if &*t.name == "session_send"),
    )[0]
    .1;
    let after_mail = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Tool(t) if &*t.name == "shell" && &*t.hint == "id"),
    )[0]
    .1;
    assert!(screen::row(&mut rig, plan).is_none());
    assert!(screen::row(&mut rig, mail).is_none());
    assert!(screen::row(&mut rig, after_mail).is_none());
    click_on(&mut rig, first, Hit::Fold);
    assert!(screen::row(&mut rig, mail).is_some());
    assert!(screen::row(&mut rig, after_mail).is_some());
    assert!(screen::shown(&mut rig).iter().any(|r| r.has("whoami")));
    let grouped = painted(&mut rig, calls[1].1);
    let checklist = screen::row(&mut rig, plan).expect("checklist revealed by the group");
    assert_eq!(checklist.texts[0].x, grouped.texts[0].x);
    assert!(lone.has("ls") && grouped.has("pwd"));
    assert!(
        grouped.texts[0].x > lone.texts[0].x
            || grouped.text("pwd").unwrap().x > lone.text("ls").unwrap().x,
        "a grouped call is a level in"
    );
}

#[test]
fn merged_shell_reports_count_as_calls_but_a_diff_does_not() {
    // one process and the two polls merged into it
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    let all = std::fs::read_to_string(format!("{dir}/continuous-shell.jsonl")).expect("fixture");
    let first: String = all.lines().take(12).collect::<Vec<_>>().join("\n");
    let mut rig = Rig::with_journal(&first);
    // The explanation between the polls separates the first two calls
    // from the last one. The first two share one process surface.
    let groups = heads(&mut rig);
    assert_eq!(groups.len(), 1);
    let group = groups[0].id;
    let tools: Vec<_> = rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .filter(|r| r.depth <= 2 && matches!(&*r.body, RowBody::Tool(_)))
        .map(|r| r.id.0)
        .collect();
    assert_eq!(tools.len(), 1);
    assert!(groups[0].has("Ran a command, made a shell control call"));
    assert!(screen::row(&mut rig, tools[0]).is_none());
    click_on(&mut rig, group, Hit::Fold);
    assert!(screen::row(&mut rig, tools[0]).is_some_and(|r| r.has("cargo test")));
    // one edit and its diff
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    j.call(
        1,
        "e",
        "edit_file",
        json!({"path": "/w/a.rs"}),
        json!({"text": "ok", "facts": {"diff": {"path": "/w/a.rs", "hunks": [
            {"old_start": 1, "old_lines": 1, "new_start": 1, "new_lines": 1, "lines": ["-a", "+b"]}]}}}),
    );
    end_turn(&mut j);
    let mut rig = Rig::with_journal(&j.text());
    assert!(heads(&mut rig).is_empty(), "a diff is not an item");
}

#[test]
fn a_headers_label_says_what_ran_in_one_sentence() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    j.call(
        1,
        "w",
        "skill",
        json!({"name": "review"}),
        json!({"text": "ok"}),
    );
    j.call(
        1,
        "f",
        "browser",
        json!({"action": "navigate", "url": "https://example.com"}),
        json!({"text": "ok"}),
    );
    j.push(2, "message", json!({"role": "assistant", "text": "one"}));
    think(&mut j, "s0", "first", Some(json!({"duration_ms": 2500})));
    shell(&mut j, 3, "a", "ls", 0, None);
    j.call(
        4,
        "r",
        "read_file",
        json!({"path": "/w/a"}),
        json!({"text": "x"}),
    );
    j.push(5, "message", json!({"role": "assistant", "text": "two"}));
    think(&mut j, "s1", "only", Some(json!({"duration_ms": 1000})));
    think(&mut j, "s2", "thoughts", Some(json!({"duration_ms": 1000})));
    end_turn(&mut j);
    let mut rig = Rig::with_journal(&j.text());
    let heads = heads(&mut rig);
    let lines: Vec<String> = heads.iter().map(screen::Shown::line).collect();
    assert_eq!(lines.len(), 3, "{lines:#?}");
    // one sentence each, as the iOS app's tool groups say it
    assert!(
        lines[0].starts_with("Loaded a skill, used the browser"),
        "{lines:#?}"
    );
    assert!(
        lines[1].starts_with("Ran a command, read a file"),
        "{lines:#?}"
    );
    assert!(lines[2].starts_with("2 thoughts"), "{lines:#?}");
}

#[test]
fn a_header_counts_failures_and_the_time_from_first_start_to_last_end() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    j.call(
        1,
        "e",
        "edit_file",
        json!({"path": "/elsewhere/a"}),
        json!({"text": "ok", "facts": {"edit": {"path": "/elsewhere/a", "added": 5, "removed": 2}},
            "run": {"start": "2026-11-01T12:00:10Z", "duration_ms": 1500}}),
    );
    shell(
        &mut j,
        2,
        "c",
        "false",
        1,
        Some(("2026-11-01T12:00:20Z", 500)),
    );
    end_turn(&mut j);
    let mut rig = Rig::with_journal(&j.text());
    let head = &heads(&mut rig)[0];
    assert_eq!(
        head.texts[0].text,
        "Made an edit, ran a command",
        "{}",
        head.line()
    );
    for part in ["1 call failed", "10s"] {
        assert!(head.has(part), "{part:?}: {}", head.line());
    }
    // the turn's files say what changed once it is over
    assert!(!head.has("+5"), "{}", head.line());
    let failed = head.text("1 call failed").expect("failures");
    assert_eq!(failed.ink, Some(ev_desk::theme::slots::FAILED));
}

#[test]
fn a_running_header_previews_its_last_call_and_a_done_one_its_tally() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    shell(&mut j, 1, "a", "cargo build", 0, None);
    // the second has no result yet
    j.call(
        2,
        "b",
        "shell",
        json!({"command": "cargo test --all"}),
        Value::Null,
    );
    let running = j.text();
    let (mut rig, bus) = Rig::with_bus(&running);
    let head = &heads(&mut rig)[0];
    assert!(
        head.has("cargo test --all"),
        "the live call: {}",
        head.line()
    );
    assert!(!head.has("2 commands |  2 commands"));
    // its result arrives: the tally
    bus.append(
        &json!({"seq": 8, "time": "2026-10-18T10:00:03Z", "type": "message",
            "message": {"role": "tool", "tool_call_id": "b", "text": "ok",
                "facts": {"shell": {"id": "", "exit_code": 0}}}})
        .to_string(),
    );
    rig.settle("the result", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().events >= 8)
    });
    let head = &heads(&mut rig)[0];
    assert!(!head.has("cargo test --all"), "{}", head.line());
}

#[test]
fn a_thought_is_closed_by_default_and_says_how_it_went() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    think(
        &mut j,
        "s0",
        "three seconds of thought",
        Some(json!({"duration_ms": 3200})),
    );
    shell(&mut j, 3, "a", "ls", 0, None);
    think(
        &mut j,
        "s1",
        "a quick one",
        Some(json!({"duration_ms": 450})),
    );
    shell(&mut j, 4, "b", "pwd", 0, None);
    think(&mut j, "s2", "no time", Some(json!({})));
    shell(&mut j, 5, "c", "id", 0, None);
    think(&mut j, "s3", "cut", Some(json!({"interrupted": true})));
    shell(&mut j, 6, "d", "date", 0, None);
    think(
        &mut j,
        "s4",
        "long",
        Some(json!({"duration_ms": 5000, "truncated": true})),
    );
    shell(&mut j, 7, "e", "uname", 0, None);
    think(&mut j, "s5", "still going", None);
    let (mut rig, bus) = Rig::with_bus(&j.text());
    let thoughts = rows_where(&mut rig, |b| matches!(b, RowBody::Thinking(_)));
    let painted_thoughts: Vec<_> = thoughts
        .iter()
        .map(|&(_, id)| painted(&mut rig, id))
        .collect();
    let lines: Vec<_> = painted_thoughts
        .iter()
        .map(super::common::screen::Shown::line)
        .collect();
    assert_eq!(
        lines,
        [
            "Thought for 3s",
            "Thought",
            "Thought",
            "Thought (interrupted)",
            "Thought for 5s | (capture limit reached)",
            "Thinking...",
        ]
    );
    let live = &painted_thoughts[5];
    let label_x = live.texts[0].x - live.rect.x;
    j.push(
        8,
        "thinking",
        json!({"op": "end", "turn": "t1", "segment": "s5", "duration_ms": 2000,
            "truncated": false, "interrupted": false}),
    );
    let journal = j.text();
    bus.append(journal.lines().last().unwrap());
    let events = journal.lines().count() as u64;
    rig.settle("the last thought ends", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().events >= events)
    });
    let done = painted(&mut rig, live.id);
    assert_eq!(done.line(), "Thought for 2s");
    assert_eq!(done.texts[0].x - done.rect.x, label_x);
    // closed: its text is not on screen until a click opens it
    let text_shown = |rig: &mut Rig| {
        screen::shown(rig)
            .iter()
            .any(|s| s.has("three seconds of thought"))
    };
    assert!(!text_shown(&mut rig), "closed by default");
    click_on(&mut rig, thoughts[0].1, Hit::Fold);
    assert!(text_shown(&mut rig), "a click opens it");
}

#[test]
fn a_thought_previews_only_its_recorded_summary_in_the_available_width() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    think(&mut j, "legacy", "unlabelled fixture text", Some(json!({})));
    j.push(
        2,
        "reasoning",
        json!({"turn":"t1", "duration_ms":600, "text":"Unrelated summary"}),
    );
    shell(&mut j, 3, "a", "ls", 0, None);
    let title = "Preparing the fixture and comparing both presentation widths";
    let summary = format!("**{title}**\n\nA separate detail stays in the disclosure.");
    let streamed = format!("\n{summary}\n");
    think(&mut j, "summary", &streamed, Some(json!({})));
    let (mut rig, bus) = Rig::with_bus(&j.text());
    let thoughts = rows_where(&mut rig, |b| matches!(b, RowBody::Thinking(_)));
    let [(_, legacy), (_, summarized)] = *thoughts.as_slice() else {
        panic!("expected two thoughts: {thoughts:?}");
    };
    rig.resize(1000.0, 720.0);
    assert_eq!(painted(&mut rig, legacy).line(), "Thought");
    let before = painted(&mut rig, summarized);
    assert_eq!(before.line(), "Thought");
    j.push(
        4,
        "reasoning",
        json!({"turn":"t1", "duration_ms":900, "text":summary}),
    );
    let journal = j.text();
    bus.append(journal.lines().last().unwrap());
    let events = journal.lines().count() as u64;
    rig.settle("recorded summary arrived", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().events >= events)
    });
    let wide = painted(&mut rig, summarized);
    assert_eq!(before.rect.h, wide.rect.h);
    assert_eq!(wide.line(), format!("{title}…"));
    let snippet = &wide.texts[0];
    assert_eq!(snippet.ink, Some(ev_ui::slot::TEXT_DIM));
    assert_eq!(snippet.x - wide.rect.x, before.texts[0].x - before.rect.x);

    rig.resize(470.0, 720.0);
    let narrow = painted(&mut rig, summarized);
    let snippet = &narrow.texts[0];
    let prefix = snippet
        .text
        .strip_suffix('\u{2026}')
        .expect("truncated summary");
    assert_ne!(prefix, "");
    assert!(
        title.starts_with(prefix) && prefix.len() < title.len(),
        "{}",
        narrow.line()
    );
    assert!(snippet.x + snippet.width <= narrow.rect.x + narrow.rect.w);
    assert_eq!(narrow.rect.h, wide.rect.h);
    rig.resize(1000.0, 720.0);
    assert!(
        screen::shown(&mut rig)
            .iter()
            .all(|row| !row.has("A separate detail"))
    );
    click_on(&mut rig, summarized, Hit::Fold);
    let expanded = painted(&mut rig, summarized);
    assert_eq!(
        expanded.line(),
        wide.line(),
        "the preview stays in the header"
    );
    assert_eq!(expanded.rect.h, wide.rect.h);
    let shown = screen::shown(&mut rig);
    assert!(
        shown
            .iter()
            .any(|row| row.id != summarized && row.has(title))
    );
    assert!(shown.iter().any(|row| row.has("A separate detail")));
    click_on(&mut rig, summarized, Hit::Fold);
    assert_eq!(painted(&mut rig, summarized).line(), wide.line());
}

#[test]
fn a_long_summary_preserves_the_capture_limit_warning() {
    const LIMIT: &str = "(capture limit reached)";
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    let summary = "Preparing the fixture and checking a long line of output. ".repeat(10);
    let summary = summary.trim_end();
    think(
        &mut j,
        "summary",
        summary,
        Some(json!({"duration_ms": 3200, "truncated": true})),
    );
    let (mut rig, bus) = Rig::with_bus(&j.text());
    rig.resize(1000.0, 720.0);
    let id = rows_where(&mut rig, |body| matches!(body, RowBody::Thinking(_)))[0].1;
    assert!(painted(&mut rig, id).has(LIMIT));
    j.push(
        4,
        "reasoning",
        json!({"turn":"t1","duration_ms":3200,"text":summary}),
    );
    let journal = j.text();
    bus.append(journal.lines().last().unwrap());
    let events = journal.lines().count() as u64;
    rig.settle("recorded truncated summary arrived", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().events >= events)
    });
    let row = painted(&mut rig, id);
    let [title, warning] = row.texts.as_slice() else {
        panic!("{}", row.line())
    };
    assert!(title.text.starts_with("Preparing"), "{}", row.line());
    assert!(title.text.ends_with('…'), "{}", row.line());
    assert_eq!(warning.text, LIMIT);
    assert!(title.x + title.width <= warning.x);
    assert!(warning.x + warning.width <= row.rect.x + row.rect.w);
}

#[test]
fn a_second_summary_cannot_claim_the_previous_thought() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    think(&mut j, "previous", "Prior summary fixture", Some(json!({})));
    j.push(
        3,
        "reasoning",
        json!({"turn":"t1","duration_ms":900,"text":"Different summary"}),
    );
    let (mut warm, bus) = Rig::with_bus(&j.text());
    let id = rows_where(&mut warm, |b| matches!(b, RowBody::Thinking(_)))[0].1;
    assert_eq!(painted(&mut warm, id).line(), "Thought");

    j.push(
        4,
        "reasoning",
        json!({"turn":"t1","duration_ms":900,"text":"Prior summary fixture"}),
    );
    let journal = j.text();
    bus.append(journal.lines().last().unwrap());
    warm.settle("second summary arrived", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().events >= journal.lines().count() as u64)
    });
    let mut cold = Rig::with_journal(&journal);
    for rig in [&mut warm, &mut cold] {
        assert_eq!(painted(rig, id).line(), "Thought");
    }
}

#[test]
fn a_group_that_forms_around_an_opened_call_is_open() {
    let mut j = Journal::new(json!({}));
    open_turn(&mut j);
    j.call(
        1,
        "a",
        "shell",
        json!({"command": "ls"}),
        json!({"text": "uniqueoutput"}),
    );
    let (mut rig, bus) = Rig::with_bus(&j.text());
    rig.settle("drawn", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.view().layout().is_some() && !feed.snapshot().rows.is_empty())
    });
    rig.nudge();
    let mut call = |rig: &mut Rig, secs: u32, id: &str| {
        let lines = j.text().lines().count();
        j.call(
            secs,
            id,
            "shell",
            json!({"command": "pwd"}),
            json!({"text": id}),
        );
        let new: Vec<_> = j.text().lines().skip(lines).map(str::to_owned).collect();
        bus.append(&new.join("\n"));
        rig.settle("the call", |desk| {
            let rows = &desk.feed().expect("feed").snapshot().rows;
            let calls = rows.iter().filter(|r| matches!(&*r.body, RowBody::Tool(_)));
            calls.count() == secs as usize
        });
        rig.nudge();
    };
    let shows = |rig: &mut Rig| screen::shown(rig).iter().any(|r| r.has("uniqueoutput"));
    let (at, _) = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)))[0];
    rig.desk().feed().expect("feed").toggle(at);
    rig.nudge();
    assert!(shows(&mut rig));

    call(&mut rig, 2, "b");
    let (group, _) = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[0];
    assert!(shows(&mut rig), "{}", screen::dump(&mut rig));

    // closed by hand it stays closed
    rig.desk().feed().expect("feed").toggle(group);
    call(&mut rig, 3, "c");
    assert!(!shows(&mut rig), "{}", screen::dump(&mut rig));
}
