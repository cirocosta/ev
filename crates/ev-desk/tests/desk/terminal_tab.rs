//! The terminal tab in the window (`docs/ev-view/terminal.md`): opened
//! from the keyboard and the palette, a shell on the session's server
//! (here the synthetic source, which sends the frames the real server
//! does), the grid, input and size, and what the tab says when the shell
//! or the connection ends.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm};
use ev_desk::showcase;
use ev_draw::geom::Rect;
use ev_host::{Key, Modifiers, code};
use ev_live::terminal::Status;
use ev_live::{SyntheticTerminals, TerminalError};
use ev_ui::Role;

fn rig() -> (Rig, Arc<SyntheticTerminals>) {
    rig_with_keys(ev_desk::keys::Keys::defaults())
}

fn rig_with_keys(keys: ev_desk::keys::Keys) -> (Rig, Arc<SyntheticTerminals>) {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.keys = keys;
    let source = SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    // the session's own stream would wake the window too
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    (rig, source)
}

fn open_terminal(rig: &mut Rig) {
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
}

fn new_terminal(rig: &mut Rig) {
    rig.cmd('t', code::T);
}

/// The screen of the terminal on screen as text.
fn screen(rig: &mut Rig) -> String {
    rig.desk()
        .terms()
        .shown_tab()
        .map(|tab| {
            tab.snapshot()
                .lines()
                .map(|l| l.text.trim_end().to_owned())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn live(rig: &mut Rig) {
    rig.settle("the shell is live and has the keyboard", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
}

#[test]
fn ctrl_backquote_opens_a_shell_in_the_session_and_what_is_typed_reaches_it() {
    let (mut rig, source) = rig();
    assert!(rig.desk().terms().is_empty());
    open_terminal(&mut rig);
    live(&mut rig);
    assert_eq!(rig.desk().terms().len(), 1);
    assert_eq!(source.stats().starts, 1);
    // the session is the tab under the terminal
    let owner = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("shown")
        .session
        .clone();
    assert_eq!(Some(&owner), rig.desk().active_key());
    rig.type_text("echo hello tab");
    rig.enter(false);
    rig.settle("the echo", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            t.snapshot()
                .lines()
                .any(|l| l.text.starts_with("hello tab"))
        })
    });
    // Ctrl-` again shows the live terminal and starts no second one
    open_terminal(&mut rig);
    assert_eq!((rig.desk().terms().len(), source.stats().starts), (1, 1));
}

#[test]
fn new_terminal_starts_another_shell_and_each_keeps_its_own_screen() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let first = rig.desk().terms().shown.expect("shown");
    new_terminal(&mut rig);
    live(&mut rig);
    let second = rig.desk().terms().shown.expect("shown");
    assert_eq!((rig.desk().terms().len(), source.stats().starts), (2, 2));
    // both exist: what is typed goes to the one on screen only
    rig.type_text("echo from-second");
    rig.enter(false);
    rig.settle("the second's echo", |desk| {
        desk.terms()
            .get(second)
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text == "from-second"))
    });
    rig.desk().show_terminal(first);
    rig.nudge();
    live(&mut rig);
    rig.type_text("echo from-first");
    rig.enter(false);
    rig.settle("the first's echo", |desk| {
        desk.terms()
            .get(first)
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text == "from-first"))
    });
    // each screen has its own text and not the other's
    let text = |rig: &mut Rig, serial: u64| -> String {
        rig.desk()
            .terms()
            .get(serial)
            .expect("tab")
            .snapshot()
            .lines()
            .map(|l| l.text.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(!text(&mut rig, first).contains("from-second"));
    assert!(!text(&mut rig, second).contains("from-first"));
    assert!(text(&mut rig, second).contains("from-second"));
}

#[test]
fn the_inset_grids_size_reaches_the_shell_after_each_resize() {
    let (mut rig, _source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    for (width, height) in [(1200.0, 800.0), (640.0, 613.0)] {
        rig.resize(width, height);
        rig.settle("the shell has the size of the grid", |desk| {
            desk.terms().shown_tab().is_some_and(|tab| {
                let size = tab.snapshot().size;
                size.cell_height > 0 && (size.cols, size.rows) == tab.view().size_cells()
            })
        });
        let tab = rig.desk().terms().shown_tab().expect("shown terminal");
        let rect = tab.view().rect().expect("painted grid");
        let metrics = tab.view().metrics().expect("cell metrics");
        let size = tab.snapshot().size;
        let geometry = rig.script.handler().geometry();
        let grid = geometry
            .iter()
            .find(|node| node.role() == Role::TextField && node.rect() == rect)
            .expect("grid input node");
        let viewport = geometry
            .node(grid.parent().expect("grid parent"))
            .expect("viewport")
            .rect();
        assert_eq!(
            rect,
            Rect::new(
                viewport.x + 12.0,
                viewport.y + 8.0,
                viewport.w - 12.0,
                viewport.h - 8.0,
            ),
            "grid inset at width {width}; metrics {metrics:?}"
        );
        assert!((f32::from(size.cols) - (rect.w / metrics.cell_w).floor()).abs() < f32::EPSILON);
        assert!((f32::from(size.rows) - (rect.h / metrics.line_h).floor()).abs() < f32::EPSILON);
        assert_eq!(size.cell_height, 40, "20-point pitch at 2x");
    }
}

#[test]
fn a_shell_that_exits_with_a_status_closes_the_tab_and_a_signal_keeps_it() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("exit");
    rig.enter(false);
    rig.settle("the tab is gone", |desk| desk.terms().is_empty());
    assert!(rig.desk().terms().shown.is_none());
    rig.settle("the release was answered", |desk| {
        desk.terms().closing() == 0
    });
    assert_eq!(source.stats().closes, 1);
    // a session tab is on screen again, with the composer
    assert!(rig.desk().feed().is_some());

    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("kill");
    rig.enter(false);
    rig.settle("the signal", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().status == Status::Exited)
    });
    // the last screen stays, and the status line says why
    assert_eq!(rig.desk().terms().len(), 1);
    assert!(screen(&mut rig).contains("kill"));
    assert!(rig.center_of("exited on a signal").is_some());
    // nothing was released for it: a close of another terminal, answered
    // after the signal, is the barrier behind which a release would show
    new_terminal(&mut rig);
    live(&mut rig);
    rig.cmd('w', code::W);
    rig.settle("the other close is answered", |desk| {
        desk.terms().closing() == 0
    });
    assert_eq!(
        source.stats().closes,
        2,
        "the exit with a status and the other terminal; none for the signal"
    );
}

#[test]
fn a_lost_connection_is_said_in_the_tab_and_reconnect_attaches_the_same_terminal() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    source.drop_connection(&id, "connection reset by the test");
    rig.settle("lost", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| matches!(t.snapshot().status, Status::Lost(_)))
    });
    assert!(rig.center_of("connection reset by the test").is_some());
    let attaches = source.stats().attaches;
    rig.click_label("Reconnect");
    live(&mut rig);
    assert_eq!(source.stats().attaches, attaches + 1);
    assert_eq!(source.stats().starts, 1, "never a replacement");
    assert_eq!(rig.desk().terms().shown_tab().expect("shown").id(), &id);
}

#[test]
fn closing_the_tab_ends_the_shell_and_an_uncertain_close_restores_it_unshown() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    source.hold_closes(true);
    // Cmd-W closes the terminal on screen, not the session under it
    rig.cmd('w', code::W);
    assert!(rig.desk().terms().is_empty());
    assert!(rig.desk().feed().is_some(), "the session is still open");
    assert_eq!(rig.desk().terms().closing(), 1, "the answer is awaited");
    source.hold_closes(false);
    rig.settle("the answer", |desk| desk.terms().closing() == 0);
    assert_eq!(source.stats().closes, 1);

    // two failures: uncertain
    open_terminal(&mut rig);
    live(&mut rig);
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    source.fail_closes([
        TerminalError::transient("connection reset"),
        TerminalError::transient("bad gateway"),
    ]);
    rig.cmd('w', code::W);
    rig.settle("restored", |desk| desk.terms().len() == 1);
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(notice.starts_with("Terminal close uncertain"), "{notice}");
    assert!(
        notice.contains("bad gateway") && notice.contains(&*id),
        "{notice}"
    );
    assert!(
        rig.desk().terms().shown.is_none(),
        "restored in the background, focus stays"
    );
    // closing it again retries the same terminal
    let serial = rig.desk().terms().iter().next().expect("tab").serial;
    rig.desk().show_terminal(serial);
    rig.cmd('w', code::W);
    rig.settle("closed", |desk| {
        desk.terms().is_empty() && desk.terms().closing() == 0
    });
    assert_eq!(source.stats().closes, 4);
}

#[test]
fn a_terminal_needs_a_session() {
    let (mut rig, source) = rig();
    // close the one open session: nothing to own a terminal
    rig.cmd('w', code::W);
    assert!(rig.desk().tabs().is_empty());
    open_terminal(&mut rig);
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(notice.starts_with("No session open"), "{notice}");
    assert_eq!(source.stats().starts, 0);
}

#[test]
fn the_palette_lists_the_terminal_commands_with_their_keys_and_runs_them() {
    let (mut rig, source) = rig();
    rig.cmd('k', code::K);
    rig.type_text("terminal");
    let rows: Vec<(String, String)> = {
        let palette = rig.desk().palette().expect("the palette is open");
        (0..palette.len())
            .filter_map(|at| palette.row(at))
            .map(|item| (item.label.clone(), item.detail.clone()))
            .collect()
    };
    assert!(
        rows.contains(&("Open Terminal".to_owned(), "Ctrl-`".to_owned())),
        "{rows:?}"
    );
    assert!(
        rows.contains(&("New Terminal".to_owned(), "Cmd-T".to_owned())),
        "{rows:?}"
    );
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    live(&mut rig);
    assert_eq!(source.stats().starts, 1);
}

#[test]
fn only_the_terminal_on_screen_is_watched() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let first = rig.desk().terms().shown.expect("shown");
    new_terminal(&mut rig);
    live(&mut rig);
    let second = rig.desk().terms().shown.expect("shown");
    let watched = |rig: &mut Rig| -> Vec<bool> {
        rig.desk()
            .terms()
            .iter()
            .map(ev_desk::term_tabs::TermTab::watched)
            .collect()
    };
    assert_eq!(watched(&mut rig), [false, true]);
    // a hidden shell that prints is published without a wake (counted in
    // terminal_cost.rs); the window takes its snapshot when it is shown
    let hidden = rig.desk().terms().get(first).expect("tab").id().clone();
    source.type_text(&hidden, "echo quiet\n");
    rig.desk().show_terminal(first);
    rig.pump();
    assert_eq!(watched(&mut rig), [true, false]);
    rig.settle("the shown shell has its output", |desk| {
        desk.terms()
            .get(first)
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text.starts_with("quiet")))
    });
    // closing the second ends its watch with the tab
    rig.desk().close_terminal(second);
    rig.settle("the close", |desk| desk.terms().closing() == 0);
    assert_eq!(watched(&mut rig), [true]);
}

#[test]
fn the_tab_is_named_by_the_program_or_the_start_directory() {
    let (mut rig, _source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let label = |rig: &mut Rig| {
        rig.desk()
            .terms()
            .shown_tab()
            .expect("shown")
            .label()
            .to_owned()
    };
    assert_eq!(
        label(&mut rig),
        "terminal \u{2014} project",
        "the directory's name"
    );
    rig.type_text("title build");
    rig.enter(false);
    rig.settle("the program's title", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.label() == "build")
    });
}

#[test]
fn a_terminal_the_server_does_not_have_is_not_called_connecting() {
    let (mut rig, source) = rig();
    rig.desk()
        .attach_terminal("0123456789abcdef0123456789abcdef");
    rig.settle("lost", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| matches!(t.snapshot().status, Status::Lost(_)))
    });
    assert_eq!(source.stats().starts, 0);
    let tab = rig.desk().terms().shown_tab().expect("shown");
    assert!(
        !tab.snapshot().detail.contains("connecting"),
        "{}",
        tab.snapshot().detail
    );
    assert!(tab.label().contains("no replacement was created"));
}

#[test]
fn a_strip_with_more_tabs_than_fit_keeps_the_shown_tab_inside_its_column() {
    let (mut rig, _source) = rig();
    // six sessions of 200 points each do not fit beside the sidebar and
    // the right panel
    for n in 0..6 {
        let key = common::key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.pump();
    // the strip ends at the window's edge: there is no panel beside it
    let panel = 1200.0;
    let tab = rig
        .rect_of("terminal \u{2014} project")
        .expect("the terminal's tab");
    assert!(
        tab.0 >= 0.0 && tab.0 + tab.2 <= panel,
        "the tab at {tab:?} spills under the panel at {panel}"
    );
    // and a session tab shown again is in view too
    rig.desk().activate_tab(0);
    rig.nudge();
    let first = rig
        .desk()
        .tabs()
        .get(0)
        .expect("tab")
        .data
        .label()
        .to_owned();
    let tab = rig.rect_of(&first).expect("the first tab");
    assert!(tab.0 + tab.2 <= panel, "the tab at {tab:?} is clipped");
}

/// What the shells received from the viewer, without the housekeeping.
fn received(source: &SyntheticTerminals) -> Vec<ev_live::terminal::WireInput> {
    source
        .stats()
        .inputs
        .into_iter()
        .filter(|input| {
            !matches!(
                input,
                ev_live::terminal::WireInput::Resize(_)
                    | ev_live::terminal::WireInput::Appearance(_)
            )
        })
        .collect()
}

/// Waits until the shells have received `n` inputs (they travel through
/// the data plane's task) and returns them.
fn received_n(
    rig: &mut Rig,
    source: &SyntheticTerminals,
    n: usize,
) -> Vec<ev_live::terminal::WireInput> {
    rig.settle("the inputs arrived", |_| received(source).len() >= n);
    received(source)
}

fn key(name: &str, modifiers: u8) -> ev_live::terminal::WireInput {
    ev_live::terminal::WireInput::Key(ev_protocol::terminal::Key {
        name: name.to_owned(),
        text: String::new(),
        modifiers,
    })
}

#[test]
fn control_and_option_combinations_reach_the_shell_as_named_keys_with_modifiers() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let sent = |rig: &mut Rig, c: char, hardware: u16, modifiers: Modifiers| {
        rig.key(Key::char(c), modifiers, hardware);
    };
    sent(&mut rig, 'c', code::C, Modifiers::CTRL);
    sent(&mut rig, 'd', code::D, Modifiers::CTRL);
    // Ctrl-W is the shell's (delete a word), not Close Tab
    sent(&mut rig, 'w', code::W, Modifiers::CTRL);
    // Option acts as Meta
    sent(&mut rig, 'b', code::B, Modifiers::ALT);
    assert_eq!(
        received_n(&mut rig, &source, 4),
        [key("c", 4), key("d", 4), key("w", 4), key("b", 2)]
    );
    assert_eq!(rig.desk().terms().len(), 1, "Ctrl-W closed nothing");
}

#[test]
fn a_paste_is_sent_as_a_paste_and_a_composition_only_when_committed() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.script.host_mut().clipboard = Some("pasted text".to_owned());
    rig.cmd('v', code::V);
    assert_eq!(
        received_n(&mut rig, &source, 1),
        [ev_live::terminal::WireInput::Paste(
            "pasted text".to_owned()
        )]
    );
    // the composition is not drawn nor sent; the commit is
    rig.send(ev_host::Event::Text(
        ev_host::TextEvent::Compose {
            text: "e".to_owned(),
            selection: (1, 1),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    rig.type_text("\u{e9}");
    // the commit is behind the composition in the same queue: when it
    // has arrived, the composition would have
    let all = received_n(&mut rig, &source, 2);
    assert_eq!(
        all,
        [
            ev_live::terminal::WireInput::Paste("pasted text".to_owned()),
            ev_live::terminal::WireInput::Text("\u{e9}".to_owned())
        ],
        "a composition sends nothing"
    );
}

fn wheel(rig: &mut Rig, dy: f32) {
    let mut scroll = ev_host::Scroll::new((0.0, dy), ev_host::ScrollUnit::Lines);
    // over the grid
    scroll.position = (600.0, 400.0);
    rig.send(ev_host::Event::Scroll(scroll));
    rig.pump();
}

#[test]
fn the_wheel_moves_through_the_scrollback_and_a_key_returns_to_the_live_screen() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("burst 200\n");
    rig.settle("the output", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().history_len() > 100)
    });
    let at_bottom = |rig: &mut Rig| {
        rig.desk()
            .terms()
            .shown_tab()
            .expect("shown")
            .view()
            .at_bottom()
    };
    assert!(at_bottom(&mut rig));
    let sent = received(&source).len();
    wheel(&mut rig, 5.0);
    assert!(
        !at_bottom(&mut rig),
        "the wheel went back into the scrollback"
    );
    // any key returns to the live screen, then sends; it is also the
    // barrier behind which a wheel that had sent something would show
    rig.key(Key::char('x'), Modifiers::NONE, code::X);
    assert!(at_bottom(&mut rig));
    assert_eq!(received_n(&mut rig, &source, sent + 1).len(), sent + 1);
}

#[test]
fn scrollback_motions_are_local_and_ordered_with_live_terminal_input() {
    use ev_host::{Event, KeyEvent, KeyState, TextEvent, Time};
    use ev_live::terminal::WireInput;

    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("burst 160\n");
    rig.settle("the first burst finished", |desk| {
        desk.terms().shown_tab().is_some_and(|tab| {
            tab.snapshot()
                .lines()
                .any(|line| line.text.starts_with("line    159:"))
        })
    });
    rig.type_text("echo\nburst 120\n");
    rig.settle("the second burst finished", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().history_len() > 205)
    });
    let top = |rig: &mut Rig| rig.desk().terms().shown_tab().unwrap().view().stats().top;
    let live_top = top(&mut rig);
    let block = rig
        .desk()
        .terms()
        .shown_tab()
        .unwrap()
        .snapshot()
        .lines()
        .position(|line| line.text.contains("burst 120"))
        .expect("the prompt after the empty line");
    let before = received_n(&mut rig, &source, 2).len();
    let press =
        |key, modifiers| Event::Key(KeyEvent::new(KeyState::Down, key).with_modifiers(modifiers));
    let text = |text: &str| Event::Text(TextEvent::Commit(text.to_owned()), Time::default());
    let toggle = || press(Key::char('y'), Modifiers::META | Modifiers::SHIFT);
    let ctrl_e = || press(Key::char('e'), Modifiers::CTRL);

    rig.script.host_mut().clipboard = Some("paste".to_owned());
    for event in [
        ctrl_e(),
        press(Key::char('v'), Modifiers::META),
        press(Key::char('v'), Modifiers::META),
        toggle(),
        press(Key::char('y'), Modifiers::CTRL),
    ] {
        rig.send(event);
    }
    rig.pump();
    assert_eq!(top(&mut rig), live_top - 1);
    assert!(rig.rect_of("Scrollback · Esc to return live").is_some());
    rig.key(Key::char('e'), Modifiers::CTRL, code::E);
    assert_eq!(top(&mut rig), live_top);

    for event in [text("g"), text("g"), text("}")] {
        rig.send(event);
    }
    rig.pump();
    assert_eq!(top(&mut rig), block);
    rig.key(
        Key::Char {
            base: '[',
            typed: '{',
        },
        Modifiers::ALT,
        0,
    );
    assert_eq!(top(&mut rig), 0);

    for event in [
        press(Key::char('v'), Modifiers::META),
        text("x"),
        press(Key::Escape, Modifiers::NONE),
        Event::Key(KeyEvent::new(KeyState::Down, Key::Escape).with_repeat()),
        Event::Key(KeyEvent::new(KeyState::Up, Key::Escape)),
        press(Key::Escape, Modifiers::NONE),
        ctrl_e(),
        text("}"),
    ] {
        rig.send(event);
    }
    rig.pump();
    assert_eq!(top(&mut rig), live_top);
    assert!(rig.rect_of("Browse Scrollback ⌘⇧Y").is_some());
    assert_eq!(
        &received_n(&mut rig, &source, before + 5)[before..],
        [
            key("e", 4),
            WireInput::Paste("paste".into()),
            key("escape", 0),
            key("e", 4),
            WireInput::Text("}".into())
        ]
    );
}

#[test]
fn the_scrollback_button_works_when_its_shortcut_is_taken() {
    use ev_host::{Event, KeyEvent, KeyState, Pointer, PointerKind, TextEvent, Time};

    let keymap =
        ev_desk::shortcuts::Keymap::decode(Some(br#"{"app.sidebar":"cmd-shift-y"}"#)).unwrap();
    let (mut rig, source) = rig_with_keys(ev_desk::keys::Keys::new(keymap));
    open_terminal(&mut rig);
    live(&mut rig);
    assert!(rig.rect_of("Browse Scrollback ⌘⇧Y").is_none());
    let sidebar = rig.desk().sidebar_open();
    rig.key(Key::char('y'), Modifiers::META | Modifiers::SHIFT, code::Y);
    assert_ne!(rig.desk().sidebar_open(), sidebar);
    let click = |rig: &mut Rig, label| {
        let button = rig.center_of(label).expect("browse button");
        for kind in [PointerKind::Down, PointerKind::Up] {
            rig.send(Event::Pointer(Pointer::new(kind, (button.x, button.y))));
        }
    };
    rig.send(Event::Text(
        TextEvent::Commit("before".into()),
        Time::default(),
    ));
    click(&mut rig, "Browse Scrollback");
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('w')).with_modifiers(Modifiers::CTRL),
    ));
    rig.pump();
    assert!(rig.rect_of("Scrollback · Esc to return live").is_some());
    click(&mut rig, "Scrollback · Esc to return live");
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('e')).with_modifiers(Modifiers::CTRL),
    ));
    rig.pump();
    assert!(rig.rect_of("Browse Scrollback").is_some());
    assert_eq!(
        received_n(&mut rig, &source, 2),
        [
            ev_live::terminal::WireInput::Text("before".into()),
            key("e", 4)
        ]
    );
}

#[test]
fn the_wheel_in_a_full_screen_program_sends_nothing_as_in_the_old_viewer() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("top\n");
    rig.settle("the program runs", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text.starts_with("top - ")))
    });
    let sent = received(&source).len();
    wheel(&mut rig, 5.0);
    wheel(&mut rig, -5.0);
    rig.key(Key::char('x'), Modifiers::NONE, code::X);
    assert_eq!(
        received_n(&mut rig, &source, sent + 1).len(),
        sent + 1,
        "the old viewer's wheel only scrolls its own scrollback; it reports nothing to the program"
    );
}

#[test]
fn keys_go_only_to_the_terminal_on_screen() {
    let (mut rig, _source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let first = rig.desk().terms().shown.expect("shown");
    new_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("echo only here");
    rig.enter(false);
    rig.settle("the echo", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text == "only here"))
    });
    // not the message box of the session under the terminal
    assert_eq!(
        rig.desk().feed().expect("feed").composer.field.text(),
        "",
        "nothing reached the composer"
    );
    // not the terminal that is hidden
    rig.desk().show_terminal(first);
    rig.pump();
    let hidden = screen(&mut rig);
    assert!(!hidden.contains("only here"), "{hidden}");
}

fn closed_session_rig() -> (Rig, common::Bus, Arc<SyntheticTerminals>) {
    let source = SyntheticTerminals::new();
    let (mut rig, bus) =
        Rig::with_bus_and_terminals(&common::journal(&[("hi", "hello")]), source.clone());
    rig.pump();
    (rig, bus, source)
}

const CLOSE: &str = r#"{"seq":99,"time":"2026-10-18T11:00:00Z","type":"close"}"#;

#[test]
fn a_closed_session_takes_no_new_terminal() {
    let (mut rig, bus, source) = closed_session_rig();
    bus.append(CLOSE);
    rig.settle("the session is closed", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().closed)
    });
    open_terminal(&mut rig);
    assert_eq!(
        rig.desk().notice(),
        Some("A closed session takes no new terminal")
    );
    assert_eq!((rig.desk().terms().len(), source.stats().starts), (0, 0));
}

#[test]
fn archiving_the_session_removes_its_terminals_and_closes_nothing_itself() {
    let (mut rig, bus, source) = closed_session_rig();
    open_terminal(&mut rig);
    live(&mut rig);
    new_terminal(&mut rig);
    live(&mut rig);
    assert_eq!(rig.desk().terms().len(), 2);
    // the server closes the terminals with the session
    bus.append(CLOSE);
    // the covered feed is not watched: the window looks at the next frame
    // (in a real window the directory's change is that wake)
    let started = std::time::Instant::now();
    while !rig.desk().terms().is_empty() {
        assert!(started.elapsed().as_secs() < 20, "the tabs never went");
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.nudge();
    }
    assert!(rig.desk().terms().shown.is_none());
    assert_eq!(source.stats().closes, 0, "the server already closed them");
}

#[test]
fn a_hidden_shell_that_exits_is_dealt_with_on_the_first_frame_after_any_wake() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let a = rig.desk().terms().shown.expect("shown");
    new_terminal(&mut rig);
    live(&mut rig);
    let b = rig.desk().terms().shown.expect("shown");
    new_terminal(&mut rig);
    live(&mut rig);
    // a and b are hidden now; the third is on screen
    let id = |rig: &mut Rig, serial: u64| rig.desk().terms().get(serial).expect("tab").id().clone();
    let (a_id, b_id) = (id(&mut rig, a), id(&mut rig, b));
    let published = |rig: &mut Rig, serial: u64| {
        rig.desk()
            .terms()
            .get(serial)
            .map(ev_desk::term_tabs::TermTab::published)
    };
    let (before_a, before_b) = (published(&mut rig, a), published(&mut rig, b));
    source.exit(&a_id, Some(0));
    source.exit(&b_id, None);
    // the data plane publishes both ends with no wake for the window
    let started = std::time::Instant::now();
    while published(&mut rig, a) == before_a || published(&mut rig, b) == before_b {
        assert!(started.elapsed().as_secs() < 20, "the ends were published");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // one frame for any other reason: the strip is right at once
    rig.nudge();
    assert!(
        rig.desk().terms().get(a).is_none(),
        "the shell that returned a status left the strip"
    );
    let signalled = rig.desk().terms().get(b).expect("the killed shell stays");
    assert_eq!(
        signalled.snapshot().status,
        ev_live::terminal::Status::Exited,
        "its status was not lost"
    );
    // and showing it says so
    rig.desk().show_terminal(b);
    rig.nudge();
    assert!(rig.center_of("exited on a signal").is_some());
    rig.settle("the release", |desk| desk.terms().closing() == 0);
    assert_eq!(source.stats().closes, 1);
}

#[test]
fn a_refused_input_does_not_hide_the_states_that_follow() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    // a paste over 64 KiB is refused, and the line says so
    rig.script.host_mut().clipboard = Some("x".repeat(70 * 1024));
    rig.cmd('v', code::V);
    rig.nudge();
    assert!(
        rig.center_of("input is too large; it was not sent")
            .is_some()
    );
    // the shell dies on a signal (nothing is typed: no accepted input
    // would clear the refusal): that is what the line says now
    source.exit(&id, None);
    rig.settle("the signal", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().status == Status::Exited)
    });
    rig.nudge();
    assert!(rig.center_of("exited on a signal").is_some());
    assert!(
        rig.center_of("input is too large; it was not sent")
            .is_none()
    );
}

#[test]
fn split_panes_move_and_merge_the_live_terminal_without_starting_a_shell() {
    use ev_desk::keys::{Action, PaneAction};
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let serial = rig.desk().terms().shown.unwrap();
    rig.type_text("echo pane identity");
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    rig.ready();
    assert_eq!(rig.desk().panes().panes().len(), 2);
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    live(&mut rig);
    rig.enter(false);
    rig.settle("the same shell received the pending command", |desk| {
        desk.terms().shown_tab().is_some_and(|tab| {
            tab.snapshot()
                .lines()
                .any(|line| line.text.starts_with("pane identity"))
        })
    });
    assert_eq!(rig.desk().terms().shown, Some(serial));
    assert_eq!(source.stats().starts, 1);
    assert_eq!(rig.desk().panes().panes().len(), 1);
}

#[test]
fn pane_repairs_secondary_grid_click_keeps_the_composer_command_owner() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_host::{Button, Event, Pointer, PointerKind};
    let (mut rig, _source) = rig();
    let first = rig.desk().active_key().cloned().unwrap();
    let second = (0..3)
        .map(|at| common::key_of(&rig, at))
        .find(|key| *key != first)
        .unwrap();
    rig.desk().open_session(&second);
    open_terminal(&mut rig);
    live(&mut rig);
    let serial = rig.desk().terms().shown.unwrap();
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    rig.desk().open_session(&first);
    rig.nudge();
    rig.type_text("still first");
    let grid = rig
        .desk()
        .terms()
        .iter()
        .find(|tab| tab.serial == serial)
        .unwrap()
        .view()
        .rect()
        .unwrap();
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (grid.x + 20.0, grid.y + 20.0)).with_button(Button::Right),
        ));
        rig.pump();
    }
    assert_eq!(rig.desk().active_key(), Some(&first));
    rig.type_text(" typing");
    rig.cmd('f', code::F);
    let desk = rig.desk();
    assert!(desk.feed().unwrap().searching());
    assert_eq!(
        desk.feed().unwrap().composer.field.text(),
        "still first typing"
    );
    assert!(
        !desk
            .tabs()
            .get(desk.tabs().find(&second).unwrap())
            .unwrap()
            .data
            .searching()
    );
}
