//! Presentation of explicit Ask and additions-only proposal decisions.

use super::{CanvasDecisionKind, CanvasProposal, SessionView};
use ev_gui::{Context, div, prelude::*};

fn button(id: &'static str, label: &'static str) -> ev_gui::Stateful<ev_gui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px_2()
        .py_1()
        .rounded_md()
        .bg(crate::theme::hover())
        .cursor_pointer()
        .child(label)
}

impl SessionView {
    pub(crate) fn canvas_agent_notice(&self) -> Option<String> {
        let review = &self.canvases.review;
        (!review.requests.is_empty() || !review.proposals.is_empty())
            .then(|| self.canvas_agent_status())
    }

    /// Session chrome can expose this even when the document surface is closed.
    pub(crate) fn canvas_agent_status(&self) -> String {
        let review = &self.canvases.review;
        let mut ready = 0;
        let mut stale = 0;
        let mut accepted = 0;
        let mut rejected = 0;
        for proposal in &review.proposals {
            match proposal.decision {
                Some(CanvasDecisionKind::Accept) => accepted += 1,
                Some(CanvasDecisionKind::Reject) => rejected += 1,
                None if self
                    .canvases
                    .latest()
                    .iter()
                    .any(|s| s.id == proposal.scene && s.revision > proposal.revision) =>
                {
                    stale += 1;
                }
                None => ready += 1,
            }
        }
        let requested = review
            .requests
            .iter()
            .filter(|r| !r.discarded && !review.proposals.iter().any(|p| p.request == r.id))
            .count();
        let states = [
            (requested, "requested"),
            (ready, "ready"),
            (stale, "stale"),
            (accepted, "accepted"),
            (rejected, "rejected"),
        ];
        let labels: Vec<_> = states
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, label)| format!("{count} {label}"))
            .collect();
        if labels.is_empty() {
            "No canvas requests".into()
        } else {
            format!("Canvas: {}", labels.join(" · "))
        }
    }

    pub(in crate::session::canvases) fn canvas_review_panel(
        &self,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let mut panel = div()
            .id("canvas-agent-review")
            .max_h(ev_gui::px(220.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.canvas_agent_status());
        panel = panel.child(self.canvas_ask_panel(cx));
        if self.canvases.review.pending.is_some() && !self.canvases.loading {
            panel = panel.child(
                button("canvas-decision-retry", "Retry same decision").on_click(cx.listener(
                    |view, _, _, cx| view.decide_canvas_proposal(CanvasDecisionKind::Accept, cx),
                )),
            );
        }
        let scene = self.canvases.draft.as_ref().map(|draft| draft.id.as_str());
        for (index, proposal) in self
            .canvases
            .review
            .proposals
            .iter()
            .enumerate()
            .filter(|(_, p)| Some(p.scene.as_str()) == scene)
        {
            let showing = self.canvases.review.showing.as_deref() == Some(&proposal.request);
            let status = match proposal.decision {
                Some(CanvasDecisionKind::Accept) => "accepted",
                Some(CanvasDecisionKind::Reject) => "rejected",
                None if self
                    .canvases
                    .latest()
                    .iter()
                    .any(|s| s.id == proposal.scene && s.revision > proposal.revision) =>
                {
                    "stale"
                }
                None => "ready",
            };
            let request = proposal.request.clone();
            panel = panel.child(
                div()
                    .id(("canvas-proposal", index))
                    .debug_selector(move || format!("canvas-proposal-{index}"))
                    .cursor_pointer()
                    .child(format!(
                        "{status} · base revision {} · {} selected · {} additions · {}{}",
                        proposal.revision,
                        proposal.selected.len(),
                        proposal.additions.len(),
                        proposal.reason,
                        if self.canvases.review.dismissed.contains(&proposal.request) {
                            " · dismissed locally"
                        } else {
                            ""
                        }
                    ))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.show_canvas_proposal(request.clone(), cx);
                    })),
            );
            if showing {
                panel = panel.child(self.canvas_proposal_review(proposal, cx));
            }
        }
        panel
    }

    fn canvas_ask_panel(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut panel = div().flex().flex_col().gap_1();
        if let Some(ask) = &self.canvases.review.ask {
            panel = panel
                .child(div().child(format!(
                    "Ask about revision {} · {} selected objects",
                    ask.context.revision,
                    ask.context.selected.len()
                )))
                .child(
                    div()
                        .id("canvas-ask-input")
                        .debug_selector(|| "canvas-ask-input".into())
                        .min_h(ev_gui::px(32.))
                        .child(ask.editor.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button(
                                "canvas-ask-send",
                                if ask.pending.is_some() {
                                    "Retry same Ask"
                                } else {
                                    "Send to agent"
                                },
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.send_canvas_ask(cx))),
                        )
                        .child(
                            button("canvas-ask-cancel", "Cancel Ask")
                                .on_click(cx.listener(|view, _, _, cx| view.cancel_canvas_ask(cx))),
                        ),
                );
        } else {
            let ask = button("canvas-ask", "Ask about selection");
            panel = match self.canvas_context(cx) {
                Ok(_) => panel.child(ask.on_click(
                    cx.listener(|view, _, window, cx| view.start_canvas_ask(window, cx)),
                )),
                Err(reason) => panel
                    .child(ask.opacity(0.45).cursor_default())
                    .child(reason),
            };
        }
        panel
    }

    fn canvas_proposal_review(
        &self,
        proposal: &CanvasProposal,
        cx: &mut Context<Self>,
    ) -> ev_gui::Div {
        let mut review = div().flex().flex_col().gap_1();
        let mut actions = div().flex().flex_wrap().gap_2();
        if let Some(blocker) = self.proposal_blocker(proposal, cx) {
            review = review.child(blocker);
        } else {
            actions = actions.child(
                button("canvas-proposal-accept", "Accept additions").on_click(cx.listener(
                    |view, _, _, cx| view.decide_canvas_proposal(CanvasDecisionKind::Accept, cx),
                )),
            );
        }
        if proposal.decision.is_none()
            && !self.canvases.review.inherited(proposal)
            && self.canvas_writable().is_ok()
            && !self.canvases.loading
            && !self.canvases.review.pending()
            && !self.canvas_history_has_pending()
        {
            actions = actions.child(
                button("canvas-proposal-reject", "Reject proposal").on_click(cx.listener(
                    |view, _, _, cx| view.decide_canvas_proposal(CanvasDecisionKind::Reject, cx),
                )),
            );
        }
        actions = actions.child(
            button(
                "canvas-proposal-dismiss",
                if self.canvas_preview_unavailable() || proposal.decision.is_some() {
                    "Dismiss details"
                } else {
                    "Dismiss preview"
                },
            )
            .on_click(cx.listener(|view, _, _, cx| view.dismiss_canvas_proposal(cx))),
        );
        review
            .child(actions)
            .when(
                self.canvas_preview_unavailable() && proposal.decision.is_none(),
                |review| {
                    review.child(div().debug_selector(|| "canvas-preview-unavailable".into()).child(
                    "Proposal preview unavailable in read-only mode. No ghost additions are shown.",
                ))
                },
            )
            .child(
                if self.canvas_preview_unavailable() && proposal.decision.is_none() {
                    "An editable canvas is required to preview additions."
                } else if proposal.decision.is_none() {
                    "Ghost additions are a preview only; originals and export are unchanged."
                } else {
                    "Decision recorded. No local preview is active."
                },
            )
            .child(format!(
                "Selected object IDs: {}",
                proposal.selected.join(", ")
            ))
    }
}
