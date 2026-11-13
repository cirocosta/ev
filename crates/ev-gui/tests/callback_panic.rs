//! A panic in a listener of a real window, under the AppKit callback
//! that the mouse press comes in through: the process must end in the
//! function set with `on_callback_panic`, not abort. And a quit asked for
//! before a panic must leave the process to that function.
//!
//! AppKit needs the process's main thread and libtest runs tests on
//! others, so this test has no harness. It opens a window, which takes a
//! macOS GUI session, so it runs only when asked:
//!
//! ```sh
//! cargo test -p ev-gui --features runtime_shaders --test callback_panic -- --ignored
//! ```

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use cocoa::appkit::{NSApp, NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use cocoa::base::{NO, id, nil};
    use cocoa::foundation::{NSInteger, NSPoint};
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    use ev_gui::{
        Application, Context, IntoElement, MouseButton, Render, Window, WindowOptions, div,
        prelude::*,
    };
    use objc::{msg_send, sel, sel_impl};

    /// Names the case for the child process, which runs the application.
    const CHILD: &str = "EV_GUI_TEST_WINDOW_PANIC";
    /// What `end` exits with.
    const STATUS: i32 = 70;
    const ENDED: &str = "end ran";
    const MESSAGE: &str = "boom at line ";

    /// How many times the application's task ran.
    static TICKS: AtomicUsize = AtomicUsize::new(0);

    struct Fails;

    impl Render for Fails {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // the message carries the line, so the parent can check the location.
            #[rustfmt::skip]
            let fail = |_: &_, _: &mut _, _: &mut _| panic!("{MESSAGE}{}", line!());
            div().size_full().on_mouse_down(MouseButton::Left, fail)
        }
    }

    /// What an application sets. Where it would show its alert, this runs
    /// the event loop for a while, and reports whether the application's
    /// task ran under it.
    fn end() -> ! {
        eprintln!("{ENDED}");
        let before = TICKS.load(Ordering::Relaxed);
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(300),
            false,
        );
        let ran = TICKS.load(Ordering::Relaxed) - before;
        eprintln!("ticks before the panic: {before}; under the event loop of end: {ran}");
        std::process::exit(STATUS)
    }

    /// Queues a left mouse press on the window, as the window server does:
    /// the event loop takes it from the queue and sends it to the view.
    fn press() {
        unsafe {
            let app = NSApp();
            let windows: id = msg_send![app, windows];
            let window: id = msg_send![windows, firstObject];
            let number: NSInteger = msg_send![window, windowNumber];
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure_(
                nil,
                NSEventType::NSLeftMouseDown,
                NSPoint::new(50., 50.),
                NSEventModifierFlags::empty(),
                0.,
                number,
                nil,
                0,
                1,
                1.,
            );
            app.postEvent_atStart_(event, NO);
        }
    }

    /// A child that panics in the listener of a window, under a press.
    fn press_child() -> ! {
        ev_gui::on_callback_panic(end);
        Application::new().run(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Fails))
                .unwrap();
            // a task of the application that would run on under `end`.
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    TICKS.fetch_add(1, Ordering::Relaxed);
                }
            })
            .detach();
            cx.spawn(async move |cx| {
                let timer = |seconds| cx.background_executor().timer(Duration::from_secs(seconds));
                // the window is up and has drawn its listener by then.
                timer(1).await;
                press();
                timer(10).await;
                eprintln!("the press did not reach the listener");
                std::process::exit(1);
            })
            .detach();
        });
        unreachable!("the application returned")
    }

    /// A child that asks to quit and then panics. The quit is queued, and
    /// comes up under the event loop of `end`, where it would end the
    /// process with AppKit's status before `end` does with its own.
    fn quit_child() -> ! {
        ev_gui::on_callback_panic(end);
        Application::new().run(|cx| {
            cx.quit();
            panic!("{MESSAGE}{}", line!());
        });
        unreachable!("the application returned")
    }

    /// Runs the child `case`, checks that its panic went to `end` and that
    /// the process ended there, and returns its stderr.
    fn ended(case: &str) -> String {
        let output = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, case)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(STATUS), "{case}: {stderr}");

        // the hook named the line of the panic, then `end` ran, once.
        let (_, line) = stderr.split_once(MESSAGE).expect(&stderr);
        let line = line.lines().next().unwrap();
        let location = format!("panicked at {}:{line}:", file!());
        assert!(stderr.contains(&location), "{case}: {stderr}");
        assert_eq!(stderr.matches(ENDED).count(), 1, "{case}: {stderr}");
        assert!(
            stderr.find(MESSAGE) < stderr.find(ENDED),
            "{case}: {stderr}"
        );
        stderr
    }

    pub fn main() {
        match std::env::var(CHILD).as_deref() {
            Ok("press") => press_child(),
            Ok("quit") => quit_child(),
            Ok("quit alone") => Application::new().run(|cx| cx.quit()),
            _ => {}
        }
        if !std::env::args().any(|arg| arg == "--ignored") {
            println!("callback_panic: ignored, it opens a window; run it with `-- --ignored`");
            return;
        }
        ended("quit");
        // with no panic the quit ends the process, as AppKit ends it.
        let quit = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "quit alone")
            .status()
            .unwrap();
        assert_eq!(quit.code(), Some(0));

        // the task ran until the panic and not once after it.
        let stderr = ended("press");
        let (_, ticks) = stderr
            .split_once("ticks before the panic: ")
            .expect(&stderr);
        let (before, ran) = ticks
            .lines()
            .next()
            .unwrap()
            .split_once("; under the event loop of end: ")
            .unwrap();
        assert!(before.parse::<usize>().unwrap() > 0, "{stderr}");
        assert_eq!(ran, "0", "{stderr}");
        println!("callback_panic: ok");
    }
}
