use crate::{editor, file_editor};
use gpui::{AsKeystroke as _, KeyBinding, Keystroke};
use std::collections::BTreeMap;

pub type Overrides = BTreeMap<String, Option<String>>;

pub struct Entry {
    pub id: &'static str,
    pub name: &'static str,
    pub default: &'static str,
    pub composer: bool,
    pub binding: fn(&str) -> KeyBinding,
}

macro_rules! entry {
    ($id:literal, $name:literal, $key:literal, $action:path) => {
        Entry {
            id: $id,
            name: $name,
            default: $key,
            composer: false,
            binding: |key| KeyBinding::new(key, $action, None),
        }
    };
    ($id:literal, $name:literal, $key:literal, $action:path, composer) => {
        Entry {
            id: $id,
            name: $name,
            default: $key,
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
    entry!(
        "app.changes",
        "Toggle Changes",
        "cmd-shift-c",
        crate::session::ToggleChanges
    ),
    entry!(
        "app.inspector",
        "Toggle Inspector",
        "cmd-r",
        crate::layout::ToggleInspector
    ),
    entry!(
        "app.voice",
        "Start or End Voice",
        "cmd-shift-v",
        crate::voice::ToggleVoice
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
        "Interrupt Turn",
        "escape",
        editor::Interrupt,
        composer
    ),
    entry!(
        "app.sidebar",
        "Toggle Sidebar",
        "cmd-l",
        crate::layout::ToggleSidebar
    ),
];

pub fn effective<'a>(entry: &'a Entry, values: &'a Overrides) -> Option<&'a str> {
    values
        .get(entry.id)
        .map_or(Some(entry.default), |value| value.as_deref())
}

pub fn canonical(key: &str) -> Result<String, String> {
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

fn fixed_bindings() -> [KeyBinding; 2] {
    [
        KeyBinding::new("ctrl-tab", crate::root::NextTab, None),
        KeyBinding::new("ctrl-shift-tab", crate::root::PreviousTab, None),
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
        .any(|binding| binding.keystrokes()[0].as_keystroke().unparse() == key)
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
    for key in values.values_mut().flatten() {
        *key = canonical(key)?;
    }
    validate(&values)?;
    Ok(values)
}

pub fn bindings(values: &Overrides) -> Vec<KeyBinding> {
    let mut bindings = editor::bindings();
    bindings.extend(file_editor::bindings());
    bindings.extend(fixed_bindings());
    bindings.extend(
        CATALOG
            .iter()
            .filter_map(|entry| effective(entry, values).map(|key| (entry.binding)(key))),
    );
    bindings
}
