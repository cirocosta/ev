//! The session's goal and Jev's verdicts on its turns.

use ev_client::Client;
use ev_protocol::{
    Entry, GOAL_CLEAR, GOAL_CLEARED, GOAL_EDIT, GOAL_PAUSE, GOAL_RESUME, GOAL_SET, VERDICT_VERIFIED,
};
use gpui::{AnyElement, Context, Div, Entity, IntoElement, ParentElement, Styled, Window, div};

use super::rows::Row;
use super::{JevContinue, SessionView};
use crate::cards;
use crate::commands::Command;

impl SessionView {
    /// The goal line atop the transcript, while there is a goal.
    pub(super) fn goal_line(&self, view: &Entity<Self>) -> Option<Div> {
        let goal = self.transcript.state.goal.as_ref()?;
        if goal.status == GOAL_CLEARED {
            return None;
        }
        let running = self.transcript.state.turn.is_some();
        Some(crate::goal::line(goal, running, self.jev.goal_open, view))
    }

    /// Shows the goal's verdicts under the turns they judged.
    pub(super) fn sync_goal_verdicts(&mut self) {
        if let Some(goal) = &self.transcript.state.goal {
            for v in goal.audits.clone() {
                self.jev.put(v);
            }
        }
    }

    /// How the goal stands for the box's suggestions.
    pub(super) fn goal_status(&self) -> Option<crate::goal::Stand> {
        let running = self.transcript.state.turn.is_some();
        let goal = self.transcript.state.goal.as_ref()?;
        Some(crate::goal::Stand::of(goal, running))
    }

    /// Acts on the goal from its line: Edit puts it in the box to change;
    /// the others run as /goal does.
    pub fn goal_action(&mut self, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        if action == GOAL_EDIT {
            if !self.editor.read(cx).text().is_empty() || self.submitting.is_some() {
                self.notice = Some(
                    "Your composer has a draft; send or clear it before editing the goal".into(),
                );
                cx.notify();
                return;
            }
            let objective = self
                .transcript
                .state
                .goal
                .as_ref()
                .map(|g| g.objective.clone())
                .unwrap_or_default();
            self.set_box(&format!("/goal edit {objective}"), cx);
            self.focus_box(window, cx);
            cx.notify();
            return;
        }
        self.execute_command(Command::Goal, Some(action.to_string()), None, cx);
        cx.notify();
    }

    pub fn toggle_goal_history(&mut self, cx: &mut Context<Self>) {
        self.jev.goal_open = !self.jev.goal_open;
        cx.notify();
    }

    /// Sends a change of the goal: set, edit, pause, resume, or clear.
    pub(super) fn change_goal(&mut self, value: &str, claim: bool, draft: Option<u64>) {
        let change = match value.split_once(' ') {
            Some((GOAL_EDIT, objective)) => ev_protocol::GoalChange {
                action: GOAL_EDIT.into(),
                objective: objective.trim().to_string(),
                ..ev_protocol::GoalChange::default()
            },
            _ if matches!(value, GOAL_PAUSE | GOAL_RESUME | GOAL_CLEAR) => {
                ev_protocol::GoalChange {
                    action: value.to_string(),
                    ..ev_protocol::GoalChange::default()
                }
            }
            // chosen once, so sending this set again starts no second goal.
            _ => ev_protocol::GoalChange {
                id: ev_client::new_input_id(),
                action: GOAL_SET.into(),
                objective: value.trim().to_string(),
                ..ev_protocol::GoalChange::default()
            },
        };
        self.run_draft(
            claim,
            draft,
            move |client, id| client.goal(id, &change),
            |view, result, cx| {
                if let Err(err) = result {
                    view.failed("change the goal", &err);
                    cx.notify();
                }
            },
        );
    }

    /// Asks the server for Jev's verdicts on the session's turns.
    pub(super) fn fetch_verdicts(client: Client, id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let verdicts = cx
                .background_executor()
                .spawn(async move { client.verdicts(&id).unwrap_or_default() })
                .await;
            let _ = this.update(cx, |view, cx| {
                let mut changed = false;
                for v in verdicts {
                    changed |= view.jev.put(v);
                }
                if changed {
                    view.relayout(false);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Shows the verdict a listing carries on the last turn.
    pub fn set_verdict(&mut self, verdict: Option<ev_client::Verdict>, cx: &mut Context<Self>) {
        if let Some(v) = verdict
            && self.jev.put(v)
        {
            self.relayout(false);
            cx.notify();
        }
    }

    /// Shows what the session's notification says: its verdict, and
    /// whether it offers Continue.
    pub fn set_notification(
        &mut self,
        notification: Option<(Option<ev_client::Verdict>, bool)>,
        cx: &mut Context<Self>,
    ) {
        let (verdict, continues) = notification.unwrap_or((None, false));
        let mut changed = verdict.is_some_and(|v| self.jev.put(v));
        if self.jev.can_continue != continues {
            self.jev.can_continue = continues;
            changed = true;
        }
        if changed {
            self.relayout(false);
            cx.notify();
        }
    }

    /// Opens or closes what Jev read for a turn.
    pub fn toggle_why(&mut self, turn: &str, cx: &mut Context<Self>) {
        self.jev.toggle(turn);
        self.relayout(false);
        cx.notify();
    }

    /// Continues the session with Jev's reason, through its notification.
    pub fn continue_jev(&mut self, cx: &mut Context<Self>) {
        cx.emit(JevContinue {
            machine: self.machine.clone(),
            session: self.id.clone(),
        });
    }

    /// The shape of a turn end's verdict line.
    pub(super) fn verdict_shape(&self, row: Row) -> u64 {
        let Row::TurnEnd(entry) = row else {
            return 0;
        };
        match self.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => {
                self.jev
                    .shape(&turn.id, entry + 1 == self.transcript.entries.len())
                    ^ self.compaction_failure_shape(turn)
            }
            _ => 0,
        }
    }

    /// A finished turn's end: how long it worked, and Jev's verdict.
    pub(super) fn turn_end(
        &self,
        entry: usize,
        turn: &ev_protocol::Turn,
        view: &Entity<Self>,
    ) -> AnyElement {
        if turn
            .end
            .as_ref()
            .is_some_and(|(_, end)| end.reason == ev_protocol::EndReason::Compaction)
        {
            return self.compaction_failure(turn, view);
        }
        let end = cards::turn_end(turn);
        let Some(v) = self.jev.get(&turn.id) else {
            return end;
        };
        let last = entry + 1 == self.transcript.entries.len();
        let continues = last && self.jev.can_continue && v.verdict != VERDICT_VERIFIED;
        div()
            .flex()
            .flex_col()
            .child(end)
            .child(crate::jev::line(
                v,
                self.jev.is_open(&turn.id),
                continues,
                view,
            ))
            .into_any_element()
    }
}
