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
    let (view, cx) = cx.add_window_view(|_, _| {
        Terminal::new(
            "a long synthetic command".into(),
            Rc::new(|_| {}),
            Rc::new(|_| {}),
        )
    });
    view.update(cx, |view, cx| {
        view.tail.observed = true;
        view.tail.running = Some(true);
        view.act(Action::Collapse, cx);
    });
    cx.simulate_resize(gpui::size(px(320.), px(800.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("process-terminal").unwrap();
    let title = cx.debug_bounds("terminal-title").unwrap();
    let status = cx.debug_bounds("terminal-status").unwrap();
    assert_eq!(
        title.left(),
        bounds.left() + px(crate::cards::DISCLOSURE_WIDTH + crate::cards::MARK_WIDTH)
    );
    assert!(title.right() <= status.left());
    for control in ["collapse-terminal", "copy-terminal", "original-terminal"] {
        let control = cx.debug_bounds(control).unwrap();
        assert!(control.left() >= bounds.left());
        assert!(control.right() <= bounds.right());
    }
}

#[gpui::test]
fn collapsed_terminal_uses_compact_activity_spacing(cx: &mut gpui::TestAppContext) {
    struct Actions(Vec<gpui::Entity<Terminal>>);
    impl Render for Actions {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .children(self.0.iter().enumerate().map(|(i, terminal)| {
                    div()
                        .debug_selector(move || format!("action-{i}"))
                        .child(terminal.clone())
                }))
        }
    }

    let (_, cx) = cx.add_window_view(|_, cx| {
        Actions(
            ["demo", "python3 - <<'PY'\nimport json\nprint(1)\nPY"]
                .into_iter()
                .map(|command| {
                    cx.new(|_| Terminal::new(command.into(), Rc::new(|_| {}), Rc::new(|_| {})))
                })
                .collect(),
        )
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let first = cx.debug_bounds("action-0").unwrap();
    let second = cx.debug_bounds("action-1").unwrap();
    assert_eq!(first.size.height, px(24.));
    assert_eq!(second.size.height, px(24.));
    assert_eq!(second.top() - first.top(), px(24.));
}

#[gpui::test]
fn terminal_header_and_chevron_each_toggle_once(cx: &mut gpui::TestAppContext) {
    let (view, cx) =
        cx.add_window_view(|_, _| Terminal::new("demo".into(), Rc::new(|_| {}), Rc::new(|_| {})));
    cx.update(|window, cx| window.draw(cx).clear());
    let title = cx.debug_bounds("terminal-title").unwrap();
    cx.simulate_click(title.center(), gpui::Modifiers::default());
    view.read_with(cx, |view, _| assert!(!view.collapsed));
    cx.update(|window, cx| window.draw(cx).clear());
    let chevron = cx.debug_bounds("collapse-terminal").unwrap();
    cx.simulate_click(chevron.center(), gpui::Modifiers::default());
    view.read_with(cx, |view, _| assert!(view.collapsed));
    cx.update(|window, cx| window.draw(cx).clear());
    let status = cx.debug_bounds("terminal-status").unwrap();
    cx.simulate_click(status.center(), gpui::Modifiers::default());
    view.read_with(cx, |view, _| assert!(!view.collapsed));
}

#[gpui::test]
fn terminal_starts_collapsed_and_preserves_choice_on_sync(cx: &mut gpui::TestAppContext) {
    let (view, cx) =
        cx.add_window_view(|_, _| Terminal::new("demo".into(), Rc::new(|_| {}), Rc::new(|_| {})));
    cx.update(|window, cx| window.draw(cx).clear());
    view.read_with(cx, |view, _| assert!(view.collapsed));
    assert!(cx.debug_bounds("terminal-output").is_none());
    assert!(cx.debug_bounds("terminal-icon").is_some());
    let toggle = cx.debug_bounds("collapse-terminal").unwrap();
    cx.simulate_click(toggle.center(), gpui::Modifiers::default());
    let mut process = ShellProcess {
        origin: (0, 0),
        id: "p1".into(),
        observations: vec![observation("output")],
        revision: 1,
    };
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        assert!(!view.collapsed);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("terminal-output").is_some());
    view.update(cx, |view, cx| view.act(Action::Collapse, cx));
    process.observations.push(observation("more output"));
    process.revision += 1;
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        assert!(view.collapsed);
        assert_eq!(view.tail.text, "outputmore output");
    });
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
    assert_eq!(success.status(), "Completed");
}

#[test]
fn successful_terminal_uses_existing_timing_and_keeps_failure_details() {
    let mut terminal = Terminal::new("true".into(), Rc::new(|_| {}), Rc::new(|_| {}));
    let mut done = observation("");
    done.running = Some(false);
    done.exit_code = Some(0);
    terminal.tail.observe(&done);
    assert_eq!(terminal.status_detail().as_deref(), Some("Completed"));
    terminal.timing = Some("12ms".into());
    assert_eq!(terminal.status_detail(), None);
    done.exit_code = Some(7);
    terminal.tail.observe(&done);
    assert_eq!(terminal.status_detail().as_deref(), Some("Failed · exit 7"));
    assert_eq!(terminal.timing.as_deref(), Some("12ms"));
}

#[gpui::test]
fn suffix_sync_preserves_preview_and_callbacks(cx: &mut gpui::TestAppContext) {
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
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        view.act(Action::Collapse, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let command_bounds = cx.debug_bounds("terminal-command").unwrap();
    let output_bounds = cx.debug_bounds("terminal-output").unwrap();
    process.observations.push(observation("partial"));
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        assert!(!view.expanded);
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
    assert_eq!(cx.debug_bounds("terminal-output").unwrap(), output_bounds);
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
        assert!(view.tail.omitted);
        assert!(!view.expanded);
        view.act(Action::Expand, cx);
        assert!(view.expanded);
    });
}

#[test]
fn preview_bounds_lines_and_utf8_bytes() {
    assert_eq!(preview("small\noutput"), "small\noutput");
    let lines = "line\n".repeat(100);
    assert_eq!(preview(&lines).lines().count(), PREVIEW_LINES);
    let exact = "line\n".repeat(PREVIEW_LINES);
    assert_eq!(preview(&exact), exact);
    assert_eq!(preview(exact.trim_end()), exact.trim_end());
    let unicode = "😀".repeat(1000);
    let shown = preview(&unicode);
    assert!(shown.len() <= PREVIEW_BYTES);
    assert!(shown.chars().all(|c| c == '😀'));
    let boundary = format!("{}😀", "a".repeat(PREVIEW_BYTES - 1));
    assert_eq!(preview(&boundary).len(), PREVIEW_BYTES - 1);
}

#[gpui::test]
fn long_output_expands_in_feed_without_a_scroll_viewport(cx: &mut gpui::TestAppContext) {
    let (view, cx) =
        cx.add_window_view(|_, _| Terminal::new("demo".into(), Rc::new(|_| {}), Rc::new(|_| {})));
    let process = ShellProcess {
        origin: (0, 0),
        id: "p1".into(),
        observations: vec![observation(&"line\n".repeat(60))],
        revision: 1,
    };
    view.update(cx, |view, cx| {
        view.sync(&process, cx);
        view.act(Action::Collapse, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let preview_height = cx.debug_bounds("terminal-output").unwrap().size.height;
    let expand = cx.debug_bounds("expand-terminal").unwrap();
    cx.simulate_click(expand.center(), gpui::Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    let expanded_height = cx.debug_bounds("terminal-output").unwrap().size.height;
    assert!(expanded_height > preview_height);
    assert!(expanded_height > px(330.));
    view.update(cx, |view, cx| view.act(Action::Expand, cx));
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(
        cx.debug_bounds("terminal-output").unwrap().size.height,
        preview_height
    );
}

#[test]
fn appended_completion_remains_explicitly_hidden_until_expansion() {
    let mut tail = Tail::default();
    tail.observe(&observation(&"line\n".repeat(20)));
    let shown = preview(&tail.text).to_owned();
    let hidden = tail.text.len() - shown.len();
    tail.observe(&observation("distinctive failure\n"));
    assert_eq!(preview(&tail.text), shown);
    assert_eq!(
        tail.text.len() - preview(&tail.text).len(),
        hidden + "distinctive failure\n".len()
    );
    assert!(tail.text.ends_with("distinctive failure\n"));
}

#[gpui::test]
fn long_terminal_command_leaves_fixed_activity_columns(cx: &mut gpui::TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| {
        Terminal::new(
            "git status --short; ".repeat(80),
            Rc::new(|_| {}),
            Rc::new(|_| {}),
        )
    });
    cx.simulate_resize(gpui::size(px(640.), px(800.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let surface = cx.debug_bounds("process-terminal").unwrap();
    let disclosure = cx.debug_bounds("collapse-terminal").unwrap();
    let icon = cx.debug_bounds("terminal-icon").unwrap();
    assert_eq!(disclosure.size.width, px(crate::cards::DISCLOSURE_WIDTH));
    assert_eq!(
        icon.left(),
        surface.left() + px(crate::cards::DISCLOSURE_WIDTH)
    );
    let title = cx.debug_bounds("terminal-title").unwrap();
    let status = cx.debug_bounds("terminal-status").unwrap();
    assert_eq!(icon.size.width, px(crate::cards::MARK_WIDTH));
    assert_eq!(title.left(), icon.right());
    assert!(title.right() <= status.left());
    assert_eq!(status.right(), surface.right());
    assert_eq!(surface.size.height, px(24.));
}

#[test]
fn command_titles_are_single_line_previews() {
    for (command, expected) in [
        ("printf hello", "printf hello"),
        (
            "\n \r\npython3 - <<'PY'\r\nprint('😀')\r\nPY\r\n",
            "python3 - <<'PY' · +2 lines",
        ),
        ("\tprintf\thello\u{2028}world", "printf hello world"),
        ("\n\t", "Terminal"),
    ] {
        assert_eq!(command_title(command), expected);
    }
}

#[gpui::test]
fn terminal_actions_only_appear_inside_expansion(cx: &mut gpui::TestAppContext) {
    let copied = Rc::new(Cell::new(0));
    let originals = Rc::new(Cell::new(0));
    let (view, cx) = cx.add_window_view(|_, _| {
        let copy = copied.clone();
        let original = originals.clone();
        Terminal::new(
            "python3 - <<'PY'\nprint('😀')\nPY".into(),
            Rc::new(move |_| copy.set(copy.get() + 1)),
            Rc::new(move |_| original.set(original.get() + 1)),
        )
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("copy-terminal").is_none());
    assert!(cx.debug_bounds("original-terminal").is_none());
    assert!(cx.debug_bounds("terminal-menu").is_none());
    view.update(cx, |view, cx| view.act(Action::Collapse, cx));
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("terminal-command").unwrap().size.height > px(24.));
    for id in ["copy-terminal", "original-terminal"] {
        let control = cx.debug_bounds(id).unwrap();
        let output = cx.debug_bounds("terminal-output").unwrap();
        assert!(control.top() >= output.bottom());
        cx.simulate_click(control.center(), gpui::Modifiers::default());
    }
    assert_eq!(copied.get(), 1);
    assert_eq!(originals.get(), 1);
    view.read_with(cx, |view, _| {
        assert_eq!(view.command, "python3 - <<'PY'\nprint('😀')\nPY");
    });
}

#[gpui::test]
fn expanded_terminal_actions_support_keyboard_traversal(cx: &mut gpui::TestAppContext) {
    let copied = Rc::new(Cell::new(0));
    let originals = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, _| {
        let copy = copied.clone();
        let original = originals.clone();
        Terminal::new(
            "printf hello".into(),
            Rc::new(move |_| copy.set(copy.get() + 1)),
            Rc::new(move |_| original.set(original.get() + 1)),
        )
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let toggle = cx.debug_bounds("collapse-terminal").unwrap();
    cx.simulate_click(toggle.center(), gpui::Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_keystrokes("tab enter");
    assert_eq!(copied.get(), 0);
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(copied.get(), 1);
    cx.simulate_keystrokes("tab space");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    });
    assert_eq!(originals.get(), 1);
    cx.simulate_keystrokes("shift-tab enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(copied.get(), 2);
}

#[gpui::test]
fn experiment_details_only_show_in_the_expanded_surface(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, _| {
        let mut terminal = Terminal::new("printf exact".into(), Rc::new(|_| {}), Rc::new(|_| {}));
        terminal.set_metadata(Some("Hypothesis: exact bytes\nExpected: exact".into()));
        terminal
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("terminal-experiment-details").is_none());
    view.update(cx, |view, cx| view.act(Action::Collapse, cx));
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("terminal-experiment-details").is_some());
    view.read_with(cx, |view, _| {
        assert_eq!(view.command, "printf exact");
        assert_eq!(
            view.metadata.as_deref(),
            Some("Hypothesis: exact bytes\nExpected: exact")
        );
    });
}
