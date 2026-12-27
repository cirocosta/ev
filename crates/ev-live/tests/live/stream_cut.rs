//! A long streamed block does not cost more per delta as it grows: the
//! live rows of one long paragraph or one open code fence are cut into
//! final rows, which a later delta neither rebuilds nor copies. The
//! tests check it by structure (the rows before the last are the same
//! allocations from one snapshot to the next); the perf cases
//! `live.stream.*` measure the bytes.

use std::fmt::Write as _;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use ev_live::row::internals::{MAX_LINES, parse};
use ev_live::row::{BlockKind, Role, TextBlock};
use ev_live::{Folder, Row, RowBody, SessionSnap, Signal};
use serde_json::{Value, json};

const DELTA: usize = 48;
/// The most bytes a live paragraph row holds: the cut, and the sentence
/// it waits for.
const ROW_MAX: usize = 2048 + 400;

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let mut value = json!({"seq": seq, "time": "2026-10-18T22:21:56+02:00", "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

fn open_turn() -> Folder {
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
    folder
}

fn delta(text: &str, offset: usize) -> Signal {
    let end = (offset + DELTA).min(text.len());
    event(
        0,
        "text",
        &json!({"turn": "t1", "offset": offset, "delta": &text[offset..end]}),
    )
}

fn answer_rows(snap: &SessionSnap) -> Vec<&TextBlock> {
    snap.rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) if block.role == Role::Answer => Some(block),
            _ => None,
        })
        .collect()
}

/// Streams `text`, checking after each delta that the rows before the
/// last are the allocations of the snapshot before; returns the last
/// snapshot and how many times a row was added before the last.
fn stream(text: &str, mut check: impl FnMut(&SessionSnap)) -> Arc<SessionSnap> {
    let mut folder = open_turn();
    let mut prev = Arc::new(folder.snapshot(Duration::ZERO));
    for offset in (0..text.len()).step_by(DELTA) {
        folder.apply([delta(text, offset)]);
        let snap = Arc::new(folder.snapshot(Duration::ZERO));
        let before = prev.rows.len();
        for at in 0..before.saturating_sub(1) {
            let (a, b) = (prev.rows.get(at).unwrap(), snap.rows.get(at).unwrap());
            assert!(
                Arc::ptr_eq(&a.body, &b.body) && a.rev == b.rev,
                "row {at} of {before} was built again at offset {offset}"
            );
        }
        check(&snap);
        prev = snap;
    }
    prev
}

/// Prose of single-line sentences: no line break and no block boundary.
fn paragraph(size: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    while out.len() < size {
        let _ = write!(out, "Sentence {n} of the one long paragraph streams in. ");
        n += 1;
    }
    out.truncate(out.trim_end().len());
    out
}

#[test]
fn a_long_paragraph_streams_in_bounded_final_rows() {
    let text = paragraph(96 << 10);
    let last = stream(&text, |snap| {
        for block in answer_rows(snap) {
            assert!(
                block.text.len() <= ROW_MAX,
                "a row of {} bytes",
                block.text.len()
            );
        }
    });
    let rows = answer_rows(&last);
    assert!(rows.len() > 30, "{} rows", rows.len());
    assert!(rows.iter().all(|b| b.kind == BlockKind::Paragraph));
    let joined: Vec<&str> = rows.iter().map(|b| &*b.text).collect();
    assert_eq!(joined.join(" "), text, "nothing lost or repeated at a cut");
    // only the last row is live.
    assert!(rows.last().unwrap().live);
    assert!(rows[..rows.len() - 1].iter().all(|b| !b.live));
}

fn code(lines: usize) -> String {
    let mut out = String::from("```rust\n");
    for n in 1..=lines {
        let _ = writeln!(out, "    let value_{n} = compute({n}); // line {n}");
    }
    out
}

#[test]
fn an_open_code_fence_streams_in_rows_of_the_rules_own_size() {
    let text = code(1000);
    let last = stream(&text, |snap| {
        for block in answer_rows(snap) {
            assert!(block.text.lines().count() <= MAX_LINES);
        }
    });
    // the rows are the ones the parser gives the whole fence: the same
    // text, kind and line numbers.
    let whole = parse(&text, Role::Answer);
    let streamed = answer_rows(&last);
    assert_eq!(streamed.len(), whole.blocks.len());
    for (at, (got, want)) in streamed.iter().zip(&whole.blocks).enumerate() {
        assert_eq!(got.kind, want.kind, "row {at}");
        assert_eq!(got.text, want.text, "row {at}");
    }
}

#[test]
fn a_fence_that_closes_after_a_cut_ends_cleanly_and_the_recorded_message_replaces_the_rows() {
    let text = format!("{}```\n\nAfter the code.", code(130));
    let mut folder = open_turn();
    for offset in (0..text.len()).step_by(DELTA) {
        folder.apply([delta(&text, offset)]);
        drop(folder.snapshot(Duration::ZERO));
    }
    let streamed = folder.snapshot(Duration::ZERO);
    let kinds: Vec<String> = answer_rows(&streamed)
        .iter()
        .map(|b| match &b.kind {
            BlockKind::Code { first_line, .. } => format!("code:{first_line}"),
            BlockKind::Paragraph => "p".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(kinds, ["code:1", "code:41", "code:81", "code:121", "p"]);
    // the message arrives: the rows are those of a direct parse.
    folder.apply([event(
        4,
        "message",
        &json!({"role": "assistant", "text": text}),
    )]);
    let recorded = folder.snapshot(Duration::ZERO);
    let whole = parse(&text, Role::Answer);
    let got = answer_rows(&recorded);
    assert_eq!(got.len(), whole.blocks.len());
    for (got, want) in got.iter().zip(&whole.blocks) {
        assert_eq!((&got.kind, &got.text), (&want.kind, &want.text));
        assert!(!got.live);
    }
}

#[test]
fn text_that_is_not_one_long_paragraph_or_fence_is_not_cut() {
    // a list item stays one row however long: the cut is for paragraphs
    // and fences, and says so.
    let text = format!("- {}", paragraph(8 << 10));
    let last = stream(&text, |_| {});
    let rows = answer_rows(&last);
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].kind, BlockKind::ListItem { .. }));
}

fn answer_feed_rows(snap: &SessionSnap) -> impl Iterator<Item = &Row> {
    snap.rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Text(block) if block.role == Role::Answer))
}

fn check_markdown_prefixes(text: &str, prefixes: impl IntoIterator<Item = usize>) {
    let mut folder = open_turn();
    let mut previous = folder.snapshot(Duration::ZERO);
    let mut from = 0;
    for end in prefixes {
        let next = &text[from..end];
        folder.apply([event(
            0,
            "text",
            &json!({"turn":"t1","offset":from,"delta":next}),
        )]);
        let current = folder.snapshot(Duration::ZERO);
        let prefix = &text[..end];
        let mut expected = parse(prefix, Role::Answer).blocks;
        for (index, block) in expected.iter_mut().enumerate() {
            block.message_offset = index;
        }
        if let Some(head) = expected.first_mut() {
            head.opens = true;
        }
        if let Some(last) = expected.last_mut() {
            last.live = true;
        }
        assert_eq!(
            answer_rows(&current),
            expected.iter().collect::<Vec<_>>(),
            "{prefix:?}"
        );
        for (old, new) in answer_feed_rows(&previous).zip(answer_feed_rows(&current)) {
            if old.body == new.body {
                assert!(old.same(new), "equal rows changed allocation at {prefix:?}");
            }
        }
        from = end;
        previous = current;
    }

    let ids = answer_feed_rows(&previous)
        .map(|row| row.id)
        .collect::<Vec<_>>();
    folder.apply([event(
        4,
        "message",
        &json!({"role":"assistant","text":text}),
    )]);
    let recorded = folder.snapshot(Duration::ZERO);
    assert!(answer_feed_rows(&recorded).map(|row| row.id).eq(ids));
    // only the first row says where in the journal its message is.
    let mut expected = parse(text, Role::Answer).blocks;
    for (index, block) in expected.iter_mut().enumerate() {
        block.message_offset = index;
    }
    expected[0].opens = true;
    expected[0].journal_seq = NonZeroU64::new(4);
    assert_eq!(answer_rows(&recorded), expected.iter().collect::<Vec<_>>());
}

#[test]
fn list_streams_each_prefix_with_the_full_parsers_rows() {
    for text in [
        "- alpha\n- bravo café\n- charlie\n- de",
        "- **Status**: ready\n- `cargo test` passed\n- a *short* answer",
        "- **2 files**\n- **`src/lib.rs`**: code\n- `--flag` option",
        "Intro.\n\n- **café**\n- a `code_span`\n- * nested\n  - another",
        "- **done**\n- **open\n- `unclosed\n- still a sibling",
        "- _one_\n- __two__\n- _open\n  continuation_\n  - nested",
        "- __one__\n- _two_\n- ___\n- _ _ _\n- three",
        "- **one**\n- **two**\n- [link](https://example.org)",
        "- **one**\n- **two**\n- [x] done\n- **three**",
        "- **one**\n- **two**\n- * nested\n  - `child`",
        "- a `code` span\n- **title**\n- ***\n- ---\n",
        "- **one**\n- **two**\n- ```rust\n  let x = 1;\n  ```",
        "Preamble.\n\n- alpha\n- bravo café\n- charlie\n- de",
        "- alpha\n- bravo\n- charlie\n  - nested\n    continuation\n- delta",
        "- **one**\n  - café\n  - `two`\n- three\n  - **four**\n- five",
        "- one\n  - child\n- two\n  - child\n    - deeper\n- three",
        "- one\n  - child\n- two\n  - [ ] task\n- three",
        "- one\n  - child\n- two\n  - child\n\n- three\n  - child",
        "- one\n  - child\n- two\n  ---\n- three",
        "- one\n  - child\n- two\n  -\n- three",
        "- one\n  - child\n- two\n  - child\n-x",
        "- one\n  - child\n- two\n\t- tab",
        "- one\n  - child\n- two\n  - child\n   - other\n- three",
        "Intro.\n\n- one\n  - child\n- two\n  - * nested\n\n# Done",
        "- alpha\n- bravo\n- charlie\n\n- delta\n\n   separate",
        "- alpha\n- bravo\n- charlie\nplain continuation\n- delta",
        "- alpha\n- bravo\n- charlie\n+ mixed\n- final",
        "- alpha\n- bravo\n- charlie\n- \n\n- final",
        "- alpha\n- bravo\n- charlie\n- [x] task",
        "- alpha\n- bravo\n- charlie\r\n- final",
        "- alpha\n- bravo\n---\n\nFinal paragraph.",
        "7. alpha\n8. bravo\n9. charlie\n   - nested\n10. delta",
        "- alpha\n- bravo\n- charlie [label][ref]",
    ] {
        let prefixes = text
            .char_indices()
            .map(|(at, _)| at)
            .skip(1)
            .chain([text.len()]);
        check_markdown_prefixes(text, prefixes);
    }
}

#[test]
fn flat_list_falls_back_across_a_top_level_boundary_in_one_delta() {
    for chunks in [
        [
            "- alpha\n- bravo\n",
            "- charlie\nlazy continuation\n\nNew paragraph.\n\n- delta\n- echo\n",
            "- foxtrot",
        ],
        ["- **one**\n- **two**\n", "- *", " nested\n- `three`"],
        [
            "- one\n  - child\n",
            "- two\n- three\n  - a\n  - b\n- four\n  -",
            " child\n- five",
        ],
        [
            "- **one**\n- **two**\n",
            "- [link][id]",
            "\n\n[id]: https://example.org",
        ],
    ] {
        let text = chunks.concat();
        let mut end = 0;
        check_markdown_prefixes(
            &text,
            chunks.map(|chunk| {
                end += chunk.len();
                end
            }),
        );
    }
}

#[test]
fn quoted_paragraphs_match_the_full_parser_at_every_prefix() {
    for text in [
        "> One paragraph.\n>\n> Another paragraph.\n>\n> The last one.\n",
        "Before the quote.\n\n> One paragraph.\n> \n> Another paragraph.\n\nAfter the quote.",
        "> One paragraph.\n>\n> Another paragraph.\nLazy continuation\n\nOutside.",
        "> One paragraph.\n>\n> Another paragraph.\n> Marked continuation\n",
        "> One paragraph.\n>\n> Another paragraph.\n>\n> > Nested quote.\n",
        "> One paragraph.\n>\n> Another paragraph.\n> ---\n",
        "> One paragraph.\n>\n> Another paragraph with **marks**.\n",
        "> One paragraph.\r\n>\r\n> Another paragraph.\r\n",
        "> One paragraph.\n>\n> Another paragraph.\n>\n> ",
    ] {
        check_markdown_prefixes(text, 1..=text.len());
    }
}

#[test]
fn partial_table_rows_and_shape_changes_match_the_full_parser() {
    let table = "| label | value |\n|---|---:|\n| alpha | 12 |\n| alpha | 12 |\n";
    for tail in [
        "| alpha | 12 |\n",
        "| much wider | 12 |\n",
        "| alpha | no |\n",
        "| escaped\\|pipe | 12 |",
        "| alpha |",
        "alpha | 12\n",
        "---x | 12 |\n",
        "\u{a0}\n| much wider | 12 |\n",
        "\nOutside the table.\n",
    ] {
        let text = format!("{table}{tail}");
        check_markdown_prefixes(
            &text,
            tail.char_indices()
                .map(|(at, _)| table.len() + at)
                .chain([text.len()]),
        );
    }
}
