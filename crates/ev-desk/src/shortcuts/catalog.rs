//! The product's commands, their default keys, and the reserved keys.
//!
//! The table is `docs/ev-view/commands.md` ("Application shortcuts" and
//! "Message box shortcuts"): the ID is the key in `view-shortcuts.json`.
//! A command here is a name the application maps to an action; this crate
//! does not know what the action does.
//!
//! Reserved keys cannot be assigned: the fixed keys (tab navigation, Back
//! and Forward, search, save, Ctrl-W), the text editing keys, and, for
//! application commands, the keys that keep their meaning in every text
//! box (Enter, Cmd-Enter, Shift-Enter, Esc).

use super::chord::Chord;

/// Where a command's key applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Wherever the focus is.
    Application,
    /// Wherever the focus is, except in a terminal, where the key means
    /// something else (Cmd-Shift-C copies there).
    OutsideTerminal,
    /// Only while a message box has the focus.
    Composer,
}

/// A command with its default key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The command's ID, the key in the shortcuts file.
    pub id: &'static str,
    /// The name shown in menus, the palette, and help.
    pub name: &'static str,
    /// The default key in file form, if it has one.
    pub default: Option<&'static str>,
    /// Where the key applies.
    pub scope: Scope,
}

const fn app(id: &'static str, name: &'static str, default: &'static str) -> Entry {
    Entry {
        id,
        name,
        default: Some(default),
        scope: Scope::Application,
    }
}

const fn unbound(id: &'static str, name: &'static str) -> Entry {
    Entry {
        id,
        name,
        default: None,
        scope: Scope::Application,
    }
}

const fn composer(id: &'static str, name: &'static str, default: &'static str) -> Entry {
    Entry {
        id,
        name,
        default: Some(default),
        scope: Scope::Composer,
    }
}

/// Every command, in the order of the old viewer's catalog. The order
/// decides which name a conflict message puts first: the later one.
pub const CATALOG: &[Entry] = &[
    app("app.quit", "Quit", "cmd-q"),
    app("app.settings", "Open Settings", "cmd-,"),
    app("app.next", "Next Session Needing You", "cmd-j"),
    Entry {
        id: "app.changes",
        name: "Toggle Changes",
        default: Some("cmd-shift-c"),
        scope: Scope::OutsideTerminal,
    },
    app("app.terminal", "Open Terminal", "ctrl-`"),
    app("app.new_terminal", "New Terminal", "cmd-t"),
    app("app.inspector", "Toggle Details", "cmd-r"),
    unbound("app.voice", "Start or End Voice"),
    // not in the old viewer's table: its toolbar had the button the strip
    // lost, and the command takes its place with no default key
    unbound("app.compact", "Toggle Compact"),
    // the old viewer opened its timeline from the title bar's button and
    // `/timeline`; the button went with the title bar, and the command
    // takes its place with no default key
    unbound("app.timeline", "Toggle Timeline"),
    app("app.file_preview", "Toggle File Preview", "cmd-shift-v"),
    composer("composer.send", "Send Message", "enter"),
    composer("composer.queue", "Queue Message", "cmd-enter"),
    composer("composer.newline", "Insert Newline", "shift-enter"),
    composer("composer.interrupt", "Stop Turn", "escape"),
    composer("composer.edit", "Edit Message in Editor", "ctrl-g"),
    app("app.sidebar", "Toggle Sidebar", "cmd-b"),
    app("app.new_session", "New Session", "cmd-n"),
    app("app.new_directory", "New Directory Session", "cmd-shift-n"),
    app("app.close_tab", "Close Tab", "cmd-w"),
    app("app.reopen_tab", "Reopen Closed Tab", "cmd-shift-t"),
    app("app.minimize", "Minimize", "cmd-m"),
    app("app.palette", "Open Palette", "cmd-k"),
    app("app.files", "Open File", "cmd-p"),
    unbound("app.focus_composer", "Focus Message Box"),
    app("app.move_tab_left", "Move Tab Left", "alt-cmd-shift-left"),
    app(
        "app.move_tab_right",
        "Move Tab Right",
        "alt-cmd-shift-right",
    ),
    app("app.close_column", "Merge Pane (Keep Tabs)", "alt-cmd-w"),
    app("app.collapse_auxiliary", "Merge Pane", "alt-cmd-down"),
    app("app.swap_companion", "Swap Panes", "alt-cmd-s"),
    app("app.promote_surface", "Move Tab Beside", "alt-cmd-up"),
    app("app.widen_pane", "Widen Pane", "alt-cmd-="),
    app("app.narrow_pane", "Narrow Pane", "alt-cmd--"),
    app("app.move_beside", "Move Session Beside", "alt-cmd-right"),
    app("app.next_pane", "Focus Next Pane", "alt-cmd-]"),
    app("app.previous_pane", "Focus Previous Pane", "alt-cmd-["),
    app(
        "app.move_next_column",
        "Move Tab to Next Column",
        "ctrl-alt-cmd-right",
    ),
    app(
        "app.move_previous_column",
        "Move Tab to Previous Column",
        "ctrl-alt-cmd-left",
    ),
    app("app.recovery_drafts", "Recovery Drafts", "alt-cmd-shift-r"),
    app("app.explorer", "Toggle Files", "cmd-e"),
];

/// IDs the old viewer wrote and no longer has; a file that holds one still
/// loads, and the entry is dropped.
pub const RETIRED: &[&str] = &["app.expand_children"];

/// The command with this ID.
pub fn find(id: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|entry| entry.id == id)
}

/// Keys the viewer keeps for itself in every context.
const FIXED: &[&str] = &[
    "cmd-shift-]",
    "cmd-shift-[",
    "cmd-}",
    "cmd-{",
    "cmd-1",
    "cmd-2",
    "cmd-3",
    "cmd-4",
    "cmd-5",
    "cmd-6",
    "cmd-7",
    "cmd-8",
    "cmd-9",
    "cmd-[",
    "cmd-]",
    "cmd-f",
    "cmd-s",
    "ctrl-w",
];

/// The text boxes' shared editing keys.
const EDITING: &[&str] = &[
    "left",
    "right",
    "up",
    "down",
    "alt-left",
    "alt-right",
    "cmd-left",
    "cmd-right",
    "cmd-up",
    "cmd-down",
    "home",
    "end",
    "shift-left",
    "shift-right",
    "shift-up",
    "shift-down",
    "alt-shift-left",
    "alt-shift-right",
    "cmd-shift-left",
    "cmd-shift-right",
    "cmd-a",
    "backspace",
    "delete",
    "alt-backspace",
    "cmd-backspace",
    "cmd-c",
    "cmd-x",
    "cmd-v",
    "tab",
];

/// Keys that keep their default meaning in every text box outside the
/// message box; the message box's own commands may take them.
const TEXT_BOX: &[&str] = &["enter", "cmd-enter", "shift-enter", "escape"];

/// Whether `chord` is reserved for something that cannot be changed,
/// as far as a command of `scope` is concerned.
pub fn reserved(chord: &Chord, scope: Scope) -> bool {
    let hit = |list: &[&str]| {
        list.iter()
            .any(|text| Chord::parse(text).is_ok_and(|reserved| reserved == *chord))
    };
    hit(FIXED) || hit(EDITING) || (scope != Scope::Composer && hit(TEXT_BOX))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn ids_and_default_keys_are_unique_and_parse() {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        for entry in CATALOG {
            assert!(ids.insert(entry.id), "{}", entry.id);
            if let Some(default) = entry.default {
                let chord = Chord::parse(default).unwrap();
                assert_eq!(chord.canonical(), default, "{} is canonical", entry.id);
                assert!(keys.insert(chord), "{default} is bound twice");
            }
        }
        assert_eq!(CATALOG.len(), 40);
    }

    #[test]
    fn defaults_are_never_reserved() {
        for entry in CATALOG {
            if let Some(chord) = entry.default.and_then(|d| Chord::parse(d).ok()) {
                assert!(!reserved(&chord, entry.scope), "{}", entry.id);
            }
        }
    }

    #[test]
    fn reserved_keys_follow_the_documented_tables() {
        let chord = |text: &str| Chord::parse(text).unwrap();
        for text in [
            "cmd-1",
            "cmd-9",
            "cmd-[",
            "cmd-f",
            "cmd-s",
            "ctrl-w",
            "cmd-a",
            "left",
            "alt-backspace",
        ] {
            assert!(reserved(&chord(text), Scope::Application), "{text}");
            assert!(reserved(&chord(text), Scope::Composer), "{text}");
        }
        // enter and friends: reserved for application commands only.
        for text in ["enter", "cmd-enter", "shift-enter", "escape"] {
            assert!(reserved(&chord(text), Scope::Application), "{text}");
            assert!(reserved(&chord(text), Scope::OutsideTerminal), "{text}");
            assert!(!reserved(&chord(text), Scope::Composer), "{text}");
        }
        assert!(!reserved(&chord("cmd-shift-p"), Scope::Application));
    }

    #[test]
    fn retired_ids_are_not_in_the_catalog() {
        for id in RETIRED {
            assert!(find(id).is_none());
        }
        assert_eq!(find("app.quit").map(|e| e.name), Some("Quit"));
    }
}
