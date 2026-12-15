//! What the Plan line does to the window: reading the draft, opening it,
//! and implementing a ready plan (`docs/ev-view/planning.md`, "Draft and
//! review" and "Implement the plan"). The old viewer's version is
//! `144c5067:crates/ev-view/src/session/planning.rs`.
//!
//! The snapshot says whether Plan mode is on, the draft's path and the
//! version the model presented; whether the saved file still matches is
//! a read of the file, made on the data plane's runtime when the
//! session's plan state changes and when the reader asks. An answer is
//! tied to the generation that asked, so a late one is dropped. A
//! session without plan state has no entry here and costs nothing.
//!
//! Implementing is one request that carries the exact version and text
//! the reader reviewed. It is followed through `Requests::fate`: an
//! acceptance ends it, a definite refusal ends it and says why, and what
//! may have been accepted all the same (an uncertain failure, or an
//! outcome dropped unread) keeps the same request for "Retry
//! implementation", which the server recognizes by its input id.

use std::sync::Arc;

use ev_live::{Command as Cmd, Fate, PlanDraft, PlanState, RequestId, SessionKey, SessionSnap};
use ev_protocol::{FileContent, PlanningState};

use crate::app::Desk;
use crate::chrome::composer;
use crate::chrome::plan::{Act, View};
use crate::slash::{Command, Stand};
use crate::slash_ops::capitalized;
use crate::wiring::Mail;

/// What Implement says when work of the reader's is pending.
const PENDING: &str = "Finish pending sends/saves and resolve local drafts, attachments, \
                       review comments, or uncertain file saves before implementing. \
                       Your work is kept.";
/// What it says when the plan is not ready.
const REVIEW: &str =
    "Review the saved plan and have the model present it again before implementing.";

/// The request that hands a plan over, kept for a retry.
pub(crate) struct Attempt {
    step: Handoff,
    id: String,
    binding: ev_live::SubmitBinding,
    /// The draft the reader reviewed, shared with the read.
    plan: Arc<FileContent>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Handoff {
    Claim(RequestId),
    Submit(RequestId),
    Retry,
    // Keep showing "Implementing" until the plan changes in the feed.
    Accepted,
}

impl Attempt {
    fn request(&self) -> Option<RequestId> {
        match self.step {
            Handoff::Claim(id) | Handoff::Submit(id) => Some(id),
            Handoff::Accepted | Handoff::Retry => None,
        }
    }

    fn submit(&mut self, hub: &ev_live::Hub, key: &SessionKey) {
        let command = Cmd::ImplementPlan {
            id: self.id.clone(),
            plan: Arc::clone(&self.plan),
        };
        self.step = Handoff::Submit(hub.request_submit(key, command, self.binding.clone()));
    }
}

/// The state of one session's Plan line.
pub(crate) struct PlanCheck {
    /// The plan state the draft was read for: a new one is a new draft.
    seen: Option<Arc<PlanningState>>,
    draft: PlanDraft,
    generation: u64,
    reading: bool,
    /// A read was asked for while one ran.
    wanted: bool,
    attempt: Option<Attempt>,
    /// A screenshot's pose holds the draft: no read replaces it.
    staged: bool,
}

impl PlanCheck {
    /// Drops the attempt of a plan the snapshot no longer shows: any
    /// recorded input clears the presented version, and the handoff's own
    /// input turns Plan mode off, so a plan that is off or whose version
    /// is not the attempt's has moved on whether or not the server took
    /// the request. Retrying it would send the old text for a new plan
    /// (the old viewer's `settle_plan_attempt`). A request in flight is
    /// followed by `settle_plans` first.
    fn settle_attempt(&mut self, plan: &PlanningState) {
        let moved = self.attempt.as_ref().is_some_and(|a| {
            a.request().is_none()
                && (!plan.enabled
                    || plan
                        .proposal
                        .as_ref()
                        .is_none_or(|proposal| proposal.version != a.plan.version))
        });
        if moved {
            self.attempt = None;
        }
    }

    fn new() -> Self {
        Self {
            seen: None,
            draft: PlanDraft::Unchecked,
            generation: 0,
            reading: false,
            wanted: false,
            attempt: None,
            staged: false,
        }
    }
}

/// The line of a session, borrowed from its snapshot; `None` where the
/// session shows none (no plan state, or Plan mode is off while a goal
/// runs: `144c5067:crates/ev-view/src/session/planning.rs:263`).
pub(crate) fn line<'a>(snap: &'a SessionSnap, check: Option<&'a PlanCheck>) -> Option<View<'a>> {
    let plan = snap.facts.planning.as_deref()?;
    if !plan.enabled
        && snap
            .facts
            .goal
            .as_ref()
            .is_some_and(|goal| Stand::of(goal, snap.running) != Stand::Cleared)
    {
        return None;
    }
    let unchecked = PlanDraft::Unchecked;
    let draft = check.map_or(&unchecked, |c| &c.draft);
    let state = draft.state(plan, snap.facts.planning_busy.is_none());
    let attempt = check.and_then(|c| c.attempt.as_ref());
    // Plan mode with no draft yet: the box's color says it all
    if state == PlanState::Mode
        && attempt.is_none()
        && matches!(
            draft,
            PlanDraft::Unchecked | PlanDraft::Checking | PlanDraft::Missing
        )
    {
        return None;
    }
    Some(View {
        label: match state {
            PlanState::Ready => "Plan ready",
            PlanState::Mode => "Plan mode",
            PlanState::Plan => "Plan",
        },
        lit: state != PlanState::Plan,
        path: matches!(draft, PlanDraft::Available(_)).then_some(plan.path.as_str()),
        note: match draft {
            PlanDraft::Unchecked => "Plan draft not checked",
            PlanDraft::Checking => "Checking Plan draft\u{2026}",
            PlanDraft::Missing => "Plan draft not created yet",
            PlanDraft::Failed => "Plan draft check failed",
            PlanDraft::Available(_) => "",
        },
        changed: draft.changed(plan),
        implement: match attempt {
            Some(a) if a.step != Handoff::Retry => Some("Implementing\u{2026}"),
            Some(_) => Some("Retry implementation"),
            None if state == PlanState::Ready => Some("Implement until complete"),
            None => None,
        },
    })
}

impl Desk {
    /// Keeps the active session's draft read for its plan state. Called
    /// every frame the composer shows: a session without plan state
    /// returns at once, and one whose state did not change compares a
    /// pointer.
    pub(crate) fn plan_sync(&mut self, tab_index: usize) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let Some(plan) = tab.data.facts().facts.planning.clone() else {
            return;
        };
        let key = tab.key.clone();
        let check = self.plans.entry(key.clone()).or_insert_with(PlanCheck::new);
        check.settle_attempt(&plan);
        if check
            .seen
            .as_ref()
            .is_some_and(|seen| Arc::ptr_eq(seen, &plan))
        {
            return;
        }
        check.seen = Some(plan);
        check.generation += 1;
        check.draft = PlanDraft::Unchecked;
        self.plan_read(&key);
    }

    /// Reads the draft again (the refresh icon, or a plan state that
    /// changed). One read runs at a time: a request meanwhile makes the
    /// next one start when the answer comes.
    pub(crate) fn plan_read(&mut self, key: &SessionKey) {
        let Some(check) = self.plans.get_mut(key) else {
            return;
        };
        let Some(path) = check.seen.as_ref().map(|plan| plan.path.clone()) else {
            return;
        };
        if check.staged {
            return;
        }
        if check.reading {
            check.wanted = true;
            return;
        }
        check.reading = true;
        check.draft = PlanDraft::Checking;
        let generation = check.generation;
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let reply = key.clone();
        self.wiring.hub().read_file(key, &path, move |answer| {
            let draft = PlanDraft::of(answer);
            inbox.push(Mail::Plan(reply, generation, draft), &waker);
        });
        self.again = true;
    }

    /// The answer of a read: it counts only for the generation that
    /// asked, and a read that was asked for meanwhile starts now.
    pub(crate) fn plan_answer(&mut self, key: &SessionKey, generation: u64, draft: PlanDraft) {
        let Some(check) = self.plans.get_mut(key) else {
            return;
        };
        check.reading = false;
        if check.staged {
            return;
        }
        if check.generation == generation {
            check.draft = draft;
        }
        self.again = true;
        if std::mem::take(&mut check.wanted) || check.generation != generation {
            self.plan_read(key);
        }
    }

    /// What the reader did to the Plan line.
    pub(crate) fn plan_act_at(&mut self, tab_index: usize, act: Act) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let key = tab.key.clone();
        match act {
            Act::Open => {
                let path = tab
                    .data
                    .facts()
                    .facts
                    .planning
                    .as_ref()
                    .map(|plan| plan.path.clone());
                if let Some(path) = path {
                    self.open_file_as_at(tab_index, &path, 0, false);
                }
            }
            Act::Implement => self.implement_plan_at(tab_index),
            Act::Recheck => self.plan_read(&key),
        }
        // the line belongs to the box: a click on it leaves the keyboard
        // there, so the next words do not go nowhere
        if !matches!(act, Act::Open)
            && let Some(tab) = self.tabs.get_mut(tab_index)
        {
            tab.data.composer.focus();
        }
        self.again = true;
    }

    /// Implements the plan the Plan line shows as ready, or sends the
    /// request that may have been accepted again.
    ///
    /// The reader's own work is checked first, and so is the plan: only
    /// a request that can go asks for control, so a refusal never costs
    /// the reader the text in the box. Asking leaves the box as it was
    /// (the old header button never touched it).
    pub(crate) fn implement_plan_at(&mut self, tab_index: usize) {
        let unsaved = self.file_tabs().first_blocking().is_some();
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let hub = self.wiring.hub();
        let key = tab.key.clone();
        let snap = Arc::clone(tab.data.facts());
        let composer = &mut tab.data.composer;
        let check = self.plans.entry(key.clone()).or_insert_with(PlanCheck::new);
        if check
            .attempt
            .as_ref()
            .is_some_and(|a| a.step != Handoff::Retry)
        {
            return;
        }
        if !composer.field.text().trim().is_empty()
            || !composer.attach.is_empty()
            || composer.sending()
            || composer
                .draft
                .as_ref()
                .is_some_and(crate::draft_editor::Draft::blocks)
            || unsaved
        {
            composer.say(PENDING);
            return;
        }
        if check.attempt.is_none() {
            if let Some(why) = &snap.facts.planning_busy {
                composer.say(*why);
                return;
            }
            let ready = snap
                .facts
                .planning
                .as_deref()
                .filter(|plan| plan.enabled)
                .is_some_and(|plan| check.draft.handoff(plan, true).is_ok());
            if !ready {
                composer.say(REVIEW);
                self.plan_read(&key);
                return;
            }
        }
        // another client's control: the first ask arms, the second runs
        if let Some(client) = composer.other_controller().map(str::to_owned)
            && !composer.armed_for(Command::Plan, Some("implement"))
        {
            composer.say(format!(
                "{} has control. Click Implement until complete again to take control \
                 and implement the plan.",
                capitalized(composer::who(&client)),
            ));
            self.again = true;
            return;
        }
        let mut attempt = if let Some(attempt) = check.attempt.take() {
            attempt
        } else {
            let handoff = snap
                .facts
                .planning
                .as_deref()
                .map(|plan| check.draft.handoff(plan, true));
            let Some(Ok(plan)) = handoff else {
                composer.say(REVIEW);
                return;
            };
            Attempt {
                step: Handoff::Retry,
                id: ev_client::new_input_id(),
                binding: hub.submit_binding(&key),
                plan,
            }
        };
        if composer.other_controller().is_some() {
            attempt.step =
                Handoff::Claim(hub.request_submit(&key, Cmd::Claim, attempt.binding.clone()));
        } else {
            attempt.submit(hub, &key);
        }
        composer.dismiss();
        check.attempt = Some(attempt);
        self.again = true;
    }

    /// Stages a draft read for a screenshot, with `None` for a missing file.
    pub fn stage_plan(&mut self, version: Option<&str>) {
        let Some(tab) = self.tabs.active_tab() else {
            return;
        };
        let Some(plan) = tab.data.facts().facts.planning.clone() else {
            return;
        };
        let draft = version.map_or(PlanDraft::Missing, |version| {
            PlanDraft::Available(Arc::new(ev_live::FileContent {
                path: plan.path.clone(),
                content: "# Rename hello.txt\n\nMove it to greeting.txt and update the readers."
                    .into(),
                version: version.into(),
                git_head: None,
            }))
        });
        let check = self
            .plans
            .entry(tab.key.clone())
            .or_insert_with(PlanCheck::new);
        check.seen = Some(plan);
        check.generation += 1;
        check.staged = true;
        check.draft = draft;
        self.again = true;
    }

    /// Follows the implementations that were sent.
    pub(crate) fn settle_plans(&mut self) {
        if !self
            .plans
            .values()
            .any(|c| c.attempt.as_ref().is_some_and(|a| a.request().is_some()))
        {
            return;
        }
        let hub = self.wiring.hub();
        let requests = Arc::clone(&self.requests);
        let mut reread = Vec::new();
        for (key, check) in &mut self.plans {
            let Some(attempt) = &mut check.attempt else {
                continue;
            };
            let Some(request) = attempt.request() else {
                continue;
            };
            let fate = requests.fate(key, request);
            if fate == Fate::Waiting {
                continue;
            }
            if fate != Fate::Unknown {
                hub.acknowledge(key, request);
            }
            let claiming = matches!(attempt.step, Handoff::Claim(_));
            attempt.step = Handoff::Retry;
            let say = match fate {
                Fate::Waiting => continue,
                Fate::Accepted if claiming => {
                    attempt.submit(hub, key);
                    continue;
                }
                Fate::Accepted => {
                    attempt.step = Handoff::Accepted;
                    continue;
                }
                Fate::Failed(error) if claiming =>
                    format!("Could not take control: {error}. Retry implementation to try again."),
                Fate::Unknown if claiming =>
                    "Could not confirm control. Retry implementation to try again.".to_owned(),
                Fate::Failed(error) if error.is_uncertain() =>
                    format!("Could not confirm the plan was accepted: {error}. Retry implementation sends the same request again."),
                Fate::Failed(error) => {
                    check.attempt = None;
                    reread.push(key.clone());
                    format!("Could not implement the plan: {error}")
                }
                Fate::Unknown =>
                    "The result of implementing the plan is unknown. Retry implementation sends the same request again."
                        .to_owned(),
            };
            let Some(tab) = self.tabs.iter_mut().find(|tab| tab.key == *key) else {
                continue;
            };
            tab.data.composer.say(say);
        }
        for key in reread {
            self.plan_read(&key);
        }
        self.again = true;
    }
}
