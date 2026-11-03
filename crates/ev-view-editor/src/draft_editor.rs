//! The composer's in-memory file editor, below a resizable transcript.
#[cfg(test)]
mod tests;

use crate::{
    editor::Editor,
    file_editor::{FileEditor, FileEditorEvent},
    theme,
};
use gpui::{
    AnyElement, App, Context, DragMoveEvent, Entity, EventEmitter, KeyBinding, MouseButton,
    Subscription, WeakEntity, Window, actions, div, prelude::*, px, relative,
};

actions!(draft_editor, [SaveAndClose, Close]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-enter", SaveAndClose, Some("DraftEditor")),
        KeyBinding::new("cmd-w", Close, Some("DraftEditor")),
    ]
}

enum DraftEvent {
    Closed,
    Resized,
}
impl EventEmitter<DraftEvent> for DraftEditor {}

/// A lazy editor and its owner's lifecycle subscription; no session data is copied.
pub struct Surface {
    pub view: Entity<DraftEditor>,
    _events: Subscription,
}

impl Surface {
    pub fn open<T: 'static>(
        source: &Entity<Editor>,
        cx: &mut Context<T>,
        on_close: impl Fn(&mut T, &mut Context<T>) + 'static,
    ) -> Option<Self> {
        let (revision, text) = source.read(cx).draft_snapshot()?;
        let view = cx.new(|cx| DraftEditor::new(source.downgrade(), revision, text, cx));
        let events = cx.subscribe(&view, move |owner, _, event, cx| match event {
            DraftEvent::Closed => on_close(owner, cx),
            DraftEvent::Resized => cx.notify(),
        });
        Some(Self {
            view,
            _events: events,
        })
    }

    pub fn dirty(&self, cx: &App) -> bool {
        let editor = self.view.read(cx).editor.read(cx);
        editor.dirty() || editor.composing()
    }

    pub fn focus(&self, window: &mut Window, cx: &App) {
        self.view.read(cx).editor.read(cx).focus(window, cx);
    }

    pub fn close(&self, cx: &mut App) {
        self.view.update(cx, DraftEditor::close);
    }

    pub fn split(&self, feed: AnyElement, cx: &App) -> AnyElement {
        let fraction = self.view.read(cx).fraction;
        let view = self.view.clone();
        let reset = self.view.clone();
        div()
            .debug_selector(|| "draft-split".into())
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .on_drag_move(move |event: &DragMoveEvent<Resizing>, _, cx| {
                if event.drag(cx).0.entity_id() == view.entity_id() {
                    let height = f32::from(event.bounds.size.height);
                    let offset = f32::from(event.event.position.y - event.bounds.top());
                    view.update(cx, |view, cx| view.resize(offset, height, cx));
                }
            })
            .on_drop(|_: &Resizing, _, _| {})
            .child(
                div()
                    .debug_selector(|| "draft-feed".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(feed),
            )
            .child(
                div()
                    .debug_selector(|| "draft-region".into())
                    .h(relative(fraction))
                    .flex_none()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("draft-resize")
                            .debug_selector(|| "draft-resize".into())
                            .h(px(7.))
                            .flex_none()
                            .cursor_row_resize()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme::panel())
                            .hover(|s| s.bg(theme::hover()))
                            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                                cx.stop_propagation();
                                if event.click_count == 2 {
                                    reset.update(cx, |view, cx| view.resize(1., 2., cx));
                                }
                            })
                            .on_drag(Resizing(self.view.downgrade()), |drag, _, _, cx| {
                                cx.new(|_| drag.clone())
                            })
                            .child(div().w(px(40.)).h(px(2.)).rounded_full().bg(theme::faint())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.view.clone()),
                    ),
            )
            .into_any_element()
    }
}

#[derive(Clone)]
struct Resizing(WeakEntity<DraftEditor>);
impl Render for Resizing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

pub struct DraftEditor {
    source: WeakEntity<Editor>,
    revision: u64,
    editor: Entity<FileEditor>,
    fraction: f32,
    focus_pending: bool,
    confirming: bool,
    error: Option<String>,
    _events: Subscription,
}

impl DraftEditor {
    fn new(
        source: WeakEntity<Editor>,
        revision: u64,
        text: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| FileEditor::new(text, 1, cx));
        let events = cx.subscribe(&editor, |this: &mut Self, _, event, cx| match event {
            FileEditorEvent::Save => {
                this.save(cx);
            }
            FileEditorEvent::Quit => this.quit(cx),
            FileEditorEvent::SaveAndQuit => this.save_and_close(cx),
            FileEditorEvent::ForceQuit => cx.emit(DraftEvent::Closed),
            FileEditorEvent::Changed => {}
        });
        Self {
            source,
            revision,
            editor,
            fraction: 0.5,
            focus_pending: true,
            confirming: false,
            error: None,
            _events: events,
        }
    }

    fn resize(&mut self, offset: f32, height: f32, cx: &mut Context<Self>) {
        if height <= 0. {
            return;
        }
        let fraction = (1. - offset / height).clamp(0.2, 1.);
        if (self.fraction - fraction).abs() > f32::EPSILON {
            self.fraction = fraction;
            cx.emit(DraftEvent::Resized);
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editor.read(cx).composing() {
            self.error = Some("Finish text composition before saving the draft.".into());
            cx.notify();
            return false;
        }
        let text = self.editor.read(cx).text().to_owned();
        let result = self.source.update(cx, |source, cx| {
            source.apply_draft(self.revision, &text, cx)
        });
        match result {
            Ok(Ok(revision)) => {
                self.revision = revision;
                self.editor.update(cx, |editor, cx| editor.saved(text, cx));
                self.error = None;
                cx.notify();
                true
            }
            other => {
                self.error = Some(match other {
                    Ok(Err(error)) => error.into(),
                    _ => "The original composer is closed. Copy this text before closing.".into(),
                });
                cx.notify();
                false
            }
        }
    }

    fn quit(&mut self, cx: &mut Context<Self>) {
        if self.editor.read(cx).dirty() || self.editor.read(cx).composing() {
            self.error = Some("Unsaved changes. Use :w to save or :q! to discard.".into());
            cx.notify();
        } else {
            cx.emit(DraftEvent::Closed);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.editor.read(cx).dirty() || self.editor.read(cx).composing() {
            self.confirming = true;
            cx.notify();
        } else {
            cx.emit(DraftEvent::Closed);
        }
    }

    fn save_and_close(&mut self, cx: &mut Context<Self>) {
        if self.save(cx) {
            cx.emit(DraftEvent::Closed);
        }
    }

    fn header(cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex_none()
            .h(px(32.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .text_size(px(12.))
            .text_color(theme::muted())
            .child(div().flex_1().child("Draft"))
            .child(
                ev_view_ui::controls::link_button("draft-cancel")
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(
                ev_view_ui::controls::link_button("draft-save-close")
                    .child("Save and Close")
                    .on_click(cx.listener(|this, _, _, cx| this.save_and_close(cx))),
            )
    }

    fn confirmation(cx: &mut Context<Self>) -> gpui::Div {
        div()
            .debug_selector(|| "draft-close-confirmation".into())
            .px_4()
            .py_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .text_size(px(12.))
            .bg(theme::panel())
            .child(div().flex_1().child("Save changes before closing?"))
            .child(
                ev_view_ui::controls::link_button("draft-keep-editing")
                    .child("Keep Editing")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirming = false;
                        this.editor.read(cx).focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                ev_view_ui::controls::link_button("draft-discard")
                    .child("Discard Changes")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DraftEvent::Closed))),
            )
            .child(
                ev_view_ui::controls::link_button("draft-confirm-save")
                    .child("Save and Close")
                    .on_click(cx.listener(|this, _, _, cx| this.save_and_close(cx))),
            )
    }
}

impl Render for DraftEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_pending) {
            self.editor.read(cx).focus(window, cx);
        }
        div()
            .debug_selector(|| "draft-editor".into())
            .key_context("DraftEditor")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text())
            .on_action(cx.listener(|this, _: &SaveAndClose, _, cx| this.save_and_close(cx)))
            .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
            .child(Self::header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.editor.clone()),
            )
            .children(self.error.as_ref().map(|error| {
                div()
                    .px_4()
                    .py_2()
                    .text_size(px(12.))
                    .text_color(theme::danger())
                    .child(error.clone())
            }))
            .when(self.confirming, |view| view.child(Self::confirmation(cx)))
    }
}
