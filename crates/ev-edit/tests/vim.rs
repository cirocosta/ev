//! The Vim grammar and the native keys of the document, typed as keys.
#![allow(clippy::assert_is_empty)]

use ev_edit::doc::{Cx, DocEvent, Document, Mode, VisualKind};
use ev_host::{Key, KeyEvent, KeyState, Modifiers, TextEvent, Time};

fn doc(text: &str) -> Document {
    Document::new(text)
}

/// Types `keys` into a document holding `text`; returns the text.
fn run(text: &str, keys: &str) -> String {
    let mut d = doc(text);
    d.vim_keys(keys);
    d.text()
}

fn key(k: Key, m: Modifiers) -> KeyEvent {
    KeyEvent::new(KeyState::Down, k).with_modifiers(m)
}

fn press(d: &mut Document, k: Key, m: Modifiers) -> bool {
    d.key(&key(k, m), &Cx::default())
}

fn at(ms: u64) -> Time {
    Time::from_nanos(ms * 1_000_000)
}

#[test]
fn it_opens_in_normal_mode_and_i_types_and_escape_returns() {
    let mut d = doc("hello");
    assert_eq!(d.mode(), Mode::Normal);
    d.vim_keys("i");
    assert_eq!(d.mode(), Mode::Insert);
    d.vim_keys("ab<esc>");
    assert_eq!(d.mode(), Mode::Normal);
    assert_eq!(d.text(), "abhello");
    // Esc steps the cursor back onto the last typed character
    assert_eq!(d.cursor(), 1);
}

#[test]
fn insert_commands_enter_at_the_usual_places() {
    assert_eq!(run("\u{feff}abc", "Ix<esc>"), "\u{feff}xabc");
    assert_eq!(run("  abc\ndef", "Ix<esc>"), "  xabc\ndef");
    assert_eq!(run("abc\ndef", "Ax<esc>"), "abcx\ndef");
    assert_eq!(run("abc", "ax<esc>"), "axbc");
    assert_eq!(run("abc\ndef", "ox<esc>"), "abc\nx\ndef");
    assert_eq!(run("abc\ndef", "jOx<esc>"), "abc\nx\ndef");
    assert_eq!(run("abc", "$ax<esc>"), "abcx");
}

#[test]
fn motions_take_counts() {
    let mut d = doc("one two three\nfour\nfive six");
    d.vim_keys("w");
    assert_eq!(d.cursor(), 4);
    d.vim_keys("2w");
    assert_eq!(d.cursor(), 14);
    d.vim_keys("gg");
    assert_eq!(d.cursor(), 0);
    d.vim_keys("G");
    assert_eq!(d.line(), 2);
    d.vim_keys("gg2j");
    assert_eq!(d.line(), 2);
    d.vim_keys("$");
    assert_eq!(d.cursor(), "one two three\nfour\nfive six".len() - 1);
    d.vim_keys("0");
    assert_eq!(d.column(), 0);
    d.vim_keys("e");
    assert_eq!(d.column(), 3);
    d.vim_keys("b");
    assert_eq!(d.column(), 0);
    d.vim_keys("3l");
    assert_eq!(d.column(), 3);
    d.vim_keys("h");
    assert_eq!(d.column(), 2);
    d.vim_keys("gg2G");
    assert_eq!(d.line(), 1);
    d.vim_keys("gg^");
    assert_eq!(d.cursor(), 0);
}

#[test]
fn character_finds_remember_failed_searches_and_repeat_in_either_direction() {
    let mut d = doc("z.a.x.z.x\nq");
    for (keys, column) in [("fx", 4), ("2fz", 4), (",", 0), (";", 6), ("fq", 6)] {
        d.vim_keys(keys);
        assert_eq!((d.line(), d.column()), (0, column), "{keys}");
    }
    d.vim_keys("0f<esc>x");
    assert_eq!(d.text(), ".a.x.z.x\nq");
}

#[test]
fn till_repeats_work_with_counts_and_operators() {
    let mut d = doc("axxbxxc");
    for (keys, column) in [("tx", 0), (";", 1), ("02;", 1), ("03;", 3)] {
        d.vim_keys(keys);
        assert_eq!(d.column(), column, "{keys}");
    }
    assert_eq!(run("axxbxxc", "txd;"), "xbxxc");
    assert_eq!(run("a.x.y.zx", "$Fx0d,"), ".y.zx");
    assert_eq!(run("one,two,three,four,five", "2d2f,"), "five");
    let mut d = doc("a.x.y.zx");
    d.vim_keys("fx$v,y");
    assert_eq!(d.take_copy().as_deref(), Some("x.y.zx"));
    d.vim_keys("$Tx");
    assert_eq!(d.column(), 3);
}

#[test]
fn a_character_find_accepts_read_only_and_unicode_arguments() {
    let mut d = doc("a é x");
    d.set_read_only(true);
    d.vim_keys("fx");
    assert_eq!(d.column(), 4);
    d.vim_keys("F");
    assert!(press(
        &mut d,
        Key::Char {
            base: 'e',
            typed: 'é'
        },
        Modifiers::ALT,
    ));
    assert_eq!(d.column(), 2);
    d.vim_keys("f");
    assert!(press(&mut d, Key::Space, Modifiers::NONE));
    assert_eq!(d.column(), 3);
}

#[test]
fn percent_matches_the_next_delimiter_and_balances_nested_pairs() {
    let mut d = doc("call(\n  list[(one)]\n) tail");
    d.vim_keys("%");
    assert_eq!((d.line(), d.column()), (2, 0));
    d.vim_keys("%");
    assert_eq!((d.line(), d.column()), (0, 4));
    d.vim_keys("v%y");
    assert_eq!(d.take_copy().as_deref(), Some("(\n  list[(one)]\n)"));
    let mut d = doc("x [ [ ] ] { { } }");
    d.vim_keys("f[%");
    assert_eq!(d.column(), 8);
    d.vim_keys("f{%");
    assert_eq!(d.column(), 16);
    assert_eq!(run("no pair (\n  x", "d%"), "no pair (\n  x");
}

#[test]
fn percent_uses_inclusive_operator_ranges_and_counts_jump_to_rows() {
    assert_eq!(run("prefix (a[b]) tail", "f)d%"), "prefix  tail");
    let text = "top\n  {\n  x\n  }  \nbottom";
    assert_eq!(run(text, "4Gd%"), "top\nbottom");
    assert_eq!(run(text, "2Gc%X<esc>"), "top\n  X  \nbottom");
    let mut d = doc(text);
    d.vim_keys("2Gy%");
    assert_eq!(d.take_copy().as_deref(), Some("{\n  x\n  }"));
    d.vim_keys("20%");
    assert_eq!((d.line(), d.column()), (0, 0));
    d.vim_keys("21%");
    assert_eq!((d.line(), d.column()), (1, 2));
    d.vim_keys("101d%");
    assert_eq!(d.text(), text);
}

#[test]
fn percent_skips_brackets_in_character_literals_in_both_directions() {
    for text in ["(')')", r"('\)')", "('(')"] {
        let mut d = doc(text);
        d.vim_keys("%");
        assert_eq!(d.cursor(), text.len() - 1, "{text}");
        d.vim_keys("%");
        assert_eq!(d.cursor(), 0, "{text}");
        assert_eq!(run(text, "d%"), "", "{text}");
    }
    assert_eq!(run("('(')", "$d%"), "");
}

#[test]
fn percent_skips_balanced_strings_with_escaped_quotes() {
    for text in [
        r#"f(")")"#,
        r#"f("a\") bracket", x)"#,
        r#"f("\\", ")", x)"#,
        "f(\r\n    \")\",\r\n    x\r\n)",
        r#"f('"', ")")"#,
    ] {
        let mut d = doc(text);
        d.vim_keys("l%");
        assert_eq!(d.cursor(), text.len() - 1, "{text}");
        d.vim_keys("%");
        assert_eq!(d.cursor(), 1, "{text}");
        assert_eq!(run(text, "ld%"), "f", "{text}");
    }
}

#[test]
fn percent_started_inside_a_string_stays_in_that_string() {
    let mut d = doc(r#"f("(x)", ")")"#);
    d.vim_keys("lll");
    let start = d.cursor();
    d.vim_keys("%");
    assert_eq!(d.cursor(), start + 2);
    d.vim_keys("%");
    assert_eq!(d.cursor(), start);
    d.vim_keys("2f)");
    let unmatched = d.cursor();
    d.vim_keys("%");
    assert_eq!(d.cursor(), unmatched);

    let mut d = doc(r#"Please "see (one) and (two)."#);
    d.vim_keys("%");
    assert_eq!(d.column(), 16);
}

#[test]
fn backward_yanks_land_at_the_motion_target() {
    for (text, keys, target, copied) in [
        ("a.x.y", "$yFx", 2, "x."),
        ("a.x.y", "$yTx", 3, "."),
        ("a (xy) b", "f)y%", 2, "(xy)"),
        ("   one\n   two", "j$yk", 5, "   one\n   two"),
        ("a.x.y", "yfx", 0, "a.x"),
    ] {
        let mut d = doc(text);
        d.vim_keys(keys);
        assert_eq!(d.take_copy().as_deref(), Some(copied), "{keys}");
        assert_eq!(d.cursor(), target, "{keys}");
    }
}

#[test]
fn paragraph_motions_skip_empty_runs_and_keep_whitespace_rows_in_the_paragraph() {
    let mut d = doc("first\r\n \r\nsecond\r\n\r\n\r\nthird\r\n\r\nlasté\r\n");
    d.vim_keys("}");
    assert_eq!((d.line(), d.column()), (3, 0));
    d.vim_keys("}");
    assert_eq!((d.line(), d.column()), (6, 0));
    d.vim_keys("{");
    assert_eq!((d.line(), d.column()), (4, 0));
    d.vim_keys("2}");
    assert_eq!((d.line(), d.column()), (7, 4));
    d.vim_keys("2{");
    assert_eq!((d.line(), d.column()), (4, 0));
    d.vim_keys("3}");
    assert_eq!((d.line(), d.column()), (4, 0));
}

#[test]
fn paragraph_edges_work_with_operators_and_visual_selection() {
    let text = "  one\nwrap\n\nnext";
    let mut d = doc(text);
    d.vim_keys("2ly}");
    assert_eq!(d.take_copy().as_deref(), Some("  one\nwrap\n"));
    assert_eq!(run(text, "3ld}"), "  o\n\nnext");
    assert_eq!(run(text, "Gd{"), "  one\nwrap\nnext");
    let mut d = doc(text);
    d.vim_keys("v}y");
    assert_eq!(d.take_copy().as_deref(), Some("  one\nwrap\n\n"));
    assert_eq!(run("top\n\n  one\ntwo", "3Gd}"), "top\n");
    assert_eq!(run("tail", "$d}"), "tai");
    assert_eq!(run("one\n\n\n", "jc}X<esc>"), "one\nX\n\n");
    assert_eq!(run("one\r\n\r\n\r\n", "jc}X<esc>"), "one\r\nX\r\n\r\n");
}

#[test]
fn vertical_motion_keeps_its_column_across_short_lines() {
    let mut d = doc("abcd\nx\nabcdef");
    d.vim_keys("3ljj");
    assert_eq!(d.line(), 2);
    assert_eq!(d.cursor(), 10);
    assert_eq!(d.column(), 3);
}

/// The expected values are what Vim 9.1 does.
#[test]
fn a_line_end_motion_stays_at_line_ends() {
    let text = "abcd\nx\nabcdef";
    for (keys, line, column) in [
        ("$jj", 2, 5),
        ("$jjk", 1, 0),
        ("2$j", 2, 5),
        ("G$kk", 0, 3),
        // another motion takes a column again.
        ("$hjj", 2, 2),
    ] {
        let mut d = doc(text);
        d.vim_keys(keys);
        assert_eq!((d.line(), d.column()), (line, column), "{keys}");
    }
}

/// The expected values are what Vim 9.1 does.
#[test]
fn vertical_motion_after_an_operator_starts_from_the_cursor() {
    let text = "abcdef\nxyzabcdef\nab";
    for (keys, line, column) in [
        ("$y0j", 1, 0),
        ("$ybj", 1, 0),
        ("j$y2hj", 2, 1),
        ("j$ykj", 1, 5),
        // a yank that leaves the cursor in place, and a delete.
        ("$yyj", 1, 5),
        ("$ylj", 1, 5),
        ("$d0j", 1, 0),
        ("j$dbk", 0, 0),
        // a motion that finds nothing runs no operator.
        ("$yfqj", 1, 8),
        ("$dfqj", 1, 8),
        // the same for the column that `j` keeps.
        ("5ljjyyk", 1, 1),
    ] {
        let mut d = doc(text);
        d.vim_keys(keys);
        assert_eq!((d.line(), d.column()), (line, column), "{keys}");
    }
}

/// The expected values are what Vim 9.1 does.
#[test]
fn a_block_after_a_line_end_motion_reaches_the_end_of_each_row() {
    let text = "abcdef\nabcd\nabcdefgh";
    assert_eq!(run(text, "ll<c-v>$jjd"), "ab\nab\nab");
    assert_eq!(run(text, "ll<c-v>j$d"), "ab\nab\nabcdefgh");
    assert_eq!(run(text, "ll<c-v>jj$cX<esc>"), "abX\nabX\nabX");
    // the end of a shorter last row widens the block to the left.
    assert_eq!(run("abcdef\nab", "4l<c-v>j$d"), "ab\nab");
}

#[test]
fn operators_with_motions_and_doubled() {
    assert_eq!(run("one two three", "dw"), "two three");
    assert_eq!(run("one two three", "d2w"), "three");
    assert_eq!(run("one two three", "2dw"), "three");
    assert_eq!(run("one two three", "wdw"), "one three");
    assert_eq!(run("one two three", "wd$"), "one ");
    assert_eq!(run("a\nb\nc", "dd"), "b\nc");
    assert_eq!(run("a\nb\nc", "2dd"), "c");
    assert_eq!(run("a\nb\nc", "jdd"), "a\nc");
    assert_eq!(run("a\nb\nc", "Gdd"), "a\nb");
    assert_eq!(run("a\nb\nc", "dj"), "c");
    assert_eq!(run("a\nb\nc", "dG"), "");
    assert_eq!(run("one two", "cwx<esc>"), "x two");
    assert_eq!(run("one\ntwo", "ccx<esc>"), "x\ntwo");
    assert_eq!(run("one two", "wce1<esc>"), "one 1");
    assert_eq!(run("one two", "ywP"), "one one two");
    assert_eq!(run("one two", "d0"), "one two");
    assert_eq!(run("one two", "$d0"), "o");
}

/// `keys` in a file that holds `text`, which ends in a newline of its own:
/// the lines after them, and the cursor's line and byte column.
fn typed(text: &str, keys: &str) -> (String, usize, usize) {
    let mut d = doc(&format!("{text}\n"));
    d.vim_keys(keys);
    let column = d.cursor() - d.buffer().line_start(d.line());
    (d.buffer().contents(), d.line(), column)
}

// the expected values of these three tests are what Vim 9.1 does

#[test]
fn a_join_puts_no_space_before_a_closing_parenthesis() {
    for (text, keys, expected, line, column) in [
        ("foo(\n)", "J", "foo()", 0, 4),
        ("foo(\n  );\nb", "J", "foo();\nb", 0, 4),
        ("a \n)", "J", "a )", 0, 2),
        // a selection in one line joins the next, as `J` alone does
        ("a\nb\nc", "VJ", "a b\nc", 0, 1),
        ("a b\nc", "vJ", "a b c", 0, 3),
        ("a\nb", "jVJ", "a\nb", 1, 0),
    ] {
        let expected = (expected.to_owned(), line, column);
        assert_eq!(typed(text, keys), expected, "{text:?} {keys}");
    }
}

#[test]
fn whole_lines_include_an_empty_last_line() {
    for (text, keys, expected, line) in [
        ("a\nb\n", "jcGx<esc>", "a\nx", 1),
        ("a\nb\n", "jVjcx<esc>", "a\nx", 1),
        ("a\nb\n", "jdj", "a", 0),
        ("a\nb\n", "jVjd", "a", 0),
        ("a\n", "dj", "", 0),
        // it is one of the lines yanked, too
        ("a\nb\n", "jyjggP", "b\n\na\nb\n", 0),
        ("a\nb\n", "jVjyggP", "b\n\na\nb\n", 0),
        ("a\nb\n", "jdjp", "a\nb\n", 1),
        ("a\n", "jyyP", "a\n\n", 1),
        ("a\n", "jddp", "a\n", 1),
        // the cursor goes to the pasted line, an empty one included
        ("a\n\nb", "jyyP", "a\n\n\nb", 1),
        ("a\n\nb", "jyyggp", "a\n\n\nb", 1),
        ("a\nb\n", "yyjVjp", "a\na", 1),
        // without one, the last line goes back whole
        ("a\nx", "jyyggP", "x\na\nx", 0),
        ("a\nx", "jddP", "x\na", 0),
    ] {
        let expected = (expected.to_owned(), line, 0);
        assert_eq!(typed(text, keys), expected, "{text:?} {keys}");
    }
}

#[test]
fn a_delete_of_all_the_words_of_some_lines_takes_the_lines() {
    for (text, keys, expected) in [
        ("one two\nthree four\nfive", "d4w", "five"),
        ("one\ntwo  \nthree", "d2e", "three"),
        ("one\ntwo\nthree", "2D", "three"),
        ("  one\ntwo\nthree", "wd2$", "three"),
        ("one\ntwo\nthree", "d2ep", "three\none\ntwo"),
        // not when something is left of a line, and not for a change
        ("a one\ntwo\nthree", "wd2e", "a \nthree"),
        ("a\nb\nc", "c2$x<esc>", "x\nc"),
    ] {
        assert_eq!(typed(text, keys).0, expected, "{text:?} {keys}");
    }
}

#[test]
fn single_key_edits() {
    assert_eq!(run("abc", "x"), "bc");
    assert_eq!(run("abc", "2x"), "c");
    assert_eq!(run("abc", "sz<esc>"), "zbc");
    assert_eq!(run("abc def", "wD"), "abc ");
    assert_eq!(run("abc def", "wCx<esc>"), "abc x");
    assert_eq!(run("abc\ndef", "Sx<esc>"), "x\ndef");
    assert_eq!(run("a\n  b\nc", "J"), "a b\nc");
    assert_eq!(run("a\nb\nc\nd", "3J"), "a b c\nd");
    assert_eq!(run("abc", "rx"), "xbc");
    assert_eq!(run("abc", "2rx"), "xxc");
    assert_eq!(run("abc", "5rx"), "abc");
    // a unicode grapheme is one character for x and l
    assert_eq!(run("e\u{301}\u{1f600}z", "lx"), "e\u{301}z");
}

#[test]
fn p_and_p_paste_what_was_yanked_or_deleted() {
    let mut d = doc("one two");
    d.vim_keys("yw");
    assert_eq!(d.take_copy().as_deref(), Some("one "));
    d.vim_keys("$p");
    assert_eq!(d.text(), "one twoone ");
    // the system clipboard wins when it has text
    let mut d = doc("abc");
    d.set_clipboard(Some("XY"));
    d.vim_keys("p");
    assert_eq!(d.text(), "aXYbc");
    d.vim_keys("P");
    assert_eq!(d.text(), "aXXYYbc");
}

#[test]
fn linewise_yanks_paste_below_and_above() {
    assert_eq!(run("a\nb\nc", "yyjp"), "a\nb\na\nc");
    assert_eq!(run("a\nb\nc", "yyjP"), "a\na\nb\nc");
    assert_eq!(run("a\nb\nc", "ddp"), "b\na\nc");
    assert_eq!(run("a\nb", "yyGp"), "a\nb\na");
    assert_eq!(run("a\nb\nc", "2yyGp"), "a\nb\nc\na\nb");
    // a deleted line goes to the clipboard too
    let mut d = doc("a\nb");
    d.vim_keys("dd");
    assert_eq!(d.take_copy().as_deref(), Some("a\n"));
}

#[test]
fn undo_and_redo_are_one_step_per_command_and_per_insert_block() {
    let mut d = doc("one two three");
    d.vim_keys("dw");
    d.vim_keys("dw");
    assert_eq!(d.text(), "three");
    d.vim_keys("u");
    assert_eq!(d.text(), "two three");
    d.vim_keys("<c-r>");
    assert_eq!(d.text(), "three");
    d.vim_keys("uu");
    assert_eq!(d.text(), "one two three");
    // an insert block undoes at once, newline and all
    let mut d = doc("abc");
    d.vim_keys("Ofirst<cr>second<esc>");
    assert_eq!(d.text(), "first\nsecond\nabc");
    d.vim_keys("u");
    assert_eq!(d.text(), "abc");
    d.vim_keys("<c-r>");
    assert_eq!(d.text(), "first\nsecond\nabc");
}

#[test]
fn u_in_insert_mode_leaves_it_first() {
    let mut d = doc("abc");
    d.vim_keys("ixyz");
    d.undo();
    assert_eq!(d.text(), "abc");
    assert_eq!(d.mode(), Mode::Normal);
}

#[test]
fn visual_modes_select_and_operate() {
    let mut d = doc("abc def\nghi");
    d.vim_keys("v");
    assert_eq!(d.mode(), Mode::Visual(VisualKind::Char));
    d.vim_keys("ld");
    assert_eq!(d.text(), "c def\nghi");
    assert_eq!(run("abc def\nghi", "vey"), "abc def\nghi");
    assert_eq!(run("abc def\nghi", "veyP"), "abcabc def\nghi");
    assert_eq!(run("a\nb\nc", "Vjd"), "c");
    assert_eq!(run("a\nb\nc", "Vjy"), "a\nb\nc");
    assert_eq!(run("abc", "vlcX<esc>"), "Xc");
    assert_eq!(run("abc def", "veU"), "ABC def");
    assert_eq!(run("ABC def", "veu"), "abc def");
    assert_eq!(run("a\n b\nc", "VjJ"), "a b\nc");
    assert_eq!(run("abc", "vlrx"), "xxc");
    // v again, and Enter, leave VISUAL mode
    let mut d = doc("abc");
    d.vim_keys("vv");
    assert_eq!(d.mode(), Mode::Normal);
    d.vim_keys("v<cr>");
    assert_eq!(d.mode(), Mode::Normal);
    // yanking a selection copies it
    let mut d = doc("hello world");
    d.vim_keys("vey");
    assert_eq!(d.take_copy().as_deref(), Some("hello"));
}

#[test]
fn selection_copy_keeps_empty_block_rows_and_native_line_endings() {
    let text = "éa\r\n\r\néb";
    let mut d = doc(text);
    assert_eq!(d.selected_text(), None);
    d.vim_keys("<c-v>jjl");
    assert_eq!(d.selected_text().as_deref(), Some("éa\n\néb"));
    d.select_all();
    assert_eq!(d.selected_text().as_deref(), Some(text));
}

#[test]
fn p_replaces_a_visual_selection_in_one_step() {
    assert_eq!(run("one two", "yewvep"), "one one");
    assert_eq!(run("one two", "yewvepu"), "one two");
    // whole lines over lines, and over a part of a line
    assert_eq!(run("a\nb\nc", "yyjVp"), "a\na\nc");
    assert_eq!(run("a\nb\nc", "yyGVp"), "a\nb\na");
    assert_eq!(run("a\nxyz", "yyjlvp"), "a\nx\na\nz");
    // p takes what it replaced; P keeps what it pasted
    assert_eq!(run("one two", "yewvep0P"), "twoone one");
    assert_eq!(run("one two", "yewveP0P"), "oneone one");
    // every row of a block
    let block = "ylj<c-v>jp";
    assert_eq!(run("x\nab\ncd", block), "x\nxb\nxd");
    let mut d = doc("x\nab\ncd");
    d.vim_keys(block);
    d.vim_keys("u");
    assert_eq!((d.text().as_str(), d.cursor()), ("x\nab\ncd", 2));
}

#[test]
fn an_edit_in_visual_mode_ends_the_selection() {
    // the selection's offsets would fall inside a character after the edit
    for keys in ["jlvkhp", "jlvkhP", "jlvkDj", "Axx<esc>u0jlv<c-r>"] {
        let mut d = doc("ab\néé");
        d.set_clipboard(Some("x"));
        d.vim_keys(keys);
        assert_eq!(d.mode(), Mode::Normal, "{keys}");
        assert_eq!(d.selected_text(), None, "{keys}");
    }
}

#[test]
fn a_linewise_paste_keeps_blank_lines_at_its_end() {
    assert_eq!(run("a\n\nb\n", "2ddp"), "b\na\n\n");
    assert_eq!(run("a\n\nb", "2yyGp"), "a\n\nb\na\n");
}

#[test]
fn a_reload_forgets_where_the_old_text_matched() {
    let mut d = doc("foo bar");
    d.set_find_query("foo");
    d.find_wait();
    d.load("é é foo", 1);
    d.find_maintain();
    d.find_wait();
    let revision = d.buffer().revision();
    assert!(matches!(d.find().matches(revision), [found] if *found == (6..9)));
}

#[test]
fn a_reload_keeps_its_line_despite_a_pending_search_jump() {
    for (keys, pending) in [("", "search preview"), ("n", "step to next match")] {
        let mut d = doc("aaaa foo\nb\nfoo");
        d.vim_keys("G");
        d.set_find_query("foo");
        d.vim_keys(keys);
        d.load("foo\nfoo\nfoo\n", 3);
        d.find_maintain();
        d.find_wait();
        assert_eq!(d.cursor(), "foo\nfoo\n".len(), "{pending}");
    }
}

#[test]
fn leaving_the_prompt_after_a_reload_stays_on_the_line_reloaded_at() {
    let mut d = doc("aaaa\nbbbb\ncccc foo");
    d.vim_keys("G$/fo");
    d.load("a\nb\ncccc dddd eeee ffff", 2);
    d.vim_keys("<esc>");
    assert_eq!(d.cursor(), "a\n".len());
}

#[test]
fn a_block_paste_leaves_the_rows_that_end_before_the_block() {
    let text = "Q\nabcd\nx\n\nabcd";
    assert_eq!(run(text, "yljll<c-v>jjjp"), "Q\nabQd\nx\n\nabQd");
    // at the margin an empty row is in the block
    assert_eq!(run("Q\nab\n\nab", "ylj<c-v>jjp"), "Q\nQb\nQ\nQb");
}

#[test]
fn a_paste_into_a_read_only_document_leaves_the_cursor() {
    let mut d = doc("éé");
    d.set_read_only(true);
    let cx = Cx {
        clipboard: Some("x"),
        now: Time::default(),
    };
    d.key(&key(Key::char('v'), Modifiers::META), &cx);
    assert_eq!((d.text().as_str(), d.cursor()), ("éé", 0));
}

#[test]
fn visual_block_selects_columns_and_c_repeats_on_every_row() {
    let text = "abcd\nefgh\nijkl";
    let mut d = doc(text);
    d.vim_keys("l<c-v>jlld");
    assert_eq!(d.text(), "a\ne\nijkl");
    assert_eq!(run(text, "l<c-v>jjlcX<esc>"), "aXd\neXh\niXl");
    // short rows are skipped, not padded
    assert_eq!(run("abcd\nx\nabcd", "ll<c-v>jjc!<esc>"), "ab!d\nx\nab!d");
    let mut d = doc(text);
    d.vim_keys("<c-v>jly");
    assert_eq!(d.take_copy().as_deref(), Some("ab\nef"));
}

#[test]
fn gq_reflows_to_eighty_columns() {
    let words = "word ".repeat(40);
    let out = run(words.trim_end(), "Vgq");
    for line in out.lines() {
        assert!(line.len() <= 80, "{line}");
    }
    assert!(out.lines().count() >= 2);
}

#[test]
fn ex_commands_ask_the_application() {
    for (keys, event) in [
        (":w<cr>", Some(DocEvent::Save)),
        (":q<cr>", Some(DocEvent::Quit)),
        (":wq<cr>", Some(DocEvent::SaveAndQuit)),
        (":x<cr>", Some(DocEvent::SaveAndQuit)),
        (":q!<cr>", Some(DocEvent::ForceQuit)),
        (":zz<cr>", None),
        ("<cr>", Some(DocEvent::Save)),
    ] {
        let mut d = doc("abc");
        d.vim_keys(keys);
        assert_eq!(d.take_events().first().copied(), event, "{keys}");
        assert_eq!(d.pending(), "", "{keys}");
    }
    let mut d = doc("abc");
    d.vim_keys(":wq");
    assert_eq!(d.pending(), ":wq");
    d.vim("backspace");
    assert_eq!(d.pending(), ":w");
    d.vim_keys("<esc>");
    assert_eq!(d.pending(), "");
    assert!(d.take_events().is_empty());
}

#[test]
fn cmd_s_saves_and_cmd_z_undoes() {
    let mut d = doc("abc");
    assert!(press(&mut d, Key::char('s'), Modifiers::META));
    assert_eq!(d.take_events(), vec![DocEvent::Save]);
    d.vim_keys("x");
    assert!(d.dirty());
    assert!(press(&mut d, Key::char('z'), Modifiers::META));
    assert_eq!(d.text(), "abc");
    assert!(!d.dirty());
}

#[test]
fn arrows_move_in_every_mode_and_shift_selects() {
    let mut d = doc("one two\nthree");
    press(&mut d, Key::Right, Modifiers::NONE);
    assert_eq!(d.cursor(), 1);
    press(&mut d, Key::Right, Modifiers::ALT);
    assert_eq!(d.cursor(), 3);
    press(&mut d, Key::Right, Modifiers::META);
    assert_eq!(d.cursor(), 6);
    press(&mut d, Key::Down, Modifiers::NONE);
    assert_eq!(d.line(), 1);
    press(&mut d, Key::Up, Modifiers::META);
    assert_eq!(d.cursor(), 0);
    press(&mut d, Key::Down, Modifiers::META);
    // in NORMAL mode the cursor sits on the last character
    assert_eq!(d.cursor(), "one two\nthree".len() - 1);
    // Shift extends a native selection; typing replaces it
    let mut d = doc("one two");
    press(&mut d, Key::Right, Modifiers::SHIFT);
    press(&mut d, Key::Right, Modifiers::SHIFT);
    assert_eq!(d.selection_ranges(), vec![0..2]);
    assert!(d.wants_text());
    d.text_event(&TextEvent::Commit("X".into()), &Cx::default());
    assert_eq!(d.text(), "Xe two");
    assert_eq!(d.mode(), Mode::Insert);
    // Cmd-Up and Cmd-Down do not select
    let mut d = doc("a\nb");
    assert!(!press(
        &mut d,
        Key::Down,
        Modifiers::META | Modifiers::SHIFT
    ));
}

#[test]
fn clipboard_shortcuts_copy_cut_paste_and_select_all() {
    let mut d = doc("hello world");
    press(&mut d, Key::char('a'), Modifiers::META);
    assert_eq!(d.selection_ranges(), vec![0..11]);
    press(&mut d, Key::char('c'), Modifiers::META);
    assert_eq!(d.take_copy().as_deref(), Some("hello world"));
    press(&mut d, Key::Left, Modifiers::NONE);
    assert!(d.selection_ranges().is_empty());
    let mut d = doc("hello world");
    d.select(0, 5);
    press(&mut d, Key::char('x'), Modifiers::META);
    assert_eq!(d.text(), " world");
    assert_eq!(d.take_copy().as_deref(), Some("hello"));
    assert_eq!(d.mode(), Mode::Normal);
    let paste = Cx {
        clipboard: Some("A\r\nB"),
        now: Time::default(),
    };
    assert!(d.key(&key(Key::char('v'), Modifiers::META), &paste));
    assert_eq!(d.text(), "A\nB world");
    assert_eq!(d.mode(), Mode::Insert);
}

#[test]
fn kj_within_200_ms_leaves_insert_mode() {
    let mut d = doc("");
    d.vim_keys("i");
    let k = |d: &mut Document, s: &str, ms: u64| {
        d.text_event(
            &TextEvent::Commit(s.into()),
            &Cx {
                clipboard: None,
                now: at(ms),
            },
        );
    };
    k(&mut d, "a", 0);
    k(&mut d, "k", 1000);
    k(&mut d, "j", 1150);
    assert_eq!(d.mode(), Mode::Normal);
    assert_eq!(d.text(), "a");
    // too slow: both letters stay
    let mut d = doc("");
    d.vim_keys("i");
    k(&mut d, "k", 0);
    k(&mut d, "j", 201);
    assert_eq!(d.mode(), Mode::Insert);
    assert_eq!(d.text(), "kj");
    // something between them breaks the pair
    let mut d = doc("");
    d.vim_keys("i");
    k(&mut d, "k", 0);
    k(&mut d, "x", 10);
    k(&mut d, "j", 20);
    assert_eq!(d.text(), "kxj");
}

#[test]
fn input_method_composition_is_part_of_the_insert_step() {
    let mut d = doc("");
    d.vim_keys("i");
    let cx = Cx::default();
    d.text_event(
        &TextEvent::Compose {
            text: "ni".into(),
            selection: (2, 2),
            replacement: None,
        },
        &cx,
    );
    assert_eq!(d.text(), "ni");
    assert!(d.composing());
    d.text_event(
        &TextEvent::Compose {
            text: "\u{4f60}".into(),
            selection: (1, 1),
            replacement: None,
        },
        &cx,
    );
    d.text_event(&TextEvent::Commit("\u{4f60}".into()), &cx);
    assert_eq!(d.text(), "\u{4f60}");
    assert!(!d.composing());
    d.vim_keys("<esc>u");
    assert_eq!(d.text(), "");
    // cancelling removes exactly the marked text
    let mut d = doc("ab");
    d.vim_keys("A");
    d.text_event(
        &TextEvent::Compose {
            text: "zz".into(),
            selection: (2, 2),
            replacement: None,
        },
        &cx,
    );
    d.text_event(&TextEvent::CancelCompose, &cx);
    assert_eq!(d.text(), "ab");
}

#[test]
fn readonly_composition_keeps_long_column_in_bounds() {
    let mut d = doc(&"x".repeat(17_000));
    d.set_read_only(true);
    d.place_cursor(16_999);
    d.text_event(
        &TextEvent::Compose {
            text: "zz".into(),
            selection: (2, 2),
            replacement: None,
        },
        &Cx::default(),
    );
    assert_eq!(d.column(), 17_000);
}

#[test]
fn crlf_lines_keep_their_return_and_new_lines_use_it() {
    let mut d = doc("ab\r\ncd\r\n");
    d.vim_keys("$");
    assert_eq!(d.cursor(), 1);
    d.vim_keys("j");
    assert_eq!(d.cursor(), 5);
    d.vim_keys("oef<esc>");
    assert_eq!(d.text(), "ab\r\ncd\r\nef\r\n");
    d.vim_keys("dd");
    assert_eq!(d.text(), "ab\r\ncd\r\n");
    // G is the last line, `cd`, not a phantom line after the final newline
    d.vim_keys("Gdd");
    assert_eq!(d.text(), "ab\r\n");
    // Enter in INSERT mode inserts the file's ending
    let mut d = doc("a\r\nb");
    d.vim_keys("Ax");
    assert!(press(&mut d, Key::Enter, Modifiers::NONE));
    assert_eq!(d.text(), "ax\r\n\r\nb");
}

#[test]
fn a_missing_final_newline_stays_missing() {
    assert_eq!(run("a\nb", "ddp"), "b\na");
    assert_eq!(run("a\nb", "Gdd"), "a");
    assert_eq!(run("a", "x"), "");
}

#[test]
fn search_prompt_previews_cancels_and_steps() {
    let mut d = doc("alpha beta\nbeta gamma\nbeta");
    d.vim_keys("/");
    assert_eq!(d.status(), "/");
    d.vim_keys("beta");
    d.find_wait();
    // the cursor previews the first match from where it was
    assert_eq!(d.cursor(), 6);
    assert_eq!(d.find().count(d.buffer().revision()), "1 of 3");
    d.vim_keys("<esc>");
    assert_eq!(d.cursor(), 0);
    d.vim_keys("/beta<cr>");
    d.find_wait();
    assert_eq!(d.cursor(), 6);
    assert!(d.find().bar_open());
    d.vim_keys("n");
    d.find_wait();
    assert_eq!(d.cursor(), 11);
    d.vim_keys("nn");
    d.find_wait();
    assert_eq!(d.cursor(), 6);
    d.vim_keys("N");
    assert_eq!(d.cursor(), 22);
    // a query with no match says so
    d.vim_keys("/zzz<cr>");
    d.find_wait();
    assert_eq!(d.find().count(d.buffer().revision()), "no match");
    // Space hides the matches
    d.vim_keys(" ");
    assert!(d.find().matches(d.buffer().revision()).is_empty());
}

// --- grapheme clusters: motions, operators and blocks never split one ---

const ACUTE: &str = "e\u{301} next";
const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
const FLAG: &str = "\u{1f1fa}\u{1f1f8}";

#[test]
fn word_motions_step_over_a_combining_mark() {
    let mut d = doc(ACUTE);
    d.vim_keys("w");
    assert_eq!(d.cursor(), 4, "w reaches next");
    d.vim_keys("w");
    assert_eq!(d.cursor(), 7, "w reaches the end");
    d.vim_keys("b");
    assert_eq!(d.cursor(), 4);
    d.vim_keys("b");
    assert_eq!(d.cursor(), 0, "b lands on the whole cluster");
    d.vim_keys("e");
    assert_eq!(d.cursor(), 7, "e skips to the end of next");
    d.vim_keys("0e");
    assert_eq!(d.cursor(), 7);
    // a word that ends in a cluster: e stops on the cluster, not its mark
    let mut d = doc("ab e\u{301} x");
    d.vim_keys("we");
    assert_eq!(d.cursor(), 7);
    d.vim_keys("0e");
    assert_eq!(d.cursor(), 1);
    d.vim_keys("e");
    assert_eq!(d.cursor(), 3, "the cluster is a word of its own");
}

#[test]
fn dw_and_cw_take_the_whole_cluster_and_undo_restores_it() {
    let mut d = doc(ACUTE);
    d.vim_keys("dw");
    assert_eq!(d.text(), "next");
    d.vim_keys("u");
    assert_eq!(d.text(), ACUTE);
    d.vim_keys("<c-r>");
    assert_eq!(d.text(), "next");
    d.vim_keys("u");
    assert_eq!(run(ACUTE, "cwX<esc>"), "X next");
    assert_eq!(run(ACUTE, "wdb"), "next");
    assert_eq!(run(ACUTE, "de"), "");
}

#[test]
fn a_one_column_block_takes_the_whole_cluster() {
    let mut d = doc("e\u{301}x");
    d.vim_keys("<c-v>d");
    assert_eq!(d.text(), "x");
    d.vim_keys("u");
    assert_eq!(d.text(), "e\u{301}x");
    d.vim_keys("<c-r>u");
    assert_eq!(d.text(), "e\u{301}x");
    // over several lines, with a plain line below
    let mut d = doc("e\u{301}a\nbcd");
    d.vim_keys("<c-v>jd");
    assert_eq!(d.text(), "a\ncd");
    d.vim_keys("u");
    assert_eq!(d.text(), "e\u{301}a\nbcd");
    // the selected ranges end on cluster boundaries
    let mut d = doc("e\u{301}a");
    d.vim_keys("<c-v>");
    assert_eq!(d.selection_ranges(), vec![0..3]);
}

#[test]
fn vertical_motion_lands_on_a_cluster_start() {
    let mut d = doc("abc\ne\u{301}xz");
    d.vim_keys("lj");
    // column 1 is x: the mark has no column of its own
    assert_eq!(d.cursor(), 4 + 3);
    let mut d = doc(&format!("abcdefg\n{FAMILY}z"));
    d.vim_keys("lllj");
    assert_eq!(d.cursor(), 8, "a column inside a cluster picks the cluster");
}

#[test]
fn an_emoji_sequence_and_a_flag_are_one_cell() {
    for cluster in [FAMILY, FLAG] {
        let text = format!("{cluster}a");
        assert_eq!(run(&text, "x"), "a");
        assert_eq!(run(&text, "rZ"), "Za");
        assert_eq!(run(&text, "<c-v>d"), "a");
        assert_eq!(run(&text, "vd"), "a");
        let mut d = doc(&text);
        d.vim_keys("<c-v>d");
        d.vim_keys("u");
        assert_eq!(d.text(), text);
        // two lines: the block is as wide as the cluster
        let two = format!("{cluster}a\nbcdefgh");
        let mut d = doc(&two);
        d.vim_keys("<c-v>jd");
        let width = if cluster == FAMILY { 6 } else { 2 };
        assert_eq!(d.text(), format!("a\n{}", &"bcdefgh"[width..]));
    }
}

#[test]
fn a_control_key_that_is_no_vim_command_is_left_to_the_application() {
    // the viewer's Ctrl-` opens a terminal: the editor must not swallow it
    let mut d = doc("abc");
    assert!(!press(&mut d, Key::char('`'), Modifiers::CTRL));
    assert!(!press(&mut d, Key::char(','), Modifiers::CTRL));
    assert_eq!(d.text(), "abc");
    // a control letter of the grammar is still its command
    assert!(press(&mut d, Key::char('v'), Modifiers::CTRL));
    assert_eq!(d.mode(), Mode::Visual(VisualKind::Block));
}

#[test]
fn word_motions_stop_on_an_empty_line() {
    let mut d = doc("one\n\n\n  two\n   \nend");
    for (keys, at) in [
        ("w", (1, 0)),
        ("w", (2, 0)),
        ("w", (3, 2)),
        // a line of spaces is not empty
        ("w", (5, 0)),
        ("b", (3, 2)),
        ("b", (2, 0)),
        ("b", (1, 0)),
        ("b", (0, 0)),
        ("4w", (5, 0)),
        ("3b", (1, 0)),
        // `e` goes over them
        ("e", (3, 4)),
    ] {
        d.vim_keys(keys);
        assert_eq!((d.line(), d.column()), at, "{keys}");
    }
}

#[test]
fn a_word_edit_keeps_the_lines_around_it() {
    // on an empty line it takes that line and no more
    assert_eq!(run("a\n\n\n  b", "jdw"), "a\n\n  b");
    assert_eq!(run("a\n\n  b", "jdw"), "a\n  b");
    assert_eq!(run("a\n\n  b", "jcwx<esc>"), "a\nx\n  b");
    // back from the start of a line it leaves the line break
    assert_eq!(run("one two\nthree", "jdb"), "one \nthree");
    assert_eq!(run("one two\nthree", "jcbx<esc>"), "one x\nthree");
    assert_eq!(run("one\n\nthree", "Gdb"), "one\nthree");
    assert_eq!(run("one two\nthree", "jybP"), "one twotwo\nthree");
}

#[test]
fn a_linewise_delete_lands_on_the_first_word() {
    for (text, keys, at) in [
        ("a\n  b\nc", "dd", (0, 2)),
        ("a\n  b\nc", "Vd", (0, 2)),
        ("a\nb\n  c d", "dj", (0, 2)),
        // the last line gone, it is the line above
        ("  one two\nb", "jdd", (0, 2)),
        ("  one two\nb", "jVd", (0, 2)),
        ("a\n   \nb", "dd", (0, 2)),
    ] {
        let mut d = doc(text);
        d.vim_keys(keys);
        assert_eq!((d.line(), d.column()), at, "{keys} in {text:?}");
    }
}

#[test]
fn a_line_yank_leaves_the_cursor() {
    let mut d = doc("one two\nthree\nfour");
    for keys in ["wyy", "2yy", "9yy"] {
        d.vim_keys(keys);
        assert_eq!((d.line(), d.column()), (0, 4), "{keys}");
    }
}
