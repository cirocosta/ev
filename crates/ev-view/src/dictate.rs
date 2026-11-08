//! Hosts ev-dictation: the computer-wide hotkey, the typed transcripts and the
//! native capsule, behind the Dictation setting.
//!
//! One process, one host. Closing the last window leaves dictation working
//! because the process stays alive; quitting ev stops it, which is expected.
use std::sync::atomic::{AtomicBool, Ordering};

static HOSTED: AtomicBool = AtomicBool::new(false);

/// Installs the overlay, the menu bar and the coordinator thread, then applies
/// the saved setting. Called once, after `sound::init`.
pub fn install() {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    ev_dictation::install(mtm);
    HOSTED.store(true, Ordering::Release);
    apply(saved());
}

/// Applies the setting: at launch, and whenever a Settings save succeeds.
pub fn apply(enabled: bool) {
    // the preview fixture and the headless tests must never ask for grants.
    if !HOSTED.load(Ordering::Acquire) {
        return;
    }
    ev_dictation::set_enabled(enabled && tap_allowed());
}

/// `EV_VIEW_DICTATION=0` keeps the tap out of a debug build: a process stopped
/// under a debugger delays every keystroke in every app while the tap runs.
fn tap_allowed() -> bool {
    std::env::var_os("EV_VIEW_DICTATION").is_none_or(|value| value != "0")
}

/// The persisted `"dictation"` switch, read once at launch. A missing or
/// unreadable file leaves dictation off, like the setting's default.
fn saved() -> bool {
    match crate::settings::store::path().and_then(crate::settings::store::load) {
        Ok(snapshot) => snapshot.form.dictation_on,
        Err(error) => {
            eprintln!("ev-view: dictation setting: {error}");
            false
        }
    }
}

/// The synthetic overlay fixture behind `ev-view dictation-preview`: no
/// microphone, credentials, hotkeys or keystrokes.
pub fn preview() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        ev_dictation::install(mtm);
    }
    ev_dictation::preview();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applying_before_installing_never_reaches_the_grants() {
        // a headless test or the preview fixture: `set_enabled` would prompt.
        assert!(!HOSTED.load(Ordering::Acquire));
        apply(true);
        assert!(!HOSTED.load(Ordering::Acquire));
    }

    #[test]
    fn the_debug_switch_only_recognizes_zero() {
        assert!(tap_allowed());
    }
}
