use super::*;

#[test]
fn character_selection_is_inclusive_and_reversible() {
    let mut b = Buffer::new("e\u{301}😀\r\nxy".into());
    b.command("l");
    b.command("v");
    b.command("h");
    assert_eq!(b.visual_mode(), Some(VisualMode::Character));
    assert_eq!(b.visual_ranges(), vec![0..7]);
    assert_eq!(b.visual_text().as_deref(), Some("e\u{301}😀"));
    b.command("d");
    assert_eq!(b.text(), "\r\nxy");
    b.command("u");
    assert_eq!(b.text(), "e\u{301}😀\r\nxy");
}

#[test]
fn line_selection_yank_and_change() {
    let mut b = Buffer::new("ab\r\ncd\r\nef".into());
    b.command("V");
    b.command("j");
    assert_eq!(b.visual_text().as_deref(), Some("ab\r\ncd\r\n"));
    b.command("y");
    assert_eq!(b.visual_mode(), None);
    assert!(b.undo.is_empty());
    b.command("V");
    b.command("c");
    assert!(b.insert);
    b.splice(b.cursor..b.cursor, "new");
    b.escape();
    b.command("u");
    assert_eq!(b.text(), "ab\r\ncd\r\nef");
}

#[test]
fn block_keeps_column_across_short_and_empty_rows() {
    let mut b = Buffer::new("abcd\nx\n\nabcdef".into());
    b.command("$");
    b.command("ctrl-v");
    for _ in 0..3 {
        b.command("j");
    }
    assert_eq!(b.cursor, 11);
    assert_eq!(b.visual_text().as_deref(), Some("d\n\n\nd"));
    b.command("x");
    assert_eq!(b.text(), "abc\nx\n\nabcef");
    b.command("u");
    assert_eq!(b.text(), "abcd\nx\n\nabcdef");
}

#[test]
fn block_tabs_use_four_column_stops() {
    let mut b = Buffer::new("abcd\n\txy".into());
    b.command("l");
    b.command("ctrl-v");
    b.command("j");
    assert_eq!(b.visual_text().as_deref(), Some("b\n\t"));
    b.escape();
    assert_eq!(b.visual_text(), None);
    b.command("v");
    b.enter();
    assert_eq!(b.visual_mode(), None);
}

#[test]
fn deleting_on_short_row_keeps_the_block_goal() {
    let mut b = Buffer::new("abcd\nx".into());
    b.command("$");
    b.command("ctrl-v");
    b.command("j");
    assert_eq!(b.visual_text().as_deref(), Some("d\n"));
    b.command("d");
    assert_eq!(b.text(), "abc\nx");
}

#[test]
fn reversed_block_and_line_ranges_stay_in_document_order() {
    let mut b = Buffer::new("abcd\r\nx\r\nefgh".into());
    b.command("G");
    b.command("$");
    b.command("ctrl-v");
    b.command("g");
    b.command("g");
    assert_eq!(b.visual_text().as_deref(), Some("abcd\nx\nefgh"));
    b.command("V");
    assert_eq!(b.visual_ranges(), vec![0..13]);
    b.command("v");
    b.command("w");
    b.command("b");
    assert_eq!(b.visual_mode(), Some(VisualMode::Character));
    b.command("escape");
    assert_eq!(b.visual_ranges(), Vec::<Range<usize>>::new());
}

#[test]
fn empty_character_selection_and_last_line_keep_crlf_whole() {
    let mut b = Buffer::new("ab\r\n\r\nz".into());
    b.command("j");
    b.command("v");
    assert_eq!(b.visual_text().as_deref(), Some("\r\n"));
    b.command("x");
    assert_eq!(b.text(), "ab\r\nz");
    b.command("u");
    b.command("G");
    b.command("V");
    b.command("d");
    assert_eq!(b.text(), "ab\r\n");
    b.command("u");
    assert_eq!(b.text(), "ab\r\n\r\nz");
}

#[test]
fn line_change_preserves_separator() {
    for newline in ["\n", "\r\n"] {
        let original = format!("one{newline}two");
        let mut b = Buffer::new(original.clone());
        b.command("V");
        b.command("c");
        b.splice(b.cursor..b.cursor, "new");
        b.cursor += 3;
        b.escape();
        assert_eq!(b.text(), format!("new{newline}two"));
        b.undo(false);
        assert_eq!(b.text(), original);
    }
}

#[test]
fn block_change_replicates_and_undoes_together() {
    let original = "abcd\nx\n\nabcd";
    let mut b = Buffer::new(original.into());
    b.command("l");
    b.command("ctrl-v");
    for _ in 0..3 {
        b.command("j");
    }
    b.command("c");
    b.enter();
    b.splice(b.cursor..b.cursor, "NEW");
    b.cursor += 3;
    b.splice(b.cursor - 1..b.cursor, "!");
    b.escape();
    // like vim, a row that ends where the block starts gets the text too;
    // the empty row ends before it and stays as it is.
    assert_eq!(b.text(), "aNE!cd\nxNE!\n\naNE!cd");
    b.undo(false);
    assert_eq!(b.text(), original);
    b.undo(true);
    assert_eq!(b.text(), "aNE!cd\nxNE!\n\naNE!cd");
}

#[test]
fn last_line_visual_delete_takes_previous_separator() {
    for newline in ["\n", "\r\n"] {
        for key in ["d", "x"] {
            let mut b = Buffer::new(format!("one{newline}two"));
            b.command("G");
            b.command("V");
            assert_eq!(b.visual_text().as_deref(), Some("two"));
            b.command(key);
            assert_eq!(b.text(), "one");
            b.undo(false);
            assert_eq!(b.text(), format!("one{newline}two"));
        }
    }
}

#[test]
fn viewport_ranges_clip_every_visual_mode() {
    for mode in ["v", "V", "ctrl-v"] {
        let mut b = Buffer::new("abc\ndef\nghi\njkl".into());
        b.command(mode);
        b.command("G");
        let ranges = b.visual_ranges_for_rows(1..2);
        assert_eq!(
            ranges,
            if mode == "ctrl-v" {
                std::iter::once(4..5).collect::<Vec<_>>()
            } else {
                std::iter::once(4..8).collect::<Vec<_>>()
            }
        );
        assert_eq!(b.visual_ranges_for_rows(4..99), Vec::<Range<usize>>::new());
    }
}

#[test]
fn empty_selection_can_change_without_panicking() {
    for text in ["", "one\n"] {
        for mode in ["v", "V", "ctrl-v"] {
            let mut b = Buffer::new(text.into());
            b.command("G");
            b.command(mode);
            b.command("c");
            b.escape();
            assert_eq!(b.text(), text);
        }
    }
}

#[test]
fn unsupported_block_edits_cancel_replication_but_keep_one_undo() {
    for multiline in [false, true] {
        let mut b = Buffer::new("abc\nabc".into());
        b.command("ctrl-v");
        b.command("j");
        b.command("c");
        if multiline {
            b.splice(0..0, "X\nY");
        } else {
            b.splice(1..1, "X");
        }
        b.escape();
        assert_eq!(b.text(), if multiline { "X\nYbc\nbc" } else { "bXc\nbc" });
        b.undo(false);
        assert_eq!(b.text(), "abc\nabc");
    }
}

#[test]
fn ex_commands_in_visual_mode_do_not_edit_the_selection() {
    let mut b = Buffer::new("abc\ndef".into());
    b.command("v");
    b.command("l");
    b.command(":");
    assert!(!b.is_visual_command("x"));
    b.command("x");
    assert_eq!(b.text(), "abc\ndef");
    b.command("escape");
    assert_eq!(b.text(), "abc\ndef");
}

#[test]
fn block_change_starts_on_the_first_row_the_block_reaches() {
    let mut b = Buffer::new("a\nabcd".into());
    b.command("j");
    b.command("l");
    b.command("l");
    b.command("ctrl-v");
    b.command("k");
    assert_eq!(b.visual_text().as_deref(), Some("\nc"));
    b.command("c");
    b.splice(b.cursor..b.cursor, "X");
    b.cursor += 1;
    b.escape();
    assert_eq!(b.text(), "a\nabXd");
}

#[test]
fn a_tab_under_the_block_cursor_selects_its_full_width() {
    let mut b = Buffer::new("\tx\nabcdef".into());
    b.command("ctrl-v");
    b.command("j");
    assert_eq!(b.visual_text().as_deref(), Some("\t\nabcd"));
}

#[test]
fn visual_ops_leave_the_cursor_at_the_selection_start() {
    let mut b = Buffer::new("hello".into());
    b.command("v");
    b.command("l");
    b.command("l");
    b.command("y");
    assert_eq!(b.cursor, 0);
    b.command("$");
    b.command("v");
    b.command("h");
    b.command("d");
    assert_eq!(b.text(), "hel");
    b.command("0");
    b.command("u");
    assert_eq!((b.text(), b.cursor), ("hello", 3));
}

#[test]
fn moving_the_cursor_outside_vim_resets_the_block_column() {
    let mut b = Buffer::new("abcd\nabcd".into());
    b.command("ctrl-v");
    b.command("l");
    b.command("j");
    b.set_cursor(8);
    assert_eq!(b.visual_text().as_deref(), Some("abcd\nabcd"));
}

#[test]
fn visual_case_converts_unicode_without_yanking_and_undoes_once() {
    for (key, source, expected) in [
        ("U", "ß i e\u{301}😀", "SS I E\u{301}😀"),
        ("u", "ΟΣ İ", "ος i\u{307}"),
    ] {
        for mode in ["v", "V", "ctrl-v"] {
            let mut b = Buffer::new(source.into());
            b.command(mode);
            b.command("$");
            b.command(key);
            assert_eq!(b.text(), expected);
            assert_eq!(b.visual_mode(), None);
            assert_eq!(b.take_yank(), None);
            b.command("u");
            assert_eq!(b.text(), source);
            b.command("ctrl-r");
            assert_eq!(b.text(), expected);
        }
    }
}

#[test]
fn visual_s_matches_change_in_all_modes() {
    for mode in ["v", "V", "ctrl-v"] {
        let original = "abc\r\nx\r\n\r\nabc";
        let mut b = Buffer::new(original.into());
        b.command("l");
        b.command(mode);
        b.command("G");
        b.command("s");
        assert!(b.insert);
        b.splice(b.cursor..b.cursor, "NEW");
        b.cursor += 3;
        b.escape();
        let changed = b.text().to_owned();
        assert_ne!(changed, original);
        b.command("u");
        assert_eq!(b.text(), original);
        b.command("ctrl-r");
        assert_eq!(b.text(), changed);
        assert_eq!(
            changed,
            match mode {
                "v" => "aNEWbc",
                "V" => "NEW",
                _ => "NEWc\r\nNEW\r\nNEW\r\nNEWc",
            }
        );
    }
}

#[test]
fn visual_case_block_skips_short_rows_and_noop_retains_redo() {
    let mut b = Buffer::new("aB\nx\n\naß\n\tQ".into());
    b.command("l");
    b.command("ctrl-v");
    b.command("G");
    b.command("U");
    assert_eq!(b.text(), "aB\nx\n\naSS\n\tQ");
    b.command("u");
    b.command("V");
    b.command("u");
    assert_eq!(b.text(), "ab\nx\n\naß\n\tQ");
    b.command("u");
    b.command("v");
    b.command("u");
    b.command("ctrl-r");
    assert_eq!(b.text(), "ab\nx\n\naß\n\tQ");
}

#[test]
fn visual_case_preserves_reversed_ranges_endings_and_replacement_prefix() {
    for newline in ["\n", "\r\n"] {
        let original = format!("Ab{newline}Cİ{newline}Z");
        let mut b = Buffer::new(original.clone());
        b.command("j");
        b.command("$");
        b.command("v");
        b.command("g");
        b.command("g");
        b.command("u");
        assert_eq!(b.text(), format!("ab{newline}ci\u{307}{newline}Z"));
        assert_eq!(b.cursor, 0);
        b.command("u");
        assert_eq!(b.text(), original);
    }
    for replacement in ["U", "u", "s"] {
        let mut b = Buffer::new("ab".into());
        b.command("v");
        b.command("l");
        b.command("r");
        b.command(replacement);
        assert_eq!(b.text(), replacement.repeat(2));
        assert!(!b.insert);
    }
}

#[test]
fn visual_gq_joins_and_wraps_full_touched_rows_in_every_mode() {
    for newline in ["\n", "\r\n"] {
        for mode in ["v", "V", "ctrl-v"] {
            for reversed in [false, true] {
                let word = "a".repeat(38);
                let original = format!(
                    "outside{newline}  {word}  {word}{newline}  third   fourth{newline}outside"
                );
                let expected = format!(
                    "outside{newline}  {word} {word}{newline}  third fourth{newline}outside"
                );
                let mut b = Buffer::new(original.clone());
                b.command("j");
                if reversed {
                    b.command("j");
                }
                b.command("l");
                b.command(mode);
                b.command(if reversed { "k" } else { "j" });
                b.command("g");
                assert_eq!(b.status(), "g");
                assert_eq!(b.text(), original);
                b.command("q");
                assert_eq!(b.text(), expected);
                assert_eq!(b.cursor, "outside".len() + newline.len());
                assert_eq!(b.visual_mode(), None);
                assert_eq!(b.take_yank(), None);
                b.command("u");
                assert_eq!(b.text(), original);
                b.command("ctrl-r");
                assert_eq!(b.text(), expected);
            }
        }
    }
}

#[test]
fn visual_gq_preserves_blanks_indent_boundaries_and_final_separator() {
    for newline in ["\n", "\r\n"] {
        for final_separator in ["", newline] {
            let original = format!(
                "  one  two{newline}  three{newline} {newline}\t{newline}    four{newline}    five{newline}\tsix  seven{final_separator}"
            );
            let expected = format!(
                "  one two three{newline} {newline}\t{newline}    four five{newline}\tsix seven{final_separator}"
            );
            let mut b = Buffer::new(original.clone());
            b.command("V");
            b.command("G");
            b.command("g");
            b.command("q");
            assert_eq!(b.text(), expected);
            b.command("u");
            assert_eq!(b.text(), original);
        }
    }
}

#[test]
fn visual_gq_logical_width_exact_boundary_and_long_words() {
    let cases = [
        (
            format!("{} b c", "a".repeat(78)),
            format!("{} b\nc", "a".repeat(78)),
        ),
        (
            format!("\t{} b c", "a".repeat(74)),
            format!("\t{} b\n\tc", "a".repeat(74)),
        ),
        (
            format!("{} b", "e\u{301}😀".repeat(40)),
            format!("{}\nb", "e\u{301}😀".repeat(40)),
        ),
        (
            format!("{} short", "a".repeat(100)),
            format!("{}\nshort", "a".repeat(100)),
        ),
        (
            format!("{}one two", " ".repeat(80)),
            format!("{}one\n{}two", " ".repeat(80), " ".repeat(80)),
        ),
    ];
    for (original, expected) in cases {
        let mut b = Buffer::new(original);
        b.command("V");
        b.command("g");
        b.command("q");
        assert_eq!(b.text(), expected);
    }
}

#[test]
fn visual_gq_mixed_endings_use_document_newline_but_keep_final_separator() {
    let original = format!("{} b\r\nc d\nuntouched", "a".repeat(78));
    let mut b = Buffer::new(original.clone());
    b.command("V");
    b.command("j");
    b.command("g");
    b.command("q");
    assert_eq!(b.text(), format!("{} b\r\nc d\nuntouched", "a".repeat(78)));
    // already wrapped mixed separators must not create an undo step.
    assert!(b.undo.is_empty());
    let mut b = Buffer::new(format!("{}\r\nb c\nuntouched", "a".repeat(78)));
    b.command("V");
    b.command("j");
    b.command("g");
    b.command("q");
    assert_eq!(b.text(), format!("{} b\r\nc\nuntouched", "a".repeat(78)));
}

#[test]
fn visual_gq_noop_keeps_redo_and_prefixes_do_not_leak() {
    let mut b = Buffer::new("one two\nthree".into());
    b.command("x");
    b.command("u");
    b.command("V");
    b.command("g");
    b.command("q");
    assert_eq!(b.visual_mode(), None);
    b.command("ctrl-r");
    assert_eq!(b.text(), "ne two\nthree");
    for text in ["", "\n", " \t\r\n"] {
        let mut b = Buffer::new(text.into());
        b.command("V");
        b.command("G");
        b.command("g");
        b.command("q");
        assert_eq!(b.text(), text);
        assert!(b.undo.is_empty());
    }
    let mut b = Buffer::new("one\ntwo".into());
    b.command("V");
    b.command("g");
    b.command("x");
    assert_eq!(b.text(), "one\ntwo");
    b.command("g");
    b.command("escape");
    b.command("q");
    assert_eq!(b.text(), "one\ntwo");
    assert_eq!(b.visual_mode(), None);
    b.command("g");
    b.command("q");
    assert_eq!(b.text(), "one\ntwo");
}

#[test]
fn join_visual_full_rows_and_undo() {
    for nl in ["\n", "\r\n"] {
        for mode in ["v", "V", "ctrl-v"] {
            for reversed in [false, true] {
                let original = format!("outside{nl}  e\u{301}😀{nl}\tβ {nl}  end{nl}outside");
                let expected = format!("outside{nl}  e\u{301}😀 β end{nl}outside");
                let mut b = Buffer::new(original.clone());
                b.command("j");
                if reversed {
                    b.command("j");
                    b.command("j");
                }
                b.command("l");
                b.command(mode);
                b.command(if reversed { "k" } else { "j" });
                b.command(if reversed { "k" } else { "j" });
                assert!(b.is_visual_command("J"));
                b.command("J");
                assert_eq!(b.text(), expected);
                assert_eq!(b.cursor, "outside".len() + nl.len() + "  e\u{301}😀".len());
                assert_eq!(b.visual_mode(), None);
                assert_eq!(b.take_yank(), None);
                assert_eq!(b.undo.len(), 1);
                b.command("u");
                assert_eq!(b.text(), original);
                b.command("ctrl-r");
                assert_eq!(b.text(), expected);
            }
        }
    }
}

#[test]
fn join_cursor_stays_on_new_grapheme_boundary() {
    for mode in ["", "v", "V", "ctrl-v"] {
        let mut b = Buffer::new("a \n\u{301}b".into());
        if !mode.is_empty() {
            b.command(mode);
            b.command("j");
        }
        let original_cursor = b.cursor;
        b.command("J");
        assert_eq!(b.text(), "a \u{301}b");
        assert_eq!(b.cursor, 1);
        b.command("u");
        assert_eq!(b.text(), "a \n\u{301}b");
        assert_eq!(b.cursor, original_cursor);
        b.command("ctrl-r");
        assert_eq!(b.cursor, 1);
        b.command("x");
        assert_eq!(b.text(), "ab");
    }
}

#[test]
fn join_normal_counts_whitespace_and_noop_redo() {
    for (original, expected) in [
        ("a\n  b", "a b"),
        ("a \n\tb", "a b"),
        ("\n b", "b"),
        ("a\n", "a"),
        ("😀\r\n β\n c", "😀 β c"),
    ] {
        let mut b = Buffer::new(original.into());
        b.command("3");
        b.command("J");
        assert_eq!(b.text(), expected);
        b.command("u");
        assert_eq!(b.text(), original);
    }
    let mut b = Buffer::new("a\nb\nc".into());
    b.command("J");
    assert_eq!(b.text(), "a b\nc");
    for text in ["", "abc", "one\nlast"] {
        for mode in ["v", "V", "ctrl-v", ""] {
            let mut b = Buffer::new(text.into());
            b.command("G");
            if !mode.is_empty() {
                b.command(mode);
            }
            b.command("J");
            assert_eq!(b.text(), text);
            assert_eq!(b.visual_mode(), None);
            assert!(b.undo.is_empty());
        }
    }
    for mode in ["v", "V", "ctrl-v", ""] {
        let mut b = Buffer::new("abc".into());
        b.command("x");
        b.command("u");
        if !mode.is_empty() {
            b.command(mode);
        }
        b.command("J");
        assert_eq!(b.visual_mode(), None);
        b.command("ctrl-r");
        assert_eq!(b.text(), "bc");
    }
}
