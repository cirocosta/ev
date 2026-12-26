//! The rows around turns, as the window paints them: a turn's end line
//! with its time, tokens, cost or error, the missing key's end, the
//! workspace line before the first turn, the notes between turns, and
//! long content in rows of at most 40 lines (`docs/desk.md`,
//! "Turns" and "How events become rows").

use std::fmt::Write as _;

use crate::common;

use common::Rig;
use common::events::Journal;
use common::screen::{self, painted, rows_where};
use ev_desk::theme::role;
use ev_host::{Event, Modifiers, Pointer, PointerKind};
use ev_live::RowBody;
use serde_json::json;

/// The ids of the end rows, in order.
fn ends(rig: &mut Rig) -> Vec<u64> {
    rows_where(rig, |b| matches!(b, RowBody::TurnEnd(_)))
        .into_iter()
        .map(|(_, id)| id)
        .collect()
}

/// Moves the pointer into row `id`, `up` points above its lower edge.
fn hover(rig: &mut Rig, id: u64, up: f32) {
    let rect = painted(rig, id).rect;
    rig.send(Event::Pointer(Pointer {
        kind: PointerKind::Moved,
        position: (rect.x + rect.w / 2.0, rect.y + rect.h - up),
        button: None,
        clicks: 0,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

#[test]
fn review_changes_uses_the_clicked_turn_not_the_session_checkout() {
    use ev_desk::{feed::hit::Hit, views::Body};

    let mut j = Journal::new(json!({"cwd": "/private/assistant", "purpose": "general"}));
    for (id, at, word) in [("first", 1, "earlier"), ("second", 5, "later")] {
        let path = "/workspaces/catalog/index.txt";
        j.push(at, "turn.start", json!({"id": id}));
        j.call(
            at + 1,
            id,
            "edit_file",
            json!({"path": path}),
            json!({"text":"Edited", "facts": {
                "edit":{"path":path,"added":1,"removed":1,"before_hash":"old","after_hash":word},
                "diff":{"path":path,"hunks":[{"old_start":1,"old_lines":1,"new_start":1,
                    "new_lines":1,"lines":["-original",format!("+{word}")]}]}
            }}),
        );
        if id == "first" {
            let path = "/notes/manifest.txt";
            j.call(
                at + 2,
                "without-hunks",
                "edit_file",
                json!({"path":path,"old_string":"guess-before","new_string":"guess-after"}),
                json!({"text":"Edited","facts":{"edit":{"path":path,"added":1,"removed":1}}}),
            );
        }
        j.push(at + 4, "turn.end", json!({"id": id, "status": "done"}));
    }
    let (mut rig, bus) = Rig::with_bus(&j.text());
    let earlier = ends(&mut rig)[0];
    assert!(painted(&mut rig, earlier).has("Edited 2 files"));
    screen::click_on(&mut rig, earlier, Hit::ReviewEdits);
    let views = rig.desk().views();
    let shown = views.shown.and_then(|serial| views.get(serial));
    assert_eq!(
        shown.map(ev_desk::views::View::label),
        Some("Recorded changes")
    );
    let shown = shown.unwrap();
    let serial = shown.serial;
    let Body::Recorded(review) = &shown.body else {
        panic!("not a recorded review");
    };
    let words: Vec<_> = review
        .rows()
        .filter_map(|row| row.chunk)
        .flat_map(ev_draw::chunk::Chunk::texts)
        .filter_map(|text| text.shaped.source())
        .collect();
    assert!(
        words.contains(&"/workspaces/catalog/index.txt"),
        "{words:?}"
    );
    assert!(words.contains(&"earlier"), "{words:?}");
    assert!(!words.contains(&"later"), "{words:?}");
    assert!(words.contains(&"/notes/manifest.txt"), "{words:?}");
    assert!(words.contains(&"No patch recorded"), "{words:?}");
    assert!(!words.contains(&"guess-after"), "{words:?}");

    rig.cmd('1', ev_host::code::DIGIT_1);
    screen::click_on(&mut rig, earlier, Hit::Edited(1));
    let views = rig.desk().views();
    assert_eq!(views.shown, Some(serial), "reuse the earlier turn's view");
    let Body::Recorded(review) = &views.get(serial).unwrap().body else {
        panic!("not a recorded review");
    };
    assert!(
        review
            .rows()
            .filter_map(|row| row.chunk)
            .flat_map(ev_draw::chunk::Chunk::texts)
            .any(|t| t.shaped.source() == Some("/notes/manifest.txt"))
    );
    assert!(
        bus.git.lock().unwrap().is_empty(),
        "recorded edits need no Git request"
    );
}

#[test]
fn a_finished_turns_line_shows_while_the_pointer_is_on_its_answer() {
    let mut j = Journal::new(json!({}));
    let usage = json!({"status": "done", "usage": {"input_tokens": 10, "output_tokens": 2}});
    j.turn(1, (0, 5), "one", "the first answer", usage.clone());
    j.turn(2, (10, 17), "two", "the second answer", usage);
    let mut rig = Rig::with_journal(&j.text());
    let ends = ends(&mut rig);
    let answers: Vec<u64> = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Text(t) if t.text.contains("answer")),
    )
    .into_iter()
    .map(|(_, id)| id)
    .collect();
    let lines = |rig: &mut Rig| [0, 1].map(|n| painted(rig, ends[n]).has("Worked for"));
    assert_eq!(lines(&mut rig), [false, false]);
    hover(&mut rig, answers[0], 4.0);
    assert_eq!(lines(&mut rig), [true, false]);
    hover(&mut rig, answers[1], 4.0);
    assert_eq!(lines(&mut rig), [false, true]);
    hover(&mut rig, ends[1], 4.0);
    assert_eq!(lines(&mut rig), [false, true]);
}

#[test]
fn a_turns_end_says_how_long_it_worked_its_tokens_its_cost_or_its_error() {
    let mut j = Journal::new(json!({}));
    j.turn(
        1,
        (0, 125),
        "one",
        "a",
        json!({"status": "done", "usage": {"input_tokens": 45_800, "output_tokens": 152, "cost_usd": 0.12}}),
    );
    j.turn(
        2,
        (200, 209),
        "two",
        "b",
        json!({"status": "error", "error": "model refused", "usage": {"input_tokens": 100, "output_tokens": 7}}),
    );
    let mut rig = Rig::with_journal(&j.text());
    let ends = ends(&mut rig);
    assert_eq!(ends.len(), 2);

    let done = painted(&mut rig, ends[0]);
    assert!(done.texts.is_empty(), "blank until pointed at: {done:?}");
    hover(&mut rig, ends[0], 4.0);
    let pointed = painted(&mut rig, ends[0]);
    assert_eq!(pointed.rect.h, done.rect.h, "its room is always kept");
    let done = pointed;
    assert_eq!(done.texts[0].text, "Worked for 2m 5s", "{}", done.line());
    let meta = done.text(" in ").expect("the tokens");
    // the old viewer's figures: four places under a dollar
    assert_eq!(meta.text, "45.8k in \u{b7} 152 out \u{b7} $0.1200");
    assert!(meta.x > done.texts[0].x, "the tokens follow the time");
    assert!((meta.y - done.texts[0].y).abs() < 0.5, "on the time's line");

    let failed = painted(&mut rig, ends[1]);
    assert_eq!(failed.texts[0].text, "Worked for 9.0s", "{}", failed.line());
    assert!(failed.has("100 in \u{b7} 7 out"), "{}", failed.line());
    // on the same line, after the tokens
    let meta = failed.text(" in ").expect("the tokens");
    let error = failed.text("model refused").expect("the error");
    assert!(
        (error.y - failed.texts[0].y).abs() < 0.5 && error.x > meta.x,
        "the error follows the tokens on the end line: {failed:?}"
    );
    assert_eq!(error.lines, 1);
}

#[test]
fn a_turn_with_no_api_key_ends_with_the_connection_and_a_compact_the_same_way() {
    let mut j = Journal::new(json!({}));
    j.turn(
        1,
        (0, 1),
        "hi",
        "",
        json!({"status": "error", "error": "no key", "reason": "credentials", "connection": "conn-7"}),
    );
    // a /compact request on that connection: never compacted
    j.push(
        10,
        "input",
        json!({"id": "c", "mode": "queue", "compact": true}),
    );
    j.push(10, "turn.start", json!({"id": "tc"}));
    j.push(
        10,
        "discard",
        json!({"input": "c", "reason": "compaction requested"}),
    );
    j.push(
        11,
        "turn.end",
        json!({"id": "tc", "status": "error", "error": "compaction failed: no key",
            "reason": "credentials", "connection": "conn-7"}),
    );
    let mut rig = Rig::with_journal(&j.text());
    let ends = ends(&mut rig);
    assert_eq!(ends.len(), 2);
    for (end, what) in ends.into_iter().zip(["a prompt", "/compact"]) {
        let row = painted(&mut rig, end);
        assert_eq!(
            row.texts.first().map(|t| t.text.as_str()),
            Some("No API key for connection conn-7"),
            "{what}: {}",
            row.line()
        );
        assert!(
            row.has("Open connection settings"),
            "{what}: {}",
            row.line()
        );
        assert!(
            !row.has("no key") && !row.has("ompaction failed"),
            "{what}: the key's end omits the repeated error: {}",
            row.line()
        );
        assert!(
            row.has("Worked for 1.0s") && row.has("0 in · 0 out"),
            "{what}: the ordinary footer stays beneath recovery: {}",
            row.line()
        );
        // recovery instructions go below the line
        let advice = row
            .text("Nothing was sent.")
            .unwrap_or_else(|| panic!("{what}: no advice: {}", row.line()));
        assert_eq!(
            advice.text,
            "Nothing was sent. Save a key for the connection, then try again; \
             this conversation is kept."
        );
        assert!(advice.y > row.texts[0].y, "under the line");
    }
}

#[test]
fn the_workspace_line_comes_before_the_first_turn() {
    let workspace = json!({"cwd": "/work", "volume": {"handle":"h","inputs":[]}});
    let mut j = Journal::new(workspace.clone());
    j.push(2, "workspace_ready", json!({"id": "s", "path": "/work"}));
    j.turn(1, (3, 4), "one", "a", json!({"status": "done"}));
    let mut rig = Rig::with_journal(&j.text());
    let setup = rows_where(&mut rig, |b| matches!(b, RowBody::Setup(_)));
    let turn = rows_where(&mut rig, |b| matches!(b, RowBody::Turn(_)));
    assert!(setup[0].0 < turn[0].0, "before the first turn");
    let row = painted(&mut rig, setup[0].1);
    assert_eq!(row.line(), "Working in /work");
    assert_eq!(
        row.text("Working in").expect("workspace").ink,
        Some(role::TEXT_2)
    );
    let head = painted(&mut rig, turn[0].1);
    assert!(row.rect.y < head.rect.y, "drawn above the turn");

    // still provisioning, and failed
    let pending = Journal::new(workspace.clone());
    let mut rig = Rig::with_journal(&pending.text());
    let id = rows_where(&mut rig, |b| matches!(b, RowBody::Setup(_)))[0].1;
    let row = painted(&mut rig, id);
    assert_eq!(row.line(), "Preparing workspace\u{2026}");
    let status = row
        .text("Preparing workspace\u{2026}")
        .expect("workspace status");
    assert_eq!(status.ink, Some(role::TEXT_2));
    let mut failed = Journal::new(workspace);
    failed.push(
        1,
        "workspace_error",
        json!({"phase": "copy", "message": "disk full"}),
    );
    let mut rig = Rig::with_journal(&failed.text());
    let id = rows_where(&mut rig, |b| matches!(b, RowBody::Setup(_)))[0].1;
    assert_eq!(
        painted(&mut rig, id).line(),
        "Workspace failed: copy: disk full"
    );
}

#[test]
fn notes_between_turns_say_what_happened_in_the_products_words() {
    let mut j = Journal::new(json!({}));
    j.turn(1, (0, 1), "one", "a", json!({"status": "done"}));
    j.push(
        2,
        "input",
        json!({"id": "d", "text": "second task", "mode": "queue"}),
    );
    j.push(
        3,
        "discard",
        json!({"input": "d", "reason": "the server restarted"}),
    );
    let mail_text = format!("{}end of mail", "hello there ".repeat(40));
    j.push(
        4,
        "mail",
        json!({"id": "m1", "key": "k", "text": mail_text,
            "from": {"machine": "", "session": "abcdefghijklmnopqrstuvwxyz"},
            "to": {"machine": "", "session": "0123456789abcdef0123456789abcdef"}}),
    );
    // an event the viewer cannot read
    j.bare(5, "planning");
    j.turn(2, (6, 7), "two", "b", json!({"status": "done"}));
    j.push(
        8,
        "compact",
        json!({"summary": "the user asked for two tools", "start": 2}),
    );
    j.bare(9, "close");
    let mut rig = Rig::with_journal(&j.text());
    let notes = rows_where(&mut rig, |b| matches!(b, RowBody::Note(_)));
    let shown: Vec<_> = notes
        .into_iter()
        .map(|(_, id)| painted(&mut rig, id))
        .collect();
    let seen: Vec<_> = shown.iter().map(screen::Shown::line).collect();
    let want = [
        "\u{2715} | Discarded \"second task\": the server restarted",
        "\u{2709} | Mail from session abcdefghijkl (not delivered yet)",
        "\u{26A0} | Could not read event 10: missing planning",
        "Earlier messages compacted for the model",
        "Session closed",
    ];
    for line in want {
        assert!(
            seen.iter().any(|s| s.starts_with(line)),
            "{line:?} is not painted; the notes: {seen:#?}"
        );
    }
    for words in ["Discarded", "Mail from session", "Session closed"] {
        let text = shown.iter().find_map(|row| row.text(words)).expect(words);
        assert_eq!(text.ink, Some(role::TEXT_2), "{words}");
    }
    let mail = shown.iter().find(|r| r.has("Mail from session")).unwrap();
    assert!(!mail.has("hello there"));
    assert_eq!(mail.text("Mail from session").unwrap().lines, 1);
    screen::click_on(&mut rig, mail.id, ev_desk::feed::hit::Hit::Fold);
    let expanded = painted(&mut rig, mail.id);
    assert!(expanded.has("hello there"));
    assert!(expanded.has("end of mail"));
    assert!(expanded.rect.h > mail.rect.h);
    screen::click_on(&mut rig, mail.id, ev_desk::feed::hit::Hit::Fold);
    assert!(!painted(&mut rig, mail.id).has("hello there"));

    let turns = rows_where(&mut rig, |b| matches!(b, RowBody::Turn(_)));
    let discard = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Note(n) if n.text.starts_with("Discarded")),
    );
    assert!(
        turns[0].0 < discard[0].0 && discard[0].0 < turns[1].0,
        "the discard shows between the turns"
    );
}

#[test]
fn long_content_is_painted_as_rows_of_at_most_40_lines() {
    let code = (1..=100).fold(String::new(), |mut all, n| {
        let _ = writeln!(all, "let x{n} = {n};");
        all
    });
    let answer = format!("Here:\n\n```rust\n{code}```\n");
    let mut j = Journal::new(json!({}));
    j.turn(1, (0, 1), "show code", &answer, json!({"status": "done"}));
    let mut rig = Rig::with_journal(&j.text());
    let code_rows = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Text(t) if matches!(t.kind, ev_live::row::model::BlockKind::Code { .. })),
    );
    assert!(code_rows.len() >= 3, "100 lines are at least three rows");
    let mut first = None;
    let mut last = None;
    for (_, id) in code_rows {
        let row = painted(&mut rig, id);
        let code = row.text("let x").expect("a code text");
        assert!(code.lines <= 40, "{} lines in one row", code.lines);
        if code.text.starts_with("let x1 =") {
            first = Some(id);
        }
        if code.text.contains("let x100 = 100;") {
            last = Some(id);
        }
    }
    assert!(first.is_some() && last.is_some() && first != last);
    let _ = screen::dump(&mut rig);
}

#[test]
fn the_composer_thinking_rail_replaces_only_the_feed_placeholder() {
    let mut j = Journal::new(json!({}));
    j.push(0, "turn.start", json!({"id":"t1"}));
    let (mut rig, bus) = Rig::with_bus(&j.text());
    let waiting = rows_where(&mut rig, |b| matches!(b, RowBody::Thinking(_)))[0].1;
    let feed = rig.desk().feed().unwrap();
    let key = feed.key().clone();
    let owner = feed.snapshot().voice_origin().expect("live route").clone();
    let captions = rig.desk().hub().voice_captions(&key, &owner).unwrap();
    let binding = captions.binding(captions.ready_epoch().unwrap()).unwrap();
    binding.publish(
        "room",
        1,
        &[ev_client::VoiceLine {
            id: "line".into(),
            role: "user".into(),
            text: "Live caption".into(),
            done: true,
        }],
    );
    let has_caption = |rig: &mut Rig| screen::shown(rig).iter().any(|row| row.has("Live caption"));
    rig.settle_step("a caption after the placeholder", |rig| {
        rig.pump();
        has_caption(rig)
    });
    let fallback = painted(&mut rig, waiting);
    assert!(fallback.has("Thinking..."));
    assert_ne!(common::ink::glyphs_in(&rig, fallback.rect), Vec::new());

    // Keep the inline workers stopped while each new rail label is presented.
    let frame_with = |rig: &mut Rig, label: &str| {
        rig.settle_step(label, |rig| {
            rig.send(Event::Visibility(true));
            assert!(rig.script.frame(rig.window));
            rig.rect_of(label).is_some()
        });
    };
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:00:01Z","type":"status","status":{"activity":"thinking"}}"#);
    frame_with(&mut rig, "Thinking");
    let hidden = screen::row(&mut rig, waiting).expect("the first-work slot stays in place");
    assert_eq!(
        common::ink::glyphs_in(&rig, hidden.rect),
        Vec::new(),
        "the first frame with the Thinking rail still draws the feed placeholder"
    );
    assert!((fallback.rect.h - hidden.rect.h).abs() < f32::EPSILON);
    let caption = screen::shown(&mut rig)
        .into_iter()
        .find(|row| row.has("Live caption"))
        .unwrap();
    assert_ne!(common::ink::glyphs_in(&rig, caption.rect), Vec::new());

    bus.append(r#"{"seq":0,"time":"2026-10-18T10:00:02Z","type":"status","status":{"activity":"Reading files"}}"#);
    frame_with(&mut rig, "Reading files");
    let revealed = screen::row(&mut rig, waiting).unwrap();
    assert_ne!(common::ink::glyphs_in(&rig, revealed.rect), Vec::new());

    bus.append(r#"{"seq":0,"time":"2026-10-18T10:00:03Z","type":"status","status":{"activity":"thinking"}}"#);
    rig.until_shown("Thinking");
    j.push(
        4,
        "thinking",
        json!({"op":"delta","turn":"t1","segment":"s","delta":"A real thought"}),
    );
    bus.append(j.text().lines().next_back().unwrap());
    rig.settle("the recorded thought", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|row| row.id.0 != waiting && matches!(&*row.body, RowBody::Thinking(_)))
        })
    });
    let thinking = rows_where(&mut rig, |b| matches!(b, RowBody::Thinking(_)));
    assert_eq!(thinking.len(), 1);
    let thought = thinking[0].1;
    assert_ne!(thought, waiting);
    let recorded = painted(&mut rig, thought);
    assert!(recorded.has("Thinking..."));
    assert!(rig.rect_of("Thinking").is_some());
    assert_ne!(common::ink::glyphs_in(&rig, recorded.rect), Vec::new());

    j.push(
        6,
        "thinking",
        json!({"op":"end","turn":"t1","segment":"s","duration_ms":1999,
            "truncated":false,"interrupted":false}),
    );
    bus.append(j.text().lines().next_back().unwrap());
    rig.settle_step("the short thought ends", |rig| {
        rig.pump();
        screen::row(rig, thought).is_some_and(|row| row.has("Thought"))
    });
    assert_eq!(painted(&mut rig, thought).line(), "Thought");
}

/// The line a running turn shows before anything else is where its first
/// row then is, so nothing moves when that row arrives.
#[test]
fn a_turn_that_shows_nothing_yet_says_thinking_where_its_first_row_comes() {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i1", "mode": "queue", "text": "one"}),
    );
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "one", "input": "i1"}),
    );
    let waiting = j.text();
    j.push(
        1,
        "message",
        json!({"role": "assistant", "tool_calls": [
            {"id": "c1", "name": "read", "arguments": {"path": "a"}}]}),
    );
    let working = j.text();

    let top = |journal: &str, pick: fn(&RowBody) -> bool| {
        let mut rig = Rig::with_journal(journal);
        let rows = rows_where(&mut rig, pick);
        assert_eq!(rows.len(), 1);
        let shown = painted(&mut rig, rows[0].1);
        (shown.rect.y, shown.texts[0].y)
    };
    let line = top(&waiting, |b| matches!(b, RowBody::Thinking(_)));
    let first = top(&working, |b| matches!(b, RowBody::Tool(_)));
    assert_eq!(line, first, "the row's top and its words'");
}

#[test]
fn editing_sources_leaves_a_put_away_draft_alone() {
    let workspace = json!({"cwd": "/work", "volume": {"handle":"h","requested":[
        {"name":"app","repository":"https://github.com/acme/app.git","branch":"main"}
    ]}});
    let mut j = Journal::new(workspace);
    j.push(
        1,
        "workspace_sources",
        json!({"inputs": [{"name": "app", "repository": "https://github.com/acme/app.git",
            "branch": "main", "commit": "0123456789012345678901234567890123456789"}]}),
    );
    j.push(
        2,
        "workspace_error",
        json!({"phase": "copy", "message": "disk full"}),
    );
    let mut rig = Rig::with_journal(&j.text());
    rig.cmd('n', ev_host::code::N);
    rig.type_text("/goal ship the other task");
    assert_eq!(
        rig.desk().start_aim(),
        Some(ev_desk::chrome::composer::Aim::Goal)
    );
    rig.cmd('w', ev_host::code::W);
    rig.until_shown("Edit sources");
    rig.click_label("Edit sources");
    assert_eq!(rig.desk().start_message(), None, "Home stays closed");
    rig.until_shown("Send or clear the New session draft before editing these sources.");
    rig.cmd('n', ev_host::code::N);
    assert_eq!(rig.desk().start_message(), Some("ship the other task"));
}
