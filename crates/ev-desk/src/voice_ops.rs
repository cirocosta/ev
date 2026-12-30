//! Live Voice controls for a session in the viewer.

use std::sync::Arc;

use ev_client::room::{Attempt, Control};
use ev_draw::color::Paint;
use ev_live::{DirectoryRoute, SessionKey, SessionSnap};
use ev_protocol::voice_room::Availability;
use ev_ui::{Align, Id, Role, Sizing, Style, Ui};
use tokio::sync::oneshot;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::app::Desk;
use crate::chrome::controls;
use crate::icons::{self, Icon, Mark};
use crate::slash::VoiceChoices;
use crate::theme::{Styles, height, radius, role, space};
use crate::voice::{Phase, Sound, State, Voice};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Start,
    Mute,
    Unmute,
    Cut,
    End,
    RetryRelease(u64),
}

struct Start {
    key: SessionKey,
    shown: Arc<SessionSnap>,
    draft: Option<u64>,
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
    checking: Option<Checking>,
    // A successful move check waits for the old attempt's release.
    next: Option<Next>,
    receipt: Option<Receipt>,
    seen: Option<Arc<State>>,
    #[cfg(feature = "probe")]
    fixture_output: Option<std::path::PathBuf>,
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

fn label(phase: Phase) -> &'static str {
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

// The outstanding check belongs to the destination, not a room that may
// still be active in a different tab during a move.
#[derive(Copy, Clone)]
pub(crate) enum ComposerVoice<'a> {
    Checking(Option<&'a State>),
    Room(&'a State, Option<[f32; 5]>),
}

impl VoiceUi {
    fn pending_for(&self, key: &SessionKey) -> bool {
        self.checking.as_ref().is_some_and(|c| c.start.key == *key)
            || self.next.as_ref().is_some_and(|n| n.start.key == *key)
    }

    // The source tab may already be closed. Let the destination retry
    // just the release that is blocking its checked move.
    fn blocked_move(&self, key: &SessionKey, state: &State) -> bool {
        state.phase == Phase::Ending
            && !state.message.is_empty()
            && self
                .next
                .as_ref()
                .is_some_and(|next| next.start.key == *key && next.release == state.attempt)
    }

    /// The picker's choices: a held check for this session, even one that
    /// moves a call from elsewhere, can only be cancelled.
    pub(crate) fn choices(&self, state: &State, key: &SessionKey) -> VoiceChoices {
        if self.pending_for(key) {
            return VoiceChoices::End;
        }
        if state.key.as_ref() != Some(key) {
            return if attached(state.phase) {
                VoiceChoices::Move
            } else {
                VoiceChoices::Start
            };
        }
        match state.phase {
            Phase::Listening | Phase::Speaking | Phase::Muted => {
                if state.muted {
                    VoiceChoices::Muted
                } else if state.phase == Phase::Speaking {
                    VoiceChoices::Speaking
                } else {
                    VoiceChoices::Live
                }
            }
            Phase::Joining | Phase::Ending => VoiceChoices::End,
            Phase::Off | Phase::Interrupted | Phase::Error => VoiceChoices::Start,
        }
    }

    pub(crate) fn composer<'a>(
        &self,
        state: &'a State,
        key: &SessionKey,
        voice: Option<&Voice>,
    ) -> Option<ComposerVoice<'a>> {
        if self.pending_for(key) {
            Some(ComposerVoice::Checking(
                self.blocked_move(key, state).then_some(state),
            ))
        } else if state.key.as_ref() == Some(key) && state.phase != Phase::Off {
            let level = voice
                .filter(|_| meter_enabled(state))
                .and_then(Voice::waveform);
            Some(ComposerVoice::Room(state, level))
        } else {
            None
        }
    }
}

impl ComposerVoice<'_> {
    pub(crate) const WIDTH: f32 = 46.0;

    pub(crate) fn tinted(self) -> bool {
        !matches!(self, Self::Room(state, _) if matches!(state.phase, Phase::Ending | Phase::Interrupted | Phase::Error))
    }

    pub(crate) fn controls(
        self,
        ui: &mut Ui,
        marks: &mut Vec<Mark>,
        field: Option<Id>,
    ) -> Option<Act> {
        let (name, level, stop, icon, action) = match self {
            Self::Checking(blocked) => (
                if blocked.is_some() {
                    "Live Voice release unconfirmed"
                } else {
                    "Checking Live Voice…"
                },
                None,
                "Cancel Live Voice",
                Icon::Square,
                Some(Act::End),
            ),
            Self::Room(state, level) => {
                let (stop, icon, action) = match state.phase {
                    Phase::Joining => ("Cancel Live Voice", Icon::Square, Some(Act::End)),
                    Phase::Ending if !state.message.is_empty() => {
                        ("Retry release", Icon::Square, Some(Act::End))
                    }
                    Phase::Ending => ("End Live Voice", Icon::Square, None),
                    Phase::Interrupted | Phase::Error => {
                        ("Dismiss Live Voice", Icon::X, Some(Act::End))
                    }
                    _ => ("End Live Voice", Icon::Square, Some(Act::End)),
                };
                (label(state.phase), level, stop, icon, action)
            }
        };
        let muted = matches!(self, Self::Room(state, _) if state.muted
            && matches!(state.phase, Phase::Listening | Phase::Speaking | Phase::Muted));
        let ink = if self.tinted() {
            role::MODE_VOICE
        } else {
            role::TEXT_3
        };
        ui.group(
            Id::new("state"),
            Role::Image,
            name,
            &Style::row()
                .size(Sizing::Fixed(16.0), Sizing::Fixed(height::INLINE))
                .gap(2.0)
                .align(Align::Center, Align::Center),
            |ui| {
                // A static crossed-out microphone, because quiet bars look alike.
                if muted {
                    icons::declare(ui, marks, Id::new("muted"), Icon::MicOff, 14.0, ink);
                    return;
                }
                let bars = level.unwrap_or_default();
                for (i, h) in [4.0_f32, 7.0, 10.0, 6.0, 4.0].into_iter().enumerate() {
                    let rise = [9.0, 11.0, 10.0, 11.0, 9.0][i];
                    ui.container(
                        Id::new("bar").with(i as u64),
                        &Style::row()
                            .size(Sizing::Fixed(1.5), Sizing::Fixed(h + rise * bars[i]))
                            .radius(1.0)
                            .fill(Paint::indexed(ink)),
                        |_| {},
                    );
                }
            },
        );
        if level.is_some() && ui.presentation_visible() {
            ui.request_frame();
        }
        let id = Id::new("stop");
        let style = Style::row()
            .size(Sizing::Fixed(28.0), Sizing::Fixed(28.0))
            .radius(radius::CONTROL)
            .align(Align::Center, Align::Center);
        let mut glyph = |ui: &mut Ui| icons::declare(ui, marks, Id::new("glyph"), icon, 12.0, ink);
        if let Some(action) = action {
            let clicked = ui
                .clickable(id, Role::Button, stop, &style, |ui, _| glyph(ui))
                .clicked();
            if let Some(field) = field {
                ui.pointer_focus(id, field);
            }
            clicked.then_some(action)
        } else {
            ui.group(id, Role::Button, stop, &style, glyph);
            None
        }
    }

    pub(crate) fn recovery(self, ui: &mut Ui, styles: &Styles) -> Option<Act> {
        let (state, recovery) = match self {
            Self::Checking(None) => return None,
            Self::Checking(Some(state)) => (
                state,
                Some(("Retry release", Act::RetryRelease(state.attempt))),
            ),
            Self::Room(state, _) => (
                state,
                matches!(state.phase, Phase::Interrupted | Phase::Error)
                    .then_some(("Rejoin", Act::Start)),
            ),
        };
        if state.message.is_empty() && recovery.is_none() {
            return None;
        }
        let mut action = None;
        ui.container(
            Id::new("voice-recovery"),
            &Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S4),
            |ui| {
                let text = if state.message.is_empty() {
                    label(state.phase)
                } else {
                    &state.message
                };
                ui.label(Id::new("detail"), text, &styles.label, true);
                if let Some((title, retry)) = recovery
                    && controls::text_button(
                        ui,
                        Id::new(title),
                        title,
                        &styles.label,
                        ev_ui::Edges::xy(space::S8, space::S4),
                    )
                {
                    action = Some(retry);
                }
            },
        );
        action
    }
}

fn meter_enabled(state: &State) -> bool {
    meter_moves(state, false) && !reduce_motion()
}

fn meter_moves(state: &State, reduced: bool) -> bool {
    !reduced && !state.muted && matches!(state.phase, Phase::Speaking | Phase::Listening)
}

/// Whether the reader asked the system for less motion.
pub(crate) fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    return objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(target_os = "macos"))]
    false
}

impl Desk {
    /// Installs a fixed room publication for a window test, without opening devices.
    #[cfg(any(target_os = "macos", feature = "probe"))]
    pub fn stage_voice(&mut self, state: State) {
        self.voice = crate::voice::Voice::probe(state);
        self.cx.waker.wake();
    }

    /// Routes a scripted host’s next voice attempt to synthetic audio.
    #[cfg(feature = "probe")]
    pub fn fixture_voice_output(&mut self, output: &std::path::Path) {
        self.voice_ui.fixture_output = Some(output.to_owned());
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
                "end" | "cancel" => Act::End,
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
        self.sync_voice() || self.voice_meter_woke()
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
            && self.voice.waveform().is_some()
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
            "cut" => Act::Cut,
            _ => {
                tab.data
                    .composer
                    .say("Use /voice on, off, mute, unmute, or cut");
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
            Act::Start => {
                let data = &self.tabs.get(at).unwrap().data;
                if data.slot().load().closed {
                    return;
                }
                self.request_voice(
                    Start {
                        key: key.clone(),
                        shown: Arc::clone(data.snapshot()),
                        draft,
                    },
                    &state,
                );
                return;
            }
            Act::RetryRelease(attempt) => {
                if state.attempt == attempt && self.voice_ui.blocked_move(key, &state) {
                    self.voice.end();
                }
                return;
            }
            Act::End if self.voice_ui.pending_for(key) => {
                self.cancel_voice_start();
                self.consume_voice_draft(key, draft);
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
                let queued = self.voice.control(match action {
                    Act::Mute => Control::Mute,
                    Act::Unmute => Control::Unmute,
                    _ => Control::Interrupt,
                });
                // Interrupt takes effect locally when queued; mute waits for
                // the matching room publication.
                if action == Act::Cut {
                    if queued {
                        self.consume_voice_draft(key, draft);
                    }
                    return;
                }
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

    fn request_voice(&mut self, start: Start, state: &State) {
        // Do not restart the check or replace its route witness. The most
        // recent explicit slash submission can still be consumed on join.
        if let Some(pending) = self
            .voice_ui
            .checking
            .as_mut()
            .map(|c| &mut c.start)
            .or_else(|| self.voice_ui.next.as_mut().map(|n| &mut n.start))
            .filter(|s| s.key == start.key)
        {
            if start.draft.is_some() {
                pending.draft = start.draft;
            }
            return;
        }
        if attached(state.phase) && state.key.as_ref() == Some(&start.key) {
            if matches!(
                state.phase,
                Phase::Speaking | Phase::Muted | Phase::Listening
            ) {
                self.consume_voice_draft(&start.key, start.draft);
            }
            return;
        }
        self.cancel_voice_start();
        self.check_voice(start, state);
    }

    pub(super) fn cancel_voice_start(&mut self) {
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
                Act::Cut | Act::RetryRelease(_) => false,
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
        // A failed admission or lost media can finish in Error or
        // Interrupted after the server confirms release.
        if !attached(state.phase)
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
    fn the_meter_stands_still_when_muted_or_the_reader_wants_less_motion() {
        let live = |phase, muted| State {
            phase,
            muted,
            ..State::default()
        };
        for phase in [Phase::Listening, Phase::Speaking] {
            assert!(meter_moves(&live(phase, false), false));
            assert!(!meter_moves(&live(phase, false), true));
            assert!(!meter_moves(&live(phase, true), false));
        }
        assert!(!meter_moves(&live(Phase::Muted, true), false));
    }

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
