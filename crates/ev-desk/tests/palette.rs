//! The command palette through the window (`docs/ev-view/commands.md`,
//! "Palette"): how it opens, what it lists, what Enter does for each
//! kind, and where the keyboard goes back to.

mod common;

use common::{Rig, calm};
use ev_desk::palette::{Palette, Scope, Target};
use ev_host::{Key, Modifiers, code};

fn open(rig: &mut Rig) {
    rig.cmd('k', code::K);
    assert!(rig.desk().palette().is_some(), "Cmd-K opens the palette");
}

fn palette(rig: &mut Rig) -> &Palette {
    rig.desk().palette().expect("the palette is open")
}

fn labels(rig: &mut Rig) -> Vec<String> {
    let p = palette(rig);
    (0..p.len())
        .filter_map(|at| p.row(at))
        .map(|item| item.label.clone())
        .collect()
}

fn press(rig: &mut Rig, key: Key) {
    rig.key(key, Modifiers::NONE, 0);
}

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned()
}

#[test]
fn cmd_k_opens_in_all_and_the_same_key_or_escape_closes_it_with_the_keyboard_back_in_the_box() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('l', code::L);
    rig.type_text("draft ");
    open(&mut rig);
    assert_eq!(palette(&mut rig).scope(), Scope::All);
    // the query takes the typing, not the box below
    rig.type_text("close");
    assert_eq!(palette(&mut rig).query.text(), "close");
    assert_eq!(composer_text(&mut rig), "draft ");
    rig.cmd('k', code::K);
    assert!(rig.desk().palette().is_none(), "the same key closes it");
    rig.type_text("more");
    assert_eq!(composer_text(&mut rig), "draft more", "focus came back");
    open(&mut rig);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().palette().is_none(), "Escape closes it");
    rig.type_text("!");
    assert_eq!(composer_text(&mut rig), "draft more!");
}

#[test]
fn the_palette_is_modal_and_a_click_outside_closes_it() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    // the scrim covers the toolbar too: a click on its Home button
    // closes the palette and does not run Home
    let before = rig.desk().start_page();
    rig.click_label("Home");
    assert_eq!(rig.desk().start_page(), before, "input below is blocked");
    assert!(rig.desk().palette().is_none(), "the click closed it");
    // and a click on the window outside the panel closes it
    open(&mut rig);
    rig.click(600.0, 700.0);
    assert!(rig.desk().palette().is_none());
}

#[test]
fn the_scrim_covers_the_whole_window() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    let (w, h) = Rig::window_size();
    assert_eq!(rig.rect_of("Close palette"), Some((0.0, 0.0, w, h)));
}

#[test]
fn an_empty_query_suggests_and_typing_filters_and_ranks_an_exact_name_first() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    let suggestions = labels(&mut rig);
    assert!(suggestions.len() > 3, "suggestions show: {suggestions:?}");
    // the open session is not suggested, and appears once you type
    let open_title = rig.desk().header_title().to_owned();
    assert!(!suggestions.contains(&open_title));
    rig.type_text("toggle changes");
    assert_eq!(labels(&mut rig)[0], "Toggle Changes");
    // an action's second column is its key now
    assert_eq!(
        palette(&mut rig).row(0).expect("a row").detail,
        "Cmd-Shift-C"
    );
    // an exact name beats a name that merely contains it
    rig.cmd('a', code::A);
    rig.type_text("quit");
    assert_eq!(labels(&mut rig)[0], "Quit");
}

#[test]
fn scopes_change_by_prefix_by_ctrl_digit_and_by_click() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("action: tab");
    assert_eq!(palette(&mut rig).scope(), Scope::Actions);
    let found = labels(&mut rig);
    assert!(found.contains(&"Close Tab".to_owned()), "{found:?}");
    assert!(!found.contains(&"Quit".to_owned()), "{found:?}");
    assert!(
        !found.contains(&"Open Palette".to_owned()),
        "Open Palette is not an action of the list"
    );
    rig.cmd('a', code::A);
    rig.type_text("x");
    for (digit, scope) in [
        (2, Scope::Sessions),
        (3, Scope::Commands),
        (4, Scope::Actions),
        (5, Scope::Machines),
        (6, Scope::Files),
        (1, Scope::All),
    ] {
        let (c, hw) = common::digit(digit);
        rig.key(Key::char(c), Modifiers::CTRL, hw);
        assert_eq!(palette(&mut rig).scope(), scope, "Ctrl-{digit}");
        assert_eq!(palette(&mut rig).query.text(), "x", "the query stays");
    }
    rig.click_label("Machines");
    assert_eq!(palette(&mut rig).scope(), Scope::Machines);
    rig.click_label("Actions");
    assert_eq!(palette(&mut rig).scope(), Scope::Actions);
}

#[test]
fn up_and_down_wrap_and_enter_or_tab_runs_an_action() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("action: ");
    let count = palette(&mut rig).len();
    assert_eq!(palette(&mut rig).selected(), Some(0));
    press(&mut rig, Key::Up);
    assert_eq!(palette(&mut rig).selected(), Some(count - 1), "Up wraps");
    press(&mut rig, Key::Down);
    assert_eq!(palette(&mut rig).selected(), Some(0), "Down wraps");
    // Enter runs the action: Toggle Sidebar
    rig.cmd('a', code::A);
    rig.type_text("action: toggle sidebar");
    assert!(rig.desk().sidebar_open());
    press(&mut rig, Key::Enter);
    assert!(rig.desk().palette().is_none());
    assert!(!rig.desk().sidebar_open(), "the action ran");
    // Tab runs the selected row too
    open(&mut rig);
    rig.type_text("action: toggle sidebar");
    press(&mut rig, Key::Tab);
    assert!(rig.desk().sidebar_open());
    assert!(rig.desk().palette().is_none());
}

#[test]
fn enter_on_a_session_opens_it_and_on_a_command_writes_it_into_the_box() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let other = common::key_of(&rig, 7);
    open(&mut rig);
    rig.type_text(&other.id[..12]);
    // a pasted ID prefix finds the session
    let first = palette(&mut rig).row(0).expect("a row").target.clone();
    assert_eq!(first, Target::Session(other.clone()));
    press(&mut rig, Key::Enter);
    assert_eq!(rig.desk().active_key(), Some(&other));
    // Commands: the command goes into the box and does not run
    open(&mut rig);
    rig.type_text("command: model");
    assert_eq!(labels(&mut rig)[0], "/model");
    press(&mut rig, Key::Enter);
    assert_eq!(composer_text(&mut rig), "/model ");
    assert!(rig.desk().palette().is_none());
}

#[test]
fn a_machine_row_says_its_page_is_not_built_and_quit_runs_from_the_palette() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("machine: ");
    press(&mut rig, Key::Enter);
    assert_eq!(rig.desk().notice(), Some("Machine pages are not built yet"));
    open(&mut rig);
    rig.type_text("action: quit");
    press(&mut rig, Key::Enter);
    assert!(rig.desk().quit_requested());
}

#[test]
fn cmd_p_lists_the_workspace_files_asked_for_folder_by_folder_and_opens_one() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    assert_eq!(palette(&mut rig).scope(), Scope::Files);
    rig.settle("the root is asked for", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["src/", "README.md"]));
    // the folder found in the listing is asked for too
    rig.settle("src is asked for", |_| bus.dir_calls() == ["", "src"]);
    bus.answer_dir(1, Ok(&["main.rs", "lib.rs"]));
    rig.settle("the files are listed", |desk| {
        desk.palette().is_some_and(|p| p.len() == 3)
    });
    rig.type_text("main");
    assert_eq!(labels(&mut rig), ["main.rs"]);
    press(&mut rig, Key::Enter);
    // the palette's file row opens the file in a tab, as the tree does
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert_eq!(bus.file_calls()[0].0, "src/main.rs");
    assert_eq!(rig.desk().file_tabs().len(), 1);
    assert!(rig.desk().file_tabs().shown.is_some());
    assert_eq!(rig.desk().notice(), None);
}

#[test]
fn cmd_p_does_nothing_without_an_open_session() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(rig.desk().tabs().is_empty());
    rig.cmd('p', code::P);
    assert!(rig.desk().palette().is_none());
    // Cmd-K still opens, and Files then says there is no session
    open(&mut rig);
    rig.type_text("file: x");
    assert!(palette(&mut rig).note().contains("Open a session"));
}

#[test]
fn an_open_palette_pays_for_the_sessions_that_changed_and_not_for_all_of_them() {
    // sessions whose summaries change a hundred times a second: what a
    // generation costs the palette is counted in items the UI thread
    // built, which no load on the machine changes
    for sessions in [1_000, 6_000] {
        let params = ev_live::Params {
            sessions,
            summary_changes_per_sec: 100.0,
            ..calm()
        };
        let mut rig = Rig::new_paused(params, 1);
        rig.settle("every session is listed", |desk| {
            desk.sidebar().snapshot().total as usize >= sessions
        });
        open(&mut rig);
        rig.settle("the palette has the sessions", |desk| {
            desk.palette_mut().is_some_and(|p| {
                p.settle();
                p.len() >= sessions / 2
            })
        });
        let first = rig.desk().sidebar().snapshot().generation;
        let before = ev_desk::palette::built_here();
        rig.settle("generations came in", |desk| {
            desk.sidebar().snapshot().generation >= first + 5
        });
        let generations = rig.desk().sidebar().snapshot().generation - first;
        let built = ev_desk::palette::built_here() - before;
        assert!(
            built <= 3 * generations,
            "{sessions} sessions: {built} items built in {generations} generations"
        );
    }
}

#[test]
fn an_open_palette_draws_no_frame_for_worker_results_that_change_nothing() {
    // summaries churn while the palette shows a query no session matches:
    // the worker keeps answering, and no answer changes what is drawn
    let params = ev_live::Params {
        sessions: 2_000,
        summary_changes_per_sec: 5_000.0,
        ..calm()
    };
    // no tab: nothing streams but the directory
    let mut rig = Rig::new(params, 0);
    rig.settle("every session is listed", |desk| {
        desk.sidebar().snapshot().total >= 2_000
    });
    rig.desk().set_sidebar_open(false);
    open(&mut rig);
    rig.type_text("toggle");
    rig.settle("the palette ranked the query", |desk| {
        desk.palette_mut().is_some_and(|p| {
            p.settle();
            !p.is_empty()
        })
    });
    let shown = labels(&mut rig);
    // the slot's own generation: with no frame, the sidebar's copy stays
    let directory = rig.desk().hub().directory();
    std::thread::sleep(std::time::Duration::from_millis(50));
    // one frame takes the newest directory: the palette asks the worker
    // again, and what the worker answers must not draw again by itself
    rig.nudge();
    let first = directory.generation();
    let before = rig.frames();
    rig.settle("generations came in", |_| {
        directory.generation() >= first + 40
    });
    let drawn = rig.frames() - before;
    let generations = directory.generation() - first;
    assert_eq!(labels(&mut rig), shown, "the rows did not change");
    assert_eq!(
        drawn, 0,
        "{drawn} frames in {generations} generations for answers that changed nothing"
    );
}
