//! The idle check: a window with nothing running must draw no frames.
//! An animation left running, or a timer that notifies for nothing,
//! would redraw the window all the time, spending battery while the
//! reader looks elsewhere. A window whose sessions wait for the reader
//! breathes their dots, and only the dots.

use std::time::{Duration, Instant};

use ev_client::Signal;
use ev_gui::{
    Animation, AnyView, AppContext as _, Context, IntoElement, Modifiers, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div,
};

use super::fixture::{SESSIONS, at, listing, session};
use super::{Root, Seen};
use crate::feed::{Followed, MachineSessions};
use crate::perf::{self, Counters};
use crate::session::SessionView;

/// How long the window sits idle, in frames of 16 ms.
const IDLE_FRAMES: u32 = 3 * 60;

/// Lets `IDLE_FRAMES` pass and counts the frames the window asked for:
/// a frame draws when something marked the window dirty, as the display
/// link would, and an animation asks for frames whenever it draws.
fn idle(cx: &mut VisualTestContext) -> Counters {
    // a frame of its own: an animation that runs always counts here.
    let before = perf::counters();
    cx.update(|window, cx| window.draw(cx).clear());
    let animated = perf::counters().animated - before.animated;
    let before = perf::counters();
    for _ in 0..IDLE_FRAMES {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        // a key event draws the window first if it is dirty.
        cx.simulate_modifiers_change(Modifiers::default());
    }
    let after = perf::counters();
    Counters {
        frames: after.frames - before.frames,
        animated: animated + after.animated - before.animated,
    }
}

/// A window whose root lists `machines`; `open` unfolds every ancestry branch.
fn window(
    cx: &mut TestAppContext,
    machines: Vec<MachineSessions>,
    open: bool,
) -> (ev_gui::Entity<Root>, &mut VisualTestContext) {
    let (tx, rx) = async_channel::bounded(1);
    drop(tx);
    // half the finished turns ended before the record started.
    let seen = Seen::new(at(150));
    let (root, cx) = cx.add_window_view(move |_, cx| {
        let mut root = Root::with_feed(None, rx, seen, cx);
        root.machines = Ok(machines);
        root
    });
    if open {
        root.update(cx, |root, _| {
            root.unfolded = super::entries(root.machines.as_ref().unwrap())
                .into_iter()
                .map(|(m, s)| (m.to_string(), s.id.clone()))
                .collect();
        });
    }
    (root, cx)
}

/// A frame after the root changed, which draws the sidebar again: the
/// headless window draws as the change takes effect.
fn frame(root: &ev_gui::Entity<Root>, cx: &mut VisualTestContext) -> Duration {
    let start = Instant::now();
    root.update(cx, |_, cx| cx.notify());
    start.elapsed()
}

#[ev_gui::test]
fn organizational_project_without_sessions_renders_and_can_start(cx: &mut TestAppContext) {
    let mut machines = listing(std::iter::empty());
    machines[0].work_projects = Ok(vec![ev_client::WorkProject {
        id: "f".repeat(32),
        name: "Research".into(),
        description: None,
        archived: false,
    }]);
    let (root, cx) = window(cx, machines, false);
    root.update(cx, |root, _| root.place_projects());
    frame(&root, cx);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.start_of(&[]).unwrap().0,
            format!("\0project:{}", "f".repeat(32))
        );
    });
    for selector in [
        "session-filters-project",
        "session-filter-choice/project/\0project:ffffffffffffffffffffffffffffffff",
        "session-filters-new",
    ] {
        let bounds = cx
            .debug_bounds(selector)
            .expect("empty project creation control");
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.activity.borrow().project.as_deref(),
            Some("\0project:ffffffffffffffffffffffffffffffff")
        );
        assert!(
            root.new_session.as_ref().unwrap().read(cx).has_draft(cx),
            "the project reference seeded the draft"
        );
    });
    assert_eq!(idle(cx).frames, 0);
}

#[ev_gui::test]
fn sidebar_session_rows_have_no_workspace_labels(cx: &mut TestAppContext) {
    let project = "e".repeat(32);
    let mut first = session(5);
    first.project_id = Some(project.clone());
    first.cwd = "/work/one/checkout".into();
    first.title.clear();
    let mut second = session(7);
    second.project_id = Some(project.clone());
    second.cwd = "/remote/checkout".into();
    second.title.clear();
    let mut machines = listing(std::iter::once(first));
    let mut remote = machines[0].clone();
    remote.server.machine = "remote".into();
    remote.server.local = false;
    remote.sessions = Ok(vec![second].into());
    machines.push(remote);

    let (root, cx) = window(cx, machines, false);
    root.update(cx, |root, cx| {
        root.place_projects();
        cx.notify();
    });
    let sidebar = root.read_with(cx, |root, _| root.sidebar_view.clone());
    sidebar.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());

    for selector in [
        "mac/00000000000000000000000000000005",
        "remote/00000000000000000000000000000007",
    ] {
        let bounds = cx.debug_bounds(selector).expect("the session row drew");
        assert!(bounds.size.width > ev_gui::px(0.));
        assert!(bounds.size.height > ev_gui::px(0.));
    }
    for selector in [
        "workspace/mac/00000000000000000000000000000005/one/checkout",
        "workspace/remote/00000000000000000000000000000007/remote/checkout",
    ] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "sidebar rows must not show workspace label {selector}"
        );
    }
}

#[ev_gui::test]
fn an_idle_window_draws_no_frames(cx: &mut TestAppContext) {
    let quiet = (0..SESSIONS)
        .map(session)
        .filter(|s| !matches!(s.status.as_str(), "approval" | "question"));
    let (root, cx) = window(cx, listing(quiet), true);
    // a finished session, open as the reader left it.
    let (events_tx, events_rx) = async_channel::unbounded();
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/multiturn.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let event = serde_json::from_str(line).unwrap();
        events_tx
            .try_send(Followed::Signal(Signal::Event(Box::new(event))))
            .unwrap();
    }
    root.update(cx, |root, cx| {
        let client = root.machines.as_ref().unwrap()[0].server.client.clone();
        let id = format!("{:032x}", 5);
        let view = cx.new(|cx| {
            SessionView::with_feed(
                "mac".into(),
                id.clone(),
                client,
                root.clients.clone(),
                events_rx,
                cx,
            )
        });
        root.selected = Some(("mac".into(), id));
        root.session = Some(view);
        cx.notify();
    });
    cx.run_until_parked();
    let counted = idle(cx);
    assert_eq!(
        counted,
        Counters::default(),
        "an idle window asked for frames; an animation or a timer keeps running"
    );
    drop(events_tx);
}

/// A view that animates always, or that a timer notifies every 100 ms.
struct Busy {
    animate: bool,
    _timer: Option<ev_gui::Task<()>>,
}

impl Render for Busy {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        perf::frame_start();
        let dot = div().size_2();
        if self.animate {
            let pulse = Animation::new(Duration::from_secs(2)).repeat();
            perf::animate(dot, "pulse", pulse, ev_gui::Styled::opacity).into_any_element()
        } else {
            dot.into_any_element()
        }
    }
}

#[ev_gui::test]
fn the_idle_check_sees_animations_and_timers(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Busy {
        animate: true,
        _timer: None,
    });
    assert!(idle(cx).animated > 0, "an animation that runs always");
    let (_, cx) = cx.add_window_view(|_, cx| Busy {
        animate: false,
        _timer: Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })),
    });
    let frames = idle(cx).frames;
    assert!(
        (25..=35).contains(&frames),
        "a timer notifying 10 times a second for 3 s drew {frames} frames"
    );
}

/// Animations go through `perf::animate`, so that the idle check counts
/// their frames; ev-gui's own calls would hide them.
#[test]
fn animations_are_counted() {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut stray = Vec::new();
    let mut dirs = vec![std::path::PathBuf::from(src)];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            if path.ends_with("perf.rs") && path.parent().unwrap().ends_with("src") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for (n, line) in text.lines().enumerate() {
                if [
                    "with_animation(",
                    "with_animations(",
                    "request_animation_frame(",
                ]
                .iter()
                .any(|call| line.contains(call))
                    && !line.trim_start().starts_with("//")
                    && !path.ends_with("idle.rs")
                {
                    stray.push(format!("{}:{}", path.display(), n + 1));
                }
            }
        }
    }
    assert!(
        stray.is_empty(),
        "animate through perf::animate so the idle check sees it: {stray:?}"
    );
}

/// Counts its renders, standing in for the session view.
struct Probe(usize);

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl ev_gui::IntoElement {
        self.0 += 1;
        ev_gui::div()
    }
}

/// Sidebar status labels ask for no animation frames, even with pending approvals.
#[test]
fn sidebar_status_labels_do_not_request_animation() {
    let mut cx = TestAppContext::single();
    let quiet = (0..SESSIONS)
        .map(session)
        .filter(|s| !matches!(s.status.as_str(), "approval" | "question"));
    let (root, cx) = window(&mut cx, listing(quiet), true);
    frame(&root, cx);
    root.read_with(cx, |root, _| {
        assert!(root.breath.is_none(), "an idle window asks for frames");
    });

    let mut cx = TestAppContext::single();
    let (root, cx) = window(&mut cx, listing((0..SESSIONS).map(session)), true);
    let probe = cx.new(|_| Probe(0));
    root.update(cx, |root, _| {
        root.probe = Some(AnyView::from(probe.clone()));
    });
    frame(&root, cx);
    let interval = root.read_with(cx, |root, _| root.breath.as_ref().map(|(every, _)| *every));
    assert!(interval.is_none());
    assert_eq!(idle(cx).frames, 0);
    let (halos, sidebar) = root.read_with(cx, |root, _| {
        (root.halos.clone(), root.sidebar_view.clone())
    });
    let count = |cx: &mut VisualTestContext| {
        (
            probe.read_with(cx, |p, _| p.0),
            sidebar.read_with(cx, |s, _| s.renders),
            halos.read_with(cx, |h, _| h.frames),
        )
    };
    let drawn = sidebar.read_with(cx, |s, _| s.renders);
    frame(&root, cx);
    assert_eq!(
        sidebar.read_with(cx, |s, _| s.renders),
        drawn + 1,
        "a change of the root draws the sidebar once"
    );
    let before = count(cx);
    assert!(before.0 > 0 && before.1 > 0, "nothing drew: {before:?}");
    for _ in 0..30 {
        halos.update(cx, |_, cx| cx.notify());
    }
    let after = count(cx);
    assert_eq!(
        (after.0, after.1),
        (before.0, before.1),
        "a breath redrew more than the halos"
    );
    assert_eq!(after.2, before.2 + 30, "a breath is one frame of the halos");
    // filtering every session out must leave the sidebar idle too.
    root.update(cx, |root, cx| {
        root.session_filter_event(
            &super::session_filters::Event::Query("no matching conversation".into()),
            cx,
        );
    });
    frame(&root, cx);
    root.read_with(cx, |root, _| assert!(root.breath.is_none()));
}

#[test]
fn hiding_and_showing_sidebar_keeps_status_labels_idle() {
    for collapse in [false, true] {
        let mut cx = TestAppContext::single();
        let waiting = session(0);
        let (root, cx) = window(&mut cx, listing(std::iter::once(waiting)), true);
        frame(&root, cx);
        let halos = root.read_with(cx, |root, _| {
            assert!(root.spots.borrow().is_empty());
            assert!(root.breath.is_none());
            root.halos.clone()
        });
        root.update(cx, |_, cx| {
            if collapse {
                crate::layout::Panes::drag_sidebar_to(0., 300., cx);
            } else {
                crate::layout::Panes::toggle_sidebar(cx);
            }
        });
        root.read_with(cx, |root, _| {
            assert!(
                root.spots.borrow().is_empty(),
                "hidden dots retain coordinates"
            );
            assert!(root.dot_interval.get().is_none());
            assert!(root.breath.is_none());
        });
        let before = halos.read_with(cx, |h, _| h.frames);
        halos.update(cx, |_, cx| cx.notify());
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(halos.read_with(cx, |h, _| h.frames), before);
        root.update(cx, |_, cx| crate::layout::Panes::toggle_sidebar(cx));
        root.read_with(cx, |root, _| {
            assert!(root.spots.borrow().is_empty());
            assert!(root.breath.is_none());
        });
    }
}

#[test]
fn question_sidebar_is_idle_without_animation_dots() {
    let mut cx = TestAppContext::single();
    let question = session(1);
    assert_eq!(
        crate::attention::mark("mac", &question, Some(&Seen::new(at(150)))),
        crate::attention::Mark::Question
    );
    let (root, cx) = window(&mut cx, listing(std::iter::once(question)), true);
    frame(&root, cx);
    root.read_with(cx, |root, _| {
        assert!(root.spots.borrow().is_empty());
        assert!(root.dot_interval.get().is_none());
        assert!(root.breath.is_none());
    });
    assert_eq!(idle(cx).frames, 0);
}

#[test]
fn unread_sidebar_has_no_overlay_or_breath() {
    let mut cx = TestAppContext::single();
    let unread = session(5);
    assert_eq!(
        crate::attention::mark("mac", &unread, Some(&Seen::new(at(150)))),
        crate::attention::Mark::Unread
    );
    let (root, cx) = window(&mut cx, listing(std::iter::once(unread)), true);
    frame(&root, cx);
    root.read_with(cx, |root, _| {
        assert!(root.spots.borrow().is_empty());
        assert!(root.breath.is_none());
    });
    root.update(cx, |_, cx| crate::layout::Panes::toggle_sidebar(cx));
    let halos = root.read_with(cx, |root, cx| {
        assert_eq!(crate::layout::Panes::sidebar_width(cx), 0.);
        assert!(root.spots.borrow().is_empty());
        assert!(root.breath.is_none());
        root.halos.clone()
    });
    let before = halos.read_with(cx, |halos, _| halos.frames);
    halos.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(halos.read_with(cx, |halos, _| halos.frames), before);
}

/// A notification that arrives redraws its own views, the toasts and
/// the bell, and leaves the sidebar and the session view as they were;
/// a toast that waits for an answer asks for no frames once it entered.
#[test]
fn notifications_redraw_only_themselves() {
    let mut cx = TestAppContext::single();
    let quiet = (0..SESSIONS)
        .map(session)
        .filter(|s| !matches!(s.status.as_str(), "approval" | "question"));
    let (root, cx) = window(&mut cx, listing(quiet), true);
    let probe = cx.new(|_| Probe(0));
    root.update(cx, |root, cx| {
        root.probe = Some(AnyView::from(probe.clone()));
        root.inbox.update(cx, |inbox, _| {
            inbox.insert("mac", crate::bench_client(), Vec::new());
        });
    });
    frame(&root, cx);
    let (sidebar, inbox, toasts) = root.read_with(cx, |root, _| {
        (
            root.sidebar_view.clone(),
            root.inbox.clone(),
            root.toasts.clone(),
        )
    });
    let before = (
        probe.read_with(cx, |p, _| p.0),
        sidebar.read_with(cx, |s, _| s.renders),
    );
    let mut n = crate::notify::fixture(1).remove(0);
    n.read = false;
    inbox.update(cx, |inbox, cx| {
        inbox.set_focus(true, None, cx);
        inbox.push("mac", n, cx);
    });
    cx.run_until_parked();
    toasts.update(cx, |_, cx| cx.notify());
    assert_eq!(
        toasts.read_with(cx, |t, _| t.len()),
        1,
        "the approval toasts"
    );
    let bounds = cx.debug_bounds("toasts").expect("the toast stack drew");
    let viewport = cx.update(|window, _| window.viewport_size());
    assert_eq!(bounds.right(), viewport.width - ev_gui::px(8.));
    assert_eq!(bounds.bottom(), viewport.height - ev_gui::px(12.));
    let after = (
        probe.read_with(cx, |p, _| p.0),
        sidebar.read_with(cx, |s, _| s.renders),
    );
    assert_eq!(
        after, before,
        "a notification redrew the sidebar or the session"
    );
    // the toast entered, by the real clock its animation reads; an
    // approval stays without asking for frames.
    std::thread::sleep(Duration::from_millis(300));
    let counted = idle(cx);
    assert_eq!(
        counted,
        Counters::default(),
        "a waiting toast keeps drawing"
    );
    assert_eq!(toasts.read_with(cx, |t, _| t.len()), 1, "an approval stays");
    inbox.update(cx, |inbox, cx| {
        inbox.report(
            "failed",
            "Deletion blocked",
            "Archive every subagent first".into(),
            cx,
        );
    });
    cx.run_until_parked();
    toasts.update(cx, |_, cx| cx.notify());
    assert_eq!(
        toasts.read_with(cx, |t, _| t.len()),
        2,
        "local feedback toasts"
    );
    assert_eq!(
        (
            probe.read_with(cx, |p, _| p.0),
            sidebar.read_with(cx, |s, _| s.renders)
        ),
        before,
        "local feedback redrew the sidebar or the session"
    );
}

/// Every choice is visible, even when the action row needs to wrap.
#[test]
fn question_toast_shows_every_option() {
    for labels in [
        vec!["A", "B", "C"],
        vec![
            "First option",
            "Second option",
            "Third option",
            "Fourth option",
            "Fifth option",
        ],
        vec![
            "A longer answer that needs more than one line inside the narrow notification toast",
            "Another answer",
        ],
    ] {
        let mut cx = TestAppContext::single();
        let (root, cx) = window(&mut cx, Vec::new(), true);
        let (inbox, toasts) =
            root.read_with(cx, |root, _| (root.inbox.clone(), root.toasts.clone()));
        let mut n = crate::notify::fixture(1).remove(0);
        n.kind = "question".into();
        n.read = false;
        n.id = "question".into();
        n.actions = serde_json::from_value(serde_json::json!(
            labels
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    serde_json::json!({"id": i.to_string(), "label": label, "effect": "answer"})
                })
                .collect::<Vec<_>>()
        ))
        .unwrap();
        inbox.update(cx, |inbox, cx| {
            inbox.insert("mac", crate::bench_client(), Vec::new());
            inbox.set_focus(true, None, cx);
            inbox.push("mac", n, cx);
        });
        cx.run_until_parked();
        toasts.update(cx, |_, cx| cx.notify());
        let stack = cx.debug_bounds("toasts").expect("the toast drew");
        let mut rows = Vec::new();
        let selectors = [
            "toast/mac/question/0",
            "toast/mac/question/1",
            "toast/mac/question/2",
            "toast/mac/question/3",
            "toast/mac/question/4",
        ];
        for (label, selector) in labels.iter().zip(selectors) {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing choice {label}"));
            assert!(bounds.size.width > ev_gui::px(0.));
            assert!(bounds.left() >= stack.left() && bounds.right() <= stack.right());
            assert!(bounds.top() >= stack.top() && bounds.bottom() <= stack.bottom());
            if label.len() > 70 {
                assert!(
                    bounds.size.height > ev_gui::px(26.),
                    "a long label needs multiple lines"
                );
            }
            rows.push(bounds.top());
        }
        if labels.len() == 5 {
            assert!(
                rows.iter().any(|top| *top != rows[0]),
                "long choices must wrap"
            );
        }
    }
}

/// Long actionable toasts stay inside a short window, with every option
/// reachable by scrolling rather than pushing the stack above the title bar.
#[test]
fn long_question_toasts_fit_a_short_window() {
    let mut cx = TestAppContext::single();
    let (root, cx) = window(&mut cx, Vec::new(), true);
    cx.simulate_resize(ev_gui::size(ev_gui::px(800.), ev_gui::px(420.)));
    let (inbox, toasts) = root.read_with(cx, |root, _| (root.inbox.clone(), root.toasts.clone()));
    inbox.update(cx, |inbox, cx| {
        inbox.insert("mac", crate::bench_client(), Vec::new());
        inbox.set_focus(true, None, cx);
        for i in 0..3 {
            let mut n = crate::notify::fixture(1).remove(0);
            n.id = format!("long-question-{i}");
            n.kind = "question".into();
            n.read = false;
            n.actions = (0..5).map(|j| ev_client::Action {
                id: j.to_string(),
                label: "A long answer whose full title must wrap within the notification instead of overflowing".into(),
                effect: "answer".into(),
                ..Default::default()
            }).collect();
            inbox.push("mac", n, cx);
        }
    });
    cx.run_until_parked();
    toasts.update(cx, |_, cx| cx.notify());
    let stack = cx.debug_bounds("toasts").expect("the stack drew");
    let viewport = cx.update(|window, _| window.viewport_size());
    assert!(
        stack.top() >= ev_gui::px(crate::theme::BAR),
        "stack escaped viewport: {stack:?}"
    );
    assert!(stack.bottom() <= viewport.height);
    assert_eq!(toasts.read_with(cx, |t, _| t.len()), 3);
    let before = cx
        .debug_bounds("toast/mac/long-question-0/0")
        .expect("first answer");
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position: stack.center(),
        delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(ev_gui::px(0.), ev_gui::px(-300.))),
        modifiers: Modifiers::default(),
        touch_phase: ev_gui::TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let after = cx
        .debug_bounds("toast/mac/long-question-0/0")
        .expect("scrolled answer");
    // a wheel over a card scrolls the stack; layout rounding alone moves
    // an answer by a pixel at most.
    assert!(
        before.top() - after.top() > ev_gui::px(100.),
        "scrolling must expose the lower answers: {before:?} then {after:?}"
    );
    assert_eq!(
        cx.debug_bounds("toasts").unwrap(),
        stack,
        "scrolling moved the viewport"
    );
}

/// With no session open, a breath leaves the empty main pane as it was:
/// building it walks every listed session.
#[test]
fn a_breath_leaves_the_empty_pane() {
    let mut cx = TestAppContext::single();
    let (root, cx) = window(&mut cx, listing((0..SESSIONS).map(session)), true);
    frame(&root, cx);
    let (halos, empty) =
        root.read_with(cx, |root, _| (root.halos.clone(), root.empty_view.clone()));
    let before = empty.read_with(cx, |e, _| e.renders);
    assert!(before > 0, "the empty pane never drew");
    for _ in 0..30 {
        halos.update(cx, |_, cx| cx.notify());
    }
    assert_eq!(
        empty.read_with(cx, |e, _| e.renders),
        before,
        "a breath drew the empty pane again"
    );
}

#[ev_gui::test]
fn empty_state_separates_waiting_from_creation(cx: &mut TestAppContext) {
    let (_, cx) = window(cx, listing((0..SESSIONS).map(session)), false);
    for width in [1000., 700.] {
        cx.simulate_resize(ev_gui::size(ev_gui::px(width), ev_gui::px(800.)));
        cx.run_until_parked();
        let directory = cx
            .debug_bounds("empty-directory")
            .expect("directory action");
        let waiting = cx.debug_bounds("empty-next").expect("waiting action");
        assert!(
            waiting.top() > directory.bottom(),
            "waiting has its own row"
        );
        assert_eq!(
            waiting.left(),
            directory.left(),
            "actions share a left edge"
        );
        assert!(
            waiting.size.width > directory.size.width,
            "waiting fills the panel"
        );
    }
}

#[ev_gui::test]
fn empty_state_keeps_the_destination_with_its_action(cx: &mut TestAppContext) {
    let mut machines = listing(std::iter::empty());
    machines[0].work_projects = Ok(vec![ev_client::WorkProject {
        id: "f".repeat(32),
        name: "Research".into(),
        description: None,
        archived: false,
    }]);
    let (root, cx) = window(cx, machines, false);
    root.update(cx, |root, cx| {
        root.place_projects();
        cx.notify();
    });
    for width in [1000., 600.] {
        cx.simulate_resize(ev_gui::size(ev_gui::px(width), ev_gui::px(800.)));
        cx.run_until_parked();
        let new = cx.debug_bounds("empty-new").expect("project action");
        let destination = cx.debug_bounds("empty-destination").expect("destination");
        let directory = cx
            .debug_bounds("empty-directory")
            .expect("directory action");
        assert_eq!(new.left(), destination.left());
        assert_eq!(new.left(), directory.left());
        assert!(new.bottom() < destination.top());
        assert!(destination.bottom() < directory.top());
        assert!(destination.size.width <= ev_gui::px(320.));
        assert!(directory.right() < ev_gui::px(width));
    }
    let directory = cx.debug_bounds("empty-directory").unwrap();
    cx.simulate_click(directory.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(root.read_with(cx, |root, _| root.page.is_some()));
}

#[ev_gui::test]
fn session_title_stays_in_the_window_bar_when_sidebar_collapses(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing(std::iter::empty()), false);
    let (_tx, rx) = async_channel::unbounded();
    root.update(cx, |root, cx| {
        root.session = Some(cx.new(|cx| {
            SessionView::with_feed(
                "mac".into(),
                "test".into(),
                crate::bench_client(),
                root.clients.clone(),
                rx,
                cx,
            )
        }));
        cx.notify();
    });
    cx.run_until_parked();
    for open in [true, false, true] {
        let bar = cx.debug_bounds("session-bar").expect("session header");
        let crumbs = cx.debug_bounds("bar-crumbs").expect("session title");
        let toggle = cx.debug_bounds("sidebar-toggle").expect("sidebar toggle");
        assert_eq!(bar.top(), ev_gui::px(0.), "the title must not move down");
        assert_eq!(bar.size.height, ev_gui::px(crate::theme::BAR));
        assert_eq!(crumbs.center().y, toggle.center().y);
        assert!(
            crumbs.left() >= toggle.right(),
            "leave window controls clear"
        );
        assert_eq!(
            bar.left(),
            ev_gui::px(if open { crate::layout::SIDEBAR } else { 0. })
        );
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
    }
}

/// Every page's header sits in the window's top row, past the traffic
/// lights and the sidebar toggle while the sidebar is hidden; the empty
/// pane keeps a row the window moves from.
#[ev_gui::test]
fn page_titles_stay_in_the_window_bar_when_sidebar_collapses(cx: &mut TestAppContext) {
    type Show = fn(&mut Root, &mut Context<Root>);
    let (root, cx) = window(cx, listing(std::iter::empty()), false);
    let pages: [(&str, Show); 5] = [
        ("empty-bar", |root, cx| {
            root.page = None;
            cx.notify();
        }),
        ("machine-bar", |root, cx| root.show_machine("mac", cx)),
        ("memory-bar", |root, cx| {
            root.show_memory("github.com/x/y", cx);
        }),
        ("directory-bar", |root, cx| root.show_directory(cx)),
        ("setup-bar", |root, cx| {
            let create = ev_client::Create {
                id: "0".repeat(32),
                cwd: "/tmp".into(),
                ..Default::default()
            };
            let plan = super::starting::Plan::Plain(create);
            root.start_setup("mac".into(), crate::bench_client(), plan, cx);
        }),
    ];
    for (name, show) in pages {
        root.update(cx, show);
        cx.run_until_parked();
        // where the title starts in the bar with the sidebar open.
        let mut start = None;
        for open in [true, false, true] {
            let bar = cx.debug_bounds(name).expect(name);
            let toggle = cx.debug_bounds("sidebar-toggle").expect("sidebar toggle");
            assert_eq!(bar.top(), ev_gui::px(0.), "{name} must stay in the top row");
            assert_eq!(bar.size.height, ev_gui::px(crate::theme::BAR), "{name}");
            let left = if open { crate::layout::SIDEBAR } else { 0. };
            assert_eq!(bar.left(), ev_gui::px(left), "{name}");
            let page = cx.debug_bounds("main-page").expect("the page drew");
            assert_eq!(page.top(), ev_gui::px(0.), "{name}: no bar above the page");
            if name != "empty-bar" {
                let title = cx.debug_bounds("page-title").expect("page title");
                assert_eq!(title.center().y, toggle.center().y, "{name}");
                assert!(title.left() >= toggle.right(), "{name}: controls clear");
                let inset = ev_gui::px(if open { 0. } else { crate::theme::CHROME });
                let at = title.left() - bar.left() - inset;
                assert_eq!(at, *start.get_or_insert(at), "{name}: moved by the inset");
            }
            cx.simulate_click(toggle.center(), Modifiers::default());
            cx.run_until_parked();
        }
        // the loop leaves the sidebar hidden; the next page starts open.
        let toggle = cx.debug_bounds("sidebar-toggle").expect("sidebar toggle");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
    }
}

#[ev_gui::test]
fn minimum_width_sidebar_keeps_nested_session_rows_inside_and_apart(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::layout::Panes::drag_sidebar_to(200., crate::layout::SIDEBAR, cx);
    });
    let parent = session(5);
    let sessions = [parent.clone(), session(6), session(7)]
        .into_iter()
        .enumerate()
        .map(|(i, mut s)| {
            s.status = "idle".into();
            s.repo = parent.repo.clone();
            s.cwd = parent.cwd.clone();
            s.title =
                "A very long session title that must truncate beside the child count and timestamp"
                    .into();
            s.updated = at(90 + i64::try_from(i).unwrap());
            if i != 0 {
                s.parent = Some(ev_protocol::Parent {
                    machine: "mac".into(),
                    session: parent.id.clone(),
                    call: String::new(),
                });
            }
            s
        });
    let (root, cx) = window(cx, listing(sessions), false);
    root.update(cx, |root, cx| {
        root.reveal("mac", &format!("{:032x}", 6));
        cx.notify();
    });
    cx.run_until_parked();
    // invalidate the cached sidebar after unfolding, before measuring its rows.
    let sidebar = root.read_with(cx, |root, _| root.sidebar_view.clone());
    sidebar.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| window.draw(cx).clear());
    let rows: Vec<_> = [
        "mac/00000000000000000000000000000005",
        "mac/00000000000000000000000000000006",
        "mac/00000000000000000000000000000007",
    ]
    .into_iter()
    .map(|selector| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("the unfolded session row {selector} drew"))
    })
    .collect();
    for row in &rows {
        assert!(row.left() >= ev_gui::px(0.), "row escaped the left edge");
        assert!(row.right() <= ev_gui::px(200.), "row escaped the sidebar");
        assert!(row.size.width > ev_gui::px(0.));
        assert!(row.size.height > ev_gui::px(0.));
    }
    assert!(rows[1].left() > rows[0].left(), "children must be nested");
    for pair in rows.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "session rows overlap");
    }
}

#[ev_gui::test]
fn navigation_shares_window_bar_without_overlapping_controls(cx: &mut TestAppContext) {
    let (_, cx) = window(cx, listing(std::iter::empty()), false);
    for width in [crate::layout::SIDEBAR, 200., 320.] {
        cx.update(|window, cx| {
            crate::layout::Panes::drag_sidebar_to(width, crate::layout::SIDEBAR, cx);
            window.draw(cx).clear();
        });
        cx.run_until_parked();
        let navigation = cx.debug_bounds("window-navigation").expect("navigation");
        let toggle = cx.debug_bounds("sidebar-toggle").expect("sidebar toggle");
        if width >= crate::layout::SIDEBAR {
            assert_eq!(navigation.center().y, toggle.center().y);
            assert!(navigation.left() >= ev_gui::px(80.));
            assert!(navigation.right() <= toggle.left());
        } else {
            assert!(navigation.top() >= ev_gui::px(crate::theme::BAR));
            assert!(navigation.right() <= ev_gui::px(width));
        }
    }
}

#[ev_gui::test]
fn sidebar_toggle_stays_reachable_after_collapsing(cx: &mut TestAppContext) {
    let (_, cx) = window(cx, listing(std::iter::empty()), false);
    for expected in [0., crate::layout::SIDEBAR] {
        cx.update(|window, cx| {
            window.draw(cx).clear();
        });
        let bounds = cx
            .debug_bounds("sidebar-toggle")
            .expect("toggle stays visible");
        assert_eq!(bounds.size, ev_gui::size(ev_gui::px(29.), ev_gui::px(21.)));
        assert_eq!(bounds.center().y, ev_gui::px(crate::theme::BAR / 2.));
        assert!(bounds.origin.x >= ev_gui::px(0.));
        if expected != 0. {
            let page = cx.debug_bounds("main-page").expect("the page drew");
            assert_eq!(page.top(), ev_gui::px(0.), "no separate bar above pages");
            assert!(
                bounds.left() >= ev_gui::px(80.),
                "leave the native controls clear"
            );
            assert!(bounds.top() >= ev_gui::px(0.));
            assert!(
                bounds.bottom() <= ev_gui::px(crate::theme::BAR),
                "reopen belongs in window chrome, not page content"
            );
        }
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.update(|_, cx| {
            assert_eq!(crate::layout::Panes::sidebar_width(cx), expected);
        });
    }
}

fn maximum_question_notification() -> ev_client::Notification {
    let mut n = crate::notify::fixture(1).remove(0);
    n.id = "maximum-question".into();
    n.kind = "question".into();
    n.read = false;
    let options: Vec<_> = (0..5)
        .map(|i| ev_protocol::QueryOption {
            title: format!("Option {i}: {}", "word ".repeat(18)),
            description: "More context about this answer. "
                .repeat(40)
                .chars()
                .take(1000)
                .collect(),
            recommended: i == 0,
        })
        .collect();
    n.actions = options
        .iter()
        .enumerate()
        .map(|(i, option)| ev_client::Action {
            id: i.to_string(),
            label: option.title.clone(),
            effect: "answer".into(),
            question: "maximum".into(),
            option: i,
            primary: option.recommended,
            ..Default::default()
        })
        .collect();
    n.question = Some(ev_protocol::Question {
        id: "maximum".into(),
        questions: vec![ev_protocol::Query {
            question: "Which approach should we take? "
                .repeat(20)
                .chars()
                .take(500)
                .collect(),
            hint: "Supporting context, not an answer. "
                .repeat(140)
                .chars()
                .take(4000)
                .collect(),
            options,
            ..Default::default()
        }],
        ..Default::default()
    });
    n
}

/// The protocol's maximum supporting copy must not enter the answer layout.
#[test]
fn maximum_question_copy_keeps_all_answers_stationary() {
    let mut cx = TestAppContext::single();
    let (root, cx) = window(&mut cx, Vec::new(), true);
    cx.simulate_resize(ev_gui::size(ev_gui::px(800.), ev_gui::px(1400.)));
    let (inbox, toasts) = root.read_with(cx, |root, _| (root.inbox.clone(), root.toasts.clone()));
    let n = maximum_question_notification();
    inbox.update(cx, |inbox, cx| {
        inbox.insert("mac", crate::bench_client(), Vec::new());
        inbox.set_focus(true, None, cx);
        inbox.push("mac", n, cx);
    });
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(300));
    toasts.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let selectors = [
        "toast/mac/maximum-question/0",
        "toast/mac/maximum-question/1",
        "toast/mac/maximum-question/2",
        "toast/mac/maximum-question/3",
        "toast/mac/maximum-question/4",
    ];
    let before = selectors
        .iter()
        .map(|id| cx.debug_bounds(id).expect("every answer drew"))
        .collect::<Vec<_>>();
    let text = cx
        .debug_bounds("toast-question/mac/maximum-question")
        .unwrap();
    let selected = root.read_with(cx, |root, _| root.selected.clone());
    cx.simulate_mouse_move(text.center(), None, Modifiers::default());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert!(cx.debug_bounds("context-trigger").is_none());
    assert!(cx.debug_bounds("context-panel").is_none());
    for (id, before) in selectors.iter().zip(before) {
        assert_eq!(
            cx.debug_bounds(id).unwrap(),
            before,
            "hovering the question moved answer {id}"
        );
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.selected.clone()),
        selected,
        "hovering the question navigated to the session"
    );
    assert_eq!(toasts.read_with(cx, |t, _| t.len()), 1);
    cx.simulate_keystrokes("escape");
    assert_eq!(
        root.read_with(cx, |root, _| root.selected.clone()),
        selected
    );
}

/// Complex questions keep the decision in the card without navigating or
/// mistaking a choice on the first step for a complete multi-query answer.
#[test]
fn complex_question_toasts_offer_a_complete_inline_form() {
    for multiple in [true, false] {
        let mut app = TestAppContext::single();
        let (root, cx) = window(&mut app, Vec::new(), true);
        let inbox = root.read_with(cx, |root, _| root.inbox.clone());
        let mut n = crate::notify::fixture(1).remove(0);
        n.id = "complex-question".into();
        n.kind = "question".into();
        n.read = false;
        // even a stale projection of actions must not bypass the full form.
        n.actions = vec![ev_client::Action {
            id: "0".into(),
            label: "First answer".into(),
            effect: "answer".into(),
            ..Default::default()
        }];
        let query = ev_protocol::Query {
            question: "Choose an approach".into(),
            multiple,
            hint: "Read this before answering".into(),
            options: vec![ev_protocol::QueryOption {
                title: "First answer".into(),
                ..Default::default()
            }],
        };
        n.question = Some(ev_protocol::Question {
            id: "complex".into(),
            questions: if multiple {
                vec![query]
            } else {
                vec![query.clone(), query]
            },
            ..Default::default()
        });
        let target = ("mac".to_string(), n.target.session.clone());
        root.read_with(cx, |root, _| {
            root.clients
                .borrow_mut()
                .insert("mac".into(), crate::bench_client());
        });
        inbox.update(cx, |inbox, cx| {
            inbox.insert("mac", crate::bench_client(), Vec::new());
            inbox.set_focus(true, None, cx);
            inbox.push("mac", n, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("toasts").is_some());
        assert!(cx.debug_bounds("context-trigger").is_none());
        assert!(cx.debug_bounds("context-panel").is_none());
        let option = cx
            .debug_bounds("toast/mac/complex-question/0")
            .expect("complex questions offer inline choices");
        cx.simulate_click(option.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            root.read_with(cx, |root, _| root.selected.clone()),
            None,
            "picking an answer must not open the session"
        );
        if !multiple {
            let next = cx
                .debug_bounds("toast-next-answer/mac/complex-question")
                .unwrap();
            cx.simulate_click(next.center(), Modifiers::default());
            cx.run_until_parked();
            assert_eq!(
                root.read_with(cx, |root, _| root.selected.clone()),
                None,
                "continuing to the second question must not navigate"
            );
        }
        let open = cx
            .debug_bounds("toast-question/mac/complex-question")
            .expect("actual question text opens the session");
        cx.simulate_click(open.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            root.read_with(cx, |root, _| root.selected.clone()),
            Some(target)
        );
    }
}

fn advance_context(cx: &mut VisualTestContext, millis: u64) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(millis));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

/// Deferred context panels own the pointer independently of their sidebar card.
#[test]
fn sidebar_context_pointer_transfer_and_lifetime() {
    for pinned in [false, true] {
        let mut app = TestAppContext::single();
        let mut s = session(1);
        s.question.as_mut().unwrap().questions[0].hint = "Supporting context".into();
        let key = ("mac".into(), s.id.clone());
        let (root, cx) = window(&mut app, listing(std::iter::once(s)), true);
        cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(800.)));
        root.update(cx, |root, cx| {
            root.place_projects();
            root.hovered(super::card::Hover::Session(key.clone()), true, cx);
        });
        advance_context(cx, 401);
        assert!(root.read_with(cx, |root, _| root.shows_card(&key)));
        let trigger = cx
            .debug_bounds("context-trigger")
            .expect("sidebar context trigger");
        root.update(cx, |root, cx| {
            root.hovered(super::card::Hover::Session(key.clone()), false, cx);
        });
        cx.simulate_mouse_move(trigger.center(), None, Modifiers::default());
        advance_context(cx, 351);
        let context = root.read_with(cx, |root, _| {
            root.card_context.as_ref().unwrap().upgrade().unwrap()
        });
        assert!(context.read_with(cx, |context, _| context.is_open()));
        if pinned {
            cx.simulate_click(trigger.center(), Modifiers::default());
        }
        let panel = cx
            .debug_bounds("context-panel")
            .expect("deferred context popup");
        let card = cx.debug_bounds("session-card").expect("sidebar card");
        // use the popup's far edge, outside the card, rather than overlapping content.
        let inside = ev_gui::point(panel.right() - ev_gui::px(8.), panel.center().y);
        assert!(
            !card.contains(&inside),
            "pointer must leave the card: {card:?}, {panel:?}"
        );
        cx.simulate_mouse_move(inside, None, Modifiers::default());
        advance_context(cx, 600);
        assert!(context.read_with(cx, |context, _| context.is_open()));
        assert!(root.read_with(cx, |root, _| root.shows_card(&key)));
        cx.simulate_mouse_move(
            ev_gui::point(ev_gui::px(980.), ev_gui::px(780.)),
            None,
            Modifiers::default(),
        );
        advance_context(cx, 100);
        assert!(
            context.read_with(cx, |context, _| context.is_open()),
            "leave must be delayed"
        );
        advance_context(cx, 150);
        assert_eq!(
            context.read_with(cx, |context, _| context.is_open()),
            pinned
        );
        advance_context(cx, 300);
        assert_eq!(root.read_with(cx, |root, _| root.shows_card(&key)), pinned);
    }
}

/// A pinned popup belongs only to the current question on a visible sidebar.
#[test]
fn sidebar_context_drops_stale_questions() {
    for change in ["removed", "replaced", "hidden"] {
        let mut app = TestAppContext::single();
        let mut s = session(1);
        s.question.as_mut().unwrap().questions[0].hint = "Original context".into();
        let key = ("mac".into(), s.id.clone());
        let (root, cx) = window(&mut app, listing(std::iter::once(s)), true);
        cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(800.)));
        root.update(cx, |root, cx| {
            root.place_projects();
            root.hovered(super::card::Hover::Session(key.clone()), true, cx);
        });
        advance_context(cx, 401);
        let trigger = cx.debug_bounds("context-trigger").expect("context trigger");
        cx.simulate_mouse_move(trigger.center(), None, Modifiers::default());
        cx.simulate_click(trigger.center(), Modifiers::default());
        advance_context(cx, 351);
        assert!(root.read_with(cx, |root, cx| root.question_context(cx).is_some()));
        root.update(cx, |root, cx| {
            if change == "hidden" {
                crate::layout::Panes::toggle_sidebar(cx);
            } else {
                let machines = root.machines.as_mut().unwrap();
                let session = machines
                    .iter_mut()
                    .flat_map(|machine| machine.sessions_mut().unwrap())
                    .find(|session| session.id == key.1)
                    .unwrap();
                if change == "removed" {
                    session.question = None;
                } else {
                    let question = session.question.as_mut().unwrap();
                    question.id = "replacement-question".into();
                    question.questions[0].hint = "Replacement context".into();
                }
                root.place_projects();
            }
            cx.notify();
        });
        advance_context(cx, 1);
        assert!(
            root.read_with(cx, |root, cx| root.question_context(cx).is_none()),
            "{change} question must not keep the old popup mounted"
        );
    }
}

#[ev_gui::test]
fn conversation_tabs_sit_below_breadcrumbs_and_close_without_selection_bubbling(
    cx: &mut TestAppContext,
) {
    let (root, cx) = window(cx, listing((5..25).map(session)), false);
    cx.simulate_resize(ev_gui::size(ev_gui::px(700.), ev_gui::px(800.)));
    // mount the row before later selections need to scroll into view.
    root.update(cx, |root, cx| {
        open_conversation(root, 5, cx);
        open_conversation(root, 6, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    root.update(cx, |root, cx| {
        for id in 7..25 {
            open_conversation(root, id, cx);
        }
        crate::layout::Panes::toggle_sidebar(cx);
    });
    cx.run_until_parked();
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
    // opening more than the cap closes the tabs used longest ago.
    root.read_with(cx, |root, _| {
        assert_eq!(root.tabs.len(), super::tabs::MAX_TABS);
        assert_eq!(root.tabs[0], ("mac".into(), format!("{:032x}", 13)));
        assert_eq!(root.retained.len(), super::tabs::MAX_TABS);
    });
    // cached paint reuses scene commands, not debug selectors. sample a fresh paint.
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let strip = cx.debug_bounds("conversation-tabs").unwrap();
    let toggle = cx.debug_bounds("sidebar-toggle").unwrap();
    let bar = cx.debug_bounds("session-bar").unwrap();
    let crumbs = cx.debug_bounds("bar-crumbs").unwrap();
    assert_eq!(bar.top(), ev_gui::px(0.));
    assert_eq!(crumbs.center().y, toggle.center().y);
    assert!(crumbs.left() >= toggle.right());
    assert_eq!(strip.top(), bar.bottom());
    assert_eq!(strip.size.height, ev_gui::px(28.));
    assert_eq!(
        strip.left(),
        bar.left(),
        "no native-control inset below the header"
    );
    let last = cx.debug_bounds("conversation-tab-11").unwrap();
    assert!(last.left() >= strip.left());
    assert!(last.right() <= strip.right(), "selection scrolls into view");
    let close = cx.debug_bounds("close-conversation-tab-11").unwrap();
    assert_eq!(close.size, ev_gui::size(ev_gui::px(20.), ev_gui::px(20.)));
    // the centered 12px glyph starts 4px in; the full control must be clickable.
    let edge = ev_gui::point(close.left() + ev_gui::px(2.), close.center().y);
    cx.simulate_mouse_move(edge, None, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert_eq!(
        cx.debug_bounds("conversation-tab-11"),
        Some(last),
        "hover must not change tab width"
    );
    cx.simulate_click(edge, Modifiers::default());
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(root.tabs.len(), super::tabs::MAX_TABS - 1);
        assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 23))));
        assert!(
            root.listed(&("mac".into(), format!("{:032x}", 24)))
                .is_some()
        );
    });
}

#[ev_gui::test]
fn conversation_tabs_reveal_selection_on_cold_mount(cx: &mut TestAppContext) {
    let count = super::tabs::MAX_TABS;
    let (root, cx) = window(cx, listing((5..5 + count).map(session)), false);
    cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(800.)));
    root.update(cx, |root, cx| {
        // no strip has drawn when these selections request their reveal.
        assert!(root.tab_view.is_none());
        for id in 5..5 + count {
            open_conversation(root, id, cx);
        }
    });
    for (phase, index) in [
        ("cold mount", count - 1),
        ("retained first tab", 0),
        ("retained last tab", count - 1),
        ("return from machine page", 0),
    ] {
        if phase == "return from machine page" {
            root.update(cx, |root, cx| root.show_machine("mac", cx));
            cx.run_until_parked();
            cx.simulate_modifiers_change(Modifiers::default());
        }
        if phase != "cold mount" {
            root.update(cx, |root, cx| {
                let key = root.tabs[index].clone();
                root.select_tab(&key, cx);
            });
        }
        // ordinary display frames must finish the reveal without invalidating
        // the cached strip or refreshing the window on the test's behalf.
        for _ in 0..4 {
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.simulate_modifiers_change(Modifiers::default());
        }
        cx.run_until_parked();
        let settled = root.read_with(cx, |root, _| root.tab_scroll.offset());
        // cached paint can omit debug selectors. a fresh sampling paint must
        // not repair a scroll that failed to settle during ordinary frames.
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert_eq!(
            root.read_with(cx, |root, _| root.tab_scroll.offset()),
            settled,
            "{phase}: sampling must not finish the reveal"
        );
        let strip = cx.debug_bounds("conversation-tabs").unwrap();
        let selector = if index == 0 {
            "conversation-tab-0"
        } else {
            "conversation-tab-11"
        };
        let tab = cx.debug_bounds(selector).expect("the selected tab drew");
        assert!(strip.size.width < tab.size.width * f32::from(u16::try_from(count).unwrap()));
        assert!(
            tab.left() >= strip.left() + ev_gui::px(8.)
                && tab.right() <= strip.right() - ev_gui::px(8.),
            "{phase}: selected tab must fit inside the scroll viewport: {tab:?}, {strip:?}"
        );
        root.read_with(cx, |root, _| {
            assert_eq!(root.tabs.len(), count);
            assert_eq!(root.selected.as_ref(), Some(&root.tabs[index]));
            assert_eq!(
                root.session.as_ref().unwrap().entity_id(),
                root.retained[&root.tabs[index]].entity_id(),
                "{phase}: selection must reuse the retained conversation"
            );
        });
    }
}

#[ev_gui::test]
fn conversation_tabs_cache_only_until_presentation_changes(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing((5..7).map(session)), false);
    root.update(cx, |root, cx| {
        open_conversation(root, 5, cx);
        open_conversation(root, 6, cx);
        root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let renders = root.read_with(cx, |root, cx| {
        root.tab_view.as_ref().unwrap().read(cx).renders
    });
    for _ in 0..3 {
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
    root.read_with(cx, |root, cx| {
        assert_eq!(root.tab_view.as_ref().unwrap().read(cx).renders, renders);
    });
    let session = root.read_with(cx, |root, _| root.session.clone().unwrap());
    cx.update(|window, cx| session.read(cx).focus_box(window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let renders = root.read_with(cx, |root, cx| {
        root.tab_view.as_ref().unwrap().read(cx).renders
    });
    cx.simulate_input("retained draft");
    cx.run_until_parked();
    assert_eq!(
        session.read_with(cx, SessionView::box_text),
        "retained draft"
    );
    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.tab_view.as_ref().unwrap().read(cx).renders,
            renders,
            "typing must reuse the tab row"
        );
    });
    for change in 0..4 {
        let before = root.read_with(cx, |root, cx| {
            root.tab_view.as_ref().unwrap().read(cx).renders
        });
        root.update(cx, |root, cx| {
            match change {
                0 => {
                    let key = root.tabs[1].clone();
                    root.select_tab(&key, cx);
                }
                1 => {
                    root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[0].title =
                        "renamed conversation".into();
                }
                2 => {
                    root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[0].status =
                        ev_client::SESSION_RUNNING.into();
                }
                _ => root
                    .workbench
                    .reorder(super::workbench::Direction::Previous),
            }
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        root.read_with(cx, |root, cx| {
            assert!(root.tab_view.as_ref().unwrap().read(cx).renders > before);
        });
    }
}

/// A listing arrives every few seconds; one that changes nothing about
/// the open conversation must leave it alone, or it refetches its
/// services and draws its whole transcript again each time.
#[ev_gui::test]
fn listings_leave_a_bound_conversation_alone(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing((5..7).map(session)), false);
    root.update(cx, |root, cx| {
        open_conversation(root, 5, cx);
        // the first listing gives the conversation its machine's client.
        root.take_listing(Ok(listing((5..7).map(session))), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let view = root.read_with(cx, |root, _| root.session.clone().unwrap());
    let notified = std::rc::Rc::new(std::cell::Cell::new(0));
    let _watch = cx.update(|_, cx| {
        let notified = notified.clone();
        cx.observe(&view, move |_, _| notified.set(notified.get() + 1))
    });
    for _ in 0..3 {
        root.update(cx, |root, cx| {
            root.take_listing(Ok(listing((5..7).map(session))), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
    assert_eq!(notified.get(), 0, "listings redrew the open conversation");
}

fn open_conversation(root: &mut Root, id: usize, cx: &mut Context<Root>) {
    let key: super::Key = ("mac".into(), format!("{id:032x}"));
    let (_, rx) = async_channel::unbounded();
    let view = cx.new(|cx| {
        SessionView::with_feed(
            key.0.clone(),
            key.1.clone(),
            crate::bench_client(),
            root.clients.clone(),
            rx,
            cx,
        )
    });
    root.retained.insert(key.clone(), view);
    root.select(key.0, key.1, &crate::bench_client(), cx);
}

#[ev_gui::test]
fn conversation_tabs_take_space_only_for_multiple_conversations(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing((5..7).map(session)), false);
    root.update(cx, |root, cx| open_conversation(root, 5, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert_eq!(
        cx.debug_bounds("session-bar").unwrap().top(),
        ev_gui::px(0.)
    );
    assert_eq!(
        cx.debug_bounds("session-body").unwrap().top(),
        cx.debug_bounds("session-bar").unwrap().bottom(),
        "one conversation needs no redundant tab row"
    );
    root.update(cx, |root, cx| open_conversation(root, 6, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let bar = cx.debug_bounds("session-bar").unwrap();
    let tabs = cx.debug_bounds("conversation-tabs").unwrap();
    assert_eq!(tabs.top(), bar.bottom());
    assert_eq!(tabs.size.height, ev_gui::px(28.));
    let retained = root.read_with(cx, |root, _| {
        root.retained[&("mac".into(), format!("{:032x}", 5))].entity_id()
    });
    for _ in 0..2 {
        root.update(cx, |_, cx| crate::layout::Panes::toggle_sidebar(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let bar = cx.debug_bounds("session-bar").unwrap();
        let tabs = cx.debug_bounds("conversation-tabs").unwrap();
        let toggle = cx.debug_bounds("sidebar-toggle").unwrap();
        let crumbs = cx.debug_bounds("bar-crumbs").unwrap();
        assert_eq!(bar.top(), ev_gui::px(0.));
        assert_eq!(crumbs.center().y, toggle.center().y);
        assert!(crumbs.left() >= toggle.right());
        assert_eq!(tabs.top(), bar.bottom());
        assert_eq!(tabs.left(), bar.left());
        assert_eq!(tabs.right(), bar.right());
        assert_eq!(
            cx.debug_bounds("session-body").unwrap().top(),
            tabs.bottom()
        );
    }
    root.update(cx, |root, cx| root.show_machine("mac", cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert_machine_page_fills_height(cx);
    root.read_with(cx, |root, _| {
        assert_eq!(root.tabs.len(), 2);
        assert_eq!(
            root.retained[&("mac".into(), format!("{:032x}", 5))].entity_id(),
            retained,
            "leaving the conversation must retain its view"
        );
    });
    root.update(cx, |root, cx| {
        root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert_eq!(
        cx.debug_bounds("conversation-tabs").unwrap().top(),
        cx.debug_bounds("session-bar").unwrap().bottom()
    );
    root.update(cx, |root, cx| {
        root.close_tab(&("mac".into(), format!("{:032x}", 6)), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    // debug bounds survive removal; body geometry proves the row freed its space.
    let bar = cx.debug_bounds("session-bar").unwrap();
    let body = cx.debug_bounds("session-body").unwrap();
    assert_eq!(body.top(), bar.bottom());
    root.read_with(cx, |root, _| {
        assert_eq!(root.tabs.len(), 1);
        assert_eq!(
            root.session.as_ref().unwrap().entity_id(),
            retained,
            "returning reuses the conversation view"
        );
    });
}

#[ev_gui::test]
fn settings_replaces_conversation_tabs_and_retains_their_session(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing((5..7).map(session)), false);
    root.update(cx, |root, cx| {
        open_conversation(root, 5, cx);
        open_conversation(root, 6, cx);
    });
    cx.run_until_parked();
    let retained = root.read_with(cx, |root, _| root.session.as_ref().unwrap().entity_id());
    cx.update(|_, cx| {
        cx.set_global(super::MainWindow(root.downgrade()));
        assert!(super::settings::open(cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    root.read_with(cx, |root, _| {
        assert!(root.settings.visible);
        assert!(root.settings.view.is_some());
        assert_eq!(root.session.as_ref().unwrap().entity_id(), retained);
    });
    assert!(cx.debug_bounds("settings-form").is_some());
    let pane = cx.debug_bounds("main-page").unwrap();
    assert_eq!(pane.top(), ev_gui::px(0.));
    assert_eq!(
        pane.bottom(),
        cx.update(|window, _| window.viewport_size().height)
    );
    root.update(cx, Root::hide_settings);
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert_eq!(
        cx.debug_bounds("conversation-tabs").unwrap().top(),
        cx.debug_bounds("session-bar").unwrap().bottom()
    );
    root.read_with(cx, |root, _| {
        assert_eq!(root.session.as_ref().unwrap().entity_id(), retained);
    });
}

fn assert_machine_page_fills_height(cx: &mut VisualTestContext) {
    assert_eq!(
        cx.debug_bounds("machine-bar").unwrap().top(),
        ev_gui::px(0.),
        "non-conversation pages keep their header at the top"
    );
    let page = cx.debug_bounds("main-page").unwrap();
    let viewport = cx.update(|window, _| window.viewport_size());
    assert_eq!(page.top(), ev_gui::px(0.));
    assert_eq!(page.bottom(), viewport.height);
}

#[test]
fn unavailable_empty_states_do_not_offer_creation() {
    let mut failed = listing(std::iter::empty());
    failed[0].sessions = Err("connection refused".into());
    let mut stale = listing(std::iter::once(session(5)));
    stale[0].stale = Some("connection refused".into());
    for machines in [
        Ok(Vec::new()),
        Err("discovery failed".into()),
        Ok(failed),
        Ok(stale),
    ] {
        let mut app = TestAppContext::single();
        let (root, cx) = window(&mut app, Vec::new(), false);
        root.update(cx, |root, cx| {
            root.take_listing(machines, cx);
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("empty-directory").is_none(),
            "no executing server"
        );
        assert!(
            cx.debug_bounds("empty-new").is_none(),
            "no executing server"
        );
    }
}

#[ev_gui::test]
fn directory_form_recovers_in_place_from_feed_updates(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, Vec::new(), false);
    root.update(cx, Root::show_directory);
    cx.run_until_parked();
    let page = root.read_with(cx, |root, _| root.directory_session.clone().unwrap());
    page.update(cx, |page, cx| page.write_path("/remote/draft", cx));
    root.update(cx, |root, cx| {
        root.take_listing(Ok(listing(std::iter::empty())), cx);
    });
    cx.run_until_parked();
    // cached paint does not copy debug bounds into the next frame.
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert!(
        cx.debug_bounds("directory-path").is_some(),
        "discovery refreshes the open form"
    );
    assert!(page.read_with(cx, crate::directory_session::DirectorySession::has_draft));
    root.update(cx, |root, cx| root.take_listing(Err("offline".into()), cx));
    assert!(page.read_with(cx, crate::directory_session::DirectorySession::has_draft));
    root.update(cx, |root, cx| {
        root.take_listing(Ok(listing(std::iter::empty())), cx);
    });
    assert_eq!(
        root.read_with(cx, |root, _| root
            .directory_session
            .as_ref()
            .unwrap()
            .entity_id()),
        page.entity_id()
    );
    assert!(page.read_with(cx, crate::directory_session::DirectorySession::has_draft));
}

#[ev_gui::test]
fn reachable_empty_server_is_not_a_returning_session(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing(std::iter::empty()), false);
    frame(&root, cx);
    cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(800.)));
    assert!(
        cx.debug_bounds("empty-title/Start your first session")
            .is_some()
    );
    assert!(cx.debug_bounds("empty-directory").is_some());
    let toggle = cx.debug_bounds("sidebar-toggle").unwrap();
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(
        cx.debug_bounds("empty-title/Start your first session")
            .is_some()
    );
}

#[ev_gui::test]
fn one_reachable_machine_still_allows_creation(cx: &mut TestAppContext) {
    let mut machines = listing(std::iter::empty());
    let mut offline = machines[0].clone();
    offline.server.machine = "offline".into();
    offline.stale = Some("connection refused".into());
    machines.push(offline);
    let (root, cx) = window(cx, machines, false);
    frame(&root, cx);
    cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(800.)));
    assert!(cx.debug_bounds("empty-directory").is_some());
    assert!(cx.debug_bounds("empty-recovery").is_none());
}

#[ev_gui::test]
fn listing_invalidates_creation_facts_cached_behind_a_page(cx: &mut TestAppContext) {
    // only a cataloged organizational project offers a creation destination.
    let mut machines = listing(std::iter::once(session(5)));
    machines[0].work_projects = Ok(super::fixture::work_projects());
    let (root, cx) = window(cx, machines, false);
    root.update(cx, |root, cx| {
        root.place_projects();
        root.show_directory(cx);
        root.session_list_rows(None);
        assert!(root.facts.borrow().as_ref().unwrap().1.start.is_some());
        let mut machines = listing(std::iter::once(session(5)));
        machines[0].stale = Some("offline".into());
        let mut online = machines[0].clone();
        online.server.machine = "other".into();
        online.stale = None;
        machines.push(online);
        root.take_listing(Ok(machines), cx);
        assert!(
            root.facts.borrow().is_none(),
            "a hidden sidebar must recompute its creation destination"
        );
    });
}

#[ev_gui::test]
fn palette_finds_and_opens_a_session(cx: &mut TestAppContext) {
    let (root, cx) = window(cx, listing((5..8).map(session)), false);
    cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
    root.update(cx, Root::toggle_palette);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(root.read_with(cx, |root, _| root.palette.is_open()));
    // the box has the keys: a query narrows, Enter opens the match.
    cx.simulate_input("session 6");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(!root.palette.is_open());
        assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 6))));
    });
    // Esc closes it without acting.
    root.update(cx, Root::toggle_palette);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(!root.palette.is_open());
        assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 6))));
    });
}

/// Events that `tx` sends, one at a time, and the frames the window
/// asked for as they arrived.
fn frames_for(
    cx: &mut VisualTestContext,
    tx: &async_channel::Sender<Followed>,
    lines: &[String],
) -> u64 {
    let before = perf::counters().frames;
    for line in lines {
        let event = serde_json::from_str(line).unwrap();
        tx.try_send(Followed::Signal(Signal::Event(Box::new(event))))
            .unwrap();
        cx.run_until_parked();
        // a key event draws the window first if it is dirty.
        cx.simulate_modifiers_change(Modifiers::default());
    }
    perf::counters().frames - before
}

#[ev_gui::test]
fn a_tab_out_of_sight_draws_nothing_as_it_streams(cx: &mut TestAppContext) {
    let quiet = (0..SESSIONS)
        .map(session)
        .filter(|s| !matches!(s.status.as_str(), "approval" | "question"));
    let (root, cx) = window(cx, listing(quiet), true);
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/multiturn.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let lines: Vec<String> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let half = lines.len() / 2;
    // two tabs, each replayed halfway: the first shows, the second not.
    let mut senders = Vec::new();
    root.update(cx, |root, cx| {
        let client = root.machines.as_ref().unwrap()[0].server.client.clone();
        for n in [5, 8] {
            let (tx, rx) = async_channel::unbounded();
            for line in &lines[..half] {
                let event = serde_json::from_str(line).unwrap();
                tx.try_send(Followed::Signal(Signal::Event(Box::new(event))))
                    .unwrap();
            }
            senders.push(tx);
            let key = ("mac".to_string(), format!("{n:032x}"));
            let view = cx.new(|cx| {
                SessionView::with_feed(
                    key.0.clone(),
                    key.1.clone(),
                    client.clone(),
                    root.clients.clone(),
                    rx,
                    cx,
                )
            });
            root.tabs.push(key.clone());
            root.workbench.ensure(&key);
            root.retained.insert(key.clone(), view.clone());
            if n == 5 {
                // as opening it does: the strip lists the column's tabs.
                root.workbench.focus(&key);
                root.selected = Some(key);
                root.session = Some(view);
            }
        }
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(idle(cx), Counters::default());
    assert_eq!(
        frames_for(cx, &senders[1], &lines[half..]),
        0,
        "the hidden tab's events redrew the window"
    );
    assert!(
        frames_for(cx, &senders[0], &lines[half..]) > 0,
        "the shown tab's events draw"
    );
}

#[ev_gui::test]
fn a_listing_of_the_same_sessions_only_updates_when_heard(cx: &mut TestAppContext) {
    let machines = listing((0..40).map(session));
    let (root, cx) = window(cx, machines.clone(), false);
    root.update(cx, |root, cx| root.take_listing(Ok(machines.clone()), cx));
    let changes = root.read_with(cx, |root, _| root.listing_changes);
    let mut again = machines.clone();
    let heard = std::time::Instant::now();
    again[0].heard = Some(heard);
    root.update(cx, |root, cx| root.take_listing(Ok(again.clone()), cx));
    root.read_with(cx, |root, _| {
        assert_eq!(root.listing_changes, changes, "the same sessions relisted");
        assert_eq!(root.machines.as_ref().unwrap()[0].heard, Some(heard));
    });
    again[0].sessions_mut().unwrap()[10].status = "running".into();
    root.update(cx, |root, cx| root.take_listing(Ok(again), cx));
    root.read_with(cx, |root, _| {
        assert!(root.listing_changes > changes, "a changed session is taken");
        assert_eq!(
            root.machines.as_ref().unwrap()[0]
                .sessions
                .as_ref()
                .unwrap()[3]
                .status,
            "running"
        );
    });
}

#[ev_gui::test]
fn the_servers_listing_replaces_an_edit_made_here(cx: &mut TestAppContext) {
    let machines = listing((0..40).map(session));
    let (root, cx) = window(cx, machines.clone(), false);
    root.update(cx, |root, cx| root.take_listing(Ok(machines.clone()), cx));
    let key = ("mac".to_string(), format!("{:032x}", 10));
    root.update(cx, |root, _| {
        // an archive the window shows before the server confirms it.
        root.listed_mut(&key).unwrap().status = "closed".into();
    });
    // the server never took it: its unchanged answer comes back.
    root.update(cx, |root, cx| root.take_listing(Ok(machines.clone()), cx));
    root.read_with(cx, |root, _| {
        assert_eq!(root.listed(&key).unwrap().status, "idle");
        let ours = root.machines.as_ref().unwrap()[0]
            .sessions
            .as_ref()
            .unwrap();
        let theirs = machines[0].sessions.as_ref().unwrap();
        assert!(
            std::sync::Arc::ptr_eq(ours, theirs),
            "the window holds the server's answer"
        );
    });
}
