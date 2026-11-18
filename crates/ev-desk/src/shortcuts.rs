//! Key bindings as data: which key chord runs which command.
//!
//! A [`Keymap`] holds one [`Binding`] per command of the [`catalog`]: the
//! product's default key, or the one `view-shortcuts.json` overrides it
//! with. It answers three questions without a window:
//!
//! - **Lookup**: [`Keymap::lookup`] maps a [`KeyEvent`] to a command with a
//!   few hash lookups, trying the typed character first and the physical
//!   key second so that bindings work on non-Latin layouts.
//! - **Listing**: [`Keymap::bindings`] gives every command with its key
//!   in catalog order, for the palette and a help screen.
//! - **Validation**: [`Keymap::new`] refuses what the product refuses, with
//!   the product's messages (see below), and [`Keymap::holder`] says which
//!   command already has a chord, so a recorder can warn before saving.
//!
//! The application bridges its window system to this crate: it builds a
//! [`KeyEvent`] from each key press and maps the returned command ID to
//! its action.
//!
//! # The file
//!
//! `$EV_STATE/view-shortcuts.json` is a JSON object from command ID to key
//! in file form ([`Chord::canonical`]); `null` means no key. It holds only
//! what the user changed, so a default that changes in a new version
//! reaches everyone who did not override it:
//!
//! ```json
//! {"app.palette": "cmd-shift-p", "app.minimize": null}
//! ```
//!
//! A person may edit it by hand, so unlike the other records an invalid
//! file is an error the user sees (the bindings in use do not change),
//! not an empty record. These rules and messages are the old viewer's:
//!
//! - `Unknown shortcut ID. Correct the file and Reload.`
//! - `Use one keystroke, not a chord.`
//! - `Press a key, not only a modifier.`
//! - `Application shortcuts require Command or Control to protect typing.`
//! - `Printable composer shortcuts require Command or Control.` (a
//!   message box command on a printable key or Space; Enter and Esc may
//!   stand alone)
//! - `That shortcut is reserved for text editing, file editing, or tab navigation.`
//! - `Quit conflicts with Open Settings.` (the later command first)
//!
//! Retired IDs, including the four fixed basic-message keys, are dropped on load. Writing is
//! the recorder's job (`crate::record::Recorder`); [`Keymap::encode`]
//! makes the bytes.

pub mod catalog;
pub mod chord;

use std::collections::{BTreeMap, HashMap};
use std::fmt;

pub use catalog::{CATALOG, Entry, Scope};
pub use chord::{Chord, ChordError, Key, KeyEvent, Modifiers, Named, Physical};

/// Why a shortcuts file or an override is refused; the text is for the
/// user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<ChordError> for Error {
    fn from(error: ChordError) -> Self {
        Self(error.to_string())
    }
}

/// What has the keyboard focus, which decides where a binding applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    /// A session's message box.
    pub composer: bool,
    /// A terminal.
    pub terminal: bool,
}

/// One command and its current key.
#[derive(Clone, Copy, Debug)]
pub struct Binding {
    /// The command.
    pub entry: &'static Entry,
    /// Its key now, if it has one.
    pub chord: Option<Chord>,
}

impl Binding {
    /// Whether the key differs from the default (the UI says `Modified`).
    pub fn modified(&self) -> bool {
        self.chord != self.entry.default.and_then(|text| Chord::parse(text).ok())
    }

    /// The key as shown, or an empty string.
    pub fn shown(&self) -> String {
        self.chord
            .map(|chord| chord.to_string())
            .unwrap_or_default()
    }
}

/// The overrides, command ID to key; `None` is "no key".
pub type Overrides = BTreeMap<String, Option<Chord>>;

/// The key bindings in force.
#[derive(Clone, Debug)]
pub struct Keymap {
    bindings: Vec<Binding>,
    by_chord: HashMap<Chord, usize>,
    overrides: Overrides,
}

impl Keymap {
    /// The product's defaults.
    pub fn defaults() -> Self {
        // the defaults are tested to be valid, so this cannot fail.
        Self::new(Overrides::new()).unwrap_or_else(|_| Self {
            bindings: Vec::new(),
            by_chord: HashMap::new(),
            overrides: Overrides::new(),
        })
    }

    /// The defaults with `overrides` applied, checked against every rule.
    pub fn new(overrides: Overrides) -> Result<Self, Error> {
        if let Some(id) = overrides.keys().find(|id| catalog::find(id).is_none()) {
            return Err(Error(format!(
                "Unknown shortcut {id}. Correct the file and Reload."
            )));
        }
        let mut bindings = Vec::with_capacity(CATALOG.len());
        let mut by_chord = HashMap::new();
        for entry in CATALOG {
            let chord = match overrides.get(entry.id) {
                Some(chosen) => *chosen,
                None => entry.default.map(Chord::parse).transpose()?,
            };
            if let Some(chord) = chord {
                check(entry, chord)?;
                if let Some(&held) = by_chord.get(&chord) {
                    let other: &Binding = &bindings[held];
                    return Err(Error(format!(
                        "{} conflicts with {}.",
                        entry.name, other.entry.name
                    )));
                }
                by_chord.insert(chord, bindings.len());
            }
            bindings.push(Binding { entry, chord });
        }
        Ok(Self {
            bindings,
            by_chord,
            overrides,
        })
    }

    /// Reads the shortcuts file's bytes; `None` is no file, which means
    /// the defaults.
    pub fn decode(bytes: Option<&[u8]>) -> Result<Self, Error> {
        let Some(bytes) = bytes else {
            return Ok(Self::defaults());
        };
        let raw: BTreeMap<String, Option<String>> = serde_json::from_slice(bytes).map_err(|e| {
            Error(format!(
                "Invalid shortcuts file: {e}. Correct it and Reload."
            ))
        })?;
        let mut overrides = Overrides::new();
        for (id, key) in raw {
            if catalog::RETIRED.contains(&id.as_str()) {
                continue;
            }
            overrides.insert(id, key.map(|text| Chord::parse(&text)).transpose()?);
        }
        Self::new(overrides)
    }

    /// The file's bytes: the overrides as they were read, with the
    /// changes made since (`144c5067:crates/ev-view/src/shortcuts/store.rs`
    /// writes the map it holds). A key pinned to what is the default
    /// today stays in the file, so that a later change of the default
    /// does not move it. Pretty printed because people edit it.
    pub fn encode(&self) -> Vec<u8> {
        let pinned: BTreeMap<&str, Option<String>> = self
            .overrides
            .iter()
            .map(|(id, chord)| (id.as_str(), chord.map(|c| c.canonical())))
            .collect();
        // a map of strings always serializes.
        serde_json::to_vec_pretty(&pinned).unwrap_or_default()
    }

    /// A copy with `id` bound to `chord` (or to no key), checked.
    pub fn with(&self, id: &str, chord: Option<Chord>) -> Result<Self, Error> {
        let mut overrides = self.overrides.clone();
        overrides.insert(id.to_owned(), chord);
        Self::new(overrides)
    }

    /// A copy with `id` back at its default key.
    pub fn reset(&self, id: &str) -> Result<Self, Error> {
        let mut overrides = self.overrides.clone();
        overrides.remove(id);
        Self::new(overrides)
    }

    /// Every command with its key, in catalog order.
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// The binding of the command `id`.
    pub fn binding(&self, id: &str) -> Option<&Binding> {
        self.bindings.iter().find(|binding| binding.entry.id == id)
    }

    /// The command that has `chord`, if any.
    pub fn holder(&self, chord: &Chord) -> Option<&'static Entry> {
        self.by_chord.get(chord).map(|&at| self.bindings[at].entry)
    }

    /// The command a key press runs, given the focus.
    pub fn lookup(&self, event: &KeyEvent, focus: Focus) -> Option<&'static Entry> {
        self.lookup_candidates(&event.candidates(), focus)
    }

    pub(crate) fn lookup_candidates(
        &self,
        candidates: &[Option<Chord>],
        focus: Focus,
    ) -> Option<&'static Entry> {
        candidates.iter().flatten().find_map(|chord| {
            let entry = self.holder(chord)?;
            let applies = match entry.scope {
                Scope::Application => true,
                Scope::OutsideTerminal => !focus.terminal,
                Scope::Composer => focus.composer,
            };
            applies.then_some(entry)
        })
    }
}

/// The per-key rules: modifiers required, reserved keys.
fn check(entry: &Entry, chord: Chord) -> Result<(), Error> {
    let modifiers = chord.modifiers;
    if entry.scope != Scope::Composer && !modifiers.command_or_control() {
        return Err(Error(
            "Application shortcuts require Command or Control to protect typing.".into(),
        ));
    }
    let printable = match chord.key {
        Key::Char(_) | Key::Named(Named::Space) => true,
        Key::Named(_) => false,
    };
    if entry.scope == Scope::Composer && !modifiers.command_or_control() && printable {
        return Err(Error(
            "Printable composer shortcuts require Command or Control.".into(),
        ));
    }
    if catalog::reserved(&chord, entry.scope) {
        return Err(Error(
            "That shortcut is reserved for text editing, file editing, or tab navigation.".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
