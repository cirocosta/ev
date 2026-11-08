//! The menu bar icon, its status line, and the start/stop/error cues.
#![allow(unsafe_code)]

use crate::status::Status;
use objc2::{AnyThread, MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSColor, NSImage, NSMenu, NSMenuItem, NSSound, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSString, ns_string};
use std::cell::OnceCell;

struct MenuBar {
    status_item: Retained<NSStatusItem>,
    status_line: Retained<NSMenuItem>,
    start_cue: Retained<NSSound>,
    stop_cue: Retained<NSSound>,
    error_cue: Retained<NSSound>,
}

thread_local! {
    // AppKit objects stay on the main thread that created them.
    static MENU_BAR: OnceCell<MenuBar> = const { OnceCell::new() };
}

/// Creates the status item, hidden until dictation is on. Call once, on the
/// main thread.
pub fn install(mtm: MainThreadMarker) {
    let menu_bar = MenuBar::new(mtm);
    menu_bar.render(mtm, &Status::Idle);
    menu_bar.status_item.setVisible(false);
    MENU_BAR.with(|cell| {
        assert!(cell.set(menu_bar).is_ok(), "menu bar installed twice");
    });
}

/// Shows a status from any thread.
pub fn show(status: Status) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue runs on the main thread");
        MENU_BAR.with(|cell| {
            if let Some(menu_bar) = cell.get() {
                menu_bar.render(mtm, &status);
            }
        });
    });
}

/// Shows or hides the item, so an off setting takes up no menu bar space.
pub fn set_visible(visible: bool) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        MENU_BAR.with(|cell| {
            if let Some(menu_bar) = cell.get() {
                menu_bar.status_item.setVisible(visible);
            }
        });
    });
}

impl MenuBar {
    fn new(mtm: MainThreadMarker) -> Self {
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(mtm);
        // an item without an action is shown disabled: a status line. ev owns
        // quitting, so this menu carries no actions of its own.
        let status_line = NSMenuItem::new(mtm);
        menu.addItem(&status_line);
        status_item.setMenu(Some(&menu));
        Self {
            status_item,
            status_line,
            start_cue: cue(include_bytes!("../assets/dictation-start.wav")),
            stop_cue: cue(include_bytes!("../assets/dictation-stop.wav")),
            error_cue: cue(include_bytes!("../assets/error.wav")),
        }
    }

    fn render(&self, mtm: MainThreadMarker, status: &Status) {
        let (symbol_name, tint) = match status {
            Status::Idle | Status::Starting => ("mic", None),
            Status::Listening => ("mic.fill", Some(NSColor::systemRedColor())),
            Status::Transcribing => ("waveform", None),
            Status::Error(_) => ("exclamationmark.triangle", None),
        };
        match status {
            Status::Idle | Status::Starting => {}
            Status::Listening => play(&self.start_cue),
            Status::Transcribing => play(&self.stop_cue),
            Status::Error(_) => play(&self.error_cue),
        }
        let text = NSString::from_str(status.line());
        self.status_line.setTitle(&text);
        if let Some(button) = self.status_item.button(mtm) {
            button.setImage(symbol(symbol_name).as_deref());
            button.setContentTintColor(tint.as_deref());
            button.setToolTip(Some(&text));
        }
    }
}

fn cue(wav: &'static [u8]) -> Retained<NSSound> {
    NSSound::initWithData(NSSound::alloc(), &NSData::with_bytes(wav))
        .expect("bundled cue is a valid wav")
}

/// Restarts a cue that may still be playing.
fn play(cue: &NSSound) {
    cue.stop();
    cue.play();
}

fn symbol(name: &str) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(ns_string!("ev dictation")),
    )?;
    image.setTemplate(true);
    Some(image)
}
