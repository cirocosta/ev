//! Group boundaries, status marks and disclosure through the window.

use crate::common;
use common::Rig;
use common::events::Journal;
use common::screen::{self, click_on, painted, rows_where};
use ev_desk::feed::hit::Hit;
use ev_draw::color::Paint;
use ev_live::RowBody;
use serde_json::{Value, json};

fn turn() -> Journal {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i", "text": "go", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "go", "input": "i"}),
    );
    j
}

fn call(j: &mut Journal, id: &str, result: Value) {
    j.call(
        1,
        id,
        "read_file",
        json!({"path": format!("/w/{id}")}),
        result,
    );
}

fn group(rig: &mut Rig) -> u64 {
    rows_where(rig, |b| matches!(b, RowBody::Group(_)))[0].1
}

/// The status glyph submitted beside the group's label, with its atlas
/// slot and ink. The disclosure stays alone in the gutter.
fn marks(rig: &mut Rig, id: u64) -> Vec<(u32, Paint)> {
    let row = painted(rig, id);
    let left = row.texts[0].x;
    rig.script
        .handler_mut()
        .presenter()
        .0
        .resolved()
        .filter_map(|(instance, slot)| {
            let rect = instance.rect();
            let (x, y) = (rect.x + slot.offset[0], rect.y + slot.offset[1]);
            ((rect.w - 16.0).abs() < 0.01
                && x >= left
                && x < row.rect.x + row.rect.w
                && y >= row.rect.y
                && y < row.rect.y + row.rect.h)
                .then(|| (instance.glyph, instance.fill_paint()))
        })
        .collect()
}

#[test]
fn a_folded_group_has_no_mark_beside_its_label_and_still_takes_a_click() {
    for failed in [false, true] {
        let mut j = turn();
        call(&mut j, "a", json!({"text": "first"}));
        call(
            &mut j,
            "b",
            if failed {
                json!({"text": "broken", "failed": true})
            } else {
                Value::Null
            },
        );
        let mut rig = Rig::with_journal(&j.text());
        let group = group(&mut rig);
        // the live command says it runs and the count says what failed:
        // no icon beside the label at a width with room for the count
        let closed = marks(&mut rig, group);
        assert!(closed.is_empty(), "no status icon: {closed:?}");
        if failed {
            assert!(painted(&mut rig, group).has("1 call failed"));
        }
        assert!(screen::shown(&mut rig).iter().all(|r| !r.has("./a")));
        click_on(&mut rig, group, Hit::Fold);
        assert!(screen::shown(&mut rig).iter().any(|r| r.has("./a")));
        assert_eq!(marks(&mut rig, group), closed, "opening keeps the status");
    }
}

#[test]
fn commentary_has_space_on_both_sides_without_spreading_out_tool_rows() {
    use std::sync::Arc;

    use ev_desk::feed::{FeedList, Folds, paint::gap_above};
    use ev_live::row::model::Role;
    use ev_ui::surface::RowList as _;

    let mut j = turn();
    call(&mut j, "a", json!({"text": "one"}));
    j.push(
        2,
        "message",
        json!({"role":"assistant","phase":"commentary",
        "text":"Check again.\n\nThis is the same note.","tool_calls":[
            {"id":"b","name":"read_file","arguments":{"path":"/w/b"}},
            {"id":"c","name":"read_file","arguments":{"path":"/w/c"}}
        ]}),
    );
    j.push(
        3,
        "message",
        json!({"role":"tool","tool_call_id":"b","text":"two"}),
    );
    let mut rig = Rig::with_journal(&j.text());
    let snap = rig.desk().feed().expect("feed").snapshot();
    let list = FeedList::new(snap.rows.clone(), Arc::new(Folds::default()));
    let rows: Vec<_> = (0..list.len()).filter_map(|i| list.get(i)).collect();
    let notes: Vec<_> = rows
        .iter()
        .filter(|r| matches!(r.body(), RowBody::Text(block) if block.role == Role::Note))
        .map(gap_above)
        .collect();
    assert_eq!(notes, [12.0, 4.0]);
    let tool_gaps: Vec<_> = rows
        .iter()
        .filter(|r| matches!(r.body(), RowBody::Tool(_)))
        .map(gap_above)
        .collect();
    assert_eq!(tool_gaps, [4.0, 12.0, 4.0]);
}

#[test]
fn returning_to_peer_activity_uses_the_same_gap_after_a_plan_and_a_call() {
    use ev_desk::feed::paint::gap_above;

    let mut j = turn();
    j.push(
        1,
        "message",
        json!({"role":"assistant","phase":"commentary","text":"Plan the change."}),
    );
    let plan = json!({"title":"The rollout checklist","goal":"Review","steps":[{"text":"Inspect","status":"pending"}]});
    j.call(
        2,
        "plan",
        "plan",
        plan.clone(),
        json!({"text":"ok","facts":{"plan":plan}}),
    );
    j.push(
        3,
        "message",
        json!({"role":"assistant","phase":"commentary","text":"Ask for a review."}),
    );
    call(&mut j, "read-first", json!({"text":"ok"}));
    call(&mut j, "read-second", json!({"text":"ok"}));
    j.push(
        4,
        "thinking",
        json!({"op":"delta","turn":"t","segment":"s","delta":"Consider the feedback"}),
    );
    j.push(5, "thinking", json!({"op":"end","turn":"t","segment":"s","duration_ms":2200,"truncated":false,"interrupted":false}));
    j.push(6, "turn.end", json!({"id":"t","status":"done"}));
    let mut rig = Rig::with_journal(&j.text());
    let heads = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)));
    for (_, id) in heads {
        if rig.desk().feed().unwrap().view().surface().is_folded(id) {
            click_on(&mut rig, id, Hit::Fold);
        }
    }
    let plan = rows_where(&mut rig, |b| matches!(b, RowBody::Plan(_)))[0].1;
    if !rig.desk().feed().unwrap().view().surface().is_folded(plan) {
        click_on(&mut rig, plan, Hit::Fold);
    }
    let gap = |rig: &mut Rig, label: &str| {
        let rows = screen::shown(rig);
        let row = rows.iter().find(|r| r.has(label)).expect(label);
        let surface = rig.desk().feed().unwrap().view().surface();
        gap_above(&surface.row_at(row.index).unwrap())
    };
    assert_eq!(
        [
            gap(&mut rig, "Ask for a review."),
            gap(&mut rig, "read-second"),
            gap(&mut rig, "Thought for 2s")
        ],
        [16.0, 4.0, 16.0],
    );
    let text_top = |rig: &mut Rig, label: &str| {
        let rows = screen::shown(rig);
        let row = rows.iter().find(|r| r.has(label)).expect(label);
        row.text(label).unwrap().y - row.rect.y
    };
    for (heading, next) in [
        ("Plan the change.", "Ask for a review."),
        ("Ask for a review.", "Thought for 2s"),
    ] {
        let id = screen::shown(&mut rig)
            .iter()
            .find(|row| row.has(heading))
            .unwrap()
            .id;
        let open = text_top(&mut rig, next);
        click_on(&mut rig, id, Hit::Fold);
        assert!(
            (text_top(&mut rig, next) - open).abs() < 0.01,
            "spacing after folding {heading}"
        );
        click_on(&mut rig, id, Hit::Fold);
        assert!(
            (text_top(&mut rig, next) - open).abs() < 0.01,
            "spacing after reopening {heading}"
        );
    }
}

#[test]
fn a_thought_keeps_its_gap_after_foldable_tool_results() {
    for (kind, label) in [
        ("output", "./boundary"),
        ("image", "Inspect the picture."),
        ("observations", "fixture-command"),
    ] {
        let mut j = turn();
        call(&mut j, "earlier", json!({"text":"earlier result"}));
        if kind == "image" {
            j.push(
                2,
                "message",
                json!({"role":"assistant","phase":"commentary","text":"Inspect the picture."}),
            );
        }
        if kind == "observations" {
            j.call(2, "run", "shell", json!({"action":"run","command":"fixture-command"}),
                json!({"text":"initial","facts":{"shell":{"id":"sh-fixture","background":true,"output_lines":1}}}));
            j.call(3, "poll", "shell", json!({"action":"poll","id":"sh-fixture"}),
                json!({"text":"done","facts":{"shell":{"id":"sh-fixture","exit_code":0,"output_lines":1}}}));
        } else {
            let mut result = json!({"text":"review result"});
            if kind == "image" {
                result["attachments"] = json!([{"ref":"ab".repeat(32),"name":"fixture.png",
                    "mime":"image/png","size":128,"width":64,"height":32}]);
            }
            call(&mut j, "boundary", result);
        }
        j.push(
            4,
            "thinking",
            json!({"op":"delta","turn":"t","segment":"s","delta":"Consider the feedback"}),
        );
        j.push(5, "thinking", json!({"op":"end","turn":"t","segment":"s","duration_ms":2200,"truncated":false,"interrupted":false}));
        let mut rig = Rig::with_journal(&j.text());
        let result = rows_where(&mut rig, |body| match body {
            RowBody::Attachments(_) => kind == "image",
            RowBody::Originals(_) => kind == "observations",
            RowBody::Output(_) => kind == "output",
            _ => false,
        })
        .last()
        .expect("tool result")
        .1;
        screen::reveal(&mut rig, result);
        let heading = screen::shown(&mut rig)
            .iter()
            .find(|row| row.has(label))
            .unwrap()
            .id;
        let thought = rows_where(&mut rig, |body| matches!(body, RowBody::Thinking(_)))[0].1;
        let offset = |rig: &mut Rig| {
            let row = painted(rig, thought);
            row.texts[0].y - row.rect.y
        };
        assert!(screen::row(&mut rig, result).is_some());
        let open = offset(&mut rig);
        click_on(&mut rig, heading, Hit::Fold);
        assert!(screen::row(&mut rig, result).is_none());
        let closed = offset(&mut rig);
        assert!(
            (open - 16.0).abs() < 0.01 && (closed - 16.0).abs() < 0.01,
            "{kind}: open {open}, closed {closed}"
        );
    }
}

#[test]
fn a_program_and_its_edits_share_the_commentary_column() {
    let mut j = turn();
    j.push(
        1,
        "message",
        json!({"role":"assistant","phase":"commentary","text":"Update the fixture.","tool_calls":[
            {"id":"program","name":"codemode","arguments":{"source":"fixture"}}
        ]}),
    );
    for id in ["first", "second"] {
        j.push(2, "codemode.call", json!({"parent":"program","call":{"id":id,"name":"edit_file","arguments":{"path":format!("{id}.rs")}}}));
        j.push(
            3,
            "codemode.result",
            json!({"parent":"program","call":id,"text":"done"}),
        );
    }
    j.push(
        4,
        "message",
        json!({"role":"tool","tool_call_id":"program","text":"done"}),
    );
    j.push(
        5,
        "mail",
        json!({"id":"m1","key":"k","text":"Review is complete",
        "from":{"machine":"","session":"abcdefghijklmnopqrstuvwxyz"},
        "to":{"machine":"","session":"0123456789abcdef0123456789abcdef"}}),
    );
    let mut rig = Rig::with_journal(&j.text());
    let [(_, outer), (_, commentary)] =
        rows_where(&mut rig, |body| matches!(body, RowBody::Group(_)))[..]
    else {
        panic!("expected Activity and commentary");
    };
    click_on(&mut rig, outer, Hit::Fold);
    let calls = rows_where(&mut rig, |body| matches!(body, RowBody::Tool(_)));
    assert_eq!(calls.len(), 3);
    let lines: Vec<_> = calls.iter().map(|&(_, id)| painted(&mut rig, id)).collect();
    assert!(
        lines
            .iter()
            .all(|line| (line.texts[0].x - lines[0].texts[0].x).abs() < 0.5)
    );
    let mail = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Note(n) if n.kind == ev_live::row::NoteKind::Mail),
    )[0]
    .1;
    let mail_inset = |rig: &mut Rig| {
        let row = painted(rig, mail);
        row.texts[0].y - row.rect.y
    };
    let open_inset = mail_inset(&mut rig);
    click_on(&mut rig, commentary, Hit::Fold);
    assert!(
        calls
            .iter()
            .all(|&(_, id)| screen::row(&mut rig, id).is_none())
    );
    assert_eq!(
        mail_inset(&mut rig),
        open_inset,
        "folding commentary must not move the text within the mail row"
    );
    click_on(&mut rig, commentary, Hit::Fold);
    assert_eq!(mail_inset(&mut rig), open_inset);
}

#[test]
fn commentary_disclosures_open_independently_inside_the_activity_group() {
    let mut j = turn();
    for (note, paths) in [
        ("Read the inputs.", &["input-only"][..]),
        ("Compare both logs.", &["left-log", "right-log"][..]),
        ("Check the output.", &["output-only"][..]),
    ] {
        let calls: Vec<_> = paths
            .iter()
            .map(|path| json!({"id":path,"name":"read_file","arguments":{"path":path}}))
            .collect();
        j.push(
            1,
            "message",
            json!({"role":"assistant","phase":"commentary","text":note,"tool_calls":calls}),
        );
        for path in paths {
            j.push(
                1,
                "message",
                json!({"role":"tool","tool_call_id":path,"text":"done"}),
            );
        }
    }
    let mut rig = Rig::with_journal(&j.text());
    let heads = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)));
    let [
        (_, outer),
        (first_at, first),
        (middle_at, middle),
        (last_at, last),
    ] = *heads.as_slice()
    else {
        panic!("expected an outer group and three commentary disclosures: {heads:?}");
    };
    let calls = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)));
    assert_eq!(calls.len(), 4);
    assert!(
        [first, middle, last]
            .into_iter()
            .all(|id| screen::row(&mut rig, id).is_none())
    );
    click_on(&mut rig, outer, Hit::Fold);
    assert!(
        [first, middle, last]
            .into_iter()
            .all(|id| screen::row(&mut rig, id).is_some())
    );
    assert!(
        calls
            .iter()
            .all(|&(_, id)| screen::row(&mut rig, id).is_some()),
        "opening Activity reveals the calls under each open-by-default commentary"
    );
    let heading = painted(&mut rig, middle);
    let title = heading.text("Compare both logs.").unwrap();
    let count = heading
        .text("2 calls")
        .expect("the commentary has its own call count");
    assert!(count.x > title.x + title.width);
    assert_eq!(count.ink, Some(ev_ui::slot::TEXT_DIM));
    rig.click(count.x + count.width / 2.0, count.y + count.height / 2.0);
    click_on(&mut rig, outer, Hit::Fold);
    assert!(screen::row(&mut rig, middle).is_none());
    click_on(&mut rig, outer, Hit::Fold);
    for compact in [false, true, false] {
        rig.desk().set_compact(compact);
        rig.nudge();
        if compact {
            assert!(screen::row(&mut rig, middle).is_none());
            click_on(&mut rig, outer, Hit::Fold);
        }
        let mut open = |at| rig.desk().feed().unwrap().fold_open(at);
        assert_eq!(
            [open(first_at), open(middle_at), open(last_at)],
            [Some(true), Some(false), Some(true)]
        );
        assert_eq!(
            calls
                .iter()
                .map(|&(_, id)| screen::row(&mut rig, id).is_some())
                .collect::<Vec<_>>(),
            [true, false, false, true]
        );
        assert_eq!(
            screen::shown(&mut rig)
                .iter()
                .filter(|row| row.has("Compare both logs."))
                .count(),
            1
        );
    }
}

#[test]
fn long_commentary_shows_a_running_mark_when_its_preview_cannot_fit() {
    let mut j = turn();
    j.push(1, "message", json!({
        "role":"assistant", "phase":"commentary",
        "text":"Inspect each generated configuration before proceeding with the build. ".repeat(3),
        "tool_calls":[{"id":"r","name":"read_file","arguments":{"path":"config-preview"}}]
    }));
    let mut rig = Rig::with_journal(&j.text());
    rig.resize(640.0, 800.0);
    let id = group(&mut rig);
    let snap = rig.desk().feed().unwrap().snapshot();
    assert!(snap.rows.iter().any(|row| row.id.0 == id && matches!(&*row.body,
        RowBody::Group(head) if head.running && head.preview.as_ref().is_some_and(|p| p.contains("config-preview")))));
    assert!(!painted(&mut rig, id).has("config-preview"));
    let status = marks(&mut rig, id);
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].1, Paint::indexed(ev_ui::slot::TEXT_DIM));
}

#[test]
fn a_pending_plan_shows_a_running_mark_without_a_preview() {
    let mut j = turn();
    j.push(1, "message", json!({"role":"assistant","phase":"commentary","text":"Read and set the plan.","tool_calls":[
        {"id":"r","name":"read_file","arguments":{"path":"config"}},
        {"id":"p","name":"plan","arguments":{"title":"T","steps":[{"text":"Check","status":"pending"}]}}
    ]}));
    j.push(
        1,
        "message",
        json!({"role":"tool","tool_call_id":"r","text":"ok"}),
    );
    let (mut rig, bus) = Rig::with_bus(&j.text());
    let group = group(&mut rig);
    let live = marks(&mut rig, group);
    assert_eq!(
        live.len(),
        1,
        "a pending plan has no call preview: {live:?}"
    );
    assert_eq!(live[0].1, Paint::indexed(ev_ui::slot::TEXT_DIM));

    j.push(
        2,
        "message",
        json!({"role":"tool","tool_call_id":"p","text":"ok","facts":{
            "plan":{"title":"T","steps":[{"text":"Check","status":"pending"}]}
        }}),
    );
    bus.append(j.text().lines().last().unwrap());
    rig.settle("the plan settles", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|row| matches!(&*row.body, RowBody::Plan(_)))
        })
    });
    assert!(marks(&mut rig, group).is_empty(), "a settled plan is idle");
}

#[test]
fn folding_a_group_preserves_the_call_result_opened_inside_it() {
    let mut j = turn();
    call(&mut j, "a", json!({"text": "opened result"}));
    call(&mut j, "b", json!({"text": "closed result"}));
    let mut rig = Rig::with_journal(&j.text());
    let group = group(&mut rig);
    let call = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)))[0].1;
    click_on(&mut rig, group, Hit::Fold);
    click_on(&mut rig, call, Hit::Fold);
    assert!(
        screen::shown(&mut rig)
            .iter()
            .any(|r| r.has("opened result"))
    );
    click_on(&mut rig, group, Hit::Fold);
    assert!(
        screen::shown(&mut rig)
            .iter()
            .all(|r| !r.has("opened result"))
    );
    click_on(&mut rig, group, Hit::Fold);
    let shown = screen::shown(&mut rig);
    assert!(shown.iter().any(|r| r.has("opened result")));
    assert!(shown.iter().all(|r| !r.has("closed result")));
}

#[test]
fn approvals_questions_notes_and_user_messages_end_a_group_on_screen() {
    for boundary in ["approval", "question", "note", "user"] {
        let mut j = turn();
        call(&mut j, "a", json!({"text": "one"}));
        call(&mut j, "b", json!({"text": "two"}));
        match boundary {
            "approval" => {
                j.push(
                    2,
                    "approval",
                    json!({"id": "ap", "call_id": "b", "tool": "read_file", "effect": "read b"}),
                );
                j.push(2, "decision", json!({"approval": "ap", "approved": true}));
            }
            "question" => {
                j.call(
                    2,
                    "q",
                    "ask",
                    json!({"questions": [{"question": "Which?"}]}),
                    Value::Null,
                );
                j.push(
                    2,
                    "question",
                    json!({"id": "qq", "call_id": "q", "questions": [{"question": "Which?"}]}),
                );
                j.push(
                    2,
                    "answer",
                    json!({"question": "qq", "answers": [{"text": "yes"}]}),
                );
            }
            "note" => {
                j.push(2, "voice", json!({"action": "start", "by": "me"}));
            }
            "user" => {
                j.push(
                    2,
                    "message",
                    json!({"role": "user", "text": "another prompt"}),
                );
            }
            _ => unreachable!(),
        }
        call(&mut j, "c", json!({"text": "three"}));
        call(&mut j, "d", json!({"text": "four"}));
        let mut rig = Rig::with_journal(&j.text());
        let heads = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)));
        let labels: Vec<_> = heads
            .iter()
            .map(|&(_, id)| painted(&mut rig, id).texts[0].text.clone())
            .collect();
        assert_eq!(labels, ["Read 2 files", "Read 2 files"], "{boundary}");
        click_on(&mut rig, heads[1].1, Hit::Fold);
        let shown = screen::shown(&mut rig);
        assert!(
            shown.iter().all(|r| !r.has("./a") && !r.has("./b")),
            "{boundary}"
        );
        assert!(shown.iter().any(|r| r.has("./c")), "{boundary}");
    }
}

#[test]
fn test_results_and_a_child_session_do_not_turn_one_call_into_a_group() {
    for name in ["tests", "subagent"] {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let all = std::fs::read_to_string(path).expect("fixture");
        if name == "tests" {
            let mut rig = Rig::with_journal(&all);
            let id = group(&mut rig);
            let header = painted(&mut rig, id);
            assert!(header.has("3 tests, 1 failed"), "{}", header.line());
        }
        // each fixture starts with a setup call before the call whose
        // nested rows are at issue; remove that pair of events.
        let journal = all
            .lines()
            .enumerate()
            .filter(|(n, _)| ![4, 5].contains(n))
            .enumerate()
            .map(|(n, (_, line))| {
                let mut event: Value = serde_json::from_str(line).expect("event");
                event["seq"] = json!(n + 1);
                event.to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut rig = Rig::with_journal(&journal);
        assert!(
            rows_where(&mut rig, |b| matches!(b, RowBody::Group(_))).is_empty(),
            "{name}"
        );
        let details = rows_where(&mut rig, |b| {
            matches!(b, RowBody::Tests(_) | RowBody::Child(_))
        });
        assert_eq!(details.len(), 1, "{name}");
        let row = painted(&mut rig, details[0].1);
        assert!(
            row.has(if name == "tests" {
                "Ran 3 tests"
            } else {
                "Run `nproc`"
            }),
            "{}",
            row.line()
        );
    }
}

#[test]
fn a_narrow_group_keeps_its_disclosure_status_and_summaries_apart() {
    let j = ev_desk::staged_feed::journal(ev_desk::staged_feed::FeedWorld::Groups);
    let mut rig = Rig::with_journal(&j.text());
    rig.send(ev_host::Event::Resized {
        size: (640.0, 800.0),
        scale: 2.0,
    });
    let groups = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)));
    for (index, id) in groups {
        let row = painted(&mut rig, id);
        let mut spans = {
            let feed = rig.desk().feed().expect("feed");
            let shown = feed
                .view()
                .surface()
                .shown_rows()
                .find(|r| r.id == id)
                .expect("shown");
            shown
                .chunk
                .expect("chunk")
                .texts()
                .iter()
                .map(|t| {
                    (
                        shown.rect.x + t.origin.x,
                        shown.rect.x + t.origin.x + t.lines.lines[0].width,
                    )
                })
                .collect::<Vec<_>>()
        };
        let mut icons = 0;
        for (instance, slot) in rig.script.handler().presenter().0.resolved() {
            let rect = instance.rect();
            let (x, y) = (rect.x + slot.offset[0], rect.y + slot.offset[1]);
            if instance.glyph_slot().is_some()
                && rect.w >= 10.0
                && y >= row.rect.y
                && y < row.rect.y + row.rect.h
                && x >= row.texts[0].x - 24.0
                && x < row.rect.x + row.rect.w
            {
                icons += 1;
                spans.push((x, x + rect.w));
            }
        }
        // a failure too long to count in words keeps an icon; nothing
        // else marks the line
        let RowBody::Group(head) = &*rig.desk().feed().unwrap().row(index).unwrap().body else {
            unreachable!()
        };
        let want = if head.failed > 0 && !row.has("failed") {
            2
        } else {
            1
        };
        assert_eq!(icons, want, "disclosure and status: {}", row.line());
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in spans.windows(2) {
            assert!(
                pair[0].1 <= pair[1].0 + 0.01,
                "overlap {pair:?}: {}",
                row.line()
            );
        }
    }
}
