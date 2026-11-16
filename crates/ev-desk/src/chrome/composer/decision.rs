//! one approval action: control, decision acceptance, then journal settlement.

use std::fmt::Write as _;
use std::sync::Arc;

use ev_live::{
    Command, Fate, Hub, RequestError, RequestId, Requests, RowId, SessionKey, SessionSnap, Slot,
};
use ev_protocol::Approval;

use super::Composer;

#[derive(Clone)]
pub(crate) struct Target {
    row: RowId,
    approval: Arc<Approval>,
    epoch: u64,
}

impl Target {
    pub(crate) fn displayed(snap: &SessionSnap, row: RowId) -> Option<Self> {
        (!snap.closed && snap.approval_row == Some(row)).then_some(())?;
        Some(Self {
            row,
            approval: Arc::clone(snap.approval.as_ref()?),
            epoch: snap.reset_epoch,
        })
    }

    fn current(&self, snap: &SessionSnap) -> bool {
        !snap.closed && snap.approval_row == Some(self.row) && snap.reset_epoch == self.epoch
    }

    fn matches(&self, snap: &SessionSnap) -> bool {
        self.current(snap) && snap.approval.as_deref() == Some(&*self.approval)
    }

    fn same(&self, snap: &SessionSnap) -> bool {
        // Folder shares the pending Arc while its complete value is equal.
        // journal validation never rereads a long effect on a steady frame.
        self.current(snap)
            && snap
                .approval
                .as_ref()
                .is_some_and(|a| Arc::ptr_eq(a, &self.approval))
    }
}

pub(crate) fn question_current(shown: &SessionSnap, latest: &SessionSnap, row: RowId) -> bool {
    !shown.closed
        && !latest.closed
        && shown.question_row == Some(row)
        && latest.question_row == Some(row)
        && shown.reset_epoch == latest.reset_epoch
        && shown.question.is_some()
        && shown.question == latest.question
}

enum Phase {
    Claim(RequestId),
    Decide(RequestId),
    Journal,
    Uncertain,
}

pub(super) struct Pending {
    target: Option<Target>,
    approved: bool,
    phase: Phase,
    seen: u64,
    notice: Option<String>,
}

impl Pending {
    /// compatibility for callers that only record a sent request id.
    pub(super) fn sent(id: RequestId) -> Self {
        Self {
            target: None,
            approved: false,
            phase: Phase::Decide(id),
            seen: 0,
            notice: None,
        }
    }

    pub(super) fn request(&self) -> Option<RequestId> {
        match self.phase {
            Phase::Claim(id) | Phase::Decide(id) => Some(id),
            Phase::Journal | Phase::Uncertain => None,
        }
    }

    pub(super) fn note(&self) -> &'static str {
        match self.phase {
            Phase::Uncertain => "Result unknown",
            _ => "Sending",
        }
    }
}

#[derive(Default)]
pub(crate) struct Note {
    controller: Option<String>,
    status: Option<&'static str>,
    text: String,
    shared: Option<Arc<str>>,
}

impl Note {
    pub(crate) fn text(
        &mut self,
        controller: Option<&str>,
        status: Option<&'static str>,
    ) -> Option<Arc<str>> {
        if self.controller.as_deref() != controller || self.status != status {
            if self.controller.as_deref() != controller {
                self.controller = controller.map(str::to_owned);
            }
            self.status = status;
            self.text.clear();
            if let Some(controller) = controller {
                let _ = write!(
                    self.text,
                    "Answering takes control from {}",
                    super::who(controller)
                );
            }
            if let Some(status) = status {
                if !self.text.is_empty() {
                    self.text.push('\n');
                }
                self.text.push_str(status);
            }
            self.shared = (!self.text.is_empty()).then(|| Arc::from(self.text.as_str()));
        }
        self.shared.clone()
    }
}

impl Composer {
    pub(crate) fn begin_decision(
        &mut self,
        hub: &Hub,
        requests: &Requests,
        session: &SessionKey,
        slot: &Slot<SessionSnap>,
        target: Target,
        approved: bool,
    ) {
        self.observe_decision(hub, requests, session, Some(slot));
        if self.deciding.is_some() {
            return;
        }
        let (latest, generation) = slot.load_with_generation();
        if !target.matches(&latest) {
            return;
        }
        let phase = if !latest.controller.client.is_empty() && !latest.controller.ours {
            Phase::Claim(hub.request(session, Command::Claim))
        } else {
            Phase::Decide(hub.request(
                session,
                Command::Decide {
                    approval: target.approval.id.clone(),
                    approved,
                    reason: String::new(),
                },
            ))
        };
        self.error = None;
        self.deciding = Some(Pending {
            target: Some(target),
            approved,
            phase,
            seen: generation,
            notice: None,
        });
    }

    fn uncertain_decision(&mut self, pending: &mut Pending, why: Option<&RequestError>) {
        let what = if matches!(pending.phase, Phase::Claim(_)) {
            "taking control"
        } else {
            "sending the decision"
        };
        let mut notice =
            format!("The result of {what} is unknown. Waiting for the approval's journal update.");
        if let Some(why) = why {
            let _ = write!(notice, " {why}");
        }
        pending.notice = Some(notice.clone());
        self.error = Some(notice);
        pending.phase = Phase::Uncertain;
    }

    /// a departed target's late result must never error or clear a newer action.
    fn drain_decision(
        &mut self,
        hub: &Hub,
        requests: &Requests,
        session: &SessionKey,
        id: Option<RequestId>,
    ) {
        let Some(id) = id else {
            return;
        };
        match requests.fate(session, id) {
            Fate::Waiting => self.loose.push(id),
            Fate::Accepted | Fate::Failed(_) => hub.acknowledge(session, id),
            Fate::Unknown => {}
        }
    }

    /// the existing tab Slot is borrowed; no new open or visibility watch.
    pub(crate) fn observe_decision(
        &mut self,
        hub: &Hub,
        requests: &Requests,
        session: &SessionKey,
        slot: Option<&Slot<SessionSnap>>,
    ) {
        let Some(mut pending) = self.deciding.take() else {
            return;
        };
        if let Some(target) = &pending.target {
            let Some(slot) = slot else {
                self.deciding = Some(pending);
                return;
            };
            if slot.generation() != pending.seen {
                let (latest, generation) = slot.load_with_generation();
                if !target.same(&latest) {
                    if pending
                        .notice
                        .as_ref()
                        .is_some_and(|notice| self.error.as_deref() == Some(notice.as_str()))
                    {
                        self.error = None;
                    }
                    self.drain_decision(hub, requests, session, pending.request());
                    return;
                }
                pending.seen = generation;
            }
        }
        let Some(id) = pending.request() else {
            self.deciding = Some(pending);
            return;
        };
        match requests.fate(session, id) {
            Fate::Waiting => {}
            Fate::Failed(error) => {
                hub.acknowledge(session, id);
                if error.is_uncertain() {
                    self.uncertain_decision(&mut pending, Some(error));
                } else {
                    let what = if matches!(pending.phase, Phase::Claim(_)) {
                        "take control for the decision"
                    } else {
                        "send the decision"
                    };
                    self.error = Some(format!("Could not {what}: {error}"));
                    return;
                }
            }
            Fate::Unknown => self.uncertain_decision(&mut pending, None),
            Fate::Accepted => {
                hub.acknowledge(session, id);
                if matches!(pending.phase, Phase::Claim(_)) {
                    let Some(target) = &pending.target else {
                        return;
                    };
                    let Some(slot) = slot else {
                        return;
                    };
                    let (latest, generation) = slot.load_with_generation();
                    if !target.matches(&latest) {
                        return;
                    }
                    pending.seen = generation;
                    pending.phase = Phase::Decide(hub.request(
                        session,
                        Command::Decide {
                            approval: target.approval.id.clone(),
                            approved: pending.approved,
                            reason: String::new(),
                        },
                    ));
                } else if pending.target.is_some() {
                    pending.phase = Phase::Journal;
                } else {
                    return;
                }
            }
        }
        self.deciding = Some(pending);
    }

    pub(crate) fn decision_row(&self) -> Option<RowId> {
        self.deciding
            .as_ref()
            .and_then(|p| p.target.as_ref().map(|t| t.row))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn decision_waits_for_journal(&self) -> bool {
        self.deciding
            .as_ref()
            .is_some_and(|p| matches!(p.phase, Phase::Journal))
    }

    pub(crate) fn decision_note(&self) -> Option<&'static str> {
        self.deciding.as_ref().map(Pending::note)
    }
}
