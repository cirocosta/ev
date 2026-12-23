//! The editor widget through the real driver: frames, retained chunks,
//! input, wrapping, selection geometry, the input method.

#![allow(clippy::format_collect, clippy::assert_is_empty)]

use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_draw::text::FixedShaper;
use ev_edit::doc::Mode;
use ev_edit::editor::{EditorEvent, EditorStyle};
use ev_edit::palette::slot;
use ev_edit::testing::Rig;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent};

const CELL_WIDTH: f32 = 7.8;
const FIRST_CELL_X: f32 = 12.0 + 3.0 * CELL_WIDTH + 12.0 + 10.0;
const TOP_INSET: f32 = 8.0;
const FIRST_ROW_MIDDLE: f32 = TOP_INSET + 10.0;

fn rust_file(lines: usize) -> String {
    (0..lines)
        .map(|i| format!("fn f{i}(a: u32) -> u32 {{ a + {i} }} // line {i}\n"))
        .collect()
}

#[test]
fn it_opens_draws_the_lines_in_view_and_a_steady_frame_builds_nothing() {
    let mut rig = Rig::new("a.rs", &rust_file(500), 800.0, 400.0);
    rig.settle();
    let first = rig.editor().visible_lines();
    assert_eq!(first.start, 0);
    // 400 px of 20 px rows, less the footer
    assert!(first.len() >= 15 && first.len() <= 22, "{first:?}");
    assert_eq!(rig.editor().mode(), Mode::Normal);
    // let the highlighter answer, then a frame with nothing new builds nothing
    let t = std::time::Instant::now();
    while !rig.editor().highlighted() && t.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.nudge();
    }
    assert!(rig.editor().highlighted());
    rig.nudge();
    rig.nudge();
    assert_eq!(rig.editor().stats().cells_built, 0);
    assert_eq!(rig.editor().stats().gutters_built, 0);
    // the lines are still in view (no focus ring is drawn around the
    // editor any more, so a steady frame emits no transient instance)
    assert!(!rig.editor().visible_lines().is_empty());
}

#[test]
fn a_batched_ime_commit_does_not_slice_an_old_byte_window() {
    let mut rig = Rig::new("a.txt", "a", 800.0, 400.0);
    rig.press('i');
    for event in [
        TextEvent::Commit("é".into()),
        TextEvent::CommitReplacing {
            text: "b".into(),
            range: (0, 1),
        },
    ] {
        let time = rig.tick(10);
        rig.script.send(rig.window, Event::Text(event, time));
    }
    rig.settle();
    assert_eq!(rig.editor().text(), "éba");
}

#[test]
fn typing_rebuilds_one_line() {
    let mut rig = Rig::new("a.txt", &rust_file(100), 800.0, 400.0);
    rig.press('i');
    assert_eq!(rig.editor().mode(), Mode::Insert);
    rig.nudge();
    rig.commit("x");
    rig.nudge();
    let before = rig.editor().text();
    assert!(before.starts_with("xfn f0"));
    rig.commit("y");
    // the frame that typed built the line's cell and nothing else
    let s = rig.editor().stats();
    assert_eq!(s.cells_built, 1, "{s:?}");
    assert_eq!(s.gutters_built, 0);
    assert!(rig.editor().dirty());
    assert!(rig.editor().footer_text().1.starts_with("Modified"));
}

#[test]
fn the_footer_keeps_grapheme_and_scalar_columns_across_the_long_line_boundary() {
    let cluster = "e\u{301}";
    let prefix = cluster.repeat(5460);
    let mut rig = Rig::new(
        "a.txt",
        &format!("é\r\n{prefix}🙂X🙂Y\r\nend"),
        800.0,
        400.0,
    );
    rig.editor_mut()
        .document_mut()
        .place_cursor("é\r\n".len() + prefix.len());
    rig.nudge();
    assert_eq!(rig.editor().footer_text().1, "Ln 2, Col 5461");
    rig.key(Key::Right, Modifiers::NONE);
    assert_eq!(rig.editor().footer_text().1, "Ln 2, Col 5462");
    rig.key(Key::Right, Modifiers::NONE);
    assert_eq!(rig.editor().footer_text().1, "Ln 2, Col 10923");

    rig.press('x');
    assert_eq!(rig.editor().footer_text().1, "Modified  Ln 2, Col 10923");
    rig.press('u');
    assert_eq!(rig.editor().footer_text().1, "Ln 2, Col 10923");
    rig.key(Key::Right, Modifiers::NONE);
    assert_eq!(rig.editor().footer_text().1, "Ln 2, Col 10924");
}

#[test]
fn a_newline_renumbers_without_rebuilding_text() {
    let mut rig = Rig::new("a.txt", &rust_file(100), 800.0, 400.0);
    rig.press('o');
    rig.nudge();
    rig.key(Key::Enter, Modifiers::NONE);
    let s = rig.editor().stats();
    // the new lines and the renumbered gutters, not every line's text
    assert!(s.cells_built <= 3, "{s:?}");
    assert!(s.gutters_built >= 10, "{s:?}");
}

#[test]
fn scrolling_builds_only_the_lines_that_come_into_view() {
    let mut rig = Rig::new("a.txt", &rust_file(5000), 800.0, 400.0);
    rig.nudge();
    let before = rig.editor().visible_lines();
    rig.editor_mut().scroll_by(100.0);
    rig.nudge();
    let after = rig.editor().visible_lines();
    assert_eq!(after.start, before.start + 5);
    let s = rig.editor().stats();
    assert!(s.cells_built <= 6 && s.cells_built >= 5, "{s:?}");
    // a long jump
    rig.editor_mut().scroll_to_line(4000);
    rig.nudge();
    assert_eq!(rig.editor().visible_lines().start, 4000);
}

#[test]
fn vim_viewport_scroll_keeps_the_cursor_and_visual_anchor_when_possible() {
    let mut rig = Rig::new("a.txt", &rust_file(100), 800.0, 300.0);
    rig.press('5');
    rig.press('j');
    rig.press('l');
    let cursor = rig.editor().document().cursor();
    rig.key(Key::char('e'), Modifiers::CTRL);
    assert_eq!(rig.editor().visible_lines().start, 1);
    assert_eq!(rig.editor().document().cursor(), cursor);

    rig.press('v');
    rig.press('6');
    rig.key(Key::char('e'), Modifiers::CTRL);
    let doc = rig.editor().document();
    assert_eq!(rig.editor().visible_lines().start, 7);
    assert_eq!((doc.line(), doc.column()), (7, 1));
    assert_eq!(doc.selection_ranges(), vec![cursor..doc.cursor() + 1]);
    rig.key(Key::char('y'), Modifiers::CTRL);
    assert_eq!(rig.editor().visible_lines().start, 6);
    assert_eq!(rig.editor().document().line(), 7);
}

#[test]
fn vim_half_page_moves_the_cursor_and_remembers_the_count_in_both_directions() {
    let mut rig = Rig::new("a.txt", &"  row\n".repeat(100), 800.0, 300.0);
    rig.key(Key::char('d'), Modifiers::CTRL);
    let half = rig.editor().document().line();
    assert!((6..=7).contains(&half));
    assert_eq!(rig.editor().visible_lines().start, half);
    assert_eq!(rig.editor().document().column(), 2);

    let anchor = rig.editor().document().cursor();
    rig.press('v');
    rig.press('3');
    rig.key(Key::char('d'), Modifiers::CTRL);
    let doc = rig.editor().document();
    assert_eq!((doc.line(), doc.column()), (half + 3, 2));
    assert_eq!(doc.selection_ranges(), vec![anchor..doc.cursor() + 1]);
    rig.key(Key::char('u'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().line(), half);
    assert_eq!(rig.editor().visible_lines().start, half);

    rig.key(Key::Escape, Modifiers::NONE);
    for height in [400.0, 300.0] {
        rig.send(Event::Resized {
            size: (800.0, height),
            scale: 2.0,
        });
    }
    rig.key(Key::char('u'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().line(), 0);

    rig.press('3');
    rig.key(Key::char('d'), Modifiers::CTRL);
    rig.press('G');
    rig.key(Key::char('d'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().line(), 99);
    rig.key(Key::char('u'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().line(), 96);
}

#[test]
fn vim_half_page_keeps_whole_rows_with_fractional_line_height() {
    use ev_draw::text::FixedShaper;
    use ev_edit::editor::EditorStyle;

    let mut rig = Rig::new("a.txt", &rust_file(100), 800.0, 300.0);
    rig.editor_mut().set_style(EditorStyle {
        line_height: 19.9,
        ..EditorStyle::new(&FixedShaper)
    });
    rig.nudge();
    for key in ['5', 'j', '3'] {
        rig.press(key);
    }
    rig.key(Key::char('d'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().line(), 8);
    assert_eq!(rig.editor().visible_lines().start, 3);
}

#[test]
fn vim_half_page_moves_within_a_wrapped_line() {
    let mut rig = Rig::new("a.txt", &"text ".repeat(2000), 400.0, 300.0);
    rig.key(Key::char('d'), Modifiers::CTRL);
    let doc = rig.editor().document();
    assert_eq!(doc.line(), 0);
    assert!(
        doc.cursor() > 100,
        "cursor stayed near the start of the line"
    );
    rig.key(Key::char('u'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().cursor(), 0);
}

#[test]
fn vim_viewport_scroll_keeps_a_wrapped_cursor_on_screen() {
    let text = format!("top\n{}", "word ".repeat(1000));
    let mut rig = Rig::new("a.txt", &text, 400.0, 300.0);
    rig.press('G');
    rig.press('$');
    let end = rig.editor().document().cursor();
    rig.key(Key::char('y'), Modifiers::CTRL);
    assert_eq!(rig.editor().visible_lines().start, 0);
    let doc = rig.editor().document();
    assert_eq!(doc.line(), 1);
    assert!(doc.cursor() < end);
    // another Ctrl-Y at the top must not jump back to the wrapped line's end
    let visible_cursor = doc.cursor();
    rig.key(Key::char('y'), Modifiers::CTRL);
    assert_eq!(rig.editor().document().cursor(), visible_cursor);
}

#[test]
fn vim_viewport_scroll_follows_an_earlier_motion_in_the_same_frame() {
    use ev_host::{Scroll, ScrollUnit};

    let text = rust_file(100);
    let scroll_up = || {
        Event::Key(KeyEvent::new(KeyState::Down, Key::char('y')).with_modifiers(Modifiers::CTRL))
    };
    let go_to_end = Event::Key(KeyEvent::new(KeyState::Down, Key::char('G')));
    let wheel_to_end = Event::Scroll(
        Scroll::new((0.0, -10_000.0), ScrollUnit::Pixels).with_position((200.0, 100.0)),
    );
    for first in [go_to_end, wheel_to_end] {
        let mut sequential = Rig::new("a.txt", &text, 800.0, 300.0);
        sequential.send(first.clone());
        sequential.send(scroll_up());
        let mut batched = Rig::new("a.txt", &text, 800.0, 300.0);
        batched.script.send(batched.window, first);
        batched.script.send(batched.window, scroll_up());
        batched.settle();
        assert_eq!(
            batched.editor().visible_lines(),
            sequential.editor().visible_lines()
        );
        assert_eq!(
            batched.editor().document().cursor(),
            sequential.editor().document().cursor()
        );
    }
}

#[test]
fn vim_viewport_scroll_keeps_the_cursor_below_a_just_opened_find_bar() {
    use std::time::{Duration, Instant};

    let mut rig = Rig::new("a.txt", &rust_file(100), 800.0, 300.0);
    for key in "/fn f0".chars() {
        rig.press(key);
    }
    let ready = |rig: &Rig| {
        let doc = rig.editor().document();
        doc.find().results_ready(doc.buffer().revision())
    };
    let start = Instant::now();
    while !ready(&rig) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(2));
        rig.nudge();
    }
    assert!(ready(&rig), "search results did not arrive");
    assert_eq!(rig.editor().document().line(), 0);
    rig.script.send(
        rig.window,
        Event::Key(KeyEvent::new(KeyState::Down, Key::Enter)),
    );
    rig.script.send(
        rig.window,
        Event::Key(KeyEvent::new(KeyState::Down, Key::char('e')).with_modifiers(Modifiers::CTRL)),
    );
    rig.settle();
    let top = rig.editor().visible_lines().start;
    assert_eq!(top, 1);
    assert!(rig.editor().document().line() > top);
}

#[test]
fn a_click_places_the_cursor_on_the_glyph() {
    let mut rig = Rig::new("a.txt", "hello world\nsecond line\n", 800.0, 400.0);
    rig.nudge();
    let x = FIRST_CELL_X + 6.0 * CELL_WIDTH + 1.0;
    rig.click(x, FIRST_ROW_MIDDLE);
    assert_eq!(rig.editor().document().cursor(), 6);
    rig.click(x, FIRST_ROW_MIDDLE + 20.0);
    assert_eq!(rig.editor().document().cursor(), 12 + 6);
    // a click left of the text is the line's start; below the text, the last line's end
    rig.click(5.0, FIRST_ROW_MIDDLE);
    assert_eq!(rig.editor().document().cursor(), 0);
    rig.click(x, 300.0);
    // the file's final newline is not a line: the last line's end is the end
    assert_eq!(rig.editor().document().cursor(), 22);
    assert!(
        rig.editor().document().selection_ranges().is_empty(),
        "a click past the end selects nothing"
    );
}

#[test]
fn a_drag_selects_and_double_click_selects_a_word() {
    use ev_host::PointerKind;
    let mut rig = Rig::new("a.txt", "hello world\n", 800.0, 400.0);
    rig.nudge();
    let x = FIRST_CELL_X + 4.0 * CELL_WIDTH + 1.0;
    rig.pointer(PointerKind::Down, FIRST_CELL_X + 1.0, FIRST_ROW_MIDDLE, 1);
    rig.pointer(PointerKind::Moved, x, FIRST_ROW_MIDDLE, 1);
    rig.pointer(PointerKind::Up, x, FIRST_ROW_MIDDLE, 1);
    assert_eq!(rig.editor().document().selection_ranges(), vec![0..4]);
    let x = FIRST_CELL_X + 7.0 * CELL_WIDTH;
    rig.pointer(PointerKind::Down, x, FIRST_ROW_MIDDLE, 2);
    rig.pointer(PointerKind::Up, x, FIRST_ROW_MIDDLE, 2);
    assert_eq!(rig.editor().document().selection_ranges(), vec![6..11]);
}

#[test]
fn long_lines_wrap_and_arrow_keys_walk_rows() {
    let line = "abcdefghij".repeat(30);
    let text = format!("{line}\nshort\n");
    let mut rig = Rig::new("a.txt", &text, 400.0, 300.0);
    rig.nudge();
    let rows = |rig: &Rig| rig.editor().visible_lines();
    assert_eq!(rows(&rig).start, 0);
    // 300 columns in about 44 columns a row: several rows, so the second line is lower
    rig.key(Key::Down, Modifiers::NONE);
    let c = rig.editor().document().cursor();
    assert!(c > 10 && c < 100, "went down one row, not one line: {c}");
    rig.key(Key::Up, Modifiers::NONE);
    assert_eq!(rig.editor().document().cursor(), 0);

    let last_row = (line.len() - 1) / c * c;
    rig.editor_mut().document_mut().place_cursor(last_row);
    rig.key(Key::Down, Modifiers::NONE);
    assert_eq!(rig.editor().document().cursor(), line.len() + 1);
    rig.key(Key::Up, Modifiers::NONE);
    assert_eq!(rig.editor().document().cursor(), last_row);
}

#[test]
fn a_selection_covers_the_glyphs_it_names() {
    let mut rig = Rig::new("a.txt", "hello world\n", 800.0, 400.0);
    rig.nudge();
    rig.editor_mut().document_mut().select(2, 7);
    rig.nudge();
    let rects = {
        let e = rig.editor();
        let mut out = Vec::new();
        e.selection_rects(&mut |r| out.push(r));
        out
    };
    assert_eq!(rects.len(), 1);
    let r = rects[0];
    assert!(
        (r.x - (FIRST_CELL_X + 2.0 * CELL_WIDTH)).abs() < 0.01,
        "{r:?}"
    );
    assert!((r.w - 5.0 * CELL_WIDTH).abs() < 0.01, "{r:?}");
    assert!((r.h - 20.0).abs() < 0.01);
}

#[test]
fn the_input_method_is_on_in_insert_mode_only() {
    // 16 points remain above the footer and below the top inset.
    let mut rig = Rig::new("a.txt", "abc\nxyz\n", 800.0, 52.0);
    rig.nudge();
    let on = |rig: &Rig| {
        rig.script
            .window(rig.window)
            .and_then(|w| w.text_input())
            .is_some()
    };
    assert!(!on(&rig));
    rig.press('i');
    rig.nudge();
    assert!(on(&rig));
    let input = rig
        .script
        .window(rig.window)
        .unwrap()
        .text_input()
        .cloned()
        .unwrap();
    // the final newline is not text the editor shows
    assert_eq!(input.text, "abc\nxyz");
    assert_eq!(input.selection, (0, 0));
    let rect = input.rect;
    assert!((rect.y - TOP_INSET).abs() < f32::EPSILON, "{rect:?}");
    assert!((rect.x - FIRST_CELL_X).abs() < 0.01, "{rect:?}");
    rig.key(Key::Escape, Modifiers::NONE);
    rig.nudge();
    assert!(!on(&rig));
}

#[test]
fn save_close_and_the_events_the_application_gets() {
    let mut rig = Rig::new("a.txt", "abc\n", 800.0, 400.0);
    rig.press('x');
    rig.key(Key::char('s'), Modifiers::META);
    let events = rig.editor_mut().take_events();
    let save = events
        .iter()
        .find_map(|e| match e {
            EditorEvent::Save(r) => Some(r.clone()),
            _ => None,
        })
        .expect("a save request");
    assert_eq!(save.text, "bc\n");
    assert_eq!(save.version.as_deref(), Some("v1"));
    assert!(!save.close);
    // the application writes and answers
    assert!(!rig.editor_mut().save_succeeded(&save, Some("v2".into())));
    assert!(!rig.editor().dirty());
    assert_eq!(rig.editor().files.version.as_deref(), Some("v2"));
    // :q with edits refuses, :q! closes
    rig.press('x');
    for c in ":q".chars() {
        rig.press(c);
    }
    rig.key(Key::Enter, Modifiers::NONE);
    let events = rig.editor_mut().take_events();
    assert!(!events.contains(&EditorEvent::Close));
    assert_eq!(
        rig.editor().files.notice,
        "Unsaved changes. Use :w to save or :q! to discard."
    );
    for c in ":q!".chars() {
        rig.press(c);
    }
    rig.key(Key::Enter, Modifiers::NONE);
    assert!(rig.editor_mut().take_events().contains(&EditorEvent::Close));
}

#[test]
fn closing_with_edits_asks_and_a_failed_save_keeps_the_draft() {
    use ev_edit::session::{Control, Outcome};
    let mut rig = Rig::new("a.txt", "abc\n", 800.0, 400.0);
    rig.press('x');
    assert_eq!(rig.editor_mut().request_close(), Outcome::Asked);
    let d = rig.editor().dialog().unwrap();
    assert_eq!(d.buttons.len(), 3);
    rig.nudge();
    rig.editor_mut().apply(Control::SaveAndClose);
    let req = rig
        .editor_mut()
        .take_events()
        .into_iter()
        .find_map(|e| match e {
            EditorEvent::Save(r) => Some(r),
            _ => None,
        })
        .unwrap();
    assert!(req.close);
    rig.editor_mut()
        .save_failed(&req, Some("conflict"), "the file changed");
    assert!(rig.editor().dirty());
    assert!(rig.editor().files.notice.contains("The save conflicted"));
    rig.nudge();
    rig.editor_mut().apply(Control::ReloadFromDisk);
    assert_eq!(rig.editor().dialog().map(|d| d.buttons.len()), Some(2));
}

#[test]
fn find_highlights_matches_and_the_footer_counts() {
    let mut rig = Rig::new("a.txt", "one two\ntwo three\ntwo\n", 800.0, 400.0);
    rig.press('/');
    for c in "two".chars() {
        rig.press(c);
    }
    let t = std::time::Instant::now();
    while rig
        .editor()
        .document()
        .find()
        .count(rig.editor().document().buffer().revision())
        == "searching"
        && t.elapsed().as_secs() < 10
    {
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.nudge();
    }
    rig.nudge();
    assert!(
        rig.editor().footer_text().0.contains("/two  1 of 3"),
        "{:?}",
        rig.editor().footer_text()
    );
}

fn find_query(rig: &mut Rig, query: &str) {
    let doc = rig.editor_mut().document_mut();
    doc.set_find_query(query);
    doc.find_wait();
    rig.nudge();
}

fn find_highlights(rig: &Rig, active: bool) -> Vec<(Rect, Rect)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(instance, _)| {
            if active {
                instance.border_paint() == Paint::indexed(slot::FIND_ACTIVE)
            } else {
                instance.fill_paint() == Paint::indexed(slot::FIND_MATCH)
            }
        })
        .map(|(instance, slot)| {
            let [x, y, w, h] = slot.clip;
            (instance.rect(), Rect::new(x, y, w, h))
        })
        .collect()
}

#[test]
fn find_counts_zero_column_matches_without_highlight_geometry() {
    let marks = "\u{301}".repeat(8_192);
    let mut rig = Rig::new("marks.txt", &format!("e{marks}"), 480.0, 160.0);
    find_query(&mut rig, "\u{301}");
    assert!(rig.editor().footer_text().0.ends_with("1 of 8192"));
    assert!(find_highlights(&rig, false).is_empty());
    assert!(find_highlights(&rig, true).is_empty());
}

#[test]
fn find_highlights_follow_late_rows_of_a_wrapped_line() {
    let mut rig = Rig::new("a.txt", &"x ".repeat(8192), 480.0, 160.0);
    find_query(&mut rig, "x");
    assert!(rig.editor().footer_text().0.ends_with("1 of 8192"));
    assert!(!find_highlights(&rig, false).is_empty());
    let cursor = rig.editor().document().cursor();

    rig.editor_mut().scroll_by(3207.0);
    rig.nudge();
    assert_eq!(rig.editor().document().cursor(), cursor);
    assert!(rig.editor().footer_text().0.ends_with("1 of 8192"));
    let fills = find_highlights(&rig, false);
    // seven intersecting rows of 52 columns, with a match every other column
    assert_eq!(fills.len(), 7 * 26, "all matches in the viewport paint");
    assert!(fills.iter().all(|(r, clip)| !r.intersect(*clip).is_empty()));
    assert!(fills.iter().any(|(r, clip)| r.y < clip.y));
    assert!(fills.iter().any(|(r, clip)| r.y + r.h > clip.y + clip.h));

    rig.click(FIRST_CELL_X + 1.0, 55.0);
    rig.press('n');
    let active = rig.editor().document().find().active().unwrap();
    assert!(active > 2000);
    assert_eq!(find_highlights(&rig, true).len(), 1);
}

#[test]
fn find_highlights_a_match_starting_above_a_partial_wrapped_row() {
    let query = "x".repeat(480);
    let mut rig = Rig::new("a.txt", &query, 480.0, 160.0);
    find_query(&mut rig, &query);
    rig.editor_mut().scroll_by(27.0);
    rig.nudge();
    let fills = find_highlights(&rig, false);
    assert!(
        fills
            .iter()
            .any(|(r, clip)| r.y < clip.y && !r.intersect(*clip).is_empty())
    );
    assert_eq!(find_highlights(&rig, true), fills);
}

#[test]
fn find_highlights_a_wide_character_on_the_row_that_draws_it() {
    let text = format!("{}中{}", "x".repeat(51), "x".repeat(65));
    let mut rig = Rig::new("a.txt", &text, 480.0, 160.0);
    find_query(&mut rig, "中");
    let fills = find_highlights(&rig, false);
    assert_eq!(fills.len(), 1);
    assert_eq!(find_highlights(&rig, true), fills);
    let (r, _) = fills[0];
    assert!((r.x - (FIRST_CELL_X + 51.0 * CELL_WIDTH)).abs() < 0.01);
    assert!((r.y - TOP_INSET).abs() < 0.01);
    assert!((r.w - 2.0 * CELL_WIDTH).abs() < 0.01);
}

#[test]
fn find_highlights_clip_partial_tab_and_wide_glyphs_to_the_text_viewport() {
    use ev_host::{Scroll, ScrollUnit};

    for query in ["\t", "中"] {
        let fill = "x".repeat(100);
        let mut rig = Rig::new(
            "a.txt",
            &format!("a\tb中{fill}\n{fill}{query}"),
            240.0,
            180.0,
        );
        let mut style = EditorStyle::new(&FixedShaper);
        style.wrap = false;
        rig.editor_mut().set_style(style);
        rig.script.handler_mut().app_mut().clip_widths = Some((74.0, 240.0));
        find_query(&mut rig, query);
        assert!(rig.editor().footer_text().0.ends_with("1 of 2"));
        rig.send(Event::Scroll(
            Scroll::new((-(10.0 + 3.0 * CELL_WIDTH), 0.0), ScrollUnit::Pixels)
                .with_position((65.0, 80.0)),
        ));
        let fills = find_highlights(&rig, false);
        assert_eq!(fills.len(), 1, "{query:?}: {fills:?}");
        assert_eq!(find_highlights(&rig, true), fills);
        let (r, clip) = fills[0];
        let part = r.intersect(clip);
        assert!((clip.x - (FIRST_CELL_X - 10.0)).abs() < 0.01);
        assert!((clip.x + clip.w - 74.0).abs() < 0.01);
        assert!(
            part.w > 0.0 && part.w < r.w,
            "{query:?}: {r:?} with {clip:?}"
        );
        if query == "\t" {
            assert!(r.x < clip.x);
        } else {
            assert!(r.x + r.w > clip.x + clip.w);
        }
    }
}

#[test]
fn find_highlights_keep_the_visible_match_cap_and_active_outline() {
    let mut rig = Rig::new("a.txt", &"x".repeat(8192), 1400.0, 500.0);
    find_query(&mut rig, "x");
    assert_eq!(find_highlights(&rig, false).len(), 2000);
    assert!(rig.editor().footer_text().0.ends_with("1 of 8192"));

    let doc = rig.editor_mut().document_mut();
    doc.place_cursor(2099);
    doc.find_step(false);
    rig.nudge();
    assert!(rig.editor().footer_text().0.ends_with("2101 of 8192"));
    let fills = find_highlights(&rig, false);
    let rings = find_highlights(&rig, true);
    assert_eq!(fills.len(), 2000);
    assert_eq!(rings.len(), 1, "the visible active hit keeps its outline");
    assert!(fills.contains(&rings[0]));

    rig.editor_mut().scroll_by(500.0);
    rig.nudge();
    assert!(rig.editor().footer_text().0.ends_with("2101 of 8192"));
    assert_eq!(find_highlights(&rig, false).len(), 2000);
    assert!(find_highlights(&rig, true).is_empty());
}

#[test]
fn find_takes_the_keys_and_text_queued_after_cmd_f() {
    use ev_host::{Event, KeyEvent, KeyState, TextEvent};

    let text = "one beta\nbeta\n";
    for (insert, already_open) in [(false, false), (true, false), (true, true)] {
        let mut rig = Rig::new("a.txt", text, 800.0, 400.0);
        if insert {
            rig.press('i');
        }
        if already_open {
            rig.key(Key::char('f'), Modifiers::META);
            rig.commit("one");
            rig.key(Key::Escape, Modifiers::NONE);
            assert!(
                rig.script
                    .window(rig.window)
                    .and_then(|window| window.text_input())
                    .is_some_and(|input| input.text.starts_with("one beta\n")),
                "Escape returns native input to the editor"
            );
        }
        let time = rig.tick(1);
        rig.script.send(
            rig.window,
            Event::Key(
                KeyEvent::new(KeyState::Down, Key::char('f'))
                    .with_modifiers(Modifiers::META)
                    .with_time(time),
            ),
        );
        if already_open {
            rig.script.send(
                rig.window,
                Event::Key(KeyEvent::new(KeyState::Up, Key::Tab).with_time(time)),
            );
            rig.script.send(
                rig.window,
                Event::Key(
                    KeyEvent::new(KeyState::Down, Key::char('a'))
                        .with_modifiers(Modifiers::META)
                        .with_time(time),
                ),
            );
        }
        for ch in "beta".chars() {
            let text = ch.to_string();
            let event = if insert {
                Event::Text(TextEvent::Commit(text), time)
            } else {
                Event::Key(
                    KeyEvent::new(KeyState::Down, Key::char(ch))
                        .with_text(&text)
                        .with_time(time),
                )
            };
            rig.script.send(rig.window, event);
        }
        rig.settle();
        let doc = rig.editor().document();
        assert_eq!(
            doc.find().query(),
            "beta",
            "Insert mode: {insert}, already open: {already_open}"
        );
        assert_eq!(rig.editor().text(), text);
        assert!(!rig.editor().dirty());
        assert!(
            rig.script
                .window(rig.window)
                .and_then(|window| window.text_input())
                .is_some_and(|input| input.text == "beta"),
            "the native input method belongs to Find"
        );
        let start = std::time::Instant::now();
        while {
            let doc = rig.editor().document();
            doc.find().matches(doc.buffer().revision()).len() != 2
        } {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(1));
            rig.nudge();
        }
    }
}

#[test]
fn find_owns_native_input_from_its_first_frame() {
    use ev_host::{Event, KeyEvent, KeyState};

    let mut rig = Rig::new("a.txt", "beta\nbeta\n", 800.0, 400.0);
    let time = rig.tick(1);
    rig.script.send(
        rig.window,
        Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('f'))
                .with_modifiers(Modifiers::META)
                .with_time(time),
        ),
    );
    assert!(rig.frame());
    assert!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .is_some_and(|input| input.text.is_empty()),
        "the native input method belongs to the empty Find field"
    );
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('b'))
            .with_text("b")
            .with_time(time),
    ));
    assert_eq!(rig.editor().document().find().query(), "b");
    assert!(!rig.editor().dirty());
}

fn queue_find(rig: &mut Rig, text: &str) {
    use ev_host::{Event, KeyEvent, KeyState, TextEvent};

    let time = rig.tick(1);
    for event in [
        Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('f'))
                .with_modifiers(Modifiers::META)
                .with_time(time),
        ),
        Event::Text(TextEvent::Commit(text.into()), time),
    ] {
        rig.script.send(rig.window, event);
    }
}

fn find_then_return_to_editor(boundary: impl FnOnce(ev_host::Time) -> ev_host::Event) {
    use ev_host::{Event, TextEvent};

    let mut rig = Rig::new("a.txt", "one\nbeta\nbeta\n", 800.0, 400.0);
    rig.press('i');
    queue_find(&mut rig, "beta");
    let time = rig.tick(1);
    rig.script.send(rig.window, boundary(time));
    rig.script
        .send(rig.window, Event::Text(TextEvent::Commit("!".into()), time));
    rig.settle();
    assert_eq!(rig.editor().document().find().query(), "beta");
    assert_eq!(rig.editor().text(), "!one\nbeta\nbeta\n");

    let start = std::time::Instant::now();
    while {
        let doc = rig.editor().document();
        doc.find().matches(doc.buffer().revision()).len() != 2
    } {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(1));
        rig.nudge();
    }
    assert_eq!(rig.editor().document().cursor(), 1);
    assert!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .is_some_and(|input| input.text.starts_with("!one\nbeta"))
    );
}

#[test]
fn queued_escape_returns_input_from_find_to_the_editor() {
    use ev_host::{Event, KeyEvent, KeyState};
    find_then_return_to_editor(|time| {
        Event::Key(KeyEvent::new(KeyState::Down, Key::Escape).with_time(time))
    });
}

#[test]
fn queued_click_returns_input_from_find_to_the_editor() {
    use ev_host::{Button, Event, Pointer, PointerKind};
    find_then_return_to_editor(|time| {
        Event::Pointer(Pointer {
            kind: PointerKind::Down,
            position: (FIRST_CELL_X, FIRST_ROW_MIDDLE),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time,
        })
    });
}

#[test]
fn find_can_reopen_within_the_same_input_batch() {
    use ev_host::{Event, KeyEvent, KeyState};

    let text = "beta\n";
    let mut rig = Rig::new("a.txt", text, 800.0, 400.0);
    rig.press('i');
    queue_find(&mut rig, "be");
    let time = rig.tick(1);
    rig.script.send(
        rig.window,
        Event::Key(KeyEvent::new(KeyState::Down, Key::Escape).with_time(time)),
    );
    queue_find(&mut rig, "ta");
    rig.settle();
    assert_eq!(rig.editor().text(), text);
    assert_eq!(rig.editor().document().find().query(), "beta");
    assert_eq!(
        rig.script
            .window(rig.window)
            .unwrap()
            .text_input()
            .unwrap()
            .text,
        "beta"
    );
}

#[test]
fn a_preview_shows_source_and_changes_nothing() {
    let mut rig = Rig::new("a.rs", "fn main() {}\nlet x = 1;\n", 800.0, 400.0);
    rig.editor_mut().set_read_only(true);
    rig.nudge();
    let before = rig.editor().text();
    for c in "ixdd".chars() {
        rig.press(c);
    }
    rig.commit("hello");
    rig.key(Key::char('s'), Modifiers::META);
    rig.key(Key::char('x'), Modifiers::META);
    assert_eq!(rig.editor().text(), before);
    assert_eq!(rig.editor().mode(), Mode::Normal);
    assert_eq!(rig.editor().footer_text().0, "PREVIEW");
    assert!(!rig.editor().dirty());
    assert!(
        !rig.editor_mut()
            .take_events()
            .iter()
            .any(|e| matches!(e, EditorEvent::Save(_)))
    );
    // motions and selection work
    rig.press('j');
    assert_eq!(rig.editor().document().line(), 1);
    rig.key(Key::char('a'), Modifiers::META);
    assert_eq!(rig.editor().document().selection_ranges().len(), 1);
}

#[test]
fn an_idle_editor_draws_no_frames() {
    use std::time::Duration;
    let mut rig = Rig::new("a.rs", &rust_file(500), 800.0, 400.0);
    // the first answers of the highlighter are real changes: let them in
    rig.idle(Duration::from_millis(100), true);
    assert!(rig.editor().highlighted());
    let drawn = rig.idle(Duration::from_secs(2), true);
    assert_eq!(drawn, 0, "an idle editor drew {drawn} frames");
}

// --- saving while INSERT keeps its undo step open ---

fn take_save(rig: &mut Rig) -> ev_edit::session::SaveRequest {
    rig.editor_mut()
        .take_events()
        .into_iter()
        .find_map(|e| match e {
            EditorEvent::Save(r) => Some(r),
            _ => None,
        })
        .expect("a save request")
}

fn insert_typed(text: &str) -> Rig {
    let mut rig = Rig::new("a.txt", "x\n", 800.0, 400.0);
    rig.press('i');
    rig.commit(text);
    assert_eq!(rig.editor().mode(), Mode::Insert);
    rig
}

#[test]
fn saving_in_insert_is_clean_once_the_save_succeeds() {
    let mut rig = insert_typed("abc");
    assert!(rig.editor().dirty());
    rig.key(Key::char('s'), Modifiers::META);
    let save = take_save(&mut rig);
    assert_eq!(save.text, "abcx\n");
    assert!(!rig.editor_mut().save_succeeded(&save, Some("v2".into())));
    // still typing, and nothing has changed since the snapshot
    assert_eq!(rig.editor().mode(), Mode::Insert);
    assert!(!rig.editor().dirty());
    // leaving INSERT commits the step; the file stays clean
    rig.key(Key::Escape, Modifiers::NONE);
    assert_eq!(rig.editor().mode(), Mode::Normal);
    assert!(!rig.editor().dirty());
    // the response may also arrive after the step was committed
    let mut rig = insert_typed("abc");
    rig.key(Key::char('s'), Modifiers::META);
    let save = take_save(&mut rig);
    rig.key(Key::Escape, Modifiers::NONE);
    assert!(rig.editor().dirty());
    rig.editor_mut().save_succeeded(&save, None);
    assert!(!rig.editor().dirty());
}

#[test]
fn save_and_close_in_insert_closes_without_leaving_insert() {
    use ev_edit::session::{Control, Outcome};
    let mut rig = insert_typed("abc");
    assert_eq!(rig.editor_mut().request_close(), Outcome::Asked);
    rig.editor_mut().apply(Control::SaveAndClose);
    let save = take_save(&mut rig);
    assert!(save.close);
    assert!(rig.editor_mut().save_succeeded(&save, Some("v2".into())));
    assert!(rig.editor_mut().take_events().contains(&EditorEvent::Close));
}

#[test]
fn an_edit_during_the_save_stays_dirty_and_save_and_close_asks_again() {
    use ev_edit::session::{Control, Outcome};
    let mut rig = insert_typed("abc");
    assert_eq!(rig.editor_mut().request_close(), Outcome::Asked);
    rig.editor_mut().apply(Control::SaveAndClose);
    let save = take_save(&mut rig);
    // the reader types while the write is in flight
    rig.commit("d");
    assert!(!rig.editor_mut().save_succeeded(&save, Some("v2".into())));
    assert!(rig.editor().dirty());
    assert!(!rig.editor_mut().take_events().contains(&EditorEvent::Close));
    assert!(rig.editor().files.notice.contains("newer edits remain"));
    // committing the step does not make the newer text look saved
    rig.key(Key::Escape, Modifiers::NONE);
    assert!(rig.editor().dirty());
    assert_eq!(rig.editor_mut().request_close(), Outcome::Asked);
    rig.editor_mut().apply(Control::SaveAndClose);
    let again = take_save(&mut rig);
    assert_eq!(again.text, "abcdx\n");
    assert!(rig.editor_mut().save_succeeded(&again, Some("v3".into())));
    assert!(!rig.editor().dirty());
}

#[test]
fn a_save_in_insert_does_not_split_the_undo_step() {
    let mut rig = insert_typed("abc");
    rig.key(Key::char('s'), Modifiers::META);
    let save = take_save(&mut rig);
    rig.editor_mut().save_succeeded(&save, None);
    rig.commit("def");
    assert!(rig.editor().dirty());
    rig.key(Key::Escape, Modifiers::NONE);
    assert!(rig.editor().dirty());
    // one undo reverts the whole insert, as before the save
    rig.press('u');
    assert_eq!(rig.editor().text(), "x\n");
    assert!(rig.editor().dirty());
    rig.key(Key::char('r'), Modifiers::CTRL);
    assert_eq!(rig.editor().text(), "abcdefx\n");
    // that text was never written
    assert!(rig.editor().dirty());
}

#[test]
fn undo_and_redo_around_a_committed_save_follow_the_saved_text() {
    let mut rig = insert_typed("abc");
    rig.key(Key::char('s'), Modifiers::META);
    let save = take_save(&mut rig);
    rig.editor_mut().save_succeeded(&save, None);
    rig.key(Key::Escape, Modifiers::NONE);
    assert!(!rig.editor().dirty());
    rig.press('u');
    assert_eq!(rig.editor().text(), "x\n");
    assert!(rig.editor().dirty());
    rig.key(Key::char('r'), Modifiers::CTRL);
    assert_eq!(rig.editor().text(), "abcx\n");
    assert!(!rig.editor().dirty());
}

// --- selection rectangles stay proportional to the rows in view ---

fn selection_rect_count(rig: &Rig) -> usize {
    let mut n = 0;
    rig.editor().selection_rects(&mut |_| n += 1);
    n
}

#[test]
fn a_selected_wrapped_line_emits_only_the_rows_in_view() {
    const HEIGHT: f32 = 400.0;
    let mut counts = Vec::new();
    for size in [64usize << 10, 256 << 10, 1 << 20] {
        let line = "abcdefghij".repeat(size / 10);
        let text = format!("{line}\nshort\n");
        let mut rig = Rig::new("a.txt", &text, 800.0, HEIGHT);
        rig.press('V');
        assert_eq!(rig.editor().document().selection_ranges().len(), 1);
        // the logical selection is the whole line and its newline
        assert_eq!(
            rig.editor().document().selection_ranges()[0],
            0..line.len() + 1
        );
        for scrolled in [0.0, 5000.0] {
            rig.editor_mut().scroll_by(scrolled);
            rig.nudge();
            let n = selection_rect_count(&rig);
            // the window holds 20 rows of 20 px; allow a partial row each side
            assert!(
                (15..=25).contains(&n),
                "{size} bytes scrolled {scrolled}: {n} rects"
            );
            counts.push(n);
        }
    }
    // the count does not grow with the line
    assert!(
        counts.iter().all(|n| n.abs_diff(counts[0]) <= 1),
        "{counts:?}"
    );
}

#[test]
fn ranges_below_the_first_line_in_view_get_their_own_rows() {
    let text = "abcdefghij\n".repeat(200);
    let mut rig = Rig::new("a.txt", &text, 800.0, 400.0);
    rig.nudge();
    // line 7, columns 2..5, and a range on a line that is out of view
    for (at, rows) in [(7 * 11 + 2, 1), (150 * 11 + 2, 0)] {
        rig.editor_mut().document_mut().select(at, at + 3);
        rig.nudge();
        let mut rects = Vec::new();
        rig.editor().selection_rects(&mut |r| rects.push(r));
        assert_eq!(rects.len(), rows, "{at}");
        if let Some(r) = rects.first() {
            assert!((r.y - (TOP_INSET + 7.0 * 20.0)).abs() < 0.01, "{r:?}");
            assert!((r.w - 3.0 * CELL_WIDTH).abs() < 0.01, "{r:?}");
        }
    }
}

#[test]
fn a_long_notice_wraps_and_keeps_its_buttons_inside_the_editor() {
    let mut rig = Rig::new("a.txt", "abc\n", 600.0, 300.0);
    rig.editor_mut().files.save_failed(
        Some("conflict"),
        "the file changed on the server since it was loaded and nothing was written",
    );
    rig.nudge();
    rig.settle();
    let geometry = rig.script.handler().geometry();
    let found: Vec<_> = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.label() == "Reload from disk" || n.label() == "Copy draft")
        .map(|n| n.rect())
        .collect();
    assert!(!found.is_empty(), "the recovery buttons are declared");
    for rect in found {
        assert!(
            rect.x >= 0.0 && rect.x + rect.w <= 600.0,
            "a button hangs out of the editor: {rect:?}"
        );
    }
}

#[test]
fn a_notice_button_shows_its_question_without_another_input() {
    let mut rig = Rig::new("a.txt", "abc\n", 600.0, 300.0);
    rig.press('i');
    rig.commit("x");
    rig.editor_mut()
        .files
        .save_failed(Some("conflict"), "the file changed");
    rig.nudge();
    rig.settle();
    let find = |rig: &Rig, label: &str| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.label() == label)
            .map(|n| n.rect())
    };
    let reload = find(&rig, "Reload from disk").expect("the button");
    rig.click(reload.x + reload.w / 2.0, reload.y + reload.h / 2.0);
    // no more input: the frame the click caused must show the question
    assert!(find(&rig, "Discard draft").is_some(), "the question is up");
}

#[test]
fn a_presentation_hidden_editor_keeps_input_save_and_deferred_reveal_without_building_cells() {
    use ev_host::Host;
    let mut rig = Rig::new("a.txt", "original\n", 800.0, 400.0);
    rig.press('i');
    rig.commit("start");
    let ends = rig.script.window(rig.window).unwrap().composition_ends();
    rig.script.handler_mut().app_mut().presentation_visible = false;
    rig.nudge();
    let visible = rig.editor().visible_lines();
    rig.commit(&"hidden\n".repeat(200));
    assert_eq!(rig.editor().stats().cells_built, 0);
    assert_eq!(rig.editor().stats().lines_mapped, 0);
    assert_eq!(
        rig.editor().visible_lines(),
        visible,
        "reveal waits for presentation"
    );
    let input = rig.script.window(rig.window).unwrap().text_input().unwrap();
    assert!(input.text.contains("hidden"));
    assert_eq!(
        rig.script.window(rig.window).unwrap().composition_ends(),
        ends
    );
    rig.key(Key::char('s'), Modifiers::META);
    assert!(
        rig.editor_mut()
            .take_events()
            .iter()
            .any(|event| matches!(event, EditorEvent::Save(save) if save.text.contains("hidden")))
    );
    // a previous visible blink can fire once, then hidden input must stay idle.
    while let Some((at, _)) = rig.script.host().timers().first().copied() {
        rig.script.advance(at.since(rig.script.host().now()));
        rig.frame();
        assert!(rig.script.host().timers().is_empty());
    }
    rig.script.handler_mut().app_mut().presentation_visible = true;
    rig.nudge();
    assert!(rig.editor().visible_lines().start > 100);
    assert!(rig.editor().stats().cells_built > 0);
    assert!(!rig.script.host().timers().is_empty());
}

#[test]
fn inherited_clip_editor_slots_keep_full_wrapping_and_find_bounds() {
    let mut rig = Rig::new(
        "a.txt",
        &format!("{}\nsecond\n", "abcdefghij".repeat(30)),
        400.0,
        300.0,
    );
    rig.key(Key::Down, Modifiers::NONE);
    let next_row = rig.editor().document().cursor();
    rig.key(Key::Up, Modifiers::NONE);
    rig.script.handler_mut().app_mut().clip_widths = Some((80.0, 400.0));
    rig.script.handler_mut().app_mut().focus = true;
    rig.nudge();
    rig.nudge();
    rig.key(Key::Down, Modifiers::NONE);
    assert_eq!(
        rig.editor().document().cursor(),
        next_row,
        "clipping does not rewrap"
    );
    rig.editor_mut().document_mut().select(0, 200);
    rig.nudge();
    let clips = |rig: &Rig| {
        rig.script.handler().presenter().0.resolved()
        .filter(|(i, _)| i.glyph_slot().is_some() || matches!(i.fill_paint(), ev_draw::color::Paint::Indexed { index, .. } if index.0 == ev_edit::palette::slot::SELECTION))
        .map(|(_, slot)| slot.clip).collect::<Vec<_>>()
    };
    assert!(!clips(&rig).is_empty());
    assert!(
        clips(&rig)
            .iter()
            .all(|clip| clip[0] >= 0.0 && clip[0] + clip[2] <= 80.0)
    );
    rig.key(Key::char('f'), Modifiers::META);
    let geometry = rig.script.handler().geometry();
    let field = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|node| node.role() == ev_ui::Role::TextField && node.id() != rig.editor().node())
        .map(|node| node.rect());
    assert!(field.is_some(), "the live find field is declared");
    let field = field.unwrap();
    assert!(
        field.x + field.w > 80.0,
        "the find bar keeps full-width anchoring"
    );
    assert!(
        geometry
            .wheel_target(ev_draw::geom::Point::new(
                field.x + field.w / 2.0,
                field.y + field.h / 2.0
            ))
            .is_none()
    );
    assert!(
        clips(&rig)
            .iter()
            .all(|clip| clip[0] >= 0.0 && clip[0] + clip[2] <= 80.0)
    );
    rig.script.handler_mut().app_mut().clip_widths = Some((0.0, 400.0));
    rig.nudge();
    assert!(
        clips(&rig).is_empty(),
        "empty clips emit no editor or find glyph slots"
    );
}

#[test]
fn canceled_editor_capture_keeps_earlier_moves_and_valid_outside_releases() {
    use ev_host::{Button, Event, Pointer, PointerKind, Time};
    let mut rig = Rig::new("a.txt", &"abcdefghijklmnopqrst\n".repeat(100), 400.0, 300.0);
    let start = FIRST_CELL_X + 1.0;
    let y = FIRST_ROW_MIDDLE;
    let pointer = |kind, x, y| {
        Event::Pointer(Pointer {
            kind,
            position: (x, y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::from_nanos(1),
        })
    };
    rig.pointer(PointerKind::Down, start, y, 1);
    rig.script.send(
        rig.window,
        pointer(PointerKind::Moved, start + 4.0 * CELL_WIDTH, y),
    );
    rig.script.send(rig.window, Event::Focus(false));
    rig.script.send(rig.window, Event::Focus(true));
    rig.script.send(
        rig.window,
        pointer(PointerKind::Moved, start + 10.0 * CELL_WIDTH, y),
    );
    rig.nudge();
    assert_eq!(
        rig.editor().document().selection_ranges(),
        vec![0..4],
        "only moves before cancellation belong to the old drag"
    );
    rig.pointer(PointerKind::Moved, start + 12.0 * CELL_WIDTH, y, 1);
    assert_eq!(rig.editor().document().selection_ranges(), vec![0..4]);
    rig.pointer(PointerKind::Down, start, y, 1);
    rig.pointer(PointerKind::Moved, 500.0, y, 1);
    rig.pointer(PointerKind::Up, 500.0, y, 1);
    assert_eq!(
        rig.editor().document().selection_ranges(),
        vec![0..20],
        "an owned release outside the viewport still completes selection"
    );
    // cancellation with no later pointer must also stop edge scrolling.
    rig.pointer(PointerKind::Down, start, y, 1);
    rig.pointer(PointerKind::Moved, start, 500.0, 1);
    let before_cancel = rig.editor().visible_lines();
    rig.send(Event::Focus(false));
    assert_eq!(
        rig.editor().visible_lines(),
        before_cancel,
        "cancellation stops edge scrolling before layout"
    );
    let selected = rig.editor().document().selection_ranges();
    rig.pointer(PointerKind::Moved, start + 12.0 * CELL_WIDTH, y, 1);
    assert_eq!(rig.editor().document().selection_ranges(), selected);
}

#[test]
fn scripted_pointer_capture_survives_separate_feed_frames() {
    use ev_host::{Button, Event, Pointer, PointerKind, Time};
    let mut rig = Rig::new("a.txt", "abcdefghijklmnopqrst\n", 400.0, 300.0);
    let start = FIRST_CELL_X + 1.0;
    let pointer = |kind, col: f32| {
        Event::Pointer(Pointer {
            kind,
            position: (start + col * CELL_WIDTH, FIRST_ROW_MIDDLE),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::from_nanos(1),
        })
    };
    rig.editor_mut().feed(pointer(PointerKind::Down, 0.0));
    rig.nudge();
    rig.editor_mut().feed(pointer(PointerKind::Moved, 6.0));
    rig.nudge();
    assert_eq!(rig.editor().document().selection_ranges(), vec![0..6]);
    rig.editor_mut().feed(pointer(PointerKind::Up, 8.0));
    rig.nudge();
    assert_eq!(rig.editor().document().selection_ranges(), vec![0..8]);
    rig.editor_mut().feed(pointer(PointerKind::Moved, 12.0));
    rig.nudge();
    assert_eq!(
        rig.editor().document().selection_ranges(),
        vec![0..8],
        "release ends scripted capture"
    );
}
