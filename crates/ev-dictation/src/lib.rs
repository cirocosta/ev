//! Computer-wide dictation: hold left Option + Space in any app, speak, and
//! the words are typed into the focused field as ev transcribes them.
//!
//! ev-view hosts this once per process. `install` builds the overlay, the menu
//! bar and the coordinator thread; `set_enabled` asks for the grants, installs
//! the keyboard tap on its own run loop, and stops the tap acting when off.
//!
//! Threads, in the order a keystroke meets them:
//!
//! - the tap's own run loop, which only reads event fields and swallows the
//!   hotkey, so a busy main thread never delays typing;
//! - the coordinator, which runs the session, diffs transcripts and posts
//!   keystrokes;
//! - ev's session worker, which captures audio and streams transcript updates;
//! - the main thread, which draws from a latest-value mailbox.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

mod config;
mod coordinator;
mod hotkey;
mod log;
#[cfg(target_os = "macos")]
mod menu_bar;
mod overlay;
#[cfg(target_os = "macos")]
mod permissions;
mod status;
mod sys;
mod typist;

pub use status::Status;

/// The synthetic overlay fixture behind `ev-view dictation-preview`.
#[cfg(target_os = "macos")]
pub use overlay::preview;

use coordinator::Msg;
use hotkey::Gesture;
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread,
};

/// Whether the tap acts on keystrokes. The tap reads it on every event and
/// passes everything through while it is false.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Set by the first enable: grants are asked for and the tap installed once,
/// because `hotkey::install` leaks a tap per call.
static STARTED: AtomicBool = AtomicBool::new(false);
static OUTBOX: OnceLock<Sender<Msg>> = OnceLock::new();

/// Builds the overlay and the menu bar, and starts the coordinator thread
/// every gesture and session update goes through.
#[cfg(target_os = "macos")]
pub fn install(mtm: objc2::MainThreadMarker) {
    overlay::install(mtm);
    menu_bar::install(mtm);
    start_coordinator();
    log::write("started");
}

/// Other platforms have no panel, no menu bar and no tap yet.
#[cfg(not(target_os = "macos"))]
pub fn install() {
    start_coordinator();
    log::write("started");
}

fn start_coordinator() {
    let (outbox, inbox) = mpsc::channel();
    if OUTBOX.set(outbox.clone()).is_err() {
        return;
    }
    thread::Builder::new()
        .name("dictation".into())
        .spawn(move || coordinator::run(inbox, outbox, show))
        .expect("spawn dictation thread");
}

/// Turns computer-wide dictation on or off. Off by default: with it off ev
/// creates no tap and shows no permission prompt.
pub fn set_enabled(enabled: bool) {
    if !enabled {
        // stop first, so a hold in progress cannot outlive the setting.
        stop();
        ENABLED.store(false, Ordering::SeqCst);
        return;
    }
    ENABLED.store(true, Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    menu_bar::set_visible(true);
    install_once();
}

/// The grants and the tap are installed by the first enable only, because
/// `hotkey::install` leaks a tap per call.
#[cfg(target_os = "macos")]
fn install_once() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    permissions::request_microphone();
    permissions::when_accessibility_trusted(spawn_tap);
}

/// Nothing to install where there is no panel, menu bar or tap.
#[cfg(not(target_os = "macos"))]
fn install_once() {
    STARTED.store(true, Ordering::SeqCst);
}

/// Ends a hold that is already running, so turning the setting off never
/// leaves the microphone open.
fn stop() {
    #[cfg(target_os = "macos")]
    menu_bar::set_visible(false);
    if let Some(outbox) = OUTBOX.get() {
        let _ = outbox.send(Msg::Hotkey(Gesture::Cancel));
    }
}

/// Every keystroke in every app waits for the tap callback, so the tap gets
/// its own run loop instead of ev-view's main thread, which draws frames.
#[cfg(target_os = "macos")]
fn spawn_tap() {
    let Some(outbox) = OUTBOX.get().cloned() else {
        return;
    };
    let spawned = thread::Builder::new()
        .name("dictation-tap".into())
        .spawn(move || {
            match hotkey::install(outbox, &ENABLED) {
                Ok(()) => {
                    log::write("keyboard tap installed");
                    show(0, Status::Idle);
                }
                Err(error) => show(0, Status::Error(error.into())),
            }
            // the tap source lives on this thread's run loop, forever.
            sys::run_current_loop();
        });
    if let Err(error) = spawned {
        show(
            0,
            Status::Error(format!("keyboard tap thread did not start: {error}")),
        );
    }
}

/// Every status change reaches the overlay and, on macOS, the menu bar, which
/// takes the status by value; the overlay only borrows it.
#[cfg_attr(not(target_os = "macos"), allow(clippy::needless_pass_by_value))]
fn show(generation: u64, status: Status) {
    overlay::show(generation, &status);
    #[cfg(target_os = "macos")]
    menu_bar::show(status);
}

#[cfg(test)]
mod tests {
    // macOS would prompt for the microphone and Accessibility here, so the
    // switch is only driven where enabling has nothing to install.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_tap_flag_follows_the_setting_and_a_second_enable_is_a_no_op() {
        use super::{ENABLED, STARTED, set_enabled};
        use std::sync::atomic::Ordering;

        assert!(!ENABLED.load(Ordering::Relaxed));
        set_enabled(true);
        assert!(ENABLED.load(Ordering::Relaxed));
        assert!(STARTED.load(Ordering::Relaxed));
        set_enabled(true);
        assert!(ENABLED.load(Ordering::Relaxed));
        set_enabled(false);
        assert!(!ENABLED.load(Ordering::Relaxed));
    }
}
