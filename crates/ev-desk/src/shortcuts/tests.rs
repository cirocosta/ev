use super::*;

/// All defaults behind `docs/desk.md#application-shortcuts` and
/// `docs/desk.md#message-box-shortcuts`. The empty string means unbound.
const DOCUMENTED: &[(&str, &str)] = &[
    ("app.quit", "Cmd-Q"),
    ("app.settings", "Cmd-,"),
    ("app.palette", "Cmd-K"),
    ("app.files", "Cmd-P"),
    ("app.new_session", "Cmd-N"),
    ("app.new_directory", "Cmd-Shift-N"),
    ("app.next", "Cmd-J"),
    ("app.close_tab", "Cmd-W"),
    ("app.reopen_tab", "Cmd-Shift-T"),
    ("app.recovery_drafts", "Cmd-Alt-Shift-R"),
    ("app.minimize", "Cmd-M"),
    ("app.sidebar", "Cmd-B"),
    ("app.inspector", "Cmd-R"),
    ("app.explorer", "Cmd-E"),
    ("app.changes", "Cmd-Shift-C"),
    ("app.file_preview", "Cmd-Shift-V"),
    ("app.terminal", "Ctrl-`"),
    ("app.new_terminal", "Cmd-T"),
    ("app.move_tab_left", "Cmd-Alt-Shift-Left"),
    ("app.move_tab_right", "Cmd-Alt-Shift-Right"),
    ("app.move_beside", "Cmd-Alt-Right"),
    ("app.promote_surface", "Cmd-Alt-Up"),
    ("app.move_next_column", "Cmd-Ctrl-Alt-Right"),
    ("app.move_previous_column", "Cmd-Ctrl-Alt-Left"),
    ("app.next_pane", "Cmd-Alt-]"),
    ("app.previous_pane", "Cmd-Alt-["),
    ("app.widen_pane", "Cmd-Alt-="),
    ("app.narrow_pane", "Cmd-Alt--"),
    ("app.swap_companion", "Cmd-Alt-S"),
    ("app.collapse_auxiliary", "Cmd-Alt-Down"),
    ("app.close_column", "Cmd-Alt-W"),
    ("app.voice", ""),
    // the desk's own: the old viewer had a toolbar button, not a command
    ("app.compact", ""),
    // the desk's own too: the old title bar's timeline button
    ("app.timeline", ""),
    ("app.focus_composer", ""),
    ("app.turn_prompt", ""),
    ("app.transcript", ""),
    ("composer.edit", "Ctrl-G"),
];

fn chord(text: &str) -> Chord {
    Chord::parse(text).unwrap()
}

fn press(text: &str) -> KeyEvent {
    let chord = chord(text);
    let (character, named) = match chord.key {
        Key::Char(c) => (Some(c), None),
        Key::Named(named) => (None, Some(named)),
    };
    KeyEvent {
        modifiers: chord.modifiers,
        character,
        named,
        physical: None,
    }
}

fn error_of(keymap: Result<Keymap, Error>) -> String {
    keymap.expect_err("expected a refusal").to_string()
}

const ALL: Focus = Focus {
    composer: true,
    terminal: false,
};

#[test]
fn the_defaults_are_the_documented_table() {
    let keymap = Keymap::defaults();
    let shown: Vec<(&str, String)> = keymap
        .bindings()
        .iter()
        .map(|binding| {
            let words = binding.chord.map(|chord| chord.words());
            (binding.entry.id, words.unwrap_or_default())
        })
        .collect();
    let mut documented: Vec<(&str, String)> = DOCUMENTED
        .iter()
        .map(|(id, key)| (*id, (*key).to_owned()))
        .collect();
    documented.sort();
    let mut actual = shown;
    actual.sort();
    assert_eq!(actual, documented);
    assert!(keymap.bindings().iter().all(|binding| !binding.modified()));
}

#[test]
fn every_default_key_finds_its_command() {
    let keymap = Keymap::defaults();
    let mut checked = 0;
    for binding in keymap.bindings() {
        let Some(chord) = binding.chord else { continue };
        let found = keymap.lookup(&press(&chord.canonical()), ALL);
        assert_eq!(found.map(|e| e.id), Some(binding.entry.id), "{chord}");
        checked += 1;
    }
    assert!(checked > 10, "only {checked} default keys were checked");
}

#[test]
fn scope_decides_where_a_key_applies() {
    let keymap = Keymap::defaults();
    let id = |text: &str, composer, terminal| {
        keymap
            .lookup(&press(text), Focus { composer, terminal })
            .map(|e| e.id)
    };
    assert_eq!(id("enter", true, false), None);
    assert_eq!(id("enter", false, false), None);
    assert_eq!(id("escape", false, false), None);
    // Cmd-Shift-C copies in a terminal, so the command stays out of it.
    assert_eq!(id("cmd-shift-c", false, false), Some("app.changes"));
    assert_eq!(id("cmd-shift-c", false, true), None);
    assert_eq!(id("cmd-q", false, true), Some("app.quit"));
    assert_eq!(id("cmd-q", true, false), Some("app.quit"));
    assert_eq!(id("cmd-shift-q", false, false), None);
}

#[test]
fn bindings_work_on_other_layouts_by_physical_key() {
    let keymap = Keymap::defaults();
    // Russian layout: Cmd-K types 'к' on the physical K key.
    let event = KeyEvent {
        modifiers: chord("cmd-k").modifiers,
        character: Some('к'),
        physical: Physical::from_code("KeyK"),
        ..KeyEvent::default()
    };
    assert_eq!(
        keymap.lookup(&event, ALL).map(|e| e.id),
        Some("app.palette")
    );
    // a layout that types a different character on the comma key.
    let event = KeyEvent {
        modifiers: chord("cmd-,").modifiers,
        character: Some('ж'),
        physical: Physical::from_code("Comma"),
        ..KeyEvent::default()
    };
    assert_eq!(
        keymap.lookup(&event, ALL).map(|e| e.id),
        Some("app.settings")
    );
    // the typed character wins over the physical key.
    let mut keymap = keymap;
    keymap = keymap
        .with("app.new_session", Some(chord("cmd-ж")))
        .unwrap();
    let event = KeyEvent {
        modifiers: chord("cmd-k").modifiers,
        character: Some('ж'),
        physical: Physical::from_code("KeyK"),
        ..KeyEvent::default()
    };
    assert_eq!(
        keymap.lookup(&event, ALL).map(|e| e.id),
        Some("app.new_session")
    );
}

#[test]
fn an_inactive_typed_binding_still_tries_the_physical_key() {
    let typed = chord("cmd-к");
    let keymap = Keymap::defaults()
        .with("composer.edit", Some(typed))
        .unwrap();
    let event = KeyEvent {
        modifiers: typed.modifiers,
        character: Some('к'),
        physical: Physical::from_code("KeyK"),
        ..KeyEvent::default()
    };
    assert_eq!(
        keymap.lookup(&event, ALL).map(|e| e.id),
        Some("composer.edit")
    );
    assert_eq!(
        keymap.lookup(&event, Focus::default()).map(|e| e.id),
        Some("app.palette")
    );
}

#[test]
fn an_override_replaces_the_default_and_frees_it() {
    let keymap = Keymap::defaults()
        .with("app.palette", Some(chord("cmd-shift-p")))
        .unwrap();
    assert_eq!(
        keymap.lookup(&press("cmd-shift-p"), ALL).map(|e| e.id),
        Some("app.palette")
    );
    assert_eq!(keymap.lookup(&press("cmd-k"), ALL), None);
    assert!(keymap.binding("app.palette").is_some_and(Binding::modified));
    assert!(keymap.binding("app.quit").is_some_and(|b| !b.modified()));
    // the freed key may go to another command.
    let keymap = keymap.with("app.minimize", Some(chord("cmd-k"))).unwrap();
    assert_eq!(
        keymap.holder(&chord("cmd-k")).map(|e| e.id),
        Some("app.minimize")
    );
    // reset restores the default, and then the clash is back.
    assert_eq!(
        error_of(keymap.reset("app.palette")),
        "Open Palette conflicts with Minimize."
    );
}

#[test]
fn null_means_no_key_and_reset_means_default() {
    let keymap = Keymap::defaults().with("app.minimize", None).unwrap();
    assert!(
        keymap
            .binding("app.minimize")
            .is_some_and(|b| b.chord.is_none() && b.modified())
    );
    assert_eq!(keymap.lookup(&press("cmd-m"), ALL), None);
    let keymap = keymap.reset("app.minimize").unwrap();
    assert_eq!(
        keymap.lookup(&press("cmd-m"), ALL).map(|e| e.id),
        Some("app.minimize")
    );
    // an unbound-by-default command takes a key.
    let keymap = keymap.with("app.voice", Some(chord("cmd-alt-v"))).unwrap();
    assert_eq!(
        keymap.lookup(&press("cmd-alt-v"), ALL).map(|e| e.id),
        Some("app.voice")
    );
}

#[test]
fn the_documented_refusals_use_the_documented_words() {
    let keymap = Keymap::defaults();
    let refuse = |id: &str, text: &str| error_of(keymap.with(id, Some(chord(text))));
    assert_eq!(
        refuse("app.quit", "q"),
        "Application shortcuts require Command or Control to protect typing."
    );
    assert_eq!(
        refuse("app.quit", "shift-alt-q"),
        "Application shortcuts require Command or Control to protect typing."
    );
    assert_eq!(
        refuse("composer.edit", "g"),
        "Printable composer shortcuts require Command or Control."
    );
    assert_eq!(
        refuse("composer.edit", "space"),
        "Printable composer shortcuts require Command or Control."
    );
    let reserved = "That shortcut is reserved for text editing, file editing, or tab navigation.";
    for text in [
        "cmd-1",
        "cmd-shift-]",
        "cmd-f",
        "cmd-s",
        "ctrl-w",
        "cmd-a",
        "cmd-c",
        "cmd-left",
    ] {
        assert_eq!(refuse("app.quit", text), reserved, "{text}");
    }
    assert_eq!(refuse("app.quit", "cmd-enter"), reserved);
    assert_eq!(
        refuse("app.quit", "cmd-,"),
        "Open Settings conflicts with Quit."
    );
    assert_eq!(
        refuse("app.settings", "cmd-q"),
        "Open Settings conflicts with Quit."
    );
}

#[test]
fn basic_composer_keys_are_fixed_and_old_overrides_are_retired() {
    let keymap = Keymap::decode(Some(br#"{"composer.send":null,"composer.queue":"cmd-j","composer.newline":"ctrl-enter","composer.interrupt":"f5","app.sidebar":"cmd-o"}"#)).unwrap();
    assert_eq!(
        keymap.binding("app.sidebar").unwrap().chord,
        Some(chord("cmd-o"))
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&keymap.encode()).unwrap(),
        serde_json::json!({"app.sidebar":"cmd-o"})
    );
    for id in [
        "composer.send",
        "composer.queue",
        "composer.newline",
        "composer.interrupt",
    ] {
        assert!(keymap.binding(id).is_none());
        assert!(keymap.with(id, None).is_err());
    }
    assert!(keymap.with("composer.edit", Some(chord("enter"))).is_err());
    assert!(keymap.with("composer.edit", Some(chord("cmd-g"))).is_ok());
}

#[test]
fn a_retired_panel_binding_does_not_discard_other_shortcuts() {
    let keymap = Keymap::decode(Some(
        br#"{"app.assistant_panel":"cmd-u","app.settings":"cmd-u"}"#,
    ))
    .unwrap();
    assert!(keymap.binding("app.assistant_panel").is_none());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&keymap.encode()).unwrap(),
        serde_json::json!({"app.settings":"cmd-u"})
    );
}

#[test]
fn the_file_round_trips_and_holds_only_changes() {
    assert_eq!(Keymap::defaults().encode(), b"{}");
    let keymap = Keymap::defaults()
        .with("app.palette", Some(chord("cmd-shift-p")))
        .unwrap()
        .with("app.minimize", None)
        .unwrap();
    let text = String::from_utf8(keymap.encode()).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"app.palette": "cmd-shift-p", "app.minimize": null})
    );
    assert!(text.contains('\n'), "pretty printed for people");
    let again = Keymap::decode(Some(text.as_bytes())).unwrap();
    assert_eq!(again.encode(), keymap.encode());
    assert_eq!(
        again.lookup(&press("cmd-shift-p"), ALL).map(|e| e.id),
        Some("app.palette")
    );
}

#[test]
fn the_documented_example_file_loads() {
    let text = br#"{
  "app.palette": "cmd-shift-p",
  "app.minimize": null
}"#;
    let keymap = Keymap::decode(Some(text)).unwrap();
    assert_eq!(keymap.lookup(&press("cmd-m"), ALL), None);
    assert_eq!(
        keymap.lookup(&press("cmd-shift-p"), ALL).map(|e| e.name),
        Some("Open Palette")
    );
}

#[test]
fn a_hand_written_file_is_normalized_and_checked() {
    let loaded = |text: &str| Keymap::decode(Some(text.as_bytes()));
    // case, modifier order, and aliases.
    let keymap = loaded(r#"{"app.palette": "Shift-Command-P"}"#).unwrap();
    assert_eq!(
        keymap.binding("app.palette").unwrap().chord,
        Some(chord("cmd-shift-p"))
    );
    // no file and an empty object are the defaults.
    let defaults = Keymap::decode(None).unwrap();
    assert_ne!(defaults.bindings().len(), 0, "the defaults have bindings");
    assert!(defaults.bindings().iter().all(|b| !b.modified()));
    assert!(loaded("{}").is_ok());
    // the retired id is dropped, not an error.
    assert!(loaded(r#"{"app.expand_children": "cmd-y"}"#).is_ok());
    assert_eq!(
        error_of(loaded(r#"{"app.zoom": "cmd-z"}"#)),
        "Unknown shortcut app.zoom. Correct the file and Reload."
    );
    assert!(error_of(loaded("[1]")).starts_with("Invalid shortcuts file: "));
    assert!(error_of(loaded("{ nope")).ends_with(". Correct it and Reload."));
    assert!(error_of(loaded(r#"{"app.quit": 5}"#)).starts_with("Invalid shortcuts file: "));
    assert_eq!(
        error_of(loaded(r#"{"app.quit": "cmd-k cmd-s"}"#)),
        "Use one keystroke, not a chord."
    );
    assert_eq!(
        error_of(loaded(r#"{"app.quit": "cmd-shift"}"#)),
        "Press a key, not only a modifier."
    );
    assert_eq!(
        error_of(loaded(r#"{"app.quit": "cmd-k"}"#)),
        "Open Palette conflicts with Quit."
    );
}

#[test]
fn the_list_for_a_palette_is_in_catalog_order_with_names() {
    let keymap = Keymap::defaults();
    let first = keymap.bindings().first().unwrap();
    assert_eq!(
        (first.entry.name, first.shown()),
        ("Quit", chord("cmd-q").to_string())
    );
    let names: Vec<_> = keymap.bindings().iter().map(|b| b.entry.name).collect();
    assert_eq!(names.len(), CATALOG.len());
    assert!(names.contains(&"Next Session Needing You"));
}

#[test]
fn a_key_pinned_to_its_default_stays_in_the_file() {
    // a pin equals today's default; a save of another change keeps it
    let read = Keymap::decode(Some(br#"{"app.quit": "cmd-q"}"#)).unwrap();
    let saved = read.with("app.minimize", None).unwrap();
    let back: serde_json::Value = serde_json::from_slice(&saved.encode()).unwrap();
    assert_eq!(
        back,
        serde_json::json!({"app.quit": "cmd-q", "app.minimize": null})
    );
    // and what was read is written as read
    let same: serde_json::Value = serde_json::from_slice(&read.encode()).unwrap();
    assert_eq!(same, serde_json::json!({"app.quit": "cmd-q"}));
    // Reset is what removes a pin
    let reset = saved.reset("app.quit").unwrap();
    let back: serde_json::Value = serde_json::from_slice(&reset.encode()).unwrap();
    assert_eq!(back, serde_json::json!({"app.minimize": null}));
}
