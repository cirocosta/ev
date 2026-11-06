use super::*;

fn keys(b: &mut Buffer, commands: &str) {
    for key in commands.graphemes(true) {
        b.command(key);
    }
}

#[test]
fn replace_normal_and_visual_are_one_undo() {
    for commands in ["rx", "vrx", "vlrx", "3rx"] {
        let mut b = Buffer::new("abcd".into());
        keys(&mut b, commands);
        let expected = match commands {
            "vlrx" => "xxcd",
            "3rx" => "xxxd",
            _ => "xbcd",
        };
        assert_eq!(b.text(), expected, "{commands}");
        assert!(!b.insert);
        assert_eq!(b.visual_mode(), None);
        b.undo(false);
        assert_eq!(b.text(), "abcd");
        b.undo(true);
        assert_eq!(b.text(), expected);
    }
}

#[test]
fn operators_compose_with_counts_and_motions() {
    for (commands, expected) in [
        ("dw", "two three four five six seven"),
        ("2d2w", "five six seven"),
        ("de", " two three four five six seven"),
        ("wdb", "two three four five six seven"),
        ("$dh", "one two three four five six sevn"),
        ("d$", ""),
    ] {
        let mut b = Buffer::new("one two three four five six seven".into());
        keys(&mut b, commands);
        assert_eq!(b.text(), expected, "{commands}");
        b.undo(false);
        assert_eq!(b.text(), "one two three four five six seven");
    }
}

#[test]
fn change_word_keeps_trailing_space_and_groups_typing() {
    let mut b = Buffer::new("one two".into());
    keys(&mut b, "cw");
    assert!(b.insert);
    b.splice(b.cursor..b.cursor, "new");
    b.cursor += 3;
    b.escape();
    assert_eq!(b.text(), "new two");
    b.undo(false);
    assert_eq!(b.text(), "one two");
}

#[test]
fn replace_preserves_unicode_clusters_and_line_endings() {
    for newline in ["\n", "\r\n"] {
        let original = format!("e\u{301}😀{newline}ab{newline}");
        let mut b = Buffer::new(original.clone());
        keys(&mut b, "Vjré");
        assert_eq!(b.text(), format!("éé{newline}éé{newline}"));
        b.undo(false);
        assert_eq!(b.text(), original);
    }
}

#[test]
fn replace_cancels_and_rejects_counts_that_cross_a_line() {
    let mut b = Buffer::new("abc\ndef".into());
    keys(&mut b, "4rx");
    assert_eq!(b.text(), "abc\ndef");
    keys(&mut b, "vr");
    b.command("escape");
    assert_eq!(b.text(), "abc\ndef");
    assert_eq!(b.status(), "");
    assert_eq!(b.visual_mode(), None);
}

#[test]
fn line_operators_keep_crlf_and_change_is_one_step() {
    for newline in ["\n", "\r\n"] {
        let original = format!("one{newline}two{newline}three");
        let mut b = Buffer::new(original.clone());
        keys(&mut b, "j2dd");
        assert_eq!(b.text(), "one");
        b.undo(false);
        assert_eq!(b.text(), original);
        keys(&mut b, "gg2cc");
        assert!(b.insert);
        b.splice(b.cursor..b.cursor, "new");
        b.cursor += 3;
        b.escape();
        assert_eq!(b.text(), format!("new{newline}three"));
        b.undo(false);
        assert_eq!(b.text(), original);
    }
}

#[test]
fn word_operators_stop_at_line_end_and_change_single_letters() {
    for (text, commands, expected) in [
        ("one\ntwo", "dw", "\ntwo"),
        ("one\n  two", "dw", "\n  two"),
        ("a b", "cw", " b"),
        ("one two", "llcw", "on two"),
        ("one two", "c2w", ""),
        ("a\n", "jecw", "a\n"),
        ("a\n", "je", "a\n"),
    ] {
        let mut b = Buffer::new(text.into());
        keys(&mut b, commands);
        assert_eq!(b.text(), expected, "{commands} on {text:?}");
    }
}

#[test]
fn counts_target_rows_and_preserve_zero_motion() {
    let mut b = Buffer::new("  abc\ndef\nghi\njkl".into());
    keys(&mut b, "3G");
    assert_eq!(b.cursor, 10);
    keys(&mut b, "2gg");
    assert_eq!(b.cursor, 6);
    keys(&mut b, "gg^2l");
    assert_eq!(b.cursor, 4);
    keys(&mut b, "d0");
    assert_eq!(b.text(), "c\ndef\nghi\njkl");
    b.undo(false);
    keys(&mut b, "ggd2$");
    assert_eq!(b.text(), "  \nghi\njkl");
}

#[test]
fn cancelled_and_invalid_prefixes_do_not_leak() {
    for prefix in ["2", "2d", "d2", "g", "3r"] {
        let mut b = Buffer::new("abc\ndef".into());
        keys(&mut b, prefix);
        b.command("escape");
        keys(&mut b, "x");
        assert_eq!(b.text(), "bc\ndef", "{prefix}");
    }
    for invalid in ["dz", "2gz", "d2z"] {
        let mut b = Buffer::new("abc".into());
        keys(&mut b, invalid);
        assert_eq!(b.status(), "");
        keys(&mut b, "x");
        assert_eq!(b.text(), "bc", "{invalid}");
    }
}

#[test]
fn replacement_block_skips_short_rows_and_keeps_undo_small() {
    let original = "abc\na\n\nabc";
    let mut b = Buffer::new(original.into());
    keys(&mut b, "l");
    b.command("ctrl-v");
    keys(&mut b, "3jrx");
    assert_eq!(b.text(), "axc\na\n\naxc");
    assert_eq!(b.cursor, 1);
    b.undo(false);
    assert_eq!(b.text(), original);
    b.undo(true);
    assert_eq!(b.text(), "axc\na\n\naxc");
}

#[test]
fn replacement_with_combining_grapheme_and_noop_retains_redo() {
    let mut b = Buffer::new("abc".into());
    keys(&mut b, "r😀");
    assert_eq!(b.text(), "😀bc");
    keys(&mut b, "u");
    keys(&mut b, "ra");
    b.command("ctrl-r");
    assert_eq!(b.text(), "😀bc");
    keys(&mut b, "u");
    b.command("r");
    b.command("e\u{301}");
    assert_eq!(b.text(), "e\u{301}bc");
}

#[test]
fn aliases_use_the_same_edit_transactions() {
    for (commands, position) in [("I", 2), ("A", 5)] {
        let mut b = Buffer::new("  abc".into());
        keys(&mut b, commands);
        assert!(b.insert);
        assert_eq!(b.cursor, position);
    }
    for (commands, expected, inserting) in [
        ("lD", "a", false),
        ("lC", "a", true),
        ("2s", "c", true),
        ("S", "", true),
    ] {
        let mut b = Buffer::new("abc".into());
        keys(&mut b, commands);
        assert_eq!(b.text(), expected);
        assert_eq!(b.insert, inserting);
        b.escape();
        b.undo(false);
        assert_eq!(b.text(), "abc");
    }
}

#[test]
fn yanks_capture_text_before_final_line_delete_adjustment() {
    for commands in ["Gyy", "Gdd", "Gcc"] {
        let mut b = Buffer::new("one\r\ntwo".into());
        keys(&mut b, commands);
        assert_eq!(b.take_yank().as_deref(), Some("two"));
        assert_eq!(b.take_yank(), None);
    }
}

#[test]
fn edge_operators_do_not_delete_an_unreachable_line() {
    for (commands, expected) in [("dk", "abc\ndef"), ("Gdj", "abc\ndef"), ("$dl", "ab\ndef")] {
        let mut b = Buffer::new("abc\ndef".into());
        keys(&mut b, commands);
        assert_eq!(b.text(), expected, "{commands}");
    }
}

#[test]
fn counted_change_word_includes_single_character_words() {
    for commands in ["2cw", "c2w"] {
        let mut b = Buffer::new("a b c".into());
        keys(&mut b, commands);
        assert_eq!(b.text(), " c", "{commands}");
        assert!(b.insert);
        assert_eq!(b.take_yank().as_deref(), Some("a b"));
    }
    let mut b = Buffer::new("one two three".into());
    keys(&mut b, "ll2cw");
    assert_eq!(b.text(), "on three");
}

#[test]
fn block_replace_preserves_unselected_tab_columns() {
    for (start, expected) in [("", "xbcd\nx   Z\nxbcd"), ("l", "axcd\n x  Z\naxcd")] {
        let mut b = Buffer::new("abcd\n\tZ\nabcd".into());
        keys(&mut b, start);
        b.command("ctrl-v");
        keys(&mut b, "jjrx");
        assert_eq!(b.text(), expected);
        b.undo(false);
        assert_eq!(b.text(), "abcd\n\tZ\nabcd");
        b.undo(true);
        assert_eq!(b.text(), expected);
    }
}

#[test]
fn noop_counted_replace_moves_cursor_without_touching_redo() {
    let mut b = Buffer::new("aaa".into());
    keys(&mut b, "rxu");
    let revision = b.revision();
    keys(&mut b, "3ra");
    assert_eq!(b.cursor, 2);
    assert_eq!(b.revision(), revision);
    assert!(b.undo.is_empty());
    b.command("ctrl-r");
    assert_eq!(b.text(), "xaa");
}

#[test]
fn empty_operator_ranges_do_not_yank() {
    for commands in ["dh", "d0", "y0", "c0"] {
        let mut b = Buffer::new("abc".into());
        keys(&mut b, commands);
        assert_eq!(b.take_yank(), None, "{commands}");
        assert_eq!(b.text(), "abc");
    }
}

#[test]
fn ex_quit_aliases_emit_existing_intents_without_editing() {
    for (input, expected) in [
        (":x", FileEditorEvent::SaveAndQuit),
        (":exit", FileEditorEvent::SaveAndQuit),
        (":quit", FileEditorEvent::Quit),
        (":quit!", FileEditorEvent::ForceQuit),
        (":wq!", FileEditorEvent::SaveAndQuit),
        (":w", FileEditorEvent::Save),
        (":q", FileEditorEvent::Quit),
        (":q!", FileEditorEvent::ForceQuit),
        (":wq", FileEditorEvent::SaveAndQuit),
    ] {
        for dirty in [false, true] {
            let mut b = Buffer::new("abc".into());
            if dirty {
                keys(&mut b, "rx");
            }
            let text = b.text().to_owned();
            let revision = b.revision();
            for key in input.graphemes(true) {
                assert_eq!(b.command(key), None, "{input} before enter");
            }
            assert_eq!(b.command("enter"), Some(expected), "{input}, dirty={dirty}");
            assert_eq!(b.status(), "");
            assert_eq!(b.text(), text);
            assert_eq!(b.revision(), revision);
            // the ex command is gone; a fresh normal Enter is the save mapping.
            assert_eq!(b.command("enter"), Some(FileEditorEvent::Save));
        }
    }
}

#[test]
fn ex_quit_aliases_can_be_cancelled_corrected_and_reject_suffixes() {
    let mut b = Buffer::new("abc".into());
    keys(&mut b, ":exit");
    b.command("escape");
    assert_eq!(b.command("enter"), Some(FileEditorEvent::Save));
    keys(&mut b, ":quit!");
    b.command("backspace");
    assert_eq!(b.command("enter"), Some(FileEditorEvent::Quit));
    for input in [":exit!", ":xx", ":quitnow", ":wq!!"] {
        keys(&mut b, input);
        assert_eq!(b.command("enter"), None, "{input}");
        assert_eq!(b.status(), "");
    }
    assert_eq!(b.text(), "abc");
}
