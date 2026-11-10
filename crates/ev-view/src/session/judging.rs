//! The session's goal and Jev's verdicts on its turns.

use ev_client::Client;
use ev_gui::{AnyElement, Context, Div, Entity, IntoElement, ParentElement, Styled, Window, div};
use ev_protocol::{
    Entry, GOAL_CLEAR, GOAL_CLEARED, GOAL_EDIT, GOAL_PAUSE, GOAL_RESUME, VERDICT_VERIFIED,
};

use super::rows::Row;
use super::{JevContinue, SessionView};
use crate::cards;
use crate::commands::Command;

impl SessionView {
    /// The goal line atop the transcript, while there is a goal.
    pub(super) fn goal_line(&self, view: &Entity<Self>, window: &Window) -> Option<Div> {
        let goal = self.transcript.state.goal.as_ref()?;
        if goal.status == GOAL_CLEARED {
            return None;
        }
        let running = self.transcript.state.turn.is_some();
        let surface = self.surface_size(window);
        Some(crate::goal::line(
            goal,
            running,
            surface.width < ev_gui::px(480.) || surface.height < ev_gui::px(440.),
            self.transcript.accepted_plan(),
            self.goal_details.menu.is_some(),
            view,
        ))
    }

    pub(super) fn goal_input_height(&self, window: &Window) -> Option<f32> {
        self.transcript
            .state
            .goal
            .as_ref()
            .filter(|goal| goal.status != GOAL_CLEARED)?;
        let surface = self.surface_size(window);
        let height = f32::from(surface.height);
        let compact = surface.width < ev_gui::px(480.) || height < 440.;
        let header = if compact { 100. } else { 118. };
        let feed = if height < 440. { 96. } else { 144. };
        // include footer, shell insets, and the bar before growing the editor.
        Some((height - crate::theme::BAR - header - feed - 100.).clamp(22., 220.))
    }

    /// Shows the goal's verdicts under the turns they judged.
    pub(super) fn sync_goal_verdicts(&mut self) -> Option<usize> {
        let mut first = None;
        if let Some(goal) = &self.transcript.state.goal {
            for v in &goal.audits {
                // a judged turn is at or near the end: found from there.
                if self.jev.put(v)
                    && let Some(entry) =
                        self.transcript.entries.iter().rposition(
                            |entry| matches!(entry, Entry::Turn(turn) if turn.id == v.turn),
                        )
                {
                    first = Some(first.map_or(entry, |old: usize| old.min(entry)));
                }
            }
        }
        first
    }

    pub(super) fn latest_turn_entry(&self) -> Option<usize> {
        self.transcript
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::Turn(_)))
    }

    /// Whether no turn follows `entry`. Every turn's end row asks: one
    /// before another turn answers at the entry after it, so only the
    /// last reads the notes that trail it.
    fn is_latest_turn(&self, entry: usize) -> bool {
        self.transcript
            .entries
            .get(entry + 1..)
            .is_some_and(|after| !after.iter().any(|entry| matches!(entry, Entry::Turn(_))))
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
        match action {
            "menu" => {
                self.goal_details.menu = if self.goal_details.menu.is_some() {
                    None
                } else {
                    self.transcript
                        .state
                        .goal
                        .as_ref()
                        .filter(|goal| goal.status != GOAL_CLEARED)
                        .map(|goal| (goal.id.clone(), goal.since))
                };
                cx.notify();
                return;
            }
            "dismiss-menu" => {
                self.goal_details.menu = None;
                cx.notify();
                return;
            }
            "draft" => {
                self.goal_details.menu = None;
                self.open_plan(cx);
                cx.notify();
                return;
            }
            "view" | "current" | "history" => {
                self.open_goal_reader(action, window, cx);
                return;
            }
            _ => self.goal_details.menu = None,
        }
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

    /// Sends a change of the goal: set, edit, pause, resume, or clear.
    pub(super) fn change_goal(&mut self, value: &str, claim: bool, draft: Option<u64>) {
        use ev_protocol::command as wire;
        let command = match value.split_once(' ') {
            Some((GOAL_EDIT, objective)) => wire::Command::GoalEdit(wire::GoalEdit {
                objective: objective.trim().to_string(),
                budget: 0,
            }),
            _ if value == GOAL_PAUSE => wire::Command::GoalPause(wire::Empty {}),
            _ if value == GOAL_RESUME => wire::Command::GoalResume(wire::Empty {}),
            _ if value == GOAL_CLEAR => wire::Command::GoalClear(wire::Empty {}),
            _ => wire::Command::GoalSet(wire::GoalSet {
                id: ev_client::new_input_id(),
                objective: value.trim().to_string(),
                budget: 0,
            }),
        };
        self.run_draft(
            claim,
            draft,
            move |client, id| client.command(id, &command).map(drop),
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
                    changed |= view.jev.put(&v);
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
            && self.jev.put(&v)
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
        let mut changed = verdict.is_some_and(|v| self.jev.put(&v));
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
                self.jev.shape(&turn.id, self.is_latest_turn(entry))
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
        let last = self.is_latest_turn(entry);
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
