//! Changes as a tab of its own: opened, focused, restored and closed with
//! its session.
use super::*;
use crate::root::persistence::Snapshot;
use crate::root::workbench::Workbench;
use crate::{attention::Seen, root::fixture};
use ev_gui::{Entity, TestAppContext, VisualTestContext};

fn key() -> Key {
    ("mac".into(), format!("{:032x}", 5))
}

fn changes() -> Surface {
    Surface::Changes { owner: key() }
}

fn opened(cx: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.select_tab(&key(), cx);
        root
    });
    cx.run_until_parked();
    (root, cx)
}

fn session(root: &Entity<Root>, cx: &mut VisualTestContext) -> Entity<crate::session::SessionView> {
    root.read_with(cx, |root, _| root.retained[&key()].clone())
}

/// The tab is in the workbench once, focused, and its view is open.
fn assert_focused_once(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.read_with(cx, |root, cx| {
        assert_eq!(root.workbench.focused, Some(changes()));
        let count = root
            .workbench
            .columns
            .iter()
            .flat_map(|c| c.tabs.iter())
            .filter(|tab| **tab == changes())
            .count();
        assert_eq!(count, 1);
        assert_eq!(root.selected, Some(key()), "the owner stays selected");
        assert!(root.retained[&key()].read(cx).changes_tab().is_some());
    });
}

fn close(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| root.close_surface(&changes(), cx));
    cx.run_until_parked();
    root.read_with(cx, |root, cx| {
        assert!(!root.workbench.contains(changes()));
        assert_eq!(root.workbench.focused, Some(Surface::Session(key())));
        assert!(root.retained[&key()].read(cx).changes_tab().is_none());
    });
}

#[ev_gui::test]
fn each_entry_point_opens_or_focuses_the_tab(cx: &mut TestAppContext) {
    let (root, cx) = opened(cx);
    let view = session(&root, cx);
    // the bar button.
    for _ in 0..2 {
        root.update(cx, |root, cx| {
            root.activate_surface(&Surface::Session(key()), cx);
        });
        cx.redraw();
        let button = cx.debug_bounds("changes-toggle").unwrap().center();
        cx.simulate_click(button, ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert_focused_once(&root, cx);
    }
    close(&root, cx);
    // Cmd-Shift-C, from the conversation and again from the tab itself.
    for _ in 0..2 {
        cx.dispatch_action(crate::session::ToggleChanges);
        cx.run_until_parked();
        assert_focused_once(&root, cx);
    }
    cx.redraw();
    let focused = cx.update(|window, cx| {
        let tab = view.read(cx).changes_tab().unwrap().clone();
        tab.read(cx).focus.is_focused(window)
    });
    assert!(focused, "the tab takes the keys");
    close(&root, cx);
    // /changes runs the command the session asks the workbench for.
    view.update(cx, crate::session::SessionView::switch_changes);
    cx.run_until_parked();
    assert_focused_once(&root, cx);
    // Esc goes back to the conversation; the tab stays.
    cx.redraw();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.focused, Some(Surface::Session(key())));
        assert!(root.workbench.contains(changes()));
    });
}

#[ev_gui::test]
fn the_tab_is_saved_and_restored(cx: &mut TestAppContext) {
    let mut workbench = Workbench::default();
    workbench.focus(&key());
    workbench.open_changes(&key());
    let json = serde_json::to_value(workbench.session_projection()).unwrap();
    assert_eq!(
        json["columns"][0]["tabs"][1],
        serde_json::json!({"changes": ["mac", key().1]}),
    );
    let saved: Workbench = serde_json::from_value(json).unwrap();
    assert_eq!(saved.columns, workbench.columns);
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.restore_record(
            crate::workbench_store::Restored {
                state: Snapshot {
                    workbench: saved,
                    surfaces: Vec::new(),
                },
                drafts: std::collections::BTreeMap::new(),
            },
            cx,
        );
        root
    });
    cx.run_until_parked();
    cx.redraw();
    assert_focused_once(&root, cx);
    assert!(cx.debug_bounds("session-changes").is_some());
}

#[ev_gui::test]
fn an_old_snapshot_loads_unchanged(_: &mut TestAppContext) {
    let id = key().1;
    // as a viewer without Changes tabs saved it: a session, a file, a terminal.
    let old = serde_json::json!({
        "columns": [{
            "id": 1,
            "tabs": [["mac", id], {"owner": ["mac", id]}, {"owner": ["mac", id], "id": "t"}],
            "active": ["mac", id],
            "width": 560.0,
        }],
        "focused": ["mac", id],
        "next_id": 1,
    });
    let mut restored: Workbench = serde_json::from_value(old).unwrap();
    restored.validate();
    assert_eq!(
        restored.columns[0].tabs,
        [
            Surface::Session(key()),
            Surface::File { owner: key() },
            Surface::Terminal {
                owner: key(),
                id: "t".into(),
            },
        ]
    );
    assert_eq!(restored.focused, Some(Surface::Session(key())));
}

#[ev_gui::test]
fn a_restored_tab_without_its_session_is_dropped(cx: &mut TestAppContext) {
    let mut workbench = Workbench::default();
    workbench.open_changes(&key());
    let saved: Workbench =
        serde_json::from_value(serde_json::to_value(&workbench).unwrap()).unwrap();
    let root = cx.new(|cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.restore_record(
            crate::workbench_store::Restored {
                state: Snapshot {
                    workbench: saved,
                    surfaces: Vec::new(),
                },
                drafts: std::collections::BTreeMap::new(),
            },
            cx,
        );
        root
    });
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.workbench.columns,
            [] as [super::super::workbench::Column; 0]
        );
        assert_eq!(root.tabs, [] as [Key; 0], "nothing binds the absent owner");
    });
}

#[ev_gui::test]
fn closing_the_session_closes_its_tab(cx: &mut TestAppContext) {
    let (root, cx) = opened(cx);
    root.update(cx, |root, cx| {
        root.open_changes(&key(), cx);
        root.workbench.beside(changes());
        root.close_tab_by_reader(&key(), cx);
    });
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.workbench.columns,
            [] as [super::super::workbench::Column; 0]
        );
        assert_eq!(root.workbench.focused, None);
        assert_eq!(root.selected, None);
    });
}

#[ev_gui::test]
fn dragging_the_tab_aside_splits_the_column(cx: &mut TestAppContext) {
    let (root, cx) = opened(cx);
    root.update(cx, |root, cx| root.open_changes(&key(), cx));
    let column = root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.columns.len(), 1);
        root.workbench.columns[0].id
    });
    let modifiers = ev_gui::Modifiers::default();
    cx.redraw();
    let bounds = cx.debug_bounds("peer-column-1").unwrap();
    let from = cx
        .debug_bounds("changes-tab-00000000000000000000000000000005")
        .unwrap()
        .center();
    let to = ev_gui::point(bounds.right() - px(24.), bounds.center().y);
    cx.simulate_mouse_move(from, None, modifiers);
    cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        ev_gui::point(from.x + px(20.), from.y),
        Some(ev_gui::MouseButton::Left),
        modifiers,
    );
    cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
    cx.run_until_parked();
    cx.redraw();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.tab_destination,
            Some(super::super::TabDestination::Split {
                column,
                side: super::super::workbench::Side::Right,
            })
        );
    });
    cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.columns.len(), 2);
        assert_eq!(root.workbench.columns[0].tabs, [Surface::Session(key())]);
        assert_eq!(root.workbench.columns[1].tabs, [changes()]);
    });
    cx.redraw();
    let feed = cx.debug_bounds("transcript-viewport").unwrap();
    let pane = cx.debug_bounds("session-changes").unwrap();
    assert!(feed.right() <= pane.left(), "both show side by side");
}

#[ev_gui::test]
fn a_restored_tab_out_of_focus_leaves_the_keys_alone(cx: &mut TestAppContext) {
    let mut workbench = Workbench::default();
    workbench.focus(&key());
    workbench.open_changes(&key());
    workbench.beside(changes());
    workbench.focus(&key());
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.restore_record(
            crate::workbench_store::Restored {
                state: Snapshot {
                    workbench,
                    surfaces: Vec::new(),
                },
                drafts: std::collections::BTreeMap::new(),
            },
            cx,
        );
        root
    });
    cx.run_until_parked();
    cx.redraw();
    cx.redraw();
    assert!(
        cx.debug_bounds("session-changes").is_some(),
        "the tab draws beside the conversation"
    );
    let view = session(&root, cx);
    let stolen = cx.update(|window, cx| {
        let tab = view.read(cx).changes_tab().unwrap().clone();
        tab.read(cx).focus.is_focused(window)
    });
    assert!(!stolen, "drawing a restored tab does not take the keys");
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.focused, Some(Surface::Session(key())));
    });
}

#[ev_gui::test]
fn closing_the_session_beside_its_tab_does_not_reopen_it(cx: &mut TestAppContext) {
    let (root, cx) = opened(cx);
    root.update(cx, |root, cx| {
        root.open_changes(&key(), cx);
        root.activate_surface(&Surface::Session(key()), cx);
        assert_eq!(
            root.workbench.columns[0].tabs,
            [Surface::Session(key()), changes()],
            "the tab sits right after its session",
        );
        root.close_tab_by_reader(&key(), cx);
    });
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.workbench.columns,
            [] as [super::super::workbench::Column; 0]
        );
        assert_eq!(root.workbench.focused, None);
        assert_eq!(root.selected, None);
        assert!(!root.retained.contains_key(&key()), "nothing keeps it");
    });
}

/// Opens a comment from the Changes tab with its line's button, then types
/// it and presses Enter, as a reader does.
fn comment_by_keyboard(root: &Entity<Root>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        cx.bind_keys(crate::editor::bindings());
        cx.bind_keys(crate::shortcuts::bindings(
            &std::collections::BTreeMap::default(),
        ));
    });
    let view = session(root, cx);
    view.update(cx, |view, cx| {
        view.forget_draft_file();
        view.apply_events(crate::session::diff_events(1, 1), cx);
    });
    let tab = view.read_with(cx, |view, _| view.changes_tab().unwrap().clone());
    tab.update(cx, |tab, cx| tab.set_steps(true, cx));
    cx.redraw();
    // the second line of the first step quotes code; the button shows on hover.
    let button = cx.debug_bounds("changes-comment-2").expect("a step line");
    cx.simulate_mouse_move(button.center(), None, ev_gui::Modifiers::default());
    cx.redraw();
    cx.simulate_click(button.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    cx.redraw();
    let pane = cx
        .debug_bounds("session-changes")
        .expect("the diff stays in view");
    let marker = cx.debug_bounds("comment-source-marker").unwrap();
    assert!(
        pane.contains(&marker.center()),
        "the line marks the comment"
    );
    let composer = cx
        .debug_bounds("comment-composer")
        .expect("the owner's box shows the comment");
    assert!(composer.right() <= pane.left(), "the box is the session's");
    let selected = tab.read_with(cx, |tab, _| (tab.selected, tab.steps));
    cx.simulate_input("jk then a guard");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.redraw();
    assert_eq!(
        tab.read_with(cx, |tab, _| (tab.selected, tab.steps)),
        selected,
        "the keys went to the comment, not the diff"
    );
    view.read_with(cx, |view, _| {
        assert_eq!(view.draft_comments(), ["jk then a guard"]);
    });
    root.read_with(cx, |root, _| {
        assert!(root.workbench.contains(changes()), "the tab stays open");
    });
}

#[ev_gui::test]
fn quoting_from_a_tab_in_the_session_column_shows_the_box(cx: &mut TestAppContext) {
    let (root, cx) = opened(cx);
    root.update(cx, |root, cx| root.open_changes(&key(), cx));
    comment_by_keyboard(&root, cx);
    root.read_with(cx, |root, _| {
        // the conversation got a column of its own, left of the diff.
        assert_eq!(root.workbench.columns.len(), 2);
        assert_eq!(root.workbench.columns[0].tabs, [Surface::Session(key())]);
        assert_eq!(root.workbench.columns[1].tabs, [changes()]);
        assert_eq!(root.workbench.focused, Some(Surface::Session(key())));
    });
}

#[ev_gui::test]
fn quoting_from_a_tab_beside_the_session_types_in_the_box(cx: &mut TestAppContext) {
    let (root, cx) = opened(cx);
    root.update(cx, |root, cx| {
        root.open_changes(&key(), cx);
        root.workbench.beside(changes());
    });
    comment_by_keyboard(&root, cx);
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.columns.len(), 2, "the layout stays");
    });
}
