//! Calls that steer the session: sending, stopping, answering, closing.
//! They run one at a time, in the order the reader made them, on one
//! worker.

use ev_client::Client;
use ev_gui::{Context, Task};

use super::SessionView;

/// The calls this viewer made that have yet to settle.
pub(super) struct Steering {
    /// The turn this viewer asked to stop, until it ends.
    pub(super) stopping: Option<String>,
    /// The approval this viewer answered, until the decision arrives.
    pub(super) deciding: Option<String>,
    pub(super) discarding: std::collections::HashSet<String>,
    jobs: async_channel::Sender<Job>,
    _worker: Task<()>,
}

impl Steering {
    pub(super) fn new(cx: &mut Context<SessionView>) -> Self {
        let (jobs, rx) = async_channel::unbounded();
        Self {
            stopping: None,
            deciding: None,
            discarding: std::collections::HashSet::default(),
            jobs,
            _worker: SessionView::worker(rx, cx),
        }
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
}

type Call = Box<dyn FnOnce(&Client, &str) -> Outcome + Send>;
type Done = Box<dyn FnOnce(&mut SessionView, Outcome, &mut Context<SessionView>)>;
pub(super) type Outcome = Result<(), ev_client::Error>;

/// A call and what to do with its result.
struct Job {
    call: Call,
    done: Done,
}

impl SessionView {
    /// Queues a call. Calls run one at a time, in the order the reader
    /// made them.
    pub(super) fn run(
        &mut self,
        call: impl FnOnce(&Client, &str) -> Outcome + Send + 'static,
        done: impl FnOnce(&mut Self, Outcome, &mut Context<Self>) + 'static,
    ) {
        if self.showcase.offline() {
            return;
        }
        let job = Job {
            call: Box::new(call),
            done: Box::new(done),
        };
        let _ = self.steering.jobs.try_send(job);
    }

    /// Takes queued calls in order and applies each result.
    fn worker(rx: async_channel::Receiver<Job>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(job) = rx.recv().await {
                let Ok((client, session)) =
                    this.read_with(cx, |view, _| (view.client.clone(), view.id.clone()))
                else {
                    return;
                };
                let Job { call, done } = job;
                let result = cx
                    .background_executor()
                    .spawn(async move { call(&client, &session) })
                    .await;
                let applied = this.update(cx, |view, cx| {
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
        self.notice = Some(format!("Could not {what}: {err}"));
    }

    /// Esc dismisses overlays first, then stops without leaving or sending the draft.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) {
        if self.feed_search.is_some() || self.diagram_preview.is_some() {
            return;
        }
        if self.close_overlay(cx) {
            return;
        }
        self.interrupt(cx);
    }

    /// Stops the running turn.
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
        self.run_draft(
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

    /// Answers an approval.
    pub fn decide(&mut self, approval: String, approved: bool, cx: &mut Context<Self>) {
        if self.showcase.offline() {
            return;
        }
        self.steering.deciding = Some(approval.clone());
        self.notice = None;
        let decision = ev_protocol::Decision {
            author: None,
            approval,
            approved,
            reason: String::new(),
        };
        self.run(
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
}
