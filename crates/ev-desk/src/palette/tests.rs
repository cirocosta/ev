//! The palette's model, ported from the old viewer's `root/palette/tests`:
//! the pieces that do not need the old framework's windows.

use ev_live::SessionKey;

use super::*;
use crate::keys::Action;

fn key(i: usize) -> SessionKey {
    SessionKey::new("mac", &format!("{i:032x}"))
}

fn session(i: usize, label: &str) -> Item {
    Item::new(
        "Session",
        label.into(),
        "ev on mac".into(),
        Target::Session(key(i)),
    )
}

fn labels(palette: &Palette) -> Vec<&str> {
    (0..palette.len())
        .filter_map(|at| palette.row(at))
        .map(|item| item.label.as_str())
        .collect()
}

#[test]
fn prefixes_are_explicit_and_unknown_colons_remain_text() {
    assert_eq!(
        scoped_query(" ACTION: toggle changes"),
        (Some(Scope::Actions), "toggle changes")
    );
    assert_eq!(
        scoped_query("file:src/main"),
        (Some(Scope::Files), "src/main")
    );
    assert_eq!(scoped_query("https://example"), (None, "https://example"));
    assert_eq!(scoped_query("src/name:thing"), (None, "src/name:thing"));
}

#[test]
fn file_rows_preserve_paths_and_normalize_only_search_fields() {
    for (path, name, dir) in [
        ("Makefile", "Makefile", ""),
        ("src/Main.rs", "Main.rs", "src"),
        ("資料/ÉTAT.rs", "ÉTAT.rs", "資料"),
        ("a directory/a file.rs", "a file.rs", "a directory"),
    ] {
        let item = Item::file(path.into());
        assert_eq!(item.kind, "File");
        assert_eq!(item.label, name);
        assert_eq!(item.detail, dir);
        assert_eq!(item.context, path);
        assert!(matches!(item.target, Target::File(ref p) if p == path));
    }
    let mut palette = Palette::new(vec![Item::file("view/src/main.rs".into())], Scope::Files);
    palette.filter("src/main");
    assert_eq!(labels(&palette), ["main.rs"]);
}

#[test]
fn every_ranked_result_is_reachable_and_query_edits_reset_selection() {
    let items = (0..64)
        .map(|i| session(i, &format!("Session {i}")))
        .collect();
    let mut palette = Palette::new(items, Scope::All);
    assert_eq!(palette.len(), 64);
    palette.move_by(12);
    assert_eq!(palette.selected(), Some(12));
    assert_eq!(palette.selected_target(), Some(Target::Session(key(12))));
    palette.move_by(64);
    assert_eq!(palette.selected(), Some(12), "Down wraps all the way round");
    palette.move_by(-13);
    assert_eq!(palette.selected(), Some(63), "Up from the first wraps");
    palette.filter("session 63");
    assert_eq!(labels(&palette), ["Session 63"]);
    assert_eq!(palette.selected(), Some(0));
    palette.filter("missing");
    palette.move_by(1);
    assert_eq!(palette.selected(), None);
}

#[test]
fn the_selection_stays_in_the_ten_rows_in_view() {
    let items = (0..64)
        .map(|i| session(i, &format!("Session {i}")))
        .collect();
    let mut palette = Palette::new(items, Scope::All);
    for _ in 0..SHOWN {
        palette.move_by(1);
    }
    assert_eq!(palette.selected(), Some(SHOWN));
    assert_eq!(palette.top(), 1);
    palette.move_by(-1);
    palette.move_by(-1);
    assert_eq!(
        palette.top(),
        1,
        "moving up inside the view does not scroll"
    );
    palette.move_by(-8);
    assert_eq!(palette.top(), 0);
    // Up from the first wraps to the last, which shows
    palette.move_by(-1);
    assert_eq!(palette.selected(), Some(63));
    assert_eq!(palette.top(), 63 + 1 - SHOWN);
}

#[test]
fn empty_defaults_mix_categories_but_explicit_search_finds_hidden_sessions() {
    let mut items: Vec<_> = (0..20)
        .map(|i| session(i, &format!("Session {i}")))
        .collect();
    items[0].hide_default = true;
    items[1].hide_default = true;
    items.push(Item::new(
        "Command",
        "/help".into(),
        "Help".into(),
        Target::Command("/help"),
    ));
    items.push(Item::new(
        "Action",
        "Toggle Changes".into(),
        "Cmd-Shift-C".into(),
        Target::Action(Action::Unbuilt("app.changes")),
    ));
    items.push(Item::new(
        "Machine",
        "mac".into(),
        "machine page".into(),
        Target::Machine("mac".into()),
    ));
    let mut palette = Palette::new(items, Scope::All);
    assert_eq!(
        &labels(&palette)[..4],
        ["Session 2", "Toggle Changes", "/help", "mac"]
    );
    palette.filter("session 0");
    assert_eq!(labels(&palette)[0], "Session 0");
    palette.filter("action: changes");
    assert_eq!(labels(&palette), ["Toggle Changes"]);
    palette.filter("machine: mac");
    assert_eq!(labels(&palette), ["mac"]);
}

#[test]
fn refresh_preserves_identity_and_removal_disarms_enter() {
    let mut palette = Palette::new(vec![session(1, "one"), session(2, "two")], Scope::All);
    palette.move_by(1);
    let before = palette.selected_target();
    palette.replace_items(vec![session(2, "renamed"), session(1, "one")], false);
    assert_eq!(palette.selected_target(), before);
    assert_eq!(palette.selected(), Some(0));
    palette.replace_items(vec![session(1, "one")], false);
    assert_eq!(palette.selected(), None);
    assert!(palette.disarmed());
    assert_eq!(
        palette.enter(),
        None,
        "Enter does nothing until another row"
    );
    palette.replace_items(vec![session(1, "one"), session(3, "three")], false);
    assert_eq!(palette.selected(), None);
    palette.move_by(1);
    assert_eq!(palette.selected(), Some(0));
    assert!(!palette.disarmed());
    assert_eq!(palette.enter(), Some(Target::Session(key(1))));
}

#[test]
fn first_file_arrival_selects_a_match_but_never_rearms_a_removed_target() {
    let mut palette = Palette::new(Vec::new(), Scope::Files);
    palette.filter("main");
    palette.set_files(Ok(vec![Item::file("src/main.rs".into())]));
    assert_eq!(labels(&palette), ["main.rs"]);
    assert_eq!(palette.selected(), Some(0));
    palette.set_files(Ok(Vec::new()));
    assert!(palette.disarmed());
    palette.set_files(Ok(vec![Item::file("test/main.rs".into())]));
    assert_eq!(palette.selected(), None);
}

#[test]
fn files_request_is_lazy_once_per_palette_and_unavailable_without_session() {
    let mut palette = Palette::new(Vec::new(), Scope::All);
    assert!(!palette.wants_files());
    assert_eq!(palette.files, Files::NotRequested);
    palette.filter("file:main");
    assert!(!palette.wants_files());
    assert_eq!(palette.files, Files::Unavailable);
    assert!(palette.note().contains("Open a session"));
    palette.files = Files::NotRequested;
    palette.context = Some(key(9));
    assert!(palette.wants_files());
    assert_eq!(palette.files, Files::Loading);
    assert!(!palette.wants_files(), "asked once");
    palette.set_files(Err("offline".into()));
    assert_eq!(palette.note(), "offline");
    assert!(!palette.wants_files());
    assert_eq!(palette.files, Files::Failed("offline".into()));
}

#[test]
fn scope_controls_remove_the_prefix_and_keep_the_rest() {
    let mut palette = Palette::new(vec![session(1, "one")], Scope::All);
    palette.query.set_text("action: close");
    palette.filter("action: close");
    assert_eq!(palette.scope(), Scope::Actions);
    palette.choose_scope(Scope::Sessions);
    assert_eq!(palette.query.text(), "close");
    assert_eq!(palette.scope(), Scope::Sessions);
}

#[test]
fn restrictive_query_extensions_agree_with_full_scans() {
    let items: Vec<_> = (0..200)
        .map(|i| session(i, &format!("Session {i} alpha")))
        .collect();
    let mut narrowed = Palette::new(items.clone(), Scope::All);
    narrowed.filter("sess");
    narrowed.filter("session 1");
    let mut full = Palette::new(items, Scope::All);
    full.filter("session 1");
    assert_eq!(labels(&narrowed), labels(&full));
}
