//! Search this chat (`docs/desk.md#search`): exact and case
//! sensitive, over messages, answers and tool output including what is
//! folded; the scan runs on a worker.

use crate::common;

use common::{Rig, journal, more_turns};
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, code};
use ev_live::RowBody;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// Searches for `text` and waits for the scan: the first query is typed
/// into the field (Cmd-F first), a later one replaces the field's text.
fn search_for(rig: &mut Rig, text: &str) {
    if rig.desk().feed().expect("feed").searching() {
        let feed = rig.desk().feed().expect("feed");
        feed.search().expect("search").field.set_text(text);
        feed.search_changed();
    } else {
        rig.cmd('f', code::F);
        rig.type_text(text);
    }
    rig.settle("the scan is done", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(query, _)| query == text))
    });
}

fn count(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("feed")
        .search()
        .expect("a search")
        .count()
        .to_owned()
}

fn press(rig: &mut Rig, c: char, shift: bool) {
    let typed = if shift { c.to_ascii_uppercase() } else { c };
    let modifiers = if shift {
        Modifiers::SHIFT
    } else {
        Modifiers::NONE
    };
    rig.key(
        Key::Char { base: c, typed },
        modifiers,
        match c {
            'n' => code::N,
            _ => 0,
        },
    );
}

#[test]
fn matching_is_exact_and_case_sensitive_over_messages_and_answers() {
    let mut rig = Rig::with_journal(&journal(&[
        ("find the needle", "an answer with a Needle and a needle"),
        ("and another", "none here"),
    ]));
    search_for(&mut rig, "needle");
    // the prompt and the lowercase one of the answer: not "Needle"
    assert_eq!(
        rig.desk().feed().expect("feed").found(),
        Some(("needle", 2))
    );
    assert_eq!(count(&mut rig), "1 of 2");
    search_for(&mut rig, "needleX");
    assert_eq!(count(&mut rig), "no match");
}

#[test]
fn the_first_match_is_highlighted_before_the_reader_steps() {
    use ev_desk::theme::slots;
    use ev_draw::color::Paint;

    let mut rig = Rig::with_journal(&journal(&[("first folio", "last folio")]));
    search_for(&mut rig, "folio");
    assert_eq!(count(&mut rig), "1 of 2");
    let mut highlights: Vec<_> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter_map(|(item, at)| {
            let paint = item.fill_paint();
            let selected = paint == Paint::indexed(slots::MATCH_CURRENT);
            (selected || paint == Paint::indexed(slots::MATCH))
                .then(|| (item.rect().y + at.offset[1], selected))
        })
        .collect();
    highlights.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(highlights.len(), 2);
    assert!(highlights[0].1 && !highlights[1].1, "{highlights:?}");
}

#[test]
fn while_searching_a_letter_before_n_in_one_frame_hands_nothing_to_the_box() {
    let mut rig = Rig::with_journal(&journal(&[("one a", "two a"), ("three a", "four a")]));
    search_for(&mut rig, "a");
    assert_eq!(count(&mut rig), "1 of 4");
    rig.desk().focus_feed();
    rig.nudge();
    // `x`, then `n`, before one frame: the search keeps its keys
    for (c, hardware) in [('x', code::X), ('n', code::N)] {
        rig.send(ev_host::Event::Key(
            ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Char { base: c, typed: c })
                .with_code(hardware)
                .with_text(&c.to_string()),
        ));
    }
    rig.pump();
    assert_eq!(count(&mut rig), "2 of 4", "`n` moved to the next match");
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.searching());
    assert_eq!(feed.composer.field.text(), "", "nothing went to the box");
}

#[test]
fn enter_and_shift_enter_move_n_and_shift_n_move_in_the_feed_and_escape_closes() {
    let mut rig = Rig::with_journal(&journal(&[("one a", "two a"), ("three a", "four a")]));
    // a draft that search leaves alone
    rig.cmd('l', code::L);
    rig.type_text("my draft");
    search_for(&mut rig, "a");
    // "a" is in every word that has it: 4 prompts and answers, plus "answer"
    assert_eq!(count(&mut rig), "1 of 4");
    // Enter in the field goes on, Shift-Enter goes back, both wrapping
    rig.enter(false);
    assert_eq!(count(&mut rig), "2 of 4");
    rig.enter(false);
    rig.enter(false);
    rig.enter(false);
    assert_eq!(count(&mut rig), "1 of 4", "it wraps");
    rig.enter(true);
    assert_eq!(count(&mut rig), "4 of 4", "Shift-Enter goes back, wrapping");
    // with the feed's keyboard, n and N do the same
    rig.desk().focus_feed();
    rig.nudge();
    press(&mut rig, 'n', false);
    assert_eq!(count(&mut rig), "1 of 4");
    press(&mut rig, 'n', true);
    assert_eq!(count(&mut rig), "4 of 4");
    // `/` in the feed takes the field again, its query selected
    rig.key(
        Key::Char {
            base: '/',
            typed: '/',
        },
        Modifiers::NONE,
        0,
    );
    rig.type_text("one");
    assert_eq!(
        rig.desk()
            .feed()
            .expect("feed")
            .search()
            .expect("still searching")
            .field
            .text(),
        "one",
        "typing replaced the query"
    );
    // Esc in the field closes the search; the draft is where it was
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().feed().expect("feed").searching());
    let draft = rig
        .desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned();
    assert_eq!(draft, "my draft");
}

#[test]
fn a_match_inside_a_folded_tool_result_opens_it() {
    let journal = std::fs::read_to_string(format!("{FIXTURE}/shell.jsonl")).expect("fixture");
    let mut rig = Rig::with_journal(&journal);
    let (id, index) = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .enumerate()
            .find(|(_, r)| matches!(&*r.body, RowBody::Output(o) if o.text().contains("Files excluding .git")))
            .map(|(at, r)| (r.id.0, at))
            .expect("the output row")
    };
    // the result is hidden under its call until the reader opens it: one
    // of the rows above it that it nests under is folded
    let hidden = |rig: &mut Rig| {
        let feed = rig.desk().feed().expect("feed");
        let mut depth = feed.row(index).expect("the output").depth;
        let mut found = false;
        for at in (0..index).rev() {
            let row = feed.row(at).expect("row");
            if row.depth < depth {
                depth = row.depth;
                found |= feed.view().surface().is_folded(row.id.0);
            }
        }
        found
    };
    assert!(hidden(&mut rig), "the output starts folded under its call");
    search_for(&mut rig, "Files excluding");
    // the command that printed it holds the text too
    assert_eq!(count(&mut rig), "1 of 2");
    assert!(!hidden(&mut rig), "the match opened what hid it");
    let _ = id;
}

#[test]
fn a_match_in_commentary_output_opens_only_its_own_path() {
    use common::{events::Journal, screen};
    use ev_desk::feed::hit::Hit;
    use serde_json::json;

    let mut log = Journal::new(json!({}));
    log.push(0, "turn.start", json!({"id":"t"}));
    for (id, note, output) in [
        ("a", "Check the config.", "configuration loaded"),
        ("b", "Verify the result.", "distinct nested result"),
    ] {
        log.push(
            1,
            "message",
            json!({"role":"assistant","phase":"commentary","text":note,
            "tool_calls":[{"id":id,"name":"shell","arguments":{"command":"true"}}]}),
        );
        log.push(
            2,
            "message",
            json!({"role":"tool","tool_call_id":id,"text":output}),
        );
    }
    let mut rig = Rig::with_journal(&log.text());
    let groups = screen::rows_where(&mut rig, |body| matches!(body, RowBody::Group(_)));
    let [(_, outer), (_, sibling), (_, match_group)] = *groups.as_slice() else {
        panic!("expected the outer fold and two inner folds: {groups:?}");
    };
    for id in [outer, sibling, match_group, outer] {
        screen::click_on(&mut rig, id, Hit::Fold);
    }
    let output = screen::rows_where(&mut rig, |body| {
        matches!(body,
        RowBody::Output(output) if output.text().contains("distinct nested result"))
    })[0]
        .1;
    let hidden = |rig: &mut Rig| screen::row(rig, output).is_none();
    assert!(hidden(&mut rig));
    search_for(&mut rig, "distinct nested result");
    assert!(!hidden(&mut rig));
    let surface = rig.desk().feed().unwrap().view().surface();
    assert!(!surface.is_folded(outer));
    assert!(!surface.is_folded(match_group));
    assert!(surface.is_folded(sibling));
}

#[test]
fn a_match_in_the_hidden_part_of_a_cut_prompt_opens_the_prompt() {
    let prompt = (1..=20)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = Rig::with_journal(&journal(&[(&prompt, "ok")]));
    let (cut, id) = {
        let feed = rig.desk().feed().expect("feed");
        let at = feed
            .snapshot()
            .rows
            .iter()
            .position(|r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("line 15")))
            .expect("the prompt");
        (at, feed.row(at).expect("row").id.0)
    };
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .is_folded(id)
    );
    search_for(&mut rig, "line 15");
    assert!(
        !rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .is_folded(id),
        "line 15 is past the sixth: the prompt opened ({cut})"
    );
    // a match in the visible part leaves it cut
    let mut rig = Rig::with_journal(&journal(&[(&prompt, "ok")]));
    search_for(&mut rig, "line 2");
    let id = rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("line 15")))
        .map(|r| r.id.0)
        .expect("row");
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .is_folded(id)
    );
}

#[test]
fn a_match_in_a_collapsed_group_opens_the_group_and_keeps_compact_on() {
    let mut rig = Rig::new_paused(common::calm(), 1);
    rig.ready();
    assert!(
        rig.desk().compact(),
        "fresh Desk starts with groups collapsed"
    );
    // a result inside a group: the first output under a group's header
    let (text, group, output) = {
        let feed = rig.desk().feed().expect("feed");
        let rows: Vec<_> = feed.snapshot().rows.iter().cloned().collect();
        rows.iter()
            .enumerate()
            .filter(|(_, r)| matches!(&*r.body, RowBody::Group(_)))
            .find_map(|(at, head)| {
                rows[at + 1..]
                    .iter()
                    .take_while(|r| r.depth > head.depth)
                    .find_map(|r| match &*r.body {
                        RowBody::Output(o) if !o.text().trim().is_empty() => Some((
                            o.text().lines().next().unwrap_or("").trim().to_owned(),
                            head.id.0,
                            r.id.0,
                        )),
                        _ => None,
                    })
            })
            .expect("a group with a result")
    };
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .is_folded(group)
    );
    search_for(&mut rig, &text);
    rig.desk().focus_feed();
    rig.nudge();
    // n until the reader is on that result (the line may occur elsewhere)
    for _ in 0..40 {
        let feed = rig.desk().feed().expect("feed");
        let search = feed.search().expect("search");
        let on = search
            .current()
            .and_then(|at| search.set().get(at))
            .map(|m| m.row);
        if on == Some(output) {
            break;
        }
        press(&mut rig, 'n', false);
    }
    assert!(rig.desk().compact(), "a jump keeps Compact on");
    assert!(
        !rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .is_folded(group),
        "the group that holds the match opened"
    );
}

#[test]
fn a_query_over_fifty_thousand_rows_is_scanned_on_a_worker() {
    let turns: Vec<(String, String)> = (0..12_500)
        .map(|n| (format!("prompt {n}"), format!("answer {n}")))
        .collect();
    let refs: Vec<(&str, &str)> = turns
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (mut rig, bus) = Rig::with_bus(&journal(&refs));
    let rows = rig.desk().feed().expect("feed").snapshot().rows.len();
    assert!(rows >= 50_000, "{rows} rows");
    search_for(&mut rig, "answer 12345");
    assert_eq!(count(&mut rig), "1 of 1");
    let search = rig.desk().feed().expect("feed").search().expect("search");
    // the worker read the rows; the UI thread read a window around the view
    assert!(
        search.scanned() >= rows as u64,
        "the worker scanned {}",
        search.scanned()
    );
    assert!(
        search.ui_rows() < 6_000,
        "the UI thread read {} rows of {rows}",
        search.ui_rows()
    );
    let scanned = search.scanned();
    bus.append(&more_turns(turns.len(), &[("more", "answer 12345 again")]));
    rig.settle("the new answer also matches", |desk| {
        desk.feed()
            .is_some_and(|f| f.found() == Some(("answer 12345", 2)))
    });
    assert_eq!(count(&mut rig), "1 of 2");
    let search = rig.desk().feed().expect("feed").search().expect("search");
    let read = search.scanned() - scanned;
    assert!(read < 16, "the worker reread {read} rows for one turn");
    // typing more does not make the UI thread's share grow with the rows
    let before = search.ui_rows();
    search_for(&mut rig, "answer 12345 ");
    let search = rig.desk().feed().expect("feed").search().expect("search");
    assert!(search.ui_rows() - before < 6_000);
}

#[test]
fn catching_up_a_hidden_feed_only_searches_the_new_turns_and_neighbor() {
    let mut first = vec![("prompt", "answer"); 350];
    first[100].1 = "needle";
    let (mut rig, bus) = Rig::with_bus(&journal(&first));
    search_for(&mut rig, "needle");
    let feed = rig.desk().feed().expect("feed");
    let rows = feed.snapshot().rows.len();
    let scanned = feed.search().unwrap().scanned();
    let gate = feed.catch_gate();
    rig.desk().set_settings_open(true);
    rig.nudge();
    bus.append(&more_turns(first.len(), &first));
    rig.settle("new turns available while hidden", |desk| {
        desk.feed()
            .is_some_and(|f| f.slot().load().rows.len() == 2 * rows)
    });
    gate.hold();
    rig.desk().set_settings_open(false);
    rig.nudge();
    let catching = rig.desk().feed().expect("feed").catching();
    gate.release();
    assert!(catching, "the tab should catch up on a worker");
    rig.settle("both answers found after catching up", |desk| {
        desk.feed()
            .is_some_and(|f| f.found() == Some(("needle", 2)))
    });
    assert_eq!(count(&mut rig), "1 of 2");
    let read = rig.desk().feed().unwrap().search().unwrap().scanned() - scanned;
    assert_eq!(read, rows as u64 + 1);
}

#[test]
fn the_count_ends_with_a_plus_at_one_hundred_thousand() {
    // 2,600 answers of forty `x`: more than 100,000 matches of "x"
    let answer = "x ".repeat(40);
    let turns = vec![("p", answer.as_str()); 2_600];
    let mut rig = Rig::with_journal(&journal(&turns));
    search_for(&mut rig, "x");
    let found = rig.desk().feed().expect("feed").found().expect("done").1;
    assert_eq!(found, 100_000, "the scan stops at the cap");
    assert_eq!(count(&mut rig), "1 of 100,000+");
}

#[test]
fn a_query_that_changes_while_a_search_runs_shows_only_the_last() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("alpha beta", "gamma delta")]));
    rig.cmd('f', code::F);
    // two queries, one frame apart: the first scan is cancelled or dropped
    for text in ["alpha", "delta"] {
        let feed = rig.desk().feed().expect("feed");
        feed.search().expect("search").field.set_text(text);
        feed.search_changed();
    }
    rig.settle("the last scan is done", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(q, n)| q == "delta" && n == 1))
    });
    // the snapshot grows while the matches stand: they follow it
    bus.append(&more_turns(1, &[("delta again", "more delta")]));
    rig.settle("the matches follow the snapshot", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(q, n)| q == "delta" && n == 3))
    });
}

#[test]
fn metadata_only_updates_do_not_rescan_the_feed() {
    let turns = vec![("question", "an answer with needle"); 256];
    let (mut rig, bus) = Rig::with_bus(&journal(&turns));
    search_for(&mut rig, "needle");
    let feed = rig.desk().feed().expect("feed");
    let rows = feed.snapshot().rows.clone();
    let seq = feed.snapshot().seq;
    let search = feed.search().expect("search");
    let scanned = search.scanned();
    let epoch = search.set().epoch();
    let count = search.count().to_owned();
    assert!(scanned >= rows.len() as u64);

    let title = serde_json::json!({
        "seq": seq + 1, "time": "2026-10-18T10:01:00Z", "type": "meta",
        "meta": {"title": "New title", "client": "test"}
    });
    bus.append(&title.to_string());
    rig.settle("title adopted", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().seq == seq + 1)
    });
    rig.nudge();
    rig.settle("search idle", |desk| {
        desk.feed().is_some_and(|f| f.found().is_some())
    });
    let feed = rig.desk().feed().expect("feed");
    assert!(rows.ptr_eq(&feed.snapshot().rows), "unchanged row tree");
    let search = feed.search().expect("search");
    assert_eq!(search.count(), count);
    assert_eq!(search.scanned(), scanned, "metadata triggered a scan");
    assert_eq!(search.set().epoch(), epoch);
}

#[test]
fn unrelated_output_does_not_move_the_match_the_reader_selected_or_the_view() {
    // two matches in one answer far down the feed; n selects the second;
    // output that matches nothing arrives and the matches are scanned
    // again: the second stays selected and the view stays put
    let filler: Vec<(String, String)> = (0..60)
        .map(|n| (format!("question {n}"), format!("a long answer number {n}")))
        .collect();
    let mut turns: Vec<(&str, &str)> = filler
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    turns[55].1 = "the needle is here, and the needle is also here";
    let (mut rig, bus) = Rig::with_bus(&journal(&turns));
    search_for(&mut rig, "needle");
    rig.enter(false);
    assert_eq!(count(&mut rig), "2 of 2");
    rig.pump();
    let epoch = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .expect("feed")
            .search()
            .expect("search")
            .set()
            .epoch()
    };
    let (anchor, before) = (
        rig.desk().feed().expect("feed").view().surface().anchor(),
        epoch(&mut rig),
    );
    bus.append(&more_turns(60, &[("unrelated", "output")]));
    rig.settle("the matches were scanned again", |desk| {
        desk.feed().is_some_and(|f| {
            f.found().is_some_and(|(q, n)| q == "needle" && n == 2)
                && f.search_epoch() != Some(before)
        })
    });
    rig.pump();
    assert_eq!(
        count(&mut rig),
        "2 of 2",
        "the second match is still selected"
    );
    assert_eq!(
        rig.desk().feed().expect("feed").view().surface().anchor(),
        anchor,
        "the view did not move"
    );
}

#[test]
fn escape_leaves_search_at_the_current_match_and_with_none_goes_back() {
    // a decided difference from the old viewer, which went back to where
    // the reader was: they looked for the match, so they stay at it
    let turns: Vec<(String, String)> = (0..60)
        .map(|n| {
            (
                format!("prompt {n}"),
                if n == 59 {
                    "the needle".to_owned()
                } else {
                    format!("answer {n}")
                },
            )
        })
        .collect();
    let refs: Vec<(&str, &str)> = turns
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let mut rig = Rig::with_journal(&journal(&refs));
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_to_top();
    rig.nudge();
    let before = rig.desk().feed().expect("feed").anchor();
    search_for(&mut rig, "needle");
    let during = rig.desk().feed().expect("feed").anchor();
    assert_ne!(during, before, "the reader was taken to the match");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().feed().expect("feed").searching());
    assert_eq!(
        rig.desk().feed().expect("feed").anchor(),
        during,
        "the view stays at the match"
    );
    // a query with no match leaves the view where it was
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_to_top();
    rig.nudge();
    let top = rig.desk().feed().expect("feed").anchor();
    search_for(&mut rig, "no such words anywhere");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().feed().expect("feed").anchor(), top, "and back");
}

#[test]
fn a_query_is_limited_to_four_kibibytes() {
    let mut rig = Rig::with_journal(&journal(&[("p", "a")]));
    rig.cmd('f', code::F);
    rig.type_text(&"é".repeat(3000));
    let len = rig
        .desk()
        .feed()
        .expect("feed")
        .search()
        .expect("search")
        .field
        .text()
        .len();
    assert!(len <= 4096 && len > 4000, "{len} bytes, cut on a character");
}

#[test]
fn pane_folds_background_search_and_reveal_are_saved_for_their_own_session() {
    use ev_desk::persist::Persist;
    use ev_desk::record::Records;
    use ev_host::{Event, KeyEvent, KeyState, TextEvent, Time};
    use ev_live::SessionKey;
    use std::collections::HashSet;
    for search in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let journal = std::fs::read_to_string(format!("{FIXTURE}/shell.jsonl")).unwrap();
        let (mut rig, _bus) = Rig::with_records(&journal, dir.path());
        rig.settle("the fixture feed is drawn", |desk| {
            desk.feed().is_some_and(|feed| {
                matches!(feed.snapshot().status, ev_live::Status::Live)
                    && feed.view().layout().is_some()
            })
        });
        let a = SessionKey::new("alpha", "fixture");
        let b = SessionKey::new("alpha", "peer");
        let origin = rig.desk().panes().command();
        rig.desk().open_session_beside(origin, &b);
        rig.nudge();
        rig.settle("the fixture feed is drawn", |desk| {
            desk.feed().is_some_and(|feed| {
                matches!(feed.snapshot().status, ev_live::Status::Live)
                    && feed.view().layout().is_some()
            })
        });
        let b_folds = rig.desk().feed().unwrap().folds();
        rig.desk().open_session(&a);
        rig.nudge();
        let output = rig.desk().feed().unwrap().snapshot().rows.iter()
            .find_map(|row| matches!(&*row.body, RowBody::Output(o) if o.text().contains("Files excluding .git"))
                .then_some(row.id.0)).unwrap();
        assert!(rig.desk().feed().unwrap().folds().expanded.is_empty());
        if search {
            rig.cmd('f', code::F);
            rig.send(Event::Text(
                TextEvent::Commit("Files excluding".into()),
                Time::default(),
            ));
        } else {
            // citations queue this reveal; it is consumed in the next frame.
            rig.desk().feed().unwrap().show_row(output);
        }
        // deliver navigation before the next frame can adopt the scan/reveal.
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(']'))
                .with_modifiers(Modifiers::ALT | Modifiers::META)
                .with_code(code::RIGHT_BRACKET),
        ));
        rig.settle("the background feed opens its hidden match", |desk| {
            let tab = desk.tabs().get(desk.tabs().find(&a).unwrap()).unwrap();
            !tab.data.folds().expanded.is_empty()
                && (!search || tab.data.found() == Some(("Files excluding", 2)))
        });
        assert_eq!(rig.desk().active_key(), Some(&b));
        rig.type_text("still in peer");
        let (a_folds, b_after) = {
            let desk = rig.desk();
            let tab = desk.tabs().get(desk.tabs().find(&a).unwrap()).unwrap();
            (tab.data.folds(), desk.feed().unwrap().folds())
        };
        assert_eq!(b_folds, b_after);
        assert_eq!(
            rig.desk().feed().unwrap().composer.field.text(),
            "still in peer"
        );
        rig.desk().shutdown();
        drop(rig);
        let (_persist, restored) = Persist::open(Records::new(dir.path())).unwrap();
        let saved = restored.session(&a);
        assert_eq!(
            saved.expanded.into_iter().collect::<HashSet<_>>(),
            a_folds.expanded.iter().copied().collect::<HashSet<_>>(),
            "background folds survive a restart for A"
        );
        assert_eq!(
            restored
                .session(&b)
                .expanded
                .into_iter()
                .collect::<HashSet<_>>(),
            b_folds.expanded.iter().copied().collect::<HashSet<_>>()
        );
    }
}

#[test]
fn a_selection_is_dragged_on_while_rows_arrive_under_find() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("needle", "alpha beta gamma delta")]));
    search_for(&mut rig, "needle");
    rig.pump();
    let [start, mid, end] = {
        let feed = rig.desk().feed().expect("feed");
        let id = feed
            .snapshot()
            .rows
            .iter()
            .find(|r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("alpha")))
            .map(|r| r.id.0);
        let surface = feed.view().surface();
        let row = surface.shown_rows().find(|r| Some(r.id) == id).unwrap();
        [0, 5, 16].map(|at| common::text_point(&row, at))
    };
    let pointer = |rig: &mut Rig, kind, at: ev_draw::geom::Point| {
        rig.send(Event::Pointer(Pointer::new(kind, (at.x, at.y))));
        rig.pump();
    };
    pointer(&mut rig, PointerKind::Down, start);
    pointer(&mut rig, PointerKind::Moved, mid);
    let scan = rig.desk().feed().expect("feed").search_epoch();
    bus.append(&more_turns(1, &[("unrelated", "output")]));
    rig.settle("the new rows are searched", |d| {
        d.feed()
            .is_some_and(|f| f.search_epoch() != scan && f.found().is_some())
    });
    rig.pump();
    pointer(&mut rig, PointerKind::Moved, end);
    pointer(&mut rig, PointerKind::Up, end);
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("alpha beta gamma")
    );
}
