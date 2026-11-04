//! human-readable hints from the same effective bindings used for dispatch.
use super::{
    Shared,
    model::{CATALOG, Overrides, effective},
};
use ev_gui::{App, SharedString};
use std::borrow::Cow;

pub fn key(id: &str, cx: &App) -> Option<Cow<'static, str>> {
    if cx.has_global::<Shared>() {
        key_with(id, &cx.global::<Shared>().0.read(cx).active)
    } else {
        key_with(id, &Overrides::new())
    }
}

fn key_with(id: &str, values: &Overrides) -> Option<Cow<'static, str>> {
    let entry = CATALOG.iter().find(|entry| entry.id == id)?;
    effective(entry, values).map(label)
}

fn label(key: &str) -> Cow<'static, str> {
    let default = match key {
        "cmd-q" => "Cmd-Q",
        "cmd-ctrl-alt-right" => "Cmd-Ctrl-Alt-Right",
        "cmd-ctrl-alt-left" => "Cmd-Ctrl-Alt-Left",
        "cmd-alt-shift-r" => "Cmd-Alt-Shift-R",
        "cmd-alt-shift-left" => "Cmd-Alt-Shift-Left",
        "cmd-alt-shift-right" => "Cmd-Alt-Shift-Right",
        "cmd-alt-w" => "Cmd-Alt-W",
        "cmd-alt-down" => "Cmd-Alt-Down",
        "cmd-alt-s" => "Cmd-Alt-S",
        "cmd-alt-up" => "Cmd-Alt-Up",
        "cmd-alt-g" => "Cmd-Alt-G",
        "cmd-alt-=" => "Cmd-Alt-=",
        "cmd-alt--" => "Cmd-Alt--",
        "cmd-alt-right" => "Cmd-Alt-Right",
        "cmd-alt-]" => "Cmd-Alt-]",
        "cmd-alt-[" => "Cmd-Alt-[",

        "cmd-," => "Cmd-,",
        "cmd-j" => "Cmd-J",
        "cmd-b" => "Cmd-B",
        "cmd-r" => "Cmd-R",
        "cmd-shift-c" => "Cmd-Shift-C",
        "cmd-shift-i" => "Cmd-Shift-I",
        "cmd-shift-v" => "Cmd-Shift-V",
        "cmd-n" => "Cmd-N",
        "cmd-shift-n" => "Cmd-Shift-N",
        "cmd-w" => "Cmd-W",
        "cmd-shift-t" => "Cmd-Shift-T",
        "cmd-m" => "Cmd-M",
        "cmd-e" => "Cmd-E",
        "cmd-k" => "Cmd-K",
        "cmd-p" => "Cmd-P",
        "ctrl-g" => "Ctrl-G",
        "enter" => "Enter",
        "cmd-enter" => "Cmd-Enter",
        "shift-enter" => "Shift-Enter",
        "escape" => "Esc",
        _ => return Cow::Owned(custom_label(key)),
    };
    Cow::Borrowed(default)
}

fn custom_label(key: &str) -> String {
    let mut label = String::with_capacity(key.len());
    for (index, part) in key.split('-').enumerate() {
        if index > 0 {
            label.push('-');
        }
        match part {
            "cmd" => label.push_str("Cmd"),
            "ctrl" => label.push_str("Ctrl"),
            "alt" => label.push_str("Alt"),
            "shift" => label.push_str("Shift"),
            "fn" => label.push_str("Fn"),
            "enter" => label.push_str("Enter"),
            "escape" => label.push_str("Esc"),
            "space" => label.push_str("Space"),
            "tab" => label.push_str("Tab"),
            "left" => label.push_str("Left"),
            "right" => label.push_str("Right"),
            "up" => label.push_str("Up"),
            "down" => label.push_str("Down"),
            other => label.extend(other.chars().flat_map(char::to_uppercase)),
        }
    }
    label
}

pub fn composer(empty: bool, voice: bool, dictating: bool, cx: &App) -> SharedString {
    if dictating {
        return "Esc to cancel".into();
    }
    if cfg!(target_os = "macos") && empty && !voice {
        return "Hold left Option-Space to dictate".into();
    }
    let hint = composer_with(key("composer.send", cx), key("composer.queue", cx));
    match key("composer.edit", cx) {
        Some(key) => format!("{hint}, {key} to edit").into(),
        None => hint,
    }
}

fn composer_with(
    send: Option<Cow<'static, str>>,
    queue: Option<Cow<'static, str>>,
) -> SharedString {
    if send.as_deref() == Some("Enter") && queue.as_deref() == Some("Cmd-Enter") {
        return "Enter to send, Cmd-Enter to queue".into();
    }
    let mut hint = String::new();
    match send {
        Some(key) => {
            hint.push_str(&key);
            hint.push_str(" to send");
        }
        None => hint.push_str("Send button to send"),
    }
    hint.push_str(", ");
    match queue {
        Some(key) => {
            hint.push_str(&key);
            hint.push_str(" to queue");
        }
        None => hint.push_str("queue shortcut unbound"),
    }
    hint.into()
}

pub fn review(cx: &App) -> SharedString {
    review_with(key("composer.send", cx).as_deref())
}

fn review_with(key: Option<&str>) -> SharedString {
    match key {
        Some("Enter") => "Enter sends it, with what you type as its summary".into(),
        Some(key) => format!("{key} sends it, with what you type as its summary").into(),
        None => "Click Send review, with what you type as its summary".into(),
    }
}

pub fn clear(cx: &App) -> String {
    key("composer.interrupt", cx).map_or_else(
        || "Delete the command text to clear the box".into(),
        |k| format!("{k} to clear the box"),
    )
}

pub fn takeover(id: &str, what: &str, fallback: &str, cx: &App) -> String {
    takeover_with(key(id, cx), what, fallback)
}

fn takeover_with(key: Option<Cow<'static, str>>, what: &str, fallback: &str) -> String {
    key.map_or_else(
        || format!("{fallback} to take control and {what}."),
        |k| format!("Press {k} again to take control and {what}."),
    )
}

pub fn starting(cx: &App) -> String {
    key("composer.send", cx).map_or_else(
        || "Send shortcut unbound; keep this draft until the session is ready; text only".into(),
        |k| format!("{k} queues it for when the session is ready; text only"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_hint_follows_send_and_unbinding() {
        assert_eq!(
            review_with(Some("Enter")),
            "Enter sends it, with what you type as its summary"
        );
        assert_eq!(
            review_with(Some("Cmd-K")),
            "Cmd-K sends it, with what you type as its summary"
        );
        assert_eq!(
            review_with(None),
            "Click Send review, with what you type as its summary"
        );
    }

    #[test]
    fn catalog_labels_are_borrowed() {
        let values = Overrides::new();
        for entry in CATALOG {
            let Some(default) = entry.default else {
                assert!(key_with(entry.id, &values).is_none());
                continue;
            };
            assert!(matches!(
                key_with(entry.id, &values),
                Some(Cow::Borrowed(_))
            ));
            assert_eq!(label(default), custom_label(default));
        }
    }

    #[test]
    fn custom_labels_preserve_modifiers_and_unicode_uppercase() {
        assert_eq!(label("ctrl-alt-shift-fn-space"), "Ctrl-Alt-Shift-Fn-Space");
        assert_eq!(label("cmd-tab"), "Cmd-Tab");
        assert_eq!(label("ctrl-escape"), "Ctrl-Esc");
        assert_eq!(label("ctrl-ß"), "Ctrl-SS");
    }

    #[test]
    fn effective_labels_follow_overrides_and_unbinding() {
        let mut values = Overrides::new();
        assert_eq!(key_with("composer.send", &values).as_deref(), Some("Enter"));
        assert_eq!(key_with("app.voice", &values), None);
        assert_eq!(
            key_with("app.file_preview", &values).as_deref(),
            Some("Cmd-Shift-V")
        );
        values.insert("composer.send".into(), Some("ctrl-shift-enter".into()));
        assert_eq!(
            key_with("composer.send", &values).as_deref(),
            Some("Ctrl-Shift-Enter")
        );
        values.insert("composer.send".into(), None);
        assert_eq!(key_with("composer.send", &values), None);
        assert_eq!(key_with("unknown", &values), None);
    }

    #[test]
    fn hints_do_not_advertise_unbound_keys() {
        assert_eq!(
            composer_with(None, None),
            "Send button to send, queue shortcut unbound"
        );
        assert_eq!(
            composer_with(Some("Ctrl-Enter".into()), None),
            "Ctrl-Enter to send, queue shortcut unbound"
        );
        assert_eq!(
            takeover_with(None, "send", "Click Send"),
            "Click Send to take control and send."
        );
        assert_eq!(
            takeover_with(Some("Cmd-V".into()), "start voice", "Run /voice"),
            "Press Cmd-V again to take control and start voice."
        );
    }

    #[ev_gui::test]
    fn missing_global_uses_defaults_without_initializing(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            assert!(!cx.has_global::<Shared>());
            assert_eq!(
                composer(false, false, false, cx),
                "Enter to send, Cmd-Enter to queue, Ctrl-G to edit"
            );
            assert!(!cx.has_global::<Shared>());
        });
    }
    #[ev_gui::test]
    fn dictation_hints_stay_fixed_while_normal_hints_follow_overrides(
        cx: &mut ev_gui::TestAppContext,
    ) {
        use ev_gui::AppContext as _;
        cx.update(|cx| {
            let owner = cx.new(|_| super::super::Owner {
                active: Overrides::from([
                    ("composer.send".into(), Some("ctrl-enter".into())),
                    ("composer.queue".into(), None),
                    ("composer.interrupt".into(), None),
                    ("composer.edit".into(), Some("ctrl-o".into())),
                ]),
                snapshot: None,
                busy: false,
                error: None,
            });
            cx.set_global(Shared(owner));
            assert_eq!(
                composer(false, false, false, cx),
                "Ctrl-Enter to send, queue shortcut unbound, Ctrl-O to edit"
            );
            assert_eq!(
                composer(true, true, false, cx),
                "Ctrl-Enter to send, queue shortcut unbound, Ctrl-O to edit"
            );
            assert_eq!(composer(false, false, true, cx), "Esc to cancel");
            assert_eq!(composer(true, false, true, cx), "Esc to cancel");
            if cfg!(target_os = "macos") {
                assert_eq!(
                    composer(true, false, false, cx),
                    "Hold left Option-Space to dictate"
                );
            }
        });
    }
}
