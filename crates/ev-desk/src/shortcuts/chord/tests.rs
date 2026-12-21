use super::*;

fn parse(text: &str) -> Chord {
    Chord::parse(text).unwrap_or_else(|error| panic!("{text}: {error}"))
}

#[test]
fn parses_the_file_form_and_writes_it_back() {
    for text in [
        "cmd-q",
        "cmd-shift-p",
        "ctrl-alt-left",
        "ctrl-`",
        "cmd-,",
        "alt-cmd-=",
        "alt-cmd--",
        "alt-cmd-]",
        "ctrl-alt-cmd-right",
        "enter",
        "escape",
        "shift-enter",
        "f5",
        "cmd-1",
        "cmd-shift-[",
        "fn-f1",
    ] {
        assert_eq!(parse(text).canonical(), text);
    }
}

#[test]
fn modifier_order_and_aliases_are_normalized() {
    assert_eq!(parse("shift-cmd-K").canonical(), "cmd-shift-k");
    assert_eq!(parse("Option-Command-Left").canonical(), "alt-cmd-left");
    assert_eq!(
        parse("control-alt-shift-super-x").canonical(),
        "ctrl-alt-cmd-shift-x"
    );
    assert_eq!(parse("cmd-alt-shift-left"), parse("shift-alt-cmd-left"));
    assert_eq!(parse("esc").canonical(), "escape");
    assert_eq!(parse("cmd-return").canonical(), "cmd-enter");
    assert_eq!(parse("  cmd-k  ").canonical(), "cmd-k");
    assert_eq!(parse("cmd-p"), parse("CMD-P"));
}

#[test]
fn the_dash_and_modifier_named_keys_parse() {
    let minus = parse("cmd--");
    assert_eq!(minus.key, Key::Char('-'));
    assert!(minus.modifiers.cmd);
    assert_eq!(parse("-").key, Key::Char('-'));
    assert_eq!(parse("cmd-alt--").key, Key::Char('-'));
}

#[test]
fn errors_carry_the_user_facing_text() {
    assert_eq!(
        Chord::parse("cmd-k cmd-s"),
        Err(ChordError::NotOneKeystroke)
    );
    assert_eq!(Chord::parse(""), Err(ChordError::NotOneKeystroke));
    assert_eq!(Chord::parse("cmd-shift"), Err(ChordError::OnlyModifiers));
    assert_eq!(Chord::parse("ctrl"), Err(ChordError::OnlyModifiers));
    assert_eq!(
        Chord::parse("cmd-"),
        Err(ChordError::UnknownKey("cmd-".into()))
    );
    assert_eq!(
        Chord::parse("cmd-f13"),
        Err(ChordError::UnknownKey("f13".into()))
    );
    assert_eq!(
        Chord::parse("cmd-ab"),
        Err(ChordError::UnknownKey("ab".into()))
    );
    assert_eq!(
        ChordError::NotOneKeystroke.to_string(),
        "Use one keystroke, not a chord."
    );
    assert_eq!(
        ChordError::OnlyModifiers.to_string(),
        "Press a key, not only a modifier."
    );
}

#[test]
fn words_and_symbols_match_the_documented_names() {
    // file form, words, apple's symbols
    for (text, words, symbols) in [
        ("cmd-shift-c", "Cmd-Shift-C", "⇧⌘C"),
        ("cmd-alt-shift-r", "Cmd-Alt-Shift-R", "⌥⇧⌘R"),
        ("ctrl-alt-cmd-right", "Cmd-Ctrl-Alt-Right", "⌃⌥⌘→"),
        (
            "fn-ctrl-alt-cmd-shift-a",
            "Fn-Cmd-Ctrl-Alt-Shift-A",
            "fn⌃⌥⇧⌘A",
        ),
        ("ctrl-`", "Ctrl-`", "⌃`"),
        ("cmd-,", "Cmd-,", "⌘,"),
        ("escape", "Esc", "⎋"),
        ("cmd-enter", "Cmd-Enter", "⌘↩"),
        ("shift-tab", "Shift-Tab", "⇧⇥"),
        ("cmd-backspace", "Cmd-Backspace", "⌘⌫"),
        ("delete", "Delete", "⌦"),
        ("alt-up", "Alt-Up", "⌥↑"),
        ("alt-down", "Alt-Down", "⌥↓"),
        ("cmd-left", "Cmd-Left", "⌘←"),
        ("home", "Home", "↖"),
        ("end", "End", "↘"),
        ("pageup", "PageUp", "⇞"),
        ("cmd-pagedown", "Cmd-PageDown", "⌘⇟"),
        ("cmd-alt-=", "Cmd-Alt-=", "⌥⌘="),
        ("alt-space", "Alt-Space", "⌥Space"),
        ("f12", "F12", "F12"),
    ] {
        let chord = parse(text);
        assert_eq!(chord.words(), words, "{text}");
        assert_eq!(chord.symbols(), symbols, "{text}");
        let shown = if cfg!(target_os = "macos") {
            symbols
        } else {
            words
        };
        assert_eq!(chord.to_string(), shown, "{text}");
    }
}

#[test]
fn physical_keys_map_to_us_characters() {
    assert_eq!(
        Physical::from_code("KeyK").map(Physical::us_char),
        Some('k')
    );
    assert_eq!(
        Physical::from_code("Digit7").map(Physical::us_char),
        Some('7')
    );
    assert_eq!(
        Physical::from_code("BracketLeft").map(Physical::us_char),
        Some('[')
    );
    assert_eq!(
        Physical::from_code("Backquote").map(Physical::us_char),
        Some('`')
    );
    for bad in [
        "", "Key", "Keyk", "KeyKK", "Digit10", "Digitx", "Enter", "F1",
    ] {
        assert_eq!(Physical::from_code(bad), None, "{bad}");
    }
}

fn mods(cmd: bool, shift: bool) -> Modifiers {
    Modifiers {
        cmd,
        shift,
        ..Modifiers::NONE
    }
}

#[test]
fn candidates_cover_layouts_and_shift_folding() {
    let candidates = |event: KeyEvent| event.candidates().into_iter().flatten().collect::<Vec<_>>();
    // a Cyrillic layout: Cmd-K types 'к' but the key is physical K.
    let cyrillic = KeyEvent {
        modifiers: mods(true, false),
        character: Some('к'),
        physical: Physical::from_code("KeyK"),
        ..KeyEvent::default()
    };
    assert_eq!(
        candidates(cyrillic),
        [Chord::char(mods(true, false), 'к'), parse("cmd-k")]
    );
    // upper case from caps lock still finds the lowercase binding.
    let caps = KeyEvent {
        modifiers: mods(true, false),
        character: Some('K'),
        physical: Physical::from_code("KeyK"),
        ..KeyEvent::default()
    };
    assert_eq!(candidates(caps), [parse("cmd-k")]);
    // Cmd-Shift-] types '}' on a US layout.
    let brace = KeyEvent {
        modifiers: mods(true, true),
        character: Some('}'),
        physical: Physical::from_code("BracketRight"),
        ..KeyEvent::default()
    };
    let symbols = [parse("cmd-shift-}"), parse("cmd-shift-]"), parse("cmd-}")];
    assert_eq!(candidates(brace), symbols);
    let named = KeyEvent {
        named: Some(Named::Enter),
        ..brace
    };
    assert_eq!(
        candidates(named),
        [parse("cmd-shift-enter"), symbols[0], symbols[1], symbols[2]]
    );
    // shift stays for letters: Cmd-Shift-K is not Cmd-K.
    let shifted = KeyEvent {
        modifiers: mods(true, true),
        character: Some('K'),
        ..KeyEvent::default()
    };
    assert_eq!(candidates(shifted), [parse("cmd-shift-k")]);
}
