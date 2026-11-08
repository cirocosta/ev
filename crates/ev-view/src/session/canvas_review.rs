//! Human canvas requests and additions-only review. Pending wire requests are
//! retained verbatim until a response or a matching durable receipt settles them.

use std::collections::HashSet;

#[path = "canvas_review_panel.rs"]
mod panel;

#[cfg(test)]
#[path = "canvas_review_tests.rs"]
mod tests;

use ev_gui::{AppContext as _, Context, Entity, Focusable as _, Subscription, Window};
use ev_protocol::{
    CanvasContext, CanvasDecision, CanvasDecisionKind, CanvasProposal, CanvasRequest, CanvasScene,
    CanvasState, Input,
};

use super::super::SessionView;
use crate::annotation::geometry::Source;
use crate::editor::{Editor, EditorEvent};

#[derive(Default)]
pub(super) struct Review {
    proposals: Vec<CanvasProposal>,
    requests: Vec<CanvasRequest>,
    dismissed: HashSet<String>,
    showing: Option<String>,
    ask: Option<Ask>,
    pending: Option<PendingDecision>,
}

struct Ask {
    context: CanvasContext,
    editor: Entity<Editor>,
    pending: Option<Input>,
    sending: bool,
    _events: Subscription,
    _changes: Subscription,
}

#[derive(Clone)]
struct PendingDecision {
    request: CanvasDecision,
    proposal: CanvasProposal,
    base: CanvasScene,
}

impl Review {
    pub(super) fn focus(&self, window: &mut Window, cx: &ev_gui::App) -> bool {
        let Some(ask) = &self.ask else { return false };
        ask.editor.read(cx).focus_handle(cx).focus(window);
        true
    }

    pub(super) fn replace(&mut self, state: &CanvasState) {
        self.proposals.clone_from(&state.proposals);
        self.requests.clone_from(&state.requests);
    }

    pub(super) fn blocks_close(&self, cx: &ev_gui::App) -> bool {
        self.pending.is_some()
            || self.ask.as_ref().is_some_and(|ask| {
                ask.pending.is_some() || !ask.editor.read(cx).text().trim().is_empty()
            })
    }

    pub(super) fn close_surface(&mut self) {
        self.showing = None;
        if self.ask.as_ref().is_none_or(|ask| ask.pending.is_none()) {
            self.ask = None;
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.is_some() || self.ask.as_ref().is_some_and(|ask| ask.pending.is_some())
    }

    fn proposal(&self, request: &str) -> Option<&CanvasProposal> {
        self.proposals.iter().find(|p| p.request == request)
    }

    fn inherited(&self, proposal: &CanvasProposal) -> bool {
        self.requests
            .iter()
            .find(|r| r.id == proposal.request)
            .is_none_or(|r| r.inherited)
    }
}

impl SessionView {
    fn canvas_context(&self, cx: &ev_gui::App) -> Result<CanvasContext, &'static str> {
        self.canvas_writable()?;
        if self.canvases.loading
            || self.canvases.review.pending()
            || self.canvas_history_has_pending()
        {
            return Err("Resolve the pending canvas request first");
        }
        let draft = self
            .canvases
            .draft
            .as_ref()
            .ok_or("Open a saved canvas first")?;
        let saved = draft
            .saved
            .as_ref()
            .ok_or("Save canvas before asking the agent")?;
        if draft.pending.is_some() || self.canvas_dirty(cx) {
            return Err("Save canvas changes before asking the agent");
        }
        if self
            .canvases
            .latest()
            .iter()
            .any(|scene| scene.id == saved.id && scene.revision > saved.revision)
        {
            return Err("A newer revision exists; your local draft is retained");
        }
        let selected: Vec<String> = self
            .canvases
            .editor
            .as_ref()
            .ok_or("Open a saved canvas first")?
            .editor
            .read(cx)
            .selected_ids()
            .into_iter()
            .map(str::to_owned)
            .collect();
        if selected.is_empty() {
            return Err("Select objects to give the agent context");
        }
        Ok(CanvasContext {
            scene: saved.id.clone(),
            revision: saved.revision,
            selected,
        })
    }

    fn canvas_writable(&self) -> Result<(), &'static str> {
        if self.initial.is_some() {
            Err("Save this local draft to a session before asking the agent")
        } else if self.transcript.state.closed {
            Err("Canvas is read-only: session closed")
        } else if self.takes().is_some() {
            Err("Canvas is read-only: another client controls the session")
        } else if self
            .canvases
            .editor
            .as_ref()
            .is_some_and(|s| s.readonly_image.is_some())
        {
            Err("Canvas is read-only; reopen it after taking control")
        } else {
            Ok(())
        }
    }

    pub(super) fn start_canvas_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.finish_canvas_edit(cx) {
            return;
        }
        if self.canvases.review.ask.is_some() {
            return;
        }
        let context = match self.canvas_context(cx) {
            Ok(context) => context,
            Err(error) => {
                self.canvas_failed(error.into(), cx);
                return;
            }
        };
        let editor = cx.new(|cx| Editor::new("What should the agent add?", cx).max_bytes(4_000));
        let events = cx.subscribe(&editor, |view, _, event, cx| match event {
            EditorEvent::Send | EditorEvent::Queue => view.send_canvas_ask(cx),
            EditorEvent::Interrupt => view.cancel_canvas_ask(cx),
            _ => {}
        });
        let changes = cx.observe(&editor, |_, _, cx| cx.notify());
        editor.read(cx).focus_handle(cx).focus(window);
        self.canvases.review.ask = Some(Ask {
            context,
            editor,
            pending: None,
            sending: false,
            _events: events,
            _changes: changes,
        });
        self.canvases.error = None;
        cx.notify();
    }

    fn cancel_canvas_ask(&mut self, cx: &mut Context<Self>) {
        if self
            .canvases
            .review
            .ask
            .as_ref()
            .is_some_and(|ask| ask.pending.is_some())
        {
            self.canvas_failed(
                "Ask outcome unknown. Retry the same request before dismissing.".into(),
                cx,
            );
            return;
        }
        self.canvases.review.ask = None;
        cx.notify();
    }

    fn send_canvas_ask(&mut self, cx: &mut Context<Self>) {
        if !self.finish_canvas_edit(cx) {
            return;
        }
        if let Err(error) = self.canvas_writable() {
            self.canvas_failed(error.into(), cx);
            return;
        }
        let Some(ask) = self.canvases.review.ask.as_ref().filter(|ask| !ask.sending) else {
            return;
        };
        let input = if let Some(input) = &ask.pending {
            input.clone()
        } else {
            let text = ask.editor.read(cx).text().trim().to_owned();
            if text.is_empty() || ask.editor.read(cx).is_composing() {
                return;
            }
            let context = match self.canvas_context(cx) {
                Ok(context)
                    if context.scene == ask.context.scene
                        && context.revision == ask.context.revision =>
                {
                    ask.context.clone()
                }
                _ => {
                    self.canvas_failed(
                        "Canvas changed. Cancel Ask and save your draft first.".into(),
                        cx,
                    );
                    return;
                }
            };
            Input {
                id: ev_client::new_input_id(),
                text,
                mode: ev_protocol::STEER.into(),
                canvas: Some(context),
                ..Input::default()
            }
        };
        let ask = self.canvases.review.ask.as_mut().unwrap();
        ask.pending = Some(input.clone());
        ask.sending = true;
        ask.editor
            .update(cx, |editor, cx| editor.set_enabled(false, cx));
        self.canvases.error = None;
        self.sending.retain(|sent| sent.id != input.id);
        self.sending.push(input.clone());
        let sent = input.clone();
        self.run(false, move |client, session| client.submit(session, &sent), move |view, result, cx| {
            if result.is_ok() || view.transcript.state.seen(&input.id) {
                view.canvases.review.ask = None;
                view.refresh_canvases(cx);
            } else if let Err(error) = result {
                view.sending.retain(|sent| sent.id != input.id);
                if error.code() == Some("not_controller") { view.steering.taken(); }
                if let Some(ask) = &mut view.canvases.review.ask {
                    ask.sending = false;
                    if matches!(error, ev_client::Error::Refused { .. }) {
                        ask.pending = None;
                        ask.editor.update(cx, |editor, cx| editor.set_enabled(true, cx));
                    }
                }
                view.canvas_failed(format!("Could not ask agent: {error}. Retry preserves the exact request if its outcome is unknown."), cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    fn proposal_blocker(
        &self,
        proposal: &CanvasProposal,
        cx: &ev_gui::App,
    ) -> Option<&'static str> {
        if let Err(error) = self.canvas_writable() {
            return Some(error);
        }
        if self.canvases.review.inherited(proposal) {
            return Some("Read-only proposal from another session");
        }
        if proposal.decision.is_some() {
            return Some("Proposal already decided");
        }
        if self.canvases.loading
            || self.canvases.review.pending()
            || self.canvas_history_has_pending()
        {
            return Some("Resolve the pending canvas request first");
        }
        let Some(draft) = &self.canvases.draft else {
            return Some("Open the proposal's saved canvas first");
        };
        if draft.id != proposal.scene {
            return Some("Open the proposal's saved canvas first");
        }
        if self
            .canvases
            .latest()
            .iter()
            .any(|s| s.id == proposal.scene && s.revision > proposal.revision)
            || draft.expected_revision() != proposal.revision
        {
            return Some("Stale proposal: a newer revision exists. Your draft is retained.");
        }
        if draft.pending.is_some() || self.canvas_dirty(cx) {
            return Some("Save or keep editing your local draft; acceptance is disabled");
        }
        None
    }

    fn canvas_preview_unavailable(&self) -> bool {
        self.transcript.state.closed
            || self.takes().is_some()
            || self
                .canvases
                .editor
                .as_ref()
                .is_some_and(|s| s.readonly_image.is_some())
    }

    pub(super) fn show_canvas_proposal(&mut self, request: String, cx: &mut Context<Self>) {
        if self.canvas_preview_unavailable() {
            self.canvases.review.showing = Some(request);
            cx.notify();
            return;
        }
        if !self.finish_canvas_edit(cx) {
            return;
        }
        let Some(proposal) = self.canvases.review.proposal(&request).cloned() else {
            return;
        };
        if self
            .canvases
            .draft
            .as_ref()
            .is_none_or(|draft| draft.id != proposal.scene)
        {
            return;
        }
        if proposal.decision.is_some() {
            self.canvases.review.showing = Some(request);
            self.clear_canvas_ghost(cx);
            cx.notify();
            return;
        }
        let Some(surface) = &self.canvases.editor else {
            return;
        };
        let additions = crate::canvas_adapter::into_shapes(proposal.additions)
            .into_iter()
            .map(|(_, shape)| shape)
            .collect();
        match surface
            .editor
            .update(cx, |editor, cx| editor.preview_additions(additions, cx))
        {
            Ok(()) => {
                self.canvases.review.dismissed.remove(&request);
                self.canvases.review.showing = Some(request);
            }
            Err(error) => self.canvas_failed(error, cx),
        }
        cx.notify();
    }

    fn dismiss_canvas_proposal(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.canvases.review.showing.take() {
            self.canvases.review.dismissed.insert(request);
        }
        self.clear_canvas_ghost(cx);
        cx.notify();
    }

    fn clear_canvas_ghost(&self, cx: &mut Context<Self>) {
        if let Some(surface) = &self.canvases.editor {
            let _ = surface
                .editor
                .update(cx, |editor, cx| editor.preview_additions(vec![], cx));
        }
    }

    fn decide_canvas_proposal(&mut self, decision: CanvasDecisionKind, cx: &mut Context<Self>) {
        if !self.finish_canvas_edit(cx)
            || self.canvases.loading
            || self.canvas_history_has_pending()
        {
            return;
        }
        if let Err(error) = self.canvas_writable() {
            self.canvas_failed(error.into(), cx);
            return;
        }
        if let Some(pending) = self.canvases.review.pending.clone() {
            self.send_canvas_decision(pending.request, true, cx);
            return;
        }
        let Some(proposal) = self
            .canvases
            .review
            .showing
            .as_ref()
            .and_then(|r| self.canvases.review.proposal(r))
            .cloned()
        else {
            return;
        };
        if decision == CanvasDecisionKind::Accept {
            if let Some(error) = self.proposal_blocker(&proposal, cx) {
                self.canvas_failed(error.into(), cx);
                return;
            }
        } else if proposal.decision.is_some()
            || self.canvases.review.inherited(&proposal)
            || self.canvases.review.pending()
        {
            return;
        }
        let Some(base) = self
            .canvases
            .scenes
            .iter()
            .find(|s| s.id == proposal.scene && s.revision == proposal.revision)
            .cloned()
        else {
            return;
        };
        let request = CanvasDecision {
            operation: ev_client::new_input_id(),
            proposal: proposal.request.clone(),
            expected_revision: proposal.revision,
            decision,
            preview: None,
        };
        if decision == CanvasDecisionKind::Reject {
            self.canvases.review.pending = Some(PendingDecision {
                request: request.clone(),
                proposal,
                base,
            });
            self.send_canvas_decision(request, false, cx);
            return;
        }
        self.prepare_canvas_accept(request, proposal, base, cx);
    }

    fn prepare_canvas_accept(
        &mut self,
        request: CanvasDecision,
        proposal: CanvasProposal,
        base: CanvasScene,
        cx: &mut Context<Self>,
    ) {
        let combined = match base.append_additions(&proposal.additions) {
            Ok(scene) => scene,
            Err(error) => {
                self.canvas_failed(error, cx);
                return;
            }
        };
        let client = self.client.clone();
        let session = self.id.clone();
        self.canvases.loading = true;
        self.lock_canvas_editor(cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let shapes = crate::canvas_adapter::into_shapes(combined.marks)
                        .into_iter()
                        .map(|(_, shape)| shape)
                        .collect::<Vec<_>>();
                    let bytes = Source::blank(combined.width, combined.height).export(&shapes)?;
                    let prepared = crate::images::prepare(&bytes)?;
                    let preview = client
                        .upload(&session, prepared.mime, &prepared.bytes, &mut |_| {})
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>(CanvasDecision {
                        preview: Some(preview),
                        ..request
                    })
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(request) => {
                        view.canvases.review.pending = Some(PendingDecision {
                            request: request.clone(),
                            proposal,
                            base,
                        });
                        view.send_canvas_decision(request, false, cx);
                    }
                    Err(error) => view.canvas_failed(error, cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn lock_canvas_editor(&self, cx: &mut Context<Self>) {
        if let Some(surface) = &self.canvases.editor {
            surface
                .editor
                .update(cx, crate::annotation::Editor::set_saving);
        }
    }

    fn send_canvas_decision(
        &mut self,
        request: CanvasDecision,
        retrying: bool,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.canvas_writable() {
            self.canvas_failed(error.into(), cx);
            return;
        }
        let client = self.client.clone();
        let session = self.id.clone();
        self.canvases.loading = true;
        self.canvases.error = None;
        self.lock_canvas_editor(cx);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn({
                let request = request.clone();
                async move { client.canvas_decide(&session, &request) }
            }).await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(proposal) => view.complete_canvas_decision(&request.operation, proposal, cx),
                    Err(_) if view.canvases.review.pending.as_ref().is_none_or(|pending| pending.request.operation != request.operation) => {},
                    Err(error) => {
                        if error.code() == Some("not_controller") { view.steering.taken(); }
                        let refused = matches!(&error, ev_client::Error::Refused { status: 400..=499, .. })
                            && !matches!(&error, ev_client::Error::Refused { status: 408, .. });
                        // admission precedes receipt lookup: a refused retry
                        // cannot disprove the earlier unknown append.
                        let checked_receipt = error.code() == Some("conflict")
                            && matches!(&error, ev_client::Error::Refused { status: 409, .. });
                        if refused && (!retrying || checked_receipt) {
                            view.canvases.review.pending = None;
                        }
                        if refused {
                            view.refresh_canvases(cx);
                        }
                        view.canvas_failed(format!("Could not decide proposal: {error}. Your draft is retained; an unknown outcome retries the same decision."), cx);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn complete_canvas_decision(
        &mut self,
        operation: &str,
        proposal: CanvasProposal,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .canvases
            .review
            .pending
            .as_ref()
            .filter(|p| p.request.operation == operation)
        else {
            return;
        };
        let mut expected = pending.proposal.clone();
        expected.decision = Some(pending.request.decision);
        if proposal != expected {
            self.canvas_failed(
                "Decision returned different content. Your draft and retry identity are retained."
                    .into(),
                cx,
            );
            return;
        }
        let pending = self.canvases.review.pending.take().unwrap();
        if pending.request.decision == CanvasDecisionKind::Accept {
            let mut saved = pending.base.clone();
            saved.marks.extend_from_slice(&proposal.additions);
            saved.revision += 1;
            saved.preview = pending.request.preview.unwrap();
            let can_apply = self
                .canvases
                .draft
                .as_ref()
                .is_some_and(|draft| draft.saved.as_ref() == Some(&pending.base))
                && !self.canvas_dirty(cx);
            if can_apply && let Some(surface) = &self.canvases.editor {
                let additions = crate::canvas_adapter::into_shapes(proposal.additions.clone());
                match surface
                    .editor
                    .update(cx, |editor, cx| editor.append_additions(additions, cx))
                {
                    Ok(()) => {
                        self.canvases.draft.as_mut().unwrap().saved = Some(saved.clone());
                        // a receipt can change marks after read-only presentation froze them.
                        self.canvases.freeze_generation += 1;
                        self.canvases.freeze_queued = None;
                        if let Some(surface) = &mut self.canvases.editor {
                            surface.frozen = false;
                            if let Some(image) = surface.frozen_draft.take() {
                                cx.drop_image(image);
                            }
                        }
                    }
                    Err(error) => self.canvas_failed(
                        format!("Accepted on server; local draft retained: {error}"),
                        cx,
                    ),
                }
            } else {
                self.canvases.error = Some("Accepted on server. Your changed local draft is retained; open latest alongside it.".into());
            }
            if !self
                .canvases
                .scenes
                .iter()
                .any(|s| s.id == saved.id && s.revision == saved.revision)
            {
                self.canvases.scenes.push(saved);
            }
        }
        if let Some(old) = self
            .canvases
            .review
            .proposals
            .iter_mut()
            .find(|p| p.request == proposal.request)
        {
            *old = proposal;
        }
        self.clear_canvas_ghost(cx);
        if let Some(surface) = &self.canvases.editor {
            surface
                .editor
                .update(cx, crate::annotation::Editor::finish_saving);
        }
        cx.notify();
    }

    /// A durable receipt can settle a lost response, but proposal status alone
    /// cannot prove that this exact operation succeeded.
    pub(super) fn reconcile_canvas_review(
        &mut self,
        decisions: &[CanvasDecision],
        cx: &mut Context<Self>,
    ) {
        let receipt = self.canvases.review.pending.as_ref().and_then(|pending| {
            decisions
                .iter()
                .find(|d| **d == pending.request)
                .and_then(|_| {
                    self.canvases
                        .review
                        .proposals
                        .iter()
                        .find(|p| p.request == pending.request.proposal)
                        .cloned()
                        .map(|p| (pending.request.operation.clone(), p))
                })
        });
        if let Some((operation, proposal)) = receipt {
            self.complete_canvas_decision(&operation, proposal, cx);
        }
        if let Some(ask) = &self.canvases.review.ask
            && ask
                .pending
                .as_ref()
                .is_some_and(|input| self.transcript.state.seen(&input.id))
        {
            self.canvases.review.ask = None;
        }
        // a closed owner's complete history is definitive: no undecided
        // operation can commit after close, and earlier receipts remain visible.
        if self.transcript.state.closed {
            if self.canvases.review.pending.take().is_some() {
                self.canvas_failed(
                    "Session closed without recording this decision. Your local draft is retained."
                        .into(),
                    cx,
                );
            }
            if let Some(ask) = &mut self.canvases.review.ask {
                ask.pending = None;
                ask.sending = false;
                ask.editor
                    .update(cx, |editor, cx| editor.set_enabled(true, cx));
            }
        }
        let show = self
            .canvases
            .review
            .showing
            .as_ref()
            .and_then(|r| self.canvases.review.proposal(r));
        if show.is_none_or(|p| p.decision.is_some()) {
            self.clear_canvas_ghost(cx);
        }
    }
}
