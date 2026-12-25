//! Legacy xterm input encoding, evaluated against the owner's modes.
use super::Key;
impl Key {
    pub fn encode(&self, application_cursor: bool, application_keypad: bool) -> Option<Vec<u8>> {
        let alt = self.modifiers & 2 != 0;
        let control = self.modifiers & 4 != 0;
        let shift = self.modifiers & 1 != 0;
        let plain = match self.name.as_str() {
            "enter" => Some("\r"),
            "tab" if shift => Some("\x1b[Z"),
            "tab" => Some("\t"),
            "backspace" => Some("\x7f"),
            "escape" => Some("\x1b"),
            "space" if control => Some("\0"),
            "space" => Some(" "),
            _ => None,
        };
        if let Some(plain) = plain {
            return Some(prefixed(plain, alt));
        }
        if application_keypad && !control && !alt && !shift {
            let last = match self.name.as_str() {
                "keypad0" => Some('p'),
                "keypad1" => Some('q'),
                "keypad2" => Some('r'),
                "keypad3" => Some('s'),
                "keypad4" => Some('t'),
                "keypad5" => Some('u'),
                "keypad6" => Some('v'),
                "keypad7" => Some('w'),
                "keypad8" => Some('x'),
                "keypad9" => Some('y'),
                "keypadenter" => Some('M'),
                "keypaddecimal" => Some('n'),
                "keypadadd" => Some('k'),
                "keypadsubtract" => Some('m'),
                "keypadmultiply" => Some('j'),
                "keypaddivide" => Some('o'),
                _ => None,
            };
            if let Some(last) = last {
                return Some(format!("\x1bO{last}").into_bytes());
            }
        }
        if let Some(bytes) = editing(&self.name, 1 + self.modifiers, application_cursor) {
            return Some(bytes);
        }
        let text = match self.name.as_str() {
            "keypad0" => "0".into(),
            "keypad1" => "1".into(),
            "keypad2" => "2".into(),
            "keypad3" => "3".into(),
            "keypad4" => "4".into(),
            "keypad5" => "5".into(),
            "keypad6" => "6".into(),
            "keypad7" => "7".into(),
            "keypad8" => "8".into(),
            "keypad9" => "9".into(),
            "keypadenter" => "\r".into(),
            "keypaddecimal" => ".".into(),
            "keypadadd" => "+".into(),
            "keypadsubtract" => "-".into(),
            "keypadmultiply" => "*".into(),
            "keypaddivide" => "/".into(),
            _ => typed(self)?,
        };
        if control {
            // meta applies on top of control: ctrl-alt-e is ESC then ^E.
            let folded = control_text(text);
            Some(if alt {
                [&[0x1b][..], &folded].concat()
            } else {
                folded
            })
        } else {
            Some(prefixed(&text, alt))
        }
    }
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
fn typed(keystroke: &Key) -> Option<String> {
    // a text key is one character. anything else is a named key whose
    // meaning was already handled above, or one this encoder does not know.
    let key = single(&keystroke.name)?;
    // alt rewrites the typed character on many layouts (option-s is max), so the
    // physical key is what meta combinations have always been built from.
    if keystroke.modifiers & 2 != 0 {
        return Some(key);
    }
    Some(if keystroke.text.is_empty() {
        key
    } else {
        keystroke.text.clone()
    })
}

fn single(key: &str) -> Option<String> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c.to_string()),
        _ => None,
    }
}

// ctrl folds a character into the control range, leaving everything else alone.
fn control_text(text: String) -> Vec<u8> {
    let mut chars = text.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let byte = match c {
            'a'..='z' => Some(c as u8 - b'a' + 0x01),
            'A'..='Z' => Some(c as u8 - b'A' + 0x01),
            '@' | ' ' | '2' => Some(0x00),
            '[' | '3' => Some(0x1b),
            '\\' | '4' => Some(0x1c),
            ']' | '5' => Some(0x1d),
            '^' | '6' | '~' => Some(0x1e),
            '_' | '7' | '/' => Some(0x1f),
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
fn editing(name: &str, count: u8, application_cursor: bool) -> Option<Vec<u8>> {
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
        let introductory = if application_cursor { 'O' } else { '[' };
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
    } else if (11..=14).contains(&number) {
        // held with a modifier, f1..f4 keep their letter, as xterm's
        // terminfo describes them; the numbered form names no key there.
        let letter = (b'P' + (number - 11)) as char;
        format!("\x1b[1;{count}{letter}").into_bytes()
    } else {
        format!("\x1b[{number};{count}~").into_bytes()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(name: &str, modifiers: u8) -> Key {
        Key {
            name: name.into(),
            text: name.into(),
            modifiers,
        }
    }
    #[test]
    fn existing_xterm_key_semantics_are_preserved() {
        for (name, mods, out) in [
            ("enter", 0, "\r"),
            ("tab", 1, "\x1b[Z"),
            ("tab", 2, "\x1b\t"),
            ("c", 4, "\x03"),
            ("d", 4, "\x04"),
            ("[", 4, "\x1b"),
            ("/", 4, "\x1f"),
            ("/", 6, "\x1b\x1f"),
            ("~", 4, "\x1e"),
            (".", 4, "."),
            ("space", 4, "\0"),
            ("delete", 0, "\x1b[3~"),
            ("f5", 0, "\x1b[15~"),
            ("f1", 0, "\x1bOP"),
            ("right", 4, "\x1b[1;5C"),
            ("e", 6, "\x1b\x05"),
            ("f1", 1, "\x1b[1;2P"),
            ("f5", 1, "\x1b[15;2~"),
            ("é", 0, "é"),
        ] {
            assert_eq!(
                key(name, mods).encode(false, false).unwrap(),
                out.as_bytes(),
                "{name}"
            );
        }
        assert_eq!(key("up", 0).encode(false, false).unwrap(), b"\x1b[A");
        assert_eq!(key("up", 0).encode(true, false).unwrap(), b"\x1bOA");
        assert_eq!(key("keypad1", 0).encode(false, true).unwrap(), b"\x1bOq");
        let mut alt = key("s", 2);
        alt.text = "ß".into();
        assert_eq!(alt.encode(false, false).unwrap(), b"\x1bs");
        assert!(key("unidentified", 0).encode(false, false).is_none());
    }
}
