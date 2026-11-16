//! A retained panel compares each send's finalized origin without rewriting tickets.

use super::{CONNECTION_WARNING, Inline, Origin, Panel, Sent, Ticket, Told, UNVERIFIED_WARNING};
use ev_live::{MemoryListWatch, MemoryScope};
use std::sync::Arc;

impl Sent {
    pub(super) fn current(&self, binding: u64) -> bool {
        !self.retired
            && ((self.binding == binding && matches!(self.origin, Origin::Live))
                || self.equivalent == Some(binding))
    }
}

impl Panel {
    pub(super) fn stop_watch(&mut self) -> Option<()> {
        let watch = self.watch.take()?;
        let connection = watch.stop_binding();
        for sent in self.sent.values_mut() {
            if sent.binding == self.binding && matches!(sent.origin, Origin::Live) {
                sent.origin = Origin::Stopped(connection.clone());
            }
        }
        if let Some(forgot) = self.forgot.as_mut() {
            if forgot.connection.is_none() {
                forgot.connection = connection;
            }
            forgot.verified = false;
        }
        self.compared = None;
        Some(())
    }

    pub(super) fn start_watch(&mut self, watch: MemoryListWatch, scope: &MemoryScope) {
        self.binding += 1;
        self.scope = Some(scope.clone());
        self.compared = None;
        self.serial += 1;
        self.inline = Inline::default();
        self.watch = Some(watch);
        self.uses = 0;
        self.busy.clear();
        if let Some(edit) = self.edit.as_mut() {
            // a new send can own this same editor; old answers keep their ticket
            edit.saving = false;
        }
    }

    pub(super) fn origin_of(&self, sent: &Sent) -> Option<Arc<ev_live::MemoryConnection>> {
        match &sent.origin {
            Origin::Stopped(connection) => connection.clone(),
            Origin::Live => self
                .watch
                .as_ref()
                .and_then(MemoryListWatch::connection)
                .and_then(Result::ok),
        }
    }

    pub(super) fn reconcile(&mut self) {
        if let Some(answer) = self.watch.as_ref().and_then(MemoryListWatch::connection) {
            self.compare(&answer.map_err(|_| ()));
        }
    }

    pub(super) fn compare(&mut self, answer: &Result<Arc<ev_live::MemoryConnection>, ()>) {
        let unchanged = match (&self.compared, answer) {
            (Some(Ok(old)), Ok(new)) => old.same_route(new),
            (Some(Err(())), Err(())) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.compared = Some(answer.clone());
        for (&ticket, sent) in &mut self.sent {
            let Origin::Stopped(origin) = &sent.origin else {
                continue;
            };
            if sent.retired {
                continue;
            }
            if let (Some(old), Ok(new)) = (origin, answer)
                && old.same_route(new)
            {
                sent.equivalent = Some(self.binding);
                continue;
            }
            sent.retired = true;
            let note = if origin.is_none() {
                Told {
                    text: "The previous memory connection stopped before dispatch; this change was not sent. Your text is kept.".into(),
                    uncertain: false,
                }
            } else if answer.is_err() {
                self.notices.unverified = true;
                Told {
                    text: UNVERIFIED_WARNING.into(),
                    uncertain: true,
                }
            } else {
                self.notices.changed = true;
                Told {
                    text: CONNECTION_WARNING.into(),
                    uncertain: true,
                }
            };
            if let Some(edit) = self.edit.as_mut().filter(|edit| edit.send == Some(ticket)) {
                edit.saving = false;
                edit.note = Some(note);
            }
        }
        // a buffered callback already ran; retirement consumes its ticket now
        self.sent.retain(|_, sent| {
            if sent.retired && sent.answer.is_some() {
                self.buffered -= 1;
                false
            } else {
                true
            }
        });
        self.busy.clear();
        self.busy.extend(
            self.sent
                .values()
                .filter(|sent| sent.current(self.binding) && !sent.id.is_empty())
                .map(|sent| Arc::clone(&sent.id)),
        );
        if let Some(forgot) = self.forgot.as_mut() {
            match (&forgot.connection, answer) {
                (Some(old), Ok(new)) if old.same_route(new) => forgot.verified = true,
                (Some(_), Ok(_)) => {
                    self.forgot = None;
                    self.notices.undo_retired = true;
                }
                _ => forgot.verified = false,
            }
        }
        self.moves += 1;
    }

    /// Mail is retained until the frame has reconciled route snapshots.
    /// This also orders a Refresh completion before an old answer in that frame.
    pub(crate) fn queue_answer(&mut self, ticket: &Ticket, answer: ev_live::MemoryDone) {
        if !Arc::ptr_eq(&ticket.incarnation, &self.incarnation) {
            return;
        }
        let Some(sent) = self.sent.get_mut(&ticket.number) else {
            return;
        };
        if sent.retired {
            self.sent.remove(&ticket.number);
        } else if sent.answer.is_none() {
            sent.answer = Some(answer);
            self.buffered += 1;
        }
    }

    /// Releases only outcomes whose origin was verified equivalent. A
    /// failed comparison retires them permanently, even after recovery.
    pub(crate) fn take_answers(&mut self) -> Vec<String> {
        self.reconcile();
        if self.buffered == 0 {
            return Vec::new();
        }
        let ready: Vec<_> = self
            .sent
            .iter_mut()
            .filter_map(|(&number, sent)| {
                if sent.current(self.binding) {
                    sent.answer.take().map(|answer| {
                        (
                            Ticket {
                                incarnation: Arc::clone(&self.incarnation),
                                number,
                            },
                            answer,
                        )
                    })
                } else {
                    None
                }
            })
            .collect();
        self.buffered -= ready.len();
        let scope = match self.scope {
            Some(MemoryScope::Session(_)) => "this session",
            Some(MemoryScope::Project { .. }) => "this project",
            Some(MemoryScope::Machine(_)) | None => "this machine",
        };
        ready
            .into_iter()
            .filter_map(|(ticket, answer)| self.answered(&ticket, answer, scope))
            .collect()
    }
}
