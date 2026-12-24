//! Long messages are cut: a prompt by its lines, an older answer by its
//! height (`docs/desk.md`, "Messages").

use crate::common;

use common::{Rig, journal, more_turns};
use ev_desk::feed::hit::Hit;
use ev_draw::geom::Point;
use ev_host::{Event, Pointer, PointerKind};
use ev_live::RowBody;
use ev_live::row::model::Role;
use ev_ui::Click;
use ev_ui::surface::{Anchor, SurfaceHit};

/// `(index, id)` of the text rows of `role`.
fn text_rows(rig: &mut Rig, role: Role) -> Vec<(usize, u64)> {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(&*r.body, RowBody::Text(t) if t.role == role))
        .map(|(at, r)| (at, r.id.0))
        .collect()
}

fn folded(rig: &mut Rig, id: u64) -> bool {
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .is_folded(id)
}

fn click_control(rig: &mut Rig, index: usize) {
    let id = rig
        .desk()
        .feed()
        .expect("feed")
        .row(index)
        .expect("row")
        .id
        .0;
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Clip.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

fn lines(n: usize) -> String {
    (1..=n)
        .map(|k| format!("line {k}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_prompt_of_ten_lines_is_cut_to_six_and_one_of_nine_is_not() {
    for (count, cut) in [(9, false), (10, true), (30, true)] {
        let mut rig = Rig::with_journal(&journal(&[(&lines(count), "ok")]));
        let rows = text_rows(&mut rig, Role::User);
        assert_eq!(rows.len(), 1, "one block of {count} lines");
        let clip = rig
            .desk()
            .feed()
            .expect("feed")
            .clip_of(rows[0].1)
            .map(|c| c.kind);
        match (cut, clip) {
            (false, None) => {}
            (
                true,
                Some(ev_desk::feed::clip::ClipKind::Cut {
                    lines: shown,
                    hidden,
                }),
            ) => {
                assert_eq!(shown, 6, "the preview shows 6 lines");
                assert_eq!(
                    hidden,
                    u32::try_from(count - 6).expect("small"),
                    "N lines more"
                );
            }
            (cut, clip) => panic!("{count} lines: cut {cut}, clip {clip:?}"),
        }
    }
}

#[test]
fn a_split_prompt_paragraph_counts_and_copies_the_original_line_breaks() {
    use ev_desk::feed::clip::ClipKind;
    let text = format!("{}\n\n\n\nlast paragraph", lines(41));
    let mut rig = Rig::with_journal(&journal(&[(&text, "ok")]));
    let rows = text_rows(&mut rig, Role::User);
    assert_eq!(rows.len(), 3);
    let feed = rig.desk().feed().expect("feed");
    let (range, role) = feed.message(rows[0].0).expect("prompt");
    let clip = feed.clip_of(rows[0].1).expect("cut");
    assert_eq!(
        (clip.kind, feed.message_source(range, role)),
        (
            ClipKind::Cut {
                lines: 6,
                hidden: 37
            },
            text,
        )
    );
}

#[test]
fn a_prompt_of_several_paragraphs_is_cut_inside_the_block_that_holds_the_sixth_line() {
    // paragraphs of 3 lines, repeated source blanks collapse to a visual
    // line between: lines 1-3, 5-7, 9-11
    let text = ["a\nb\nc", "d\ne\nf", "g\nh\ni"].join("\n\n\n\n");
    let mut rig = Rig::with_journal(&journal(&[(&text, "ok")]));
    let rows = text_rows(&mut rig, Role::User);
    assert_eq!(rows.len(), 3);
    let feed = rig.desk().feed().expect("feed");
    let kinds: Vec<_> = rows.iter().map(|&(_, id)| feed.clip_of(id)).collect();
    assert!(kinds[0].is_none(), "the first paragraph shows whole");
    // the 6th line is the 2nd of the second paragraph (lines 5, 6, 7)
    let second = kinds[1].expect("the cut row");
    assert!(matches!(
        second.kind,
        ev_desk::feed::clip::ClipKind::Cut {
            lines: 2,
            hidden: 5
        }
    ));
    assert_eq!(
        kinds[2].map(|c| c.kind),
        Some(ev_desk::feed::clip::ClipKind::Tail)
    );
}

#[test]
fn show_more_opens_the_whole_prompt_and_show_less_folds_it_again() {
    let mut rig = Rig::with_journal(&journal(&[(&lines(20), "ok")]));
    let (at, id) = text_rows(&mut rig, Role::User)[0];
    assert!(folded(&mut rig, id), "a cut prompt starts folded");
    click_control(&mut rig, at);
    assert!(!folded(&mut rig, id), "Show more opens it");
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .folds()
            .expanded
            .contains(&id)
    );
    click_control(&mut rig, at);
    assert!(folded(&mut rig, id), "Show less folds it again");
    assert!(
        !rig.desk()
            .feed()
            .expect("feed")
            .folds()
            .expanded
            .contains(&id)
    );
}

#[test]
fn the_tail_of_a_cut_prompt_is_hidden_until_it_opens() {
    let text = ["a\nb\nc", "d\ne\nf", "g\nh\ni"].join("\n\n");
    let mut rig = Rig::with_journal(&journal(&[(&text, "ok")]));
    let rows = text_rows(&mut rig, Role::User);
    let (cut_at, cut) = rows[1];
    let tail = rows[2].1;
    assert!(folded(&mut rig, cut), "the cut row folds the tail");
    // a click on the last row's control (when open) finds the cut row
    assert_eq!(
        rig.desk().feed().expect("feed").cut_row(rows[2].0),
        Some(cut_at)
    );
    click_control(&mut rig, cut_at);
    assert!(!folded(&mut rig, cut));
    let feed = rig.desk().feed().expect("feed");
    let surface = feed.view().surface();
    assert!(surface.row_rect(tail).is_some());
}

/// An answer of `n` paragraphs, each a line of 40 characters.
fn paragraphs(n: usize) -> String {
    (1..=n)
        .map(|k| format!("paragraph {k} with a line of some length"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn to_top(rig: &mut Rig) {
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_to_top();
    rig.nudge();
    rig.nudge();
}

fn clip_kind(rig: &mut Rig, id: u64) -> Option<ev_desk::feed::clip::ClipKind> {
    rig.desk().feed().expect("feed").clip_of(id).map(|c| c.kind)
}

#[test]
fn an_older_tall_answer_is_cut_and_the_latest_answer_is_always_whole() {
    let long = paragraphs(30);
    let mut rig = Rig::with_journal(&journal(&[
        ("first", &long),
        ("second", "short"),
        ("third", &long),
    ]));
    to_top(&mut rig);
    let answers = text_rows(&mut rig, Role::Answer);
    assert_eq!(answers.len(), 61, "30 + 1 + 30 paragraphs");
    let older = &answers[..30];
    let latest = &answers[31..];
    // the older answer is taller than 240 px: a preview, then a fold
    let cut_at = older
        .iter()
        .position(|&(_, id)| {
            matches!(
                clip_kind(&mut rig, id),
                Some(ev_desk::feed::clip::ClipKind::Cut { .. })
            )
        })
        .expect("a cut row");
    assert!(cut_at < 29, "rows follow the cut");
    assert!(folded(&mut rig, older[cut_at].1));
    for &(_, id) in &older[cut_at + 1..] {
        assert_eq!(
            clip_kind(&mut rig, id),
            Some(ev_desk::feed::clip::ClipKind::Tail)
        );
    }
    // the latest answer is shown in full
    for &(_, id) in latest {
        assert_eq!(
            clip_kind(&mut rig, id),
            None,
            "the latest answer is not cut"
        );
    }
    // the short answer in between fits and is not cut either
    assert_eq!(clip_kind(&mut rig, answers[30].1), None);
}

#[test]
fn view_more_opens_an_older_answer_and_view_less_folds_it_again() {
    let long = paragraphs(30);
    let mut rig = Rig::with_journal(&journal(&[("first", &long), ("second", &long)]));
    to_top(&mut rig);
    let answers = text_rows(&mut rig, Role::Answer);
    let older = &answers[..30];
    let (cut_at, cut_id) = older
        .iter()
        .find(|&&(_, id)| {
            matches!(
                clip_kind(&mut rig, id),
                Some(ev_desk::feed::clip::ClipKind::Cut { .. })
            )
        })
        .copied()
        .expect("a cut row");
    let head = older[0].1;
    assert!(folded(&mut rig, cut_id));
    click_control(&mut rig, cut_at);
    assert!(!folded(&mut rig, cut_id), "View more opens the answer");
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .folds()
            .expanded
            .contains(&head)
    );
    // "View less" is on the last row and finds the cut row
    let (last, last_id) = older[29];
    assert_eq!(rig.desk().feed().expect("feed").cut_row(last), Some(cut_at));
    // read to its end: the rows above it are laid out as it scrolls
    let surface = |rig: &mut Rig| {
        let anchor = Anchor::Row {
            id: last_id,
            offset: 300.0,
        };
        let feed = rig.desk().feed().expect("feed");
        feed.reader_scrolled();
        feed.view().surface_mut().scroll_to(anchor);
        rig.nudge();
    };
    surface(&mut rig);
    surface(&mut rig);
    click_control(&mut rig, last);
    assert!(folded(&mut rig, cut_id), "View less folds it again");
    rig.nudge();
    let surface = rig.desk().feed().expect("feed").view().surface();
    let (view, top) = (
        surface.shown_viewport(),
        surface.row_top(cut_id).expect("a row"),
    );
    assert!(
        (view.y..view.y + view.h).contains(&top),
        "the row that folded it is at {top}, the view is {view:?}"
    );
}

#[test]
fn an_answer_that_was_the_latest_stays_open_when_a_newer_one_arrives() {
    let long = paragraphs(30);
    let (mut rig, bus) = Rig::with_bus(&journal(&[("first", &long)]));
    to_top(&mut rig);
    let first = text_rows(&mut rig, Role::Answer);
    assert!(
        first
            .iter()
            .all(|&(_, id)| clip_kind(&mut rig, id).is_none())
    );
    bus.append(&more_turns(1, &[("second", &long)]));
    rig.settle("the second answer is in", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .rows
                .iter()
                .filter(|r| matches!(&*r.body, RowBody::Text(t) if t.role == Role::Answer))
                .count()
                == 60
        })
    });
    to_top(&mut rig);
    // the first answer is cut now, and open: the reader was reading it
    let cut = first
        .iter()
        .find(|&&(_, id)| {
            matches!(
                clip_kind(&mut rig, id),
                Some(ev_desk::feed::clip::ClipKind::Cut { .. })
            )
        })
        .copied()
        .expect("the former latest answer has a View less");
    assert!(!folded(&mut rig, cut.1), "it stays as the reader had it");
}

fn hover_row(rig: &mut Rig, id: u64) {
    let rect = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .row_rect(id)
        .expect("a rect");
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (rect.x + 200.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
}

const MARKDOWN: &str = "# Title\n\nSome **bold**, *slanted*, `code` and a [link](https://example.com/x).\n\n- one\n- two\n  - nested\n\n> quoted\n\n```rust\nfn main() {}\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |";

#[test]
fn a_copied_table_keeps_every_column() {
    let table = "|  | b | c |\n| --- | --- | --- |\n| 1 |  | 3 |\n| 4 | 5 |  |\n| 7 |  | 9 |";
    let mut rig = Rig::with_journal(&journal(&[("table", table)]));
    let ids = text_rows(&mut rig, Role::Answer);
    let (start, end) = {
        let surface = rig.desk().feed().expect("feed").view().surface();
        let row = |at: usize| surface.shown_rows().find(|r| r.id == ids[at].1).unwrap();
        let last = row(3);
        let cells = last.chunk.expect("painted").texts();
        let cell = cells.iter().max_by_key(|t| t.selection_start).unwrap();
        let caret = cell
            .lines
            .caret(&cell.shaped, 1, ev_draw::text::Affinity::Downstream);
        let end = Point::new(
            last.rect.x + cell.origin.x + caret.x + 0.1,
            last.rect.y + cell.origin.y + caret.y + caret.h / 2.0,
        );
        (common::text_point(&row(0), 0), end)
    };
    rig.drag_text(start, end);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("\tb\tc\n1\t\t3\n4\t5\t\n7\t\t9")
    );
}

#[test]
fn drag_selects_rendered_text_across_prose_and_code_in_both_directions() {
    let answer = "ev is an **AI coding** agent.\n\n```text\n  café\n  next\n```";
    let mut rig = Rig::with_journal(&journal(&[("describe ev", answer)]));
    let ids = text_rows(&mut rig, Role::Answer);
    let (prose, code) = {
        let feed = rig.desk().feed().expect("feed");
        let surface = feed.view().surface();
        let point = |index: usize, byte| {
            let row = surface
                .shown_rows()
                .find(|row| row.id == ids[index].1)
                .unwrap();
            common::text_point(&row, byte)
        };
        (point(0, 9), point(1, 8))
    };
    for (start, end) in [(prose, code), (code, prose)] {
        rig.drag_text(start, end);
        rig.cmd('c', ev_host::code::C);
        assert_eq!(
            rig.script.host().clipboard.as_deref(),
            Some("AI coding agent.\n  café\n"),
        );
    }
}

fn selection_pointer(rig: &mut Rig, kind: PointerKind, point: Point, clicks: u8) {
    rig.send(Event::Pointer(
        Pointer::new(kind, (point.x, point.y)).with_clicks(clicks),
    ));
    rig.pump();
}

#[test]
fn double_click_selects_the_word_and_dragging_keeps_whole_words() {
    let answer = "alpha **beta** gamma";
    let mut rig = Rig::with_journal(&journal(&[("prompt", answer)]));
    let id = text_rows(&mut rig, Role::Answer)[0].1;
    let (alpha, beta, gamma) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = |byte| {
            let row = surface.shown_rows().find(|row| row.id == id).unwrap();
            common::text_point(&row, byte)
        };
        let (a, space) = (point(9), point(10));
        // the second half of the final glyph rounds to the following space
        // as a caret, but the word selection must still hit beta.
        let beta = Point::new(a.x + (space.x - a.x) * 0.8, a.y);
        (point(1), beta, point(13))
    };
    selection_pointer(&mut rig, PointerKind::Down, beta, 2);
    selection_pointer(&mut rig, PointerKind::Up, beta, 2);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));

    selection_pointer(&mut rig, PointerKind::Down, beta, 2);
    for (end, want) in [(gamma, "beta gamma"), (alpha, "alpha beta")] {
        selection_pointer(&mut rig, PointerKind::Moved, end, 0);
        rig.cmd('c', ev_host::code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(want));
    }
    selection_pointer(&mut rig, PointerKind::Up, alpha, 2);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("alpha beta"));
}

#[test]
fn consecutive_clicks_preserve_links_and_copy_unicode_and_code_identifiers() {
    let url = "https://example.com/selection";
    let link = "e\u{301} tail";
    let prose = "👩‍💻 writes Rust";
    let answer = format!("[{link}]({url})\n\n{prose}\n\n```rust\nlet snake_case = 1;\n```");
    let mut rig = Rig::with_journal(&journal(&[("prompt", &answer)]));
    let ids = text_rows(&mut rig, Role::Answer);
    let (link_at, prose_at, code_at) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = |row: usize, byte| {
            let row = surface.shown_rows().find(|r| r.id == ids[row].1).unwrap();
            common::text_point(&row, byte)
        };
        (point(0, 0), point(1, 0), point(2, 7))
    };
    for (point, word, line) in [(link_at, "e\u{301}", link), (prose_at, "👩‍💻", prose)] {
        for clicks in [1, 2, 3] {
            selection_pointer(&mut rig, PointerKind::Down, point, clicks);
            selection_pointer(&mut rig, PointerKind::Up, point, clicks);
            if clicks >= 2 {
                rig.cmd('c', ev_host::code::C);
                let want = if clicks == 2 { word } else { line };
                assert_eq!(rig.script.host().clipboard.as_deref(), Some(want));
            }
            assert_eq!(
                rig.opened(),
                [url],
                "only the original click opens the link"
            );
        }
    }
    selection_pointer(&mut rig, PointerKind::Down, code_at, 2);
    selection_pointer(&mut rig, PointerKind::Up, code_at, 2);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("snake_case"));
}

#[test]
fn triple_click_keeps_wrapped_and_blank_code_lines_at_a_chunk_boundary() {
    let prefix = "line\n".repeat(39);
    let wrapped = format!("  {}tail", "chunk ".repeat(72));
    let last = "  final_call()";
    let answer = format!("```text\n{prefix}{wrapped}\n\n{last}\n```");
    let mut rig = Rig::with_journal(&journal(&[("prompt", &answer)]));
    rig.resize(1400.0, 1200.0);
    let ids = text_rows(&mut rig, Role::Answer);
    assert_eq!(ids.len(), 2);
    rig.settle("both code chunks painted", |desk| {
        let surface = desk.feed().unwrap().view().surface();
        ids.iter().all(|(_, id)| {
            surface
                .shown_rows()
                .any(|row| row.id == *id && row.chunk.is_some())
        })
    });
    let (tail, blank, final_call) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = |chunk: usize, byte: usize| {
            let row = surface
                .shown_rows()
                .find(|row| row.id == ids[chunk].1)
                .unwrap();
            common::text_point(&row, u32::try_from(byte).unwrap())
        };
        let tail = point(0, prefix.len() + wrapped.len() - 3);
        assert!(tail.y > point(0, prefix.len()).y, "the code line wraps");
        (tail, point(1, 0), point(1, 5))
    };
    selection_pointer(&mut rig, PointerKind::Down, tail, 3);
    selection_pointer(&mut rig, PointerKind::Up, tail, 3);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(wrapped.as_str())
    );

    selection_pointer(&mut rig, PointerKind::Down, blank, 3);
    selection_pointer(&mut rig, PointerKind::Moved, final_call, 0);
    selection_pointer(&mut rig, PointerKind::Up, final_call, 3);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("\n  final_call()")
    );

    selection_pointer(&mut rig, PointerKind::Down, final_call, 3);
    selection_pointer(&mut rig, PointerKind::Moved, tail, 0);
    selection_pointer(&mut rig, PointerKind::Up, tail, 3);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(format!("{wrapped}\n\n{last}").as_str())
    );
}

#[test]
fn selecting_across_a_code_chunk_keeps_its_blank_lines() {
    let prefix = "line\n".repeat(35);
    let answer = format!("```text\n{prefix}before\n\n\n\n\nnext line\n```");
    let mut rig = Rig::with_journal(&journal(&[("copy this", &answer)]));
    rig.resize(1400.0, 1200.0);
    let ids = text_rows(&mut rig, Role::Answer);
    rig.settle("both code chunks painted", |desk| {
        let surface = desk.feed().unwrap().view().surface();
        ids.iter().all(|(_, id)| {
            surface
                .shown_rows()
                .any(|row| row.id == *id && row.chunk.is_some())
        })
    });
    let (before, after) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = |index: usize, byte| {
            let row = surface
                .shown_rows()
                .find(|row| row.id == ids[index].1)
                .unwrap();
            common::text_point(&row, byte)
        };
        (point(0, u32::try_from(prefix.len()).unwrap()), point(1, 4))
    };
    for (start, end) in [(before, after), (after, before)] {
        rig.drag_text(start, end);
        rig.cmd('c', ev_host::code::C);
        assert_eq!(
            rig.script.host().clipboard.as_deref(),
            Some("before\n\n\n\n\nnext")
        );
    }
}

#[test]
fn hovering_a_message_shows_copy_and_fork_and_copy_puts_its_source_on_the_clipboard() {
    let mut rig = Rig::with_journal(&journal(&[("  the prompt  ", MARKDOWN)]));
    // nothing hovered: no controls
    assert!(rig.center_of("Copy message").is_none());
    let user = text_rows(&mut rig, Role::User)[0].1;
    hover_row(&mut rig, user);
    assert!(
        rig.center_of("Fork from this turn").is_some(),
        "the fork control is there"
    );
    let copy = rig.center_of("Copy message").expect("the copy control");
    rig.click(copy.x, copy.y);
    // the prompt, without surrounding space
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("the prompt"));
    // an answer copies as the Markdown source its blocks make
    let answers = text_rows(&mut rig, Role::Answer);
    hover_row(&mut rig, answers[0].1);
    let copy = rig.center_of("Copy answer").expect("the copy control");
    rig.click(copy.x, copy.y);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(MARKDOWN));
}

#[test]
fn copying_a_prompt_preserves_repeated_blank_lines_and_row_boundaries() {
    let paragraph = lines(45);
    let prompt = format!("  first\n\n\n{paragraph}\n\n\n\nlast  ");
    let mut rig = Rig::with_journal(&journal(&[(&prompt, "done")]));
    to_top(&mut rig);
    let first = text_rows(&mut rig, Role::User)[0].1;
    hover_row(&mut rig, first);
    let copy = rig.center_of("Copy message").expect("the copy control");
    rig.click(copy.x, copy.y);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(prompt.trim()));
}

#[test]
fn copying_a_prompt_normalizes_whitespace_only_lines_and_crlf() {
    let expected = format!("first{}last", "\n".repeat(70_001));
    let prompt = format!("  first{}last  ", "\r\n ".repeat(70_000) + "\r\n");
    let mut rig = Rig::with_journal(&journal(&[(&prompt, "done")]));
    to_top(&mut rig);
    let first = text_rows(&mut rig, Role::User)[0].1;
    hover_row(&mut rig, first);
    let copy = rig.center_of("Copy message").expect("the copy control");
    rig.click(copy.x, copy.y);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(expected.as_str())
    );
}

#[test]
fn copying_a_prompt_trims_unicode_whitespace_at_both_edges() {
    let prompt = "\u{00a0}\n\nhello\n\n\u{00a0}";
    let mut rig = Rig::with_journal(&journal(&[(prompt, "done")]));
    to_top(&mut rig);
    let first = text_rows(&mut rig, Role::User)[0].1;
    hover_row(&mut rig, first);
    let copy = rig.center_of("Copy message").expect("the copy control");
    rig.click(copy.x, copy.y);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("hello"));
}

#[test]
fn a_copied_answer_keeps_its_code_links_and_tables() {
    // code is cut in rows of 40 lines, and the 40th is blank
    let code = format!("{}\n\n{}", lines(39), lines(20));
    let answer = format!(
        "```text\n{code}\n```\n\n\
         ````markdown\nrun:\n\n```sh\nls\n```\n````\n\n\
         see [the **user** guide](https://example.com/g) first\n\n\
         1. run\n\n   ```sh\n   ls\n\n   pwd\n   ```\n\n2. read\n   - nested\n     1. deep\n\n\
         | name | size | at |\n| :--- | ---: | :---: |\n| a | 1 | b |"
    );
    let mut rig = Rig::with_journal(&journal(&[("go", &answer)]));
    to_top(&mut rig);
    let first = text_rows(&mut rig, Role::Answer)[0].1;
    hover_row(&mut rig, first);
    let copy = rig.center_of("Copy answer").expect("the copy control");
    rig.click(copy.x, copy.y);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(answer.as_str())
    );
}

#[test]
fn an_item_after_a_quote_or_a_table_in_a_list_copies_as_an_item() {
    use ev_live::row::model::BlockKind;
    for inner in ["> quoted", "| a |\n    | --- |\n    | 1 |"] {
        let answer = format!("- one\n  - two\n\n    {inner}\n\n    - three");
        let mut rig = Rig::with_journal(&journal(&[("go", &answer)]));
        let first = text_rows(&mut rig, Role::Answer)[0].1;
        hover_row(&mut rig, first);
        let copy = rig.center_of("Copy answer").expect("the copy control");
        rig.click(copy.x, copy.y);
        let copied = rig.script.host().clipboard.clone().expect("copied");
        let blocks = ev_live::row::internals::parse(&copied, Role::Answer).blocks;
        let last = blocks.last().expect("a block");
        assert!(
            matches!(last.kind, BlockKind::ListItem { .. }) && &*last.text == "three",
            "{copied}"
        );
    }
}

#[test]
fn code_copy_uses_the_whole_fence_and_stops_before_the_next_fence() {
    use ev_live::row::model::BlockKind;
    let first = format!("\tlet café = \"\\n\";  \n{}\n\n\tlast line  \n", lines(42));
    let second = "second fence\n\t  ";
    let answer = format!("```text\n{first}\n```\n```text\n{second}\n```");
    let mut rig = Rig::with_journal(&journal(&[("copy this", &answer)]));
    let heads: Vec<_> = rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .filter(|row| {
            matches!(&*row.body, RowBody::Text(t)
                if matches!(t.kind, BlockKind::Code { first_line: 1, .. }))
        })
        .map(|row| row.id.0)
        .collect();
    assert_eq!(heads.len(), 2);
    for (id, expected) in [(heads[0], first.as_str()), (heads[1], second)] {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_to(Anchor::Row { id, offset: 0.0 });
        rig.nudge();
        let copy = rig.center_of("Copy code").expect("code copy control");
        rig.click(copy.x, copy.y);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
        if id == heads[0] {
            use ev_host::{Event, Key, Modifiers, Scroll, ScrollUnit};

            rig.script.host_mut().clipboard = None;
            rig.key(Key::Enter, Modifiers::NONE, 0);
            assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
            let top = |rig: &mut Rig| {
                rig.desk()
                    .feed()
                    .expect("feed")
                    .view()
                    .surface()
                    .row_top(id)
                    .unwrap()
            };
            let before = top(&mut rig);
            rig.send(Event::Scroll(
                Scroll::new((0.0, -80.0), ScrollUnit::Pixels).with_position((copy.x, copy.y)),
            ));
            rig.pump();
            assert!(
                top(&mut rig) < before,
                "the code control passes the wheel through"
            );
        }
    }
}

fn code_buttons(rig: &Rig) -> Vec<ev_draw::geom::Point> {
    use ev_draw::geom::Point;

    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|node| node.role() == ev_ui::Role::Button && node.label() == "Copy code")
        .map(|node| {
            let rect = node.rect();
            Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
        })
        .collect()
}

fn queue_click(rig: &mut Rig, point: ev_draw::geom::Point) {
    use ev_host::{Event, Pointer, PointerKind};

    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(Pointer::new(kind, (point.x, point.y))));
    }
}

#[test]
fn the_last_code_copy_in_an_input_batch_wins() {
    let mut rig = Rig::with_journal(&journal(&[(
        "copy this",
        "```text\nfirst\n```\n```text\nsecond\n```",
    )]));
    let mut buttons = code_buttons(&rig);
    assert_eq!(buttons.len(), 2);
    buttons.sort_by(|a, b| a.y.total_cmp(&b.y));
    queue_click(&mut rig, buttons[1]);
    queue_click(&mut rig, buttons[0]);
    rig.pump();
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("first"));
    assert_eq!(rig.pump(), 0, "the code controls leave the feed at rest");
}

#[test]
fn code_copy_follows_input_order_across_split_feeds() {
    let left = journal(&[("copy this", "```text\nleft\n```")]);
    let right = journal(&[("copy this", "```text\nright\n```")]);
    let (mut rig, _) = Rig::with_children(&left, "", &[("neighbor", &right)]);
    let pane = rig.desk().panes().command();
    let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
    rig.resize(2200.0, 700.0);
    rig.desk().open_session_beside(pane, &neighbor);
    rig.nudge();
    rig.settle("both feeds are in view", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot().status == ev_live::Status::Live
                && feed
                    .view()
                    .layout()
                    .is_some_and(|layout| !layout.needs_frame)
        })
    });
    let mut buttons = code_buttons(&rig);
    assert_eq!(buttons.len(), 2);
    buttons.sort_by(|a, b| a.x.total_cmp(&b.x));
    queue_click(&mut rig, buttons[1]);
    queue_click(&mut rig, buttons[0]);
    rig.pump();
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("left"));
}

#[test]
fn message_and_code_copy_follow_input_order() {
    use ev_host::{Event, Pointer, PointerKind};

    let answer = "An example:\n\n```text\nfirst\n```";
    let mut rig = Rig::with_journal(&journal(&[("copy this", answer)]));
    let user = text_rows(&mut rig, Role::User)[0].1;
    let intro = text_rows(&mut rig, Role::Answer)[0].1;
    for whole_last in [false, true] {
        // Reset the hover to present this message's controls before queuing clicks.
        hover_row(&mut rig, user);
        hover_row(&mut rig, intro);
        let whole = rig.center_of("Copy answer").expect("answer copy control");
        let code = rig.center_of("Copy code").expect("code copy control");
        let (buttons, expected) = if whole_last {
            ([code, whole], answer)
        } else {
            ([whole, code], "first")
        };
        for point in buttons {
            queue_click(&mut rig, point);
        }
        // Later motion over the whole-answer control is not another copy.
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (whole.x, whole.y),
        )));
        rig.pump();
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
    }
}

#[test]
fn composer_and_code_copy_follow_input_order() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};

    for code_first in [false, true] {
        let mut rig = Rig::with_journal(&journal(&[("show a block", "```text\nblock\n```")]));
        rig.desk().focus_composer();
        rig.nudge();
        rig.type_text("draft");
        let block = rig.center_of("Copy code").expect("code copy control");
        let composer = rig
            .center_of("Send a message, or / for commands")
            .expect("composer");
        if code_first {
            queue_click(&mut rig, block);
            queue_click(&mut rig, composer);
        }
        for (character, hardware) in [('a', code::A), ('c', code::C)] {
            rig.send(Event::Key(
                KeyEvent::new(KeyState::Down, Key::char(character))
                    .with_modifiers(Modifiers::META)
                    .with_code(hardware),
            ));
        }
        if !code_first {
            queue_click(&mut rig, block);
        }
        rig.pump();
        let expected = if code_first { "draft" } else { "block" };
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
    }
}

#[test]
fn the_controls_go_when_the_pointer_leaves_the_message() {
    let mut rig = Rig::with_journal(&journal(&[("prompt", "answer")]));
    let user = text_rows(&mut rig, Role::User)[0].1;
    hover_row(&mut rig, user);
    assert!(rig.center_of("Copy message").is_some());
    // over the sidebar: not over the feed, not on the controls
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (20.0, 300.0),
    )));
    rig.pump();
    assert!(rig.center_of("Copy message").is_none());
}

fn select_beta(rig: &mut Rig) {
    let id = text_rows(rig, Role::Answer)[0].1;
    let (start, end) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let row = surface.shown_rows().find(|row| row.id == id).unwrap();
        (common::text_point(&row, 6), common::text_point(&row, 10))
    };
    rig.drag_text(start, end);
}

#[test]
fn a_feed_selection_can_be_copied_after_returning_to_its_tab() {
    let first = journal(&[("prompt", "alpha beta gamma")]);
    let second = journal(&[("other", "not the selection")]);
    let (mut rig, _) = Rig::with_children(&first, "", &[("neighbor", &second)]);
    let owner = rig.desk().active_key().unwrap().clone();
    select_beta(&mut rig);
    assert!(rig.desk().feed().unwrap().view().has_selection());
    rig.script.host_mut().clipboard = None;

    let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
    rig.desk().open_session(&neighbor);
    rig.nudge();
    rig.settle("the other session is shown", |desk| {
        desk.active_key() == Some(&neighbor)
    });
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard, None, "no hidden feed copy");
    rig.type_text("neighbor draft");
    assert_eq!(rig.composer_text(), "neighbor draft");
    rig.cmd('1', ev_host::code::DIGIT_1);
    assert_eq!(rig.desk().active_key(), Some(&owner));
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));

    // Reopening an existing tab through the session action preserves the reader too.
    rig.desk().open_session(&neighbor);
    rig.nudge();
    rig.desk().open_session(&owner);
    rig.nudge();
    rig.script.host_mut().clipboard = None;
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));

    // An existing draft keeps the message box in charge, even when the
    // feed still has a selected range.
    rig.desk().focus_composer();
    rig.nudge();
    rig.type_text("draft");
    let composer = rig.script.handler().focused_node_id();
    assert!(composer.is_some());
    rig.desk().open_session(&neighbor);
    rig.nudge();
    rig.cmd('1', ev_host::code::DIGIT_1);
    assert_eq!(rig.script.handler().focused_node_id(), composer);
    rig.script.host_mut().clipboard = None;
    rig.cmd('a', ev_host::code::A);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("draft"),
        "the box owns copy"
    );
}

#[test]
fn returning_to_a_tab_does_not_redirect_the_next_tab_keyboard() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};

    let first = journal(&[("prompt", "alpha beta gamma")]);
    let second = journal(&[("other", "not the selection")]);
    let (mut rig, _) = Rig::with_children(&first, "", &[("neighbor", &second)]);
    let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
    rig.desk().open_session(&neighbor);
    rig.nudge();
    rig.cmd('1', code::DIGIT_1);
    select_beta(&mut rig);
    for (key, hardware) in [('1', code::DIGIT_1), ('2', code::DIGIT_2)] {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(key))
                .with_code(hardware)
                .with_modifiers(Modifiers::META),
        ));
    }
    rig.pump();
    assert_eq!(rig.desk().active_key(), Some(&neighbor));
    rig.type_text("new draft");
    assert_eq!(rig.composer_text(), "new draft");
}

#[test]
fn returning_via_the_sidebar_keeps_the_feed_selection_copyable() {
    use common::listed::{Listed, summary};
    use ev_desk::app::Setup;
    use std::sync::Arc;
    let owner = ev_live::SessionKey::new("alpha", "a");
    let neighbor = ev_live::SessionKey::new("alpha", "b");
    let text = journal(&[("prompt", "alpha beta gamma")]);
    let mut setup = Setup::new(Arc::new(Listed::new(
        vec![summary("a", None, 2), summary("b", None, 1)],
        &text,
    )));
    setup.open = vec![owner.clone()];
    setup.restored.sidebar_open = true;
    let mut rig = Rig::with_setup(
        setup,
        Arc::new(ev_live::Firehose::new(ev_live::Params {
            sessions: 0,
            ..common::calm()
        })),
    );
    rig.settle("the journal and listing are in view", |desk| {
        desk.sidebar().len() == 2
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == ev_live::Status::Live
                    && feed
                        .view()
                        .layout()
                        .is_some_and(|layout| !layout.needs_frame && layout.placeholders == 0)
            })
    });
    select_beta(&mut rig);
    rig.desk().open_session(&neighbor);
    rig.nudge();
    let row = {
        let id = ev_desk::sidebar::row_id(&owner);
        rig.desk()
            .sidebar()
            .view()
            .surface()
            .shown_rows()
            .find(|row| row.id == id)
            .unwrap()
            .rect
    };
    rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);
    assert_eq!(rig.desk().active_key(), Some(&owner));
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));
    // Close the covering tab and reveal the selected conversation again.
    rig.desk().open_session(&neighbor);
    rig.nudge();
    rig.desk().close_tab(1);
    rig.nudge();
    rig.script.host_mut().clipboard = None;
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));
}

#[test]
fn a_different_split_pane_does_not_copy_the_other_feed() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};
    let text = journal(&[("prompt", "alpha beta gamma")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
    rig.resize(1800.0, 700.0);
    let left = rig.desk().panes().command();
    rig.desk()
        .open_session_beside(left, &ev_live::SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    let right = rig.desk().panes().command();
    assert_ne!(left, right);
    rig.desk().set_settings_open(true);
    rig.nudge();
    rig.desk().run(Action::Pane(PaneAction::Previous));
    rig.nudge();
    select_beta(&mut rig);
    rig.click_label("Search sessions");
    assert_eq!(rig.desk().panes().command(), left);
    for (key, hardware, modifiers) in [
        ('1', code::DIGIT_1, Modifiers::META),
        (']', code::RIGHT_BRACKET, Modifiers::META | Modifiers::ALT),
    ] {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(key))
                .with_code(hardware)
                .with_modifiers(modifiers),
        ));
    }
    rig.pump();
    assert_eq!(rig.desk().panes().command(), right);
    assert!(rig.desk().settings_open());
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard,
        None,
        "the other pane must not copy"
    );
}

#[test]
fn a_feed_without_a_range_returns_to_the_message_box() {
    let text = journal(&[("prompt", "alpha beta gamma")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
    let composer = rig.script.handler().focused_node_id().unwrap();
    rig.desk().focus_feed();
    rig.nudge();
    assert_ne!(rig.script.handler().focused_node_id(), Some(composer));
    assert!(!rig.desk().feed().unwrap().view().has_selection());
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    rig.cmd('1', ev_host::code::DIGIT_1);
    assert_eq!(rig.script.handler().focused_node_id(), Some(composer));
}

#[test]
fn the_empty_composer_copy_and_paste_replay_in_the_same_input_batch() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};
    let text = journal(&[("prompt", "alpha beta gamma")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
    let composer = rig.script.handler().focused_node_id().unwrap();
    select_beta(&mut rig);
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    rig.cmd('1', code::DIGIT_1);
    assert_eq!(rig.script.handler().focused_node_id(), Some(composer));
    rig.script.host_mut().clipboard = None;
    for (key, hardware) in [('c', code::C), ('v', code::V)] {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(key))
                .with_code(hardware)
                .with_modifiers(Modifiers::META),
        ));
    }
    rig.pump();
    assert_eq!(rig.composer_text(), "beta");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));
}

#[test]
fn link_copy_after_retained_copy_and_paste_takes_clipboard_ownership() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};

    let href = "https://example.com/address";
    let answer = format!("alpha beta gamma [link label]({href})");
    let text = journal(&[("prompt", &answer)]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
    let composer = rig.script.handler().focused_node_id().unwrap();
    select_beta(&mut rig);
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    rig.cmd('1', code::DIGIT_1);

    let row_id = text_rows(&mut rig, Role::Answer)[0].1;
    let link = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let row = surface.shown_rows().find(|row| row.id == row_id).unwrap();
        let point = common::text_point(&row, 20);
        assert!(matches!(
            surface
                .hit(point)
                .and_then(|hit| hit.hit)
                .and_then(Hit::decode),
            Some(Hit::Link(_))
        ));
        point
    };
    rig.right_click(link.x, link.y);
    assert!(rig.center_of("Copy Link Address").is_some());
    assert_eq!(rig.script.handler().focused_node_id(), Some(composer));

    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('c'))
            .with_code(code::C)
            .with_modifiers(Modifiers::META),
    ));
    rig.queue_paste(Some("previous clipboard"), None);
    // Replay both shortcuts while the composer still owns focus. A menu
    // pointer-down in that batch would take focus before field replay (ev-ui #107).
    rig.pump();
    assert_eq!(rig.composer_text(), "beta");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));

    let item = rig.center_of("Copy Link Address").unwrap();
    rig.click(item.x, item.y);
    assert_eq!(rig.composer_text(), "beta");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(href));
    assert_eq!(rig.opened(), [] as [String; 0]);
}

#[test]
fn an_empty_composer_copy_matches_a_non_latin_keyboard_layout() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};
    let text = journal(&[("prompt", "alpha beta gamma")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
    select_beta(&mut rig);
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    rig.cmd('1', code::DIGIT_1);
    rig.script.host_mut().clipboard = None;
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('с'))
            .with_code(code::C)
            .with_modifiers(Modifiers::META),
    ));
    rig.pump();
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));
}

#[test]
fn find_opened_after_returning_to_a_selected_feed_keeps_the_keyboard() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};
    let text = journal(&[("prompt", "alpha beta gamma")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
    select_beta(&mut rig);
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    for (key, hardware) in [('1', code::DIGIT_1), ('f', code::F)] {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(key))
                .with_code(hardware)
                .with_modifiers(Modifiers::META),
        ));
    }
    rig.pump();
    rig.type_text("alpha");
    let found = rig
        .desk()
        .feed()
        .unwrap()
        .search()
        .unwrap()
        .field
        .text()
        .to_owned();
    assert_eq!(found, "alpha");
    assert_eq!(rig.composer_text(), "");
}

#[test]
fn dismissing_a_nonempty_slash_draft_does_not_copy_the_feed_in_that_batch() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};
    for copy_first in [false, true] {
        let text = journal(&[("prompt", "alpha beta gamma")]);
        let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
        select_beta(&mut rig);
        rig.desk()
            .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
        rig.nudge();
        rig.cmd('1', code::DIGIT_1);
        rig.type_text("/");
        assert_eq!(rig.composer_text(), "/");
        rig.script.host_mut().clipboard = None;
        let copy = Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('c'))
                .with_code(code::C)
                .with_modifiers(Modifiers::META),
        );
        let escape = Event::Key(KeyEvent::new(KeyState::Down, Key::Escape).with_code(code::ESCAPE));
        for event in if copy_first {
            [copy, escape]
        } else {
            [escape, copy]
        } {
            rig.send(event);
        }
        rig.pump();
        assert_eq!(rig.script.host().clipboard, None);
        assert_eq!(rig.composer_text(), "");
        // A new Copy in the now-empty box is eligible.
        rig.cmd('c', code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));
    }
}

#[test]
fn an_image_paste_in_the_composer_precedes_only_later_feed_copies() {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers, code};
    for copy_first in [false, true] {
        let text = journal(&[("prompt", "alpha beta gamma")]);
        let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &text)]);
        select_beta(&mut rig);
        rig.desk()
            .open_session(&ev_live::SessionKey::new("alpha", "neighbor"));
        rig.nudge();
        rig.cmd('1', code::DIGIT_1);
        let copy = Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('c'))
                .with_code(code::C)
                .with_modifiers(Modifiers::META),
        );
        rig.script.host_mut().clipboard = None;
        if copy_first {
            rig.send(copy);
            rig.queue_paste(None, Some(common::png(8, 8)));
        } else {
            rig.queue_paste(None, Some(common::png(8, 8)));
            rig.send(copy);
        }
        rig.pump();
        if copy_first {
            assert_eq!(rig.script.host().clipboard.as_deref(), Some("beta"));
            assert_eq!(rig.composer_text(), "beta");
            assert!(rig.desk().feed().unwrap().composer.attach.is_empty());
        } else {
            assert_eq!(rig.script.host().clipboard, None);
            assert_eq!(rig.composer_text(), "");
            assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 1);
        }
    }
}
