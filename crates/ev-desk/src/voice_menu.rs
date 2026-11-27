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
    fn update(
        &mut self,
        state: &crate::voice::State,
        target: Option<SessionKey>,
        title: &str,
        shown: Option<&Arc<SessionSnap>>,
    ) -> Option<VoiceMenu> {
        let same_origin = shown.and_then(|s| s.voice_origin())
            == self.shown.as_ref().and_then(|s| s.voice_origin());
        if same_origin
            && self.phase == Some(state.phase)
            && self.target == target
            && self.title == title
            && self.attempt == state.attempt
            && self.muted == state.muted
            && self.message == state.message
        {
            return None;
        }
        if !same_origin
            || self.target != target
            || self.attempt != state.attempt
            || (self.phase == Some(Phase::Off)) != (state.phase == Phase::Off)
        {
            self.ticket += 1;
        }
        self.shown = shown.cloned();
        self.title.clear();
        self.title.push_str(title);
        self.phase = Some(state.phase);
        self.target = target;
        self.attempt = state.attempt;
        self.muted = state.muted;
        self.message.clone_from(&state.message);
        let ticket = self.ticket;
        let model = if let Some(key) = &self.target {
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
        Some(model)
    }

    fn next(&self) -> Option<(SessionKey, VoiceMenuAction)> {
        let rx = self.receiver.as_ref()?;
        while let Ok((ticket, action)) = rx.try_recv() {
            if ticket == self.ticket {
                return self.target.clone().map(|key| (key, action));
            }
        }
        None
    }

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
        if let Some(model) = self.voice_ui.menu.update(&state, target, title, shown) {
            ev_dictation::set_voice_menu(
                MainThreadMarker::new().expect("viewer main thread"),
                model,
            );
        }
    }

    pub(crate) fn handle_voice_menu(&mut self) {
        self.sync_voice_menu();
        while let Some((key, action)) = self.voice_ui.menu.next() {
            use VoiceMenuAction::{End, Mute, Rejoin, Show, Start, Unmute};
            if action == Show || (action == Start && !self.voice_ui.explained) {
                if let Some(at) = self.tabs.find(&key) {
                    self.activate_tab(at);
                } else {
                    self.open_session(&key);
                }
                self.voice_ui.menu.show();
                self.again = true;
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
            if act == Act::End && self.voice.state().key.as_ref() == Some(&key) {
                // a closed tab can still own a release that needs a retry.
                self.voice.end();
            } else if let Some(shown) = self.voice_ui.menu.shown.clone() {
                self.voice_action_shown(&key, act, None, shown);
            }
            self.sync_voice_menu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::State;

    #[test]
    fn end_queued_for_a_replaced_call_only_routes_with_the_current_ticket() {
        let (tx, receiver) = sync_channel(4);
        let mut menu = Menu {
            receiver: Some(receiver),
            ..Menu::default()
        };
        let state = State {
            phase: Phase::Listening,
            attempt: 1,
            ..State::default()
        };
        let session_a = SessionKey::new("host A", "session");
        let session_b = SessionKey::new("host B", "session");
        menu.update(&state, Some(session_a), "A", None);
        let old_ticket = menu.ticket;
        tx.try_send((old_ticket, VoiceMenuAction::End)).unwrap();
        menu.update(
            &State {
                attempt: 2,
                ..state
            },
            Some(session_b.clone()),
            "B",
            None,
        );
        assert!(
            menu.next().is_none(),
            "the delayed End for A must not reach B"
        );
        tx.try_send((menu.ticket, VoiceMenuAction::End)).unwrap();
        assert_eq!(menu.next(), Some((session_b, VoiceMenuAction::End)));
    }
}
