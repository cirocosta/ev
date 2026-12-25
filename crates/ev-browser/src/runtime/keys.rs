//! Parsing a key chord such as `Shift+a` into what a key event carries.
use crate::{Result, err};

pub(super) struct KeyInput {
    pub(super) key: String,
    pub(super) code: String,
    pub(super) virtual_key: u32,
    pub(super) text: String,
    pub(super) modifiers: u32,
}

/// The symbol keys of a US keyboard, and the digits that type a symbol with
/// Shift: the `code`, its virtual key, and what it types without and with
/// Shift.
const SYMBOLS: [(&str, u32, char, char); 21] = [
    ("Backquote", 192, '`', '~'),
    ("Digit1", 49, '1', '!'),
    ("Digit2", 50, '2', '@'),
    ("Digit3", 51, '3', '#'),
    ("Digit4", 52, '4', '$'),
    ("Digit5", 53, '5', '%'),
    ("Digit6", 54, '6', '^'),
    ("Digit7", 55, '7', '&'),
    ("Digit8", 56, '8', '*'),
    ("Digit9", 57, '9', '('),
    ("Digit0", 48, '0', ')'),
    ("Minus", 189, '-', '_'),
    ("Equal", 187, '=', '+'),
    ("BracketLeft", 219, '[', '{'),
    ("BracketRight", 221, ']', '}'),
    ("Backslash", 220, '\\', '|'),
    ("Semicolon", 186, ';', ':'),
    ("Quote", 222, '\'', '"'),
    ("Comma", 188, ',', '<'),
    ("Period", 190, '.', '>'),
    ("Slash", 191, '/', '?'),
];

pub(super) fn parse_key(text: &str) -> Result<KeyInput> {
    let mut modifiers = 0u32;
    // the last `+` is the key itself in `+` and `Control++`.
    let (held, key) = match text.strip_suffix('+') {
        Some(held) if held.is_empty() || held.ends_with('+') => (held, "+"),
        _ => text
            .rfind('+')
            .map_or(("", text), |at| (&text[..=at], &text[at + 1..])),
    };
    for modifier in held.split_terminator('+') {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "control" | "ctrl" => 2,
            "meta" | "command" | "cmd" => 4,
            "shift" => 8,
            _ => return Err(err("unknown key modifier")),
        };
    }
    // CDP expects the standard DOM key name, even for an accepted alias.
    let key = if key == "Esc" { "Escape" } else { key };
    let (code, virtual_key, printable) = match key {
        "Enter" => ("Enter".to_string(), 13, "\r".to_string()),
        "Tab" => ("Tab".into(), 9, String::new()),
        "Escape" => ("Escape".into(), 27, String::new()),
        "Backspace" => ("Backspace".into(), 8, String::new()),
        "Insert" => ("Insert".into(), 45, String::new()),
        "Delete" => ("Delete".into(), 46, String::new()),
        "ArrowLeft" => ("ArrowLeft".into(), 37, String::new()),
        "ArrowUp" => ("ArrowUp".into(), 38, String::new()),
        "ArrowRight" => ("ArrowRight".into(), 39, String::new()),
        "ArrowDown" => ("ArrowDown".into(), 40, String::new()),
        "Home" => ("Home".into(), 36, String::new()),
        "End" => ("End".into(), 35, String::new()),
        "PageUp" => ("PageUp".into(), 33, String::new()),
        "PageDown" => ("PageDown".into(), 34, String::new()),
        "Space" => ("Space".into(), 32, " ".into()),
        key if key.chars().count() == 1 => {
            let ch = key.chars().next().expect("one char");
            let symbol = SYMBOLS
                .iter()
                .find(|(_, _, plain, shifted)| ch == *plain || ch == *shifted);
            if let Some(&(code, virtual_key, _, shifted)) = symbol {
                let ch = if modifiers & 8 == 0 { ch } else { shifted };
                (code.into(), virtual_key, ch.to_string())
            } else if ch.is_ascii_alphabetic() {
                let upper = ch.to_ascii_uppercase();
                (format!("Key{upper}"), u32::from(upper), key.into())
            } else {
                (String::new(), 0, key.into())
            }
        }
        _ => {
            return Err(err(
                "unsupported key; use Enter, Tab, Escape, arrows or one character",
            ));
        }
    };
    let mut key = if key == "Space" || key.chars().count() == 1 {
        printable.clone()
    } else {
        key.to_string()
    };
    let mut printable = printable;
    if modifiers & 8 != 0 && key.chars().count() == 1 {
        key = key.to_uppercase();
        printable.clone_from(&key);
    }
    if modifiers.trailing_zeros() < 3 {
        printable.clear();
    }
    Ok(KeyInput {
        key,
        code,
        virtual_key,
        text: printable,
        modifiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_chords_preserve_shift_digits_and_unicode() {
        let key = parse_key("Shift+a").unwrap();
        assert_eq!(key.key, "A");
        assert_eq!(key.text, "A");
        assert_eq!(key.code, "KeyA");
        let key = parse_key("Control+1").unwrap();
        assert_eq!(key.code, "Digit1");
        assert_eq!(key.text, "");
        let key = parse_key("é").unwrap();
        assert_eq!(key.text, "é");
        assert_eq!(key.code, "");
        assert_eq!(key.virtual_key, 0);
        assert_eq!(parse_key("Space").unwrap().key, " ");
        assert_eq!(parse_key("Insert").unwrap().virtual_key, 45);
        for (chord, modifiers) in [("Esc", 0), ("Escape", 0), ("Control+Esc", 2)] {
            let key = parse_key(chord).unwrap();
            assert_eq!(
                (
                    &*key.key,
                    &*key.code,
                    key.virtual_key,
                    key.text.is_empty(),
                    key.modifiers
                ),
                ("Escape", "Escape", 27, true, modifiers),
                "{chord}"
            );
        }
    }

    #[test]
    fn symbols_are_keys_of_a_us_keyboard() {
        for (text, key, code, virtual_key, typed, modifiers) in [
            ("/", "/", "Slash", 191, "/", 0),
            ("Control+/", "/", "Slash", 191, "", 2),
            ("Shift+/", "?", "Slash", 191, "?", 8),
            ("?", "?", "Slash", 191, "?", 0),
            ("Shift+?", "?", "Slash", 191, "?", 8),
            ("Shift+1", "!", "Digit1", 49, "!", 8),
            ("Meta+[", "[", "BracketLeft", 219, "", 4),
            ("-", "-", "Minus", 189, "-", 0),
        ] {
            let input = parse_key(text).unwrap();
            assert_eq!(
                (&*input.key, &*input.code, input.virtual_key, &*input.text),
                (key, code, virtual_key, typed),
                "{text}"
            );
            assert_eq!(input.modifiers, modifiers, "{text}");
        }
    }

    #[test]
    fn a_plus_is_a_key_after_its_separator() {
        for (text, modifiers) in [("+", 0), ("Control++", 2), ("Control+Shift++", 10)] {
            let input = parse_key(text).unwrap_or_else(|_| panic!("{text} is a key"));
            assert_eq!(
                (&*input.key, &*input.code, input.modifiers),
                ("+", "Equal", modifiers),
                "{text}"
            );
        }
        for text in ["", "Control+", "Shift", "x+a"] {
            assert!(parse_key(text).is_err(), "{text}");
        }
    }
}
