//! A table's rows share one shape: the alignment and the widest cell of
//! each column, so a painter lays the columns out from the whole table.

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
    assert!(shapes.iter().all(|s| Arc::ptr_eq(s, &shapes[0])));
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
    assert!(Arc::ptr_eq(&shapes[0], &shapes[1]));
    assert!(Arc::ptr_eq(&shapes[2], &shapes[3]));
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
    assert_eq!(&*shape.heads[0], "name");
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

#[test]
fn a_growing_table_bumps_its_rows_only_when_a_column_maximum_changes() {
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
    let mut stream = |folder: &mut Folder, text: &str| {
        folder.apply([event(
            0,
            "text",
            &json!({"turn": "t1", "offset": offset, "delta": text}),
        )]);
        offset += text.len();
        folder.snapshot(Duration::ZERO)
    };
    let first = table_rows(&stream(&mut folder, "| name | n |\n|--|--|\n| a | 1 |\n"));
    assert_eq!(first.len(), 2);
    // a row that changes no maximum leaves the rows above it as they were.
    let second = table_rows(&stream(&mut folder, "| b | 2 |\n"));
    assert_eq!(second.len(), 3);
    // (only the last row of a stream is live: it loses the mark when a row follows.)
    for (old, new) in first[..1].iter().zip(&second) {
        assert_eq!((old.0, old.1), (new.0, new.1), "row kept its revision");
    }
    assert_eq!(second[2].2.rows, 3);
    // a wider cell changes the shape of every row.
    let third = table_rows(&stream(&mut folder, "| much wider | 3 |\n"));
    assert_eq!(third.len(), 4);
    for (old, new) in second[..2].iter().zip(&third) {
        assert_eq!(old.0, new.0, "ids are stable");
        assert!(new.1 > old.1, "revision rises when a maximum changes");
    }
    assert_eq!(third[0].2.columns[0].width, 10);
    assert!(third.iter().all(|r| Arc::ptr_eq(&r.2, &third[0].2)));
}
