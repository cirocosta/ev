//! One dictation at a time: hotkey in, ev transcription, keystrokes out.
use crate::{hotkey::Gesture, log, overlay, status::Status, sys, typist::Typist};
use ev_voice::dictate::{Session, Update};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{Receiver, Sender},
};

#[derive(Clone, Copy)]
struct Policy {
    enabled: &'static AtomicBool,
    epoch: &'static AtomicU64,
}

impl Policy {
    fn allows(self, epoch: u64) -> bool {
        self.enabled.load(Ordering::SeqCst) && self.epoch.load(Ordering::SeqCst) == epoch
    }
}

// configuration executes later on the session worker, after Start admission.
// an admitted synchronous call cannot be interrupted; discard its result if
// the setting changed before it returned.
fn configure_for_attempt<T>(
    policy: Policy,
    epoch: u64,
    configure: impl FnOnce() -> Result<T, ev_voice::Error>,
) -> Result<T, ev_voice::Error> {
    if !policy.allows(epoch) {
        return Err("dictation was disabled".into());
    }
    let configured = configure()?;
    if !policy.allows(epoch) {
        return Err("dictation was disabled".into());
    }
    Ok(configured)
}

type PreviewSlot = Arc<Mutex<Option<String>>>;

// one pending transcript plus the actor's in-flight revision. Scalar lifecycle
// messages remain FIFO on the existing channel; this is not a bounded mailbox.
fn send_update(
    outbox: &Sender<Msg>,
    generation: u64,
    latest: &PreviewSlot,
    policy: Policy,
    epoch: u64,
    update: Update,
) {
    send_update_with(
        outbox,
        generation,
        latest,
        policy,
        epoch,
        update,
        overlay::session_update,
    );
}

fn send_update_with(
    outbox: &Sender<Msg>,
    generation: u64,
    latest: &PreviewSlot,
    policy: Policy,
    epoch: u64,
    update: Update,
    publish: impl FnOnce(u64, &Update),
) {
    if matches!(update, Update::Level(_)) {
        return;
    }
    let permitted = policy.allows(epoch);
    if let Update::Preview(text) = update {
        if permitted {
            let needs_hint = latest.lock().unwrap().replace(text).is_none();
            if needs_hint {
                let _ = outbox.send(Msg::Preview {
                    generation,
                    latest: latest.clone(),
                });
            }
        }
        return;
    }
    // lifecycle may bypass the slow typist, but never the attempt's policy.
    if permitted {
        publish(generation, &update);
    }
    let _ = outbox.send(Msg::Session { generation, update });
}

pub enum Msg {
    Hotkey {
        gesture: Gesture,
        epoch: u64,
    },
    Preview {
        generation: u64,
        latest: PreviewSlot,
    },
    Session {
        generation: u64,
        update: Update,
    },
    /// A session's thread is gone, so ev's one-dictation lease is free.
    SessionEnded {
        generation: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the microphone to open.
    Starting,
    Recording,
    /// Released; waiting for the final transcript.
    Finishing,
    /// Cancelled; waiting for the session's thread to exit.
    Abandoned,
}

struct Dictation {
    generation: u64,
    epoch: u64,
    phase: Phase,
    /// The app that had focus at the press; text goes nowhere else.
    target_pid: Option<i32>,
    reported_error: bool,
    /// Dropping the session cancels it; `None` once abandoned.
    session: Option<Session>,
}

impl Dictation {
    fn abandon(&mut self) {
        self.session = None;
        self.phase = Phase::Abandoned;
    }
}

/// Sends `SessionEnded` when ev drops the update callback, which happens
/// after its thread releases the lease, even if that thread panics.
struct EndNotice {
    outbox: Sender<Msg>,
    generation: u64,
}

impl Drop for EndNotice {
    fn drop(&mut self) {
        let generation = self.generation;
        let _ = self.outbox.send(Msg::SessionEnded { generation });
    }
}

pub struct Coordinator<S> {
    policy: Policy,
    outbox: Sender<Msg>,
    show: S,
    typist: Typist,
    current: Option<Dictation>,
    generation: u64,
}

/// Serves hotkey gestures and session updates for the life of the process.
pub fn run(inbox: Receiver<Msg>, outbox: Sender<Msg>, show: impl Fn(u64, Status)) {
    let mut coordinator = Coordinator {
        policy: Policy {
            enabled: &crate::ENABLED,
            epoch: &crate::EPOCH,
        },
        outbox,
        show,
        typist: Typist::new(),
        current: None,
        generation: 0,
    };
    for msg in inbox {
        coordinator.on_message(msg);
    }
}

impl<S: Fn(u64, Status)> Coordinator<S> {
    fn on_message(&mut self, msg: Msg) {
        match msg {
            Msg::Hotkey {
                gesture: Gesture::Start,
                epoch,
            } => self.start(epoch),
            Msg::Hotkey {
                gesture: Gesture::Finish,
                ..
            } => self.finish(),
            Msg::Hotkey {
                gesture: Gesture::Cancel,
                ..
            } => self.cancel(),
            Msg::Preview { generation, latest } => {
                let text = latest.lock().unwrap().take();
                if let Some(text) = text {
                    self.on_update(generation, Update::Preview(text));
                }
            }
            Msg::Session { generation, update } => self.on_update(generation, update),
            Msg::SessionEnded { generation } => self.on_ended(generation),
        }
    }

    fn start(&mut self, epoch: u64) {
        self.start_with(epoch, crate::config::configure, sys::focused_pid);
    }

    fn start_with(
        &mut self,
        epoch: u64,
        configure: impl FnOnce() -> Result<ev_voice::dictate::Config, ev_voice::Error> + Send + 'static,
        focused_pid: impl FnOnce() -> Option<i32>,
    ) {
        if !self.policy.allows(epoch) || self.current.is_some() {
            return;
        }
        self.generation += 1;
        self.typist.reset();
        let notice = EndNotice {
            outbox: self.outbox.clone(),
            generation: self.generation,
        };
        let generation = self.generation;
        let policy = self.policy;
        let latest = Arc::new(Mutex::new(None));
        (self.show)(generation, Status::Starting);
        let session = Session::start_with_waveform(
            move || configure_for_attempt(policy, epoch, configure),
            move |update| {
                send_update(
                    &notice.outbox,
                    notice.generation,
                    &latest,
                    policy,
                    epoch,
                    update,
                );
            },
            move |peaks| {
                if policy.allows(epoch) {
                    overlay::waveform(generation, peaks);
                }
            },
        );
        match session {
            Ok(session) => {
                self.current = Some(Dictation {
                    generation: self.generation,
                    epoch,
                    phase: Phase::Starting,
                    target_pid: focused_pid(),
                    reported_error: false,
                    session: Some(session),
                });
            }
            Err(error) => self.fail(&error.to_string()),
        }
    }

    // a partially posted edit can leave the typist's ledger behind the field.
    // policy revocation leaves that text in place; rollback could delete the
    // wrong span. Explicit Escape still erases a stable, focused span.
    fn abandon_revoked(&mut self) -> bool {
        let Some(dictation) = self.current.as_mut() else {
            return false;
        };
        if self.policy.allows(dictation.epoch) {
            return false;
        }
        if dictation.phase != Phase::Abandoned {
            dictation.abandon();
            (self.show)(self.generation, Status::Idle);
        }
        true
    }

    fn finish(&mut self) {
        if self.abandon_revoked() {
            return;
        }
        let Some(dictation) = self.current.as_mut() else {
            return;
        };
        match dictation.phase {
            // released before the microphone opened: nothing to keep.
            Phase::Starting => {
                dictation.abandon();
                (self.show)(self.generation, Status::Idle);
            }
            Phase::Recording => {
                dictation.phase = Phase::Finishing;
                if let Some(session) = &dictation.session {
                    session.finish();
                }
            }
            Phase::Finishing | Phase::Abandoned => {}
        }
    }

    fn cancel(&mut self) {
        if self.abandon_revoked() {
            return;
        }
        let Some(dictation) = self.current.as_mut() else {
            return;
        };
        if dictation.phase == Phase::Abandoned {
            return;
        }
        dictation.abandon();
        (self.show)(self.generation, Status::Idle);
        if still_focused(dictation.target_pid) {
            self.typist
                .erase(dictation.target_pid, || self.policy.allows(dictation.epoch));
        }
    }

    fn on_update(&mut self, generation: u64, update: Update) {
        if !self.current.as_ref().is_some_and(|dictation| {
            dictation.generation == generation && dictation.phase != Phase::Abandoned
        }) || self.abandon_revoked()
        {
            return;
        }
        let dictation = self.current.as_mut().expect("matching active session");
        trace(&update);
        match update {
            Update::Ready if dictation.phase == Phase::Starting => {
                dictation.phase = Phase::Recording;
                (self.show)(self.generation, Status::Listening);
            }
            // also sent when ev reaches its recording time limit.
            Update::Finishing => {
                dictation.phase = Phase::Finishing;
                (self.show)(self.generation, Status::Transcribing);
            }
            Update::Preview(transcript) | Update::Final(transcript) => {
                let applied = still_focused(dictation.target_pid)
                    && self.typist.show(&transcript, dictation.target_pid, || {
                        self.policy.allows(dictation.epoch)
                    });
                // also catch revocation during the final admitted key post.
                if !self.policy.allows(dictation.epoch) {
                    dictation.abandon();
                    (self.show)(self.generation, Status::Idle);
                } else if !applied {
                    dictation.abandon();
                    dictation.reported_error = true;
                    self.fail("focus moved to another app; dictation stopped");
                }
            }
            Update::Error(error) => {
                dictation.reported_error = true;
                self.fail(&error);
            }
            Update::Stopped => {
                let typed = self.typist.on_screen().chars().count();
                log::write(&format!("dictation stopped; {typed} chars"));
                if !dictation.reported_error {
                    (self.show)(self.generation, Status::Idle);
                }
            }
            Update::Ready | Update::Level(_) => {}
        }
    }

    fn on_ended(&mut self, generation: u64) {
        if self
            .current
            .as_ref()
            .is_some_and(|dictation| dictation.generation == generation)
        {
            // Also hide if a worker exits without a Stopped update. Keep an
            // error visible for its own bounded notice period.
            if !self
                .current
                .as_ref()
                .expect("matching session")
                .reported_error
            {
                (self.show)(self.generation, Status::Idle);
            }
            self.current = None;
        }
    }

    fn fail(&self, error: &str) {
        log::write(&format!("error: {error}"));
        (self.show)(self.generation, Status::Error(error.into()));
    }
}

/// Logs update kinds and lengths; transcripts never reach the log.
fn trace(update: &Update) {
    if !log::debug_enabled() {
        return;
    }
    let message = match update {
        Update::Preview(transcript) => format!("preview len={}", transcript.len()),
        Update::Final(transcript) => format!("final len={}", transcript.len()),
        Update::Level(level) if *level > 0.05 => "level loud".into(),
        Update::Level(_) => return,
        other => format!("{other:?}"),
    };
    log::write(&message);
}

/// Unknown focus cannot authorize editing a globally focused field.
fn still_focused(target_pid: Option<i32>) -> bool {
    target_pid.is_some() && target_pid == sys::focused_pid()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn coordinator(
        statuses: &RefCell<Vec<Status>>,
        phase: Phase,
    ) -> Coordinator<impl Fn(u64, Status) + '_> {
        static ENABLED: AtomicBool = AtomicBool::new(true);
        static EPOCH: AtomicU64 = AtomicU64::new(0);
        let (outbox, _) = std::sync::mpsc::channel();
        Coordinator {
            policy: Policy {
                enabled: &ENABLED,
                epoch: &EPOCH,
            },
            outbox,
            show: |_, status| statuses.borrow_mut().push(status),
            typist: Typist::new(),
            current: Some(Dictation {
                generation: 7,
                epoch: 0,
                phase,
                target_pid: None,
                reported_error: false,
                session: None,
            }),
            generation: 7,
        }
    }

    #[test]
    fn unknown_focus_abandons_typing_and_ignores_later_updates() {
        let statuses = RefCell::new(Vec::new());
        let mut coordinator = coordinator(&statuses, Phase::Recording);
        coordinator.on_update(7, Update::Preview("do not type".into()));
        assert!(matches!(
            coordinator.current.as_ref().unwrap().phase,
            Phase::Abandoned
        ));
        assert_eq!(coordinator.typist.on_screen(), "");
        coordinator.on_update(7, Update::Final("also ignored".into()));
        coordinator.cancel();
        coordinator.on_ended(7);
        assert_eq!(
            *statuses.borrow(),
            vec![Status::Error(
                "focus moved to another app; dictation stopped".into()
            )]
        );
        assert!(coordinator.current.is_none());
    }

    #[test]
    fn recording_transitions_ignore_stale_and_level_updates() {
        let statuses = RefCell::new(Vec::new());
        let mut coordinator = coordinator(&statuses, Phase::Starting);
        coordinator.on_update(7, Update::Level(0.2));
        coordinator.on_update(7, Update::Ready);
        coordinator.on_update(6, Update::Level(0.3));
        coordinator.on_update(7, Update::Level(0.4));
        coordinator.on_update(7, Update::Finishing);
        coordinator.on_update(7, Update::Level(0.5));
        assert_eq!(
            *statuses.borrow(),
            vec![Status::Listening, Status::Transcribing]
        );
    }

    #[test]
    fn cancel_ignores_late_readiness_and_levels() {
        let statuses = RefCell::new(Vec::new());
        let mut coordinator = coordinator(&statuses, Phase::Starting);
        coordinator.finish();
        coordinator.on_update(7, Update::Ready);
        coordinator.on_update(7, Update::Level(1.0));
        assert_eq!(*statuses.borrow(), vec![Status::Idle]);
    }

    #[test]
    fn unexpected_session_end_clears_visible_state_but_not_a_new_session() {
        let statuses = RefCell::new(Vec::new());
        let mut coordinator = coordinator(&statuses, Phase::Recording);
        coordinator.on_ended(6);
        assert!(statuses.borrow().is_empty());
        assert!(coordinator.current.is_some());
        coordinator.on_ended(7);
        assert_eq!(*statuses.borrow(), vec![Status::Idle]);
        assert!(coordinator.current.is_none());
    }

    #[test]
    fn error_stops_waveform_and_preserves_the_bounded_notice() {
        let statuses = RefCell::new(Vec::new());
        let mut coordinator = coordinator(&statuses, Phase::Recording);
        coordinator.on_update(7, Update::Error("test error".into()));
        coordinator.on_update(7, Update::Level(1.0));
        coordinator.on_update(7, Update::Stopped);
        coordinator.on_ended(7);
        assert_eq!(*statuses.borrow(), vec![Status::Error("test error".into())]);
    }
}

#[cfg(test)]
mod cancellation_tests;
