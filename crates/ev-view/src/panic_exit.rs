//! How the viewer ends after a panic under a window callback. Rust cannot
//! unwind out of one, so the process used to abort and the window just
//! vanished. Now an alert says that ev stopped and names the log, where
//! `panic_log` has already put the record, and the viewer exits with a
//! status of its own.

use std::path::PathBuf;
use std::sync::OnceLock;

/// The exit status of a viewer that a panic under a window callback
/// ended: `EX_SOFTWARE` of sysexits(3), an internal software error.
pub const STATUS: i32 = 70;

/// The log that the alert names.
static LOG: OnceLock<PathBuf> = OnceLock::new();

/// Has a panic under a window callback end the viewer with `STATUS`,
/// after an alert that names `log`. Without this it aborts.
pub fn install(log: PathBuf) {
    let _ = LOG.set(log);
    ev_gui::on_callback_panic(end);
}

/// Ends the viewer. It does not go on with the window: the panic may
/// have left the entities and the window state half changed. Only the
/// main thread may show an alert, so a panic on another exits without.
fn end() -> ! {
    #[cfg(target_os = "macos")]
    if let Some(log) = LOG.get()
        && let Some(main_thread) = objc2::MainThreadMarker::new()
    {
        alert(log, main_thread);
    }
    std::process::exit(STATUS)
}

/// Shows the alert and returns when the person dismisses it. It runs the
/// event loop meanwhile; ev-gui keeps the window's callbacks from running
/// the viewer's code under it.
#[cfg(target_os = "macos")]
fn alert(log: &std::path::Path, main_thread: objc2::MainThreadMarker) {
    use objc2_app_kit::{NSAlert, NSAlertStyle};
    use objc2_foundation::NSString;

    let alert = NSAlert::new(main_thread);
    alert.setAlertStyle(NSAlertStyle::Critical);
    alert.setMessageText(&NSString::from_str("ev stopped after an internal error"));
    alert.setInformativeText(&NSString::from_str(&format!(
        "The error is recorded in {}.",
        log.display()
    )));
    alert.runModal();
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use ev_gui::{
        Context, IntoElement, Modifiers, MouseButton, Render, TestAppContext, Window, div, point,
        prelude::*, px,
    };

    use super::*;

    /// Names the log for the child process; `child` does nothing without it.
    const LOG: &str = "EV_TEST_PANIC_EXIT_LOG";
    const MESSAGE: &str = "boom at line ";

    struct Fails;

    impl Render for Fails {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // the message carries the line, so the parent can check the location.
            #[rustfmt::skip]
            let fail = |_: &_, _: &mut _, _: &mut _| panic!("{MESSAGE}{}", line!());
            div().size_full().on_mouse_down(MouseButton::Left, fail)
        }
    }

    /// The child process: the hook, the end and the exit are process-global.
    /// It panics in a listener under the test platform's dispatch of a
    /// mouse press. A test thread is never the main one, so no alert shows.
    #[ev_gui::test]
    fn child(cx: &mut TestAppContext) {
        let Some(log) = std::env::var_os(LOG) else {
            return;
        };
        let log = PathBuf::from(log);
        crate::panic_log::install(log.clone());
        install(log);
        let (_, cx) = cx.add_window_view(|_, _| Fails);
        cx.simulate_mouse_down(
            point(px(10.), px(10.)),
            MouseButton::Left,
            Modifiers::default(),
        );
    }

    #[test]
    fn a_panic_in_a_listener_exits_with_the_status_and_one_record() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "panic_exit::tests::child", "--nocapture"])
            .env(LOG, &log)
            // set, it has `panic_log` add a backtrace to the record.
            .env_remove("RUST_BACKTRACE")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(STATUS), "{stderr}");

        // the abort left a second record; the exit leaves the panic's alone.
        let text = std::fs::read_to_string(&log).unwrap();
        let record = text.strip_suffix('\n').unwrap();
        assert!(!record.contains('\n'), "{text}");
        let (_, line) = record.split_once(MESSAGE).unwrap();
        let location = format!(" panicked at {}:{line}:", file!());
        assert!(record.contains(&location), "{text}");
    }
}
