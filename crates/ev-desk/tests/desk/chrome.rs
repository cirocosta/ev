//! The window's frame, toolbar, tab strip, sidebar and right panel, as
//! the old viewer lays them out: the metrics here are the old viewer's
//! (`ev-view`'s `root/frame.rs`, `session_filters.rs`, `rows.rs`,
//! `tabs.rs`, `layout.rs`), measured from the frame on screen of the
//! headless window (1200 by 800 points).

use crate::common;

use common::{Rig, calm};
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};

/// The rectangle of the first node with this label that is above `below`.
fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map(|n| n.rect())
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

fn rig_with_session() -> Rig {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    rig
}

#[test]
fn the_window_asks_for_the_old_frame() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let window = rig.script.window(rig.window).expect("the window");
    // the close button's top-left corner, as the old window puts it
    assert_eq!(window.traffic_lights(), Some((16.0, 16.0)));
}

#[test]
fn the_sidebar_half_of_the_toolbar_has_the_old_metrics() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(rig.desk().sidebar_open());
    assert_eq!(rig.desk().sidebar_width(), 272.0);
    // navigation starts 80 points in, below the traffic lights, 28 square
    let back = node(&rig, "Back (Cmd-[)").expect("back");
    assert!(
        near(back.x, 80.0) && near(back.w, 28.0) && near(back.h, 28.0),
        "{back:?}"
    );
    assert!(
        near(back.y, (46.0 - 28.0) / 2.0),
        "centered in the 46-point bar: {back:?}"
    );
    let forward = node(&rig, "Forward (Cmd-])").expect("forward");
    assert!(near(forward.x, 80.0 + 28.0 + 4.0), "{forward:?}");
    let home = node(&rig, "Home").expect("home");
    assert!(near(home.x, 144.0), "{home:?}");
    // the toggle is 29 by 21, 72 points from the sidebar's right edge
    let toggle = node(&rig, "Toggle Sidebar").expect("toggle");
    assert!(near(toggle.x, 272.0 - 72.0), "{toggle:?}");
    assert!(near(toggle.w, 29.0) && near(toggle.h, 21.0), "{toggle:?}");
    // the bell is 28 square, 10 points from the edge
    let bell = node(&rig, "Notification center").expect("bell");
    assert!(
        near(bell.x, 272.0 - 10.0 - 28.0) && near(bell.w, 28.0),
        "{bell:?}"
    );
}

#[test]
fn a_narrow_sidebar_moves_the_navigation_below_the_bar() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.desk().set_sidebar_width(240.0);
    rig.nudge();
    let back = node(&rig, "Back (Cmd-[)").expect("back");
    assert!(back.y >= 46.0, "below the 46-point bar: {back:?}");
    assert!(near(back.x, 16.0), "{back:?}");
    // the toggle stays 72 points from the edge
    let toggle = node(&rig, "Toggle Sidebar").expect("toggle");
    assert!(near(toggle.x, 240.0 - 72.0), "{toggle:?}");
}

#[test]
fn a_hidden_sidebar_moves_the_toggle_past_the_traffic_lights() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.desk().set_sidebar_open(false);
    rig.nudge();
    let toggle = node(&rig, "Toggle Sidebar").expect("toggle");
    assert!(near(toggle.x, 80.0), "{toggle:?}");
    assert!(
        node(&rig, "Back (Cmd-[)").is_none(),
        "navigation lives in the sidebar"
    );
}

#[test]
fn the_session_half_has_the_crumbs_and_the_buttons() {
    let mut rig = rig_with_session();
    let title = rig.desk().header_title().to_owned();
    let crumb = node(&rig, "Unassigned").expect("the project crumb");
    // 272 of sidebar, 24 of padding
    assert!(near(crumb.x, 272.0 + 24.0), "{crumb:?}");
    let name = node(&rig, &title).expect("the title");
    assert!(name.y < 46.0, "in the bar: {name:?}");
    // the right panel is open, so its toggle is in the panel's bar, 24
    // points from the window's edge
    let toggle = node(&rig, "Toggle files and session details").expect("panel toggle");
    assert!(near(toggle.x + toggle.w, 1200.0 - 24.0), "{toggle:?}");
    let compact = node(&rig, "Compact, off").expect("compact");
    assert!(
        near(compact.w, 29.0) && near(compact.h, 21.0),
        "{compact:?}"
    );
}

#[test]
fn the_tab_strip_shows_for_one_tab_too() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let (a, b) = (
        rig.desk().sidebar().key_at(0).expect("a"),
        rig.desk().sidebar().key_at(1).expect("b"),
    );
    rig.desk().open_session(&a);
    rig.ready();
    let title =
        |rig: &mut Rig, n: usize| rig.desk().tabs().get(n).map(|t| t.data.label().to_owned());
    let one = title(&mut rig, 0).expect("tab");
    let in_strip = |rig: &Rig, label: &str| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            // the right panel repeats the session's title: not a tab
            .any(|n| {
                n.label() == label && n.rect().y >= 46.0 && n.rect().y < 80.0 && n.rect().x < 900.0
            })
    };
    assert!(in_strip(&rig, &one), "one tab: the strip shows it");
    rig.desk().open_session(&b);
    rig.ready();
    let two = title(&mut rig, 1).expect("tab");
    assert!(
        in_strip(&rig, &one) && in_strip(&rig, &two),
        "two tabs: a strip"
    );
    // each tab is 200 wide and the strip 28 tall
    let tab = node(&rig, &one).expect("tab");
    assert!(near(tab.w, 200.0) && near(tab.h, 28.0), "{tab:?}");
    rig.desk().close_tab(1);
    // closing outside a frame asks for none (a click or a key would have):
    // without the nudge the strip is gone only when a stray frame is due
    rig.nudge();
    assert!(in_strip(&rig, &one), "back to one: the strip stays");
    assert!(node(&rig, &two).is_none(), "and the closed tab is gone");
}

#[test]
fn the_selected_row_is_a_rounded_card_in_from_both_edges() {
    let rig = rig_with_session();
    // the card is a transient instance: 12 points in on both sides of the
    // 271-point list, 53 tall, a corner of 6, in the selected fill
    let card = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .find(|i| {
            i.fill_paint() == Paint::indexed(ev_desk::theme::slots::SELECTED)
                && near(i.corner_radius(), 6.0)
                && near(i.rect().h, 53.0)
        })
        .expect("the selected card");
    let r = card.rect();
    assert!(
        near(r.x, 12.0) && near(r.w, 247.0) && near(r.h, 53.0),
        "{r:?}"
    );
}

#[test]
fn the_search_field_and_the_machine_menu_filter_the_list() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let all = rig.desk().sidebar().len();
    assert!(all > 3);
    // the field is 28 tall inside the filters block
    let field = node(&rig, "Search sessions").expect("the field");
    rig.click(field.x + 20.0, field.y + field.h / 2.0);
    rig.type_text("zzzz-nothing-matches");
    rig.settle("the filter answers", |d| d.sidebar().is_empty());
    // clearing the field brings the list back
    let clear = node(&rig, "Clear search").expect("the clear button");
    assert!(near(clear.w, 18.0), "{clear:?}");
    rig.click(clear.x + clear.w / 2.0, clear.y + clear.h / 2.0);
    rig.settle("the list is back", |d| d.sidebar().len() == all);
    // the machine menu opens as a float and a choice filters
    let trigger = node(&rig, "All machines").expect("the trigger");
    assert!(near(trigger.h, 24.0), "{trigger:?}");
    rig.click(trigger.x + 10.0, trigger.y + 10.0);
    // the menu lists "All machines" and each machine, 27 points tall
    let beta = node(&rig, "beta").expect("the menu lists the machines");
    assert!(
        near(beta.h, 27.0) && beta.y > trigger.y + trigger.h,
        "{beta:?}"
    );
    rig.click(beta.x + 10.0, beta.y + beta.h / 2.0);
    assert_eq!(rig.desk().sidebar_filter().machine.as_deref(), Some("beta"));
    assert!(
        rig.desk().sidebar_filter().menu.is_none(),
        "choosing closes the menu"
    );
    rig.settle("the list is the machine's", |d| {
        !d.sidebar().is_empty()
            && d.sidebar().len() < 40
            && (0..d.sidebar().len()).all(|n| {
                d.sidebar()
                    .row(n)
                    .is_some_and(|r| &*r.summary.key.machine == "beta")
            })
    });
}

#[test]
fn the_right_panel_is_280_wide_switches_tabs_and_folds() {
    let mut rig = rig_with_session();
    assert!(rig.desk().inspector_open());
    assert_eq!(rig.desk().inspector_width(), 280.0);
    let empty = node(&rig, "Automatic").expect("its body says so");
    assert!(empty.x >= 1200.0 - 280.0, "{empty:?}");
    // Files switches the body
    let files = node(&rig, "Files").expect("the Files header");
    rig.click(files.x + 5.0, files.y + 5.0);
    assert!(node(&rig, "Reload files and Git working-tree status").is_some());
    // the toggle hides it, and the main bar's toggle shows it again
    let toggle = node(&rig, "Toggle files and session details").expect("toggle");
    rig.click(toggle.x + 5.0, toggle.y + 5.0);
    assert!(!rig.desk().inspector_open());
    assert!(node(&rig, "Reload files and Git working-tree status").is_none());
    let toggle = node(&rig, "Toggle files and session details").expect("main bar toggle");
    rig.click(toggle.x + 5.0, toggle.y + 5.0);
    assert!(rig.desk().inspector_open());
}

#[test]
fn dragging_the_panel_edge_clamps_folds_and_unfolds() {
    let mut rig = rig_with_session();
    let d = rig.desk();
    d.drag_inspector_to(400.0, 1200.0, 280.0);
    assert_eq!((d.inspector_open(), d.inspector_width()), (true, 400.0));
    // never wider than 640, nor than what leaves the transcript 420
    d.drag_inspector_to(900.0, 1200.0, 280.0);
    assert_eq!(d.inspector_width(), 640.0);
    d.drag_inspector_to(900.0, 900.0, 280.0);
    assert_eq!(d.inspector_width(), 900.0 - 420.0);
    // narrower than 220 holds at 220; under 150 it folds and keeps the
    // width the drag began with
    d.drag_inspector_to(180.0, 1200.0, 280.0);
    assert_eq!((d.inspector_open(), d.inspector_width()), (true, 220.0));
    d.drag_inspector_to(100.0, 1200.0, 280.0);
    assert_eq!((d.inspector_open(), d.inspector_width()), (false, 280.0));
    d.drag_inspector_to(300.0, 1200.0, 280.0);
    assert_eq!((d.inspector_open(), d.inspector_width()), (true, 300.0));
}

#[test]
fn the_panel_collapses_when_the_session_would_lose_its_minimum() {
    let mut rig = rig_with_session();
    let toggle_label = "Toggle files and session details";
    // 272 of sidebar and 280 of panel leave the session 520 at 1072
    for (width, docked) in [
        (1072.0, true),
        (1071.0, false),
        (1400.0, true),
        (820.0, false),
    ] {
        rig.script.resize(rig.window, (width, 900.0), 2.0);
        rig.pump();
        assert_eq!(
            node(&rig, "Automatic").is_some(),
            docked,
            "{width}: the panel's body"
        );
        // the toggle keeps its place at the bar's right end, 24 from the edge
        let toggle = node(&rig, toggle_label).expect("the toggle");
        assert!(
            near(toggle.x + toggle.w, width - 24.0),
            "{width}: {toggle:?}"
        );
        assert_eq!(
            rig.desk().panel_mode() == ev_desk::chrome::inspector::Mode::Docked,
            docked
        );
    }
    // the saved choice is untouched by the window being narrow
    assert!(rig.desk().inspector_open());
}

#[test]
fn the_collapsed_toggle_can_be_reached_by_keyboard_and_opens_the_panel_over_the_session() {
    let mut rig = rig_with_session();
    rig.script.resize(rig.window, (820.0, 900.0), 2.0);
    rig.pump();
    let label = "Toggle files and session details";
    {
        let geometry = rig.script.handler().geometry();
        let toggle = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.label() == label)
            .expect("the toggle");
        assert!(toggle.focusable(), "a button the keyboard can reach");
        assert_eq!(toggle.role(), ev_ui::Role::Button);
    }
    let title = rig.desk().header_title().to_owned();
    let before = node(&rig, &title).expect("the title");
    let toggle = node(&rig, label).expect("toggle");
    rig.click(toggle.x + 5.0, toggle.y + 5.0);
    // over the right of the session, at its own width: the session keeps its width
    let body = node(&rig, "Automatic").expect("the panel is open");
    assert!(body.x >= 820.0 - 280.0, "{body:?}");
    let after = node(&rig, &title).expect("the title");
    assert!(near(before.w, after.w), "{before:?} {after:?}");
    assert!(rig.desk().inspector_open(), "the saved choice is not asked");
    // Escape puts it away
    rig.key(ev_host::Key::Escape, Modifiers::NONE, ev_host::code::ESCAPE);
    assert!(node(&rig, "Automatic").is_none());
    // and the panel's own close does too
    let toggle = node(&rig, label).expect("toggle");
    rig.click(toggle.x + 5.0, toggle.y + 5.0);
    assert!(node(&rig, "Automatic").is_some());
    let close = node(&rig, label).expect("the panel's close");
    rig.click(close.x + 5.0, close.y + 5.0);
    assert!(node(&rig, "Automatic").is_none());
}

#[test]
fn the_project_crumb_goes_before_the_title_loses_width() {
    let mut rig = rig_with_session();
    rig.script.resize(rig.window, (1400.0, 900.0), 2.0);
    rig.pump();
    assert!(
        node(&rig, "Unassigned").is_some_and(|n| n.y < 46.0),
        "wide: the crumb shows"
    );
    // 640 points: 368 for the session, the buttons take most of it
    rig.script.resize(rig.window, (640.0, 900.0), 2.0);
    rig.pump();
    let title = rig.desk().header_title().to_owned();
    assert!(
        node(&rig, &title).is_some_and(|n| n.y < 46.0),
        "the title stays"
    );
    assert!(node(&rig, "Unassigned").is_none(), "the crumb is gone");
}

#[test]
fn the_empty_pages_say_what_the_old_ones_say() {
    // no session was asked for: the new-session page
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(node(&rig, "New session message").is_some());
    // a session that was opened and closed: the card
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    rig.desk().close_tab(0);
    rig.nudge();
    assert!(node(&rig, "New directory session").is_some());
    assert!(node(&rig, "Start without a project").is_some());
    assert!(node(&rig, "Ready when you are").is_some());
}

#[test]
fn a_press_on_the_toolbar_moves_the_window_and_a_double_press_zooms_it() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let press = |rig: &mut Rig, x: f32, y: f32, clicks: u8| {
        let at = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Left),
                clicks,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
        rig.pump();
        rig.send(at(PointerKind::Down));
        rig.pump();
        rig.send(at(PointerKind::Up));
        rig.pump();
    };
    // the session half's empty bar
    press(&mut rig, 700.0, 20.0, 1);
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!((window.drags_started(), window.double_clicks()), (1, 0));
    press(&mut rig, 700.0, 20.0, 2);
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(window.double_clicks(), 1);
    // below the bar nothing moves the window
    press(&mut rig, 700.0, 300.0, 1);
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(
        window.drags_started(),
        1,
        "a press below the bar moves nothing"
    );
}

#[test]
fn dragging_the_sidebar_edge_clamps_folds_and_unfolds() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let d = rig.desk();
    d.drag_sidebar_to(400.0, 272.0);
    assert_eq!((d.sidebar_open(), d.sidebar_width()), (true, 400.0));
    d.drag_sidebar_to(900.0, 272.0);
    assert_eq!(d.sidebar_width(), 480.0);
    d.drag_sidebar_to(170.0, 272.0);
    assert_eq!((d.sidebar_open(), d.sidebar_width()), (true, 200.0));
    // under 150 it hides and keeps the width the drag began with
    d.drag_sidebar_to(120.0, 272.0);
    assert_eq!((d.sidebar_open(), d.sidebar_width()), (false, 272.0));
    d.drag_sidebar_to(300.0, 272.0);
    assert_eq!((d.sidebar_open(), d.sidebar_width()), (true, 300.0));
}

#[test]
fn back_and_forward_walk_the_tabs_visited() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let (a, b) = (
        rig.desk().sidebar().key_at(0).expect("a"),
        rig.desk().sidebar().key_at(1).expect("b"),
    );
    rig.desk().open_session(&a);
    rig.desk().open_session(&b);
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&b));
    // the toolbar's arrow goes back
    rig.click_label("Back (Cmd-[)");
    assert_eq!(rig.desk().active_key(), Some(&a));
    // and Cmd-] goes forward again
    rig.cmd(']', ev_host::code::RIGHT_BRACKET);
    assert_eq!(rig.desk().active_key(), Some(&b));
}

// advance exactly one frame: pumping to idle hides an extra frame of drag lag.
fn drag_one_frame(rig: &mut Rig, label: &str, dx: f32) {
    let rect = node(rig, label).expect("grip");
    let from = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    for (kind, at) in [
        (PointerKind::Moved, from),
        (PointerKind::Down, from),
        (PointerKind::Moved, (from.0 + dx, from.1)),
    ] {
        rig.send(Event::Pointer(Pointer {
            kind,
            position: at,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        assert!(rig.script.frame(rig.window));
    }
    let moved = node(rig, label).expect("moved grip");
    assert!(near(moved.x, rect.x + dx), "{label}: {rect:?} -> {moved:?}");
    rig.nudge();
    assert_eq!(node(rig, label), Some(moved), "a delta applies only once");
}

#[test]
fn sidebar_drag_reaches_geometry_in_the_input_frame() {
    let mut rig = rig_with_session();
    drag_one_frame(&mut rig, "Resize Sidebar", 40.0);
}

#[test]
fn inspector_drag_reaches_geometry_in_the_input_frame() {
    let mut rig = rig_with_session();
    drag_one_frame(&mut rig, "Resize Panel", -40.0);
}
