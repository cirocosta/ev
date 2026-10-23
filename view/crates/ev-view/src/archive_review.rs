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

const CANCEL: usize = 0;
const REFRESH: usize = 1;
const LEARNING: usize = 2;
const SUBMIT: usize = 3;
const RECORD: usize = 4;
const TIMELINE: usize = 5;
const CONTROL_COUNT: usize = 6;

#[derive(Clone)]
pub(crate) enum ReviewEvent {
    Cancel,
    Submit { review: ArchiveReview, force: bool },
    Refresh,
    Open { timeline: bool },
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
    controls: [FocusHandle; CONTROL_COUNT],
    chip_focus: Vec<(String, FocusHandle)>,
    pending_focus: Option<FocusHandle>,
    pub needs_focus: bool,
    scroll: gpui::ScrollHandle,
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
            title: if title.trim().is_empty() {
                "Untitled session"
            } else {
                title
            }
            .into(),
            activity: Activity::Idle,
            error: None,
            dirty: false,
            completed: Vec::new(),
            dirty_keys: Vec::new(),
            scope,
            focus: cx.focus_handle(),
            controls: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            chip_focus: Vec::new(),
            pending_focus: None,
            needs_focus: true,
            scroll: gpui::ScrollHandle::new(),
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
        if !self.editable() || self.working() {
            return;
        }
        self.label_chips = normalized_labels(&self.label_chips, self.labels.read(cx).text());
        self.sync_chips(cx);
        self.labels.update(cx, |e, cx| e.set_text("", cx));
        cx.notify();
    }
    fn remove_label(&mut self, label: &str, cx: &mut Context<Self>) {
        if self.editable() && !self.working() {
            self.label_chips.retain(|item| item != label);
            self.sync_chips(cx);
            self.pending_focus = Some(self.labels.focus_handle(cx));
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
        match event.keystroke.key.as_str() {
            "escape" => {
                if !event.is_held {
                    self.activate(CANCEL, cx);
                }
            }
            "tab" => self.cycle_focus(event.keystroke.modifiers.shift, window, cx),
            "backspace" if self.remove_last_label(event, window, cx) => {}
            "enter" | "space" => {
                self.activation_key(event, window, cx);
                return;
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn remove_last_label(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.editable()
            || self.working()
            || event.is_held
            || !self.labels.focus_handle(cx).is_focused(window)
            || !self.labels.read(cx).text().is_empty()
        {
            return false;
        }
        if let Some(label) = self.label_chips.last().cloned() {
            self.remove_label(&label, cx);
        }
        true
    }

    fn activation_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // space remains text in either editor, including while a draft refreshes.
        if event.keystroke.key == "space"
            && (self.summary.focus_handle(cx).is_focused(window)
                || self.labels.focus_handle(cx).is_focused(window))
        {
            return;
        }
        let editor_focused = self.summary.focus_handle(cx).is_focused(window)
            || self.labels.focus_handle(cx).is_focused(window);
        if !event.is_held
            && !self.working()
            && !event.keystroke.modifiers.platform
            && (editor_focused || !event.keystroke.modifiers.modified())
        {
            self.enter(window, cx);
        }
        cx.stop_propagation();
    }

    fn sync_chips(&mut self, cx: &mut Context<Self>) {
        self.chip_focus
            .retain(|(label, _)| self.label_chips.contains(label));
        for label in &self.label_chips {
            if !self.chip_focus.iter().any(|(item, _)| item == label) {
                self.chip_focus
                    .push((label.clone(), cx.focus_handle().tab_stop(true)));
            }
        }
    }

    fn enabled(&self, index: usize) -> bool {
        !self.working()
            && match index {
                REFRESH => self.editable() && !self.refreshing(),
                LEARNING => self.editable(),
                _ => true,
            }
    }

    fn focus_order(&self, cx: &App) -> Vec<FocusHandle> {
        if self.working() {
            return Vec::new();
        }
        let mut handles = Vec::new();
        if self.editable() {
            handles.push(self.summary.focus_handle(cx));
            if !self.refreshing() {
                handles.push(self.controls[REFRESH].clone());
            }
            handles.extend(self.chip_focus.iter().map(|(_, handle)| handle.clone()));
            handles.push(self.labels.focus_handle(cx));
            handles.push(self.controls[LEARNING].clone());
        }
        for index in [RECORD, TIMELINE, CANCEL, SUBMIT] {
            handles.push(self.controls[index].clone());
        }
        handles
    }

    fn cycle_focus(&self, reverse: bool, window: &mut Window, cx: &Context<Self>) {
        let handles = self.focus_order(cx);
        if handles.is_empty() {
            return;
        }
        let current = handles.iter().position(|h| h.is_focused(window));
        let next = match (current, reverse) {
            (Some(i), true) => (i + handles.len() - 1) % handles.len(),
            (Some(i), false) => (i + 1) % handles.len(),
            (None, true) => handles.len() - 1,
            (None, false) => 0,
        };
        window.focus(&handles[next]);
        self.reveal_focus(window, cx);
    }

    fn reveal_focus(&self, window: &Window, cx: &App) {
        let section = if self.summary.focus_handle(cx).is_focused(window)
            || self.controls[REFRESH].is_focused(window)
        {
            1 // summary and its draft action
        } else if self.labels.focus_handle(cx).is_focused(window)
            || self
                .chip_focus
                .iter()
                .any(|(_, handle)| handle.is_focused(window))
        {
            2 // labels
        } else if self.controls[LEARNING].is_focused(window) {
            3
        } else if self.controls[RECORD].is_focused(window)
            || self.controls[TIMELINE].is_focused(window)
        {
            4
        } else {
            6 + usize::from(self.error.is_some()) // footer follows the optional error
        };
        if section == 1 {
            self.scroll.scroll_to_top_of_item(section);
        } else {
            self.scroll.scroll_to_item(section);
        }
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working() {
            return;
        }
        if self.editor_enter(window, cx) {
            return;
        }
        if let Some(label) = self
            .chip_focus
            .iter()
            .find(|(_, handle)| handle.is_focused(window))
            .map(|(label, _)| label.clone())
        {
            self.remove_label(&label, cx);
        } else if let Some(index) = self.controls.iter().position(|h| h.is_focused(window)) {
            self.activate(index, cx);
        }
    }

    fn editor_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.editable() {
            return false;
        }
        if self.labels.focus_handle(cx).is_focused(window) {
            self.add_labels(cx);
            return true;
        }
        if !self.summary.focus_handle(cx).is_focused(window) {
            return false;
        }
        self.summary.update(cx, |editor, cx| {
            editor.newline(&crate::editor::Newline, window, cx);
        });
        true
    }

    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.enabled(index) {
            return;
        }
        match index {
            CANCEL => cx.emit(ReviewEvent::Cancel),
            REFRESH => self.refresh(cx),
            LEARNING => self.toggle_learning(cx),
            SUBMIT => self.submit(cx),
            RECORD | TIMELINE => cx.emit(ReviewEvent::Open {
                timeline: index == TIMELINE,
            }),
            _ => {}
        }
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
impl Review {
    fn action(
        &self,
        id: &'static str,
        index: usize,
        label: &'static str,
        window: &Window,
    ) -> gpui::Stateful<gpui::Div> {
        button(id, index == SUBMIT)
            .debug_selector(move || id.into())
            .track_focus(&self.controls[index])
            .border_1()
            .border_color(if self.controls[index].is_focused(window) {
                theme::attention()
            } else {
                theme::border()
            })
            .when(!self.enabled(index), |d| d.opacity(0.45))
            .child(label)
    }

    fn summary_section(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .debug_selector(|| "archive-summary".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(field(
                if self.approved.is_some() {
                    "APPROVED SUMMARY"
                } else if self.pending.is_some() {
                    "PENDING APPROVAL"
                } else {
                    "SUMMARY"
                },
                div()
                    .when(self.editable(), |d| {
                        d.child(input(&self.summary, 180.).border_color(
                            if self.summary.focus_handle(cx).is_focused(window) {
                                theme::attention()
                            } else {
                                theme::border()
                            },
                        ))
                    })
                    .when(!self.editable(), |d| {
                        d.child(
                            div()
                                .p_4()
                                .rounded(px(7.))
                                .bg(theme::raised())
                                .text_sm()
                                .child(self.value(cx).summary),
                        )
                    }),
            ))
            .when(self.editable(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().text_xs().text_color(theme::muted()).child(
                            "An editable draft. Keep the decisions and context worth returning to.",
                        ))
                        .child(
                            self.action(
                                "archive-refresh",
                                REFRESH,
                                if self.refreshing() {
                                    "Refreshing…"
                                } else {
                                    "Refresh draft"
                                },
                                window,
                            )
                            .ml_auto()
                            .on_click(cx.listener(|s, _, _, cx| s.activate(REFRESH, cx))),
                        ),
                )
            })
    }

    fn labels_section(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let editable = self.editable() && !self.working();
        field(
            "LABELS",
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(
                    (if self.editable() {
                        self.label_chips.clone()
                    } else {
                        self.value(cx).labels
                    })
                    .into_iter()
                    .enumerate()
                    .map(|(index, label)| {
                        let handle = self
                            .chip_focus
                            .iter()
                            .find(|(item, _)| item == &label)
                            .map(|(_, h)| h.clone());
                        let remove = label.clone();
                        div()
                            .rounded(px(6.))
                            .px_3()
                            .py_1()
                            .bg(theme::raised())
                            .border_1()
                            .border_color(theme::border())
                            .text_sm()
                            .child(label)
                            .when(editable, |d| {
                                d.child(
                                    button(("remove-label", index), false)
                                        .ml_2()
                                        .border_1()
                                        .when_some(handle, |d, h| {
                                            d.border_color(if h.is_focused(window) {
                                                theme::attention()
                                            } else {
                                                theme::border()
                                            })
                                            .track_focus(&h)
                                        })
                                        .child("×")
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.remove_label(&remove, cx);
                                        })),
                                )
                            })
                    }),
                )
                .when(editable, |d| {
                    d.child(
                        div()
                            .w(px(180.))
                            .child(input(&self.labels, 32.).border_color(
                                if self.labels.focus_handle(cx).is_focused(window) {
                                    theme::attention()
                                } else {
                                    theme::border()
                                },
                            )),
                    )
                }),
        )
    }

    fn workspace_section(&self) -> gpui::Div {
        div().flex().flex_col().gap_2().p_4().rounded(px(7.)).bg(theme::raised()).border_1()
            .border_color(if self.dirty { theme::danger() } else { theme::border() })
            .child(div().text_sm().child(if self.dirty { "Discard workspace changes?" } else { "Workspace removal" }))
            .child(div().text_sm().text_color(theme::muted()).child(if self.dirty {
                "Your approved review is kept. Uncommitted files and unpushed commits will be permanently discarded. This cannot be undone. Choose Discard permanently below only if you intend to lose these changes."
            } else {
                "Archiving removes only the ev-managed workspace. The full session record and approved summary are retained."
            }))
            .child(div().text_xs().text_color(theme::muted()).child(if self.approved.is_some() || self.pending.is_some() || !self.completed.is_empty() {
                "Going back stops further cleanup; it does not undo approval or workspaces already removed."
            } else {
                "Nothing changes until you confirm. Archiving stops active work and may take control from another client."
            }))
            .when(self.scope > 1, |d| d.child(div().text_sm().text_color(theme::muted()).child(format!("Captured scope: {} descendant sessions. Active work stops on each machine.", self.scope - 1))))
            .children(self.completed.iter().map(|(name, detail)| div().text_xs().text_color(theme::muted()).child(format!("Removed: {name} — {detail}"))))
            .children(self.dirty_keys.iter().map(|(name, detail)| div().text_xs().text_color(theme::muted()).child(format!("Changes remain: {name} — {detail}"))))
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_chips(cx);
        if self.needs_focus {
            let handle = if self.editable() && !self.working() {
                self.summary.focus_handle(cx)
            } else {
                self.controls[CANCEL].clone()
            };
            window.focus(&handle);
            if self.editable() {
                self.scroll.set_offset(gpui::point(px(0.), px(0.)));
            } else {
                self.reveal_focus(window, cx);
            }
            self.needs_focus = false;
        }
        if let Some(handle) = self.pending_focus.take()
            && self.editable()
            && !self.working()
        {
            window.focus(&handle);
            self.reveal_focus(window, cx);
        }
        for index in 0..self.controls.len() {
            self.controls[index] = self.controls[index].clone().tab_stop(self.enabled(index));
        }
        for (_, handle) in &mut self.chip_focus {
            *handle = handle.clone().tab_stop(
                self.approved.is_none()
                    && self.pending.is_none()
                    && !self.dirty
                    && self.activity != Activity::Archiving,
            );
        }
        let learning = self.value(cx).learning;
        div().id("archive-review").debug_selector(|| "archive-review".into())
            .size_full().min_h_0().overflow_y_scroll().bg(theme::ground()).text_color(theme::text())
            .track_focus(&self.focus).capture_key_down(cx.listener(Self::key))
            .capture_key_up(|event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_action(cx.listener(|s, _: &crate::editor::Send, window, cx| { s.enter(window, cx); cx.stop_propagation(); }))
            .capture_action(|_: &crate::editor::Queue, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|s, _: &crate::editor::Interrupt, _, cx| { s.activate(CANCEL, cx); cx.stop_propagation(); }))
            .capture_action(cx.listener(|s, _: &crate::editor::Complete, window, cx| { s.cycle_focus(false, window, cx); cx.stop_propagation(); }))
            .max_w(px(920.)).mx_auto().p_6().flex().flex_col().gap_5().track_scroll(&self.scroll)
                .child(div().pb_4().border_b_1().border_color(theme::border()).flex().flex_col().gap_2()
                    .child(div().text_xs().text_color(theme::muted()).child("ARCHIVE REVIEW"))
                    .child(div().text_2xl().child(self.title.clone()))
                    .child(div().text_sm().text_color(theme::muted()).child("Keep the context. Close the workspace.")))
                .child(self.summary_section(window, cx))
                .child(self.labels_section(window, cx))
                .child(div().flex().items_start().gap_3()
                    .child(self.action("archive-learning", LEARNING, if learning { "✓" } else { "○" }, window)
                        .debug_selector(move || format!("archive-learning/{learning}"))
                         .on_click(cx.listener(|s, _, _, cx| s.activate(LEARNING, cx))))
                    .child(div().flex().flex_col().gap_1()
                        .child(div().text_sm().child("Keep for learning"))
                        .child(div().text_xs().text_color(theme::muted()).child("Allow future learning routines to use this approved summary."))))
                .child(div().flex().items_center().flex_wrap().gap_2()
                    .child(self.action("archive-record", RECORD, "Full record", window).on_click(cx.listener(|s, _, _, cx| s.activate(RECORD, cx))))
                    .child(self.action("archive-timeline", TIMELINE, "Execution timeline", window).on_click(cx.listener(|s, _, _, cx| s.activate(TIMELINE, cx))))
                    .child(div().text_xs().text_color(theme::muted()).child("Inspect without losing your review.")))
                .child(self.workspace_section())
                .children(self.error.clone().map(|error| div().p_4().rounded(px(7.)).bg(theme::raised()).border_1().border_color(theme::attention()).text_sm().child(error)))
                .child(div().pt_4().border_t_1().border_color(theme::border()).flex().flex_wrap().gap_2()
                    .child(self.action("archive-cancel", CANCEL, "Back to chat", window).on_click(cx.listener(|s, _, _, cx| s.activate(CANCEL, cx))))
                    .child(self.action("archive-submit", SUBMIT, if self.working() { "Archiving…" } else if self.dirty { "Discard permanently" } else if self.approved.is_some() { "Retry cleanup" } else if self.pending.is_some() { "Retry archive" } else { "Archive & remove workspace" }, window)
                        .ml_auto().when(self.dirty, |d| d.bg(theme::danger()).text_color(theme::ground()))
                        .on_click(cx.listener(|s, _, _, cx| s.activate(SUBMIT, cx)))))
                .child(div().text_xs().text_color(theme::faint()).child("Tab / Shift-Tab moves focus. Enter or Space activates a focused button. Enter in Summary adds a line. Escape returns to chat."))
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
    fn learning_indicator_uses_immutable_review(cx: &mut TestAppContext) {
        for approved in [false, true] {
            for learning in [false, true] {
                let (view, cx) =
                    cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
                view.update(cx, |view, cx| {
                    let stored = ArchiveReview {
                        summary: "Stored".into(),
                        learning,
                        ..Default::default()
                    };
                    view.learning = !learning;
                    view.approved = approved.then_some(stored.clone());
                    view.pending = (!approved).then_some(stored);
                    cx.notify();
                });
                cx.update(|window, cx| {
                    window.draw(cx).clear();
                });
                assert!(
                    cx.debug_bounds(if learning {
                        "archive-learning/true"
                    } else {
                        "archive-learning/false"
                    })
                    .is_some()
                );
                assert_eq!(
                    view.read_with(cx, |view, cx| view.value(cx).learning),
                    learning
                );
            }
        }
    }

    #[gpui::test]
    fn keyboard_focus_scrolls_footer_into_small_viewport(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.simulate_resize(gpui::size(px(500.), px(400.)));
        cx.update(|window, cx| window.draw(cx).clear());
        for _ in 0..7 {
            cx.simulate_keystrokes("tab");
        }
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
            assert!(view.read(cx).controls[SUBMIT].is_focused(window));
        });
        let bounds = cx.debug_bounds("archive-submit").unwrap();
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(400.),
            "focused footer must be visible: {bounds:?}"
        );
        for _ in 0..7 {
            cx.simulate_keystrokes("shift-tab");
        }
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
            assert!(view.read(cx).summary.focus_handle(cx).is_focused(window));
        });
        let summary = cx.debug_bounds("archive-summary").unwrap();
        assert!(
            summary.top() >= px(0.) && summary.top() < px(200.),
            "reverse navigation reveals summary: {summary:?}"
        );
    }

    #[gpui::test]
    fn learning_key_release_does_not_activate_twice(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).controls[LEARNING]);
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("space");
        assert!(view.read_with(cx, |view, _| view.learning));
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: Keystroke::parse("space").unwrap(),
        });
        assert!(
            view.read_with(cx, |view, _| view.learning),
            "release must not toggle again"
        );
    }

    #[gpui::test]
    fn modified_activation_cannot_discard(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            window.draw(cx).clear();
        });
        view.update(cx, |view, cx| {
            view.dirty = true;
            view.needs_focus = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).controls[SUBMIT]);
            window.draw(cx).clear();
        });
        for key in [
            "cmd-enter",
            "ctrl-enter",
            "alt-enter",
            "shift-enter",
            "cmd-space",
            "shift-space",
        ] {
            cx.simulate_keystrokes(key);
            assert!(
                !view.read_with(cx, |view, _| view.working()),
                "{key} must not discard"
            );
        }
        cx.dispatch_action(crate::editor::Queue);
        assert!(
            !view.read_with(cx, |view, _| view.working()),
            "captured Queue must not discard"
        );
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |view, _| view.working()));
    }

    #[gpui::test]
    fn pane_background_never_cancels(cx: &mut TestAppContext) {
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
        assert_eq!(cancellations.get(), 0);
        view.update(cx, |v, cx| {
            v.dirty = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(outside, gpui::Modifiers::default());
        assert_eq!(cancellations.get(), 0, "pane background is not dismissal");
        view.update(cx, Review::submit);
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(outside, gpui::Modifiers::default());
        assert_eq!(
            cancellations.get(),
            0,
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
    fn initial_focus_is_summary_and_dirty_focus_is_safe(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).summary.focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("enter");
        assert!(!view.read_with(cx, |v, _| v.working()));
        view.update(cx, |v, cx| {
            v.dirty = true;
            v.needs_focus = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).controls[CANCEL].is_focused(window));
        });
        cx.simulate_keystrokes("enter");
        assert!(!view.read_with(cx, |v, _| v.working()));
    }

    #[gpui::test]
    fn unknown_focus_never_submits(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).focus);
        });
        cx.simulate_keystrokes("enter space cmd-enter");
        assert!(!view.read_with(cx, |v, _| v.working()));
    }

    #[gpui::test]
    fn space_activates_focused_archive_but_held_key_does_not(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).controls[SUBMIT]);
        });
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("space").unwrap(),
            is_held: true,
        });
        assert!(!view.read_with(cx, |v, _| v.working()));
        cx.simulate_keystrokes("space");
        assert!(view.read_with(cx, |v, _| v.working()));
    }

    #[gpui::test]
    fn tab_from_summary_follows_visual_order(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).summary.focus_handle(cx));
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[REFRESH].is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).labels.focus_handle(cx).is_focused(window)));
        cx.simulate_keystrokes("shift-tab shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).summary.focus_handle(cx).is_focused(window)));
    }

    #[gpui::test]
    fn dynamic_chips_refresh_and_reverse_navigation(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |v, cx| {
            v.labels.update(cx, |e, cx| e.set_text("one,two", cx));
            v.add_labels(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("tab tab");
        cx.update(|window, cx| assert!(view.read(cx).chip_focus[0].1.is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).chip_focus[1].1.is_focused(window)));
        cx.simulate_keystrokes("space");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert_eq!(view.read(cx).label_chips, vec!["one"]);
            assert!(view.read(cx).labels.focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).chip_focus[0].1.is_focused(window)));
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert_eq!(view.read(cx).label_chips, Vec::<String>::new());
        });
        view.update(cx, Review::refresh);
        cx.update(|window, cx| {
            window.focus(&view.read(cx).summary.focus_handle(cx));
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).labels.focus_handle(cx).is_focused(window)));
        view.update(cx, |v, cx| v.refreshed("Draft", Ok("New draft".into()), cx));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[REFRESH].is_focused(window)));
    }

    #[gpui::test]
    fn navigation_buttons_emit_and_busy_controls_do_nothing(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let cancellations = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = opened.clone();
        let cancelled = cancellations.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, event, _| match event {
                ReviewEvent::Open { timeline } => observed.borrow_mut().push(*timeline),
                ReviewEvent::Cancel => cancelled.set(cancelled.get() + 1),
                _ => {}
            })
            .detach();
            window.draw(cx).clear();
        });
        // Reverse wraps from the first field to the final action.
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[SUBMIT].is_focused(window)));
        cx.simulate_keystrokes("shift-tab shift-tab enter shift-tab space");
        assert_eq!(*opened.borrow(), vec![true, false]);
        assert!(!view.read_with(cx, |v, _| v.working()));
        view.update(cx, Review::submit);
        cx.simulate_keystrokes("enter space escape tab shift-tab");
        assert_eq!(*opened.borrow(), vec![true, false]);
        assert_eq!(cancellations.get(), 0);
        assert!(view.read_with(cx, |v, _| v.working()));
    }

    #[gpui::test]
    fn dirty_consent_requires_focused_nonrepeated_activation(cx: &mut TestAppContext) {
        let approved = ArchiveReview {
            summary: "Approved".into(),
            ..Default::default()
        };
        let (view, cx) =
            cx.add_window_view(|_, cx| Review::new("Chat", "Draft", Some(approved), 1, cx));
        let forces = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = forces.clone();
        view.update(cx, |v, cx| {
            v.dirty = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if let ReviewEvent::Submit { force, .. } = event {
                    observed.borrow_mut().push(*force);
                }
            })
            .detach();
            window.draw(cx).clear();
            assert!(view.read(cx).controls[CANCEL].is_focused(window));
        });
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[SUBMIT].is_focused(window)));
        for key in ["enter", "space"] {
            cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: true,
            });
        }
        assert!(forces.borrow().is_empty());
        cx.simulate_keystrokes("space enter");
        assert_eq!(*forces.borrow(), vec![true]);
        assert!(!view.read_with(cx, |v, _| v.dirty));
    }

    #[gpui::test]
    fn uncertain_retry_is_read_only_and_starts_on_back(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |v, cx| {
            let request = v.value(cx);
            v.submit(cx);
            v.failed(request, true, "Offline".into(), cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).controls[CANCEL].is_focused(window));
            assert!(!view.read(cx).editable());
        });
        cx.simulate_keystrokes("tab tab tab tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[CANCEL].is_focused(window)));
        cx.simulate_keystrokes("tab space");
        assert!(view.read_with(cx, |v, _| v.working()));
        assert_eq!(view.read_with(cx, |v, cx| v.value(cx).summary), "Draft");
    }

    #[gpui::test]
    fn learning_and_editor_space_only_affect_the_focused_control(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).controls[LEARNING]);
        });
        cx.simulate_keystrokes("space");
        assert!(view.read_with(cx, |v, _| v.learning));
        cx.simulate_keystrokes("enter");
        assert!(!view.read_with(cx, |v, _| v.learning));
        cx.update(|window, cx| {
            window.focus(&view.read(cx).labels.focus_handle(cx));
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("space");
        assert!(!view.read_with(cx, |v, _| v.working()));
        assert!(!view.read_with(cx, |v, _| v.learning));
        assert_eq!(
            view.read_with(cx, |v, cx| v.labels.read(cx).text().to_owned()),
            " "
        );
    }

    #[gpui::test]
    fn multiline_enter_edits_and_command_enter_does_not_submit(cx: &mut TestAppContext) {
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
        assert!(!view.read_with(cx, |v, _| v.working()));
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
