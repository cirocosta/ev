//! Session-targeted Live Voice controls shared by the composer and the menu.

use std::sync::Arc;

use ev_client::room::{Attempt, Control};
use ev_live::{DirectoryRoute, SessionKey, SessionSnap};
use ev_protocol::voice_room::Availability;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};
use tokio::sync::oneshot;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::app::Desk;
use crate::chrome::controls;
use crate::slash::VoiceChoices;
use crate::theme::{Styles, size, space};
use crate::voice::{Phase, Sound, State, Voice};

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

type CheckedRoom = (Attempt, DirectoryRoute);

struct Checking {
    start: Start,
    source: State,
    answer: oneshot::Receiver<Result<CheckedRoom, String>>,
    _cancel: DropGuard,
}

struct Next {
    start: Start,
    room: CheckedRoom,
    release: u64,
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
    checking: Option<Checking>,
    // A successful move check waits for the old attempt's release.
    next: Option<Next>,
    receipt: Option<Receipt>,
    seen: Option<Arc<State>>,
    #[cfg(feature = "probe")]
    fixture_output: Option<std::path::PathBuf>,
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
        if self
            .checking
            .as_ref()
            .is_some_and(|check| check.start.key == *key)
        {
            ui.container(Id::new("voice-preflight"), &row, |ui| {
                ui.label(
                    Id::new("checking"),
                    "Checking Live Voice…",
                    &styles.label,
                    false,
                );
                action = buttons(ui, styles, &[("Cancel", Act::Cancel)]);
            });
            return action;
        }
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
        // with no voice here the strip is empty: the box offers the start
        if !live_here(state, key) {
            return None;
        }
        ui.container(Id::new("live-voice"), &row, |ui| {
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
        if !state.message.is_empty() {
            detail(ui, styles, &state.message);
        }
        action
    }
}

/// Whether a voice room of this session is live in this window.
pub(crate) fn live_here(state: &State, key: &SessionKey) -> bool {
    state.key.as_ref() == Some(key) && state.phase != Phase::Off
}

/// The error detail under the strip, lined up with it rather than the pane edge.
fn detail(ui: &mut Ui, styles: &Styles, message: &str) {
    ui.container(
        Id::new("voice-detail-row"),
        &Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(size::INSET, 0.0)),
        |ui| {
            ui.label(Id::new("voice-detail"), message, &styles.label, true);
        },
    );
}

fn meter_enabled(state: &State) -> bool {
    if state.muted || !matches!(state.phase, Phase::Speaking | Phase::Listening) {
        return false;
    }
    !reduce_motion()
}

/// Whether the reader asked the system for less motion.
pub(crate) fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    return objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(target_os = "macos"))]
    false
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

    /// Runs the composer voice action with synthetic audio on a scripted host.
    #[cfg(feature = "probe")]
    pub fn fixture_voice_action(
        &mut self,
        key: &SessionKey,
        action: &str,
        output: &std::path::Path,
    ) {
        self.voice_ui.fixture_output = Some(output.to_owned());
        self.voice_action(
            key,
            match action {
                "start" => Act::Start,
                "confirm" => Act::Confirm,
                "cancel" => Act::Cancel,
                "end" => Act::End,
                _ => panic!("unknown fixture voice action"),
            },
            None,
        );
    }

    #[cfg(feature = "probe")]
    pub fn fixture_voice_state(&self) -> Arc<State> {
        self.voice.state()
    }

    pub(crate) fn wake_voice(&mut self) -> bool {
        let changed = self.sync_voice();
        #[cfg(target_os = "macos")]
        self.handle_voice_menu();
        changed || self.voice_meter_woke()
    }

    fn voice_meter_woke(&self) -> bool {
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
        // one voice for the viewer, which the main window and the menu show
        let own = key.clone();
        if self.leaves(Some(key), move |desk| desk.voice_action(&own, action, None)) {
            return;
        }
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
        let supported = cfg!(target_os = "macos");
        #[cfg(feature = "probe")]
        let supported = supported || self.voice_ui.fixture_output.is_some();
        if !supported {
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
                self.request_voice(
                    Start {
                        key: key.clone(),
                        shown,
                        draft,
                    },
                    &state,
                    action == Act::Confirm,
                );
                return;
            }
            Act::Cancel => {
                self.cancel_voice_start();
                return;
            }
            Act::End if here => {
                if state.phase != Phase::Ending {
                    self.cancel_voice_start();
                }
                self.voice.end();
            }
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

    fn request_voice(&mut self, start: Start, state: &State, confirm: bool) {
        if !confirm {
            self.cancel_voice_start();
        }
        let moving = attached(state.phase);
        if moving && state.key.as_ref() == Some(&start.key) {
            if matches!(
                state.phase,
                Phase::Speaking | Phase::Muted | Phase::Listening
            ) {
                self.consume_voice_draft(&start.key, start.draft);
            }
            return;
        }
        let start = if confirm {
            let Some(prompt) = self
                .voice_ui
                .prompt
                .take()
                .filter(|p| p.start.key == start.key && p.attempt == state.attempt)
            else {
                return;
            };
            prompt.start
        } else {
            if moving || !self.voice_ui.explained {
                let name = self.voice_name(&start.key);
                let text = if let Some(old) = state.key.as_ref().filter(|_| moving) {
                    format!(
                        "End Live Voice in {} and start in {name}?",
                        self.voice_name(old)
                    )
                } else {
                    format!(
                        "Start Live Voice in {name}? This Mac sends microphone audio to {}, which relays it to Codex. Final voice lines are saved in this session.",
                        start.key.machine
                    )
                };
                self.voice_ui.prompt = Some(Prompt {
                    start,
                    attempt: state.attempt,
                    text,
                });
                return;
            }
            self.voice_ui.prompt = None;
            start
        };
        self.voice_ui.explained = true;
        self.check_voice(start, state);
    }

    pub(super) fn cancel_voice_start(&mut self) {
        self.voice_ui.prompt = None;
        self.voice_ui.checking = None;
        self.voice_ui.next = None;
    }

    fn voice_feedback(&mut self, key: &SessionKey, reason: &str) {
        let name = self.voice_name(key);
        if let Some(tab) = self.tabs.find(key).and_then(|at| self.tabs.get_mut(at)) {
            tab.data
                .composer
                .say(format!("Live Voice in {name}: {reason}"));
        }
    }

    fn check_voice(&mut self, start: Start, state: &State) {
        let hub = self.wiring.hub();
        let Some((client, route)) = hub.voice_route(&start.key, &start.shown) else {
            self.voice_feedback(&start.key, "Connect to this session's owner first.");
            return;
        };
        let attempt = match Attempt::new(client, &start.key.id) {
            Ok(attempt) => attempt,
            Err(error) => {
                self.voice_feedback(&start.key, &error.to_string());
                return;
            }
        };
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let wake = self.cx.waker.clone();
        // Each request has its own mailbox; replacing it revokes the old reply.
        let (send, answer) = oneshot::channel();
        hub.spawn_owned(move |shutdown| async move {
            let result = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                () = shutdown.cancelled() => return,
                () = route.clone().retired() => Err("The destination owner changed. Try again.".into()),
                result = tokio::time::timeout(std::time::Duration::from_secs(8), attempt.availability()) => {
                    match result {
                        Ok(Ok(Availability::Ready)) => Ok((attempt, route)),
                        Ok(Ok(Availability::Disabled)) => Err("Enable Realtime in Settings → Defaults → Realtime on the destination owner.".into()),
                        Ok(Err(error)) => Err(error.to_string()),
                        Err(_) => Err("The destination owner did not confirm Realtime availability. Try again.".into()),
                    }
                }
            };
            if send.send(result).is_ok() {
                wake.wake();
            }
        });
        self.voice_ui.checking = Some(Checking {
            start,
            source: state.clone(),
            answer,
            _cancel: cancel.drop_guard(),
        });
    }

    fn current_destination(&self, start: &Start, route: &DirectoryRoute) -> bool {
        route.is_current()
            && self.tabs.find(&start.key).is_some()
            && self
                .wiring
                .hub()
                .voice_route(&start.key, &start.shown)
                .is_some_and(|(_, current)| current == *route)
    }

    fn finish_voice_check(&mut self, state: &State) -> bool {
        let Some(check) = &mut self.voice_ui.checking else {
            return false;
        };
        if check.source.attempt != state.attempt
            || check.source.key != state.key
            || attached(check.source.phase) != attached(state.phase)
            || (state.phase == Phase::Ending && check.source.phase != Phase::Ending)
        {
            self.voice_ui.checking = None;
            return true;
        }
        let answer = match check.answer.try_recv() {
            Ok(answer) => answer,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("Availability check cancelled.".into())
            }
        };
        let Checking { start, .. } = self.voice_ui.checking.take().unwrap();
        match answer {
            Ok(room) if self.current_destination(&start, &room.1) => {
                if attached(state.phase) {
                    self.voice_ui.next = Some(Next {
                        start,
                        room,
                        release: state.attempt,
                    });
                    self.voice.end();
                } else {
                    let muted = rejoin_muted(state, &start.key);
                    self.start_voice(start, room, muted);
                }
            }
            Ok(_) => self.voice_feedback(&start.key, "The destination owner changed. Try again."),
            Err(error) => self.voice_feedback(&start.key, &error),
        }
        true
    }

    fn start_voice(&mut self, start: Start, room: CheckedRoom, muted: bool) {
        let Start { key, draft, .. } = start;
        let wake = self.cx.waker.clone();
        let audio = Sound::Native;
        #[cfg(feature = "probe")]
        let audio = self
            .voice_ui
            .fixture_output
            .clone()
            .map_or(audio, |output| {
                Sound::CheckedFixture(ev_voice::audio::device::Config {
                    output: Some(output),
                    ..Default::default()
                })
            });
        self.voice.start_checked(
            self.wiring.hub(),
            key.clone(),
            room,
            audio,
            muted,
            move || {
                wake.wake();
            },
        );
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
            .is_some_and(|next| &next.start.key == key)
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
        if self
            .voice_ui
            .checking
            .as_ref()
            .is_some_and(|check| &check.start.key == key || check.source.key.as_ref() == Some(key))
        {
            self.voice_ui.checking = None;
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
        let checked = self.finish_voice_check(&self.voice.state());
        let state = self.voice.state();
        if self
            .voice_ui
            .seen
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &state))
        {
            return checked;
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
            && let Some(next) = self.voice_ui.next.take()
        {
            if next.release == state.attempt && self.current_destination(&next.start, &next.room.1)
            {
                self.start_voice(next.start, next.room, false);
            } else {
                self.voice_feedback(&next.start.key, "The destination owner changed. Try again.");
            }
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
