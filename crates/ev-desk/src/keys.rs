//! Key bindings and menus: bridges the window system's keys to the
//! `shortcuts` table and names what the application does about them.
//!
//! A key press becomes a [`Action`] in one of two ways: the catalog's
//! commands (the product's table, with the user's overrides) through
//! [`Keymap::lookup`], and the keys the product fixes (tab navigation,
//! which the table reserves and does not list). A menu item sends its
//! action's number as `Command::Menu`; [`Action::from_menu`] reads it back.
//! Menu key equivalents come from the same table, so a rebound key shows
//! in the menu.

use ev_host::{Key, KeyEvent, KeyState, Menu, MenuItem, Modifiers, Shortcut, code};

use crate::shortcuts::chord::{Key as ChordKey, Modifiers as ChordModifiers, Named, Physical};
use crate::shortcuts::{Chord, Focus, KeyEvent as ChordEvent, Keymap};

/// What the application does for a key or a menu item.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Pane(PaneAction),
    /// Quit the application.
    Quit,
    /// Show or hide the sidebar.
    ToggleSidebar,
    /// Close the active tab.
    CloseTab,
    /// Reopen the tab closed last.
    ReopenTab,
    /// The tab after the active one.
    NextTab,
    /// The tab before the active one.
    PreviousTab,
    /// The nth tab, from 1; 9 is the last tab.
    GoTab(u8),
    /// Open the Settings page.
    Settings,
    /// Show the session's Details view, or the conversation when it shows.
    ToggleDetails,
    /// open or focus the repository review.
    ToggleChanges,
    /// Show the session's Timeline view, or the conversation when it shows.
    ToggleTimeline,
    /// Home: the page that starts a session from a message.
    NewSession,
    /// The page that starts a session in a directory.
    NewDirectory,
    /// The tab visited before this one.
    Back,
    /// The tab Back came from.
    Forward,
    /// Open the palette in All.
    Palette,
    /// Open the palette on the workspace's files.
    Files,
    /// The next session that needs the reader.
    NextNeeding,
    /// Minimize the window.
    Minimize,
    /// Show the inspector on Files, or hide it when it shows Files.
    ToggleFiles,
    /// Switch a Markdown file between editor and preview.
    ToggleFilePreview,
    /// Move the keyboard to the message box.
    FocusComposer,
    /// Open what the model received for the latest turn of the session
    /// on screen: the keyboard's way to a prompt's Context button.
    TurnContext,
    /// Open the journal of the session on screen.
    Transcript,
    /// Fold or unfold every group of activity in every conversation.
    ToggleCompact,
    /// Start or end Live Voice in the selected session.
    Voice,
    /// Show or hide the panel under the menu bar item.
    AssistantPanel,
    /// Search the conversation.
    Search,
    /// Show the session's terminal, or start one.
    OpenTerminal,
    /// Start another terminal for the session.
    NewTerminal,
    /// Edit the message in the draft editor (Ctrl-G in the box).
    EditDraft,
    /// Open the details of the named assistant on screen.
    AssistantDetails,
    /// A catalog command whose feature the window does not have yet,
    /// by its ID: it says so in the status bar.
    Unbuilt(&'static str),
}

/// Commands that change the flat pane arrangement.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PaneAction {
    Beside,
    Next,
    Previous,
    MoveNext,
    MovePrevious,
    ReorderPrevious,
    ReorderNext,
    Merge,
    Swap,
    Widen,
    Narrow,
}

/// Menu command numbers: the action's index in this list plus one.
const MENU: [Action; 19] = [
    Action::Quit,
    Action::ToggleSidebar,
    Action::CloseTab,
    Action::ReopenTab,
    Action::NextTab,
    Action::PreviousTab,
    Action::Settings,
    Action::GoTab(1),
    Action::GoTab(2),
    Action::GoTab(3),
    Action::GoTab(9),
    Action::ToggleDetails,
    Action::Back,
    Action::Forward,
    Action::NewSession,
    Action::NewDirectory,
    Action::Files,
    Action::ToggleFilePreview,
    Action::AssistantPanel,
];

impl Action {
    /// The command number of the action's menu item.
    pub fn menu_id(self) -> u32 {
        MENU.iter()
            .position(|a| *a == self)
            .map_or(0, |at| u32::try_from(at + 1).unwrap_or(0))
    }

    /// The action of a menu item's command number.
    pub fn from_menu(id: u32) -> Option<Action> {
        MENU.get(usize::try_from(id).ok()?.checked_sub(1)?).copied()
    }

    /// The catalog command of this action, when it has one.
    fn command(self) -> Option<&'static str> {
        COMMANDS
            .iter()
            .find(|(_, action)| *action == self)
            .map(|(id, _)| *id)
    }
}

/// What each catalog command does: every ID of the catalog is here, and a
/// test keeps it so. A command whose feature is not built says so.
const COMMANDS: [(&str, Action); 38] = [
    ("app.quit", Action::Quit),
    ("app.settings", Action::Settings),
    ("app.next", Action::NextNeeding),
    ("app.changes", Action::ToggleChanges),
    ("app.timeline", Action::ToggleTimeline),
    ("app.terminal", Action::OpenTerminal),
    ("app.new_terminal", Action::NewTerminal),
    ("app.inspector", Action::ToggleDetails),
    ("app.voice", Action::Voice),
    ("app.assistant_panel", Action::AssistantPanel),
    ("app.file_preview", Action::ToggleFilePreview),
    ("app.compact", Action::ToggleCompact),
    ("app.sidebar", Action::ToggleSidebar),
    ("app.new_session", Action::NewSession),
    ("app.new_directory", Action::NewDirectory),
    ("app.close_tab", Action::CloseTab),
    ("app.reopen_tab", Action::ReopenTab),
    ("app.minimize", Action::Minimize),
    ("app.palette", Action::Palette),
    ("app.files", Action::Files),
    ("app.focus_composer", Action::FocusComposer),
    ("app.turn_prompt", Action::TurnContext),
    ("app.transcript", Action::Transcript),
    (
        "app.move_tab_left",
        Action::Pane(PaneAction::ReorderPrevious),
    ),
    ("app.move_tab_right", Action::Pane(PaneAction::ReorderNext)),
    ("app.close_column", Action::Pane(PaneAction::Merge)),
    ("app.collapse_auxiliary", Action::Pane(PaneAction::Merge)),
    ("app.swap_companion", Action::Pane(PaneAction::Swap)),
    ("app.promote_surface", Action::Pane(PaneAction::Beside)),
    ("app.widen_pane", Action::Pane(PaneAction::Widen)),
    ("app.narrow_pane", Action::Pane(PaneAction::Narrow)),
    ("app.move_beside", Action::Pane(PaneAction::Beside)),
    ("app.next_pane", Action::Pane(PaneAction::Next)),
    ("app.previous_pane", Action::Pane(PaneAction::Previous)),
    ("app.move_next_column", Action::Pane(PaneAction::MoveNext)),
    (
        "app.move_previous_column",
        Action::Pane(PaneAction::MovePrevious),
    ),
    (
        "app.recovery_drafts",
        Action::Unbuilt("app.recovery_drafts"),
    ),
    ("app.explorer", Action::ToggleFiles),
];

/// What a message box key asks of the box.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ComposerAction {
    /// Send the message (steers a running turn).
    Send,
    /// Queue the message for after the turn.
    Queue,
    /// Insert a newline.
    Newline,
    /// Stop the running turn.
    Interrupt,
    /// Edit the message in the draft editor.
    Edit,
}

impl ComposerAction {
    fn of(id: &str) -> Option<Self> {
        Some(match id {
            "composer.send" => Self::Send,
            "composer.queue" => Self::Queue,
            "composer.newline" => Self::Newline,
            "composer.interrupt" => Self::Interrupt,
            "composer.edit" => Self::Edit,
            _ => return None,
        })
    }
}

/// Fixed navigation keys cannot be reassigned by the configurable catalog.
const FIXED: [(&str, Action); 17] = [
    ("cmd-shift-]", Action::NextTab),
    ("cmd-}", Action::NextTab),
    ("cmd-shift-[", Action::PreviousTab),
    ("cmd-{", Action::PreviousTab),
    ("cmd-1", Action::GoTab(1)),
    ("cmd-2", Action::GoTab(2)),
    ("cmd-3", Action::GoTab(3)),
    ("cmd-4", Action::GoTab(4)),
    ("cmd-5", Action::GoTab(5)),
    ("cmd-6", Action::GoTab(6)),
    ("cmd-7", Action::GoTab(7)),
    ("cmd-8", Action::GoTab(8)),
    // after the shifted brackets: a shifted press must find those first
    ("cmd-[", Action::Back),
    ("cmd-]", Action::Forward),
    ("cmd-f", Action::Search),
    // Ctrl-W closes a tab too, except in a terminal (none exists yet)
    ("ctrl-w", Action::CloseTab),
    // the new viewer's own way to the message box, which the catalog's
    // command has no key for; a binding of the table wins over it
    ("cmd-l", Action::FocusComposer),
];

/// The key bindings in force.
#[derive(Clone)]
pub struct Keys {
    keymap: Keymap,
    fixed: Vec<(Chord, Action)>,
    preview_key: Option<ev_host::BrowserPreviewKey>,
}

impl Keys {
    /// Bindings from a keymap.
    pub fn new(keymap: Keymap) -> Self {
        let mut fixed: Vec<(Chord, Action)> = FIXED
            .iter()
            .filter_map(|(text, action)| Some((Chord::parse(text).ok()?, *action)))
            .collect();
        if let Ok(chord) = Chord::parse("cmd-9") {
            fixed.push((chord, Action::GoTab(9)));
        }
        let preview_key = keymap
            .binding("app.file_preview")
            .and_then(|binding| binding.chord)
            .and_then(preview_key);
        Self {
            keymap,
            fixed,
            preview_key,
        }
    }

    pub(crate) fn preview_key(&self) -> Option<ev_host::BrowserPreviewKey> {
        self.preview_key
    }

    /// The bindings in use.
    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// The key a press is, for a recorder: the key with no modifier
    /// applied (Option-O is `alt-o`, not the character it types), as the
    /// file names it; `None` for a release, a repeat and a press of only
    /// a modifier.
    pub fn chord_of(key: &KeyEvent) -> Option<Chord> {
        if key.state != KeyState::Down || key.repeat {
            return None;
        }
        let event = chord_event(key);
        if let Some(named) = event.named {
            return Some(Chord {
                modifiers: event.modifiers,
                key: ChordKey::Named(named),
            });
        }
        if let Key::Char { base, .. } = key.key {
            let mut lower = base.to_lowercase();
            if let (Some(c), None) = (lower.next(), lower.next()) {
                return Some(Chord::char(event.modifiers, c));
            }
        }
        event
            .physical
            .map(|p| Chord::char(event.modifiers, p.us_char()))
    }

    /// How the message box says to clear it while commands show.
    pub fn clear_hint(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            "⎋ to clear the box"
        } else {
            "Esc to clear the box"
        }
    }

    /// The product's defaults.
    pub fn defaults() -> Self {
        Self::new(Keymap::defaults())
    }

    /// What a key press does where the keyboard is `focus`; `None` for
    /// releases and keys that are not shortcuts.
    pub fn action(&self, key: &KeyEvent, focus: Focus) -> Option<Action> {
        if key.state != KeyState::Down {
            return None;
        }
        let candidates = chord_event(key).candidates();
        if let Some(entry) = self.keymap.lookup_candidates(&candidates, focus) {
            return COMMANDS
                .iter()
                .find(|(id, _)| *id == entry.id)
                .map(|(_, action)| *action);
        }
        self.fixed
            .iter()
            .find(|(chord, _)| candidates.contains(&Some(*chord)))
            .map(|(_, action)| *action)
    }

    /// The actions the palette lists: every application command but Open
    /// Palette, in catalog order, with its name and its key now.
    pub fn actions(&self) -> Vec<(&'static str, Option<Chord>, Action)> {
        self.keymap
            .bindings()
            .iter()
            .filter(|b| b.entry.scope != crate::shortcuts::catalog::Scope::Composer)
            .filter(|b| b.entry.id != "app.palette")
            .filter_map(|b| {
                let (_, action) = COMMANDS.iter().find(|(id, _)| *id == b.entry.id)?;
                Some((b.entry.name, b.chord, *action))
            })
            .collect()
    }

    /// The key of the command `id` as shown, when it has one.
    pub fn key_of(&self, id: &str) -> Option<String> {
        let fixed = match id {
            "composer.send" => Some("enter"),
            "composer.queue" => Some("cmd-enter"),
            "composer.newline" => Some("shift-enter"),
            "composer.interrupt" => Some("escape"),
            _ => None,
        };
        if let Some(key) = fixed {
            return Chord::parse(key).ok().map(|chord| chord.to_string());
        }
        let shown = self.keymap.binding(id)?.shown();
        (!shown.is_empty()).then_some(shown)
    }

    /// What a key press in the message box asks of it, by the table with
    /// the user's changes; `None` for a key that is not one of the box's
    /// commands (text, the editing keys, the application's shortcuts).
    pub fn composer_action(&self, key: &KeyEvent) -> Option<ComposerAction> {
        if key.state != KeyState::Down {
            return None;
        }
        let m = key.modifiers;
        let plain = !(m.meta() || m.ctrl() || m.alt() || m.shift());
        match key.key {
            Key::Enter if plain => return Some(ComposerAction::Send),
            Key::Enter if m.meta() && !(m.ctrl() || m.alt() || m.shift()) => {
                return Some(ComposerAction::Queue);
            }
            Key::Enter if m.shift() && !(m.meta() || m.ctrl() || m.alt()) => {
                return Some(ComposerAction::Newline);
            }
            Key::Escape if plain => return Some(ComposerAction::Interrupt),
            _ => {}
        }
        let focus = Focus {
            composer: true,
            terminal: false,
        };
        let entry = self.keymap.lookup(&chord_event(key), focus)?;
        ComposerAction::of(entry.id)
    }

    /// The menus: File, View and Window, with the keys of the table. The
    /// host adds its own application menu (Hide, and a Quit with no key
    /// of its own) before them.
    pub fn menus(&self) -> Vec<Menu> {
        let item = |title, action| self.menu_item(title, action);
        vec![
            Menu {
                title: "File".to_owned(),
                items: vec![
                    item("New Session", Action::NewSession),
                    item("New Directory Session", Action::NewDirectory),
                    MenuItem::Separator,
                    item("Close Tab", Action::CloseTab),
                    item("Reopen Closed Tab", Action::ReopenTab),
                    MenuItem::Separator,
                    item("Open Settings", Action::Settings),
                    MenuItem::Separator,
                    // the key is the keymap's: unbound or rebound, the
                    // menu says and does what the table does
                    item("Quit", Action::Quit),
                ],
            },
            Menu {
                title: "View".to_owned(),
                items: vec![
                    item("Toggle Sidebar", Action::ToggleSidebar),
                    item("Toggle Details", Action::ToggleDetails),
                ],
            },
            Menu {
                title: "Window".to_owned(),
                items: vec![
                    item("Next Tab", Action::NextTab),
                    item("Previous Tab", Action::PreviousTab),
                    item("Back", Action::Back),
                    item("Forward", Action::Forward),
                    MenuItem::Separator,
                    item("Assistant Panel", Action::AssistantPanel),
                ],
            },
        ]
    }

    pub(crate) fn local_menus(&self, directory: bool) -> Vec<Menu> {
        let item = |title, action| self.menu_item(title, action);
        let mut view = vec![item("Open Preview", Action::ToggleFilePreview)];
        if directory {
            view.insert(0, item("Toggle File Tree", Action::ToggleSidebar));
        }
        vec![
            Menu {
                title: "File".into(),
                items: vec![
                    item("Open File", Action::Files),
                    MenuItem::Separator,
                    item("Close Tab", Action::CloseTab),
                    item("Quit", Action::Quit),
                ],
            },
            Menu {
                title: "View".into(),
                items: view,
            },
            Menu {
                title: "Window".into(),
                items: vec![
                    item("Next Tab", Action::NextTab),
                    item("Previous Tab", Action::PreviousTab),
                ],
            },
        ]
    }

    fn menu_item(&self, title: &str, action: Action) -> MenuItem {
        MenuItem::Item {
            title: title.to_owned(),
            command: action.menu_id(),
            shortcut: self.shortcut(action),
        }
    }

    /// The menu key equivalent of an action.
    fn shortcut(&self, action: Action) -> Option<Shortcut> {
        let chord = if let Some(id) = action.command() {
            self.keymap.binding(id)?.chord?
        } else {
            let (chord, _) = self
                .fixed
                .iter()
                .find(|(c, a)| *a == action && c.modifiers.shift)?;
            *chord
        };
        let ChordKey::Char(key) = chord.key else {
            return None;
        };
        Some(Shortcut {
            key,
            modifiers: host_modifiers(chord.modifiers)?,
        })
    }
}

fn host_modifiers(m: ChordModifiers) -> Option<Modifiers> {
    // The host cannot represent Fn. Dropping it would steal a different
    // shortcut, such as Cmd-C for a preview bound to Fn-Cmd-C.
    if m.function {
        return None;
    }
    let mut modifiers = Modifiers::NONE;
    for (on, flag) in [
        (m.cmd, Modifiers::META),
        (m.alt, Modifiers::ALT),
        (m.ctrl, Modifiers::CTRL),
        (m.shift, Modifiers::SHIFT),
    ] {
        if on {
            modifiers |= flag;
        }
    }
    Some(modifiers)
}

fn preview_key(chord: Chord) -> Option<ev_host::BrowserPreviewKey> {
    let (key, physical) = match chord.key {
        ChordKey::Char(c) => (
            Key::char(c),
            (0..=code::SLASH.max(code::BACKQUOTE))
                .find(|&code| physical(code).is_some_and(|key| key.us_char() == c)),
        ),
        ChordKey::Named(named) => (
            match named {
                Named::Enter => Key::Enter,
                Named::Escape => Key::Escape,
                Named::Tab => Key::Tab,
                Named::Space => Key::Space,
                Named::Backspace => Key::Backspace,
                Named::Delete => Key::Delete,
                Named::Left => Key::Left,
                Named::Right => Key::Right,
                Named::Up => Key::Up,
                Named::Down => Key::Down,
                Named::Home => Key::Home,
                Named::End => Key::End,
                Named::PageUp => Key::PageUp,
                Named::PageDown => Key::PageDown,
                Named::F(n) => Key::F(n),
            },
            None,
        ),
    };
    Some(ev_host::BrowserPreviewKey {
        key,
        modifiers: host_modifiers(chord.modifiers)?,
        physical,
    })
}

/// The table's view of a key press from the host.
fn chord_event(key: &KeyEvent) -> ChordEvent {
    let m = key.modifiers;
    let modifiers = ChordModifiers {
        function: false,
        ctrl: m.ctrl(),
        alt: m.alt(),
        cmd: m.meta(),
        shift: m.shift(),
    };
    let (character, named) = match key.key {
        Key::Char { typed, .. } => (Some(typed), None),
        Key::Enter => (None, Some(Named::Enter)),
        Key::Escape => (None, Some(Named::Escape)),
        Key::Tab => (None, Some(Named::Tab)),
        Key::Space => (None, Some(Named::Space)),
        Key::Backspace => (None, Some(Named::Backspace)),
        Key::Delete => (None, Some(Named::Delete)),
        Key::Left => (None, Some(Named::Left)),
        Key::Right => (None, Some(Named::Right)),
        Key::Up => (None, Some(Named::Up)),
        Key::Down => (None, Some(Named::Down)),
        Key::Home => (None, Some(Named::Home)),
        Key::End => (None, Some(Named::End)),
        Key::PageUp => (None, Some(Named::PageUp)),
        Key::PageDown => (None, Some(Named::PageDown)),
        Key::F(n) => (None, Some(Named::F(n))),
        _ => (None, None),
    };
    ChordEvent {
        modifiers,
        character,
        named,
        physical: physical(key.code),
    }
}

/// The key at a hardware code, for bindings that must work on any layout.
fn physical(hardware: u16) -> Option<Physical> {
    let letters = [
        (code::A, 'a'),
        (code::B, 'b'),
        (code::C, 'c'),
        (code::D, 'd'),
        (code::E, 'e'),
        (code::F, 'f'),
        (code::G, 'g'),
        (code::H, 'h'),
        (code::I, 'i'),
        (code::J, 'j'),
        (code::K, 'k'),
        (code::L, 'l'),
        (code::M, 'm'),
        (code::N, 'n'),
        (code::O, 'o'),
        (code::P, 'p'),
        (code::Q, 'q'),
        (code::R, 'r'),
        (code::S, 's'),
        (code::T, 't'),
        (code::U, 'u'),
        (code::V, 'v'),
        (code::W, 'w'),
        (code::X, 'x'),
        (code::Y, 'y'),
        (code::Z, 'z'),
    ];
    if let Some((_, c)) = letters.iter().find(|(h, _)| *h == hardware) {
        return Some(Physical::Letter(*c));
    }
    let digits = [
        (code::DIGIT_0, 0),
        (code::DIGIT_1, 1),
        (code::DIGIT_2, 2),
        (code::DIGIT_3, 3),
        (code::DIGIT_4, 4),
        (code::DIGIT_5, 5),
        (code::DIGIT_6, 6),
        (code::DIGIT_7, 7),
        (code::DIGIT_8, 8),
        (code::DIGIT_9, 9),
    ];
    if let Some((_, d)) = digits.iter().find(|(h, _)| *h == hardware) {
        return Some(Physical::Digit(*d));
    }
    Some(match hardware {
        code::MINUS => Physical::Minus,
        code::EQUAL => Physical::Equal,
        code::LEFT_BRACKET => Physical::BracketLeft,
        code::RIGHT_BRACKET => Physical::BracketRight,
        code::BACKSLASH => Physical::Backslash,
        code::SEMICOLON => Physical::Semicolon,
        code::QUOTE => Physical::Quote,
        code::BACKQUOTE => Physical::Backquote,
        code::COMMA => Physical::Comma,
        code::PERIOD => Physical::Period,
        code::SLASH => Physical::Slash,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key, modifiers: Modifiers, hardware: u16) -> KeyEvent {
        KeyEvent::new(KeyState::Down, key)
            .with_modifiers(modifiers)
            .with_code(hardware)
    }

    fn cmd() -> Modifiers {
        Modifiers::META
    }

    #[test]
    fn a_recorder_names_the_key_not_the_character_it_typed() {
        let chord = |key, modifiers, hardware| {
            Keys::chord_of(&press(key, modifiers, hardware)).map(|c| c.canonical())
        };
        // Option-O types a different character on a Mac
        let option_o = Key::Char {
            base: 'o',
            typed: '\u{f8}',
        };
        assert_eq!(
            chord(option_o, Modifiers::ALT, code::O).as_deref(),
            Some("alt-o")
        );
        let bracket = Key::Char {
            base: ']',
            typed: '}',
        };
        let shifted = Modifiers::META | Modifiers::SHIFT;
        assert_eq!(
            chord(bracket, shifted, code::RIGHT_BRACKET).as_deref(),
            Some("cmd-shift-]")
        );
        assert_eq!(
            chord(Key::Escape, Modifiers::NONE, code::ESCAPE).as_deref(),
            Some("escape")
        );
        // a release and a repeat are not a key to record
        let mut up = press(Key::Escape, Modifiers::NONE, code::ESCAPE);
        up.state = KeyState::Up;
        assert_eq!(Keys::chord_of(&up), None);
    }

    #[test]
    fn the_products_keys_run_the_products_actions() {
        let keys = Keys::defaults();
        let w = press(Key::char('w'), cmd(), code::W);
        assert_eq!(keys.action(&w, Focus::default()), Some(Action::CloseTab));
        let b = press(Key::char('b'), cmd(), code::B);
        assert_eq!(
            keys.action(&b, Focus::default()),
            Some(Action::ToggleSidebar)
        );
        let reopen = press(Key::char('t'), cmd() | Modifiers::SHIFT, code::T);
        assert_eq!(
            keys.action(&reopen, Focus::default()),
            Some(Action::ReopenTab)
        );
        let one = press(Key::char('1'), cmd(), code::DIGIT_1);
        assert_eq!(keys.action(&one, Focus::default()), Some(Action::GoTab(1)));
        let nine = press(Key::char('9'), cmd(), code::DIGIT_9);
        assert_eq!(keys.action(&nine, Focus::default()), Some(Action::GoTab(9)));
    }

    #[test]
    fn next_and_previous_tab_work_as_the_typed_brace_or_the_bracket_key() {
        let keys = Keys::defaults();
        let shifted = cmd() | Modifiers::SHIFT;
        // the layout types `}` for Shift-]; a non-Latin layout types
        // something else and the hardware code decides
        let typed = press(
            Key::Char {
                base: ']',
                typed: '}',
            },
            shifted,
            code::RIGHT_BRACKET,
        );
        assert_eq!(keys.action(&typed, Focus::default()), Some(Action::NextTab));
        let cyrillic = press(Key::char('\u{44a}'), shifted, code::RIGHT_BRACKET);
        assert_eq!(
            keys.action(&cyrillic, Focus::default()),
            Some(Action::NextTab)
        );
        let previous = press(Key::char('['), shifted, code::LEFT_BRACKET);
        assert_eq!(
            keys.action(&previous, Focus::default()),
            Some(Action::PreviousTab)
        );
        // when both bindings match, their fixed order breaks the tie.
        let crossed = press(Key::char('['), shifted, code::RIGHT_BRACKET);
        assert_eq!(
            keys.action(&crossed, Focus::default()),
            Some(Action::NextTab)
        );
    }

    #[test]
    fn plain_typing_releases_and_other_chords_are_not_shortcuts() {
        let keys = Keys::defaults();
        assert_eq!(
            keys.action(
                &press(Key::char('w'), Modifiers::NONE, code::W),
                Focus::default()
            ),
            None
        );
        let up = KeyEvent::new(KeyState::Up, Key::char('w'))
            .with_modifiers(cmd())
            .with_code(code::W);
        assert_eq!(keys.action(&up, Focus::default()), None);
        assert_eq!(
            keys.action(
                &press(Key::char('9'), Modifiers::ALT, code::DIGIT_9),
                Focus::default()
            ),
            None
        );
    }

    #[test]
    fn an_fn_preview_binding_does_not_take_over_copy() {
        let map = Keymap::decode(Some(br#"{"app.file_preview":"fn-cmd-c"}"#)).unwrap();
        let keys = Keys::new(map);
        assert!(keys.preview_key().is_none());
        assert!(keys.shortcut(Action::ToggleFilePreview).is_none());
    }

    #[test]
    fn a_rebound_key_runs_the_action_and_shows_in_the_menu() {
        let map = Keymap::defaults()
            .with(
                "app.close_tab",
                Some(Chord::parse("cmd-shift-w").expect("chord")),
            )
            .expect("valid");
        let keys = Keys::new(map);
        let old = press(Key::char('w'), cmd(), code::W);
        assert_eq!(keys.action(&old, Focus::default()), None);
        let new = press(Key::char('w'), cmd() | Modifiers::SHIFT, code::W);
        assert_eq!(keys.action(&new, Focus::default()), Some(Action::CloseTab));
        let menus = keys.menus();
        let Some(MenuItem::Item { shortcut, .. }) = menus[0]
            .items
            .iter()
            .find(|i| matches!(i, MenuItem::Item { title, .. } if title == "Close Tab"))
        else {
            panic!("an item");
        };
        let shortcut = shortcut.expect("a key equivalent");
        assert_eq!(shortcut.key, 'w');
        assert!(shortcut.modifiers.contains(Modifiers::SHIFT));
    }

    #[test]
    fn every_catalog_command_has_an_action() {
        use crate::shortcuts::catalog::CATALOG;
        // the composer's commands act inside the message box, not here
        for entry in CATALOG
            .iter()
            .filter(|e| e.scope != crate::shortcuts::catalog::Scope::Composer)
        {
            assert!(
                COMMANDS.iter().any(|(id, _)| *id == entry.id),
                "{} has no action",
                entry.id
            );
        }
        for (id, _) in COMMANDS {
            assert!(crate::shortcuts::catalog::find(id).is_some(), "{id}");
        }
    }

    #[test]
    fn menu_numbers_round_trip() {
        for action in MENU {
            assert_eq!(Action::from_menu(action.menu_id()), Some(action));
        }
        assert_eq!(Action::from_menu(0), None);
        assert_eq!(Action::from_menu(999), None);
    }

    #[test]
    fn tab_navigation_has_menu_key_equivalents() {
        let menus = Keys::defaults().menus();
        let window = &menus[2];
        let MenuItem::Item { shortcut, .. } = &window.items[0] else {
            panic!("an item");
        };
        assert_eq!(shortcut.map(|s| s.key), Some(']'));
    }
}
