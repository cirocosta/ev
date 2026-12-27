//! A table's rows share one shape: the alignment and the widest cell of
//! each column, so a painter lays the columns out from the whole table.

#![allow(clippy::cast_possible_truncation, clippy::format_push_string)] // test sizes are tiny

use std::sync::Arc;
use std::time::Duration;

use ev_live::row::internals::parse;
use ev_live::row::{Align, BlockKind, Role, TableShape, numeric_cell};
use ev_live::{Folder, RowBody, SessionSnap, Signal};
use serde_json::{Value, json};

fn shapes(src: &str) -> Vec<Arc<TableShape>> {
    parse(src, Role::Answer)
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::TableRow { shape, .. } => Some(Arc::clone(shape)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_row_shares_the_widest_cells_of_its_columns() {
    let src = "| name | n |\n|:--|--:|\n| a | 1 |\n| widest cell | 12345 |\n";
    let shapes = shapes(src);
    assert_eq!(shapes.len(), 3);
    // the rows above the last share one shape; the last has a copy
    assert!(Arc::ptr_eq(&shapes[0], &shapes[1]));
    assert!(shapes[2].last && !shapes[0].last);
    let shape = &shapes[0];
    assert_eq!(shape.rows, 3);
    assert_eq!(shape.columns.len(), 2);
    assert_eq!(shape.columns[0].align, Align::Left);
    assert_eq!(shape.columns[1].align, Align::Right);
    assert_eq!((shape.columns[0].width, shape.columns[0].chars), (11, 11));
    assert_eq!((shape.columns[1].width, shape.columns[1].chars), (5, 5));
}

#[test]
fn widths_count_display_columns_and_characters_apart() {
    // two wide characters take 4 columns and 2 characters.
    let src = "| h |\n|--|\n| \u{4f60}\u{597d} |\n| e\u{301}e\u{301} |\n";
    let shape = &shapes(src)[0];
    // the accented pair is 4 characters in 2 columns.
    assert_eq!((shape.columns[0].width, shape.columns[0].chars), (4, 4));
}

#[test]
fn two_tables_do_not_share_a_shape() {
    let src = "| a |\n|--|\n| 1 |\n\ntext\n\n| bbbb |\n|--|\n| 2 |\n";
    let shapes = shapes(src);
    assert_eq!(shapes.len(), 4);
    // each table's last row has its own copy
    assert!(!shapes[0].last && shapes[1].last && shapes[3].last);
    assert!(!Arc::ptr_eq(&shapes[2], &shapes[0]) && !shapes[2].last);
    assert_eq!(shapes[0].columns[0].width, 1);
    assert_eq!(shapes[2].columns[0].width, 4);
}

#[test]
fn numbers_read_as_the_old_viewer_reads_them() {
    for yes in [
        "12", "-3.5", "1,024", "$40", "12%", "2.5x", "340 ms", "1.2GB",
    ] {
        assert!(numeric_cell(yes), "{yes}");
    }
    for no in ["v1", "abc", "12 apples", "-", "", "1.2.3a b"] {
        assert!(!numeric_cell(no), "{no}");
    }
}

#[test]
fn a_column_is_numeric_when_its_body_cells_are_numbers_or_blank() {
    let src = "| name | n | m | blank | w |\n|--|--|:--|--|--:|\n\
               | a | 12 | 1 | - | 1 |\n\
               | b |  | 2 | n/a | x |\n\
               | c | $4 | 3 |  | 2 |\n";
    let shape = &shapes(src)[0];
    let flags: Vec<bool> = shape.columns.iter().map(|c| c.numeric).collect();
    // the header is not a body cell; a column of blanks has no number;
    // alignment as written does not decide it.
    assert_eq!(flags, [false, true, true, false, false]);
    let aligns: Vec<Align> = shape.columns.iter().map(|c| c.align).collect();
    assert_eq!(
        aligns,
        [
            Align::None,
            Align::None,
            Align::Left,
            Align::None,
            Align::Right
        ]
    );
    assert_eq!(&*shape.heads[0].text, "name");
    assert_eq!(&*shape.widest[0], "a", "ties keep the first");
    assert_eq!(&*shape.widest[1], "12");
}

#[test]
fn a_cell_that_makes_a_column_not_numeric_changes_the_shape() {
    let numbers = &shapes("| n |\n|--|\n| 1 |\n| 2 |\n")[0];
    let word = &shapes("| n |\n|--|\n| 1 |\n| two |\n")[0];
    assert!(numbers.columns[0].numeric && !word.columns[0].numeric);
    assert_ne!(**numbers, **word);
}

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let mut value = json!({"seq": seq, "time": "2026-10-18T22:21:56+02:00", "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

fn table_rows(snap: &SessionSnap) -> Vec<(u64, u32, Arc<TableShape>)> {
    snap.rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) => match &block.kind {
                BlockKind::TableRow { shape, .. } => Some((row.id.0, row.rev, Arc::clone(shape))),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn table_stream() -> impl FnMut(&str) -> SessionSnap {
    let mut folder = Folder::new("s".into());
    folder.apply(vec![
        event(1, "session", &json!({"id": "s", "cwd": "/w"})),
        event(2, "turn.start", &json!({"id": "t1"})),
        event(
            3,
            "message",
            &json!({"role": "user", "text": "go", "input": ""}),
        ),
    ]);
    let mut offset = 0;
    move |text: &str| {
        folder.apply([event(
            0,
            "text",
            &json!({"turn": "t1", "offset": offset, "delta": text}),
        )]);
        offset += text.len();
        folder.snapshot(Duration::ZERO)
    }
}

#[test]
fn published_rows_reuse_the_ending_until_the_shape_or_count_changes() {
    fn last_text(snap: &SessionSnap) -> &str {
        let row = snap.rows.get(snap.rows.len() - 1).unwrap();
        let RowBody::Text(block) = &*row.body else {
            panic!("a text row");
        };
        &block.text
    }

    let mut stream = table_stream();
    let first = stream("a|b\n--|--\nlongest|1\nsecond|1\nthird|1\nlast|1\nx");
    let initial = &table_rows(&first)[5].2;
    assert!(initial.last);
    let same = stream("y");
    assert_eq!(last_text(&same), "xy");
    assert!(Arc::ptr_eq(initial, &table_rows(&same)[5].2));

    let pipe = stream("\n|");
    assert_eq!(last_text(&pipe), "|");
    assert!(Arc::ptr_eq(initial, &table_rows(&pipe)[5].2));

    let next = stream("b|1");
    let rows = table_rows(&next);
    assert_eq!(last_text(&next), "b1");
    assert!(!rows[5].2.last);
    assert!(rows[6].2.last);
    assert_eq!(rows[6].2.rows, 7);
    assert_eq!(rows[6].2, *initial);

    let wider = stream("234567");
    let changed = &table_rows(&wider)[6].2;
    assert_eq!(last_text(&wider), "b1234567");
    assert!(!Arc::ptr_eq(&rows[6].2, changed));
    assert_eq!(changed.columns[1].width, 7);
    assert_eq!(changed.rows, 7);
    assert_eq!(last_text(&first), "x");
    assert_eq!(initial.rows, 6);
    assert_eq!(initial.columns[1].width, 1);
}

#[test]
fn a_growing_table_bumps_its_rows_only_when_a_column_maximum_changes() {
    let mut stream = table_stream();
    let head = "| name | n |\n|--|--|\n";
    let rows = "| a | 1 |\n| bb | 11 |\n| ccc | 111 |\n| dddd | 1111 |\n| eeeee | 11111 |\n";
    let first = table_rows(&stream(&format!("{head}{rows}")));
    assert_eq!(first.len(), 6);
    // a row that changes no maximum and is no candidate (four wider
    // cells hold the places) leaves the rows above it as they were,
    // except the one that was last.
    let second = table_rows(&stream("| b | 2 |\n"));
    assert_eq!(second.len(), 7);
    // (only the last row of a stream is live: it loses the mark when a row follows.)
    for (old, new) in first[..5].iter().zip(&second) {
        assert_eq!((old.0, old.1), (new.0, new.1), "row kept its revision");
    }
    assert!(first[5].2.last && !second[5].2.last && second[6].2.last);
    assert_eq!(second[6].2.rows, 7);
    // a wider cell changes the shape of every row.
    let third = table_rows(&stream("| much wider | 3 |\n"));
    assert_eq!(third.len(), 8);
    for (old, new) in second[..2].iter().zip(&third) {
        assert_eq!(old.0, new.0, "ids are stable");
        assert!(new.1 > old.1, "revision rises when a maximum changes");
    }
    assert_eq!(third[0].2.columns[0].width, 10);
    assert!(third[..7].iter().all(|r| Arc::ptr_eq(&r.2, &third[0].2)));
}

use ev_live::row::SpanStyle;
use unicode_width::UnicodeWidthChar;

/// The points of `text` when a character of code takes `mono` per
/// display column and any other takes `plain`.
fn points(text: &str, spans: &[ev_live::row::Span], (plain, mono): (f32, f32)) -> f32 {
    text.char_indices()
        .map(|(at, ch)| {
            let code = spans
                .iter()
                .any(|s| s.style.has(SpanStyle::CODE) && s.range.contains(&(at as u32)));
            f32::from(u8::try_from(ch.width().unwrap_or(0)).unwrap())
                * if code { mono } else { plain }
        })
        .sum()
}

fn body_cells(src: &str) -> Vec<Vec<(String, f32, f32)>> {
    // per column: every body cell's columns of prose and of code
    let mut columns: Vec<Vec<(String, f32, f32)>> = Vec::new();
    for block in &parse(src, Role::Answer).blocks {
        let BlockKind::TableRow { cells, header, .. } = &block.kind else {
            continue;
        };
        if *header {
            continue;
        }
        columns.resize(columns.len().max(cells.len()), Vec::new());
        for (at, cell) in cells.iter().enumerate() {
            let text = &block.text[cell.start as usize..cell.end as usize];
            // measured by the test's own rule, not the crate's
            let code: f32 = text
                .char_indices()
                .filter(|(i, _)| {
                    block.spans.iter().any(|s| {
                        s.style.has(SpanStyle::CODE) && s.range.contains(&(cell.start + *i as u32))
                    })
                })
                .map(|(_, c)| f32::from(u8::try_from(c.width().unwrap_or(0)).unwrap()))
                .sum();
            let all: f32 = text
                .chars()
                .map(|c| f32::from(u8::try_from(c.width().unwrap_or(0)).unwrap()))
                .sum();
            columns[at].push((text.to_owned(), all - code, code));
        }
    }
    columns
}

#[test]
fn a_shorter_cell_of_code_is_a_candidate_though_it_is_not_the_widest_by_columns() {
    // "local, production dump" has 22 columns; the code cell 15: in a
    // face where code takes 1.4 times a column, 15 columns are wider.
    let src = "| a |\n|--|\n| local, production dump |\n| `make dump-prod` |\n| x |\n";
    let shape = &shapes(src)[0];
    assert_eq!(&*shape.widest[0], "local, production dump");
    let found: Vec<&str> = shape.candidates[0].iter().map(|c| &*c.text).collect();
    assert_eq!(found, ["local, production dump", "make dump-prod", "x"]);
    let code = &shape.candidates[0][1];
    assert_eq!(code.spans.len(), 1);
    assert_eq!(code.spans[0].range, 0..14);
    assert!(code.spans[0].style.has(SpanStyle::CODE));
}

#[test]
fn a_column_keeps_four_by_columns_and_the_frontier_of_prose_and_code() {
    let mut src = String::from("| a |\n|--|\n");
    // eight prose cells of 10..17 columns, then a code cell of 9
    for n in 10..18 {
        src.push_str(&format!("| {} |\n", "w".repeat(n)));
    }
    src.push_str("| `cccccccc9` |\n");
    let shape = &shapes(&src)[0];
    let texts: Vec<&str> = shape.candidates[0].iter().map(|c| &*c.text).collect();
    // the four widest, and the code cell no prose cell dominates
    assert_eq!(texts.len(), 5, "{texts:?}");
    assert_eq!(texts[0].len(), 17);
    assert!(texts.contains(&"cccccccc9"));
    assert!(!texts.iter().any(|t| t.len() == 12));
}

#[test]
fn the_same_text_in_code_is_another_candidate() {
    let src = "| a |\n|--|\n| same words |\n| `same words` |\n";
    let shape = &shapes(src)[0];
    assert_eq!(shape.candidates[0].len(), 2);
}

#[test]
fn candidates_hold_the_widest_cell_in_points_for_any_ratio_of_faces() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut worst = 1.0_f32;
    for case in 0..300 {
        let rows = 2 + next(30);
        let mut src = String::from("| h | g |\n|--|--|\n");
        for _ in 0..rows {
            let mut cell = || {
                let mut text = String::new();
                for _ in 0..=next(3) {
                    let word = "ab".repeat(1 + next(6) as usize);
                    if next(3) == 0 {
                        text.push_str(&format!("`{word}` "));
                    } else {
                        text.push_str(&format!("{word} "));
                    }
                }
                text.trim().to_owned()
            };
            let (a, b) = (cell(), cell());
            src.push_str(&format!("| {a} | {b} |\n"));
        }
        let shape = &shapes(&src)[0];
        let all = body_cells(&src);
        for ratio in [0.7_f32, 0.85, 1.0, 1.2, 1.4, 1.7] {
            let face = (1.0, ratio);
            for (column, cells) in all.iter().enumerate() {
                let want = cells
                    .iter()
                    .map(|(_, plain, code)| plain + code * ratio)
                    .fold(0.0, f32::max);
                let got = shape.candidates[column]
                    .iter()
                    .map(|c| points(&c.text, &c.spans, face))
                    .fold(0.0, f32::max);
                worst = worst.min(got / want);
                assert!(
                    got >= want * 0.97,
                    "case {case} column {column} ratio {ratio}: {got} against {want}\n{src}"
                );
            }
        }
    }
}

#[test]
fn only_the_last_row_of_a_table_is_marked_last() {
    let src = "| a |\n|--|\n| 1 |\n| 2 |\n| 3 |\n";
    let shapes = shapes(src);
    assert_eq!(shapes.len(), 4);
    let last: Vec<bool> = shapes.iter().map(|s| s.last).collect();
    assert_eq!(last, [false, false, false, true]);
    // the rows above still share one shape, the last one's is a copy
    assert!(Arc::ptr_eq(&shapes[0], &shapes[1]) && Arc::ptr_eq(&shapes[1], &shapes[2]));
    assert_eq!(shapes[2].columns, shapes[3].columns);
    // a table of a header alone ends at the header
    assert!(self::shapes("| a |\n|--|\n")[0].last);
}

#[test]
fn a_header_keeps_its_spans_beside_its_text() {
    let shape = &shapes("| `iiiiiiiiiiii` | **b** | plain |\n|--|--|--|\n| x | y | z |\n")[0];
    let code = &shape.heads[0];
    assert_eq!(&*code.text, "iiiiiiiiiiii");
    assert_eq!(code.spans.len(), 1);
    assert_eq!(code.spans[0].range, 0..12);
    assert!(code.spans[0].style.has(SpanStyle::CODE));
    let bold = &shape.heads[1];
    assert_eq!(bold.spans[0].range, 0..1);
    assert!(bold.spans[0].style.has(SpanStyle::BOLD));
    assert!(shape.heads[2].spans.is_empty());
}
