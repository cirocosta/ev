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

use super::SessionView;
use crate::annotation::{
    Editor, EditorEvent, Toolbar,
    geometry::{Color, Source, Tool},
};

#[derive(Default)]
pub(super) struct Library {
    pub(super) scenes: Vec<CanvasScene>,
    pub(super) draft: Option<Draft>,
    editor: Option<Surface>,
    pub(super) loading: bool,
    taking_control: bool,
    error: Option<String>,
    confirm_close: bool,
    close_after_save: bool,
    confirm_attach: bool,
    attach_after_save: bool,
    show_library: bool,
}

struct Surface {
    editor: Entity<Editor>,
    toolbar: Entity<Toolbar>,
    image: Arc<ev_gui::RenderImage>,
    readonly_image: Option<Arc<ev_gui::RenderImage>>,
    _events: Subscription,
    _changes: Subscription,
}

impl Library {
    pub(super) fn new(cx: &mut Context<SessionView>) -> Self {
        cx.on_release(|view, cx| view.canvases.free(cx)).detach();
        Self::default()
    }

    fn free(&mut self, cx: &mut ev_gui::App) {
        if let Some(surface) = self.editor.take() {
            cx.drop_image(surface.image);
            if let Some(image) = surface.readonly_image {
                cx.drop_image(image);
            }
        }
    }

    /// Keep the complete server history; callers select the latest revision.
    pub(super) fn replace_history(&mut self, state: CanvasState) {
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
        let draft = Draft {
            id: ev_client::new_input_id(),
            name: "Canvas".into(),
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
            _events: events,
            _changes: changes,
        });
        self.canvases.confirm_close = false;
        self.canvases.show_library = false;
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
            || self
                .canvases
                .draft
                .as_ref()
                .is_some_and(|draft| draft.pending.is_some())
        {
            self.canvases.error =
                Some("Resolve the pending save before closing this canvas".into());
        } else if self.canvas_dirty(cx) {
            self.canvases.confirm_close = true;
        } else {
            self.discard_canvas(cx);
        }
        cx.notify();
    }

    fn refresh_canvases(&mut self, cx: &mut Context<Self>) {
        if self.canvases.loading {
            return;
        }
        self.canvases.loading = true;
        let client = self.client.clone();
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.canvas_state(&session) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(state) => view.canvases.replace_history(state),
                    Err(error) => {
                        view.canvases.error = Some(format!("Could not list canvases: {error}"))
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
        if self.transcript.state.closed || self.takes().is_some() || self.canvases.loading {
            self.canvas_failed(
                "Canvas is read-only or another request is in progress".into(),
                cx,
            );
            return;
        }
        let Some(draft) = self.canvases.draft.as_ref() else {
            return;
        };
        if let Some(save) = draft.pending.clone() {
            self.send_canvas(save, cx);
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
                        view.send_canvas(save, cx);
                    }
                    Err(error) => view.canvas_failed(error, cx),
                }
            });
        })
        .detach();
    }

    fn send_canvas(&mut self, save: CanvasSave, cx: &mut Context<Self>) {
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
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.canvas_save(&session, &save) }).await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(scene) => {
                        if view.canvases.draft.as_mut().is_some_and(|draft| draft.saved(scene.clone())) {
                            view.canvases.scenes.push(scene.clone());
                            view.canvases.error = None;
                            if let Some(surface) = &view.canvases.editor { surface.editor.update(cx, Editor::finish_saving); }
                            if view.canvases.attach_after_save && !view.canvas_dirty(cx) {
                                view.attaching.restore(std::slice::from_ref(&scene.preview));
                            }
                            view.canvases.attach_after_save = false;
                            if view.canvases.close_after_save && !view.canvas_dirty(cx) {
                                view.discard_canvas(cx);
                            }
                            view.canvases.close_after_save = false;
                        } else {
                            view.canvases.error = Some("Save returned a different scene; local work was retained".into());
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        if error.code() == Some("not_controller") {
                            view.steering.taken();
                        }
                        if matches!(&error, ev_client::Error::Refused { status: 409, .. }) {
                            if let Some(draft) = view.canvases.draft.as_mut() { draft.pending = None; }
                            view.canvas_failed(format!("Canvas conflict: {error}. Your draft is retained."), cx);
                        } else {
                            view.canvas_failed(format!("Could not save canvas: {error}. Retry retains the same operation."), cx);
                        }
                    }
                }
            });
        }).detach();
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
                        view.canvas_failed(format!("Could not take control: {error}"), cx)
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

    pub(super) fn canvas_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let surface = self.canvases.editor.as_ref()?;
        let draft = self.canvases.draft.as_ref()?;
        let dirty = self.canvas_dirty(cx);
        let read_only = self.transcript.state.closed
            || self.takes().is_some()
            || surface.readonly_image.is_some();
        let status = if self.transcript.state.closed {
            "read-only: session closed"
        } else if read_only {
            "read-only: another client controls the session"
        } else if self.canvases.loading {
            "saving or loading"
        } else if draft.pending.is_some() {
            "save outcome unknown"
        } else if dirty {
            "unsaved"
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
                button("canvas-save", "Save canvas")
                    .on_click(cx.listener(|view, _, _, cx| view.canvas_button(cx))),
            );
            header = header.child(button("canvas-attach", "Attach revision").on_click(
                cx.listener(|view, _, _, cx| {
                    if !view.finish_canvas_edit(cx) {
                        return;
                    }
                    if view.canvas_dirty(cx) {
                        view.canvases.confirm_attach = true;
                    } else if let Some(scene) = view
                        .canvases
                        .draft
                        .as_ref()
                        .and_then(|draft| draft.saved.as_ref())
                    {
                        view.attaching.restore(std::slice::from_ref(&scene.preview));
                    }
                    cx.notify();
                }),
            ));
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
                    view.canvases.show_library = !view.canvases.show_library;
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
        }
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
                    .child("Unsaved canvas changes")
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
        if self.canvases.show_library {
            let mut list = div().flex().flex_col().gap_1().child("Saved canvases");
            for (index, scene) in self.canvases.latest().into_iter().enumerate() {
                let scene = scene.clone();
                let label = format!("{} · revision {}", scene.name, scene.revision);
                list = list.child(
                    div()
                        .id(("canvas-scene", index))
                        .debug_selector(move || format!("canvas-scene-{index}").into())
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if !view.finish_canvas_edit(cx) {
                                return;
                            }
                            if view.canvases.loading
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
                            let empty_new =
                                view.canvases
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
                            view.open_canvas_draft(Draft::from_scene(scene.clone()), window, cx);
                        })),
                );
            }
            panel = panel.child(list);
        }
        panel = if let Some(image) = &surface.readonly_image {
            panel.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(ev_gui::img(image.clone()).w_full().h_full()),
            )
        } else if read_only {
            panel.child(div().flex_1().child(
                "Session closed. The local draft is retained but cannot be edited or saved.",
            ))
        } else {
            panel.child(
                div()
                    .debug_selector(|| "canvas-editor-frame".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(surface.editor.clone()),
            )
        };
        let viewport = window.viewport_size();
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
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
        self.canvases.free(cx);
        self.canvases.draft = None;
        self.canvases.confirm_close = false;
        self.canvases.close_after_save = false;
        self.canvases.show_library = false;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{Attachment, CANVAS_SCHEMA};

    fn scene(id: &str, revision: u64) -> CanvasScene {
        CanvasScene {
            schema: CANVAS_SCHEMA,
            id: id.into(),
            name: "Canvas".into(),
            width: 640,
            height: 640,
            revision,
            marks: vec![],
            preview: Attachment {
                name: "canvas.png".into(),
                mime: "image/png".into(),
                size: 1,
                width: 640,
                height: 640,
                reference: "blob".into(),
            },
        }
    }

    #[test]
    fn latest_uses_revision_not_wire_order_and_keeps_history() {
        let mut library = Library::default();
        library.replace_history(CanvasState {
            scenes: vec![scene("a", 2), scene("b", 1), scene("a", 1)],
            ..CanvasState::default()
        });
        assert_eq!(library.scenes.len(), 3);
        assert_eq!(
            library
                .latest()
                .iter()
                .map(|s| (s.id.as_str(), s.revision))
                .collect::<Vec<_>>(),
            vec![("a", 2), ("b", 1)]
        );
    }

    #[ev_gui::test]
    async fn save_attach_and_reopen_use_revision_snapshot(cx: &mut ev_gui::TestAppContext) {
        use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
        use std::io::{BufRead as _, Read as _, Write as _};
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let history = Arc::new(Mutex::new(Vec::<CanvasScene>::new()));
        let server_history = history.clone();
        let saves = Arc::new(Mutex::new(Vec::<CanvasSave>::new()));
        let server_saves = saves.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let reply = if head.starts_with("GET ") {
                    serde_json::to_vec(&CanvasState {
                        scenes: server_history.lock().unwrap().clone(),
                        ..CanvasState::default()
                    })
                    .unwrap()
                } else if head.contains("/canvases/revisions ") {
                    let save: CanvasSave = serde_json::from_slice(&body).unwrap();
                    let mut saves = server_saves.lock().unwrap();
                    saves.push(save.clone());
                    let attempt = saves.len();
                    if attempt <= 2 {
                        server_history.lock().unwrap().push(save.scene.clone());
                    }
                    if attempt == 2 {
                        continue;
                    }
                    serde_json::to_vec(&save.scene).unwrap()
                } else {
                    serde_json::to_vec(&Attachment {
                        reference: format!("blob-{}", server_history.lock().unwrap().len()),
                        name: "preview.png".into(),
                        mime: "image/png".into(),
                        width: 1024,
                        height: 768,
                        size: body.len() as u64,
                    })
                    .unwrap()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                )
                .unwrap();
                stream.write_all(&reply).unwrap();
            }
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "canvas-session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
        for _ in 0..200 {
            cx.run_until_parked();
            if !view.read_with(cx, |view, _| view.canvases.loading) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        cx.run_until_parked();
        let frame = cx
            .debug_bounds("canvas-editor-frame")
            .expect("canvas editor frame");
        assert!(frame.size.width > px(0.) && frame.size.height > px(0.));
        let editor_bounds = cx.debug_bounds("annotation-editor").expect("canvas editor");
        assert!(editor_bounds.size.width > px(0.) && editor_bounds.size.height > px(0.));
        assert!(cx.debug_bounds("annotation-Apply").is_none());
        assert!(cx.debug_bounds("annotation-Cancel").is_none());
        assert!(cx.debug_bounds("annotation-Arrow").is_some());
        let mark_id = "a".repeat(32);
        view.update(cx, |view, cx| {
            let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
            editor.update(cx, |editor, cx| {
                editor
                    .append_additions(
                        vec![(
                            mark_id.clone(),
                            Shape {
                                color: Color::Red,
                                mark: Mark::Line(Stroke {
                                    start: Position { x: 10., y: 10. },
                                    end: Position { x: 100., y: 100. },
                                    width: 4.,
                                }),
                            },
                        )],
                        cx,
                    )
                    .unwrap()
            });
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-save").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        for _ in 0..400 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| {
                view.canvases.draft.as_ref().unwrap().expected_revision() == 1
            }) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.canvases.draft.as_ref().unwrap().expected_revision(),
                1,
                "{:?}",
                view.canvases.error
            );
            assert!(!view.canvas_dirty(cx));
            assert_eq!(view.canvas_marks(cx)[0].id, mark_id);
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("annotation-error").is_none(),
            "a successful save must not leave an empty error banner"
        );
        let bounds = cx.debug_bounds("canvas-attach").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        let pinned = view.read_with(cx, |view, _| view.attaching.capture().0[0].clone());
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-close").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
        for _ in 0..200 {
            cx.run_until_parked();
            if !view.read_with(cx, |view, _| view.canvases.loading) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        let bounds = cx.debug_bounds("canvas-library").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-scene-0").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        view.read_with(cx, |view, cx| {
            assert_eq!(view.canvas_marks(cx)[0].id, mark_id);
            assert_eq!(view.attaching.capture().0[0], pinned);
        });
        view.update(cx, |view, cx| {
            let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
            editor.update(cx, |editor, cx| {
                editor
                    .append_additions(
                        vec![(
                            "b".repeat(32),
                            Shape {
                                color: Color::Blue,
                                mark: Mark::Line(Stroke {
                                    start: Position { x: 20., y: 20. },
                                    end: Position { x: 110., y: 110. },
                                    width: 4.,
                                }),
                            },
                        )],
                        cx,
                    )
                    .unwrap()
            });
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-save").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        for _ in 0..400 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.canvases.error.is_some()) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        view.read_with(cx, |view, _| {
            assert!(
                view.canvases.error.is_some(),
                "lost response must be reported"
            );
            assert!(view.canvases.draft.as_ref().unwrap().pending.is_some());
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-save").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        for _ in 0..400 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| {
                view.canvases.draft.as_ref().unwrap().expected_revision() == 2
            }) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.canvases.draft.as_ref().unwrap().expected_revision(),
                2,
                "{:?}",
                view.canvases.error
            );
            assert_eq!(view.attaching.capture().0[0], pinned);
        });
        let requests = saves.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[1], requests[2],
            "retry must preserve the operation and snapshot"
        );
        assert_eq!(history.lock().unwrap().len(), 2);
        drop(requests);
        view.update(cx, |view, cx| {
            view.steering.set_controller("other".into());
            cx.notify();
        });
        cx.run_until_parked();
        let take = cx
            .debug_bounds("canvas-take-control")
            .expect("explicit control action");
        cx.simulate_click(take.center(), ev_gui::Modifiers::default());
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.takes().is_none()) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        view.read_with(cx, |view, _| {
            assert!(view.takes().is_none(), "{:?}", view.canvases.error)
        });
    }

    #[ev_gui::test]
    fn dirty_close_keeps_draft_and_closed_session_is_read_only(cx: &mut ev_gui::TestAppContext) {
        use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
        let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "canvas-session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        let saved = scene(&"a".repeat(32), 1);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved.clone()), window, cx)
            })
        });
        view.update(cx, |view, cx| {
            let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
            editor.update(cx, |editor, cx| {
                editor
                    .append_additions(
                        vec![(
                            "b".repeat(32),
                            Shape {
                                color: Color::Red,
                                mark: Mark::Line(Stroke {
                                    start: Position { x: 10., y: 10. },
                                    end: Position { x: 100., y: 100. },
                                    width: 4.,
                                }),
                            },
                        )],
                        cx,
                    )
                    .unwrap()
            });
            view.close_canvas(cx);
            assert!(view.canvases.confirm_close);
            assert!(view.has_image_edit(cx));
            assert_eq!(view.canvas_marks(cx).len(), 1);
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-keep").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        view.read_with(cx, |view, cx| {
            assert!(!view.canvases.confirm_close);
            assert_eq!(view.canvas_marks(cx).len(), 1);
        });
        view.update(cx, |view, cx| {
            view.discard_canvas(cx);
            view.transcript.state.closed = true;
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved.clone()), window, cx)
            })
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(
                view.canvases
                    .editor
                    .as_ref()
                    .unwrap()
                    .readonly_image
                    .is_some()
            );
            assert!(!view.has_image_edit(cx));
        });
        assert!(cx.debug_bounds("canvas-save").is_none());
        assert!(cx.debug_bounds("canvas-attach").is_none());
        view.update(cx, |view, cx| {
            view.discard_canvas(cx);
            view.transcript.state.closed = false;
            view.steering.set_controller("another-client".into());
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved), window, cx)
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("canvas-save").is_none());
        view.read_with(cx, |view, _| {
            assert!(
                view.canvases
                    .editor
                    .as_ref()
                    .unwrap()
                    .readonly_image
                    .is_some()
            );
            assert_eq!(view.steering.controller, "another-client");
        });
    }

    #[ev_gui::test]
    async fn failed_upload_retains_editor_and_close_choice(cx: &mut ev_gui::TestAppContext) {
        use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
        use std::time::Duration;
        let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "canvas-session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        let saved = scene(&"a".repeat(32), 1);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved), window, cx)
            })
        });
        view.update(cx, |view, cx| {
            let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
            editor.update(cx, |editor, cx| {
                editor
                    .append_additions(
                        vec![(
                            "b".repeat(32),
                            Shape {
                                color: Color::Red,
                                mark: Mark::Line(Stroke {
                                    start: Position { x: 10., y: 10. },
                                    end: Position { x: 100., y: 100. },
                                    width: 4.,
                                }),
                            },
                        )],
                        cx,
                    )
                    .unwrap()
            });
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("canvas-save").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        for _ in 0..400 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.canvases.error.is_some()) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        view.update(cx, |view, cx| {
            assert!(view.canvases.error.is_some());
            assert_eq!(view.canvas_marks(cx)[0].id, "b".repeat(32));
            assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 1);
            view.close_canvas(cx);
            assert!(view.canvases.confirm_close);
        });
    }

    #[ev_gui::test]
    async fn conflict_keeps_local_editor_and_saved_base(cx: &mut ev_gui::TestAppContext) {
        use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
        use std::io::{Read as _, Write as _};
        use std::time::Duration;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        std::thread::spawn(move || {
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut header = Vec::new();
                let mut byte = [0];
                while !header.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                let head = String::from_utf8(header).unwrap();
                if head.starts_with("GET ") {
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .unwrap();
                    continue;
                }
                let len: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap_or_else(|| panic!("missing content-length: {head}"));
                let mut body = vec![0; len];
                stream.read_exact(&mut body).unwrap();
                let reply = br#"{"error":"revision conflict","code":"conflict"}"#;
                write!(
                    stream,
                    "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                )
                .unwrap();
                stream.write_all(reply).unwrap();
                break;
            }
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "canvas-session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        let saved = scene(&"a".repeat(32), 1);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved.clone()), window, cx)
            })
        });
        view.update(cx, |view, cx| {
            let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
            editor.update(cx, |editor, cx| {
                editor
                    .append_additions(
                        vec![(
                            "b".repeat(32),
                            Shape {
                                color: Color::Red,
                                mark: Mark::Line(Stroke {
                                    start: Position { x: 10., y: 10. },
                                    end: Position { x: 100., y: 100. },
                                    width: 4.,
                                }),
                            },
                        )],
                        cx,
                    )
                    .unwrap()
            });
            let mut next = saved.clone();
            next.revision = 2;
            next.marks = view.canvas_marks(cx);
            let save = CanvasSave {
                operation: "c".repeat(32),
                expected_revision: 1,
                scene: next,
            };
            view.canvases.draft.as_mut().unwrap().pending = Some(save.clone());
            view.send_canvas(save, cx);
        });
        for _ in 0..400 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.canvases.error.is_some()) {
                break;
            }
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(5));
                })
                .await;
        }
        view.read_with(cx, |view, cx| {
            assert!(view.canvases.error.as_ref().unwrap().contains("conflict"));
            assert_eq!(
                view.canvases.draft.as_ref().unwrap().saved.as_ref(),
                Some(&saved)
            );
            assert!(view.canvases.draft.as_ref().unwrap().pending.is_none());
            assert_eq!(view.canvas_marks(cx)[0].id, "b".repeat(32));
            assert!(view.canvas_dirty(cx));
        });
    }

    #[ev_gui::test]
    fn label_edit_is_finished_before_dirty_close(cx: &mut ev_gui::TestAppContext) {
        let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
        let (view, cx) = cx.add_window_view(|_, cx| {
            cx.bind_keys(ev_view_ui::editor::bindings());
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "canvas-session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        let saved = scene(&"a".repeat(32), 1);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved), window, cx)
            })
        });
        cx.run_until_parked();
        let text = cx.debug_bounds("annotation-Text").unwrap();
        cx.simulate_click(text.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        let sheet = cx.debug_bounds("annotation-editor").unwrap();
        cx.simulate_click(sheet.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(
                view.canvases
                    .editor
                    .as_ref()
                    .unwrap()
                    .editor
                    .read(cx)
                    .is_editing_label()
            );
            assert!(view.canvas_dirty(cx));
        });
        cx.simulate_input("hello canvas");
        view.update(cx, |view, cx| {
            view.close_canvas(cx);
            assert!(view.canvases.confirm_close);
            assert!(!view.canvases.editor.as_ref().unwrap().editor.read(cx).is_editing_label());
            assert!(matches!(&view.canvas_marks(cx)[0].mark, ev_protocol::CanvasMarkKind::Text { body, .. } if body == "hello canvas"));
        });
    }

    #[ev_gui::test]
    fn in_progress_stroke_is_unsaved_work(cx: &mut ev_gui::TestAppContext) {
        let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "canvas-session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        let saved = scene(&"a".repeat(32), 1);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_canvas_draft(Draft::from_scene(saved), window, cx)
            })
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("annotation-editor").unwrap();
        let start = bounds.center();
        let end = start + point(px(50.), px(50.));
        cx.simulate_mouse_down(
            start,
            ev_gui::MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_move(
            end,
            Some(ev_gui::MouseButton::Left),
            ev_gui::Modifiers::default(),
        );
        view.read_with(cx, |view, cx| {
            assert!(
                view.has_image_edit(cx),
                "an unfinished stroke must guard close and quit"
            )
        });
        cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
    }

    #[test]
    fn unknown_outcome_keeps_request_and_draft() {
        let original = scene("a", 1);
        let mut draft = Draft::from_scene(original.clone());
        let mut next = original.clone();
        next.revision = 2;
        draft.pending = Some(CanvasSave {
            operation: "operation".into(),
            expected_revision: 1,
            scene: next.clone(),
        });
        assert!(!draft.saved(original));
        assert_eq!(draft.pending.as_ref().unwrap().operation, "operation");
        assert!(draft.saved(next));
        assert!(draft.pending.is_none());
        assert_eq!(draft.expected_revision(), 2);
        assert!(!draft.dirty(&[]));
    }
}
