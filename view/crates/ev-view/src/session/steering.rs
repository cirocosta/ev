//! Calls that need control: sending, stopping, answering, closing. They
//! run one at a time, in the order the reader made them, on one worker
//! that claims control first when the call says so.

use ev_client::Client;
use gpui::{Context, Task};

use super::SessionView;
use crate::cards;
use crate::composer::{self, Control};

/// What the view knows of control, and the calls that need it.
pub(super) struct Steering {
    /// The client that controls the session, as the server last said.
    pub(super) controller: String,
    /// Counts the frames that named a controller.
    pub(super) frames: u64,
    /// The turn this viewer asked to stop, until it ends.
    pub(super) stopping: Option<String>,
    /// The approval this viewer answered, until the decision arrives.
    pub(super) deciding: Option<String>,
    pub(super) discarding: std::collections::HashSet<String>,
    jobs: async_channel::Sender<Job>,
    _worker: Task<()>,
}

impl Steering {
    pub(super) fn new(client: Client, session: String, cx: &mut Context<SessionView>) -> Self {
        let (jobs, rx) = async_channel::unbounded();
        Self {
            controller: String::new(),
            frames: 0,
            stopping: None,
            deciding: None,
            discarding: std::collections::HashSet::default(),
            jobs,
            _worker: SessionView::worker(rx, client, session, cx),
        }
    }

    /// Notes a frame that names the controller.
    pub(super) fn set_controller(&mut self, controller: String) {
        self.controller = controller;
        self.frames += 1;
    }

    /// Forgets the stop once its turn ended, and the decision once its
    /// approval no longer waits.
    pub(super) fn settle(&mut self, state: &ev_protocol::State) {
        if self.stopping.is_some() && self.stopping != state.turn {
            self.stopping = None;
        }
        if self.deciding.is_some()
            && self.deciding.as_ref() != state.approval.as_ref().map(|a| &a.id)
        {
            self.deciding = None;
        }
    }

    /// Notes a refusal: another client took control, which it did not name.
    pub(super) fn taken(&mut self) {
        self.controller = UNKNOWN.into();
    }
}

type Call = Box<dyn FnOnce(&Client, &str) -> Outcome + Send>;
type Done = Box<dyn FnOnce(&mut SessionView, Outcome, &mut Context<SessionView>)>;
pub(super) type Outcome = Result<(), ev_client::Error>;

/// A call that needs control and what to do with its result.
struct Job {
    claim: bool,
    call: Call,
    done: Done,
}

/// The controller after a refusal named none: another client has it.
const UNKNOWN: &str = "?";

impl SessionView {
    /// Who has control: this viewer, nobody, or another client.
    pub(super) fn control(&self) -> Control {
        Control::of(&self.steering.controller, self.client.id())
    }

    /// Who has control, as the reader reads it, when another client has
    /// it: an action here takes control first.
    pub(super) fn takes(&self) -> Option<&'static str> {
        match self.control() {
            Control::Other(client) => Some(composer::who(&client)),
            Control::Mine | Control::Free => None,
        }
    }

    /// Queues a call that needs control. Calls run one at a time, in the
    /// order the reader made them, each claiming first when `claim` says.
    pub(super) fn run(
        &mut self,
        claim: bool,
        call: impl FnOnce(&Client, &str) -> Outcome + Send + 'static,
        done: impl FnOnce(&mut Self, Outcome, &mut Context<Self>) + 'static,
    ) {
        let job = Job {
            claim,
            call: Box::new(call),
            done: Box::new(done),
        };
        let _ = self.steering.jobs.try_send(job);
    }

    /// Takes queued calls in order and applies each result.
    fn worker(
        rx: async_channel::Receiver<Job>,
        client: Client,
        session: String,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(job) = rx.recv().await {
                let Ok(frames) = this.read_with(cx, |view, _| view.steering.frames) else {
                    return;
                };
                let (client, session) = (client.clone(), session.clone());
                let Job { claim, call, done } = job;
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        if claim {
                            client.claim(&session)?;
                        }
                        call(&client, &session)
                    })
                    .await;
                let applied = this.update(cx, |view, cx| {
                    // a control frame names the controller; without one
                    // since the call started, a call that took control,
                    // or found nobody with it, leaves this viewer in control.
                    if result.is_ok()
                        && view.steering.frames == frames
                        && (claim || view.steering.controller.is_empty())
                    {
                        view.steering.controller = view.client.id().to_string();
                    }
                    done(view, result, cx);
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
        })
    }

    pub(super) fn failed(&mut self, what: &str, err: &ev_client::Error) {
        self.notice = Some(if err.code() == Some("not_controller") {
            self.steering.taken();
            format!("Could not {what}: another client took control first")
        } else {
            format!("Could not {what}: {err}")
        });
    }

    /// Esc in the box stops the running turn, but never takes control.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) {
        // Esc leaves an overlay first; a second Esc stops the turn.
        if self.close_overlay(cx) {
            return;
        }
        if self.transcript.state.turn.is_none() {
            return;
        }
        if let Some(who) = self.takes() {
            self.notice = Some(has_control(
                who,
                "Use Take control and stop to stop the turn.",
            ));
            cx.notify();
            return;
        }
        self.interrupt(cx);
    }

    /// Stops the running turn, taking control first when another client
    /// has it; the button that calls this says so.
    pub fn interrupt(&mut self, cx: &mut Context<Self>) {
        self.interrupt_draft(None, cx);
    }

    pub(super) fn interrupt_draft(&mut self, draft: Option<u64>, cx: &mut Context<Self>) {
        if !self.transcript.state.can_stop() {
            return;
        }
        let turn = self.transcript.state.turn.clone().unwrap_or_default();
        self.steering.stopping = Some(turn.clone());
        self.notice = None;
        let claim = self.takes().is_some();
        self.run_draft(
            claim,
            draft,
            move |client, session| client.interrupt(session, &turn),
            |view, result, _| {
                if let Err(err) = result {
                    view.steering.stopping = None;
                    view.failed("stop the turn", &err);
                }
            },
        );
        cx.notify();
    }

    /// Answers an approval, taking control first when another client has
    /// it; the row that calls this says so.
    pub fn decide(&mut self, approval: String, approved: bool, cx: &mut Context<Self>) {
        self.steering.deciding = Some(approval.clone());
        self.notice = None;
        let decision = ev_protocol::Decision {
            approval,
            approved,
            reason: String::new(),
        };
        let claim = self.takes().is_some();
        self.run(
            claim,
            move |client, session| client.decide(session, &decision),
            |view, result, _| {
                if let Err(err) = result {
                    view.steering.deciding = None;
                    view.failed("answer the approval", &err);
                }
            },
        );
        cx.notify();
    }

    pub(super) fn close(&mut self, claim: bool, draft: Option<u64>) {
        if self.transcript.state.closed {
            self.notice = Some("This session is closed".into());
            return;
        }
        self.run_draft(claim, draft, ev_client::Client::close, |view, result, _| {
            if let Err(err) = result {
                view.failed("close the session", &err);
            }
        });
    }
}

/// Says who has control, then what the reader can do about it.
pub(super) fn has_control(who: &str, then: &str) -> String {
    format!("{} has control. {then}", cards::capitalize(who))
}
