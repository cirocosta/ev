//! Key chords: modifiers plus one key, parsed from and shown as text.
//!
//! Text forms:
//!
//! - **File form** ([`Chord::canonical`]), what `view-shortcuts.json`
//!   holds: lowercase names joined by `-`, modifiers first in the fixed
//!   order `fn ctrl alt cmd shift`, such as `cmd-shift-p` or
//!   `ctrl-alt-left`. This is the form the old viewer wrote and its
//!   parser accepts.
//! - **Shown form** (`Display`), for menus and help: on macOS apple's
//!   symbols with no separators, `⇧⌘P`, `⌃⌥⌘→`, `⎋`; elsewhere the
//!   words.
//! - **Words** ([`Chord::words`]), on every system: `Cmd-Shift-P`,
//!   `Cmd-Ctrl-Alt-Right`, `Esc`. For what is spoken or searched.
//!
//! The parser also accepts `control`, `option`, `opt`, `command`, `super`,
//! `win`, `esc`, and `return`, in any case and order, and writes the
//! canonical names back. A key is a named key (`enter`, `left`, `f5`, ...)
//! or one character; letters are lowercase because `shift` is a modifier
//! of its own.
//!
//! A chord names a key by character. A real key press carries more than
//! that, so [`KeyEvent`] adds the physical key too: on a Cyrillic layout
//! Cmd-K types `к`, and only the physical position says that the person
//! pressed the key that is `k` on a US keyboard. Lookup considers the
//! chords an event may mean, most specific first.

use std::fmt;

/// The modifier keys held with a key.
// five independent keys, not a state: bools are the honest shape.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    /// The Fn key.
    pub function: bool,
    /// Control.
    pub ctrl: bool,
    /// Alt, the Option key.
    pub alt: bool,
    /// Command, the platform key.
    pub cmd: bool,
    /// Shift.
    pub shift: bool,
}

impl Modifiers {
    /// No modifier.
    pub const NONE: Self = Self {
        function: false,
        ctrl: false,
        alt: false,
        cmd: false,
        shift: false,
    };

    /// Whether Command or Control is held.
    pub fn command_or_control(self) -> bool {
        self.cmd || self.ctrl
    }
}

/// A key that has no printable character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Named {
    /// Enter or Return.
    Enter,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// The space bar.
    Space,
    /// Backspace.
    Backspace,
    /// Forward delete.
    Delete,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// A function key, 1 to 12.
    F(u8),
}

const NAMED: [(&str, Named); 14] = [
    ("enter", Named::Enter),
    ("escape", Named::Escape),
    ("tab", Named::Tab),
    ("space", Named::Space),
    ("backspace", Named::Backspace),
    ("delete", Named::Delete),
    ("left", Named::Left),
    ("right", Named::Right),
    ("up", Named::Up),
    ("down", Named::Down),
    ("home", Named::Home),
    ("end", Named::End),
    ("pageup", Named::PageUp),
    ("pagedown", Named::PageDown),
];

impl Named {
    fn parse(text: &str) -> Option<Self> {
        let text = match text {
            "esc" => "escape",
            "return" => "enter",
            other => other,
        };
        if let Some((_, named)) = NAMED.iter().find(|(name, _)| *name == text) {
            return Some(*named);
        }
        let number: u8 = text.strip_prefix('f')?.parse().ok()?;
        (1..=12).contains(&number).then_some(Self::F(number))
    }

    fn file_name(self) -> String {
        match self {
            Self::F(number) => format!("f{number}"),
            named => NAMED
                .iter()
                .find(|(_, candidate)| *candidate == named)
                .map_or_else(String::new, |(name, _)| (*name).to_owned()),
        }
    }

    /// apple's symbol; none for Space and the function keys, which macOS
    /// writes as words.
    fn symbol(self) -> Option<&'static str> {
        Some(match self {
            Self::Enter => "↩",
            Self::Escape => "⎋",
            Self::Tab => "⇥",
            Self::Backspace => "⌫",
            Self::Delete => "⌦",
            Self::Left => "←",
            Self::Right => "→",
            Self::Up => "↑",
            Self::Down => "↓",
            Self::Home => "↖",
            Self::End => "↘",
            Self::PageUp => "⇞",
            Self::PageDown => "⇟",
            Self::Space | Self::F(_) => return None,
        })
    }

    fn display_name(self) -> String {
        match self {
            Self::Escape => "Esc".into(),
            Self::PageUp => "PageUp".into(),
            Self::PageDown => "PageDown".into(),
            Self::F(number) => format!("F{number}"),
            named => {
                let name = named.file_name();
                let mut letters = name.chars();
                letters.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(letters).collect()
                })
            }
        }
    }
}

/// The key of a chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A character key, lowercase.
    Char(char),
    /// A key with no character.
    Named(Named),
}

/// Why text is not a chord. The messages are shown to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChordError {
    /// Several keystrokes, such as `cmd-k cmd-s`.
    NotOneKeystroke,
    /// Only modifiers.
    OnlyModifiers,
    /// The key is not a character or a known name.
    UnknownKey(String),
}

impl fmt::Display for ChordError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOneKeystroke => out.write_str("Use one keystroke, not a chord."),
            Self::OnlyModifiers => out.write_str("Press a key, not only a modifier."),
            Self::UnknownKey(key) => write!(out, "Unknown key {key:?}."),
        }
    }
}

impl std::error::Error for ChordError {}

/// Modifiers and a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// The modifiers held.
    pub modifiers: Modifiers,
    /// The key pressed.
    pub key: Key,
}

type Apply = fn(&mut Modifiers);

const MODIFIERS: [(&str, Apply); 11] = [
    ("fn", |m| m.function = true),
    ("ctrl", |m| m.ctrl = true),
    ("control", |m| m.ctrl = true),
    ("alt", |m| m.alt = true),
    ("option", |m| m.alt = true),
    ("opt", |m| m.alt = true),
    ("cmd", |m| m.cmd = true),
    ("command", |m| m.cmd = true),
    ("super", |m| m.cmd = true),
    ("win", |m| m.cmd = true),
    ("shift", |m| m.shift = true),
];

impl Chord {
    /// A chord of `modifiers` and a character key.
    pub fn char(modifiers: Modifiers, key: char) -> Self {
        Self {
            modifiers,
            key: Key::Char(key),
        }
    }

    /// Parses the file form; see the module docs.
    pub fn parse(text: &str) -> Result<Self, ChordError> {
        let text = text.trim();
        if text.split_whitespace().count() != 1 {
            return Err(ChordError::NotOneKeystroke);
        }
        let mut modifiers = Modifiers::NONE;
        let mut rest = text;
        'next: loop {
            for (name, apply) in MODIFIERS {
                let Some((head, tail)) = rest.split_at_checked(name.len() + 1) else {
                    continue;
                };
                if head.as_bytes()[..name.len()].eq_ignore_ascii_case(name.as_bytes())
                    && head.ends_with('-')
                    && !tail.is_empty()
                {
                    apply(&mut modifiers);
                    rest = tail;
                    continue 'next;
                }
            }
            break;
        }
        let lower = rest.to_lowercase();
        if MODIFIERS.iter().any(|(name, _)| *name == lower) {
            return Err(ChordError::OnlyModifiers);
        }
        let key = if let Some(named) = Named::parse(&lower) {
            Key::Named(named)
        } else {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Char(c),
                _ => return Err(ChordError::UnknownKey(rest.to_owned())),
            }
        };
        Ok(Self { modifiers, key })
    }

    /// The file form, such as `cmd-shift-p`.
    pub fn canonical(&self) -> String {
        let m = self.modifiers;
        let mut text = String::new();
        for (on, name) in [
            (m.function, "fn-"),
            (m.ctrl, "ctrl-"),
            (m.alt, "alt-"),
            (m.cmd, "cmd-"),
            (m.shift, "shift-"),
        ] {
            if on {
                text.push_str(name);
            }
        }
        match self.key {
            Key::Char(c) => text.push(c),
            Key::Named(named) => text.push_str(&named.file_name()),
        }
        text
    }
}

impl Chord {
    /// The key in words, such as `Cmd-Shift-P`.
    pub fn words(&self) -> String {
        let m = self.modifiers;
        let mut text = String::new();
        for (on, name) in [
            (m.function, "Fn-"),
            (m.cmd, "Cmd-"),
            (m.ctrl, "Ctrl-"),
            (m.alt, "Alt-"),
            (m.shift, "Shift-"),
        ] {
            if on {
                text.push_str(name);
            }
        }
        match self.key {
            Key::Char(c) => text.extend(c.to_uppercase()),
            Key::Named(named) => text.push_str(&named.display_name()),
        }
        text
    }

    /// The key as macOS menus write it, such as `⇧⌘P`: the modifiers in
    /// apple's order and no separators.
    fn symbols(&self) -> String {
        let m = self.modifiers;
        let mut text = String::new();
        for (on, symbol) in [
            (m.function, "fn"),
            (m.ctrl, "⌃"),
            (m.alt, "⌥"),
            (m.shift, "⇧"),
            (m.cmd, "⌘"),
        ] {
            if on {
                text.push_str(symbol);
            }
        }
        match self.key {
            Key::Char(c) => text.extend(c.to_uppercase()),
            Key::Named(named) => match named.symbol() {
                Some(symbol) => text.push_str(symbol),
                None => text.push_str(&named.display_name()),
            },
        }
        text
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&if cfg!(target_os = "macos") {
            self.symbols()
        } else {
            self.words()
        })
    }
}

/// A key by its position, which does not change with the layout. The
/// names follow the W3C `KeyboardEvent.code` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Physical {
    /// `KeyA` to `KeyZ`, as the lowercase US letter.
    Letter(char),
    /// `Digit0` to `Digit9`.
    Digit(u8),
    /// `Minus`.
    Minus,
    /// `Equal`.
    Equal,
    /// `BracketLeft`.
    BracketLeft,
    /// `BracketRight`.
    BracketRight,
    /// `Backslash`.
    Backslash,
    /// `Semicolon`.
    Semicolon,
    /// `Quote`.
    Quote,
    /// `Backquote`.
    Backquote,
    /// `Comma`.
    Comma,
    /// `Period`.
    Period,
    /// `Slash`.
    Slash,
}

impl Physical {
    /// The key for a W3C code name such as `KeyK` or `BracketLeft`.
    pub fn from_code(code: &str) -> Option<Self> {
        if let Some(letter) = code.strip_prefix("Key") {
            let mut chars = letter.chars();
            return match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_uppercase() => {
                    Some(Self::Letter(c.to_ascii_lowercase()))
                }
                _ => None,
            };
        }
        if let Some(digit) = code.strip_prefix("Digit") {
            return digit.parse().ok().filter(|d| *d < 10).map(Self::Digit);
        }
        Some(match code {
            "Minus" => Self::Minus,
            "Equal" => Self::Equal,
            "BracketLeft" => Self::BracketLeft,
            "BracketRight" => Self::BracketRight,
            "Backslash" => Self::Backslash,
            "Semicolon" => Self::Semicolon,
            "Quote" => Self::Quote,
            "Backquote" => Self::Backquote,
            "Comma" => Self::Comma,
            "Period" => Self::Period,
            "Slash" => Self::Slash,
            _ => return None,
        })
    }

    /// The character this key types on a US keyboard, without shift.
    pub fn us_char(self) -> char {
        match self {
            Self::Letter(c) => c,
            Self::Digit(d) => char::from(b'0' + d),
            Self::Minus => '-',
            Self::Equal => '=',
            Self::BracketLeft => '[',
            Self::BracketRight => ']',
            Self::Backslash => '\\',
            Self::Semicolon => ';',
            Self::Quote => '\'',
            Self::Backquote => '`',
            Self::Comma => ',',
            Self::Period => '.',
            Self::Slash => '/',
        }
    }
}

/// A key press, as the application learned it from the window system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyEvent {
    /// The modifiers held.
    pub modifiers: Modifiers,
    /// The character the key typed on the active layout, if any (with
    /// shift applied: `}` for Shift-`]`).
    pub character: Option<char>,
    /// The key, when it has no character.
    pub named: Option<Named>,
    /// The key's position, when known.
    pub physical: Option<Physical>,
}

impl KeyEvent {
    /// The named key, typed character, and US physical fallback in priority
    /// order. A shifted symbol also matches without Shift (`cmd-}` for
    /// Cmd-Shift-`]`). Flatten to skip unfilled slots.
    pub(crate) fn candidates(&self) -> [Option<Chord>; 4] {
        let named = self.named.map(|key| Chord {
            modifiers: self.modifiers,
            key: Key::Named(key),
        });
        let typed = self.character.map(lower);
        let physical = self
            .physical
            .map(Physical::us_char)
            .filter(|&c| Some(c) != typed);
        let unshifted = typed.filter(|c| self.modifiers.shift && !c.is_alphabetic());
        [
            named,
            typed.map(|c| Chord::char(self.modifiers, c)),
            physical.map(|c| Chord::char(self.modifiers, c)),
            unshifted.map(|c| {
                Chord::char(
                    Modifiers {
                        shift: false,
                        ..self.modifiers
                    },
                    c,
                )
            }),
        ]
    }
}

fn lower(c: char) -> char {
    let mut lowered = c.to_lowercase();
    match (lowered.next(), lowered.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

#[cfg(test)]
mod tests;
