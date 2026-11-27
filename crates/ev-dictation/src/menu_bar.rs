//! One menu-bar item for computer-wide dictation and the viewer's voice room.
#![allow(unsafe_code)]

use crate::status::Status;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, sel,
};
use objc2_app_kit::{
    NSColor, NSImage, NSMenu, NSMenuItem, NSSound, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSString, ns_string};
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

/// The viewer supplies the title and a ticket for the displayed session or call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VoiceMenu {
    #[default]
    Hidden,
    Available {
        ticket: u64,
        target: String,
    },
    Call {
        ticket: u64,
        target: String,
        status: String,
        /// Some while the microphone can be muted or unmuted.
        muted: Option<bool>,
        can_end: bool,
        can_rejoin: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceMenuAction {
    Start,
    Show,
    Mute,
    Unmute,
    End,
    Rejoin,
}

impl VoiceMenu {
    fn actions(&self) -> Vec<(u64, VoiceMenuAction, String)> {
        use VoiceMenuAction::{End, Mute, Rejoin, Show, Start, Unmute};
        match self {
            Self::Hidden => vec![],
            Self::Available { ticket, target } => {
                vec![(*ticket, Start, format!("Start Live Voice in {target}"))]
            }
            Self::Call {
                ticket,
                muted,
                can_end,
                can_rejoin,
                ..
            } => {
                let mut rows = vec![(*ticket, Show, "Show Session".into())];
                if let Some(muted) = muted {
                    let (action, label) = if *muted {
                        (Unmute, "Unmute")
                    } else {
                        (Mute, "Mute")
                    };
                    rows.push((*ticket, action, label.into()));
                }
                if *can_rejoin {
                    rows.push((*ticket, Rejoin, "Rejoin".into()));
                }
                if *can_end {
                    rows.push((*ticket, End, "End Live Voice".into()));
                }
                rows
            }
        }
    }
}

type Handler = Rc<dyn Fn(u64, VoiceMenuAction)>;

struct Chosen {
    ticket: u64,
    action: VoiceMenuAction,
    handle: Handler,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; AppKit sends this
    // menu item's action on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Chosen]
    struct VoiceMenuTarget;
    impl VoiceMenuTarget {
        #[unsafe(method(chooseVoiceAction:))]
        fn choose(&self, _item: &NSMenuItem) {
            let choice = self.ivars();
            (choice.handle)(choice.ticket, choice.action);
        }
    }
);

fn item(mtm: MainThreadMarker, title: &str, choice: Chosen) -> Retained<NSMenuItem> {
    let target = VoiceMenuTarget::alloc(mtm).set_ivars(choice);
    // SAFETY: NSObject.init initializes the target. The menu item retains
    // it through representedObject for the lifetime of its action.
    unsafe {
        let target: Retained<VoiceMenuTarget> = msg_send![super(target), init];
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(sel!(chooseVoiceAction:)),
            ns_string!(""),
        );
        item.setRepresentedObject(Some(&target));
        item.setTarget(Some(&target));
        item
    }
}

struct MenuBar {
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    status_line: Retained<NSMenuItem>,
    voice_line: Retained<NSMenuItem>,
    dictation: bool,
    status: Status,
    voice: VoiceMenu,
    handle: Option<Handler>,
    start_cue: Retained<NSSound>,
    stop_cue: Retained<NSSound>,
    error_cue: Retained<NSSound>,
}

thread_local! {
    static MENU_BAR: OnceCell<RefCell<MenuBar>> = const { OnceCell::new() };
}

pub fn install(mtm: MainThreadMarker) {
    MENU_BAR.with(|slot| {
        slot.get_or_init(|| RefCell::new(MenuBar::new(mtm)));
    });
}

/// Installs voice commands independently of the dictation tap and its permissions.
/// A click carries the ticket of the menu item that AppKit actually displayed.
pub fn install_voice_menu(mtm: MainThreadMarker, action: impl Fn(u64, VoiceMenuAction) + 'static) {
    install(mtm);
    with_bar(|bar| {
        bar.handle = Some(Rc::new(action));
        bar.rebuild(mtm);
    });
}

/// Updates only native menu presentation, including while the window is hidden.
pub fn set_voice_menu(mtm: MainThreadMarker, state: VoiceMenu) {
    with_bar(|bar| {
        if bar.voice == state {
            return;
        }
        let rebuild = bar.voice.actions() != state.actions();
        bar.voice = state;
        if rebuild {
            bar.rebuild(mtm);
        } else {
            bar.render(mtm);
        }
    });
}

fn with_bar(f: impl FnOnce(&mut MenuBar)) {
    MENU_BAR.with(|slot| {
        if let Some(bar) = slot.get() {
            f(&mut bar.borrow_mut());
        }
    });
}

pub fn show(status: Status) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue runs on the main thread");
        with_bar(|bar| {
            if bar.dictation {
                match status {
                    Status::Idle | Status::Starting => {}
                    Status::Listening => play(&bar.start_cue),
                    Status::Transcribing => play(&bar.stop_cue),
                    Status::Error(_) => play(&bar.error_cue),
                }
            }
            bar.status = status;
            bar.render(mtm);
        });
    });
}

pub fn set_visible(visible: bool) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue runs on the main thread");
        with_bar(|bar| {
            if bar.dictation != visible {
                bar.dictation = visible;
                bar.rebuild(mtm);
            }
        });
    });
}

impl MenuBar {
    fn new(mtm: MainThreadMarker) -> Self {
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        status_item.setVisible(false);
        let menu = NSMenu::new(mtm);
        status_item.setMenu(Some(&menu));
        Self {
            status_item,
            menu,
            status_line: NSMenuItem::new(mtm),
            voice_line: NSMenuItem::new(mtm),
            status: Status::Idle,
            voice: VoiceMenu::Hidden,
            dictation: false,
            handle: None,
            start_cue: cue(include_bytes!("../assets/dictation-start.wav")),
            stop_cue: cue(include_bytes!("../assets/dictation-stop.wav")),
            error_cue: cue(include_bytes!("../assets/error.wav")),
        }
    }

    fn rebuild(&self, mtm: MainThreadMarker) {
        self.menu.removeAllItems();
        if matches!(self.voice, VoiceMenu::Call { .. }) {
            self.menu.addItem(&self.voice_line);
        }
        if let Some(handle) = &self.handle {
            for (ticket, action, title) in self.voice.actions() {
                self.menu.addItem(&item(
                    mtm,
                    &title,
                    Chosen {
                        ticket,
                        action,
                        handle: handle.clone(),
                    },
                ));
            }
        }
        if self.dictation {
            if self.voice != VoiceMenu::Hidden {
                self.menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            self.menu.addItem(&self.status_line);
        }
        self.status_item
            .setVisible(self.dictation || self.voice != VoiceMenu::Hidden);
        self.render(mtm);
    }

    fn render(&self, mtm: MainThreadMarker) {
        let busy = matches!(
            self.voice,
            VoiceMenu::Call {
                can_end: true,
                can_rejoin: false,
                ..
            }
        );
        let line = if busy {
            "End Live Voice to use dictation"
        } else {
            self.status.line()
        };
        self.status_line.setTitle(&NSString::from_str(line));
        let (symbol_name, tint, tooltip) = match &self.voice {
            VoiceMenu::Call {
                status,
                target,
                muted,
                ..
            } => {
                let text = NSString::from_str(&format!("Live Voice in {target} · {status}"));
                self.voice_line.setTitle(&text);
                let symbol = if *muted == Some(true) {
                    "mic.slash.fill"
                } else {
                    "waveform"
                };
                (symbol, None, text)
            }
            VoiceMenu::Available { target, .. } if !self.dictation => (
                "mic",
                None,
                NSString::from_str(&format!("Start Live Voice in {target}")),
            ),
            _ => {
                let (symbol, tint) = match self.status {
                    Status::Idle | Status::Starting => ("mic", None),
                    Status::Listening => ("mic.fill", Some(NSColor::systemRedColor())),
                    Status::Transcribing => ("waveform", None),
                    Status::Error(_) => ("exclamationmark.triangle", None),
                };
                (symbol, tint, NSString::from_str(line))
            }
        };
        if let Some(button) = self.status_item.button(mtm) {
            button.setImage(symbol(symbol_name).as_deref());
            button.setContentTintColor(tint.as_deref());
            button.setToolTip(Some(&tooltip));
        }
    }
}

fn cue(wav: &'static [u8]) -> Retained<NSSound> {
    NSSound::initWithData(NSSound::alloc(), &NSData::with_bytes(wav))
        .expect("bundled cue is a valid wav")
}

fn play(cue: &NSSound) {
    cue.stop();
    cue.play();
}

fn symbol(name: &str) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(ns_string!("ev voice")),
    )?;
    image.setTemplate(true);
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_actions_keep_the_ticket_of_the_displayed_target() {
        let available = VoiceMenu::Available {
            ticket: 11,
            target: "A".into(),
        };
        assert_eq!(
            available.actions(),
            [(11, VoiceMenuAction::Start, "Start Live Voice in A".into())]
        );
        let call = VoiceMenu::Call {
            ticket: 12,
            target: "A".into(),
            status: "Muted".into(),
            muted: Some(true),
            can_end: true,
            can_rejoin: false,
        };
        assert_eq!(
            call.actions(),
            [
                (12, VoiceMenuAction::Show, "Show Session".into()),
                (12, VoiceMenuAction::Unmute, "Unmute".into()),
                (12, VoiceMenuAction::End, "End Live Voice".into())
            ]
        );
        let mut interrupted = call;
        if let VoiceMenu::Call {
            muted,
            can_end,
            can_rejoin,
            ..
        } = &mut interrupted
        {
            *muted = None;
            *can_end = false;
            *can_rejoin = true;
        }
        assert_eq!(
            interrupted.actions(),
            [
                (12, VoiceMenuAction::Show, "Show Session".into()),
                (12, VoiceMenuAction::Rejoin, "Rejoin".into())
            ]
        );
    }
}
