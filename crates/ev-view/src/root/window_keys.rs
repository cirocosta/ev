//! Window-wide key bindings.

use ev_gui::{Context, WeakEntity};

use super::Root;
use super::workbench::Direction;

/// The File, Window and tab keys act on the window wherever the focus is,
/// even in a view that is not drawn, so they listen app-wide.
pub(super) fn window_keys(
    root: &WeakEntity<Root>,
    window: ev_gui::AnyWindowHandle,
    cx: &mut ev_gui::App,
) {
    fn on<A: ev_gui::Action>(
        root: &WeakEntity<Root>,
        cx: &mut ev_gui::App,
        run: fn(&mut Root, &mut Context<Root>),
    ) {
        let root = root.clone();
        cx.on_action(move |_: &A, cx| {
            let _ = root.update(cx, |root, cx| {
                if !root.recovery_open() {
                    run(root, cx);
                }
            });
        });
    }
    use super::{
        CloseTab, NewDirectorySession, NewSession, NewTerminal, OpenTerminal, ReopenClosedTab,
        SelectLastTab, SelectTab1, SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6,
        SelectTab7, SelectTab8,
    };
    on::<super::MoveTabToNextColumn>(root, cx, |r, cx| {
        r.workbench.move_to_column(Direction::Next);
        r.reveal_focused_column();
        r.focus_composer(cx);
    });
    on::<super::MoveTabToPreviousColumn>(root, cx, |r, cx| {
        r.workbench.move_to_column(Direction::Previous);
        r.reveal_focused_column();
        r.focus_composer(cx);
    });
    on::<super::MoveTabLeft>(root, cx, |r, cx| {
        r.workbench.reorder(Direction::Previous);
        cx.notify();
    });
    on::<super::MoveTabRight>(root, cx, |r, cx| {
        r.workbench.reorder(Direction::Next);
        cx.notify();
    });
    let recovery_root = root.clone();
    cx.on_action(move |_: &super::RecoveryDrafts, cx| {
        let _ = recovery_root.update(cx, Root::show_recovery_drafts);
    });
    on::<super::CloseColumn>(root, cx, |r, cx| {
        r.workbench.close_column();
        cx.notify();
    });
    on::<super::CollapseAuxiliary>(root, cx, Root::collapse_auxiliary);
    on::<super::SwapCompanion>(root, cx, Root::swap_companion);
    on::<super::PromoteSurface>(root, cx, Root::move_beside);
    on::<super::WidenPane>(root, cx, |r, cx| r.resize_focused(40., cx));
    on::<super::NarrowPane>(root, cx, |r, cx| r.resize_focused(-40., cx));
    on::<super::MoveBeside>(root, cx, Root::move_beside);
    on::<super::FocusNextPane>(root, cx, |r, cx| {
        if let Some(key) = r.workbench.adjacent(Direction::Next) {
            r.without_visits(|root| root.activate_surface(&key, cx));
            r.focus_composer(cx);
        }
    });
    on::<super::FocusPreviousPane>(root, cx, |r, cx| {
        if let Some(key) = r.workbench.adjacent(Direction::Previous) {
            r.without_visits(|root| root.activate_surface(&key, cx));
            r.focus_composer(cx);
        }
    });
    on::<NewSession>(root, cx, Root::show_new_session);
    on::<OpenTerminal>(root, cx, Root::open_terminal);
    on::<NewTerminal>(root, cx, Root::new_terminal);
    on::<NewDirectorySession>(root, cx, Root::show_directory);
    on::<CloseTab>(root, cx, Root::close_selected_tab);
    on::<ReopenClosedTab>(root, cx, Root::reopen_closed_tab);
    on::<SelectTab1>(root, cx, |r, cx| r.select_tab_at(Some(0), cx));
    on::<SelectTab2>(root, cx, |r, cx| r.select_tab_at(Some(1), cx));
    on::<SelectTab3>(root, cx, |r, cx| r.select_tab_at(Some(2), cx));
    on::<SelectTab4>(root, cx, |r, cx| r.select_tab_at(Some(3), cx));
    on::<SelectTab5>(root, cx, |r, cx| r.select_tab_at(Some(4), cx));
    on::<SelectTab6>(root, cx, |r, cx| r.select_tab_at(Some(5), cx));
    on::<SelectTab7>(root, cx, |r, cx| r.select_tab_at(Some(6), cx));
    on::<SelectTab8>(root, cx, |r, cx| r.select_tab_at(Some(7), cx));
    on::<SelectLastTab>(root, cx, |r, cx| r.select_tab_at(None, cx));
    on::<super::Back>(root, cx, |r, cx| {
        r.traverse_history(Direction::Previous, cx);
    });
    on::<super::Forward>(root, cx, |r, cx| {
        r.traverse_history(Direction::Next, cx);
    });
    on::<super::Home>(root, cx, Root::show_new_session);
    on::<super::FocusComposer>(root, cx, Root::focus_composer);
    on::<super::TogglePalette>(root, cx, Root::toggle_palette);
    on::<super::OpenFilePicker>(root, cx, Root::toggle_file_picker);
    on::<super::NextNeedingYou>(root, cx, Root::next_needing_you);
    cx.on_action(move |_: &super::Minimize, cx| {
        let _ = window.update(cx, |_, window, _| window.minimize_window());
    });
}
