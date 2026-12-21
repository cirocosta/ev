//! The Shortcuts tab's state: the catalog's rows as text made once per
//! keymap, the search, the recorder, and the file `view-shortcuts.json`
//! with its safe write.
//!
//! The old viewer's rules and words are kept
//! (`144c5067:crates/ev-view/src/shortcuts.rs`, `shortcuts/store.rs`):
//! one keystroke is recorded, then Saved or Cancelled; Escape can be
//! recorded too; a change is checked as a whole (`Keymap::with`) and
//! written only if the file is still what was read (`Shortcuts changed on
//! disk. Reload before saving again.`); the file holds only what the
//! reader changed, so the old viewer reads it as it did.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ev_ui::TextFieldState;

use crate::settings::store;
use crate::shortcuts::catalog::Scope;
use crate::shortcuts::{Chord, Keymap};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// The words of a save that found the file changed.
pub const CHANGED: &str = "Shortcuts changed on disk. Reload before saving again.";

/// `view-shortcuts.json` as it was read: its bytes, for the conflict
/// check, and the keymap they mean.
#[derive(Clone, Debug)]
pub struct Snap {
    /// Where it was read.
    pub path: PathBuf,
    bytes: Option<Vec<u8>>,
    /// The bindings the bytes mean.
    pub keymap: Keymap,
}

// the keymap is a function of the bytes
impl PartialEq for Snap {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.bytes == other.bytes
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Cannot read shortcuts: {error}. Retry loading.")),
    }
}

/// Reads the file; a missing one is the defaults. Blocks on the disk.
pub fn load(path: PathBuf) -> Result<Snap, String> {
    let bytes = read(&path)?;
    let keymap = Keymap::decode(bytes.as_deref()).map_err(|e| e.to_string())?;
    Ok(Snap {
        path,
        bytes,
        keymap,
    })
}

/// Writes `keymap` over the file `from` was read from, if the file is
/// still those bytes. Blocks on the disk.
pub fn save(from: &Snap, keymap: &Keymap) -> Result<Snap, String> {
    // reading through a link is fine, but a rename would replace the link
    // with a file: the reader's dotfiles setup stays as it is
    if fs::symlink_metadata(&from.path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("Shortcuts must be a regular file, not a symlink".into());
    }
    if read(&from.path)? != from.bytes {
        return Err(CHANGED.into());
    }
    let bytes = keymap.encode();
    let parent = from.path.parent().ok_or("Shortcuts path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temp = parent.join(format!(
        ".view-shortcuts-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        // the replacement keeps the mode the file had
        #[cfg(unix)]
        if let Some(mode) = store::mode_of(&from.path) {
            store::set_mode(&file, mode)?;
        }
        file.write_all(&bytes)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error.to_string());
    }
    // checked again after writing: this finds an outside change, it is not
    // a compare-and-swap between processes
    if read(&from.path)? != from.bytes {
        let _ = fs::remove_file(&temp);
        return Err(CHANGED.into());
    }
    if let Err(error) = fs::rename(&temp, &from.path) {
        let _ = fs::remove_file(&temp);
        return Err(error.to_string());
    }
    store::sync_dir(parent);
    Ok(Snap {
        path: from.path.clone(),
        bytes: Some(bytes),
        keymap: keymap.clone(),
    })
}

/// A command's line, as text made once for a keymap.
#[derive(Clone, Debug)]
pub struct Row {
    /// The command's ID.
    pub id: &'static str,
    /// Its name.
    pub name: &'static str,
    /// Its key as shown, `Unbound` when it has none.
    pub key: String,
    /// Its key differs from the default.
    pub modified: bool,
    /// A message box command.
    pub composer: bool,
    /// The names of the row's buttons, for the window's description.
    pub record: String,
    /// "Clear <name>".
    pub clear: String,
    /// "Reset <name>".
    pub reset: String,
    /// What the search matches against, lowercase: name, ID and key.
    haystack: String,
}

/// The rows of a keymap, in catalog order.
#[derive(Clone, Debug, Default)]
pub struct Table {
    /// The rows.
    pub rows: Vec<Row>,
}

impl Table {
    /// The rows of `keymap`.
    pub fn new(keymap: &Keymap) -> Self {
        let rows = keymap
            .bindings()
            .iter()
            .map(|b| {
                let shown = b.shown();
                let key = if shown.is_empty() {
                    "Unbound".to_owned()
                } else {
                    shown.clone()
                };
                Row {
                    id: b.entry.id,
                    name: b.entry.name,
                    // the words too: a search for "cmd" finds ⌘ keys
                    haystack: format!(
                        "{} {} {} {shown}",
                        b.entry.name,
                        b.entry.id,
                        b.chord.map(|c| c.words()).unwrap_or_default(),
                    )
                    .to_lowercase(),
                    key,
                    modified: b.modified(),
                    composer: b.entry.scope == Scope::Composer,
                    record: format!("Record {}", b.entry.name),
                    clear: format!("Clear {}", b.entry.name),
                    reset: format!("Reset {}", b.entry.name),
                }
            })
            .collect();
        Self { rows }
    }

    /// The indexes of the rows the search matches.
    pub fn matching(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        (0..self.rows.len())
            .filter(|&at| self.rows[at].haystack.contains(&query))
            .collect()
    }
}

/// A key being recorded for a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    /// The command.
    pub id: &'static str,
    /// The key pressed, once one was.
    pub candidate: Option<Chord>,
    /// The candidate as shown.
    pub shown: String,
    /// Why the key cannot be saved: the catalog's own words.
    pub error: Option<String>,
}

impl Recording {
    /// Whether the recorder takes this key press (or release) for itself.
    /// Until a key is held it takes every one. With one held it lets the
    /// page's control keys through, so the reader can move to Save or
    /// Cancel and press it, and still keeps every command away from the
    /// window (`144c5067:crates/ev-view/src/shortcuts.rs:373`).
    pub fn takes(&self, key: &ev_host::KeyEvent) -> bool {
        if self.candidate.is_none() {
            return true;
        }
        !matches!(
            key.key,
            ev_host::Key::Tab | ev_host::Key::Enter | ev_host::Key::Space
        )
    }
}

/// The tab's state.
#[derive(Default)]
pub struct Shortcuts {
    /// The file as last read or written; `None` until the first read and
    /// after a read that failed.
    pub snap: Option<Snap>,
    /// The rows, made for the keymap in use.
    pub table: Table,
    /// The last read or write that failed.
    pub error: Option<String>,
    /// A read or write is out.
    pub busy: bool,
    /// The call that is out is a write: closing would not wait for it.
    pub writing: bool,
    /// The key being recorded.
    pub recording: Option<Recording>,
    /// The search field.
    pub search: TextFieldState,
    /// The rows the search matches; [`Shortcuts::refresh`] keeps it.
    pub visible: Vec<usize>,
    visible_for: Option<(u64, usize)>,
    pub(crate) ticket: u64,
    pub(crate) asked: bool,
}

impl Shortcuts {
    /// Works out the rows the search matches, only when the search or the
    /// rows changed.
    pub fn refresh(&mut self) {
        let stamp = (self.search.revision(), self.table.rows.len());
        if self.visible_for != Some(stamp) {
            self.visible = self.table.matching(self.search.text());
            self.visible_for = Some(stamp);
        }
    }

    /// Takes new rows for a keymap.
    pub fn show(&mut self, keymap: &Keymap) {
        self.table = Table::new(keymap);
        // the stamp cannot see a change of text with the same count
        self.visible_for = None;
    }

    /// Whether the rows can be edited: a read or write is not out and the
    /// file was read well.
    pub fn editable(&self) -> bool {
        !self.busy && self.snap.is_some()
    }
}

#[cfg(test)]
mod tests {
    use ev_host::{Key, KeyEvent, KeyState, Modifiers};

    use super::*;

    fn press(key: Key, modifiers: Modifiers) -> KeyEvent {
        let mut event = KeyEvent::new(KeyState::Down, key);
        event.modifiers = modifiers;
        event
    }

    #[test]
    fn a_search_finds_a_key_in_words_and_as_shown() {
        let table = Table::new(&Keymap::defaults());
        let shown = Chord::parse("cmd-shift-c").expect("a key").to_string();
        for query in ["cmd-shift-c", "Cmd-Shift-C", &shown] {
            let found: Vec<_> = table
                .matching(query)
                .into_iter()
                .map(|at| table.rows[at].id)
                .collect();
            assert_eq!(found, ["app.changes"], "{query}");
        }
    }

    #[test]
    fn a_held_key_lets_the_control_keys_through_and_nothing_else() {
        let mut rec = Recording {
            id: "app.quit",
            candidate: None,
            shown: String::new(),
            error: None,
        };
        // nothing held: every key is the one to bind
        for key in [Key::Tab, Key::Enter, Key::Space, Key::Escape] {
            assert!(rec.takes(&press(key, Modifiers::NONE)), "{key:?}");
        }
        rec.candidate = Chord::parse("cmd-k").ok();
        assert!(rec.candidate.is_some());
        for key in [Key::Tab, Key::Enter, Key::Space] {
            assert!(!rec.takes(&press(key, Modifiers::NONE)), "{key:?}");
        }
        assert!(!rec.takes(&press(Key::Tab, Modifiers::SHIFT)));
        assert!(rec.takes(&press(Key::Escape, Modifiers::NONE)));
        assert!(rec.takes(&press(Key::char('n'), Modifiers::META)));
    }
}
