//! Review context before removing a managed workspace. Network work belongs to the root helper.
use crate::{
    cards::button,
    editor::Editor,
    routines::{field, input},
    theme,
};
use ev_client::ArchiveReview;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Window, div, prelude::*, px,
};

#[derive(Clone)]
pub(crate) enum ReviewEvent {
    Cancel,
    Submit { review: ArchiveReview, force: bool },
    Refresh,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Idle,
    Refreshing,
    Archiving,
}

pub(crate) struct Review {
    pub summary: Entity<Editor>,
    labels: Entity<Editor>,
    label_chips: Vec<String>,
    pub approved: Option<ArchiveReview>,
    draft: String,
    pending: Option<ArchiveReview>,
    title: String,
    learning: bool,
    activity: Activity,
    pub error: Option<String>,
    pub dirty: bool,
    pub completed: Vec<(String, String)>,
    pub dirty_keys: Vec<(String, String)>,
    scope: usize,
    focus: FocusHandle,
    controls: Vec<FocusHandle>,
    pub needs_focus: bool,
}
impl EventEmitter<ReviewEvent> for Review {}
impl Review {
    pub fn new(
        title: &str,
        suggestion: &str,
        approved: Option<ArchiveReview>,
        scope: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = approved.as_ref().map_or(suggestion, |r| &r.summary);
        let summary = cx.new(|cx| {
            let mut e = Editor::new("Write the context worth keeping", cx);
            e.set_tab_stop(approved.is_none());
            e.set_enabled(approved.is_none(), cx);
            e.set_text(text, cx);
            e
        });
        let labels = cx.new(|cx| {
            let mut editor = Editor::new("+ Add label", cx).single_line();
            editor.set_tab_stop(approved.is_none());
            editor.set_enabled(approved.is_none(), cx);
            editor
        });
        Self {
            summary,
            labels,
            label_chips: approved
                .as_ref()
                .map_or_else(Vec::new, |r| r.labels.clone()),
            learning: approved.as_ref().is_some_and(|r| r.learning),
            approved,
            draft: suggestion.into(),
            pending: None,
            title: title.into(),
            activity: Activity::Idle,
            error: None,
            dirty: false,
            completed: Vec::new(),
            dirty_keys: Vec::new(),
            scope,
            focus: cx.focus_handle(),
            controls: (0..4).map(|_| cx.focus_handle().tab_stop(true)).collect(),
            needs_focus: true,
        }
    }
    pub(crate) fn working(&self) -> bool {
        self.activity == Activity::Archiving
    }

    fn refreshing(&self) -> bool {
        self.activity == Activity::Refreshing
    }

    fn editable(&self) -> bool {
        !self.dirty && self.approved.is_none() && self.pending.is_none()
    }

    pub fn failed(
        &mut self,
        request: ArchiveReview,
        uncertain: bool,
        error: String,
        cx: &mut Context<Self>,
    ) {
        self.activity = Activity::Idle;
        if uncertain {
            self.pending = Some(request);
        } else {
            self.pending = None;
        }
        let editable = self.editable();
        self.summary.update(cx, |e, cx| {
            e.set_tab_stop(editable);
            e.set_enabled(editable, cx);
        });
        self.labels.update(cx, |e, cx| {
            e.set_tab_stop(editable);
            e.set_enabled(editable, cx);
        });
        self.error = Some(if self.pending.is_some() {
            format!(
                "Approval could not be confirmed. Your exact summary and labels are kept for a safe retry. Retry before editing.\n{error}"
            )
        } else {
            error
        });
        self.needs_focus = true;
        cx.notify();
    }

    fn value(&self, cx: &App) -> ArchiveReview {
        self.approved
            .clone()
            .or_else(|| self.pending.clone())
            .unwrap_or_else(|| ArchiveReview {
                summary: self.summary.read(cx).text().trim().into(),
                draft: self.draft.clone(),
                labels: normalized_labels(&self.label_chips, self.labels.read(cx).text()),
                learning: self.learning,
                ..Default::default()
            })
    }
    fn toggle_learning(&mut self, cx: &mut Context<Self>) {
        if self.editable() && !self.working() {
            self.learning = !self.learning;
            cx.notify();
        }
    }
    fn add_labels(&mut self, cx: &mut Context<Self>) {
        self.label_chips = normalized_labels(&self.label_chips, self.labels.read(cx).text());
        self.labels.update(cx, |e, cx| e.set_text("", cx));
        cx.notify();
    }
    fn remove_label(&mut self, label: &str, cx: &mut Context<Self>) {
        if self.editable() && !self.working() {
            self.label_chips.retain(|item| item != label);
            cx.notify();
        }
    }
    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        if self.working() {
            return;
        }
        let review = self.value(cx);
        if let Err(e) = review.validate() {
            self.error = Some(e.into());
            cx.notify();
            return;
        }
        self.activity = Activity::Archiving;
        self.summary.update(cx, |e, cx| {
            e.set_tab_stop(false);
            e.set_enabled(false, cx);
        });
        self.labels.update(cx, |e, cx| {
            e.set_tab_stop(false);
            e.set_enabled(false, cx);
        });
        self.error = None;
        let force = std::mem::take(&mut self.dirty);
        cx.emit(ReviewEvent::Submit { review, force });
        cx.notify();
    }
    pub fn refreshed(
        &mut self,
        original: &str,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.activity == Activity::Refreshing {
            self.activity = Activity::Idle;
        }
        if self.working() || !self.editable() {
            return;
        }
        match result {
            Ok(text) => {
                if original == self.draft && self.summary.read(cx).text() == original {
                    self.draft.clone_from(&text);
                    self.summary.update(cx, |e, cx| e.set_text(&text, cx));
                } else {
                    self.error = Some("Suggestion refreshed. Your edited summary was kept.".into());
                }
            }
            Err(e) => {
                self.error = Some(format!(
                    "Could not refresh: {e}. You can write the summary yourself."
                ));
            }
        }
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if !self.working() && !event.is_held {
                cx.emit(ReviewEvent::Cancel);
            }
            cx.stop_propagation();
            return;
        }
        if key == "tab" {
            if self.working() {
                cx.stop_propagation();
                return;
            }
            self.cycle_focus(event.keystroke.modifiers.shift, window, cx);
            cx.stop_propagation();
            return;
        }
        if self.editable()
            && self.labels.focus_handle(cx).is_focused(window)
            && key == "backspace"
            && self.labels.read(cx).text().is_empty()
            && !event.is_held
        {
            if let Some(label) = self.label_chips.last().cloned() {
                self.remove_label(&label, cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "space" && self.controls[2].is_focused(window) && !event.is_held {
            self.toggle_learning(cx);
            cx.stop_propagation();
            return;
        }
        if key != "enter" {
            return;
        }
        if event.is_held || self.working() {
            cx.stop_propagation();
            return;
        }
        self.enter(event.keystroke.modifiers.platform, window, cx);
        cx.stop_propagation();
    }

    fn cycle_focus(&self, reverse: bool, window: &mut Window, cx: &Context<Self>) {
        if self.working() {
            return;
        }
        let mut handles = Vec::new();
        if self.editable() {
            handles.push(self.controls[2].clone());
            handles.push(self.labels.focus_handle(cx));
            handles.push(self.summary.focus_handle(cx));
        }
        if self.editable() && !self.refreshing() {
            handles.push(self.controls[1].clone());
        }
        handles.push(self.controls[0].clone());
        handles.push(self.controls[3].clone());
        let current = handles
            .iter()
            .position(|h| h.is_focused(window))
            .unwrap_or(0);
        let next = if reverse {
            (current + handles.len() - 1) % handles.len()
        } else {
            (current + 1) % handles.len()
        };
        window.focus(&handles[next]);
    }

    fn enter(&mut self, command: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.working() {
            return;
        }
        if command {
            self.submit(cx);
        } else if self.editable() && self.labels.focus_handle(cx).is_focused(window) {
            self.add_labels(cx);
        } else if self.summary.focus_handle(cx).is_focused(window) && self.editable() {
            self.summary.update(cx, |editor, cx| {
                editor.newline(&crate::editor::Newline, window, cx);
            });
        } else if self.controls[0].is_focused(window) {
            cx.emit(ReviewEvent::Cancel);
        } else if self.controls[1].is_focused(window) && !self.dirty {
            self.refresh(cx);
        } else if self.controls[2].is_focused(window) && self.editable() {
            self.toggle_learning(cx);
        } else {
            self.submit(cx);
        }
        cx.stop_propagation();
    }
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.working() || self.refreshing() || !self.editable() {
            return;
        }
        self.activity = Activity::Refreshing;
        cx.emit(ReviewEvent::Refresh);
        cx.notify();
    }
}
impl Focusable for Review {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_focus {
            window.focus(&self.controls[3]);
            self.needs_focus = false;
        }
        let dirty = self.dirty;
        let editable = self.editable();
        let busy = self.working();
        let refreshing = self.refreshing();
        for (index, handle) in self.controls.iter_mut().enumerate() {
            let enabled =
                !busy && (matches!(index, 0 | 3) || editable) && (index != 1 || !refreshing);
            *handle = handle.clone().tab_stop(enabled);
        }
        div().absolute().inset_0().occlude().flex().items_center().justify_center().bg(theme::fade(theme::ground(), 0.85))
            .child(div().id("archive-review").debug_selector(|| "archive-review".into()).track_focus(&self.focus).capture_key_down(cx.listener(Self::key))
                .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if event.button == gpui::MouseButton::Left {
                        window.prevent_default();
                        cx.stop_propagation();
                        if !this.working() { cx.emit(ReviewEvent::Cancel); }
                    }
                }))
                .capture_action(cx.listener(|this, _: &crate::editor::Send, window, cx| { this.enter(false, window, cx); cx.stop_propagation(); }))
                .capture_action(cx.listener(|this, _: &crate::editor::Queue, window, cx| { this.enter(true, window, cx); cx.stop_propagation(); }))
                .capture_action(cx.listener(|this, _: &crate::editor::Interrupt, _, cx| { if !this.working() { cx.emit(ReviewEvent::Cancel); } cx.stop_propagation(); }))
                .capture_action(cx.listener(|this, _: &crate::editor::Complete, window, cx| { this.cycle_focus(false, window, cx); cx.stop_propagation(); }))
                .w(px(600.)).max_h(window.viewport_size().height-px(40.)).overflow_y_scroll().p_6().rounded(px(10.)).bg(theme::raised()).border_1().border_color(theme::border()).flex().flex_col().gap_5().text_color(theme::text())
                .child(div().flex().flex_col().gap_2()
                    .child(div().text_lg().child(if dirty { "Discard workspace changes?" } else if self.approved.is_some() { "Retry archive cleanup" } else { "Archive session" }))
                    .child(div().text_sm().text_color(theme::muted()).child(self.title.clone())))
                .when(dirty, |d| d.child(div().text_sm().text_color(theme::muted()).child("Your approved review is kept. Permanently remove uncommitted files and unpushed commits? This cannot be undone.")))
                .when(!dirty, |d| d.child(div().flex().items_start().gap_3()
                    .child(button("archive-learning", false).track_focus(&self.controls[2]).border_1()
                        .border_color(if self.controls[2].is_focused(window) { theme::attention() } else { theme::border() })
                        .child(div().w(px(14.)).h(px(14.)).rounded(px(2.)).border_1().border_color(theme::muted())
                            .when(self.learning, |d| d.bg(theme::attention()).child(div().m(px(3.)).w(px(6.)).h(px(6.)).bg(theme::ground()))))
                        .when(editable && !busy, |d| d.on_click(cx.listener(|s,_,_,cx| s.toggle_learning(cx)))))
                    .child(div().flex_1().flex().flex_col().gap_1()
                        .child(div().text_sm().child("Keep for learning"))
                        .child(div().text_xs().text_color(theme::muted()).child("Allow future learning routines to use this approved summary.")))))
                .when(!dirty, |d| d.child(field("LABELS", div().flex().flex_wrap().items_center().gap_2()
                    .children((if editable { self.label_chips.clone() } else { self.value(cx).labels }).into_iter().enumerate().map(|(index, label)| {
                        let remove = label.clone();
                        div().rounded(px(12.)).px_3().py_1().bg(theme::ground()).border_1().border_color(theme::border()).text_xs()
                            .child(label)
                            .when(editable, |d| d.child(button(("remove-label", index), false).ml_2().child("x")
                                .on_click(cx.listener(move |s,_,_,cx| s.remove_label(&remove, cx)))))
                    }))
                    .when(editable, |d| d.child(div().w(px(160.)).child(input(&self.labels, 32.))))
                )))
                .when(editable, |d| d.child(div().flex().flex_col().gap_2()
                    .child(field("SUMMARY", input(&self.summary, 140.).border_color(if self.summary.focus_handle(cx).is_focused(window) { theme::attention() } else { theme::border() }).hover(|d| d.border_color(theme::muted()))))
                    .child(div().flex().items_center().gap_2().text_xs().text_color(theme::faint())
                        .child("AI draft / Edit directly")
                        .child(button("archive-refresh", false).ml_auto().track_focus(&self.controls[1]).border_1()
                            .border_color(if self.controls[1].is_focused(window) { theme::attention() } else { theme::border() })
                            .child(if self.refreshing() { "Refreshing..." } else { "Refresh draft" })
                            .on_click(cx.listener(|s,_,_,cx| s.refresh(cx)))))))
                .when(!editable && !dirty, |d| d.child(field(if self.approved.is_some() { "APPROVED SUMMARY" } else { "PENDING SUMMARY" }, div().p_3().rounded(px(7.)).bg(theme::ground()).text_sm().child(self.value(cx).summary))))
                .child(div().flex().flex_col().gap_1().text_xs().text_color(theme::muted())
                    .child("Session record and approved summary retained.")
                    .child("Only the ev-managed workspace is deleted.")
                    .when(self.scope > 1, |d| d.child(format!("Includes {} descendant sessions. Active work stops on each machine.", self.scope - 1))))
                .children(self.error.clone().map(|e| div().p_3().rounded(px(7.)).bg(theme::ground()).border_1().border_color(theme::border()).text_sm().text_color(theme::muted()).child(e)))
                .child(div().pt_3().border_t_1().border_color(theme::border()).flex().gap_2().flex_wrap()
                    .child(button("archive-cancel", false).track_focus(&self.controls[0]).border_1().border_color(if self.controls[0].is_focused(window) { theme::attention() } else { theme::border() }).child("Cancel").on_click(cx.listener(|s,_,_,cx| { if !s.working() { cx.emit(ReviewEvent::Cancel); } })))
                    .child(button("archive-submit", true).ml_auto().track_focus(&self.controls[3]).border_1().border_color(if self.controls[3].is_focused(window) { theme::attention() } else { theme::border() }).when(dirty, |b| b.bg(theme::danger()).text_color(theme::ground())).child(if busy { "Archiving..." } else if dirty { "Discard permanently" } else if self.approved.is_some() { "Retry cleanup" } else if self.pending.is_some() { "Retry archive" } else { "Approve and archive" }).on_click(cx.listener(|s,_,_,cx| s.submit(cx)))))
                .child(div().text_xs().text_color(theme::faint()).child("Tab moves focus. Enter activates the focused action; in Summary it adds a line. In Add label, Enter adds and Backspace removes the last chip. Cmd-Enter archives. Esc cancels.")))
    }
}

fn normalized_labels(existing: &[String], input: &str) -> Vec<String> {
    let mut labels = existing.to_vec();
    for label in input.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if !labels.iter().any(|item| item == label) {
            labels.push(label.to_string());
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, TestAppContext};

    #[gpui::test]
    fn outside_click_cancels_unless_archiving(cx: &mut TestAppContext) {
        struct Host(Entity<Review>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        let view = cx.new(|cx| Review::new("Chat", "Draft", None, 1, cx));
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        let cancellations = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = cancellations.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if matches!(event, ReviewEvent::Cancel) {
                    observed.set(observed.get() + 1);
                }
            })
            .detach();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let inside =
            cx.debug_bounds("archive-review").unwrap().origin + gpui::point(px(10.), px(10.));
        cx.simulate_click(inside, gpui::Modifiers::default());
        assert_eq!(cancellations.get(), 0, "inside clicks keep the review open");
        let outside = gpui::point(px(1.), px(1.));
        cx.simulate_click(outside, gpui::Modifiers::default());
        assert_eq!(cancellations.get(), 1);
        view.update(cx, |v, cx| {
            v.dirty = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(outside, gpui::Modifiers::default());
        assert_eq!(cancellations.get(), 2, "discard confirmation cancels too");
        view.update(cx, Review::submit);
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(outside, gpui::Modifiers::default());
        assert_eq!(
            cancellations.get(),
            2,
            "in-flight archive cannot be dismissed"
        );
    }

    #[gpui::test]
    fn learning_and_labels_remain_editable_until_approval(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |v, cx| {
            v.toggle_learning(cx);
            assert!(v.value(cx).learning);
            v.toggle_learning(cx);
            assert!(!v.value(cx).learning);
            v.labels.update(cx, |e, cx| {
                e.set_text(" reliability, debugging, reliability, , ", cx);
            });
            v.add_labels(cx);
            assert_eq!(v.label_chips, vec!["reliability", "debugging"]);
            assert_eq!(v.labels.read(cx).text(), "");
            v.remove_label("reliability", cx);
            assert_eq!(v.value(cx).labels, vec!["debugging"]);
            v.approved = Some(v.value(cx));
            v.toggle_learning(cx);
            v.remove_label("debugging", cx);
            assert!(!v.value(cx).learning);
            assert_eq!(v.value(cx).labels, vec!["debugging"]);
        });
    }

    #[gpui::test]
    fn default_enter_submits_without_force_and_repeat_cannot_discard(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| Review::new("Test chat", "Ready suggestion", None, 2, cx));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!view.read_with(cx, |v, _| v.dirty));
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |v, _| v.working()));
        view.update(cx, |v, cx| {
            v.activity = Activity::Idle;
            v.dirty = true;
            v.needs_focus = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
            is_held: true,
        });
        assert!(!view.read_with(cx, |v, _| v.working()));
        assert!(view.read_with(cx, |v, _| v.dirty));
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |v, _| v.working()));
        assert!(
            !view.read_with(cx, |v, _| v.dirty),
            "force consent is consumed once"
        );
    }

    #[gpui::test]
    fn multiline_enter_edits_but_command_enter_submits(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| Review::new("Test chat", "Summary", None, 1, cx));
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            let _ = window.draw(cx);
            window.focus(&view.read(cx).summary.focus_handle(cx));
            let _ = window.draw(cx);
        });
        cx.simulate_keystrokes("enter");
        assert!(!view.read_with(cx, |v, _| v.working()));
        assert!(view.read_with(cx, |v, cx| v.summary.read(cx).text().contains('\n')));
        cx.simulate_keystrokes("cmd-enter");
        assert!(view.read_with(cx, |v, _| v.working()));
    }

    #[gpui::test]
    fn refresh_keeps_edits_and_manual_entry_survives_error(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Review::new("Test chat", "Old suggestion", None, 1, cx));
        view.update(cx, |v, cx| {
            v.summary.update(cx, |e, cx| e.set_text("My edits", cx));
            v.refreshed("Old suggestion", Ok("New suggestion".into()), cx);
            assert_eq!(v.summary.read(cx).text(), "My edits");
            v.refreshed("My edits", Err("Offline".into()), cx);
            assert_eq!(v.summary.read(cx).text(), "My edits");
            assert!(v.value(cx).validate().is_ok());
        });
    }
    #[gpui::test]
    fn initial_suggestion_keeps_manual_input_and_failure_inline(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Review::new("Chat", "", None, 1, cx));
        view.update(cx, |v, cx| {
            v.needs_focus = false;
            v.refresh(cx);
            assert!(v.refreshing());
            assert!(v.editable());
            v.summary
                .update(cx, |e, cx| e.set_text("Manual context", cx));
            v.refreshed("", Ok("Generated context".into()), cx);
            assert_eq!(v.summary.read(cx).text(), "Manual context");
            assert!(!v.needs_focus);
            v.refresh(cx);
            v.refreshed("Manual context", Err("Offline".into()), cx);
            assert!(v.error.as_ref().unwrap().contains("Offline"));
            assert_eq!(v.summary.read(cx).text(), "Manual context");
            assert!(v.value(cx).validate().is_ok());
        });
    }

    #[gpui::test]
    fn refresh_preserves_edits_made_before_request(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Review::new("Chat", "Original draft", None, 1, cx));
        view.update(cx, |v, cx| {
            v.summary
                .update(cx, |e, cx| e.set_text("Existing edits", cx));
            v.refreshed("Existing edits", Ok("Regenerated draft".into()), cx);
            assert_eq!(v.summary.read(cx).text(), "Existing edits");
            assert_eq!(v.value(cx).draft, "Original draft");
        });
    }

    #[gpui::test]
    fn error_retry_preserves_request_without_claiming_approval(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |v, cx| {
            v.labels
                .update(cx, |e, cx| e.set_text("work, decisions", cx));
            let request = v.value(cx);
            v.submit(cx);
            v.failed(request.clone(), true, "Offline".into(), cx);
            assert!(v.approved.is_none());
            assert!(!v.editable());
            assert_eq!(v.value(cx).labels, request.labels);
            assert_eq!(v.value(cx).draft, request.draft);
            v.submit(cx);
            assert!(v.working());
            v.failed(request, false, "Request refused before saving".into(), cx);
            assert!(v.editable());
            v.summary.update(cx, |e, cx| e.set_text("Revised", cx));
            assert_eq!(v.value(cx).summary, "Revised");
            assert_eq!(v.value(cx).labels, vec!["work", "decisions"]);
            v.submit(cx);
            assert!(v.working());
        });
    }

    #[gpui::test]
    fn cancel_leaves_review_and_draft_unchanged(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Original", None, 1, cx));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, cx| {
            assert!(!v.working());
            assert!(v.approved.is_none());
            assert!(v.pending.is_none());
            assert_eq!(v.value(cx).summary, "Original");
            assert_eq!(v.value(cx).draft, "Original");
        });
    }

    #[test]
    fn review_validation_rejects_empty_duplicate_and_long_labels() {
        let mut r = ev_client::ArchiveReview::default();
        assert!(r.validate().is_err());
        r.summary = "Kept context".into();
        assert!(r.validate().is_ok());
        r.labels = vec!["same".into(), "same".into()];
        assert!(r.validate().is_err());
        r.labels = vec!["x".repeat(41)];
        assert!(r.validate().is_err());
    }
}
