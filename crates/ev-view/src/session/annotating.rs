//! A markup save is a new blob, never a mutation of a sent image.

use std::sync::Arc;

use ev_gui::{AppContext as _, Context, Entity, Subscription};

use super::SessionView;
use crate::annotation::{
    Editor, EditorEvent, Toolbar,
    geometry::{Color, Shape, Tool},
};
use crate::images::{self, Prepared};

#[cfg(test)]
#[path = "annotating_tests.rs"]
mod tests;

pub(super) struct Markup {
    editor_id: u64,
    pub(super) saving: Option<u64>,
    pub(super) target: Option<u64>,
    /// A drawing whose chip exists before its first mark does.
    pub(super) canvas: bool,
    /// Whether Apply replaced the chip, so closing keeps it.
    pub(super) applied: bool,
    pub(super) editor: Entity<Editor>,
    pub(super) toolbar: Entity<Toolbar>,
    _events: Subscription,
}

// local exports have no server attachment until session submission.
type Saved = (Arc<Prepared>, Arc<Vec<u8>>, Option<ev_protocol::Attachment>);

impl SessionView {
    /// Whether an open annotation holds marks or is saving them: a preview
    /// opens ready to draw, and only viewing it loses nothing.
    pub(crate) fn has_image_edit(&self, cx: &ev_gui::App) -> bool {
        !self.canvases.local.is_empty()
            || self.canvas_dirty(cx)
            || self.canvas_review_has_local_work(cx)
            || self.canvas_history_has_pending()
            || (self.canvases.loading && self.canvases.draft.is_some())
            || self
                .canvases
                .draft
                .as_ref()
                .is_some_and(|draft| draft.pending.is_some())
            || self
                .attaching
                .markup
                .as_ref()
                .is_some_and(|m| m.saving.is_some() || m.editor.read(cx).has_marks())
    }

    pub(super) fn start_markup(&mut self, cx: &mut Context<Self>) {
        if self.attaching.markup.is_some() || self.submitting.is_some() {
            return;
        }
        let Some(preview) = self.attaching.preview.as_ref() else {
            return;
        };
        let (Some(source), Some(image)) = (&preview.source, &preview.image) else {
            return;
        };
        let target = preview.target;
        if !self.markup_target_ready(target) {
            return;
        }
        let (width, height) = source.pixels.dimensions();
        let image = image.clone();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(image, width, height, cx);
            editor.inline(Tool::Arrow, Color::Red);
            editor
        });
        self.attaching.next_markup += 1;
        let editor_id = self.attaching.next_markup;
        let events = cx.subscribe(&editor, move |view, _, event, cx| match event {
            EditorEvent::Cancel => view.cancel_markup(editor_id, cx),
            EditorEvent::Save(shapes) => view.save_markup(editor_id, shapes.clone(), cx),
        });
        self.attaching.refocus_preview = true;
        let toolbar = cx.new(|cx| Toolbar::new(editor.clone(), cx));
        let canvas = target.is_some_and(|key| {
            self.attaching
                .pending
                .iter()
                .any(|p| p.key == key && p.canvas)
        });
        self.attaching.markup = Some(Markup {
            toolbar,
            editor_id,
            saving: None,
            target,
            canvas,
            applied: false,
            editor,
            _events: events,
        });
        cx.notify();
    }

    fn cancel_markup(&mut self, editor_id: u64, cx: &mut Context<Self>) {
        if self
            .attaching
            .markup
            .as_ref()
            .is_some_and(|m| m.editor_id == editor_id)
        {
            self.attaching.free_preview(cx);
            self.refocus = super::naming::Refocus::Box;
            cx.notify();
        }
    }

    fn save_markup(&mut self, editor_id: u64, shapes: Vec<Shape>, cx: &mut Context<Self>) {
        let Some(markup) = self
            .attaching
            .markup
            .as_ref()
            .filter(|m| m.editor_id == editor_id)
        else {
            return;
        };
        if markup.saving.is_some() {
            return;
        }
        if shapes.is_empty() {
            self.cancel_markup(editor_id, cx);
            return;
        }
        if self.attaching.saving_markup.is_some() {
            markup.editor.update(cx, |editor, cx| {
                editor.fail(
                    "The previous save is finishing. Try Apply again in a moment.".into(),
                    cx,
                );
            });
            return;
        }
        let Some(preview) = self.attaching.preview.as_ref() else {
            return;
        };
        let Some(source) = preview.source.clone() else {
            return;
        };
        if !self.markup_target_ready(markup.target) {
            self.markup_failed(
                "The attachment is no longer editable. Cancel and select it again.".into(),
                cx,
            );
            return;
        }
        let local = self.initial.is_some();
        let name = preview.name.clone();
        self.attaching.next_markup += 1;
        let save_id = self.attaching.next_markup;
        self.attaching.saving_markup = Some(save_id);
        let markup = self.attaching.markup.as_mut().unwrap();
        markup.saving = Some(save_id);
        markup
            .editor
            .update(cx, crate::annotation::Editor::set_saving);
        let client = self.client.clone();
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = source.export(&shapes)?;
                    let prepared = Arc::new(images::prepare(&bytes)?);
                    let attachment = if local {
                        None
                    } else {
                        let mut attachment = client
                            .upload(&session, prepared.mime, &prepared.bytes, &mut |_| {})
                            .map_err(|e| e.to_string())?;
                        attachment.name = name;
                        Some(attachment)
                    };
                    Ok::<_, String>((prepared, Arc::new(bytes), attachment))
                })
                .await;
            let _ = this.update(cx, |view, cx| view.markup_saved(save_id, result, cx));
        })
        .detach();
    }

    fn markup_saved(
        &mut self,
        save_id: u64,
        result: Result<Saved, String>,
        cx: &mut Context<Self>,
    ) {
        if self.attaching.saving_markup != Some(save_id) {
            return;
        }
        self.attaching.saving_markup = None;
        let Some(markup) = self
            .attaching
            .markup
            .as_mut()
            .filter(|m| m.saving == Some(save_id))
        else {
            return;
        };
        markup.saving = None;
        let target = markup.target;
        match result {
            Ok((prepared, bytes, attachment)) => {
                if !self.commit_markup(target, &prepared, bytes, attachment, cx) {
                    self.markup_failed(
                        "The attachment is no longer editable. Cancel and select it again.".into(),
                        cx,
                    );
                    return;
                }
                if let Some(markup) = &mut self.attaching.markup {
                    markup.applied = true;
                }
                self.leave_feed_search(cx);
                self.attaching.free_preview(cx);
                self.refocus = super::naming::Refocus::Box;
                self.notice = None;
                cx.notify();
            }
            Err(error) => self.markup_failed(
                format!("Could not save the annotation: {error}. Try Apply again, or Cancel."),
                cx,
            ),
        }
    }

    fn markup_failed(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(markup) = &self.attaching.markup {
            markup
                .editor
                .update(cx, |editor, cx| editor.fail(error, cx));
        }
    }
}
