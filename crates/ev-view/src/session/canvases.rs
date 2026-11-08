//! Local state for session-owned canvas revisions.
//!
//! A draft and an in-flight save are separate: a lost response must not cause
//! a retry to use a different operation or snapshot.

use std::sync::Arc;

use ev_gui::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement, Styled, Subscription,
    Window, anchored, deferred, div, point, prelude::*, px,
};
use ev_protocol::{CanvasMark, CanvasSave, CanvasScene, CanvasState};

#[path = "canvas_history.rs"]
mod history;

use super::SessionView;

#[path = "canvas_review.rs"]
mod review;
use crate::annotation::{
    Editor, EditorEvent, Toolbar,
    geometry::{Color, Source, Tool},
};

#[path = "canvas_local.rs"]
mod local;
pub(crate) use local::Transfer;

#[cfg(test)]
#[path = "canvas_local_tests.rs"]
mod local_tests;

#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent confirmation choices and one-shot save continuations"
)]
pub(super) struct Library {
    pub(super) scenes: Vec<CanvasScene>,
    review: review::Review,
    pub(super) local: Vec<Transfer>,
    history: history::History,
    pub(super) draft: Option<Draft>,
    editor: Option<Surface>,
    pub(super) loading: bool,
    taking_control: bool,
    error: Option<String>,
    confirm_close: bool,
    close_after_save: bool,
    confirm_attach: bool,
    attach_after_save: bool,
    show_scenes: bool,
    history_generation: u64,
    freeze_generation: u64,
    freeze_running: bool,
    freeze_queued: Option<Freeze>,
}

struct Freeze {
    generation: u64,
    width: u32,
    height: u32,
    shapes: Vec<crate::annotation::geometry::Shape>,
}

struct Surface {
    editor: Entity<Editor>,
    toolbar: Entity<Toolbar>,
    image: Arc<ev_gui::RenderImage>,
    readonly_image: Option<Arc<ev_gui::RenderImage>>,
    frozen_draft: Option<Arc<ev_gui::RenderImage>>,
    frozen: bool,
    _events: Subscription,
    _changes: Subscription,
}

impl Library {
    pub(super) fn is_open(&self) -> bool {
        self.editor.is_some()
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &ev_gui::App) -> bool {
        let Some(surface) = &self.editor else {
            return false;
        };
        if !self.review.focus(window, cx) {
            surface.editor.read(cx).focus(window);
        }
        true
    }

    pub(super) fn new(cx: &mut Context<SessionView>) -> Self {
        cx.on_release(|view, cx| {
            view.canvases.free(cx);
            view.canvases.history.free(cx);
        })
        .detach();
        Self::default()
    }

    fn free(&mut self, cx: &mut ev_gui::App) {
        self.freeze_generation += 1;
        self.freeze_queued = None;
        if let Some(surface) = self.editor.take() {
            cx.drop_image(surface.image);
            if let Some(image) = surface.frozen_draft {
                cx.drop_image(image);
            }
            if let Some(image) = surface.readonly_image {
                cx.drop_image(image);
            }
        }
    }

    /// Keep the complete server history; callers select the latest revision.
    pub(super) fn replace_history(&mut self, state: CanvasState) {
        self.review.replace(&state);
        self.history.reconcile(&state);
        self.scenes = state.scenes;
    }

    pub(super) fn latest(&self) -> Vec<&CanvasScene> {
        let mut latest: Vec<&CanvasScene> = Vec::new();
        for scene in &self.scenes {
            if let Some(old) = latest.iter_mut().find(|old| old.id == scene.id) {
                if scene.revision > old.revision {
                    *old = scene;
                }
            } else {
                latest.push(scene);
            }
        }
        latest
    }
}

pub(super) struct Draft {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) saved: Option<CanvasScene>,
    /// Retained unchanged until the owner returns a definitive outcome.
    pub(super) pending: Option<CanvasSave>,
}

impl Draft {
    pub(super) fn from_scene(scene: CanvasScene) -> Self {
        Self {
            id: scene.id.clone(),
            name: scene.name.clone(),
            width: scene.width,
            height: scene.height,
            saved: Some(scene),
            pending: None,
        }
    }

    pub(super) fn dirty(&self, marks: &[CanvasMark]) -> bool {
        self.saved.as_ref().is_none_or(|saved| {
            self.name != saved.name
                || self.width != saved.width
                || self.height != saved.height
                || marks != saved.marks
        })
    }

    pub(super) fn expected_revision(&self) -> u64 {
        self.saved.as_ref().map_or(0, |scene| scene.revision)
    }

    /// Do not accept a response for a different operation's snapshot.
    pub(super) fn saved(&mut self, scene: CanvasScene) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|save| save.scene == scene)
        {
            return false;
        }
        self.pending = None;
        self.saved = Some(scene);
        true
    }
}

impl SessionView {
    pub(super) fn open_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvases.editor.is_some() || self.attaching.preview.is_some() {
            return;
        }
        if self.initial.as_ref().is_some_and(|state| state.pending) {
            self.canvas_failed(
                "The first message is transferring your local canvases".into(),
                cx,
            );
            return;
        }
        if self.initial.is_some() && self.canvases.local.len() >= 8 {
            let scene = self.canvases.local[0].save.scene.clone();
            self.open_canvas_draft(Draft::from_scene(scene), window, cx);
            self.canvases.show_scenes = true;
            self.canvases.error =
                Some("The local canvas limit is 8. Open an existing canvas.".into());
            return;
        }
        let draft = Draft {
            id: ev_client::new_input_id(),
            name: if self.initial.is_some() {
                format!("Canvas {}", self.canvases.local.len() + 1)
            } else {
                "Canvas".into()
            },
            width: 1024,
            height: 768,
            saved: None,
            pending: None,
        };
        self.open_canvas_draft(draft, window, cx);
        self.refresh_canvases(cx);
    }

    fn open_canvas_draft(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let source = Source::blank(draft.width, draft.height);
        let image = crate::images::texture(source.pixels);
        let width = draft.width;
        let height = draft.height;
        let marks = draft
            .saved
            .as_ref()
            .map(|s| s.marks.clone())
            .unwrap_or_default();
        let readonly_image = if self.transcript.state.closed || self.takes().is_some() {
            let shapes = crate::canvas_adapter::into_shapes(marks.clone())
                .into_iter()
                .map(|(_, shape)| shape)
                .collect::<Vec<_>>();
            match Source::blank(width, height)
                .export(&shapes)
                .and_then(|bytes| {
                    image::load_from_memory(&bytes)
                        .map(|image| crate::images::texture(image.to_rgba8()))
                        .map_err(|error| error.to_string())
                }) {
                Ok(image) => Some(image),
                Err(error) => {
                    self.canvases.error = Some(error);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(image.clone(), width, height, cx);
            editor.inline(Tool::Arrow, Color::Red);
            editor
        });
        if let Err(error) = editor.update(cx, |editor, cx| {
            editor.load_scene(crate::canvas_adapter::into_shapes(marks), cx)
        }) {
            self.canvases.error = Some(error);
            cx.notify();
            return;
        }
        let events = cx.subscribe(&editor, |view, _, event, cx| match event {
            EditorEvent::Cancel => view.close_canvas(cx),
            EditorEvent::Save(_) => view.save_canvas(cx),
        });
        let changes = cx.observe(&editor, |_, _, cx| cx.notify());
        let toolbar = cx.new(|cx| Toolbar::tools(editor.clone(), cx));
        if !self.transcript.state.closed && self.takes().is_none() {
            editor.read(cx).focus(window);
        }
        self.canvases.free(cx);
        self.canvases.draft = Some(draft);
        self.canvases.error = None;
        self.canvases.editor = Some(Surface {
            editor,
            toolbar,
            image,
            readonly_image,
            frozen_draft: None,
            frozen: false,
            _events: events,
            _changes: changes,
        });
        self.canvases.confirm_close = false;
        self.canvases.show_scenes = false;
        cx.notify();
    }

    fn canvas_marks(&self, cx: &ev_gui::App) -> Vec<CanvasMark> {
        self.canvases
            .editor
            .as_ref()
            .map_or_else(Vec::new, |surface| {
                crate::canvas_adapter::from_shapes(
                    surface
                        .editor
                        .read(cx)
                        .scene()
                        .map(|(id, shape)| (id.to_owned(), shape.clone()))
                        .collect(),
                )
            })
    }

    pub(super) fn canvas_dirty(&self, cx: &ev_gui::App) -> bool {
        if self
            .canvases
            .editor
            .as_ref()
            .is_some_and(|surface| surface.readonly_image.is_some())
        {
            return false;
        }
        self.canvases.editor.as_ref().is_some_and(|surface| {
            let editor = surface.editor.read(cx);
            editor.is_editing_label() || editor.has_active_mark()
        }) || self
            .canvases
            .draft
            .as_ref()
            .is_some_and(|draft| draft.dirty(&self.canvas_marks(cx)))
    }

    fn finish_canvas_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(surface) = &self.canvases.editor else {
            return false;
        };
        if surface.editor.read(cx).has_active_mark() {
            self.canvases.error =
                Some("Finish the drawing gesture before saving or closing this canvas".into());
            cx.notify();
            return false;
        }
        surface.editor.update(cx, Editor::finish_label_edit)
    }

    fn close_canvas(&mut self, cx: &mut Context<Self>) {
        if !self.finish_canvas_edit(cx) {
            return;
        }
        if self.canvases.loading
            || self.canvases.review.blocks_close(cx)
            || self
                .canvases
                .draft
                .as_ref()
                .is_some_and(|draft| draft.pending.is_some())
        {
            self.canvases.error = Some(
                "Finish or cancel Ask, or resolve the pending canvas request before closing".into(),
            );
        } else if self.canvas_dirty(cx) {
            self.canvases.confirm_close = true;
        } else {
            self.discard_canvas(cx);
        }
        cx.notify();
    }

    pub(super) fn canvas_review_has_local_work(&self, cx: &ev_gui::App) -> bool {
        self.canvases.review.blocks_close(cx)
    }

    pub(super) fn update_canvas_state(&mut self, mut state: CanvasState, cx: &mut Context<Self>) {
        self.canvases.history_generation += 1;
        let saved = self
            .canvases
            .draft
            .as_ref()
            .and_then(|draft| draft.pending.as_ref())
            .and_then(|pending| state.saves.iter().find(|save| *save == pending))
            .cloned();
        let decisions = std::mem::take(&mut state.decisions);
        self.canvases.replace_history(state);
        if let Some(saved) = saved {
            self.complete_canvas_save(&saved.operation, &saved.scene, cx);
        }
        self.reconcile_canvas_review(&decisions, cx);
        self.canvas_history_changed(cx);
        self.panes.box_changed();
        cx.notify();
    }

    fn refresh_canvases(&mut self, cx: &mut Context<Self>) {
        if self.initial.is_some() || self.canvases.loading {
            return;
        }
        self.canvases.loading = true;
        let client = self.client.clone();
        let session = self.id.clone();
        let generation = self.canvases.history_generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.canvas_state(&session) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(state) if generation == view.canvases.history_generation => {
                        view.update_canvas_state(state, cx);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        view.canvases.error = Some(format!("Could not list canvases: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_canvas(&mut self, cx: &mut Context<Self>) {
        if !self.finish_canvas_edit(cx) {
            return;
        }
        if self.transcript.state.closed
            || self.takes().is_some()
            || self.canvases.loading
            || self.canvases.review.pending()
            || self.canvas_history_has_pending()
        {
            self.canvas_failed(
                "Canvas is read-only or another request is in progress".into(),
                cx,
            );
            return;
        }
        if self.initial.is_some() {
            self.save_local_canvas(cx);
            return;
        }
        let Some(draft) = self.canvases.draft.as_ref() else {
            return;
        };
        if let Some(save) = draft.pending.clone() {
            self.send_canvas(save, true, cx);
            return;
        }
        let marks = self.canvas_marks(cx);
        let shapes = self
            .canvases
            .editor
            .as_ref()
            .unwrap()
            .editor
            .read(cx)
            .shapes()
            .to_vec();
        let (id, name, width, height, expected_revision) = (
            draft.id.clone(),
            draft.name.clone(),
            draft.width,
            draft.height,
            draft.expected_revision(),
        );
        let operation = ev_client::new_input_id();
        let client = self.client.clone();
        let session = self.id.clone();
        self.canvases.loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = Source::blank(width, height).export(&shapes)?;
                    let prepared = crate::images::prepare(&bytes)?;
                    let mut preview = client
                        .upload(&session, prepared.mime, &prepared.bytes, &mut |_| {})
                        .map_err(|e| e.to_string())?;
                    preview.name = format!("{name}.png");
                    Ok::<_, String>(CanvasSave {
                        operation,
                        expected_revision,
                        scene: CanvasScene {
                            schema: ev_protocol::CANVAS_SCHEMA,
                            id,
                            name,
                            width,
                            height,
                            revision: expected_revision + 1,
                            marks,
                            preview,
                        },
                    })
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(save) => {
                        if let Some(draft) = view.canvases.draft.as_mut() {
                            draft.pending = Some(save.clone());
                        }
                        view.send_canvas(save, false, cx);
                    }
                    Err(error) => view.canvas_failed(error, cx),
                }
            });
        })
        .detach();
    }

    fn send_canvas(&mut self, save: CanvasSave, retrying: bool, cx: &mut Context<Self>) {
        if self.transcript.state.closed || self.takes().is_some() {
            self.canvas_failed(
                "Canvas is read-only while another client controls the session".into(),
                cx,
            );
            return;
        }
        let client = self.client.clone();
        let session = self.id.clone();
        self.canvases.loading = true;
        let operation = save.operation.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.canvas_save(&session, &save) }).await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                // a follow receipt may already have settled this exact save.
                if view.canvases.draft.as_ref().and_then(|draft| draft.pending.as_ref()).is_none_or(|pending| pending.operation != operation) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(scene) => view.complete_canvas_save(&operation, &scene, cx),
                    Err(error) => {
                        if error.code() == Some("not_controller") {
                            view.steering.taken();
                        }
                        let refused = matches!(&error, ev_client::Error::Refused { status: 400..=499, .. })
                            && !matches!(&error, ev_client::Error::Refused { status: 408, .. });
                        // admission precedes receipt lookup: a refused retry
                        // cannot disprove the earlier unknown append.
                        let checked_receipt = error.code() == Some("conflict")
                            && matches!(&error, ev_client::Error::Refused { status: 409, .. });
                        if refused && (!retrying || checked_receipt) {
                            if let Some(draft) = view.canvases.draft.as_mut() { draft.pending = None; }
                            let outcome = if checked_receipt { "Canvas conflict" } else { "Canvas refused" };
                            view.canvas_failed(format!("{outcome}: {error}. Your draft is retained."), cx);
                        } else {
                            view.canvas_failed(format!("Could not save canvas: {error}. Retry retains the same operation."), cx);
                        }
                    }
                }
            });
        }).detach();
    }

    fn complete_canvas_save(
        &mut self,
        operation: &str,
        scene: &CanvasScene,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.canvases.draft.as_mut().filter(|draft| {
            draft
                .pending
                .as_ref()
                .is_some_and(|save| save.operation == operation)
        }) else {
            return;
        };
        if !draft.saved(scene.clone()) {
            self.canvases.error =
                Some("Save returned a different scene; local work was retained".into());
            cx.notify();
            return;
        }
        // receipt reconciliation updates only the saved baseline, never the editor.
        if !self
            .canvases
            .scenes
            .iter()
            .any(|old| old.id == scene.id && old.revision == scene.revision)
        {
            self.canvases.scenes.push(scene.clone());
        }
        self.canvas_history_changed(cx);
        self.canvases.error = None;
        if let Some(surface) = &self.canvases.editor {
            surface.editor.update(cx, Editor::finish_saving);
        }
        if self.canvases.attach_after_save && !self.canvas_dirty(cx) {
            self.attaching.restore(std::slice::from_ref(&scene.preview));
        }
        self.canvases.attach_after_save = false;
        if self.canvases.close_after_save && !self.canvas_dirty(cx) {
            self.discard_canvas(cx);
        }
        self.canvases.close_after_save = false;
        cx.notify();
    }

    fn canvas_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.canvases.close_after_save = false;
        self.canvases.attach_after_save = false;
        self.canvases.error = Some(error.clone());
        if let Some(surface) = &self.canvases.editor {
            surface
                .editor
                .update(cx, |editor, cx| editor.fail(error, cx));
        }
        cx.notify();
    }

    fn take_canvas_control(&mut self, cx: &mut Context<Self>) {
        if self.canvases.taking_control || self.transcript.state.closed || self.showcase.offline() {
            return;
        }
        self.canvases.taking_control = true;
        self.run(
            true,
            |_, _| Ok(()),
            |view, result, cx| {
                view.canvases.taking_control = false;
                match result {
                    Ok(()) => {
                        if let Some(surface) = &mut view.canvases.editor
                            && let Some(image) = surface.readonly_image.take()
                        {
                            cx.drop_image(image);
                        }
                        view.canvases.error = None;
                    }
                    Err(error) => {
                        view.canvas_failed(format!("Could not take control: {error}"), cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn canvas_button(&mut self, cx: &mut Context<Self>) {
        if !self.finish_canvas_edit(cx) {
            self.canvases.close_after_save = false;
            self.canvases.attach_after_save = false;
            return;
        }
        let Some(surface) = self.canvases.editor.as_ref() else {
            return;
        };
        let editor = surface.editor.clone();
        editor.update(cx, Editor::done);
        if self.canvas_marks(cx).is_empty() {
            self.save_canvas(cx);
        }
    }

    fn start_canvas_freeze(&mut self, cx: &mut Context<Self>) {
        if self.canvases.freeze_running {
            return;
        }
        let Some(Freeze {
            generation,
            width,
            height,
            shapes,
        }) = self.canvases.freeze_queued.take()
        else {
            return;
        };
        self.canvases.freeze_running = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = Source::blank(width, height).export(&shapes)?;
                    image::load_from_memory(&bytes)
                        .map(|image| image.to_rgba8())
                        .map_err(|error| error.to_string())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_canvas_freeze(generation, result, cx);
            });
        })
        .detach();
    }

    fn finish_canvas_freeze(
        &mut self,
        generation: u64,
        result: Result<image::RgbaImage, String>,
        cx: &mut Context<Self>,
    ) {
        self.canvases.freeze_running = false;
        if generation == self.canvases.freeze_generation {
            match result {
                Ok(pixels) => {
                    if let Some(surface) = self.canvases.editor.as_mut() {
                        surface.frozen_draft = Some(crate::images::texture(pixels));
                    }
                }
                Err(error) => self.canvases.error = Some(error),
            }
        }
        self.start_canvas_freeze(cx);
        cx.notify();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one modal owns the document controls, confirmations, and drawing surface"
    )]
    pub(super) fn canvas_overlay(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let frozen = self.transcript.state.closed || self.takes().is_some();
        let surface = self.canvases.editor.as_mut()?;
        if frozen != surface.frozen {
            surface.frozen = frozen;
            self.canvases.freeze_generation += 1;
            self.canvases.freeze_queued = None;
            if frozen && surface.readonly_image.is_none() {
                // capture once per transition; rasterization never runs in render.
                let draft = self.canvases.draft.as_ref()?;
                self.canvases.freeze_queued = Some(Freeze {
                    generation: self.canvases.freeze_generation,
                    width: draft.width,
                    height: draft.height,
                    shapes: surface.editor.read(cx).shapes().to_vec(),
                });
            } else if let Some(image) = surface.frozen_draft.take() {
                cx.drop_image(image);
            }
        }
        self.start_canvas_freeze(cx);
        let surface = self.canvases.editor.as_ref()?;
        let draft = self.canvases.draft.as_ref()?;
        let dirty = self.canvas_dirty(cx);
        let read_only = self.transcript.state.closed
            || self.takes().is_some()
            || surface.readonly_image.is_some();
        let status = if self.transcript.state.closed {
            "read-only: session closed"
        } else if self.takes().is_some() {
            "read-only: another client controls the session"
        } else if read_only {
            "read-only: reopen after taking control"
        } else if self.canvases.loading {
            "saving or loading"
        } else if draft.pending.is_some() {
            "save outcome unknown"
        } else if dirty {
            "unsaved"
        } else if self.initial.is_some() {
            "saved locally in memory; transfers with the first message, not restart-recoverable"
        } else {
            "saved"
        };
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
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(format!(
                "{} · revision {} · {status}",
                draft.name,
                draft.expected_revision()
            ));
        if !read_only {
            header = header.child(surface.toolbar.clone()).child(
                button(
                    "canvas-save",
                    if self.initial.is_some() {
                        "Save locally"
                    } else {
                        "Save canvas"
                    },
                )
                .on_click(cx.listener(|view, _, _, cx| view.canvas_button(cx))),
            );
            header = header.child(button("canvas-attach", "Attach revision").on_click(
                cx.listener(|view, _, _, cx| {
                    if !view.finish_canvas_edit(cx) {
                        return;
                    }
                    if view.canvas_dirty(cx) {
                        view.canvases.confirm_attach = true;
                    } else {
                        view.attach_canvas_revision(cx);
                    }
                    cx.notify();
                }),
            ));
        }
        if self.initial.is_none()
            && let Some(saved) = &draft.saved
        {
            let id = saved.id.clone();
            header = header
                .child(button("canvas-history", "Revision history").on_click(
                    cx.listener(move |view, _, _, cx| view.open_canvas_history(&id, cx)),
                ));
            let latest_revision = self
                .canvases
                .latest()
                .into_iter()
                .find(|scene| scene.id == saved.id)
                .map_or(saved.revision, |scene| scene.revision);
            if latest_revision > saved.revision {
                let id = saved.id.clone();
                header = header
                    .child(format!(
                        "Open draft based on revision {}; latest saved is {}",
                        saved.revision, latest_revision
                    ))
                    .child(
                        button("canvas-open-latest", "Open latest alongside draft").on_click(
                            cx.listener(move |view, _, _, cx| {
                                view.open_canvas_history(&id, cx);
                            }),
                        ),
                    );
            }
        }
        if self.takes().is_some() && !self.transcript.state.closed {
            header = header.child(
                button("canvas-take-control", "Take control")
                    .on_click(cx.listener(|view, _, _, cx| view.take_canvas_control(cx))),
            );
        }
        header = header
            .child(
                button("canvas-library", "Canvases").on_click(cx.listener(|view, _, _, cx| {
                    view.canvases.show_scenes = !view.canvases.show_scenes;
                    cx.notify();
                })),
            )
            .child(
                button("canvas-close", "Close")
                    .on_click(cx.listener(|view, _, _, cx| view.close_canvas(cx))),
            );
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .w(px(f32::from(window.viewport_size().width) - 64.))
            .h(px(f32::from(window.viewport_size().height) - 64.))
            .bg(crate::theme::raised())
            .child(header);
        if let Some(error) = self.canvases.error.clone() {
            panel = panel.child(div().text_color(crate::theme::danger()).child(error));
            if self.initial.is_none()
                && let Some(saved) = &draft.saved
            {
                let id = saved.id.clone();
                panel = panel.child(
                    button("canvas-conflict-latest", "Open latest alongside draft").on_click(
                        cx.listener(move |view, _, _, cx| {
                            view.open_canvas_history(&id, cx);
                            view.refresh_canvases(cx);
                        }),
                    ),
                );
            }
        }
        panel = panel.child(self.canvas_review_panel(cx));
        if self.canvases.confirm_attach {
            panel =
                panel.child(
                    div()
                        .flex()
                        .gap_2()
                        .child("Save this revision before attaching?")
                        .child(button("canvas-save-attach", "Save and attach").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.canvases.attach_after_save = true;
                                view.canvases.confirm_attach = false;
                                view.canvas_button(cx);
                            }),
                        ))
                        .child(
                            button("canvas-cancel-attach", "Cancel").on_click(cx.listener(
                                |view, _, _, cx| {
                                    view.canvases.confirm_attach = false;
                                    cx.notify();
                                },
                            )),
                        ),
                );
        }
        if self.canvases.confirm_close {
            panel = panel.child(
                div()
                    .flex()
                    .gap_2()
                    .child(if self.initial.is_some() { "Unsaved canvas changes. Local canvases exist only in memory and cannot be recovered after restart." } else { "Unsaved canvas changes" })
                    .when(!read_only, |row| {
                        row.child(button("canvas-save-close", "Save and close").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.canvases.close_after_save = true;
                                view.canvases.confirm_close = false;
                                view.canvas_button(cx);
                            }),
                        ))
                    })
                    .child(
                        button("canvas-discard", "Discard changes")
                            .on_click(cx.listener(|view, _, _, cx| view.discard_canvas(cx))),
                    )
                    .child(button("canvas-keep", "Keep editing").on_click(cx.listener(
                        |view, _, _, cx| {
                            view.canvases.confirm_close = false;
                            cx.notify();
                        },
                    ))),
            );
        }
        if self.canvases.show_scenes {
            let mut list = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(if self.initial.is_some() {
                    "Local canvases (memory only)"
                } else {
                    "Saved canvases"
                });
            for (index, scene) in self.canvases.latest().into_iter().enumerate() {
                let scene = scene.clone();
                let label = format!("{} · revision {}", scene.name, scene.revision);
                let history_id = scene.id.clone();
                list = list.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .id(("canvas-scene", index))
                                .debug_selector(move || format!("canvas-scene-{index}"))
                                .cursor_pointer()
                                .child(label)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    if !view.finish_canvas_edit(cx) {
                                        return;
                                    }
                                    if view.canvases.loading
                                        || view.canvases.review.blocks_close(cx)
                                        || view.canvas_history_has_pending()
                                        || view
                                            .canvases
                                            .draft
                                            .as_ref()
                                            .is_some_and(|draft| draft.pending.is_some())
                                    {
                                        view.canvases.error = Some(
                                    "Resolve the pending request before opening another canvas"
                                        .into(),
                                );
                                        cx.notify();
                                        return;
                                    }
                                    let empty_new = view
                                        .canvases
                                        .draft
                                        .as_ref()
                                        .is_some_and(|draft| draft.saved.is_none())
                                        && view.canvases.editor.as_ref().is_some_and(|surface| {
                                            !surface.editor.read(cx).has_marks()
                                        });
                                    if view.canvas_dirty(cx) && !empty_new {
                                        view.canvases.error = Some(
                                    "Save or discard this draft before opening another canvas"
                                        .into(),
                                );
                                        cx.notify();
                                        return;
                                    }
                                    view.open_canvas_draft(
                                        Draft::from_scene(scene.clone()),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .when(self.initial.is_none(), |row| {
                            row.child(
                                div()
                                    .id(("canvas-scene-history", index))
                                    .debug_selector(move || format!("canvas-scene-history-{index}"))
                                    .cursor_pointer()
                                    .child("History")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.open_canvas_history(&history_id, cx);
                                    })),
                            )
                        }),
                );
            }
            panel = panel.child(list);
        }
        let content = if let Some(image) = surface
            .readonly_image
            .as_ref()
            .or(surface.frozen_draft.as_ref())
        {
            div()
                .debug_selector(|| "canvas-readonly-draft".into())
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(ev_gui::img(image.clone()).w_full().h_full()),
                )
        } else if read_only {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(div().flex_1().child(
                    "Read-only draft preview unavailable. The local draft is retained but cannot be edited or saved.",
                ))
        } else {
            div().flex().flex_1().min_w_0().min_h_0().child(
                div()
                    .debug_selector(|| "canvas-editor-frame".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(surface.editor.clone()),
            )
        };
        panel = panel.child(content.children(self.canvas_history_panel(cx)));
        let viewport = window.viewport_size();
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .occlude()
                        .w(viewport.width)
                        .h(viewport.height)
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(ev_gui::black().opacity(0.72))
                        .child(panel),
                ),
            )
            .with_priority(11)
            .into_any_element(),
        )
    }

    fn discard_canvas(&mut self, cx: &mut Context<Self>) {
        self.canvases.review.close_surface();
        self.canvases.free(cx);
        self.canvases.draft = None;
        self.canvases.confirm_close = false;
        self.canvases.close_after_save = false;
        self.canvases.show_scenes = false;
        self.panes.box_changed();
        cx.notify();
    }
}

#[cfg(test)]
#[path = "canvases_tests.rs"]
mod tests;
