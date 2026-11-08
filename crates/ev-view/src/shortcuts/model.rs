use crate::{editor, file_editor};
use ev_gui::{AsKeystroke as _, KeyBinding, Keystroke};
use std::collections::BTreeMap;

pub type Overrides = BTreeMap<String, Option<String>>;

pub struct Entry {
    pub id: &'static str,
    pub name: &'static str,
    pub default: Option<&'static str>,
    pub composer: bool,
    pub binding: fn(&str) -> KeyBinding,
}

macro_rules! entry {
    ($id:literal, $name:literal, $key:literal, $action:path) => {
        Entry {
            id: $id,
            name: $name,
            default: Some($key),
            composer: false,
            binding: |key| KeyBinding::new(key, $action, None),
        }
    };
    ($id:literal, $name:literal, $key:literal, $action:path, composer) => {
        Entry {
            id: $id,
            name: $name,
            default: Some($key),
            composer: true,
            binding: |key| KeyBinding::new(key, $action, Some("Editor && Composer")),
        }
    };
}

pub const CATALOG: &[Entry] = &[
    entry!("app.quit", "Quit", "cmd-q", crate::Quit),
    entry!(
        "app.settings",
        "Open Settings",
        "cmd-,",
        crate::settings::OpenSettings
    ),
    entry!(
        "app.next",
        "Next Session Needing You",
        "cmd-j",
        crate::root::NextNeedingYou
    ),
    // terminal.app's copy gesture wins where a terminal has focus.
    Entry {
        id: "app.changes",
        name: "Toggle Changes",
        default: Some("cmd-shift-c"),
        composer: false,
        binding: |key| KeyBinding::new(key, crate::session::ToggleChanges, Some("!Terminal")),
    },
    entry!(
        "app.terminal",
        "Open Terminal",
        "ctrl-`",
        crate::root::OpenTerminal
    ),
    entry!(
        "app.new_terminal",
        "New Terminal",
        "cmd-t",
        crate::root::NewTerminal
    ),
    entry!(
        "app.inspector",
        "Toggle Inspector",
        "cmd-r",
        crate::layout::ToggleInspector
    ),
    // voice has no default key; /voice starts it. dictation's held left
    // Option-Space belongs to the system-wide tap in ev-dictation, not here.
    Entry {
        id: "app.voice",
        name: "Start or End Voice",
        default: None,
        composer: false,
        binding: |key| KeyBinding::new(key, crate::voice::ToggleVoice, None),
    },
    entry!(
        "app.file_preview",
        "Toggle File Preview",
        "cmd-shift-v",
        crate::session::ToggleFilePreview
    ),
    entry!(
        "composer.send",
        "Send Message",
        "enter",
        editor::Send,
        composer
    ),
    entry!(
        "composer.queue",
        "Queue Message",
        "cmd-enter",
        editor::Queue,
        composer
    ),
    entry!(
        "composer.newline",
        "Insert Newline",
        "shift-enter",
        editor::Newline,
        composer
    ),
    entry!(
        "composer.interrupt",
        "Stop Turn",
        "escape",
        editor::Interrupt,
        composer
    ),
    entry!(
        "composer.edit",
        "Edit Message in Editor",
        "ctrl-g",
        editor::EditDraft,
        composer
    ),
    entry!(
        "app.sidebar",
        "Toggle Sidebar",
        "cmd-b",
        crate::layout::ToggleSidebar
    ),
    entry!(
        "app.new_session",
        "New Session",
        "cmd-n",
        crate::root::NewSession
    ),
    entry!(
        "app.new_directory",
        "New Directory Session",
        "cmd-shift-n",
        crate::root::NewDirectorySession
    ),
    entry!("app.close_tab", "Close Tab", "cmd-w", crate::root::CloseTab),
    entry!(
        "app.reopen_tab",
        "Reopen Closed Tab",
        "cmd-shift-t",
        crate::root::ReopenClosedTab
    ),
    entry!("app.minimize", "Minimize", "cmd-m", crate::root::Minimize),
    entry!(
        "app.palette",
        "Open Palette",
        "cmd-k",
        crate::root::TogglePalette
    ),
    entry!(
        "app.files",
        "Open File",
        "cmd-p",
        crate::root::OpenFilePicker
    ),
    Entry {
        id: "app.focus_composer",
        name: "Focus Message Box",
        default: None,
        composer: false,
        binding: |key| KeyBinding::new(key, crate::root::FocusComposer, None),
    },
    entry!(
        "app.move_tab_left",
        "Move Tab Left",
        "cmd-alt-shift-left",
        crate::root::MoveTabLeft
    ),
    entry!(
        "app.move_tab_right",
        "Move Tab Right",
        "cmd-alt-shift-right",
        crate::root::MoveTabRight
    ),
    entry!(
        "app.close_column",
        "Merge Pane (Keep Tabs)",
        "cmd-alt-w",
        crate::root::CloseColumn
    ),
    entry!(
        "app.collapse_auxiliary",
        "Merge Pane",
        "cmd-alt-down",
        crate::root::CollapseAuxiliary
    ),
    entry!(
        "app.swap_companion",
        "Swap Panes",
        "cmd-alt-s",
        crate::root::SwapCompanion
    ),
    entry!(
        "app.promote_surface",
        "Move Tab Beside",
        "cmd-alt-up",
        crate::root::PromoteSurface
    ),
    entry!(
        "app.widen_pane",
        "Widen Pane",
        "cmd-alt-=",
        crate::root::WidenPane
    ),
    entry!(
        "app.narrow_pane",
        "Narrow Pane",
        "cmd-alt--",
        crate::root::NarrowPane
    ),
    entry!(
        "app.move_beside",
        "Move Session Beside",
        "cmd-alt-right",
        crate::root::MoveBeside
    ),
    entry!(
        "app.next_pane",
        "Focus Next Pane",
        "cmd-alt-]",
        crate::root::FocusNextPane
    ),
    entry!(
        "app.previous_pane",
        "Focus Previous Pane",
        "cmd-alt-[",
        crate::root::FocusPreviousPane
    ),
    entry!(
        "app.move_next_column",
        "Move Tab to Next Column",
        "cmd-ctrl-alt-right",
        crate::root::MoveTabToNextColumn
    ),
    entry!(
        "app.move_previous_column",
        "Move Tab to Previous Column",
        "cmd-ctrl-alt-left",
        crate::root::MoveTabToPreviousColumn
    ),
    entry!(
        "app.recovery_drafts",
        "Recovery Drafts",
        "cmd-alt-shift-r",
        crate::root::RecoveryDrafts
    ),
    entry!(
        "app.explorer",
        "Toggle Files",
        "cmd-e",
        crate::session::OpenExplorer
    ),
];

pub fn effective<'a>(entry: &'a Entry, values: &'a Overrides) -> Option<&'a str> {
    values
        .get(entry.id)
        .map_or(entry.default, |value| value.as_deref())
}

pub fn canonical(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.split_whitespace().count() != 1 {
        return Err("Use one keystroke, not a chord.".into());
    }
    let stroke = Keystroke::parse(key).map_err(|e| e.to_string())?;
    if matches!(
        stroke.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function"
    ) {
        return Err("Press a key, not only a modifier.".into());
    }
    Ok(stroke.unparse())
}

fn fixed_bindings() -> [KeyBinding; 17] {
    use crate::root::{NextTab, PreviousTab};
    [
        KeyBinding::new("cmd-s", file_editor::Save, Some("FilePreviewSave")),
        // Safari, Chrome and Zed move between tabs with Cmd-Shift-[ and ];
        // macOS folds shift into the punctuation before dispatching.
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-}", NextTab, None),
        KeyBinding::new("cmd-{", PreviousTab, None),
        KeyBinding::new("cmd-1", crate::root::SelectTab1, None),
        KeyBinding::new("cmd-2", crate::root::SelectTab2, None),
        KeyBinding::new("cmd-3", crate::root::SelectTab3, None),
        KeyBinding::new("cmd-4", crate::root::SelectTab4, None),
        KeyBinding::new("cmd-5", crate::root::SelectTab5, None),
        KeyBinding::new("cmd-6", crate::root::SelectTab6, None),
        KeyBinding::new("cmd-7", crate::root::SelectTab7, None),
        KeyBinding::new("cmd-8", crate::root::SelectTab8, None),
        KeyBinding::new("cmd-9", crate::root::SelectLastTab, None),
        KeyBinding::new("cmd-[", crate::root::Back, None),
        KeyBinding::new("cmd-]", crate::root::Forward, None),
        // a shell erases a word with this; the tab keeps its own keys.
        KeyBinding::new("ctrl-w", crate::root::CloseTab, Some("!Terminal")),
    ]
}

fn fixed_conflict(key: &str, composer: bool) -> bool {
    let editing = editor::bindings().into_iter().filter(|binding| {
        let action = binding.action();
        !composer
            || (!action.as_any().is::<editor::Send>()
                && !action.as_any().is::<editor::Queue>()
                && !action.as_any().is::<editor::Newline>()
                && !action.as_any().is::<editor::Interrupt>())
    });
    let bindings: Vec<_> = if composer {
        editing.collect()
    } else {
        editing.chain(file_editor::bindings()).collect()
    };
    bindings
        .iter()
        .chain(fixed_bindings().iter())
        .chain(crate::session::search_bindings().iter())
        .any(|binding| binding.keystroke().as_keystroke().unparse() == key)
}

pub fn validate(values: &Overrides) -> Result<(), String> {
    for id in values.keys() {
        if !CATALOG.iter().any(|entry| entry.id == id) {
            return Err(format!(
                "Unknown shortcut {id}. Correct the file and Reload."
            ));
        }
    }
    let mut used = BTreeMap::new();
    for entry in CATALOG {
        let Some(key) = effective(entry, values) else {
            continue;
        };
        let key = canonical(key)?;
        validate_key(entry, &key)?;
        if let Some(previous) = used.insert(key, entry.name) {
            return Err(format!("{} conflicts with {previous}.", entry.name));
        }
    }
    Ok(())
}

fn validate_key(entry: &Entry, key: &str) -> Result<(), String> {
    let stroke = Keystroke::parse(key).map_err(|e| e.to_string())?;
    if !entry.composer && !stroke.modifiers.platform && !stroke.modifiers.control {
        return Err("Application shortcuts require Command or Control to protect typing.".into());
    }
    if entry.composer
        && !stroke.modifiers.platform
        && !stroke.modifiers.control
        && (stroke.key.chars().count() == 1 || stroke.key == "space")
    {
        return Err("Printable composer shortcuts require Command or Control.".into());
    }
    if fixed_conflict(key, entry.composer) {
        return Err(
            "That shortcut is reserved for text editing, file editing, or tab navigation.".into(),
        );
    }
    Ok(())
}

pub fn decode(bytes: Option<&[u8]>) -> Result<Overrides, String> {
    let mut values: Overrides = match bytes {
        Some(bytes) => serde_json::from_slice(bytes)
            .map_err(|e| format!("Invalid shortcuts file: {e}. Correct it and Reload."))?,
        None => Overrides::new(),
    };
    values.remove("app.expand_children");
    for key in values.values_mut().flatten() {
        *key = canonical(key)?;
    }
    validate(&values)?;
    Ok(values)
}

pub fn bindings(values: &Overrides) -> Vec<KeyBinding> {
    let mut bindings = editor::bindings();
    bindings.extend(file_editor::bindings());
    bindings.extend(ev_view_terminal::actions::bindings());
    bindings.extend(crate::draft_editor::bindings());
    bindings.extend(crate::session::search_bindings());
    bindings.extend(fixed_bindings());
    bindings.extend(
        CATALOG
            .iter()
            .filter_map(|entry| effective(entry, values).map(|key| (entry.binding)(key))),
    );
    bindings
}
