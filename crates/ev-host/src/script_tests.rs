use std::thread;

use super::*;
use crate::event::{Pointer, PointerKind};
use crate::keys::Modifiers;
use crate::types::Rect;

type Hook = fn(&mut Rec, &mut dyn Host, WindowId, &Event);

/// Records what it saw; `hook` lets one test script the handler's reaction.
#[derive(Default)]
struct Rec {
    log: Vec<String>,
    hook: Option<Hook>,
    windows: Vec<WindowId>,
}

impl Handler for Rec {
    fn start(&mut self, host: &mut dyn Host) {
        self.log.push("start".into());
        let id = host.open_window(WindowOptions {
            title: "one".into(),
            ..Default::default()
        });
        self.windows.push(id);
        // events caused by open_window must not arrive inside start.
        self.log.push("start-end".into());
    }

    fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
        self.log
            .push(format!("event {} {}", window.0, label(&event)));
        if let Some(hook) = self.hook {
            hook(self, host, window, &event);
        }
        self.log.push("event-end".into());
    }

    fn wake(&mut self, _: &mut dyn Host) {
        self.log.push("wake".into());
    }

    fn command(&mut self, host: &mut dyn Host, command: Command) {
        self.log
            .push(format!("command {command:?} at {}", host.now().as_nanos()));
        if command == Command::Timer(1) {
            // a timer that schedules another one, in the past.
            host.set_timer(Time::from_nanos(0), 9);
        }
    }
}

fn label(event: &Event) -> &'static str {
    match event {
        Event::Frame(_) => "frame",
        Event::Resized { .. } => "resized",
        Event::Pointer(_) => "pointer",
        Event::Focus(_) => "focus",
        _ => "other",
    }
}

fn first(script: &Script<Rec>) -> WindowId {
    script.windows()[0]
}

fn at(nanos: u64) -> Time {
    Time::from_nanos(nanos)
}

#[test]
fn start_opens_a_window_and_its_resize_follows_the_callback() {
    let script = Script::new(Rec::default());
    let log = &script.handler().log;
    assert_eq!(log[..2], ["start", "start-end"]);
    assert_eq!(log[2], "event 1 resized");
    let window = script.window(first(&script)).expect("window exists");
    assert_eq!(window.title(), "one");
    assert_eq!(window.size(), (800.0, 600.0));
    assert!(window.is_focused() && window.is_visible());
}

#[test]
fn frame_arrives_only_on_request_and_advances_the_clock() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    assert!(!script.frame(id));
    assert_eq!(script.frames_delivered(id), 0);
    assert_eq!(script.host().now(), at(0));

    script.host_mut().window(id).expect("open").request_frame();
    script.host_mut().window(id).expect("open").request_frame();
    assert!(script.frame(id));
    assert_eq!(script.host().now(), at(8_333_333));
    // idempotent requests give one frame.
    assert!(!script.frame(id));
    assert_eq!(script.frames_delivered(id), 1);
    assert_eq!(script.host().now(), at(8_333_333));
}

#[test]
fn frame_times_follow_the_virtual_clock() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.set_refresh_interval(Duration::from_millis(10));
    script.handler_mut().hook = Some(|_, host, window, event| {
        if let Event::Frame(f) = event {
            assert_eq!(f.interval, 10_000_000);
            // the script has no pipeline depth to model.
            assert_eq!(f.deadline, f.target);
            assert_eq!(f.target - f.now, Duration::from_millis(10));
            assert_eq!(f.now, host.now());
            host.window(window).expect("open").request_frame();
        }
    });
    script.host_mut().window(id).expect("open").request_frame();
    for _ in 0..3 {
        assert!(script.frame(id));
    }
    assert_eq!(script.host().now(), at(30_000_000));
}

#[test]
fn timers_fire_in_order_at_their_own_time() {
    let mut script = Script::new(Rec::default());
    let host = script.host_mut();
    host.set_timer(at(300), 3);
    host.set_timer(at(100), 2);
    host.set_timer(at(100), 1);
    host.set_timer(at(900), 4);
    assert_eq!(
        host.timers(),
        [(at(100), 2), (at(100), 1), (at(300), 3), (at(900), 4)]
    );

    script.advance(Duration::from_nanos(500));
    let fired: Vec<&String> = script
        .handler()
        .log
        .iter()
        .filter(|l| l.starts_with("command"))
        .collect();
    assert_eq!(
        fired,
        [
            "command Timer(2) at 100",
            "command Timer(1) at 100",
            // the timer set in the past by token 1 fires right after it,
            // at the clock's current time.
            "command Timer(9) at 100",
            "command Timer(3) at 300",
        ]
    );
    assert_eq!(script.host().now(), at(500));
    assert_eq!(script.host().timers(), [(at(900), 4)]);
}

#[test]
fn set_timer_moves_and_cancel_removes() {
    let mut script = Script::new(Rec::default());
    let host = script.host_mut();
    host.set_timer(at(100), 5);
    host.set_timer(at(400), 5);
    host.set_timer(at(200), 6);
    host.cancel_timer(6);
    host.cancel_timer(77);
    assert_eq!(host.timers(), [(at(400), 5)]);
    script.advance(Duration::from_nanos(300));
    assert_eq!(script.host().timers().len(), 1);
    script.advance(Duration::from_nanos(100));
    assert_eq!(script.host().timers().len(), 0);
    assert!(
        script
            .handler()
            .log
            .iter()
            .any(|l| l == "command Timer(5) at 400")
    );
}

#[test]
fn a_frame_fires_the_timers_due_before_it() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.host_mut().set_timer(at(1_000), 7);
    script.host_mut().window(id).expect("open").request_frame();
    assert!(script.frame(id));
    let log = &script.handler().log;
    let timer = log
        .iter()
        .position(|l| l == "command Timer(7) at 1000")
        .expect("timer fired");
    let frame = log
        .iter()
        .position(|l| l == "event 1 frame")
        .expect("frame delivered");
    assert!(timer < frame);
}

#[test]
fn wakes_coalesce() {
    let mut script = Script::new(Rec::default());
    assert!(!script.wake_pending());
    let waker = script.host().waker();
    waker.wake();
    waker.wake();
    waker.clone().wake();
    assert!(script.wake_pending());
    assert!(!script.wake_pending());
    waker.wake();
    assert!(script.wake_pending());
    let delivered = script.handler().log.iter().filter(|l| *l == "wake").count();
    assert_eq!(delivered, 2);
}

#[test]
fn wakes_coalesce_across_threads() {
    let mut script = Script::new(Rec::default());
    let waker = script.host().waker();
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let waker = waker.clone();
            thread::spawn(move || {
                for _ in 0..10_000 {
                    waker.wake();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().expect("thread finished");
    }
    assert!(script.wake_pending());
    assert!(!script.wake_pending());
    assert_eq!(
        script.handler().log.iter().filter(|l| *l == "wake").count(),
        1
    );
}

#[test]
fn opening_a_window_during_an_event_defers_its_events() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.handler_mut().hook = Some(|rec, host, _, event| {
        if let Event::Focus(true) = event {
            let id = host.open_window(WindowOptions {
                size: (300.0, 200.0),
                ..Default::default()
            });
            rec.windows.push(id);
            rec.log.push("opened".into());
        }
    });
    script.send(id, Event::Focus(true));
    let log = &script.handler().log;
    let opened = log.iter().position(|l| l == "opened").expect("opened");
    // the callback finishes, then the new window's resize arrives.
    assert_eq!(log[opened + 1], "event-end");
    assert_eq!(log[opened + 2], "event 2 resized");
    assert_eq!(script.windows().len(), 2);
    assert_eq!(
        script.window(WindowId(2)).expect("second").size(),
        (300.0, 200.0)
    );
}

#[test]
fn closing_a_window_drops_its_pending_events() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.handler_mut().hook = Some(|_, host, _, event| {
        if let Event::Focus(false) = event {
            let id = host.open_window(WindowOptions::default());
            host.close_window(id);
        }
    });
    script.send(id, Event::Focus(false));
    assert_eq!(script.windows(), [id]);
    assert!(!script.handler().log.iter().any(|l| l == "event 2 resized"));
    script.send(WindowId(2), Event::Focus(true));
    assert!(!script.handler().log.iter().any(|l| l == "event 2 focus"));
}

#[test]
fn send_updates_the_fake_window() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.send(
        id,
        Event::Resized {
            size: (10.0, 20.0),
            scale: 1.0,
        },
    );
    script.send(id, Event::Focus(false));
    script.send(id, Event::Visibility(false));
    let w = script.window(id).expect("open");
    assert_eq!((w.size(), w.scale()), ((10.0, 20.0), 1.0));
    assert!(!w.is_focused() && !w.is_visible());
    script.set_appearance(Appearance::Dark);
    assert_eq!(script.host().appearance(), Appearance::Dark);
    assert!(script.handler().log.iter().any(|l| l == "event 1 other"));
}

#[test]
fn clipboard_roundtrips() {
    let mut script = Script::new(Rec::default());
    assert_eq!(script.host_mut().clipboard_text(), None);
    script.host_mut().set_clipboard_text("héllo");
    assert_eq!(script.host_mut().clipboard_text().as_deref(), Some("héllo"));
    assert_eq!(script.host().clipboard.as_deref(), Some("héllo"));
}

#[test]
fn window_state_is_observable() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    let input = TextInput {
        rect: Rect {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        },
        text: "abc".into(),
        selection: (1, 2),
    };
    {
        let w = script.host_mut().window(id).expect("open");
        w.set_title("renamed");
        w.set_cursor(Cursor::IBeam);
        w.set_text_input(Some(input.clone()));
        w.start_drag();
        w.toggle_fullscreen();
    }
    let w = script.window(id).expect("open");
    assert_eq!((w.title(), w.cursor()), ("renamed", Cursor::IBeam));
    assert_eq!(w.text_input(), Some(&input));
    assert!(w.is_fullscreen());
    assert_eq!(w.drags_started(), 1);
    script
        .host_mut()
        .window(id)
        .expect("open")
        .set_text_input(None);
    assert_eq!(script.window(id).expect("open").text_input(), None);

    script.host_mut().window(id).expect("open").minimize();
    assert!(!script.window(id).expect("open").is_visible());
    assert!(script.window(id).expect("open").is_minimized());
}

#[test]
fn the_window_downcasts_through_as_any() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    let w = script.host_mut().window(id).expect("open");
    assert!(w.as_any().downcast_mut::<ScriptWindow>().is_some());
}

#[test]
fn urls_menus_and_quit_are_recorded() {
    let mut script = Script::new(Rec::default());
    let host = script.host_mut();
    host.open_url("https://example.com");
    host.set_menus(&[Menu {
        title: "File".into(),
        items: vec![],
    }]);
    assert!(!host.quit_called);
    host.quit();
    assert_eq!(script.host().opened_urls, ["https://example.com"]);
    assert_eq!(script.host().menus.len(), 1);
    assert!(script.host().quit_called);
}

#[test]
fn commands_and_pointer_events_reach_the_handler() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.command(Command::Menu(3));
    script.send(
        id,
        Event::Pointer(Pointer {
            kind: PointerKind::Down,
            position: (1.0, 2.0),
            button: None,
            clicks: 1,
            modifiers: Modifiers::NONE,
        }),
    );
    let log = &script.handler().log;
    assert!(log.iter().any(|l| l == "command Menu(3) at 0"));
    assert!(log.iter().any(|l| l == "event 1 pointer"));
}

#[test]
fn events_for_closed_windows_are_ignored() {
    let mut script = Script::new(Rec::default());
    let id = first(&script);
    script.host_mut().close_window(id);
    let before = script.handler().log.len();
    script.send(id, Event::Focus(true));
    assert!(!script.frame(id));
    assert_eq!(script.handler().log.len(), before);
    assert_eq!(script.frames_delivered(id), 0);
}
