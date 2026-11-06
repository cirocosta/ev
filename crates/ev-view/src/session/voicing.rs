//! The voice in a session: starting, muting, and ending it from the box,
//! the keys and the menu, its bar, the lines spoken as they come, and the
//! status of the work it delegated.

use ev_client::{REQUEST_DONE, REQUEST_FAILED, REQUEST_RUNNING, VOICE_MUTED, VoiceLine};

use ev_gui::{AnyElement, Context, Entity, Subscription};

use super::SessionView;
use crate::voice::{self, Target, Voice, VoiceEvent};

/// The voice as the box's commands see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    Off,
    Live,
    Muted,
}

impl SessionView {
    /// Follows the window's voice, if it has one: its changes redraw the
    /// view, and its final lines join the transcript.
    pub(super) fn voice_events(
        cx: &mut Context<Self>,
    ) -> Option<(Entity<Voice>, [Subscription; 2])> {
        let hub = voice::hub(cx)?;
        let subscriptions = [
            cx.observe(&hub, |view, _, cx| view.voice_changed(cx)),
            cx.subscribe(&hub, |view, _, e: &VoiceEvent, cx| {
                if let VoiceEvent::Accepted {
                    session,
                    draft,
                    accepted,
                } = e
                    && *session == view.id
                    && view.submitting == Some(*draft)
                {
                    view.finish_draft(Some(*draft), *accepted, cx);
                    cx.notify();
                }
                if let VoiceEvent::Spoken {
                    session,
                    role,
                    text,
                } = e
                    && *session == view.id
                {
                    view.spoken(role, text, cx);
                }
            }),
        ];
        Some((hub, subscriptions))
    }

    pub(super) fn hub(&self) -> Option<&Entity<Voice>> {
        self.voice.as_ref().map(|(hub, _)| hub)
    }

    /// Where the voice stands on this session.
    pub(super) fn voice_here(&self, cx: &ev_gui::App) -> Here {
        let Some(hub) = self.hub() else {
            return Here::Off;
        };
        match hub.read(cx).on(&self.id) {
            Some(s) if s.status == VOICE_MUTED => Here::Muted,
            Some(s) if s.attached() => Here::Live,
            _ => Here::Off,
        }
    }

    /// Takes the lines being spoken here and the status of the work the
    /// voice delegated, when they changed.
    fn voice_changed(&mut self, cx: &mut Context<Self>) {
        if self.dictation.is_some()
            && self
                .voice
                .as_ref()
                .is_some_and(|(hub, _)| hub.read(cx).state.attached())
        {
            self.cancel_dictation(cx);
        }
        let Some(hub) = self.hub().cloned() else {
            return;
        };
        let voice = hub.read(cx);
        let here = voice.on(&self.id).is_some();
        // a delegation that stopped being reported keeps its last status.
        let requests = &voice.requests;
        let reported = here
            && !requests.is_empty()
            && (requests.len() != self.voice_requests.len()
                || requests
                    .iter()
                    .any(|(input, r)| self.voice_requests.get(input) != Some(&r.status)));
        if reported {
            self.voice_requests = requests
                .iter()
                .map(|(input, r)| (input.clone(), r.status.clone()))
                .collect();
            self.relayout(false);
            self.mark_latest_unseen();
        }
        let lines: &[VoiceLine] = if here { &voice.lines } else { &[] };
        if lines != self.voice_lines.as_slice() {
            self.voice_lines = lines.to_vec();
            self.revoice();
            self.mark_latest_unseen();
        }
        // the chips of /voice follow where it stands.
        if self.slash.items.is_some() {
            self.suggest(cx);
        }
        cx.notify();
    }

    /// A final line spoken here: it shows at once, and the utterance the
    /// log records takes its place.
    pub(super) fn spoken(&mut self, role: &str, text: &str, cx: &mut Context<Self>) {
        let from = self.transcript.entries.len().saturating_sub(1);
        let stream = super::rows::stream_key(&self.transcript);
        self.transcript
            .spoken(chrono::Utc::now().fixed_offset(), role, text);
        self.carry_stream_folds(stream);
        self.relayout_from(false, from);
        self.mark_latest_unseen();
        cx.notify();
    }

    /// Runs `/voice`: with nothing after it, starts the voice here; `off`
    /// ends it, `mute` and `unmute` mute the microphone.
    pub(super) fn voice_command(
        &mut self,
        arg: Option<&str>,
        claim: bool,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.hub().cloned() else {
            self.finish_draft(draft, false, cx);
            return;
        };
        if hub.read(cx).busy {
            self.finish_draft(draft, false, cx);
            return;
        }
        let here = self.voice_here(cx);
        match (arg.map(str::trim).unwrap_or_default(), here) {
            ("" | "on", Here::Off) => {
                self.start_voice(claim, draft, cx);
                return;
            }
            ("" | "on", _) => {
                self.notice = Some("Voice is live here; /voice off ends it".into());
            }
            ("off" | "end" | "mute" | "unmute", Here::Off) => {
                self.notice = Some("Voice is not on in this session".into());
            }
            ("off" | "end", _) => {
                if draft.is_some() {
                    self.submitting = draft;
                }
                hub.update(cx, |v, cx| v.stop_draft(draft, cx));
                return;
            }
            (action @ ("mute" | "unmute"), _) => {
                if draft.is_some() {
                    self.submitting = draft;
                }
                hub.update(cx, |v, cx| v.mute_draft(action == "mute", draft, cx));
                return;
            }
            (other, _) => {
                self.notice = Some(format!("Unknown voice action {other:?}"));
            }
        }
        self.finish_draft(draft, false, cx);
        cx.notify();
    }

    /// Starts the voice here, or ends it when it is here. When another
    /// client has control, a second press takes control and starts it.
    pub fn toggle_voice(&mut self, cx: &mut Context<Self>) {
        if self.feed_search.is_some() {
            return;
        }
        if self.dictation.is_some() {
            return;
        }
        if self.voice_here(cx) != Here::Off {
            if let Some(hub) = self.hub().cloned() {
                hub.update(cx, Voice::stop);
            }
            return;
        }
        let again = super::Confirm::Run {
            command: crate::commands::Command::Voice,
            value: None,
            composer: false,
        };
        match self.takes() {
            Some(who) if self.confirm.as_ref() != Some(&again) => {
                self.confirm = Some(again);
                self.notice = Some(super::steering::has_control(
                    who,
                    &crate::shortcuts::hints::takeover(
                        "app.voice",
                        "start voice",
                        "Use Voice again",
                        cx,
                    ),
                ));
                cx.notify();
            }
            takes => {
                let claim = takes.is_some();
                self.confirm = None;
                self.notice = None;
                self.start_voice(claim, None, cx);
            }
        }
    }

    /// Starts the voice here; with `claim`, takes control first, since
    /// the voice sends what the reader asks as this viewer.
    fn start_voice(&mut self, claim: bool, draft: Option<u64>, cx: &mut Context<Self>) {
        if self.dictation.is_some() {
            self.finish_draft(draft, false, cx);
            return;
        }
        let Some(hub) = self.hub().cloned() else {
            return;
        };
        if hub.read(cx).busy {
            self.finish_draft(draft, false, cx);
            return;
        }
        if self.transcript.state.closed {
            self.finish_draft(draft, false, cx);
            self.notice = Some("This session is closed".into());
            cx.notify();
            return;
        }
        let target = self.voice_target();
        if draft.is_some() {
            self.submitting = draft;
        }
        if !claim {
            hub.update(cx, |v, cx| {
                if draft.is_some() {
                    v.start_draft(target, draft, cx);
                } else {
                    v.start(target, cx);
                }
            });
            return;
        }
        self.run(
            true,
            |_, _| Ok(()),
            move |view, result, cx| match result {
                Ok(()) if view.dictation.is_none() && !hub.read(cx).busy => {
                    hub.update(cx, |v, cx| v.start_draft(target, draft, cx));
                }
                Ok(()) => view.finish_draft(draft, false, cx),
                Err(err) => {
                    view.finish_draft(draft, false, cx);
                    view.failed("take control for voice", &err);
                }
            },
        );
        cx.notify();
    }

    fn voice_target(&self) -> Target {
        Target {
            machine: self.machine.clone(),
            session: self.id.clone(),
            client: self.client.clone(),
        }
    }

    /// The voice's bar over the box, while it is on this session or failed
    /// there.
    pub(super) fn voice_bar(&self, view: &Entity<Self>, cx: &ev_gui::App) -> Option<AnyElement> {
        let hub = self.hub()?;
        let retry = {
            let view = view.clone();
            Box::new(move |cx: &mut ev_gui::App| view.update(cx, super::SessionView::toggle_voice))
        };
        let bar = voice::bar(
            voice::Bar {
                hub,
                machine: &self.machine,
                session: &self.id,
                retry,
            },
            cx,
        );
        if bar.is_none() {
            hub.read(cx).meter.read(cx).slot.set(None);
        }
        bar
    }

    /// How far the work of a voice delegation is: how the turn that took
    /// it ended, else what the voice last said of it, else that it runs or
    /// waits.
    pub(super) fn delegation(&self, input: &str) -> Option<&str> {
        let live = self.voice_requests.get(input).map(String::as_str);
        if live.is_none() && !self.transcript.voice.contains_key(input) {
            return None;
        }
        let turn = self.delivering(input);
        Some(match turn.and_then(|t| t.end.as_ref()) {
            Some((_, end)) if end.status == ev_protocol::TURN_DONE => REQUEST_DONE,
            Some(_) => REQUEST_FAILED,
            None => live.unwrap_or(if turn.is_some() {
                REQUEST_RUNNING
            } else {
                ev_client::REQUEST_SENT
            }),
        })
    }

    /// A prompt that a voice delegated carries a mark under it.
    pub(super) fn voice_shape(&self, row: super::Row) -> u64 {
        let super::Row::Item(entry, item) = row else {
            return 0;
        };
        match self.transcript.item(entry, item) {
            Some(ev_protocol::Item::User { input, .. }) if !input.is_empty() => {
                let voiced = self.voice_requests.contains_key(input)
                    || self.transcript.voice.contains_key(input);
                u64::from(voiced) << 48
            }
            _ => 0,
        }
    }

    /// The turn that delivered `input`.
    fn delivering(&self, input: &str) -> Option<&ev_protocol::Turn> {
        self.transcript.turns().find(|turn| {
            turn.items
                .iter()
                .any(|item| matches!(item, ev_protocol::Item::User { input: i, .. } if i == input))
        })
    }

    /// The inspector's voice line, while the voice is on this session.
    pub(super) fn voice_line(&self, cx: &ev_gui::App) -> Option<AnyElement> {
        let hub = self.hub()?;
        let voice = hub.read(cx);
        let state = voice.on(&self.id)?;
        state
            .attached()
            .then(|| voice::inspector_line(hub, state.status == VOICE_MUTED))
    }
}
