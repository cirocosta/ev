//! keystrokes to the bytes a shell expects.
//!
//! the mapping is the conventional xterm one: printable text as itself with
//! `alt` as an escape prefix, control characters for `ctrl` letters, and the
//! `ESC [ ...` forms for the editing keys, which switch to `ESC O ...` for the
//! arrows and home/end while the application cursor mode is set.
//!
//! the kitty keyboard protocol modes (`DISAMBIGUATE_ESC_CODES` and friends) are
//! tracked by the terminal but not encoded here: legacy encoding is what every
//! shell and full-screen program still understands.

use alacritty_terminal::term::TermMode;
use ev_gui::Keystroke;

/// Which form the editing keys take, decided by modes the program sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub application_cursor: bool,
    pub application_keypad: bool,
}

impl Keys {
    pub fn from_mode(mode: TermMode) -> Self {
        Self {
            application_cursor: mode.contains(TermMode::APP_CURSOR),
            application_keypad: mode.contains(TermMode::APP_KEYPAD),
        }
    }
}

/// bytes for one keystroke, or none when the viewer keeps it.
pub fn encode(keystroke: &Keystroke, keys: Keys) -> Option<Vec<u8>> {
    let modifiers = keystroke.modifiers;
    // command combinations belong to the viewer's menus and actions.
    if modifiers.platform {
        return None;
    }
    // modifiers as the `1;N` parameter counts them, with one meaning none.
    let alt = modifiers.alt;
    let count = 1 + u8::from(modifiers.shift) + 2 * u8::from(alt) + 4 * u8::from(modifiers.control);

    let name = keystroke.key.as_str();
    let plain = match name {
        "enter" => Some("\r"),
        "tab" if modifiers.shift => Some("\x1b[Z"),
        "tab" => Some("\t"),
        "backspace" => Some("\x7f"),
        "escape" => Some("\x1b"),
        "space" if modifiers.control => Some("\x00"),
        "space" => Some(" "),
        _ => None,
    };
    if let Some(plain) = plain {
        return Some(prefixed(plain, alt));
    }

    if let Some(sequence) = editing(name, count, keys) {
        return Some(sequence);
    }

    let text = typed(keystroke)?;
    if modifiers.control {
        return Some(control(text));
    }
    Some(prefixed(&text, alt))
}

// the escape prefix that makes `alt` a meta key.
fn prefixed(text: &str, alt: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 1);
    if alt {
        bytes.push(0x1b);
    }
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

// the character the keystroke would type, before any meta encoding.
fn typed(keystroke: &Keystroke) -> Option<String> {
    // a text key is one character. anything else is a named key whose
    // meaning was already handled above, or one this encoder does not know.
    let key = single(&keystroke.key)?;
    // alt rewrites the typed character on many layouts (option-s is max), so the
    // physical key is what meta combinations have always been built from.
    if keystroke.modifiers.alt {
        return Some(key);
    }
    Some(
        keystroke
            .key_char
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or(key),
    )
}

fn single(key: &str) -> Option<String> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c.to_string()),
        _ => None,
    }
}

// ctrl folds a character into the control range, leaving everything else alone.
fn control(text: String) -> Vec<u8> {
    let mut chars = text.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let byte = match c {
            'a'..='z' => Some(c as u8 - b'a' + 0x01),
            'A'..='Z' => Some(c as u8 - b'A' + 0x01),
            '@' | ' ' | '2' => Some(0x00),
            '[' | '3' => Some(0x1b),
            '\\' | '4' => Some(0x1c),
            ']' | '5' => Some(0x1d),
            '^' | '6' => Some(0x1e),
            '_' | '7' => Some(0x1f),
            '?' | '8' => Some(0x7f),
            c if c.is_ascii() => Some(c as u8),
            _ => None,
        };
        if let Some(byte) = byte {
            return vec![byte];
        }
    }
    text.into_bytes()
}

// cursor, paging, and function keys, with the modifier parameter when present.
fn editing(name: &str, count: u8, keys: Keys) -> Option<Vec<u8>> {
    let letter = match name {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(letter) = letter {
        let introductory = if keys.application_cursor { 'O' } else { '[' };
        return Some(if count == 1 {
            format!("\x1b{introductory}{letter}").into_bytes()
        } else {
            // the modified form is always the csi one.
            format!("\x1b[1;{count}{letter}").into_bytes()
        });
    }

    let number: u8 = match name {
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "f1" => 11,
        "f2" => 12,
        "f3" => 13,
        "f4" => 14,
        "f5" => 15,
        "f6" => 17,
        "f7" => 18,
        "f8" => 19,
        "f9" => 20,
        "f10" => 21,
        "f11" => 23,
        "f12" => 24,
        _ => return None,
    };
    // f1..f4 have a short form of their own while nothing is held.
    if (11..=14).contains(&number) && count == 1 {
        let letter = (b'P' + (number - 11)) as char;
        return Some(format!("\x1bO{letter}").into_bytes());
    }
    Some(if count == 1 {
        format!("\x1b[{number}~").into_bytes()
    } else {
        format!("\x1b[{number};{count}~").into_bytes()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::Modifiers;

    fn key(name: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: name.to_owned(),
            key_char: Some(name.to_owned()),
        }
    }

    fn with(mut keystroke: Keystroke, alt: bool, control: bool, shift: bool) -> Keystroke {
        keystroke.modifiers.alt = alt;
        keystroke.modifiers.control = control;
        keystroke.modifiers.shift = shift;
        keystroke
    }

    fn out(keystroke: &Keystroke) -> String {
        let bytes = encode(keystroke, Keys::default()).expect("a shell byte");
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[test]
    fn printable_text_is_itself() {
        assert_eq!(out(&key("a")), "a");
        assert_eq!(out(&key("é")), "é");
    }

    #[test]
    fn alt_prefixes_an_escape_from_the_physical_key() {
        let mut s = key("s");
        s.key_char = Some("ß".into());
        assert_eq!(out(&with(s, true, false, false)), "\x1bs");
    }

    #[test]
    fn control_letters_fold_into_the_control_range() {
        assert_eq!(out(&with(key("c"), false, true, false)), "\x03");
        assert_eq!(out(&with(key("d"), false, true, false)), "\x04");
        assert_eq!(out(&with(key("["), false, true, false)), "\x1b");
        assert_eq!(out(&with(key("space"), false, true, false)), "\0");
    }

    #[test]
    fn editing_keys_follow_the_cursor_mode() {
        let normal = Keys::default();
        let application = Keys {
            application_cursor: true,
            application_keypad: true,
        };
        let bytes = |k: &Keystroke, keys: Keys| {
            String::from_utf8_lossy(&encode(k, keys).unwrap()).into_owned()
        };
        assert_eq!(bytes(&key("up"), normal), "\x1b[A");
        assert_eq!(bytes(&key("up"), application), "\x1bOA");
        assert_eq!(bytes(&key("home"), application), "\x1bOH");
        assert_eq!(bytes(&key("delete"), normal), "\x1b[3~");
        assert_eq!(bytes(&key("f5"), normal), "\x1b[15~");
        assert_eq!(bytes(&key("f1"), normal), "\x1bOP");
        assert_eq!(
            bytes(&with(key("right"), false, true, false), normal),
            "\x1b[1;5C"
        );
        assert_eq!(
            bytes(&with(key("tab"), false, false, true), normal),
            "\x1b[Z"
        );
        assert_eq!(
            bytes(&with(key("tab"), true, false, false), normal),
            "\x1b\t"
        );
    }

    #[test]
    fn command_combinations_stay_with_the_viewer() {
        let mut s = key("c");
        s.modifiers.platform = true;
        assert!(encode(&s, Keys::default()).is_none());
    }

    #[test]
    fn function_keys_reachable_names_only() {
        assert!(encode(&key("unidentified"), Keys::default()).is_none());
        // the arrow keys carry the function flag on macOS and must still encode.
        let mut s = key("left");
        s.modifiers.function = true;
        assert_eq!(out(&s), "\x1b[D");
    }
}
