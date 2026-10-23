use super::*;
use std::cell::Cell;

fn observation(output: &str) -> ShellObservation {
    ShellObservation {
        at: (0, 0),
        seq: 1,
        output: Some(output.into()),
        running: None,
        exit_code: None,
        truncated: false,
    }
}

#[gpui::test]
fn narrow_terminal_keeps_controls_inside_its_surface(cx: &mut gpui::TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| {
        Terminal::new(
            "a long synthetic command".into(),
            Rc::new(|_| {}),
            Rc::new(|_| {}),
        )
    });
    cx.simulate_resize(gpui::size(px(320.), px(800.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("process-terminal").unwrap();
    for control in [
        "collapse-terminal",
        "copy-terminal",
        "original-terminal",
        "latest-output",
    ] {
        let control = cx.debug_bounds(control).unwrap();
        assert!(control.left() >= bounds.left());
        assert!(control.right() <= bounds.right());
    }
}

#[test]
fn partial_chunks_preserve_exact_newlines() {
    let mut tail = Tail::default();
    for chunk in ["hel", "lo\r", "\n", "\nworld", "!"] {
        tail.observe(&observation(chunk));
    }
    assert_eq!(tail.text, "hello\r\n\nworld!");
}

#[test]
fn bounded_utf8_and_explicit_gaps() {
    let mut tail = Tail::default();
    tail.observe(&observation(&"😀".repeat(TAIL_BYTES)));
    assert!(tail.omitted);
    assert!(tail.text.len() <= TAIL_BYTES);
    assert!(tail.text.chars().all(|c| c == '😀'));
    let mut gap = observation("partial");
    gap.truncated = true;
    tail.observe(&gap);
    tail.observe(&observation("later"));
    assert!(tail.text.ends_with(&format!("{GAP}partiallater")));
    assert!(tail.text.len() <= TAIL_BYTES);
}

#[test]
fn truncated_suffix_never_joins_a_previous_partial_line() {
    let mut tail = Tail::default();
    tail.observe(&observation("previous partial"));
    let mut suffix = observation("retained suffix");
    suffix.truncated = true;
    tail.observe(&suffix);
    assert_eq!(tail.text, format!("previous partial{GAP}retained suffix"));
}

#[gpui::test]
fn replay_regression_resets_output_and_completion(cx: &mut gpui::TestAppContext) {
    let (view, cx) =
        cx.add_window_view(|_, _| Terminal::new("demo".into(), Rc::new(|_| {}), Rc::new(|_| {})));
    let mut done = observation("old output");
    done.exit_code = Some(7);
    let mut process = ShellProcess {
        origin: (0, 0),
        id: "p1".into(),
        observations: vec![done, observation("old tail")],
        revision: 10,
    };
    view.update(cx, |view, cx| view.sync(&process, cx));
    process.observations.clear();
    process.revision = 1;
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        assert_eq!(view.tail.text, "");
        assert_eq!(view.tail.status(), "Awaiting observation");
    });
    for chunk in ["new", " output"] {
        process.observations.push(observation(chunk));
        process.revision += 1;
        view.update(cx, |view, cx| view.sync(&process, cx));
    }
    view.read_with(cx, |view, _| assert_eq!(view.tail.text, "new output"));
}

#[test]
fn observation_is_not_realtime_liveness_and_late_bytes_keep_completion() {
    let mut tail = Tail::default();
    assert_eq!(tail.status(), "Awaiting observation");
    let mut running = observation("");
    running.running = Some(true);
    tail.observe(&running);
    assert_eq!(tail.status(), "Running when last observed");
    let mut done = observation("done");
    done.running = Some(false);
    done.exit_code = Some(7);
    tail.observe(&done);
    tail.observe(&running);
    assert_eq!(tail.status(), "Failed · exit 7");
    tail.observe(&observation("late bytes"));
    assert_eq!(tail.status(), "Failed · exit 7");
    let mut success = Tail::default();
    done.exit_code = Some(0);
    success.observe(&done);
    assert_eq!(success.status(), "Completed · exit 0");
}

#[gpui::test]
fn suffix_sync_preserves_scroll_and_callbacks(cx: &mut gpui::TestAppContext) {
    let copied = Rc::new(Cell::new(0));
    let originals = Rc::new(Cell::new(0));
    let (view, cx) = cx.add_window_view(|_, _| {
        let copy = copied.clone();
        let original = originals.clone();
        Terminal::new(
            "printf hello".into(),
            Rc::new(move |_| copy.set(copy.get() + 1)),
            Rc::new(move |_| original.set(original.get() + 1)),
        )
    });
    let mut process = ShellProcess {
        origin: (0, 0),
        id: "p1".into(),
        observations: vec![observation(&"line\n".repeat(100))],
        revision: 1,
    };
    view.update(cx, |view, cx| view.sync(&process, cx));
    cx.update(|window, cx| window.draw(cx).clear());
    view.read_with(cx, |view, _| assert!(view.at_bottom()));
    let command_bounds = cx.debug_bounds("terminal-command").unwrap();
    view.update(cx, |view, _| {
        view.scroll.set_offset(gpui::point(px(0.), px(-20.)));
    });
    process.observations.push(observation("partial"));
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        assert_eq!(view.scroll.offset().y, px(-20.));
        let len = view.tail.text.len();
        view.sync(&process, cx);
        assert_eq!(view.tail.text.len(), len);
        view.act(Action::Copy, cx);
        view.act(Action::Originals, cx);
    });
    assert_eq!(copied.get(), 1);
    assert_eq!(originals.get(), 1);
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(cx.debug_bounds("terminal-command").unwrap(), command_bounds);
    let collapse = cx.debug_bounds("collapse-terminal").unwrap();
    cx.simulate_click(collapse.center(), gpui::Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    view.read_with(cx, |view, _| assert!(view.collapsed));
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| assert!(view.collapsed));
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    view.read_with(cx, |view, _| assert!(!view.collapsed));
    process
        .observations
        .push(observation(&"new\n".repeat(TAIL_BYTES)));
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        assert!(view.expired);
        view.act(Action::Latest, cx);
        assert!(!view.expired);
    });
}
