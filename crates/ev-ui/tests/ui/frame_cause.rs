//! A frame says why it was drawn (`FrameStats::cause`): the first thing
//! that asked for it, and for a call of the application the line that
//! asked, so a window that keeps drawing names who keeps asking.

use crate::common;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use common::events::pointer_move;
use common::{Rig, TestDriver, driver};
use ev_host::{Command, Event, Handler, Host, Script, WindowId, WindowOptions};
use ev_ui::{FRAME_TIMER, Id, Role, Sizing, Style, Ui};

/// A window whose build asks for one more frame while `again` is set,
/// and for a frame 50 ms on while `later` is set; `asked` is the line of
/// the call that asked.
fn asking(again: &Rc<Cell<bool>>, later: &Rc<Cell<bool>>, asked: &Rc<Cell<u32>>) -> Rig {
    let (again, later, asked) = (Rc::clone(again), Rc::clone(later), Rc::clone(asked));
    Rig::new(400.0, 300.0, 1.0, move |ui: &mut Ui| {
        let style = Style::row().size(Sizing::Fixed(100.0), Sizing::Fixed(40.0));
        ui.clickable(Id::new("b"), Role::Button, "b", &style, |_, _| {});
        if again.take() {
            asked.set(line!() + 1);
            ui.request_frame();
        }
        if later.take() {
            let at = ui.frame_time().now + Duration::from_millis(50);
            asked.set(line!() + 1);
            ui.request_frame_at(at);
        }
    })
}

fn named(rig: &Rig) -> String {
    rig.stats().cause.to_string()
}

#[test]
fn a_frame_names_the_build_line_that_asked_for_it() {
    let (again, later, asked) = (Rc::default(), Rc::default(), Rc::default());
    let mut rig = asking(&again, &later, &asked);
    again.set(true);
    rig.send(Event::Visibility(true));
    assert_eq!(rig.settle(), 2);
    assert_eq!(named(&rig), format!("build frame_cause.rs:{}", asked.get()));
}

#[test]
fn a_timer_frame_names_the_line_that_asked_for_the_time() {
    let (again, later, asked) = (Rc::default(), Rc::default(), Rc::default());
    let mut rig = asking(&again, &later, &asked);
    later.set(true);
    rig.send(Event::Visibility(true));
    rig.settle();
    rig.script.advance(Duration::from_millis(60));
    assert_eq!(rig.settle(), 1);
    assert_eq!(named(&rig), format!("timer frame_cause.rs:{}", asked.get()));
}

#[test]
fn two_drivers_keep_independent_frame_deadlines_on_one_host() {
    const SECONDARY_TIMER: u64 = 82;

    struct Pair(Vec<TestDriver>);

    impl Handler for Pair {
        fn start(&mut self, host: &mut dyn Host) {
            for driver in &mut self.0 {
                driver.adopt_window(host.open_window(WindowOptions {
                    size: (200.0, 100.0),
                    focus_on_open: false,
                    ..WindowOptions::default()
                }));
            }
        }

        fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
            if let Some(driver) = self.0.iter_mut().find(|d| d.window_id() == Some(window)) {
                driver.event(host, window, event);
            }
        }

        fn wake(&mut self, _host: &mut dyn Host) {}

        fn command(&mut self, host: &mut dyn Host, command: Command) {
            match command {
                Command::Timer(FRAME_TIMER) => self.0[0].command(host, command),
                Command::Timer(SECONDARY_TIMER) => self.0[1].command(host, command),
                _ => {}
            }
        }
    }

    fn asks_once(delay_ms: u64) -> TestDriver {
        let mut pending = true;
        driver(
            Box::new(move |ui| {
                if std::mem::take(&mut pending) {
                    ui.request_frame_at(ui.now() + Duration::from_millis(delay_ms));
                }
            }),
            200.0,
            100.0,
        )
    }

    // arm the later timer last, which would replace the earlier one if
    // the drivers used the same token.
    let mut script = Script::new(Pair(vec![
        asks_once(50),
        asks_once(100).with_frame_timer(SECONDARY_TIMER),
    ]));
    let first = script.handler().0[0].window_id().unwrap();
    let second = script.handler().0[1].window_id().unwrap();
    assert_ne!(first, second);
    assert!(script.frame_now(first));
    assert!(script.frame_now(second));
    assert!(!script.frame_now(first));
    assert!(!script.frame_now(second));

    script.advance(Duration::from_millis(50));
    assert!(script.frame_now(first));
    assert!(!script.frame_now(second));
    script.advance(Duration::from_millis(50));
    assert!(!script.frame_now(first));
    assert!(script.frame_now(second));
    assert_eq!(script.next_timer_delay(), None);
    for driver in &script.handler().0 {
        assert_eq!(driver.app().starts, [0]);
        assert_eq!(driver.app().commands, []);
        assert_eq!(driver.stats().cause.kind, "timer");
    }
}

#[test]
fn a_paint_input_and_wake_frame_say_so() {
    let (again, later, asked) = (Rc::default(), Rc::default(), Rc::default());
    let mut rig = asking(&again, &later, &asked);
    let paint = Rc::new(Cell::new(false));
    let painted = Rc::clone(&paint);
    let line = Rc::new(Cell::new(0));
    let at = Rc::clone(&line);
    rig.app().paint = Some(Box::new(move |cx| {
        if painted.take() {
            at.set(line!() + 1);
            cx.request_frame();
        }
    }));
    paint.set(true);
    rig.send(Event::Visibility(true));
    assert_eq!(rig.settle(), 2);
    assert_eq!(named(&rig), format!("paint frame_cause.rs:{}", line.get()));

    rig.send(pointer_move(50.0, 20.0));
    assert_eq!(rig.settle(), 1);
    assert_eq!(named(&rig), "input");

    rig.app().wake_result = true;
    rig.script.host().waker().wake();
    assert!(rig.script.wake_pending());
    assert_eq!(rig.settle(), 1);
    assert_eq!(named(&rig), "wake");
}
