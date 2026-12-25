//! The same transcript with its activity disclosure collapsed and expanded.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::row::RowBody;
use serde_json::json;

use super::offscreen::Window;
use crate::{app::Setup, feed::hit::Hit, staged, staged_feed::Journal};

#[test]
#[ignore = "offscreen appearance capture; EV_COMMENTARY_CAPTURE names the output directory"]
fn commentary_group_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_COMMENTARY_CAPTURE").expect("capture directory"),
    );
    capture(&directory, false);
    capture(&directory.join("mixed"), true);
    let journal =
        include_str!("../../../ev-protocol/tests/fixtures/grouping/work-group-parity.jsonl");
    capture_journal(&directory.join("contract"), journal, None, 4, 2);
    capture_journal(
        &directory.join("edit-and-test"),
        &edit_and_test_journal(),
        None,
        4,
        4,
    );
}

// a short red-to-green edit session: multiple calls per request and a
// failure that should stay legible while its commentary is closed.
fn edit_and_test_journal() -> String {
    let mut log = Journal::new(json!({}));
    log.push(1, "turn.start", json!({"id":"edit"})).push(
        2,
        "message",
        json!({"role":"user","text":"Make the counter ignore blank lines."}),
    );
    for (at, note, edit, check, failed) in [
        (
            3,
            "I’ll add the counter and run the first check.",
            "draft",
            "initial",
            true,
        ),
        (
            6,
            "I’ll ignore whitespace-only lines and rerun.",
            "fix",
            "rerun",
            false,
        ),
    ] {
        log.push(at, "message", json!({"role":"assistant","phase":"commentary","text":note,"tool_calls":[
            {"id": edit,"name":"write_file","arguments":{"path":"count.sh","content":"# count lines"}},
            {"id": check,"name":"shell","arguments":{"command":"sh ./test.sh"}}
        ]}))
        .push(at + 1, "message", json!({"role":"tool","tool_call_id":edit,"text":"Wrote count.sh"}))
        .push(at + 2, "message", json!({"role":"tool","tool_call_id":check,"failed":failed,
            "text":if failed { "Expected 0; got 2" } else { "Three cases passed" }}));
    }
    log.push(9, "message", json!({"role":"assistant","phase":"final_answer","text":"The counter now passes all three tests."}))
        .push(10, "turn.end", json!({"id":"edit","status":"done"}));
    log.text()
}

fn capture(directory: &std::path::Path, mixed: bool) {
    let mut log = Journal::new(json!({}));
    let note = "I'll verify the macOS permission APIs and Ev's existing hooks.";
    log.push(1, "turn.start", json!({"id":"t1"}))
        .push(2, "message", json!({"role":"user","text":"How does agent-device request access? Could we build that ourselves?"}))
        .push(3, "message", json!({"role":"assistant","phase":"commentary","text":note,"tool_calls":[
            {"id":"search","name":"grep_files","arguments":{"query":"CGRequestScreenCaptureAccess"}},
            {"id":"status","name":"shell","arguments":{"command":"git status --short"}}
        ]}))
        .push(4, "message", json!({"role":"tool","tool_call_id":"search","text":"Found the macOS permission checks."}))
        .push(5, "message", json!({"role":"tool","tool_call_id":"status","text":""}));
    if mixed {
        log.push(6, "message", json!({"role":"assistant","phase":"commentary","text":"I'll check the capture and ask a reviewer."}))
            .push(6, "thinking", json!({"op":"delta","turn":"t1","segment":"brief","delta":" "}))
            .push(6, "thinking", json!({"op":"end","turn":"t1","segment":"brief","duration_ms":13,"truncated":false,"interrupted":false}))
            .push(6, "message", json!({"role":"assistant","tool_calls":[
                {"id":"capture","name":"view_artifact","arguments":{"path":"capture.png"}},
                {"id":"review","name":"subagent","arguments":{"task":"Review the permission flow"}}
            ]}))
            .push(7, "message", json!({"role":"tool","tool_call_id":"capture","text":""}))
            .push(7, "message", json!({"role":"tool","tool_call_id":"review","text":"Review completed."}));
    }
    log.push(8, "message", json!({"role":"assistant","phase":"final_answer","text":"Yes. We can build the macOS permission flow with Apple's public APIs."}))
        .push(9, "turn.end", json!({"id":"t1","status":"done"}));
    capture_journal(
        directory,
        &log.text(),
        None,
        if mixed { 4 } else { 2 },
        if mixed { 4 } else { 2 },
    );
}

fn capture_journal(
    directory: &std::path::Path,
    journal: &str,
    intent: Option<&str>,
    call_count: u32,
    visible_calls: usize,
) {
    present(
        journal,
        (760, 540, false),
        (intent, call_count, 0, visible_calls),
        Some(directory),
    );
}

#[test]
#[ignore = "offscreen appearance capture; EV_ACTIVITY_CAPTURE names the output directory"]
fn activity_hierarchy_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_ACTIVITY_CAPTURE").expect("capture directory"),
    );
    let journal = activity_journal();
    for (theme, dark) in [("light", false), ("dark", true)] {
        for (pane, width) in [("wide", 880), ("narrow", 390)] {
            present(
                &journal,
                (width, 960, dark),
                (None, 4, 2, 3),
                Some(&directory.join(format!("{theme}-{pane}"))),
            );
        }
    }
}

#[test]
fn expanded_activity_obeys_the_grid() {
    let journal = activity_journal();
    for (width, dark) in [(880, false), (390, false), (880, true), (390, true)] {
        let mut window = present(&journal, (width, 960, dark), (None, 4, 2, 3), None);
        let (group, plan) = check_grid(&mut window, width == 390);
        let feed = window.desk().feed().unwrap();
        let snapshot = feed.snapshot();
        let mut from_group = snapshot.rows.iter().skip_while(|row| row.id.0 != group);
        let depth = from_group.next().unwrap().depth;
        let descendants: Vec<_> = from_group
            .by_ref()
            .take_while(|row| row.depth > depth)
            .map(|row| row.id.0)
            .collect();
        let answer = snapshot.rows.iter().find(|row| matches!(&*row.body, RowBody::Text(t) if t.text.starts_with("Reuse the existing settings file."))).unwrap().id.0;
        let surface = feed.view().surface();
        assert!(surface.shown_rows().any(|row| row.id == answer));
        let plan_expanded = surface
            .shown_rows()
            .find(|row| row.id == plan)
            .unwrap()
            .rect
            .h;
        click_fold(&mut window, plan);
        let feed = window.desk().feed().unwrap();
        let plan_folded = feed
            .view()
            .surface()
            .shown_rows()
            .find(|row| row.id == plan)
            .unwrap();
        assert!(plan_folded.rect.h < plan_expanded);
        let [title, count] = plan_folded.chunk.unwrap().texts() else {
            panic!("a folded plan shows only its title and progress");
        };
        assert_eq!(title.lines.lines.len(), 1);
        assert_eq!(count.shaped.source(), Some("1/3"));
        assert!(title.origin.x + title.lines.size.w + 7.5 <= count.origin.x);
        assert_eq!(title.shaped.source().unwrap().ends_with('…'), width == 390);
        click_fold(&mut window, group);
        let feed = window.desk().feed().unwrap();
        let surface = feed.view().surface();
        let shown: Vec<_> = surface.shown_rows().map(|row| row.id).collect();
        assert!(shown.contains(&group));
        assert!(shown.contains(&answer));
        for id in descendants {
            assert!(!shown.contains(&id), "collapsed group still shows {id}");
        }
    }
}

fn click_fold(window: &mut Window, id: u64) {
    let row = window
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .find(|row| row.id == id)
        .expect("visible row to fold");
    let hit = row.chunk.unwrap().hit_rect(Hit::Fold.id()).unwrap();
    let point = (
        row.rect.x + hit.x + hit.w / 2.0,
        row.rect.y + hit.y + hit.h / 2.0,
    );
    window.click_at(point);
}

fn check_grid(window: &mut Window, narrow: bool) -> (u64, u64) {
    use crate::theme::slots;
    use ev_draw::color::Paint;
    use ev_ui::slot;

    let feed = window.desk().feed().unwrap();
    let surface = feed.view().surface();
    let view = surface.shown_viewport();
    let rows: Vec<_> = surface.shown_rows().filter(|r| r.chunk.is_some()).collect();
    let text = |prefix: &str| {
        rows.iter()
            .find_map(|row| {
                row.chunk?
                    .texts()
                    .iter()
                    .find(|t| {
                        t.shaped.source().is_some_and(|s| match prefix {
                            "Read" | "Ran" | "Thought" => s == prefix,
                            "settings.rs" => s.contains(prefix),
                            _ => s.starts_with(prefix),
                        })
                    })
                    .map(|t| (row, t))
            })
            .unwrap_or_else(|| panic!("missing text: {prefix}"))
    };
    let near = |actual: f32, expected: f32| {
        assert!((actual - expected).abs() < 0.51, "{actual} != {expected}");
    };
    let (group, head) = text("Ran a command,");
    let (plan, title) = text("Use the existing archive worker");
    let (_, count) = text("1/3");
    let (_, path) = text("settings.rs");
    let (thinking, thought) = text("Thought for 1s");
    let (note, commentary) = text("I’ll check whether");
    let (read, verb) = text("Read");
    let (search, _) = text("Searched");
    let (second_thinking, _) = text("Thought");
    let (_, pending) = text("Document the startup");
    let (_, completed) = text("Find the default config");
    let (_, active) = text("Verify the worker reads");
    let (_, goal) = text("Keep the current");
    let (failed, failure) = text("Ran");
    let _ = text("exit 1");
    let style = |t: &ev_draw::chunk::PlacedText| *t.shaped.style(t.shaped.glyphs()[0].run);
    let verb_style = style(verb);
    for t in [verb, thought, commentary, pending, completed, active, goal] {
        near(style(t).size, 13.0);
        near(style(t).line_height, 18.0);
        assert_eq!(style(t).font, verb_style.font);
    }
    for t in [head, title, path, failure] {
        near(style(t).size, 13.0);
    }
    assert_eq!(style(head).font, style(title).font);
    assert_ne!(style(head).font, verb_style.font);
    assert_ne!(style(path).font, verb_style.font);
    assert!(style(count).size < verb_style.size);
    for t in [thought, completed, goal, path] {
        assert_eq!(style(t).paint, Paint::indexed(slot::TEXT_DIM));
    }
    for t in [head, title, commentary, verb, pending, active] {
        assert_eq!(style(t).paint, Paint::indexed(slot::TEXT));
    }
    assert_eq!(style(failure).paint, Paint::indexed(slots::FAILED));
    for t in [thought, commentary, title, goal] {
        near(t.origin.x - head.origin.x, 24.0);
    }
    for t in [verb, failure] {
        near(t.origin.x - commentary.origin.x, 24.0);
    }
    for t in [completed, active, pending] {
        near(t.origin.x - title.origin.x, 24.0);
        for line in &t.lines.lines {
            near(line.left, 0.0);
        }
    }
    assert_eq!(commentary.lines.lines.len(), 1);
    near(verb.origin.y, 12.0);
    near(title.origin.y, 8.0);
    near(text("Thought").1.origin.y, 8.0);
    near(note.rect.y, thinking.rect.y + thinking.rect.h);
    assert!(read.rect.y >= note.rect.y + note.rect.h - 0.51);
    near(plan.rect.y, search.rect.y + search.rect.h);
    near(second_thinking.rect.y, plan.rect.y + plan.rect.h);
    assert!(title.origin.x + title.lines.size.w + 7.5 <= count.origin.x);
    if narrow {
        assert!(active.lines.lines.len() > 1);
        assert!(title.lines.lines.len() > 1);
    }
    assert!(
        title
            .shaped
            .source()
            .unwrap()
            .ends_with("for unattended startup one source at a time")
    );
    let (column_x, column_w) = crate::feed::paint::column(view.w);
    for row in rows
        .iter()
        .filter(|r| r.rect.y >= group.rect.y && r.rect.y <= failed.rect.y)
    {
        let chunk = row.chunk.unwrap();
        for t in chunk.texts() {
            assert!(row.rect.x + t.origin.x >= view.x - 0.5);
            let end = row.rect.x + t.origin.x + t.lines.size.w;
            assert!(end <= view.x + view.w + 0.5);
            assert!(end <= row.rect.x + column_x + column_w + 0.5);
            assert!(t.origin.y + t.lines.size.h <= row.rect.h + 0.5);
            assert!(row.rect.y + t.origin.y + t.lines.size.h <= view.y + view.h + 0.5);
        }
    }
    (group.id, plan.id)
}

fn activity_journal() -> String {
    let mut log = Journal::new(json!({"title":"Local archive startup"}));
    log.push(1, "turn.start", json!({"id":"t1"}))
        .push(2, "message", json!({"role":"user","text":"Can `archive-worker` start from the existing config without any command-line flags?"}));
    for (at, segment, duration) in [(3, "first", 1500), (10, "second", 8)] {
        log.push(at, "thinking", json!({"op":"delta","turn":"t1","segment":segment,"delta":"Compare the options."}))
            .push(at, "thinking", json!({"op":"end","turn":"t1","segment":segment,"duration_ms":duration,"truncated":false,"interrupted":false}));
        if segment == "first" {
            log.push(4, "message", json!({"role":"assistant","phase":"commentary","text":"I’ll check whether the worker can reuse the existing settings before proposing another startup mode."}))
                .call(5, "read", "read_file", json!({"path":"./crates/archive-worker/src/settings.rs","start_line":42}), json!({"text":"Settings"}))
                .call(6, "search", "grep_files", json!({"query":"default_settings_path|archive_worker_config|load_preferences"}), json!({"text":"Found matches"}));
            let plan = json!({"title":"Use the existing archive worker configuration\nfor unattended startup one source at a time","goal":"Keep the current configuration format.","steps":[
                {"text":"Find the default config path.","status":"done"},
                {"text":"Verify the worker reads the same settings when launched with no arguments.","status":"in_progress"},
                {"text":"Document the startup behavior.","status":"pending"}
            ]});
            log.call(
                8,
                "plan",
                "plan",
                plan.clone(),
                json!({"text":"ok","facts":{"plan":plan}}),
            );
        }
    }
    log.push(11, "message", json!({"role":"assistant","phase":"commentary","text":"I’ll verify the fallback path with the worker tests."}))
        .call(12, "test", "shell", json!({"command":"cargo test -p archive-worker default_settings_path -- --nocapture"}), json!({"text":"test failed","facts":{"shell":{"id":"","exit_code":1}}}))
        .push(14, "message", json!({"role":"assistant","phase":"final_answer","text":"Reuse the existing settings file. The worker needs one default path, not another configuration format."}))
        .push(15, "turn.end", json!({"id":"t1","status":"done"}));
    log.text()
}

fn present(
    journal: &str,
    (width, height, dark): (u16, u16, bool),
    (intent, call_count, thoughts, visible_calls): (Option<&str>, u32, u32, usize),
    directory: Option<&std::path::Path>,
) -> Window {
    if let Some(directory) = directory {
        std::fs::create_dir_all(directory).expect("capture directory");
    }
    let (source, key) = staged::single(
        staged::read(journal),
        "Work grouping",
        ev_live::SessionStatus::Idle,
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = crate::showcase::clock();
    let mut window = Window::new(setup, width, height, dark);
    window.desk().set_compact(true);
    let deadline = Instant::now() + Duration::from_secs(20);
    let (point, group, nested, calls) = loop {
        window.draw();
        if let Some(found) = window.desk().feed().and_then(|feed| {
            let snapshot = feed.snapshot();
            let mut rows = snapshot.rows.iter();
            let head = rows.find(|row| {
                matches!(&*row.body, RowBody::Group(head)
                if row.depth == 1 && head.intent.as_deref() == intent
                    && (head.calls, head.thoughts) == (call_count, thoughts))
            })?;
            let group = head.id.0;
            let mut nested = Vec::new();
            let mut calls = Vec::new();
            for row in rows.take_while(|row| row.depth > head.depth) {
                match &*row.body {
                    RowBody::Group(_) => nested.push(row.id.0),
                    RowBody::Tool(_) if row.depth <= 3 => calls.push((row.id.0, row.depth)),
                    _ => {}
                }
            }
            let mut shown = feed.view().surface().shown_rows();
            let row = shown.find(|row| row.id == group)?;
            let area = row.chunk?.hit_rect(Hit::Fold.id())?;
            let point = (
                row.rect.x + area.x + area.w / 2.0,
                row.rect.y + area.y + area.h / 2.0,
            );
            Some((point, group, nested, calls))
        }) {
            break found;
        }
        assert!(
            Instant::now() < deadline,
            "collapsed activity disclosure did not render"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(calls.len(), visible_calls);
    let visible = |window: &mut Window| {
        window
            .desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .shown_rows()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    let collapsed = visible(&mut window);
    assert!(nested.iter().all(|id| !collapsed.contains(id)));
    assert!(calls.iter().all(|(id, _)| !collapsed.contains(id)));
    if let Some(directory) = directory {
        window.save(directory, "collapsed");
    }
    window.click_at(point);
    let expanded = visible(&mut window);
    assert!(expanded.contains(&group));
    assert!(nested.iter().all(|id| expanded.contains(id)));
    assert!(
        calls
            .iter()
            .all(|(id, depth)| expanded.contains(id) == (*depth == 2))
    );
    if let Some(directory) = directory {
        window.save(directory, "expanded");
    }
    for id in nested {
        click_fold(&mut window, id);
    }
    let details = visible(&mut window);
    assert!(calls.iter().all(|(id, _)| details.contains(id)));
    if let Some(directory) = directory {
        window.save(directory, "details");
    }
    window
}
