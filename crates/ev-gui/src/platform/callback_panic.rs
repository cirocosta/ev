//! What becomes of a panic under a platform callback. The platform calls
//! ev-gui through `extern "C"` functions, and Rust cannot unwind through
//! one: a panic that reaches it aborts the process, and the person sees
//! the app vanish. `guard` stops the panic short of that, and the
//! application says how the process then ends.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

static END: OnceLock<fn() -> !> = OnceLock::new();

/// Set by the first panic caught: the process is ending.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Has `end` end the process after a panic under a platform callback, in
/// place of the abort. It runs after the panic hook, on the thread that
/// panicked, which may be any. From then on no callback runs application
/// code, whose state the panic may have left half changed: `end` may run
/// the event loop, as a modal alert does, and the callbacks under it
/// return at once. Only the first `end` counts.
pub fn on_callback_panic(end: fn() -> !) {
    let _ = END.set(end);
}

/// Runs `callback`, the body of a function that the platform calls and
/// under which application code runs. A panic in it goes to the `end` of
/// `on_callback_panic`; with none set it goes on to the caller, and aborts
/// at the `extern "C"` function as it always did. Once the process is
/// ending, `callback` does not run and the platform gets `fallback`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn guard<R>(fallback: R, callback: impl FnOnce() -> R) -> R {
    if ENDING.load(Ordering::Relaxed) {
        return fallback;
    }
    // unwind safety: nothing the panic broke is seen again. the process
    // ends in `end`, and until then every callback returns above; with no
    // `end` the panic goes on as if it had not been caught.
    match catch_unwind(AssertUnwindSafe(callback)) {
        Ok(value) => value,
        Err(panic) => caught(panic),
    }
}

#[cold]
fn caught(panic: Box<dyn Any + Send>) -> ! {
    let Some(end) = END.get() else {
        resume_unwind(panic);
    };
    ENDING.store(true, Ordering::Relaxed);
    // `panic` is never dropped: its destructor is application code too.
    end()
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Output};

    use super::*;
    use crate::{
        Context, IntoElement, Modifiers, MouseButton, Render, TestAppContext, Window, div, point,
        prelude::*, px,
    };

    /// Tells a child process whether to set `end`; the children do nothing
    /// without it.
    const SET_END: &str = "EV_GUI_TEST_ON_CALLBACK_PANIC";
    /// What `end` exits with.
    const STATUS: i32 = 70;
    const ENDED: &str = "end ran";
    const MESSAGE: &str = "boom at line ";

    // the message carries the line, so the parent can check the location.
    #[rustfmt::skip]
    fn fail() -> u32 { panic!("{MESSAGE}{}", line!()) }

    /// What an application sets, with a callback that fires while the
    /// process ends where the application would show its alert.
    fn end() -> ! {
        eprintln!("{ENDED}");
        let late = guard("its fallback", || {
            eprintln!("a late callback ran");
            "its value"
        });
        eprintln!("a late callback returned {late}");
        std::process::exit(STATUS)
    }

    /// Whether this is a child process, and whether it sets `end`.
    fn child() -> Option<bool> {
        Some(std::env::var_os(SET_END)? == "1")
    }

    /// A child process: `end` and the exit are process-global, so only a
    /// process of its own may reach them. It panics under a guard.
    #[test]
    fn callback_child() {
        let Some(set_end) = child() else {
            return;
        };
        if set_end {
            on_callback_panic(end);
            assert_eq!(guard(0, || 7), 7);
        }
        guard(0, fail);
    }

    struct Fails;

    impl Render for Fails {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    fail();
                })
        }
    }

    /// A child process that panics in a listener, under the test
    /// platform's dispatch of a mouse press.
    #[crate::test]
    fn listener_child(cx: &mut TestAppContext) {
        let Some(set_end) = child() else {
            return;
        };
        if set_end {
            on_callback_panic(end);
        }
        let (_, cx) = cx.add_window_view(|_, _| Fails);
        cx.simulate_mouse_down(
            point(px(10.), px(10.)),
            MouseButton::Left,
            Modifiers::default(),
        );
    }

    /// Runs the child `name` and returns its status and stderr.
    fn run(name: &str, set_end: bool) -> (Option<i32>, String) {
        let Output { status, stderr, .. } = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("platform::callback_panic::tests::{name}"),
                "--nocapture",
            ])
            .env(SET_END, if set_end { "1" } else { "0" })
            .output()
            .unwrap();
        (status.code(), String::from_utf8(stderr).unwrap())
    }

    /// Checks that the panic hook named the line of `fail` in `stderr`.
    fn assert_location(stderr: &str) {
        let (_, line) = stderr.split_once(MESSAGE).expect(stderr);
        let line = line.lines().next().unwrap();
        let location = format!("panicked at {}:{line}:", file!());
        assert!(stderr.contains(&location), "{stderr}");
    }

    /// Checks that the child's panic went to `end`, once and after the
    /// hook, and that the process ended there.
    fn assert_ended((status, stderr): (Option<i32>, String)) {
        assert_eq!(status, Some(STATUS), "{stderr}");
        assert_location(&stderr);
        assert_eq!(stderr.matches(ENDED).count(), 1, "{stderr}");
        assert!(stderr.find(MESSAGE) < stderr.find(ENDED), "{stderr}");
        assert!(
            stderr.contains("a late callback returned its fallback"),
            "{stderr}"
        );
        assert!(!stderr.contains("a late callback ran"), "{stderr}");
    }

    /// Checks that the child's panic went on to fail its test, as a panic
    /// with no guard does.
    fn assert_went_on((status, stderr): (Option<i32>, String)) {
        assert_eq!(status, Some(101), "{stderr}");
        assert_location(&stderr);
        assert!(!stderr.contains(ENDED), "{stderr}");
    }

    #[test]
    fn a_callback_that_returns_passes_its_value_on() {
        assert_eq!(guard(0, || 7), 7);
    }

    #[test]
    fn a_panic_under_a_callback_ends_the_process_once() {
        assert_ended(run("callback_child", true));
    }

    #[test]
    fn a_panic_with_no_end_set_goes_on() {
        assert_went_on(run("callback_child", false));
    }

    #[test]
    fn a_panic_in_a_listener_ends_the_process_once() {
        assert_ended(run("listener_child", true));
    }

    #[test]
    fn a_panic_in_a_listener_with_no_end_set_goes_on() {
        assert_went_on(run("listener_child", false));
    }
}
