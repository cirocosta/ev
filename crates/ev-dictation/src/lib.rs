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
mod mark;
#[cfg(target_os = "macos")]
mod menu_bar;
mod overlay;
#[cfg(target_os = "macos")]
mod panel;
#[cfg(target_os = "macos")]
mod permissions;
mod status;
mod sys;
mod typist;

pub use status::Status;

#[cfg(target_os = "macos")]
pub use menu_bar::{
    AssistantEntry, AssistantMenuId, AssistantTarget, Entry, Place, StatusAction, StatusMenu,
    VoiceMenu, VoiceMenuAction, highlight, install_status_menu, item_place, open_menu_soon,
    set_status_menu,
};
#[cfg(target_os = "macos")]
pub use panel::{Panel, mouse_down};

/// The synthetic overlay fixture behind `ev-view dictation-preview`.
#[cfg(target_os = "macos")]
pub use overlay::preview;

use coordinator::Msg;
use hotkey::Gesture;
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread,
};

/// Whether the tap acts on keystrokes. The tap reads it on every event and
/// passes everything through while it is false.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Bumped on every flip. The tap compares it instead of the flag, so turning
/// dictation off and on with no key in between still drops a stale hold.
static EPOCH: AtomicU64 = AtomicU64::new(0);
/// Set once Accessibility is trusted; the tap is spawned on demand after that.
static TRUSTED: AtomicBool = AtomicBool::new(false);
/// Set when grants were first asked for, so they are asked for once.
static STARTED: AtomicBool = AtomicBool::new(false);
/// Set while the tap thread runs. A refused tap clears it, so a later enable
/// can try again instead of needing a relaunch.
static TAP: AtomicBool = AtomicBool::new(false);
static OUTBOX: OnceLock<Sender<Msg>> = OnceLock::new();
/// Set by the first install, so a second one cannot panic on the menu bar.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Builds the overlay and the menu bar, and starts the coordinator thread
/// every gesture and session update goes through.
#[cfg(target_os = "macos")]
pub fn install(mtm: objc2::MainThreadMarker) {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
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
    update_enabled(&ENABLED, &EPOCH, enabled);
    #[cfg(target_os = "macos")]
    menu_bar::set_visible(enabled);
    if enabled {
        enable();
    } else {
        stop();
    }
}

fn update_enabled(flag: &AtomicBool, epoch: &AtomicU64, enabled: bool) {
    // settle the flag before invalidating held keys. Reapplying a saved
    // setting must not forget a hold whose release is still on its way.
    if flag.swap(enabled, Ordering::SeqCst) != enabled {
        epoch.fetch_add(1, Ordering::SeqCst);
    }
}

/// Asks for the grants once, then spawns the tap whenever the setting is on.
#[cfg(target_os = "macos")]
fn enable() {
    if STARTED.swap(true, Ordering::SeqCst) {
        // a tap installed while the setting was off passes every event through,
        // so ask for one now.
        spawn_tap();
        return;
    }
    permissions::request_microphone();
    permissions::when_accessibility_trusted(|| {
        TRUSTED.store(true, Ordering::SeqCst);
        spawn_tap();
    });
}

/// Nothing to enable where there is no panel, menu bar or tap.
#[cfg(not(target_os = "macos"))]
fn enable() {}

/// Ends a hold that is already running, so turning the setting off never
/// leaves the microphone open.
fn stop() {
    if let Some(outbox) = OUTBOX.get() {
        let _ = outbox.send(Msg::Hotkey {
            gesture: Gesture::Cancel,
            epoch: EPOCH.load(Ordering::SeqCst),
        });
    }
}

/// Every keystroke in every app waits for the tap callback, so the tap gets
/// its own run loop instead of ev-view's main thread, which draws frames.
#[cfg(target_os = "macos")]
fn spawn_tap() {
    // Accessibility may have arrived after the user turned dictation off.
    if !ENABLED.load(Ordering::SeqCst) || !TRUSTED.load(Ordering::SeqCst) {
        return;
    }
    if TAP.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(outbox) = OUTBOX.get().cloned() else {
        TAP.store(false, Ordering::SeqCst);
        return;
    };
    let spawned = thread::Builder::new()
        .name("dictation-tap".into())
        .spawn(move || match hotkey::install(outbox, &ENABLED, &EPOCH) {
            Ok(()) => {
                log::write("keyboard tap installed");
                show(0, Status::Idle);
                // the tap source lives on this thread's run loop, forever.
                sys::run_current_loop();
            }
            Err(error) => {
                // nothing was installed, so a later enable may try again.
                TAP.store(false, Ordering::SeqCst);
                show(0, Status::Error(error.into()));
            }
        });
    if let Err(error) = spawned {
        TAP.store(false, Ordering::SeqCst);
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
    #[test]
    fn reapplying_the_setting_preserves_the_hotkey_epoch() {
        use super::{AtomicBool, AtomicU64, Ordering, update_enabled};

        let flag = AtomicBool::new(false);
        let epoch = AtomicU64::new(0);
        update_enabled(&flag, &epoch, false);
        assert_eq!(epoch.load(Ordering::SeqCst), 0);
        update_enabled(&flag, &epoch, true);
        assert!(flag.load(Ordering::SeqCst));
        assert_eq!(epoch.load(Ordering::SeqCst), 1);
        update_enabled(&flag, &epoch, true);
        assert_eq!(epoch.load(Ordering::SeqCst), 1, "a live hold stays tracked");
        update_enabled(&flag, &epoch, false);
        assert!(!flag.load(Ordering::SeqCst));
        assert_eq!(epoch.load(Ordering::SeqCst), 2);
    }

    // macOS would prompt for the microphone and Accessibility here, so the
    // switch is only driven where enabling has nothing to install.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_tap_flag_follows_the_setting_and_a_second_enable_is_a_no_op() {
        use super::{ENABLED, set_enabled};
        use std::sync::atomic::Ordering;

        assert!(!ENABLED.load(Ordering::Relaxed));
        set_enabled(true);
        assert!(ENABLED.load(Ordering::Relaxed));
        set_enabled(true);
        assert!(ENABLED.load(Ordering::Relaxed));
        set_enabled(false);
        assert!(!ENABLED.load(Ordering::Relaxed));
    }
}
