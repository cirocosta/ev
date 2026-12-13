//! The palette's model, ported from the old viewer's `root/palette/tests`:
//! the pieces that do not need the old framework's windows.

use std::sync::Mutex;

use ev_live::{DirectorySnap, SessionKey, SessionStatus, Summary, Tree};

use super::*;
use crate::keys::Action;
use crate::palette_ops::refresh_test::park_work;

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
    let refresh = |palette: &mut Palette, generation, sessions: &[(usize, &str)]| {
        let rows = sessions.iter().map(|&(i, name)| summary(i, name)).collect();
        palette.sync_sessions(&directory(&rows, generation));
    };
    let mut palette = Palette::new(Vec::new(), Scope::All);
    refresh(&mut palette, 1, &[(1, "one"), (2, "two")]);
    palette.move_by(1);
    let before = palette.selected_target();
    refresh(&mut palette, 2, &[(2, "renamed"), (1, "one")]);
    assert_eq!(palette.selected_target(), before);
    assert_eq!(palette.selected(), Some(0));
    refresh(&mut palette, 3, &[(1, "one")]);
    assert_eq!(palette.selected(), None);
    assert!(palette.disarmed());
    assert_eq!(
        palette.enter(),
        None,
        "Enter does nothing until another row"
    );
    refresh(&mut palette, 4, &[(1, "one"), (3, "three")]);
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
    palette.set_file_paths(Ok(vec!["src/main.rs".into()]));
    assert_eq!(labels(&palette), ["main.rs"]);
    assert_eq!(palette.selected(), Some(0));
    palette.set_file_paths(Ok(Vec::new()));
    assert!(palette.disarmed());
    palette.set_file_paths(Ok(vec!["test/main.rs".into()]));
    assert_eq!(palette.selected(), None);
}

#[test]
fn a_same_count_file_update_replaces_the_candidate() {
    let mut palette = Palette::new(Vec::new(), Scope::Files);
    palette.set_file_paths(Ok(vec!["old.rs".into()]));
    assert_eq!(labels(&palette), ["old.rs"]);
    palette.set_file_paths(Ok(vec!["new.rs".into()]));
    assert_eq!(labels(&palette), ["new.rs"]);
    assert!(palette.disarmed());
}

#[test]
fn old_file_rows_cannot_open_while_the_replacement_builds() {
    let mut palette = Palette::new(Vec::new(), Scope::Files);
    palette.set_file_paths(Ok(vec!["old.rs".into()]));
    let old = Target::File("old.rs".into());
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    palette.hook(Arc::new(move |kind, _| {
        if kind == "files" {
            started_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
    }));
    palette.set_file_paths(Ok((0..600).map(|i| format!("new-{i}.rs")).collect()));
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let (shown, enter, pick) = (
        labels(&palette) == ["old.rs"],
        palette.enter(),
        palette.pick(&old),
    );
    release_tx.send(()).unwrap();
    assert_eq!((shown, enter, pick), (true, None, None));
    palette.settle();
    assert!(!labels(&palette).contains(&"old.rs"));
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
    palette.set_file_paths(Err("offline".into()));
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

#[test]
fn narrowing_restores_corpus_order_when_different_scores_become_equal() {
    // exercise both the small direct sort and the worker's grouped sort
    for hits in [2_u32, 1024] {
        let mut items: Vec<_> = (0..hits)
            .map(|i| {
                let title = if i % 2 == 0 { "aaaa seek" } else { "sxxx seek" };
                session(i as usize, title)
            })
            .collect();
        items.push(session(hits as usize, "zzz"));
        let mut palette = Palette::new(items, Scope::Sessions);
        palette.filter("s");
        palette.settle();
        let by_score: Vec<_> = (1..hits).step_by(2).chain((0..hits).step_by(2)).collect();
        assert_eq!(palette.ranked.order, by_score);
        let before = palette.visited();
        palette.filter("se");
        palette.settle();
        assert_eq!(
            palette.visited() - before,
            u64::from(hits),
            "only previous hits"
        );
        let by_index: Vec<_> = (0..hits).collect();
        assert_eq!(palette.ranked.order, by_index, "all match at byte five");
    }
}

#[test]
fn tied_scores_keep_tab_worker_and_corpus_order_when_narrowing() {
    let names = ["main", "a main", "domain", "make index", "资料", "État"];
    let mut items: Vec<_> = (0..1_000)
        .map(|i| {
            let mut row = session(i, names[i % names.len()]);
            row.worker = i % 5 == 0;
            row
        })
        .collect();
    items.push(Item::new(
        "Action",
        "main".into(),
        String::new(),
        Target::Action(Action::Files),
    ));
    items.extend(["main", "map/main", "domain", "make index"].map(|p| Item::file(p.into())));
    let waker = Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
    let recent: FxHashMap<_, _> = [(key(60), 3), (key(48), 3), (key(42), 0)]
        .into_iter()
        .collect();
    let mut palette = Palette::with_recent(waker, items, Scope::All, recent.clone());
    palette.settle();
    let corpus = Arc::clone(&palette.ranked.corpus);
    for scope in [Scope::All, Scope::Sessions, Scope::Files, Scope::Actions] {
        palette.switch_to(scope);
        palette.settle();
        for text in ["m", "ma", "mai", "main", "资料", "ét", "ev mac", "z"] {
            let query = Query::new(text);
            let matcher = query.matcher(false);
            let mut expected = Vec::new();
            let end = corpus.sessions.len() + corpus.others.len() + corpus.files.len();
            for i in 0..u32::try_from(end).unwrap() {
                let item = corpus.item(i).unwrap();
                if !(item.scope() == scope || scope == Scope::All && item.scope() != Scope::Files) {
                    continue;
                }
                if let Some(rank) = item.fields.rank(&matcher) {
                    let tie = match &item.target {
                        Target::Session(k) => (
                            false,
                            recent.get(k).copied().unwrap_or(usize::MAX),
                            item.worker,
                            i,
                        ),
                        _ => (true, 0, false, i),
                    };
                    expected.push((rank, tie));
                }
            }
            expected.sort_unstable();
            palette.filter(text);
            palette.settle();
            let order: Vec<_> = expected.into_iter().map(|(_, (_, _, _, i))| i).collect();
            assert_eq!(palette.ranked.order, order, "{scope:?} {text}");
        }
    }
}

fn summary(i: usize, title: &str) -> Arc<Summary> {
    Arc::new(Summary {
        key: key(i),
        title: title.into(),
        status: SessionStatus::Idle,
        updated_ms: 0,
        parent: None,
        depth: 0,
        cwd: "/work".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    })
}

#[test]
fn session_context_keeps_the_original_fields_and_separators() {
    let mut row = (*summary(0, "Title")).clone();
    row.project = Some("Éditeur".into());
    row.key = SessionKey::new("東京", "Item-42");
    row.cwd = "/work/Δ".into();
    row.status = SessionStatus::Running;
    for (parent, suffix) in [(None, ""), (Some(key(1)), " · worker")] {
        row.parent = parent;
        let item = Item::of_summary(&row, &FxHashMap::default());
        assert_eq!(item.detail, "Éditeur · 東京");
        assert_eq!(
            item.context,
            format!("Éditeur · 東京 · running{suffix}\n/work/Δ\nItem-42")
        );
    }
}

fn directory(rows: &Tree<Arc<Summary>>, generation: u64) -> DirectorySnap {
    // field by field: the snapshot also holds a private index by key
    let mut snap = DirectorySnap::empty();
    snap.rows = rows.clone();
    snap.generation = generation;
    // the list of changes is the diff of the two
    snap.full = true;
    snap
}

/// A palette over `n` sessions, with every item built.
fn over(n: usize) -> (Palette, Tree<Arc<Summary>>) {
    let rows: Tree<Arc<Summary>> = (0..n)
        .map(|i| summary(i, &format!("session {i}")))
        .collect();
    let mut palette = Palette::new(Vec::new(), Scope::All);
    palette.sync_sessions(&directory(&rows, 1));
    palette.settle();
    assert_eq!(palette.len(), n, "every session is a row");
    (palette, rows)
}

#[test]
fn one_changed_session_costs_the_same_items_for_a_thousand_and_fifty_thousand() {
    let mut built = Vec::new();
    for n in [1_000, 50_000] {
        let (mut palette, mut rows) = over(n);
        rows.set(n / 2, summary(n / 2, "renamed"));
        let before = built_here();
        palette.sync_sessions(&directory(&rows, 2));
        built.push(built_here() - before);
        palette.settle();
        assert_eq!(palette.len(), n);
    }
    assert_eq!(built, [1, 1], "one item for one session, at any size");
}

#[test]
fn recency_follows_the_session_when_directory_items_change() {
    let waker = Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
    let recent = [(key(980), 0), (key(940), 1)].into_iter().collect();
    let mut palette = Palette::with_recent(waker, Vec::new(), Scope::All, recent);
    let mut rows: Tree<_> = (0..1_000).map(|i| summary(i, "matching")).collect();
    palette.sync_sessions(&directory(&rows, 1));
    palette.settle();
    assert_eq!(palette.enter(), Some(Target::Session(key(980))));
    palette.filter("mat");
    palette.settle();
    assert_eq!(palette.enter(), Some(Target::Session(key(980))));

    // the first edit rebuilds a recent session, the second replaces it
    // with a new key at the same position.
    rows.set(980, summary(980, "match renamed"));
    palette.sync_sessions(&directory(&rows, 2));
    palette.settle();
    assert_eq!(palette.enter(), Some(Target::Session(key(980))));
    rows.set(980, summary(1001, "matching"));
    palette.sync_sessions(&directory(&rows, 3));
    palette.settle();
    assert!(palette.disarmed());
    assert_eq!(palette.row(0).unwrap().target, Target::Session(key(940)));
    palette.filter("");
    palette.settle();
    assert_eq!(palette.enter(), Some(Target::Session(key(940))));
}

#[test]
fn a_scope_that_does_not_search_sessions_builds_and_refreshes_none() {
    let (mut palette, mut rows) = over(2_000);
    palette.choose_scope(Scope::Files);
    palette.settle();
    let before = (built_here(), palette.built_off_thread());
    rows.set(5, summary(5, "renamed"));
    assert!(!palette.sessions_behind(3), "files do not search sessions");
    palette.sync_sessions(&directory(&rows, 2));
    palette.settle();
    assert_eq!(
        (built_here(), palette.built_off_thread()),
        before,
        "the session items were not touched"
    );
    // back in a scope that has use for them, they catch up
    palette.choose_scope(Scope::Sessions);
    assert!(palette.sessions_behind(2));
    palette.sync_sessions(&directory(&rows, 2));
    palette.settle();
    assert_eq!(built_here() - before.0, 1, "only the changed session");
    palette.filter("renamed");
    palette.settle();
    assert_eq!(labels(&palette), ["renamed"]);
}

#[test]
fn files_build_no_session_items_and_sessions_no_file_items() {
    let (mut palette, _rows) = over(2_000);
    let before = palette.built_off_thread();
    palette.set_file_paths(Ok((0..600).map(|i| format!("src/f{i}.rs")).collect()));
    palette.settle();
    // the files were built, once, by the worker
    assert_eq!(palette.built_off_thread() - before, 600);
    assert_eq!(palette.len(), 2_000, "All lists no files");
}

fn with_quit() -> Palette {
    Palette::new(
        vec![Item::new(
            "Action",
            "Quit".into(),
            String::new(),
            Target::Action(Action::Quit),
        )],
        Scope::All,
    )
}

#[test]
fn enter_waits_for_matching_sessions_when_the_first_catalog_is_building() {
    let mut palette = with_quit();
    let (parked, reached) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    palette.hook(Arc::new(move |kind, _| {
        if kind == "build" {
            parked.send(()).expect("reader");
            let _ = released.lock().expect("channel").recv();
        }
    }));
    let rows = (0..1_000)
        .map(|i| summary(i, if i == 999 { "Quit" } else { "other" }))
        .collect();
    palette.sync_sessions(&directory(&rows, 1));
    reached
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("build parked");
    assert!(!palette.current());
    // A delayed Enter must not activate an unrelated result after an edit.
    palette.filter("no-such-session");
    assert_eq!(palette.enter(), None);
    palette.filter("action:quit");
    assert!(!palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Action(Action::Quit)));
    palette.filter("quit");
    assert_eq!(palette.enter(), None);
    palette.switch_to(Scope::Actions);
    assert!(!palette.take_queued_enter());
    palette.switch_to(Scope::All);
    palette.filter("quit");
    let pending = (
        palette.enter(),
        palette.current(),
        palette.take_queued_enter(),
    );
    release.send(()).expect("worker");
    assert_eq!(pending, (None, false, false));
    palette.settle();
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(999))));
    assert!(!palette.take_queued_enter());
}

fn queued_enter_during_growth(before: usize, added: usize, wait_for: &'static str) {
    let mut palette = with_quit();
    let mut rows: Tree<_> = (0..before).map(|i| summary(i, "other")).collect();
    palette.sync_sessions(&directory(&rows, 1));
    palette.settle();
    if wait_for == "build" {
        palette.switch_to(Scope::Files);
        palette.query.set_text("quit");
    }
    rows.splice(
        before..before,
        (before..before + added).map(|i| summary(i, "Quit")),
    );
    let (parked, reached) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    let ui = std::thread::current().id();
    palette.hook(Arc::new(move |kind, _| {
        if kind == wait_for && std::thread::current().id() != ui {
            parked.send(()).unwrap();
            let _ = released.lock().unwrap().recv();
        }
    }));
    let snap = Arc::new(directory(&rows, 2));
    if wait_for == "build" {
        palette.edit_scope(Scope::All);
    } else {
        palette.query.set_text("quit");
        palette.edit_field();
    }
    palette.apply_input(Some(&snap), true);
    reached
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker parked");
    let provisional = palette.enter();
    release.send(()).unwrap();
    assert_eq!(provisional, None);
    palette.settle();
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(before))));
}

#[test]
fn enter_waits_when_a_scope_switch_needs_a_new_catalog() {
    queued_enter_during_growth(1, 999, "build");
}

#[test]
fn enter_waits_when_a_directory_edit_crosses_the_inline_limit() {
    queued_enter_during_growth(rank::INLINE_MAX - 1, 1, "rank");
}

#[test]
fn enter_waits_for_the_snapshot_seen_during_an_older_build() {
    let mut palette = with_quit();
    let (parked, reached) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    palette.hook(Arc::new(move |kind, seq| {
        if kind == "build" && seq == 1 {
            parked.send(()).unwrap();
            let _ = released.lock().unwrap().recv();
        }
    }));
    let mut rows: Tree<_> = (0..1_000).map(|i| summary(i, "other")).collect();
    palette.sync_sessions(&directory(&rows, 1));
    reached
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("build parked");
    rows.splice(1_000..1_000, [summary(1_000, "Quit")]);
    let snap = Arc::new(directory(&rows, 2));
    palette.query.set_text("quit");
    palette.edit_field();
    palette.apply_input(Some(&snap), true);
    let pending = palette.enter();
    release.send(()).unwrap();
    assert_eq!(pending, None);
    palette.settle();
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(1_000))));
    // catch up with one changed row rather than rebuilding the catalog.
    assert_eq!(palette.built_off_thread(), 1_000);
}

#[test]
fn a_wake_during_the_initial_build_keeps_the_newer_directory() {
    let mut palette = with_quit();
    let build = park_work(&palette, "build");
    let mut rows: Tree<_> = (0..1_000).map(|i| summary(i, "other")).collect();
    palette.sync_sessions(&directory(&rows, 1));
    build.next();
    palette.filter("quit");
    rows.splice(0..1, [summary(0, "Quit")]);
    palette.follow(Some(&Arc::new(directory(&rows, 2))));
    build.release.send(()).unwrap();
    palette.settle();
    assert_eq!(palette.enter(), Some(Target::Session(key(0))));
}

fn machine(name: &str) -> ev_live::MachineSnap {
    ev_live::MachineSnap {
        name: name.into(),
        status: ev_live::MachineStatus::Connected,
        sessions: 0,
    }
}

#[test]
fn an_old_session_build_cannot_undo_a_new_machine_selection() {
    let mut palette = with_quit();
    let gate = park_work(&palette, "build");
    let rows = (0..1_000).map(|i| summary(i, "other")).collect();
    let first = Arc::new(directory(&rows, 1));
    palette.apply_input(Some(&first), false);
    gate.next();
    palette.apply_input(Some(&first), false);

    let mut next = directory(&rows, 2);
    next.machines = Arc::from([machine("new")]);
    let next = Arc::new(next);
    palette.query.set_text("machine:new");
    palette.edit_field();
    palette.apply_input(Some(&next), true);
    let target = Some(Target::Machine("new".into()));
    assert_eq!(palette.selected_target(), target);
    drop(gate);
    palette.settle();
    assert_eq!(palette.enter(), target);
}

#[test]
fn changing_machines_and_sessions_ranks_one_catalog() {
    let mut palette = with_quit();
    let count = rank::INLINE_MAX - 2;
    let mut rows: Tree<_> = (0..count).map(|i| summary(i, "other")).collect();
    let mut before = directory(&rows, 1);
    before.machines = Arc::from([machine("mac"), machine("gone")]);
    let before = Arc::new(before);
    palette.apply_input(Some(&before), false);
    palette.settle();
    let gate = park_work(&palette, "rank");
    palette.filter("quit");
    gate.next();

    // Forgetting an empty machine takes the old corpus down to the
    // inline limit. A session in this same snapshot takes it back up.
    rows.splice(count..count, [summary(count, "Quit")]);
    let mut next = directory(&rows, 2);
    next.machines = Arc::from([machine("mac")]);
    let next = Arc::new(next);
    palette.apply_input(Some(&next), false);
    let early = palette.enter();
    drop(gate);
    assert_eq!(early, None);
    palette.settle();
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(count))));
}

#[test]
fn a_directory_change_after_the_wake_keeps_enter_pending_until_the_frame() {
    let mut palette = with_quit();
    let mut rows: Tree<_> = (0..1_000).map(|i| summary(i, "other")).collect();
    palette.sync_sessions(&directory(&rows, 1));
    palette.settle();
    let gate = park_work(&palette, "rank");
    palette.filter("quit");
    gate.next();
    assert_eq!(palette.enter(), None);
    gate.release.send(()).unwrap();
    palette.ranker.wait_idle();
    assert!(palette.poll());
    // The rank is in but the UI has not dispatched the queued Enter.
    rows.splice(0..1, [summary(0, "Quit")]);
    palette.apply_input(Some(&Arc::new(directory(&rows, 2))), false);
    gate.next();
    let early = palette.take_queued_enter();
    drop(gate);
    assert!(!early);
    palette.settle();
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(0))));
}

#[test]
fn a_ready_enter_requests_a_frame_even_when_the_rows_are_identical() {
    let (mut palette, _) = over(1_000);
    palette.filter("session 7");
    palette.settle();
    let gate = park_work(&palette, "rank");
    palette.filter("session 7");
    gate.next();
    assert_eq!(palette.enter(), None);
    drop(gate);
    palette.ranker.wait_idle();
    assert!(palette.poll(), "the frame must dispatch Enter");
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(7))));
}

#[test]
fn input_frame_syncs_the_directory_before_adopting_a_finished_search() {
    let mut palette = with_quit();
    let mut rows: Tree<_> = (0..1_000).map(|i| summary(i, "other")).collect();
    palette.sync_sessions(&directory(&rows, 1));
    palette.settle();
    let (parked, reached) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    palette.hook(Arc::new(move |kind, _| {
        if kind == "rank" {
            parked.send(()).unwrap();
            let _ = released.lock().unwrap().recv();
        }
    }));
    let wait = || {
        reached
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("rank parked")
    };
    palette.filter("quit");
    wait();
    rows.splice(1_000..1_000, [summary(1_000, "Quit")]);
    let snap = Arc::new(directory(&rows, 2));
    release.send(()).unwrap();
    palette.ranker.wait_idle();
    // the old rank finished between frames. the first Enter arrives
    // in the frame that also learns of the new matching session.
    palette.apply_input(Some(&snap), false);
    wait();
    let pending = palette.enter();
    release.send(()).unwrap();
    assert_eq!(pending, None);
    palette.settle();
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(1_000))));
}

#[test]
fn a_result_for_a_superseded_query_is_never_shown() {
    use std::sync::mpsc;
    let (mut palette, _rows) = over(2_000);
    palette.filter("");
    palette.settle();
    // park the first search after it has its answer, before it
    // publishes
    let (parked, reached) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    let (parked, hook_released) = (Mutex::new(parked), Arc::clone(&released));
    palette.hook(Arc::new(move |kind, seq| {
        if kind == "rank" {
            parked.lock().expect("channel").send(seq).expect("reader");
            hook_released.lock().expect("channel").recv().ok();
        }
    }));
    palette.filter("session 1999");
    let first = reached.recv().expect("the first search parked");
    // the reader typed on: a second query is asked while the first waits
    palette.filter("session 7");
    release.send(()).expect("worker");
    let second = reached.recv().expect("the second search parked");
    assert!(second > first);
    assert!(!palette.poll(), "nothing was published");
    assert!(
        !palette.current() && palette.len() == 2_000,
        "the rows are still the ones of the first list: nothing of the
         superseded query shows"
    );
    palette.move_by(17);
    assert_eq!(palette.selected_target(), Some(Target::Session(key(17))));
    assert_eq!(palette.enter(), None);
    assert!(!palette.take_queued_enter());
    release.send(()).expect("worker");
    assert!(palette.settle());
    assert!(palette.current());
    // the first query's best row would have been "session 1999"
    assert_eq!(labels(&palette)[0], "session 7");
    assert_eq!(palette.parsed().text(), "session 7");
    assert_eq!(palette.top(), 0);
    assert_eq!(palette.selected(), Some(0));
    assert!(palette.take_queued_enter());
    assert_eq!(palette.enter(), Some(Target::Session(key(7))));
    assert!(!palette.take_queued_enter());
}

#[test]
fn moving_while_a_refresh_waits_keeps_the_new_selection() {
    let (mut palette, mut rows) = over(2_000);
    let (parked, reached) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    palette.hook(Arc::new(move |kind, _| {
        if kind == "rank" {
            parked.send(()).expect("reader");
            let _ = released.lock().expect("channel").recv();
        }
    }));
    rows.splice(0..1, []);
    palette.sync_sessions(&directory(&rows, 2));
    reached
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("rank parked");
    palette.move_by(17);
    release.send(()).expect("worker");
    assert!(palette.settle());
    assert_eq!(palette.selected(), Some(16));
    assert_eq!(palette.enter(), Some(Target::Session(key(17))));
}

#[test]
fn a_list_asked_for_an_older_generation_of_items_does_not_replace_a_newer_one() {
    use std::sync::mpsc;
    let (mut palette, mut rows) = over(2_000);
    let (parked, reached) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (parked, released) = (Mutex::new(parked), Mutex::new(released));
    palette.hook(Arc::new(move |kind, seq| {
        if kind == "rank" {
            parked.lock().expect("channel").send(seq).expect("reader");
            released.lock().expect("channel").recv().ok();
        }
    }));
    palette.filter("session 3");
    reached.recv().expect("parked");
    // a session changed while the list of the old items was parked
    rows.set(3, summary(3, "session 3 renamed"));
    palette.sync_sessions(&directory(&rows, 2));
    release.send(()).expect("worker");
    reached.recv().expect("the list of the new items parked");
    release.send(()).expect("worker");
    palette.settle();
    assert!(labels(&palette).contains(&"session 3 renamed"));
    assert!(!labels(&palette).contains(&"session 3"));
}

#[test]
fn a_small_scope_visits_only_its_own_items_after_a_large_all() {
    let rows: Tree<Arc<Summary>> = (0..50_000)
        .map(|i| summary(i, &format!("session {i}")))
        .collect();
    let actions = (0..3)
        .map(|i| {
            Item::new(
                "Action",
                format!("Action {i}"),
                String::new(),
                Target::Action(Action::Quit),
            )
        })
        .collect();
    let mut palette = Palette::new(actions, Scope::All);
    palette.sync_sessions(&directory(&rows, 1));
    palette.settle();
    assert_eq!(palette.len(), 50_003, "All lists everything");
    let built = palette.built_off_thread();
    let before = palette.visited();
    palette.choose_scope(Scope::Actions);
    palette.settle();
    assert_eq!(palette.len(), 3);
    assert_eq!(
        palette.visited() - before,
        3,
        "the suggestions walk the actions"
    );
    let before = palette.visited();
    palette.filter("action 1");
    palette.settle();
    assert_eq!(palette.visited() - before, 3, "a query walks the actions");
    assert_eq!(palette.built_off_thread(), built, "nothing is rebuilt");
}
