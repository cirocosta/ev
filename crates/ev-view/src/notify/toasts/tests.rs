use super::*;
use ev_gui::{AppContext, TestAppContext, VisualTestContext, size};

fn question(prompt: &str, labels: &[&str]) -> Notification {
    let mut n = crate::notify::fixture(1).remove(0);
    n.kind = "question".into();
    n.id = "question".into();
    n.title = "Question".into();
    n.read = false;
    n.actions.clear();
    n.question = Some(ev_protocol::Question {
        id: "q".into(),
        questions: vec![ev_protocol::Query {
            question: prompt.into(),
            options: labels
                .iter()
                .map(|title| ev_protocol::QueryOption {
                    title: (*title).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }],
        ..Default::default()
    });
    n
}

fn draw(cx: &mut VisualTestContext, width: f32) {
    cx.simulate_resize(size(px(width), px(900.)));
    cx.update(|window, cx| window.draw(cx).clear());
}

fn keys(cx: &mut VisualTestContext, chords: &str) {
    // simulate_keystrokes sends only key-down; ev-gui clicks on release.
    for chord in chords.split_whitespace() {
        cx.simulate_keystrokes(chord);
        cx.simulate_event(ev_gui::KeyUpEvent {
            keystroke: ev_gui::Keystroke::parse(chord).unwrap(),
        });
    }
}

fn show(
    cx: &mut TestAppContext,
    notifications: Vec<Notification>,
) -> (Entity<Inbox>, &mut VisualTestContext) {
    let inbox = cx.new(|_| {
        let mut inbox = Inbox::new();
        inbox.insert("mac", crate::bench_client(), notifications.clone());
        inbox
    });
    let (toasts, cx) = cx.add_window_view(|_, cx| Toasts::new(inbox.clone(), cx));
    for n in notifications {
        toasts.update(cx, |toasts, cx| toasts.raise(("mac".into(), n.id), cx));
    }
    draw(cx, 1000.);
    (inbox, cx)
}

#[ev_gui::test]
fn question_text_opens_session_and_keeps_draft_without_preview(cx: &mut TestAppContext) {
    for keyboard in [false, true] {
        let mut n = question("Which store?", &["Local", "Remote"]);
        let session = n.target.session.clone();
        let question = n.question.as_mut().unwrap();
        question.questions[0].hint = "Supporting context".repeat(20);
        question.questions.push(question.questions[0].clone());
        let (inbox, cx) = show(cx, vec![n]);
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = cx.update(|_, cx| {
            let events = events.clone();
            cx.subscribe(&inbox, move |_, event: &InboxEvent, _| {
                events.borrow_mut().push(event.clone());
            })
        });
        let key = ("mac".into(), "question".into());
        let option = cx.debug_bounds("toast/mac/question/1").unwrap();
        cx.simulate_click(option.center(), ev_gui::Modifiers::default());
        assert!(events.borrow().is_empty());
        let text = cx
            .debug_bounds("toast-question/mac/question")
            .expect("actual question text");
        cx.simulate_mouse_move(text.center(), None, ev_gui::Modifiers::default());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(600));
        cx.run_until_parked();
        assert!(cx.debug_bounds("context-trigger").is_none());
        assert!(cx.debug_bounds("context-panel").is_none());
        cx.simulate_click(
            ev_gui::point(option.right() - px(2.), text.center().y),
            ev_gui::Modifiers::default(),
        );
        assert!(events.borrow().is_empty(), "blank space must not navigate");
        inbox.update(cx, |inbox, _| inbox.open = true);
        if keyboard {
            keys(cx, "shift-tab shift-tab enter");
        } else {
            cx.simulate_click(text.center(), ev_gui::Modifiers::default());
        }
        assert_eq!(
            *events.borrow(),
            vec![InboxEvent::Open {
                machine: "mac".into(),
                session
            }]
        );
        inbox.read_with(cx, |inbox, _| {
            assert!(inbox.get(&key).unwrap().read);
            assert!(!inbox.open);
            assert_eq!(inbox.answers[&key].draft.picks[0], vec![1]);
        });
    }
}

#[ev_gui::test]
fn same_id_replacement_redraw_uses_the_new_question_snapshot(cx: &mut TestAppContext) {
    let mut note = question("Store?", &["A", "B"]);
    let second = note.question.as_ref().unwrap().questions[0].clone();
    note.question.as_mut().unwrap().questions.push(second);
    let (inbox, cx) = show(cx, vec![note]);
    let key = ("mac".into(), "question".into());
    let first = cx.debug_bounds("toast/mac/question/0").unwrap().center();
    cx.simulate_click(first, ev_gui::Modifiers::default());
    draw(cx, 1000.);
    // replacing context under the same ID must discard the old draft and snapshot.
    inbox.update(cx, |inbox, cx| {
        inbox.feeds[0].items.list[0]
            .question
            .as_mut()
            .unwrap()
            .questions[0]
            .hint = "Changed context, same identity".into();
        inbox.sync_answers();
        assert!(!inbox.answers.contains_key(&key));
        cx.notify();
    });

    // a fresh render shares the replacement projection across options and navigation.
    draw(cx, 1000.);
    let other = cx.debug_bounds("toast/mac/question/1").unwrap().center();
    cx.simulate_click(other, ev_gui::Modifiers::default());
    draw(cx, 1000.);
    let next = cx
        .debug_bounds("toast-next-answer/mac/question")
        .unwrap()
        .center();
    cx.simulate_click(next, ev_gui::Modifiers::default());
    inbox.read_with(cx, |inbox, _| {
        let response = &inbox.answers[&key];
        assert_eq!(
            response.question,
            *inbox.feeds[0].items.list[0].question.as_ref().unwrap()
        );
        assert_eq!(response.draft.picks[0], vec![1]);
        assert_eq!(response.draft.step, 1);
    });
}

#[ev_gui::test]
fn question_width_follows_content_and_viewport(cx: &mut TestAppContext) {
    let (_, short) = show(cx, vec![question("Which store?", &["Local", "Remote"])]);
    let compact = short.debug_bounds("notification-toast").unwrap().size.width;
    assert!(
        compact >= px(360.) && compact <= px(400.),
        "compact: {compact:?}"
    );
    let (_, long) = show(
        cx,
        vec![question(
            "Should we capture the prompt actually used by each turn, or only show the initial setup?",
            &[
                "Capture the exact prompt received by the model on every turn",
                "Initial setup",
            ],
        )],
    );
    let wide = long.debug_bounds("notification-toast").unwrap().size.width;
    assert!(
        wide > compact,
        "long copy should have more room: {wide:?} vs {compact:?}"
    );
    assert!(wide <= px(560.));
    draw(long, 320.);
    let narrow = long.debug_bounds("notification-toast").unwrap();
    assert!(
        narrow.left() >= px(8.) && narrow.right() <= px(312.),
        "{narrow:?}"
    );
    for id in [
        "toast/mac/question/0",
        "toast/mac/question/1",
        "toast-open/mac/question",
        "toast-next-answer/mac/question",
    ] {
        let control = long.debug_bounds(id).unwrap();
        assert!(
            control.left() >= narrow.left() && control.right() <= narrow.right(),
            "{id} escaped a narrow card: {control:?}"
        );
    }
}

#[ev_gui::test]
fn mixed_toasts_keep_their_own_widths(cx: &mut TestAppContext) {
    let mut ordinary = crate::notify::fixture(1).remove(0);
    ordinary.id = "ordinary".into();
    let (_, cx) = show(
        cx,
        vec![ordinary, question("Which store?", &["Local", "Remote"])],
    );
    let ordinary = cx.debug_bounds("toast-card/ordinary").unwrap();
    let question = cx.debug_bounds("toast-card/question").unwrap();
    assert_eq!(ordinary.size.width, px(WIDTH));
    assert!(question.size.width > ordinary.size.width);
    assert_eq!(ordinary.right(), question.right());
}

#[ev_gui::test]
fn keyboard_choices_and_steps_preserve_width_and_do_not_navigate(cx: &mut TestAppContext) {
    let mut n = question("Which store?", &["Local", "Remote"]);
    let q = n.question.as_mut().unwrap();
    let mut second = q.questions[0].clone();
    second.question = "Which approach preserves the exact prompt and the context received by the model on every turn?".into();
    second.options[0].title = "Capture the exact prompt received by the model on every turn".into();
    q.questions.push(second);
    let (inbox, cx) = show(cx, vec![n]);
    let width = cx.debug_bounds("notification-toast").unwrap().size.width;
    assert!(
        width > px(360.),
        "the first step should already accommodate the longer later step"
    );
    let option = cx.debug_bounds("toast/mac/question/0").unwrap();
    cx.simulate_click(option.center(), ev_gui::Modifiers::default());
    assert!(
        cx.update(|window, cx| window.focused(cx).is_some()),
        "click should focus the option"
    );
    draw(cx, 1000.);
    assert!(
        cx.update(|window, cx| window.focused(cx).is_some()),
        "redraw should retain focus"
    );
    keys(cx, "space");
    inbox.read_with(cx, |inbox, _| {
        assert_eq!(
            inbox.answers[&("mac".into(), "question".into())]
                .draft
                .picks[0],
            Vec::<usize>::new()
        );
    });
    keys(cx, "enter tab space");
    inbox.read_with(cx, |inbox, _| {
        assert_eq!(
            inbox.answers[&("mac".into(), "question".into())]
                .draft
                .picks[0],
            vec![1]
        );
    });
    keys(cx, "shift-tab enter");
    inbox.read_with(cx, |inbox, _| {
        assert_eq!(
            inbox.answers[&("mac".into(), "question".into())]
                .draft
                .picks[0],
            vec![0]
        );
    });
    keys(cx, "tab tab tab enter");
    draw(cx, 1000.);
    inbox.read_with(cx, |inbox, _| {
        assert_eq!(
            inbox.answers[&("mac".into(), "question".into())].draft.step,
            1
        );
    });
    assert_eq!(
        cx.debug_bounds("notification-toast").unwrap().size.width,
        width
    );
    let back = cx.debug_bounds("toast-back-answer/mac/question").unwrap();
    cx.simulate_click(back.center(), ev_gui::Modifiers::default());
    draw(cx, 1000.);
    inbox.read_with(cx, |inbox, _| {
        assert_eq!(
            inbox.answers[&("mac".into(), "question".into())].draft.step,
            0
        );
    });
    assert_eq!(
        cx.debug_bounds("notification-toast").unwrap().size.width,
        width
    );
    inbox.read_with(cx, |inbox, _| {
        assert!(!inbox.get(&("mac".into(), "question".into())).unwrap().read);
    });
}

struct Backdrop {
    toasts: Entity<Toasts>,
    scroll: ev_gui::ScrollHandle,
    clicks: std::rc::Rc<std::cell::Cell<usize>>,
}

impl Render for Backdrop {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let clicks = self.clicks.clone();
        div()
            .size_full()
            .relative()
            .child(
                crate::cards::clickable("underlay")
                    .absolute()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                    .child(div().h(px(2000.))),
            )
            .child(self.toasts.clone())
    }
}

fn wheel(cx: &mut VisualTestContext, position: ev_gui::Point<ev_gui::Pixels>, delta: f32) {
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(0.), px(delta))),
        modifiers: ev_gui::Modifiers::default(),
        touch_phase: ev_gui::TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

#[ev_gui::test]
fn stack_isolates_wheels_but_transparent_gutters_pass_clicks(cx: &mut TestAppContext) {
    for overflowing in [false, true] {
        let mut ordinary = crate::notify::fixture(1).remove(0);
        ordinary.id = "ordinary".into();
        ordinary.actions.clear();
        let mut q = question("Which store?", &["Local", "Remote"]);
        if overflowing {
            let query = &mut q.question.as_mut().unwrap().questions[0];
            query.question = "A lengthy question to keep all the choices reachable by scrolling. "
                .repeat(10)
                .chars()
                .take(500)
                .collect();
            query.options = vec![ev_protocol::QueryOption {
                title: "A longer option whose full text wraps naturally without pushing choices outside the notification card".into(),
                ..Default::default()
            }; 5];
        }
        let inbox = cx.new(|_| {
            let mut inbox = Inbox::new();
            inbox.insert("mac", crate::bench_client(), vec![ordinary, q]);
            inbox
        });
        let toasts = cx.new(|cx| Toasts::new(inbox.clone(), cx));
        toasts.update(cx, |toasts, cx| {
            toasts.raise(("mac".into(), "ordinary".into()), cx);
            toasts.raise(("mac".into(), "question".into()), cx);
        });
        let scroll = ev_gui::ScrollHandle::new();
        let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
        let (_, cx) = cx.add_window_view(|_, _| Backdrop {
            toasts,
            scroll: scroll.clone(),
            clicks: clicks.clone(),
        });
        draw(cx, 1000.);
        cx.simulate_resize(size(px(1000.), px(420.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let stack = cx.debug_bounds("toasts").unwrap();
        let ordinary = cx.debug_bounds("toast-card/ordinary").unwrap();
        let gutter = ev_gui::point(stack.left() + px(4.), ordinary.center().y);
        cx.simulate_click(gutter, ev_gui::Modifiers::default());
        assert_eq!(clicks.get(), 1, "the gutter must not capture clicks");
        wheel(cx, gutter, -50.);
        assert_eq!(
            scroll.offset().y,
            px(0.),
            "the stack owns wheel input in its gutter"
        );
        wheel(cx, gutter, 50.);
        cx.simulate_click(ordinary.center(), ev_gui::Modifiers::default());
        assert_eq!(clicks.get(), 1, "the card must block the pane below");
        // The scroll region owns wheels even in a gutter and at either limit.
        // A click on the ordinary card closes it, so redraw before measuring.
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let stack = cx.debug_bounds("toasts").unwrap();
        let question = cx.debug_bounds("toast-card/question").unwrap();
        let before = question.top();
        let position = ev_gui::point(stack.center().x, stack.top() + px(10.));
        wheel(cx, position, -300.);
        assert_eq!(scroll.offset().y, px(0.), "wheel escaped through a card");
        if overflowing {
            assert!(
                cx.debug_bounds("toast-card/question").unwrap().top() < before - px(100.),
                "the stack itself must scroll"
            );
        }
        wheel(cx, position, -10000.);
        wheel(cx, position, -300.);
        assert_eq!(scroll.offset().y, px(0.), "wheel escaped at the limit");
        // Outside the stack, the underlying pane still scrolls normally.
        wheel(cx, ev_gui::point(px(20.), px(100.)), -100.);
        assert!(scroll.offset().y < px(0.));
    }
}

#[ev_gui::test]
fn completed_question_toast_opens_its_session(cx: &mut TestAppContext) {
    let mut n = question("Which store?", &["Local", "Remote"]);
    n.done = "Answered".into();
    let (inbox, cx) = show(cx, vec![n]);
    let card = cx.debug_bounds("notification-toast").unwrap();
    cx.simulate_click(card.center(), ev_gui::Modifiers::default());
    inbox.read_with(cx, |inbox, _| {
        assert!(inbox.get(&("mac".into(), "question".into())).unwrap().read);
    });
}
