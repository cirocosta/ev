//! Read-only revision comparison and an independent restore-as-new transaction.
//!
//! Reading history never loads a scene into the human's editor. At most two
//! bounded snapshots are projected by one worker, only when the selection changes.

use std::sync::Arc;

use ev_gui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, prelude::*, px};
use ev_protocol::{CanvasSave, CanvasScene, CanvasState};

use super::{Library, SessionView};
use crate::annotation::geometry::Source;

#[cfg(test)]
#[path = "canvas_history_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct History {
    visible: bool,
    selected: Option<Snapshot>,
    latest: Option<Snapshot>,
    preparing: bool,
    confirm: Option<CanvasSave>,
    pending: Option<CanvasSave>,
    sending: bool,
    error: Option<String>,
    notice: Option<String>,
}

struct Snapshot {
    scene: CanvasScene,
    image: Option<Arc<ev_gui::RenderImage>>,
    failed: bool,
}

impl Snapshot {
    fn new(scene: CanvasScene) -> Self {
        Self {
            scene,
            image: None,
            failed: false,
        }
    }

    fn render(&self, label: &'static str) -> AnyElement {
        let mut frame = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(format!("{label} · revision {}", self.scene.revision));
        frame = if let Some(image) = &self.image {
            frame.child(
                ev_gui::img(image.clone())
                    .object_fit(ev_gui::ObjectFit::Contain)
                    .flex_1()
                    .min_h_0()
                    .w_full(),
            )
        } else {
            frame.child(if self.failed {
                "Snapshot unavailable"
            } else {
                "Preparing read-only snapshot..."
            })
        };
        frame.into_any_element()
    }

    fn free(&mut self, cx: &mut ev_gui::App) {
        if let Some(image) = self.image.take() {
            cx.drop_image(image);
        }
    }
}

impl History {
    pub(super) fn free(&mut self, cx: &mut ev_gui::App) {
        for snapshot in [&mut self.selected, &mut self.latest].into_iter().flatten() {
            snapshot.free(cx);
        }
    }

    /// A follow/reset can prove an uncertain append, but never changes its identity.
    pub(super) fn reconcile(&mut self, state: &CanvasState) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| state.saves.iter().any(|save| save == pending))
        {
            self.restored();
        }
    }

    fn restored(&mut self) {
        if let Some(save) = self.pending.take() {
            self.notice = Some(format!(
                "Restored as new revision {}. Your open draft is unchanged.",
                save.scene.revision
            ));
            self.error = None;
        }
    }
}

impl Library {
    fn latest_scene(&self, id: &str) -> Option<&CanvasScene> {
        self.scenes
            .iter()
            .filter(|scene| scene.id == id)
            .max_by_key(|scene| scene.revision)
    }

    fn remember_revision(&mut self, scene: CanvasScene) {
        if !self
            .scenes
            .iter()
            .any(|old| old.id == scene.id && old.revision == scene.revision)
        {
            self.scenes.push(scene);
        }
    }
}

fn restore_request(selected: &CanvasScene, latest: &CanvasScene) -> Result<CanvasSave, String> {
    selected.validate()?;
    latest.validate()?;
    if selected.id != latest.id {
        return Err("Choose a revision of the same canvas".into());
    }
    let mut scene = selected.clone();
    scene.revision = latest
        .revision
        .checked_add(1)
        .ok_or("Canvas revision limit reached")?;
    Ok(CanvasSave {
        operation: ev_client::new_input_id(),
        expected_revision: latest.revision,
        scene,
    })
}

impl SessionView {
    pub(in crate::session) fn canvas_history_has_pending(&self) -> bool {
        self.canvases.history.pending.is_some() || self.canvases.history.sending
    }

    pub(super) fn open_canvas_history(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.initial.is_some() {
            return;
        }
        // reopening keeps the chosen historical revision and any unresolved restore.
        let chosen = self
            .canvases
            .history
            .selected
            .as_ref()
            .map(|s| s.scene.id.as_str());
        if chosen != Some(id) {
            if self.canvas_history_has_pending() {
                self.canvases.history.visible = true;
                self.canvases.history.error =
                    Some("Resolve the pending restore before choosing another canvas".into());
                self.canvas_history_changed(cx);
                return;
            }
            let scene = self
                .canvases
                .draft
                .as_ref()
                .and_then(|draft| draft.saved.as_ref())
                .filter(|scene| scene.id == id)
                .or_else(|| self.canvases.latest_scene(id))
                .cloned();
            let Some(scene) = scene else {
                return;
            };
            self.canvases.history.free(cx);
            self.canvases.history.selected = Some(Snapshot::new(scene));
            self.canvases.history.latest = None;
            self.canvases.history.confirm = None;
            self.canvases.history.error = None;
            self.canvases.history.notice = None;
        }
        self.canvases.history.visible = true;
        self.canvas_history_changed(cx);
    }

    fn select_canvas_revision(&mut self, scene: CanvasScene, cx: &mut Context<Self>) {
        if self.canvas_history_has_pending() {
            return;
        }
        if let Some(old) = &mut self.canvases.history.selected {
            old.free(cx);
        }
        self.canvases.history.selected = Some(Snapshot::new(scene));
        self.canvases.history.confirm = None;
        self.canvases.history.error = None;
        self.canvases.history.notice = None;
        self.canvas_history_changed(cx);
    }

    /// Called after authoritative history changes; the editor and draft stay intact.
    pub(in crate::session) fn canvas_history_changed(&mut self, cx: &mut Context<Self>) {
        let latest = self
            .canvases
            .history
            .selected
            .as_ref()
            .and_then(|selected| self.canvases.latest_scene(&selected.scene.id))
            .cloned();
        if let Some(latest) = latest {
            let previous = self
                .canvases
                .history
                .latest
                .as_ref()
                .map(|s| (&s.scene.id, s.scene.revision));
            if previous != Some((&latest.id, latest.revision)) {
                if let Some(old) = &mut self.canvases.history.latest {
                    old.free(cx);
                }
                self.canvases.history.latest = Some(Snapshot::new(latest));
            }
        }
        self.prepare_canvas_history(cx);
        cx.notify();
    }

    fn prepare_canvas_history(&mut self, cx: &mut Context<Self>) {
        let history = &mut self.canvases.history;
        if !history.visible || history.preparing {
            return;
        }
        let scenes = [&history.selected, &history.latest]
            .into_iter()
            .flatten()
            .filter(|s| s.image.is_none() && !s.failed)
            .map(|s| s.scene.clone())
            .collect::<Vec<_>>();
        if scenes.is_empty() {
            return;
        }
        history.preparing = true;
        cx.spawn(async move |this, cx| {
            let projections = cx
                .background_executor()
                .spawn(async move {
                    scenes
                        .into_iter()
                        .map(|scene| {
                            let result = scene.validate().and_then(|()| {
                                let shapes =
                                    crate::canvas_adapter::into_shapes(scene.marks.clone())
                                        .into_iter()
                                        .map(|(_, shape)| shape)
                                        .collect::<Vec<_>>();
                                Source::blank(scene.width, scene.height)
                                    .export(&shapes)
                                    .and_then(|bytes| {
                                        image::load_from_memory(&bytes)
                                            .map(|image| image.to_rgba8())
                                            .map_err(|e| e.to_string())
                                    })
                            });
                            (scene.id, scene.revision, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let history = &mut view.canvases.history;
                history.preparing = false;
                if !history.visible {
                    return;
                }
                for (id, revision, result) in projections {
                    for snapshot in [&mut history.selected, &mut history.latest]
                        .into_iter()
                        .flatten()
                    {
                        if snapshot.scene.id != id
                            || snapshot.scene.revision != revision
                            || snapshot.image.is_some()
                        {
                            continue;
                        }
                        match &result {
                            Ok(pixels) => {
                                snapshot.image = Some(crate::images::texture(pixels.clone()));
                            }
                            Err(error) => {
                                snapshot.failed = true;
                                history.error =
                                    Some(format!("Could not display revision: {error}"));
                            }
                        }
                    }
                }
                // selection changes coalesce behind the one in-flight worker.
                view.prepare_canvas_history(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn canvas_restore_allowed(&self) -> bool {
        self.initial.is_none()
            && !self.transcript.state.closed
            && self.takes().is_none()
            && !self.canvases.loading
            && !self.canvases.history.sending
            && !self.canvases.review.pending()
            && self
                .canvases
                .draft
                .as_ref()
                .is_none_or(|draft| draft.pending.is_none())
    }

    fn confirm_canvas_restore(&mut self, cx: &mut Context<Self>) {
        if !self.canvas_restore_allowed() || self.canvas_history_has_pending() {
            return;
        }
        let Some(selected) = &self.canvases.history.selected else {
            return;
        };
        let Some(latest) = self.canvases.latest_scene(&selected.scene.id) else {
            return;
        };
        match restore_request(&selected.scene, latest) {
            Ok(save) => self.canvases.history.confirm = Some(save),
            Err(error) => self.canvases.history.error = Some(error),
        }
        cx.notify();
    }

    fn restore_canvas_revision(&mut self, cx: &mut Context<Self>) {
        if !self.canvas_restore_allowed() {
            return;
        }
        let retrying = self.canvases.history.pending.is_some();
        let save = if let Some(pending) = &self.canvases.history.pending {
            pending.clone()
        } else if let Some(save) = self.canvases.history.confirm.take() {
            if self
                .canvases
                .latest_scene(&save.scene.id)
                .map(|s| s.revision)
                != Some(save.expected_revision)
            {
                self.canvases.history.error = Some("Latest revision changed. Review latest and confirm a new restore; your draft and historical selection are retained.".into());
                cx.notify();
                return;
            }
            self.canvases.history.pending = Some(save.clone());
            save
        } else {
            return;
        };
        let operation = save.operation.clone();
        let client = self.client.clone();
        let session = self.id.clone();
        self.canvases.history.sending = true;
        self.canvases.loading = true;
        self.canvases.history.error = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.canvas_save(&session, &save) }).await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                view.canvases.history.sending = false;
                // a follow receipt may already have resolved this exact request.
                if view.canvases.history.pending.as_ref().is_none_or(|pending| pending.operation != operation) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(scene) if view.canvases.history.pending.as_ref().is_some_and(|save| save.scene == scene) => {
                        view.canvases.remember_revision(scene);
                        view.canvases.history.restored();
                    }
                    Ok(_) => view.canvases.history.error = Some("Restore returned a different revision. Outcome unknown; retry keeps the same operation.".into()),
                    Err(error) => {
                        if error.code() == Some("not_controller") { view.steering.taken(); }
                        let refused = matches!(&error, ev_client::Error::Refused { status: 400..=499, .. })
                            && !matches!(&error, ev_client::Error::Refused { status: 408, .. });
                        // admission runs before receipt lookup, so a refused retry
                        // does not generally resolve the earlier unknown append.
                        let checked_receipt = error.code() == Some("conflict")
                            && matches!(&error, ev_client::Error::Refused { status: 409, .. });
                        if refused && (!retrying || checked_receipt) {
                            view.canvases.history.pending = None;
                            view.canvases.history.error = Some(format!("Restore refused: {error}. Your draft and historical selection are retained. Refresh latest before confirming another restore."));
                        } else {
                            view.canvases.history.error = Some(format!("Restore outcome unknown: {error}. Retry keeps the exact operation and revision."));
                        }
                    }
                }
                view.canvas_history_changed(cx);
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn canvas_history_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let history = &self.canvases.history;
        if !history.visible {
            return None;
        }
        let selected = history.selected.as_ref()?;
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .px_2()
                .py_1()
                .rounded_md()
                .bg(crate::theme::hover())
                .cursor_pointer()
                .child(label)
        };
        let mut controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                button("canvas-history-refresh", "Refresh latest")
                    .on_click(cx.listener(|view, _, _, cx| view.refresh_canvases(cx))),
            )
            .child(
                button("canvas-history-close", "Close history").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.canvases.history.visible = false;
                        view.canvases.history.confirm = None;
                        view.canvases.history.free(cx);
                        cx.notify();
                    },
                )),
            );
        if self.canvas_restore_allowed() {
            controls = if history.pending.is_some() {
                controls.child(
                    button("canvas-history-retry", "Retry exact restore")
                        .on_click(cx.listener(|view, _, _, cx| view.restore_canvas_revision(cx))),
                )
            } else {
                controls.child(
                    button("canvas-history-restore", "Restore as new revision")
                        .on_click(cx.listener(|view, _, _, cx| view.confirm_canvas_restore(cx))),
                )
            };
        }
        let mut panel = div()
            .id("canvas-history-panel")
            .debug_selector(|| "canvas-history-panel".into())
            .flex()
            .flex_col()
            .gap_2()
            .w(ev_gui::relative(0.48))
            .h_full()
            .min_h_0()
            .min_w_0()
            .p_2()
            .child(format!(
                "{} · saved revision history (read-only)",
                selected.scene.name
            ))
            .child(controls);
        if self.transcript.state.closed {
            panel = panel.child("Restore unavailable: session closed");
        } else if self.takes().is_some() {
            panel = panel.child("Restore unavailable: another client controls the session");
        }
        if history.pending.is_some() {
            panel = panel.child(if history.sending { "Restoring as a new revision..." } else { "Restore outcome unresolved. Close history keeps this request; reopen to retry exactly." });
        }
        if let Some(error) = &history.error {
            panel = panel.child(
                div()
                    .text_color(crate::theme::danger())
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &history.notice {
            panel = panel.child(notice.clone());
        }
        if let Some(save) = &history.confirm {
            panel = panel.child(div().flex().flex_col().gap_1()
                .child(format!("Copy revision {} as NEW revision {} against latest {}? Past revisions and your draft will not change.", selected.scene.revision, save.scene.revision, save.expected_revision))
                .when(self.canvas_restore_allowed(), |confirmation| confirmation.child(button("canvas-history-confirm", "Confirm restore as new revision").on_click(cx.listener(|view, _, _, cx| view.restore_canvas_revision(cx)))))
                .child(button("canvas-history-cancel", "Cancel restore").on_click(cx.listener(|view, _, _, cx| {
                    view.canvases.history.confirm = None;
                    cx.notify();
                }))));
        }
        panel = panel.child(self.canvas_revision_list(&selected.scene, cx));
        for (label, snapshot) in [
            ("Historical snapshot", Some(selected)),
            ("Latest saved alongside your draft", history.latest.as_ref()),
        ] {
            if let Some(snapshot) = snapshot {
                panel = panel.child(snapshot.render(label));
            }
        }
        Some(panel.into_any_element())
    }

    fn canvas_revision_list(&self, selected: &CanvasScene, cx: &mut Context<Self>) -> AnyElement {
        let mut revisions = self
            .canvases
            .scenes
            .iter()
            .filter(|scene| scene.id == selected.id)
            .collect::<Vec<_>>();
        revisions.sort_by_key(|scene| std::cmp::Reverse(scene.revision));
        let mut list = div()
            .id("canvas-history-list")
            .flex()
            .flex_col()
            .max_h(px(96.))
            .overflow_y_scroll();
        for scene in revisions {
            let id = scene.id.clone();
            let revision = scene.revision;
            let label = format!(
                "Revision {revision}{}",
                if revision == selected.revision {
                    " · viewing"
                } else {
                    ""
                }
            );
            list = list.child(
                div()
                    .id(("canvas-history-revision", revision))
                    .debug_selector(move || format!("canvas-history-revision-{revision}"))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let scene = view
                            .canvases
                            .scenes
                            .iter()
                            .find(|scene| scene.id == id && scene.revision == revision)
                            .cloned();
                        if let Some(scene) = scene {
                            view.select_canvas_revision(scene, cx);
                        }
                    })),
            );
        }
        list.into_any_element()
    }
}
