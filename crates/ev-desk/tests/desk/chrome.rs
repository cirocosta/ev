//! The window's frame, toolbar, tab strip, sidebar and right panel, as
//! the old viewer lays them out: the metrics here are the old viewer's
//! (`ev-view`'s `root/frame.rs`, `session_filters.rs`, `rows.rs`,
//! `tabs.rs`, `layout.rs`), measured from the frame on screen of the
//! headless window (1200 by 800 points).

use crate::common;

use common::{Rig, calm};
use ev_desk::chrome::toolbar::{BACK, FORWARD};
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, code};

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
    assert_eq!(window.traffic_lights(), Some((16.0, 11.0)));
}

#[test]
fn the_sidebar_half_of_the_toolbar_has_the_old_metrics() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(rig.desk().sidebar_open());
    assert_eq!(rig.desk().sidebar_width(), 272.0);
    // navigation starts 80 points in, below the traffic lights, 28 square
    let back = node(&rig, BACK).expect("back");
    assert!(
        near(back.x, 80.0) && near(back.w, 28.0) && near(back.h, 28.0),
        "{back:?}"
    );
    assert!(
        near(back.y, (36.0 - 28.0) / 2.0),
        "centered in the 36-point row: {back:?}"
    );
    let forward = node(&rig, FORWARD).expect("forward");
    assert!(near(forward.x, 80.0 + 28.0 + 4.0), "{forward:?}");
    // the toggle and the bell are 28 square, 4 apart, the bell's box
    // ending 8 from the sidebar's edge, where the rows' cards end
    let toggle = node(&rig, "Toggle Sidebar").expect("toggle");
    assert!(
        near(toggle.x, 272.0 - 8.0 - 28.0 - 4.0 - 28.0),
        "{toggle:?}"
    );
    assert!(near(toggle.w, 28.0) && near(toggle.h, 28.0), "{toggle:?}");
    let bell = node(&rig, "Notification center").expect("bell");
    assert!(
        near(bell.x, 272.0 - 8.0 - 28.0) && near(bell.w, 28.0),
        "{bell:?}"
    );
}

#[test]
fn a_narrow_sidebar_moves_the_navigation_below_the_bar() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.desk().set_sidebar_width(208.0);
    rig.nudge();
    let back = node(&rig, BACK).expect("back");
    assert!(back.y >= 36.0, "below the 36-point row: {back:?}");
    // its box on the fill edge, 8 in, so its arrow sits on the text edge
    assert!(near(back.x, 8.0), "{back:?}");
    // the toggle stays as far from the edge
    let toggle = node(&rig, "Toggle Sidebar").expect("toggle");
    assert!(near(toggle.x, 208.0 - 68.0), "{toggle:?}");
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
        node(&rig, BACK).is_none(),
        "navigation lives in the sidebar"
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
            .any(|n| n.label() == label && n.rect().y < 36.0 && n.rect().x >= 272.0)
    };
    assert!(in_strip(&rig, &one), "one tab: the strip shows it");
    rig.desk().open_session(&b);
    rig.ready();
    let two = title(&mut rig, 1).expect("tab");
    assert!(
        in_strip(&rig, &one) && in_strip(&rig, &two),
        "two tabs: a strip"
    );
    // a roomy strip uses the same capped width for both tabs
    let tab = node(&rig, &one).expect("tab");
    assert!(near(tab.h, 28.0) && near(tab.w, 216.0), "{tab:?}");
    assert!(near(tab.y, 4.0), "centered in the 36-point strip: {tab:?}");
    rig.desk().close_tab(1);
    // closing outside a frame asks for none (a click or a key would have):
    // without the nudge the strip is gone only when a stray frame is due
    rig.nudge();
    assert!(in_strip(&rig, &one), "back to one: the strip stays");
    assert!(node(&rig, &two).is_none(), "and the closed tab is gone");
}

#[test]
fn the_selected_row_is_a_rounded_card_in_from_both_edges() {
    let mut rig = rig_with_session();
    // the card is a transient instance: 8 points in on both sides of the
    // 272-point list (one chrome bleed outside the text at 16), 30 tall, a
    // corner of 6, in the selected fill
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
                && near(i.rect().h, 30.0)
        })
        .expect("the selected card");
    let r = card.rect();
    assert!(
        near(r.x, 8.0) && near(r.w, 256.0) && near(r.h, 30.0),
        "{r:?}"
    );
    // "New session" is in no session: the row is as the others
    rig.click_label("New session");
    rig.nudge();
    let mut drawn = rig.script.handler().presenter().0.resolved();
    assert!(!drawn.any(|(instance, _)| {
        instance.fill_paint() == Paint::indexed(ev_desk::theme::slots::SELECTED)
            && near(instance.rect().h, 30.0)
            && near(instance.rect().w, 256.0)
    }));
}

#[test]
fn the_search_field_and_the_filter_menu_filter_the_list() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let all = rig.desk().sidebar().len();
    assert!(all > 3);
    // the field takes the place of the list's name
    rig.click_label("Search sessions");
    let field = node(&rig, "Search sessions").expect("the field");
    rig.click(field.x + 20.0, field.y + field.h / 2.0);
    rig.type_text("zzzz-nothing-matches");
    rig.settle("the filter answers", |d| d.sidebar().is_empty());
    // clearing the field brings the list back
    let clear = node(&rig, "Close search").expect("the clear button");
    assert!(near(clear.w, 20.0), "{clear:?}");
    rig.click(clear.x + clear.w / 2.0, clear.y + clear.h / 2.0);
    rig.settle("the list is back", |d| d.sidebar().len() == all);
    // the machine menu opens as a float and a choice filters
    let trigger = node(&rig, "Filter sessions").expect("the trigger");
    assert!(near(trigger.h, 28.0), "{trigger:?}");
    rig.click(trigger.x + 10.0, trigger.y + 10.0);
    // the menu lists "All machines" and each machine, a popup's row tall
    let beta = node(&rig, "beta").expect("the menu lists the machines");
    assert!(
        near(beta.h, 32.0) && beta.y > trigger.y + trigger.h,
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
fn the_strip_is_on_every_page_and_only_its_empty_space_moves_the_window() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    // Home: no tab, but the strip, and its button is off
    assert!(node(&rig, "Open view").is_some_and(|n| n.y < 36.0), "Home");
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    let press = |rig: &mut Rig, x: f32, y: f32| {
        let at = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Left),
                clicks: 1,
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
    // a press on the tab is the tab's
    press(&mut rig, 300.0, 18.0);
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(window.drags_started(), 0, "a tab does not move the window");
    // the empty strip moves it, below the strip nothing does
    press(&mut rig, 900.0, 18.0);
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(window.drags_started(), 1);
    // Settings keeps the strip
    rig.cmd(',', code::COMMA);
    rig.nudge();
    assert!(
        node(&rig, "Open view").is_some_and(|n| n.y < 36.0),
        "Settings"
    );
    let plus = node(&rig, "Open view").unwrap();
    press(&mut rig, plus.max().x + 8.0, 18.0);
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(window.drags_started(), 2);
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
    rig.click_label(BACK);
    assert_eq!(rig.desk().active_key(), Some(&a));
    // and Cmd-] goes forward again
    rig.cmd(']', ev_host::code::RIGHT_BRACKET);
    assert_eq!(rig.desk().active_key(), Some(&b));
}

#[test]
fn sidebar_drag_reaches_geometry_in_the_input_frame() {
    let mut rig = rig_with_session();
    let label = "Resize Sidebar";
    let dx = 40.0;
    let rect = node(&rig, label).expect("grip");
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
        // pumping to idle would hide an extra frame of drag lag.
        assert!(rig.script.frame(rig.window));
    }
    let moved = node(&rig, label).expect("moved grip");
    assert!(near(moved.x, rect.x + dx), "{label}: {rect:?} -> {moved:?}");
    rig.nudge();
    assert_eq!(node(&rig, label), Some(moved), "a delta applies only once");
}

#[test]
fn a_collapsed_sidebar_can_be_reopened_and_dragged_again() {
    let mut rig = rig_with_session();
    let drag = |rig: &mut Rig, dx: f32| {
        let rect = node(rig, "Resize Sidebar").expect("grip");
        let from = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        for (kind, at) in [
            (PointerKind::Moved, from),
            (PointerKind::Down, from),
            (PointerKind::Moved, (from.0 + dx, from.1)),
            (PointerKind::Up, (from.0 + dx, from.1)),
        ] {
            rig.send(Event::Pointer(Pointer {
                kind,
                position: at,
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            }));
            rig.pump();
        }
    };
    let width = rig.desk().sidebar_width();
    drag(&mut rig, -200.0);
    assert!(!rig.desk().sidebar_open());
    rig.desk().set_sidebar_open(true);
    rig.nudge();
    drag(&mut rig, 40.0);
    assert!(rig.desk().sidebar_open(), "the old collapsed drag is over");
    assert!(near(rig.desk().sidebar_width(), width + 40.0));
}
