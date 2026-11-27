//! Session-targeted Live Voice controls shared by the composer and the menu.

use std::sync::Arc;

use ev_client::room::Control;
use ev_live::{SessionKey, SessionSnap};
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::controls::{self, IconButton};
use crate::icons::{Icon, Mark};
use crate::slash::VoiceChoices;
use crate::theme::{Styles, size, space};
use crate::voice::{Phase, State, Voice};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Start,
    Confirm,
    Cancel,
    Mute,
    Unmute,
    Cut,
    End,
}

struct Start {
    key: SessionKey,
    shown: Arc<SessionSnap>,
    draft: Option<u64>,
}

struct Prompt {
    start: Start,
    attempt: u64,
    text: String,
}

struct Receipt {
    key: SessionKey,
    draft: u64,
    action: Act,
    attempt: u64,
}

#[derive(Default)]
pub(crate) struct VoiceUi {
    pub(super) explained: bool,
    prompt: Option<Prompt>,
    // A confirmed move waits for the old attempt's release.
    next: Option<Start>,
    receipt: Option<Receipt>,
    seen: Option<Arc<State>>,
    #[cfg(target_os = "macos")]
    pub(super) menu: super::voice_menu::Menu,
}

pub(crate) fn choices(state: &State, key: &SessionKey) -> VoiceChoices {
    if state.key.as_ref() != Some(key) {
        return VoiceChoices::Start;
    }
    match state.phase {
        Phase::Listening | Phase::Speaking | Phase::Muted => {
            if state.muted {
                VoiceChoices::Muted
            } else {
                VoiceChoices::Live
            }
        }
        Phase::Joining | Phase::Ending => VoiceChoices::End,
        Phase::Off | Phase::Interrupted | Phase::Error => VoiceChoices::Start,
    }
}

fn rejoin_muted(state: &State, key: &SessionKey) -> bool {
    state.muted
        && state.key.as_ref() == Some(key)
        && matches!(state.phase, Phase::Interrupted | Phase::Error)
}

fn attached(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Joining | Phase::Listening | Phase::Speaking | Phase::Muted | Phase::Ending
    )
}

pub(crate) fn label(phase: Phase) -> &'static str {
    match phase {
        Phase::Off => "Live Voice",
        Phase::Joining => "Joining Live Voice…",
        Phase::Listening => "Listening",
        Phase::Speaking => "Speaking",
        Phase::Muted => "Microphone muted",
        Phase::Ending => "Ending Live Voice…",
        Phase::Interrupted => "Live Voice interrupted",
        Phase::Error => "Live Voice stopped",
    }
}

impl VoiceUi {
    pub(crate) fn strip(
        &self,
        ui: &mut Ui,
        styles: &Styles,
        marks: &mut Vec<Mark>,
        state: &State,
        key: &SessionKey,
        meter_source: Option<&Voice>,
    ) -> Option<Act> {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(size::INSET, 0.0))
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        let mut action = None;
        if let Some(prompt) = self
            .prompt
            .as_ref()
            .filter(|p| p.start.key == *key && p.attempt == state.attempt)
        {
            ui.container(
                Id::new("voice-prompt"),
                &Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges::xy(size::INSET, 0.0)),
                |ui| {
                    ui.label(
                        Id::new("voice-disclosure"),
                        &prompt.text,
                        &styles.label,
                        true,
                    );
                    ui.container(Id::new("actions"), &Style::row(), |ui| {
                        action = buttons(
                            ui,
                            styles,
                            &[("Continue", Act::Confirm), ("Cancel", Act::Cancel)],
                        );
                    });
                },
            );
            return action;
        }
        let here = state.key.as_ref() == Some(key);
        ui.container(Id::new("live-voice"), &row, |ui| {
            if !here || state.phase == Phase::Off {
                if cfg!(target_os = "macos")
                    && controls::icon_button(
                        ui,
                        marks,
                        Id::new("start"),
                        "Start Live Voice",
                        Icon::Mic,
                        IconButton::CONTROL,
                    )
                {
                    action = Some(Act::Start);
                }
                return;
            }
            ui.label(Id::new("state"), label(state.phase), &styles.label, false);
            if let Some(voice) = meter_source {
                meter(ui, state, voice);
            }
            let mute = if state.muted {
                ("Unmute", Act::Unmute)
            } else {
                ("Mute", Act::Mute)
            };
            action = match state.phase {
                Phase::Joining => buttons(ui, styles, &[("Cancel", Act::End)]),
                Phase::Speaking => {
                    buttons(ui, styles, &[mute, ("Cut In", Act::Cut), ("End", Act::End)])
                }
                Phase::Listening | Phase::Muted => buttons(ui, styles, &[mute, ("End", Act::End)]),
                Phase::Interrupted | Phase::Error => {
                    buttons(ui, styles, &[("Rejoin", Act::Start), ("Dismiss", Act::End)])
                }
                Phase::Ending if !state.message.is_empty() => {
                    buttons(ui, styles, &[("Retry release", Act::End)])
                }
                _ => None,
            };
        });
        if here && !state.message.is_empty() {
            ui.label(Id::new("voice-detail"), &state.message, &styles.label, true);
        }
        action
    }
}

fn meter_enabled(state: &State) -> bool {
    if state.muted || !matches!(state.phase, Phase::Speaking | Phase::Listening) {
        return false;
    }
    #[cfg(target_os = "macos")]
    if objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
        return false;
    }
    true
}

fn meter(ui: &mut Ui, state: &State, voice: &Voice) {
    if !ui.presentation_visible() || !meter_enabled(state) {
        return;
    }
    let level = voice.level();
    ui.container(
        Id::new("meter"),
        &Style::row()
            .size(Sizing::Fixed(24.0), Sizing::Fixed(3.0))
            .fill(ev_draw::color::Paint::indexed(crate::theme::slots::FILL_2)),
        |ui| {
            if level > 0.001 {
                ui.container(
                    Id::new("level"),
                    &Style::row()
                        .size(Sizing::Fixed(24.0 * level.sqrt().min(1.0)), Sizing::GROW)
                        .fill(ev_draw::color::Paint::indexed(crate::theme::role::ACCENT)),
                    |_| {},
                );
                ui.request_frame_at(ui.frame_time().now + std::time::Duration::from_millis(100));
            }
        },
    );
}

fn buttons(ui: &mut Ui, styles: &Styles, items: &[(&'static str, Act)]) -> Option<Act> {
    let mut picked = None;
    for &(word, action) in items {
        if controls::text_button(
            ui,
            Id::new(word),
            word,
            &styles.label,
            Edges::xy(space::S8, space::S4),
            true,
        ) {
            picked = Some(action);
        }
    }
    picked
}

impl Desk {
    /// Installs a fixed room publication for a window test, without opening devices.
    #[cfg(any(target_os = "macos", feature = "probe"))]
    pub fn stage_voice(&mut self, state: State) {
        self.voice = crate::voice::Voice::probe(state);
        self.cx.waker.wake();
    }

    pub(crate) fn voice_meter_woke(&self) -> bool {
        if !self.window_active || self.covered() {
            return false;
        }
        let state = self.voice.state();
        state
            .key
            .as_ref()
            .and_then(|key| self.tabs.find(key))
            .and_then(|at| self.tabs.get(at))
            .is_some_and(|tab| {
                self.workbench
                    .is_visible(crate::panes::Resource::Session(tab.serial))
            })
            && meter_enabled(&state)
            && self.voice.level() > 0.001
    }

    pub(crate) fn voice_target(&self) -> Option<&SessionKey> {
        self.conversation_shown()
            .then(|| self.tabs.active_tab())
            .flatten()
            .filter(|tab| !tab.data.facts().closed)
            .map(|tab| &tab.key)
    }

    pub(crate) fn voice_name(&self, key: &SessionKey) -> String {
        let title = self
            .tabs
            .find(key)
            .and_then(|at| self.tabs.get(at))
            .and_then(|t| t.data.facts().resolved_title())
            .unwrap_or(&key.id);
        format!("{title} on {}", key.machine)
    }

    pub(crate) fn toggle_voice(&mut self) {
        let Some(key) = self.voice_target().cloned() else {
            self.notify("Open a session to use Live Voice".into());
            return;
        };
        let state = self.voice.state();
        let action = if state.key.as_ref() == Some(&key) && attached(state.phase) {
            Act::End
        } else {
            Act::Start
        };
        self.voice_action(&key, action, None);
    }

    pub(crate) fn slash_voice(&mut self, at: usize, value: Option<&str>) {
        let Some(tab) = self.tabs.get_mut(at) else {
            return;
        };
        let action = match value.unwrap_or("on") {
            "on" => Act::Start,
            "off" => Act::End,
            "mute" => Act::Mute,
            "unmute" => Act::Unmute,
            _ => {
                tab.data.composer.say("Use /voice on, off, mute, or unmute");
                return;
            }
        };
        let key = tab.key.clone();
        let draft = tab.data.composer.field.revision();
        self.voice_action(&key, action, Some(draft));
    }

    pub(crate) fn voice_action(&mut self, key: &SessionKey, action: Act, draft: Option<u64>) {
        let Some(at) = self.tabs.find(key) else {
            return;
        };
        let shown = Arc::clone(self.tabs.get(at).unwrap().data.snapshot());
        self.voice_action_shown(key, action, draft, shown);
    }

    pub(super) fn voice_action_shown(
        &mut self,
        key: &SessionKey,
        action: Act,
        draft: Option<u64>,
        shown: Arc<SessionSnap>,
    ) {
        let Some(at) = self.tabs.find(key) else {
            return;
        };
        let state = self.voice.state();
        if !cfg!(target_os = "macos") {
            self.tabs
                .get_mut(at)
                .unwrap()
                .data
                .composer
                .say("Live Voice needs a Mac microphone and speaker");
            return;
        }
        let here = state.key.as_ref() == Some(key);
        self.again = true;
        match action {
            Act::Start | Act::Confirm => {
                if self.tabs.get(at).unwrap().data.slot().load().closed {
                    return;
                }
                if here && attached(state.phase) {
                    if matches!(
                        state.phase,
                        Phase::Speaking | Phase::Muted | Phase::Listening
                    ) {
                        self.consume_voice_draft(key, draft);
                    }
                    return;
                }
                let moving = attached(state.phase);
                let confirmed = action == Act::Confirm
                    && self
                        .voice_ui
                        .prompt
                        .as_ref()
                        .is_some_and(|p| p.start.key == *key && p.attempt == state.attempt);
                if action == Act::Confirm && !confirmed {
                    return;
                }
                if !confirmed && (moving || !self.voice_ui.explained) {
                    let name = self.voice_name(key);
                    let text = if let Some(old) = state.key.as_ref().filter(|_| moving) {
                        format!(
                            "End Live Voice in {} and start in {name}?",
                            self.voice_name(old)
                        )
                    } else {
                        format!(
                            "Start Live Voice in {name}? This Mac sends microphone audio to {}, which relays it to Codex. Final voice lines are saved in this session.",
                            key.machine
                        )
                    };
                    self.voice_ui.prompt = Some(Prompt {
                        start: Start {
                            key: key.clone(),
                            shown,
                            draft,
                        },
                        attempt: state.attempt,
                        text,
                    });
                    return;
                }
                let start = self
                    .voice_ui
                    .prompt
                    .take()
                    .filter(|p| confirmed && p.start.key == *key)
                    .map(|p| p.start)
                    .unwrap_or_else(|| Start {
                        key: key.clone(),
                        shown,
                        draft,
                    });
                self.voice_ui.explained = true;
                if moving {
                    self.voice_ui.next = Some(start);
                    self.voice.end();
                } else {
                    self.start_voice(start, rejoin_muted(&state, key));
                }
                return;
            }
            Act::Cancel => {
                self.voice_ui.prompt = None;
                return;
            }
            Act::End if here => self.voice.end(),
            Act::Mute | Act::Unmute | Act::Cut
                if here
                    && matches!(
                        state.phase,
                        Phase::Listening | Phase::Speaking | Phase::Muted
                    ) =>
            {
                self.voice.control(match action {
                    Act::Mute => Control::Mute,
                    Act::Unmute => Control::Unmute,
                    _ => Control::Interrupt,
                });
            }
            _ => {
                self.tabs
                    .get_mut(at)
                    .unwrap()
                    .data
                    .composer
                    .say("Live Voice is not joined to this session");
                return;
            }
        }
        self.voice_ui.receipt = draft.map(|draft| Receipt {
            key: key.clone(),
            draft,
            action,
            attempt: state.attempt,
        });
    }

    fn start_voice(&mut self, start: Start, muted: bool) {
        let Start { key, shown, draft } = start;
        let wake = self.cx.waker.clone();
        self.voice
            .start(self.wiring.hub(), key.clone(), &shown, muted, move || {
                wake.wake()
            });
        self.voice_ui.receipt = draft.map(|draft| Receipt {
            key,
            draft,
            action: Act::Start,
            attempt: self.voice.state().attempt,
        });
    }

    fn consume_voice_draft(&mut self, key: &SessionKey, draft: Option<u64>) {
        if let Some(tab) = self.tabs.find(key).and_then(|at| self.tabs.get_mut(at))
            && Some(tab.data.composer.field.revision()) == draft
        {
            tab.data.composer.clear_box();
        }
    }

    pub(crate) fn voice_closed(&mut self, key: &SessionKey) {
        if self
            .voice_ui
            .next
            .as_ref()
            .is_some_and(|start| &start.key == key)
        {
            self.voice_ui.next = None;
        }
        if self
            .voice_ui
            .prompt
            .as_ref()
            .is_some_and(|p| p.start.key == *key)
        {
            self.voice_ui.prompt = None;
        }
        if self.voice.state().key.as_ref() == Some(key) {
            self.voice.end();
        }
    }

    pub(crate) fn sync_voice(&mut self) -> bool {
        let state = self.voice.state();
        if let Some(key) = &state.key
            && attached(state.phase)
            && state.phase != Phase::Ending
            && self
                .tabs
                .find(key)
                .and_then(|at| self.tabs.get(at))
                .is_none_or(|tab| tab.data.slot().load().closed)
        {
            self.voice_closed(key);
        }
        if self
            .voice_ui
            .seen
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &state))
        {
            return false;
        }
        if self.voice_ui.seen.as_ref().and_then(|s| s.key.as_ref()) != state.key.as_ref() {
            self.sync_watches();
        }
        self.voice_ui.seen = Some(state.clone());
        if let Some(r) = self.voice_ui.receipt.take() {
            let accepted = match r.action {
                Act::End => state.phase == Phase::Off,
                Act::Start => matches!(
                    state.phase,
                    Phase::Listening | Phase::Speaking | Phase::Muted
                ),
                Act::Mute => state.phase == Phase::Muted,
                Act::Unmute => {
                    matches!(state.phase, Phase::Listening | Phase::Speaking) && !state.muted
                }
                _ => false,
            };
            if accepted
                && r.attempt == state.attempt
                && (r.action == Act::End || state.key.as_ref() == Some(&r.key))
            {
                self.consume_voice_draft(&r.key, Some(r.draft));
            } else if state.attempt == r.attempt && attached(state.phase) {
                self.voice_ui.receipt = Some(r);
            }
        }
        if state.phase == Phase::Off
            && let Some(start) = self.voice_ui.next.take()
            && self
                .tabs
                .find(&start.key)
                .and_then(|at| self.tabs.get(at))
                .is_some_and(|tab| !tab.data.slot().load().closed)
        {
            self.start_voice(start, false);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_rejoin_preserves_mute_after_an_error_or_interruption() {
        let key = SessionKey::new("this machine", "session");
        let other = SessionKey::new("different machine", "session");
        for phase in [Phase::Error, Phase::Interrupted] {
            let mut state = State {
                key: Some(key.clone()),
                phase,
                muted: true,
                ..State::default()
            };
            assert!(rejoin_muted(&state, &key));
            assert!(!rejoin_muted(&state, &other));
            state.muted = false;
            assert!(!rejoin_muted(&state, &key));
        }
    }
}
