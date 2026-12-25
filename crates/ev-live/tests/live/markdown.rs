//! Markdown to block rows: blocks, spans, levels, splitting, and the
//! plain text of user messages.

#![allow(
    clippy::format_collect,
    clippy::format_push_string,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::needless_pass_by_value,
    clippy::assert_is_empty,
    clippy::similar_names
)] // test helpers build text by formatting, and a table of cases is long

use ev_live::row::internals::{MAX_LINES, parse, parse_with_parser, plain};
use ev_live::row::{Align, BlockKind, Role, SpanStyle, TextBlock};

/// One block as `kind|text`, with its spans as `[style:range]` marks.
fn show(block: &TextBlock) -> String {
    let kind = match &block.kind {
        BlockKind::Paragraph => "p".to_owned(),
        BlockKind::Heading(n) => format!("h{n}"),
        BlockKind::Code { lang, first_line } => format!("code({lang}):{first_line}"),
        BlockKind::ListItem {
            ordered,
            task,
            level,
        } => {
            let mark = match (ordered, task) {
                (Some(n), _) => format!("{n}."),
                (None, Some(true)) => "[x]".to_owned(),
                (None, Some(false)) => "[ ]".to_owned(),
                (None, None) => "-".to_owned(),
            };
            format!("li{level}{mark}")
        }
        BlockKind::Quote { level } => format!("q{level}"),
        BlockKind::TableRow {
            header,
            cells,
            aligns,
            ..
        } => {
            let aligns: String = aligns
                .iter()
                .map(|a| match a {
                    Align::None => '-',
                    Align::Left => 'l',
                    Align::Center => 'c',
                    Align::Right => 'r',
                })
                .collect();
            let ranges: Vec<String> = cells
                .iter()
                .map(|r| format!("{}..{}", r.start, r.end))
                .collect();
            format!(
                "{}({aligns};{})",
                if *header { "th" } else { "tr" },
                ranges.join(",")
            )
        }
        BlockKind::Rule => "hr".to_owned(),
        BlockKind::Image { url } => format!("img({url})"),
        BlockKind::Diagram { lang } => format!("diagram({lang})"),
    };
    let mut out = format!("{kind}|{}", block.text.replace('\n', "\\n"));
    for span in block.spans.iter() {
        let mut style = String::new();
        for (bit, c) in [
            (SpanStyle::BOLD, 'b'),
            (SpanStyle::ITALIC, 'i'),
            (SpanStyle::CODE, 'c'),
            (SpanStyle::STRIKE, 's'),
            (SpanStyle::LINK, 'l'),
        ] {
            if span.style.has(bit) {
                style.push(c);
            }
        }
        out.push_str(&format!(
            " [{style}:{}..{}",
            span.range.start, span.range.end
        ));
        if let Some(link) = &span.link {
            out.push_str(&format!(" {link}"));
        }
        out.push(']');
    }
    if block.indent > 0 {
        out.push_str(&format!(" in{}", block.indent));
    }
    out
}

fn blocks(src: &str) -> Vec<String> {
    parse(src, Role::Answer).blocks.iter().map(show).collect()
}

#[test]
fn blocks_and_spans_of_a_table_of_inputs() {
    let cases: &[(&str, &[&str])] = &[
        ("", &[]),
        ("# Title", &["h1|Title"]),
        ("### Three\n\n###### Six", &["h3|Three", "h6|Six"]),
        (
            "Hello **bold** and *it* and `code` and ~~gone~~ and [link](http://x/y).",
            &[
                "p|Hello bold and it and code and gone and link. [b:6..10] [i:15..17] [c:22..26] [s:31..35] [l:40..44 http://x/y]",
            ],
        ),
        (
            "***both*** and **bold *and italic* more**",
            &["p|both and bold and italic more [bi:0..4] [b:9..14] [bi:14..24] [b:24..29]"],
        ),
        ("one\ntwo", &["p|one two"]),
        ("one  \ntwo", &["p|one\\ntwo"]),
        ("one\\\ntwo", &["p|one\\ntwo"]),
        ("one\r\ntwo\r\n\r\nthree", &["p|one two", "p|three"]),
        ("a\n\n---\n\nb", &["p|a", "hr|", "p|b"]),
        (
            "- a\n  - b\n    - c\n- d",
            &["li0-|a", "li1-|b", "li2-|c", "li0-|d"],
        ),
        (
            "1. one\n2. two\n3. three",
            &["li01.|one", "li02.|two", "li03.|three"],
        ),
        ("5. five\n6. six", &["li05.|five", "li06.|six"]),
        ("- [x] done\n- [ ] todo", &["li0[x]|done", "li0[ ]|todo"]),
        (
            "- first\n\n  second paragraph\n- next",
            &["li0-|first", "p|second paragraph in1", "li0-|next"],
        ),
        ("> a\n> > b", &["q1|a", "q2|b"]),
        ("```rust\nfn main() {}\n```", &["code(rust):1|fn main() {}"]),
        ("```\nplain\n```", &["code():1|plain"]),
        ("    indented\n    code", &["code():1|indented\\ncode"]),
        (
            "```mermaid\ngraph TD; A-->B\n```",
            &["diagram(mermaid)|graph TD; A-->B"],
        ),
        // a fence still open, as while streaming.
        ("```rust\nlet x = 1;", &["code(rust):1|let x = 1;"]),
        ("```rust\n", &["code(rust):1|"]),
        (
            "```rust\r\nlet x = 1;\r\nlet y = 2;\r\n```",
            &["code(rust):1|let x = 1;\\nlet y = 2;"],
        ),
        (
            "text ![alt](http://i/x.png) more",
            &["p|text ", "img(http://i/x.png)|alt", "p| more"],
        ),
        ("<div>hi</div>", &["p|<div>hi</div>"]),
        ("a <b>x</b> c", &["p|a <b>x</b> c"]),
        (
            "| a | b |\n|:--|--:|\n| 1 | 2 |",
            &["th(lr;0..1,1..2)|ab", "tr(lr;0..1,1..2)|12"],
        ),
        (
            "| a | b | c |\n|---|:-:|---|\n| **x** | y | z |",
            &[
                "th(-c-;0..1,1..2,2..3)|abc",
                "tr(-c-;0..1,1..2,2..3)|xyz [b:0..1]",
            ],
        ),
    ];
    for (src, expected) in cases {
        assert_eq!(blocks(src), *expected, "{src:?}");
    }
}

#[test]
fn a_long_code_block_is_rows_of_at_most_40_lines() {
    let code: String = (1..=100).map(|n| format!("line {n}\n")).collect();
    let parsed = parse(&format!("```rust\n{code}```"), Role::Answer);
    let got: Vec<(u32, usize)> = parsed
        .blocks
        .iter()
        .map(|b| match &b.kind {
            BlockKind::Code { first_line, .. } => (*first_line, b.text.lines().count()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(got, [(1, 40), (41, 40), (81, 20)]);
    assert!(parsed.blocks[1].text.starts_with("line 41"));
    // 40 lines is one row.
    let forty: String = (1..=40).map(|n| format!("l{n}\n")).collect();
    assert_eq!(
        parse(&format!("```\n{forty}```"), Role::Answer)
            .blocks
            .len(),
        1
    );
    let forty_one: String = (1..=41).map(|n| format!("l{n}\n")).collect();
    assert_eq!(
        parse(&format!("```\n{forty_one}```"), Role::Answer)
            .blocks
            .len(),
        2
    );
}

#[test]
fn a_long_paragraph_is_split_at_line_boundaries() {
    // hard breaks keep each line.
    let text: String = (1..=45).map(|n| format!("row {n}  \n")).collect::<String>() + "end";
    let parsed = parse(&text, Role::Answer);
    let lines: Vec<usize> = parsed
        .blocks
        .iter()
        .map(|b| b.text.lines().count())
        .collect();
    assert_eq!(lines, [40, 6]);
    for block in &parsed.blocks {
        assert!(block.text.lines().count() <= MAX_LINES);
    }
}

#[test]
fn top_level_blocks_know_where_they_start() {
    let src = "# a\n\npara one\n\n- x\n- y\n\n```\ncode\n```\n";
    let parsed = parse(src, Role::Answer);
    let starts: Vec<usize> = parsed.tops.iter().map(|t| t.start).collect();
    let firsts: Vec<usize> = parsed.tops.iter().map(|t| t.first).collect();
    assert_eq!(starts, [0, 5, 15, 24]);
    assert_eq!(firsts, [0, 1, 2, 4]);
}

#[test]
fn a_user_message_is_paragraphs_with_their_newlines() {
    let rows: Vec<String> = plain("one\ntwo\n\n\nthree  \nfour\r\nfive\r\n\r\nsix", Role::User)
        .blocks
        .iter()
        .map(|b| b.text.replace('\n', "\\n"))
        .collect();
    assert_eq!(rows, ["one\\ntwo", "three  \\nfour\\nfive", "six"]);
    assert!(plain("", Role::User).blocks.is_empty());
    assert!(plain("\n \n", Role::User).blocks.is_empty());
    // markdown marks stay literal in a user message.
    let rows = plain("- not a list\n**not bold**", Role::User);
    assert_eq!(rows.blocks.len(), 1);
    assert_eq!(&*rows.blocks[0].text, "- not a list\n**not bold**");
    assert!(rows.blocks[0].spans.is_empty());
    // a long message is rows of at most 40 lines.
    let long: String = (1..=90).map(|n| format!("l{n}\n")).collect();
    let lines: Vec<usize> = plain(&long, Role::User)
        .blocks
        .iter()
        .map(|b| b.text.lines().count())
        .collect();
    assert_eq!(lines, [40, 40, 10]);
}

#[test]
fn plain_paragraphs_keep_blank_line_counts_without_adding_render_rows() {
    let long = (0..41).map(|_| "line").collect::<Vec<_>>().join("\r\n");
    let src = format!("\r\n\r\nfirst\r\n \r\n\t\r\n{long}\r\n\r\nlast\r\n\r\n");
    let parsed = plain(&src, Role::User);
    assert_eq!(parsed.blocks.len(), 4);
    assert_eq!(
        parsed
            .blocks
            .iter()
            .map(|block| block.blank_lines_before)
            .collect::<Vec<_>>(),
        [0, 2, 0, 1]
    );
    assert_eq!(parsed.blocks[1].text.lines().count(), 40);
    assert_eq!(&*parsed.blocks[2].text, "line");
    assert_eq!(&*parsed.blocks[3].text, "last");
}

#[test]
fn a_block_prefix_never_changes_once_the_next_block_began() {
    // the stream relies on this: parsing from the last top-level block's
    // line gives the same rows as parsing the whole text.
    let texts = [
        "# h\n\npara\n\n- a\n- b\n  - c\n\n> q\n\n```rust\ncode\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nend",
        "1. one\n\n   more\n2. two\n\ntail",
        "a\nb\n\n    indented\n\nc",
    ];
    for text in texts {
        let whole = parse(text, Role::Answer);
        let last = whole.tops.last().expect("a top");
        let from = text[..last.start].rfind('\n').map_or(0, |at| at + 1);
        let tail = parse(&text[from..], Role::Answer);
        let kept = &whole.blocks[..last.first];
        let mut joined: Vec<String> = kept.iter().map(show).collect();
        joined.extend(tail.blocks.iter().map(show));
        let all: Vec<String> = whole.blocks.iter().map(show).collect();
        assert_eq!(joined, all, "{text:?}");
    }
}

#[test]
fn a_line_of_prose_reads_as_the_parser_reads_it() {
    // the parser is skipped for a line that starts with a letter and holds
    // no mark; every such line, and near misses, must come out the same.
    let mut state = 12345u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let alphabet: Vec<char> = "abcXYZ019 .,;:'\"?!()/%$@-+=*_`#>|<&\\[]~é→ "
        .chars()
        .collect();
    for _ in 0..4000 {
        let len = 1 + (next() % 24) as usize;
        let text: String = (0..len)
            .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
            .collect();
        let (a, b) = (
            parse(&text, Role::Answer),
            parse_with_parser(&text, Role::Answer),
        );
        let (a, b): (Vec<String>, Vec<String>) = (
            a.blocks.iter().map(show).collect(),
            b.blocks.iter().map(show).collect(),
        );
        assert_eq!(a, b, "{text:?}");
    }
}

#[test]
fn a_blank_line_after_an_items_link_definition_is_read() {
    // pulldown-cmark 0.13.4 panics on these.
    for src in [
        "- [ref]: /u\n\t\t",
        "1. [ref]: /u\n      ",
        "> * [ref]: /u\n\t",
    ] {
        let rows: Vec<String> = parse(src, Role::Answer).blocks.iter().map(show).collect();
        assert_eq!(rows.len(), 1, "{src:?}: {rows:?}");
        let rows: Vec<String> = parse(&format!("{src}\n\nAfter."), Role::Answer)
            .blocks
            .iter()
            .map(show)
            .collect();
        assert_eq!(rows.last().map(String::as_str), Some("p|After."), "{src:?}");
    }
}
