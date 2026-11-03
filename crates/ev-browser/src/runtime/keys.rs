//! Parsing a key chord such as `Shift+a` into what a key event carries.
use crate::{Result, err};

pub(super) struct KeyInput {
    pub(super) key: String,
    pub(super) code: String,
    pub(super) virtual_key: u32,
    pub(super) text: String,
    pub(super) modifiers: u32,
}
pub(super) fn parse_key(text: &str) -> Result<KeyInput> {
    let mut modifiers = 0u32;
    let mut parts = text.split('+').collect::<Vec<_>>();
    let key = parts.pop().unwrap_or("");
    for modifier in parts {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "control" | "ctrl" => 2,
            "meta" | "command" | "cmd" => 4,
            "shift" => 8,
            _ => return Err(err("unknown key modifier")),
        };
    }
    let (code, virtual_key, printable) = match key {
        "Enter" => ("Enter".to_string(), 13, "\r".to_string()),
        "Tab" => ("Tab".into(), 9, String::new()),
        "Escape" | "Esc" => ("Escape".into(), 27, String::new()),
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
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{}", ch.to_ascii_uppercase())
            } else if ch.is_ascii_digit() {
                format!("Digit{ch}")
            } else {
                String::new()
            };
            let virtual_key = if ch.is_ascii_alphanumeric() {
                u32::from(ch.to_ascii_uppercase())
            } else {
                0
            };
            (code, virtual_key, key.into())
        }
        _ => {
            return Err(err(
                "unsupported key; use Enter, Tab, Escape, arrows or one character",
            ));
        }
    };
    let mut key = if key == "Space" {
        " ".to_string()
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
    }
}
