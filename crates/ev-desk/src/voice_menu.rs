//! The status item remains an input surface while the viewer's window is hidden.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use ev_dictation::{VoiceMenu, VoiceMenuAction};
use ev_live::{SessionKey, SessionSnap};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSWindow};

use crate::app::Desk;
use crate::voice::Phase;
use crate::voice_ops::{Act, label};

#[derive(Default)]
pub(super) struct Menu {
    receiver: Option<Receiver<(u64, VoiceMenuAction)>>,
    window: Option<Retained<NSWindow>>,
    target: Option<SessionKey>,
    shown: Option<Arc<SessionSnap>>,
    title: String,
    phase: Option<Phase>,
    attempt: u64,
    ticket: u64,
    muted: bool,
    message: String,
}

impl Menu {
    fn show(&self) {
        let mtm = MainThreadMarker::new().expect("viewer main thread");
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        if let Some(window) = &self.window {
            if window.isMiniaturized() {
                window.deminiaturize(None);
            }
            window.makeKeyAndOrderFront(None);
        }
    }
}

impl Desk {
    pub(crate) fn install_voice_menu(&mut self) {
        if !self
            .dictation
            .as_ref()
            .is_some_and(crate::dictation::Host::native_menu)
        {
            return;
        }
        let mtm = MainThreadMarker::new().expect("viewer main thread");
        let app = NSApplication::sharedApplication(mtm);
        let (sender, receiver) = sync_channel(16);
        let wake = self.cx.waker.clone();
        self.voice_ui.menu.receiver = Some(receiver);
        // one ordinary viewer window; dictation's panels have yet to be installed.
        self.voice_ui.menu.window = app
            .mainWindow()
            .or_else(|| app.windows().iter().find(|w| w.canBecomeMainWindow()));
        ev_dictation::install_voice_menu(mtm, move |ticket, action| {
            if sender.try_send((ticket, action)).is_ok() {
                wake.wake();
            }
        });
        self.sync_voice_menu();
    }

    pub(crate) fn sync_voice_menu(&mut self) {
        if self.voice_ui.menu.receiver.is_none() {
            return;
        }
        let state = self.voice.state();
        let target = if state.phase == Phase::Off {
            self.voice_target()
        } else {
            state.key.as_ref()
        }
        .cloned();
        let tab = target
            .as_ref()
            .and_then(|key| self.tabs.find(key))
            .and_then(|at| self.tabs.get(at));
        let title = tab.map_or("", |tab| tab.data.facts().display_title());
        let shown = tab.map(|tab| tab.data.snapshot());
        let menu = &mut self.voice_ui.menu;
        let same_origin = shown.and_then(|s| s.voice_origin())
            == menu.shown.as_ref().and_then(|s| s.voice_origin());
        if same_origin
            && menu.phase == Some(state.phase)
            && menu.target == target
            && menu.title == title
            && menu.attempt == state.attempt
            && menu.muted == state.muted
            && menu.message == state.message
        {
            return;
        }
        if !same_origin
            || menu.target != target
            || menu.attempt != state.attempt
            || (menu.phase == Some(Phase::Off)) != (state.phase == Phase::Off)
        {
            menu.ticket += 1;
        }
        menu.shown = shown.cloned();
        menu.title.clear();
        menu.title.push_str(title);
        menu.phase = Some(state.phase);
        menu.target = target;
        menu.attempt = state.attempt;
        menu.muted = state.muted;
        menu.message.clone_from(&state.message);
        let ticket = menu.ticket;
        let model = if let Some(key) = &menu.target {
            let target = format!(
                "{} on {}",
                if title.is_empty() { &key.id } else { title },
                key.machine
            );
            if state.phase == Phase::Off {
                VoiceMenu::Available { ticket, target }
            } else {
                VoiceMenu::Call {
                    ticket,
                    target,
                    status: if state.message.is_empty() {
                        label(state.phase).to_string()
                    } else {
                        state.message.clone()
                    },
                    muted: matches!(
                        state.phase,
                        Phase::Listening | Phase::Speaking | Phase::Muted
                    )
                    .then_some(state.muted),
                    can_end: state.phase != Phase::Ending || !state.message.is_empty(),
                    can_rejoin: matches!(state.phase, Phase::Interrupted | Phase::Error),
                }
            }
        } else {
            VoiceMenu::Hidden
        };
        ev_dictation::set_voice_menu(MainThreadMarker::new().expect("viewer main thread"), model);
    }

    pub(crate) fn handle_voice_menu(&mut self) {
        self.sync_voice_menu();
        while let Some((ticket, action)) = self
            .voice_ui
            .menu
            .receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            if ticket != self.voice_ui.menu.ticket {
                continue;
            }
            let Some(key) = self.voice_ui.menu.target.clone() else {
                continue;
            };
            use VoiceMenuAction::{End, Mute, Rejoin, Show, Start, Unmute};
            if action == Show || (action == Start && !self.voice_ui.explained) {
                if let Some(at) = self.tabs.find(&key) {
                    self.activate_tab(at);
                    self.voice_ui.menu.show();
                    self.again = true;
                }
                if action == Show {
                    continue;
                }
            }
            let act = match action {
                Start | Rejoin => Act::Start,
                Mute => Act::Mute,
                Unmute => Act::Unmute,
                End => Act::End,
                Show => unreachable!(),
            };
            if let Some(shown) = self.voice_ui.menu.shown.clone() {
                self.voice_action_shown(&key, act, None, shown);
            }
            self.sync_voice_menu();
        }
    }
}
