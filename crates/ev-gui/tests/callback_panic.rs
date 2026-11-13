//! A panic in a listener of a real window, under the AppKit callback
//! that the mouse press comes in through: the process must end in the
//! function set with `on_callback_panic`, not abort. So must a panic in
//! an observer of presents, under the block that Metal calls. And a quit
//! asked for before a panic must leave the process to that function.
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
    use std::time::{Duration, Instant};

    use cocoa::appkit::{NSApp, NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use cocoa::base::{NO, id, nil};
    use cocoa::foundation::{NSInteger, NSPoint};
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    use ev_gui::{
        Application, Context, IntoElement, MouseButton, Presented, Render, Window, WindowOptions,
        div, prelude::*,
    };
    use objc::{msg_send, sel, sel_impl};

    /// Names the case for the child process, which runs the application.
    const CHILD: &str = "EV_GUI_TEST_WINDOW_PANIC";
    /// What `end` exits with.
    const STATUS: i32 = 70;
    /// What a child that aborts exits with.
    const ABORTED: i32 = 71;
    const ENDED: &str = "end ran";
    const MESSAGE: &str = "boom at line ";

    /// How many times the application's task ran.
    static TICKS: AtomicUsize = AtomicUsize::new(0);
    /// How many presents the application's observer was told of.
    static PRESENTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" {
        fn signal(signal: i32, handler: extern "C" fn(i32)) -> usize;
        fn _exit(status: i32) -> !;
    }

    extern "C" fn aborted(_: i32) {
        unsafe { _exit(ABORTED) }
    }

    /// Draws a frame at every refresh, and panics at a press.
    struct Fails;

    impl Render for Fails {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            window.request_animation_frame();
            // the message carries the line, so the parent can check the location.
            #[rustfmt::skip]
            let fail = |_: &_, _: &mut _, _: &mut _| panic!("{MESSAGE}{}", line!());
            div().size_full().on_mouse_down(MouseButton::Left, fail)
        }
    }

    /// What an application sets. Where it would show its alert, this runs
    /// the event loop for a while, and reports whether the application's
    /// task and its observer ran meanwhile.
    fn end() -> ! {
        eprintln!("{ENDED}");
        let before = TICKS.load(Ordering::Relaxed);
        let presents = PRESENTS.load(Ordering::Relaxed);
        let until = Instant::now() + Duration::from_millis(300);
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(300),
            false,
        );
        // a present's block may run on a thread with no event loop.
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
        let ran = TICKS.load(Ordering::Relaxed) - before;
        eprintln!("ticks before the panic: {before}; under the event loop of end: {ran}");
        let came = PRESENTS.load(Ordering::Relaxed) - presents;
        eprintln!("presents before the panic: {presents}; while the process ended: {came}");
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

    /// A child that panics in the listener of a window, under a press,
    /// while the last frames it drew are on their way to the display.
    fn press_child() -> ! {
        ev_gui::on_callback_panic(end);
        ev_gui::observe_presents(|_| {
            PRESENTS.fetch_add(1, Ordering::Relaxed);
        });
        Application::new().run(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Fails))
                .unwrap();
            // a window behind others draws one frame and no more.
            cx.activate(true);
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

    /// Panics at the third present.
    fn observer(_: Presented) {
        if PRESENTS.fetch_add(1, Ordering::Relaxed) == 2 {
            panic!("{MESSAGE}{}", line!());
        }
    }

    /// A child whose observer of presents panics, under the block that
    /// Metal calls when a frame of its window reaches the display.
    fn observer_child() -> ! {
        ev_gui::on_callback_panic(end);
        ev_gui::observe_presents(observer);
        Application::new().run(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Fails))
                .unwrap();
            // a window behind others draws one frame and no more.
            cx.activate(true);
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                let presents = PRESENTS.load(Ordering::Relaxed);
                eprintln!("the observer did not panic; presents: {presents}");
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
        if std::env::var_os(CHILD).is_some() {
            // an abort would leave a crash report behind.
            const SIGABRT: i32 = 6;
            unsafe { signal(SIGABRT, aborted) };
        }
        match std::env::var(CHILD).as_deref() {
            Ok("press") => press_child(),
            Ok("observer") => observer_child(),
            Ok("quit") => quit_child(),
            Ok("quit alone") => Application::new().run(|cx| cx.quit()),
            _ => {}
        }
        if !std::env::args().any(|arg| arg == "--ignored") {
            println!("callback_panic: ignored, it opens a window; run it with `-- --ignored`");
            return;
        }
        ended("quit");
        ended("observer");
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

        // nor was the observer told of the frames that were presented after.
        let (_, presents) = stderr
            .split_once("presents before the panic: ")
            .expect(&stderr);
        let (before, came) = presents
            .lines()
            .next()
            .unwrap()
            .split_once("; while the process ended: ")
            .unwrap();
        assert!(before.parse::<usize>().unwrap() > 0, "{stderr}");
        assert_eq!(came, "0", "{stderr}");
        println!("callback_panic: ok");
    }
}
