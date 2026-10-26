//! Review context before removing a managed workspace. Network work belongs to the root helper.
use crate::{cards::button, editor::Editor, routines::input, theme};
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
const DETAILS: usize = 6;
const INSPECT: usize = 7;
const RETURN: usize = 8;
const CONFIRM: usize = 9;
const CONTROL_COUNT: usize = 10;

#[derive(Clone)]
pub(crate) enum ReviewEvent {
    Cancel,
    Submit { review: ArchiveReview, force: bool },
    Refresh,
    InspectChanges,
    Open { timeline: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Idle,
    Refreshing,
    Archiving,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Review,
    Details,
    ConfirmDiscard,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ConfirmationPhase {
    Capturing,
    Ready,
}

pub(crate) struct Review {
    pub summary: Entity<Editor>,
    pub confirmation: Option<String>,
    pub confirmation_phase: ConfirmationPhase,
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
    mode: Mode,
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
            let mut e = Editor::new("Optional: write the context worth keeping", cx);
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
            confirmation: None,
            confirmation_phase: ConfirmationPhase::Ready,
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
            mode: Mode::Review,
            focus: cx.focus_handle(),
            controls: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            chip_focus: Vec::new(),
            pending_focus: None,
            needs_focus: true,
            scroll: gpui::ScrollHandle::new(),
        }
    }
    pub(crate) fn mark_working(&mut self) {
        self.activity = Activity::Archiving;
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
        if self.working()
            || self.confirmation.is_some()
                && self.confirmation_phase == ConfirmationPhase::Capturing
        {
            return;
        }
        if self.dirty {
            self.mode = Mode::ConfirmDiscard;
            self.pending_focus = Some(self.controls[RETURN].clone());
            cx.notify();
            return;
        }
        self.submit_request(false, cx);
    }

    fn submit_request(&mut self, force: bool, cx: &mut Context<Self>) {
        let review = self.value(cx);
        if let Err(e) = self
            .confirmation
            .as_ref()
            .map_or_else(|| review.validate(), |_| Ok(()))
        {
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
        self.mode = Mode::Review;
        if force {
            self.dirty = false;
        }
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
                    self.back(cx);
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

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::ConfirmDiscard {
            self.mode = Mode::Review;
            self.pending_focus = Some(self.controls[SUBMIT].clone());
            cx.notify();
        } else {
            self.activate(CANCEL, cx);
        }
    }

    fn enabled(&self, index: usize) -> bool {
        if self.confirmation.is_some() {
            return !self.working()
                && (index == CANCEL
                    || index == SUBMIT && self.confirmation_phase == ConfirmationPhase::Ready);
        }
        !self.working()
            && match index {
                REFRESH => {
                    self.editable() && !self.refreshing() && self.mode != Mode::ConfirmDiscard
                }
                LEARNING => self.editable() && self.mode != Mode::ConfirmDiscard,
                DETAILS => self.has_details() && self.mode != Mode::ConfirmDiscard,
                INSPECT => self.dirty && self.mode != Mode::ConfirmDiscard,
                RETURN => self.mode == Mode::ConfirmDiscard,
                CONFIRM => self.mode == Mode::ConfirmDiscard && self.dirty,
                _ => self.mode != Mode::ConfirmDiscard,
            }
    }

    fn focus_order(&self, cx: &App) -> Vec<FocusHandle> {
        if self.working() {
            return Vec::new();
        }
        if self.confirmation.is_some() {
            return vec![self.controls[CANCEL].clone(), self.controls[SUBMIT].clone()];
        }
        if self.mode == Mode::ConfirmDiscard {
            return vec![
                self.controls[RETURN].clone(),
                self.controls[CONFIRM].clone(),
            ];
        }
        let mut handles = vec![
            self.controls[RECORD].clone(),
            self.controls[TIMELINE].clone(),
        ];
        if self.editable() {
            handles.push(self.summary.focus_handle(cx));
        }
        if self.has_details() {
            handles.push(self.controls[DETAILS].clone());
        }
        handles.push(self.controls[SUBMIT].clone());
        if self.dirty {
            handles.push(self.controls[INSPECT].clone());
        }
        if self.editable() {
            if !self.refreshing() {
                handles.push(self.controls[REFRESH].clone());
            }
            handles.extend(self.chip_focus.iter().map(|(_, h)| h.clone()));
            handles.push(self.labels.focus_handle(cx));
            handles.push(self.controls[LEARNING].clone());
        }
        handles.push(self.controls[CANCEL].clone());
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
        if self.mode == Mode::ConfirmDiscard {
            // confirmation actions finish the document, even when the target list is tall.
            self.scroll.scroll_to_bottom();
            return;
        }
        if self.confirmation.is_some() {
            if self.controls[SUBMIT].is_focused(window) {
                self.scroll.scroll_to_bottom();
            }
            return;
        }
        // fixed groups: header, navigation, summary, notice, completion, refresh, metadata, back.
        let section = if self.controls[RECORD].is_focused(window)
            || self.controls[TIMELINE].is_focused(window)
        {
            1
        } else if self.summary.focus_handle(cx).is_focused(window) {
            2
        } else if self.controls[REFRESH].is_focused(window) {
            5
        } else if self.controls[CANCEL].is_focused(window) {
            7
        } else if self.labels.focus_handle(cx).is_focused(window)
            || self.controls[LEARNING].is_focused(window)
            || self.chip_focus.iter().any(|(_, h)| h.is_focused(window))
        {
            6
        } else if self.controls[DETAILS].is_focused(window) {
            3
        } else {
            4
        };
        self.scroll.scroll_to_item(section);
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
            RETURN => self.back(cx),
            CONFIRM => self.submit_request(true, cx),
            INSPECT => cx.emit(ReviewEvent::InspectChanges),
            DETAILS => {
                self.mode = if self.mode == Mode::Details {
                    Mode::Review
                } else {
                    Mode::Details
                };
                cx.notify();
            }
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
        button(
            id,
            index == INSPECT || index == CONFIRM || (index == SUBMIT && !self.dirty),
        )
        .debug_selector(move || id.into())
        .track_focus(&self.controls[index])
        .border_1()
        .border_color(if self.controls[index].is_focused(window) {
            theme::attention()
        } else {
            theme::border()
        })
        .when(
            matches!(index, RECORD | TIMELINE | CANCEL | DETAILS | REFRESH),
            |d| {
                d.bg(theme::ground())
                    .border_color(if self.controls[index].is_focused(window) {
                        theme::attention()
                    } else {
                        theme::fade(theme::ground(), 0.)
                    })
            },
        )
        .when(index == CONFIRM, |d| {
            d.bg(theme::danger()).text_color(theme::ground())
        })
        .when(!self.enabled(index), |d| d.opacity(0.45))
        .child(label)
    }

    fn summary_section(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .debug_selector(|| "archive-summary".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .when(self.editable(), |d| {
                d.child(input(&self.summary, 100.).border_color(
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
                        .flex_none()
                        .w_full()
                        .text_sm()
                        .child(self.value(cx).summary),
                )
            })
    }

    fn refresh_section(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(theme::border())
            .pt_3()
            .when(self.editable(), |d| {
                d.child(div().text_xs().text_color(theme::muted()).child("OPTIONAL"))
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
                        .w(px(124.))
                        .on_click(cx.listener(|s, _, _, cx| s.activate(REFRESH, cx))),
                    )
            })
    }

    fn metadata(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let value = self.value(cx);
        let learning = value.learning;
        let row = div().flex_none().flex().flex_wrap().items_center().gap_2();
        if !self.editable() {
            return row
                .child(div().text_sm().text_color(theme::muted()).child(
                    if value.labels.is_empty() {
                        "No labels".into()
                    } else {
                        value.labels.join(" · ")
                    },
                ))
                .child(
                    div()
                        .debug_selector(move || format!("archive-learning/{learning}"))
                        .text_sm()
                        .text_color(theme::muted())
                        .child(if learning {
                            "Learning enabled"
                        } else {
                            "Not kept for learning"
                        }),
                );
        }
        row.children(self.label_chips.iter().enumerate().map(|(index, label)| {
            let remove = label.clone();
            let handle = self
                .chip_focus
                .iter()
                .find(|(item, _)| item == label)
                .unwrap()
                .1
                .clone();
            div()
                .debug_selector(move || format!("archive-label-{index}"))
                .flex_none()
                .flex()
                .items_center()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .bg(theme::raised())
                .text_sm()
                .child(label.clone())
                .child(
                    button(("remove-label", index), false)
                        .flex_none()
                        .ml_1()
                        .track_focus(&handle)
                        .border_1()
                        .border_color(if handle.is_focused(window) {
                            theme::attention()
                        } else {
                            theme::border()
                        })
                        .child("×")
                        .on_click(cx.listener(move |s, _, _, cx| s.remove_label(&remove, cx))),
                )
        }))
        .child(
            div()
                .flex_none()
                .w(px(140.))
                .child(input(&self.labels, 30.)),
        )
        .child(
            self.action(
                "archive-learning",
                LEARNING,
                if learning {
                    "✓ Keep for learning"
                } else {
                    "○ Keep for learning"
                },
                window,
            )
            .debug_selector(move || format!("archive-learning/{learning}"))
            .on_click(cx.listener(|s, _, _, cx| s.activate(LEARNING, cx))),
        )
    }

    fn has_details(&self) -> bool {
        self.error.is_some() || !self.completed.is_empty() || !self.dirty_keys.is_empty()
    }

    fn notice_text(&self, cx: &App) -> String {
        if self.dirty {
            let count = self.dirty_keys.len().max(1);
            return if count == 1 {
                "Workspace kept: uncommitted files or unpushed commits prevent cleanup.".into()
            } else {
                format!(
                    "{count} workspaces kept: uncommitted files or unpushed commits prevent cleanup."
                )
            };
        }
        if self.pending.is_some() {
            return "Approval could not be confirmed. Retry with the exact saved review.".into();
        }
        if self.error.is_some() {
            return self.value(cx).validate().err().map_or_else(
                || "Review needs attention. Open Details for the error.".into(),
                str::to_string,
            );
        }
        "History stays. Archiving stops active work and removes the managed workspace.".into()
    }

    fn scope_note(&self) -> Option<String> {
        if !self.completed.is_empty() {
            return Some(format!(
                "{} workspaces already removed; leaving does not undo cleanup. Scope: {} sessions.",
                self.completed.len(),
                self.scope
            ));
        }
        (self.scope > 1).then(|| {
            format!(
                "Includes {} captured descendant sessions; active work stops on each machine.",
                self.scope - 1
            )
        })
    }

    fn notice(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let warning = self.dirty || self.pending.is_some() || self.error.is_some();
        let color = if warning {
            gpui::rgb(if theme::is_dark() {
                0x00d6_b86f
            } else {
                0x008c_6a2d
            })
        } else {
            theme::muted()
        };
        div()
            .debug_selector(|| "archive-notice".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(5.))
            .bg(theme::fade(color, 0.08))
            .text_sm()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(color)
                            .child(self.notice_text(cx)),
                    )
                    .when(self.has_details(), |row| {
                        row.child(
                            self.action(
                                "archive-details",
                                DETAILS,
                                if self.mode == Mode::Details {
                                    "Hide details"
                                } else {
                                    "Details"
                                },
                                window,
                            )
                            .flex_none()
                            .on_click(cx.listener(|s, _, _, cx| s.activate(DETAILS, cx))),
                        )
                    }),
            )
            .children(self.scope_note().map(|note| {
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(note)
            }))
            .when(self.mode == Mode::Details, |panel| {
                panel
                    .children(self.completed.iter().map(|(machine, id)| {
                        div()
                            .flex_none()
                            .text_xs()
                            .child(format!("Removed: {machine} / {id}"))
                    }))
                    .children(self.dirty_keys.iter().map(|(machine, id)| {
                        div()
                            .flex_none()
                            .text_xs()
                            .child(format!("Changes remain: {machine} / {id}"))
                    }))
                    .children(self.error.clone().map(|error| {
                        div()
                            .debug_selector(|| "archive-error".into())
                            .flex_none()
                            .text_sm()
                            .child(error)
                    }))
            })
    }

    fn footer(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let row = div().flex_none().flex().flex_col().gap_2();
        if self.mode == Mode::ConfirmDiscard {
            return row.children(self.dirty_keys.iter().map(|(machine, id)| div().flex_none().text_xs().text_color(theme::muted()).child(format!("{machine} / {id}"))))
                .child(div().debug_selector(|| "archive-loss-warning".into()).flex_none().text_sm().child(format!("Discard uncommitted files and unpushed commits permanently for {} / {}? This cannot be undone. Other workspaces require separate confirmation. The approved record is retained.", self.dirty_keys.first().map_or("unknown", |k| k.0.as_str()), self.dirty_keys.first().map_or("unknown", |k| k.1.as_str()))))
                .child(div().flex_none().flex().gap_2()
                    .child(self.action("archive-return", RETURN, "Keep changes", window).on_click(cx.listener(|s, _, _, cx| s.activate(RETURN, cx))))
                    .child(self.action("archive-confirm", CONFIRM, "Discard permanently", window).ml_auto().on_click(cx.listener(|s, event: &gpui::ClickEvent, window, cx| { if !event.modifiers().modified() && matches!(event, gpui::ClickEvent::Mouse(_)) { window.focus(&s.controls[CONFIRM]); s.activate(CONFIRM, cx); } }))));
        }
        row.child(
            div()
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    self.action(
                        "archive-submit",
                        SUBMIT,
                        if self.working() {
                            "Archiving…"
                        } else if self.dirty {
                            "Discard changes…"
                        } else if self.approved.is_some() {
                            "Retry cleanup"
                        } else if self.pending.is_some() {
                            "Retry archive"
                        } else {
                            "Archive & remove workspace"
                        },
                        window,
                    )
                    .ml_auto()
                    .on_click(cx.listener(|s, _, _, cx| s.activate(SUBMIT, cx))),
                )
                .when(self.dirty, |d| {
                    d.child(
                        self.action("archive-inspect", INSPECT, "Inspect workspace", window)
                            .on_click(cx.listener(|s, _, _, cx| s.activate(INSPECT, cx))),
                    )
                }),
        )
    }
    fn scope_confirmation(
        &self,
        scope: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .id("project-archive-confirmation")
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(theme::ground())
            .text_color(theme::text())
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .child(div().text_xl().child(self.title.clone()))
            .child(div().flex_none().text_sm().child(scope))
            .children(
                self.error
                    .clone()
                    .map(|e| div().text_color(theme::danger()).child(e)),
            )
            .child(
                self.action(
                    "project-archive-confirm",
                    SUBMIT,
                    "Confirm frozen scope",
                    window,
                )
                .on_click(cx.listener(|s, _, _, cx| s.submit(cx))),
            )
            .child(
                self.action("project-archive-cancel", CANCEL, "Cancel", window)
                    .on_click(cx.listener(|s, _, _, cx| s.activate(CANCEL, cx))),
            )
            .into_any_element()
    }

    fn prepare_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_chips(cx);
        if self.needs_focus {
            let handle = if self.confirmation.is_none() && self.editable() && !self.working() {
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
            && !self.working()
        {
            window.focus(&handle);
            self.reveal_focus(window, cx);
        }
        self.sync_tab_stops();
    }

    fn sync_tab_stops(&mut self) {
        for index in 0..self.controls.len() {
            self.controls[index] = self.controls[index].clone().tab_stop(self.enabled(index));
        }
        let editable = self.editable() && !self.working() && self.mode != Mode::ConfirmDiscard;
        for (_, handle) in &mut self.chip_focus {
            *handle = handle.clone().tab_stop(editable);
        }
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_focus(window, cx);
        if let Some(scope) = self.confirmation.clone() {
            return self.scope_confirmation(scope, window, cx);
        }
        div()
            .id("archive-review")
            .debug_selector(|| "archive-review".into())
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .bg(theme::ground())
            .text_color(theme::text())
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .capture_key_up(|event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_action(cx.listener(|view, _: &crate::editor::Send, window, cx| {
                // editor bindings may dispatch before raw keys; only edit, never activate a button.
                view.editor_enter(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(|_: &crate::editor::Queue, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|s, _: &crate::editor::Interrupt, _, cx| {
                s.back(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|s, _: &crate::editor::Complete, window, cx| {
                s.cycle_focus(false, window, cx);
                cx.stop_propagation();
            }))
            .max_w(px(810.))
            .mx_auto()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(if self.dirty {
                                "ARCHIVE · CLEANUP PENDING"
                            } else if self.approved.is_some() {
                                "ARCHIVE · APPROVED"
                            } else if self.pending.is_some() {
                                "ARCHIVE REVIEW · APPROVAL UNCERTAIN"
                            } else {
                                "ARCHIVE REVIEW"
                            }),
                    )
                    .child(div().text_size(px(23.)).child(self.title.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .border_b_1()
                            .border_color(theme::attention())
                            .child("Summary"),
                    )
                    .child(
                        self.action("archive-record", RECORD, "Full record", window)
                            .on_click(cx.listener(|s, _, _, cx| s.activate(RECORD, cx))),
                    )
                    .child(
                        self.action("archive-timeline", TIMELINE, "Timeline", window)
                            .on_click(cx.listener(|s, _, _, cx| s.activate(TIMELINE, cx))),
                    ),
            )
            .child(self.summary_section(window, cx))
            .child(self.notice(window, cx))
            .child(self.footer(window, cx))
            .when(self.mode != Mode::ConfirmDiscard, |d| {
                d.child(self.refresh_section(window, cx))
                    .child(self.metadata(window, cx))
                    .child(
                        div().flex_none().flex().child(
                            self.action("archive-cancel", CANCEL, "Back to chat", window)
                                .on_click(cx.listener(|s, _, _, cx| s.activate(CANCEL, cx))),
                        ),
                    )
            })
            .into_any_element()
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
    fn dispatched_send_cannot_confirm_discard(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |view, cx| {
            view.dirty = true;
            view.submit(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).controls[CONFIRM]);
            window.draw(cx).clear();
        });
        cx.dispatch_action(crate::editor::Send);
        assert!(
            !view.read_with(cx, |view, _| view.working()),
            "a generic Send action is not explicit discard consent"
        );
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |view, _| view.working()));
    }

    #[gpui::test]
    fn confirmation_focus_reveals_buttons_after_many_dirty_targets(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 80, cx));
        cx.simulate_resize(gpui::size(px(500.), px(260.)));
        view.update(cx, |view, cx| {
            view.dirty = true;
            view.dirty_keys = (0..80)
                .map(|i| ("machine".into(), format!("{i:032x}")))
                .collect();
            view.submit(cx);
        });
        for (key, selector) in [
            (None, "archive-return"),
            (Some("tab"), "archive-confirm"),
            (Some("shift-tab"), "archive-return"),
        ] {
            if let Some(key) = key {
                cx.simulate_keystrokes(key);
            }
            cx.update(|window, cx| {
                window.draw(cx).clear();
                window.draw(cx).clear();
            });
            let bounds = cx.debug_bounds(selector).unwrap();
            assert!(
                bounds.top() >= px(0.) && bounds.bottom() <= px(260.),
                "focused {selector} must stay visible: {bounds:?}"
            );
            let warning = cx.debug_bounds("archive-loss-warning").unwrap();
            assert!(
                warning.top() >= px(0.) && warning.bottom() <= bounds.top(),
                "permanent-loss warning must stay next to confirmation: {warning:?}"
            );
        }
    }

    #[gpui::test]
    fn discard_escape_returns_before_cancelling_and_release_never_confirms(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        let cancelled = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = cancelled.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if matches!(event, ReviewEvent::Cancel) {
                    observed.set(observed.get() + 1);
                }
            })
            .detach();
        });
        view.update(cx, |v, cx| {
            v.dirty = true;
            v.submit(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).controls[RETURN].is_focused(window));
        });
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
        });
        assert!(!view.read_with(cx, |v, _| v.working()));
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |v, _| v.mode == Mode::ConfirmDiscard));
        assert_eq!(cancelled.get(), 0);
        cx.simulate_keystrokes("escape");
        assert_eq!(cancelled.get(), 1);
    }

    #[gpui::test]
    fn details_are_focused_within_one_notice(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |v, cx| {
            v.error = Some("Raw diagnostic".into());
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).mode != Mode::Details);
            window.focus(&view.read(cx).summary.focus_handle(cx));
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[DETAILS].is_focused(window)));
        cx.simulate_keystrokes("space");
        assert!(view.read_with(cx, |v, _| v.mode == Mode::Details));
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: Keystroke::parse("space").unwrap(),
        });
        assert!(view.read_with(cx, |v, _| v.mode == Mode::Details));
    }

    #[gpui::test]
    fn dirty_submit_opens_confirmation_without_network(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |v, cx| {
            v.dirty = true;
            v.submit(cx);
            assert!(!v.working(), "opening discard is not consent");
        });
    }

    #[gpui::test]
    fn approved_dirty_document_fits_compact_viewport(cx: &mut TestAppContext) {
        let approved = ArchiveReview {
            summary: "Decisions worth keeping.".into(),
            ..Default::default()
        };
        let (view, cx) =
            cx.add_window_view(|_, cx| Review::new("Chat", "Draft", Some(approved), 1, cx));
        view.update(cx, |v, cx| {
            v.dirty = true;
            v.error = Some("local / abcabcabcabcabcabcabcabcabcabcac: the workspace has uncommitted files or unpushed commits; confirm discard to remove it (409)".into());
            v.dirty_keys = (0..4).map(|i| ("local".into(), format!("{i:032x}"))).collect();
            v.completed = (4..8).map(|i| ("remote".into(), format!("{i:032x}"))).collect();
            v.scope = 8;
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(800.), px(450.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let footer = cx.debug_bounds("archive-submit").unwrap();
        assert!(
            footer.bottom() <= px(450.),
            "compact document footer: {footer:?}"
        );
    }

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
    fn readonly_summary_keeps_multiline_height_above_metadata(cx: &mut TestAppContext) {
        for state in ["approved", "pending", "dirty"] {
            let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
            view.update(cx, |view, cx| {
                let summary = (1..=20)
                    .map(|line| format!("Summary line {line}: preserve the decisions and context from this session so that future work can continue without losing important details."))
                    .collect::<Vec<_>>()
                    .join("\n");
                let stored = ArchiveReview {
                    summary: summary.clone(),
                    ..Default::default()
                };
                match state {
                    "approved" => view.approved = Some(stored),
                    "pending" => view.pending = Some(stored),
                    _ => {
                        view.dirty = true;
                        view.summary.update(cx, |editor, cx| editor.set_text(&summary, cx));
                    }
                }
                cx.notify();
            });
            cx.simulate_resize(gpui::size(px(500.), px(400.)));
            cx.update(|window, cx| window.draw(cx).clear());
            let summary = cx.debug_bounds("archive-summary").unwrap();
            let learning = cx.debug_bounds("archive-learning/false").unwrap();
            assert!(
                summary.size.height >= px(880.),
                "{state} summary must reserve wrapped lines: {summary:?}"
            );
            assert!(
                learning.top() >= summary.bottom(),
                "{state} metadata must follow summary: {summary:?}, {learning:?}"
            );
        }
    }

    #[gpui::test]
    fn review_errors_keep_their_height_in_short_windows(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |view, cx| {
            view.mode = Mode::Details;
            view.error =
                Some("First line\nSecond line\nThird line\nFourth line\nFifth line".into());
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(500.), px(400.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let error = cx.debug_bounds("archive-error").unwrap();
        assert!(
            error.size.height >= px(110.),
            "error text must not be compressed below its content: {error:?}"
        );
    }

    #[gpui::test]
    fn label_removal_stays_on_one_line(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |view, cx| {
            view.labels
                .update(cx, |editor, cx| editor.set_text("verification", cx));
            view.add_labels(cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let chip = cx.debug_bounds("archive-label-0").unwrap();
        assert!(
            chip.size.height <= px(40.),
            "a chip and its removal action must share one row: {chip:?}"
        );
    }

    #[gpui::test]
    fn keyboard_focus_scrolls_footer_into_small_viewport(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.simulate_resize(gpui::size(px(500.), px(400.)));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("tab");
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
        cx.simulate_keystrokes("shift-tab");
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
        assert!(!view.read_with(cx, |view, _| view.working()));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).controls[RETURN].is_focused(window));
        });
        cx.simulate_keystrokes("tab");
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
                !view.read_with(cx, |v, _| v.working()),
                "{key} cannot confirm discard"
            );
        }
        cx.dispatch_action(crate::editor::Queue);
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
            is_held: true,
        });
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
        });
        assert!(!view.read_with(cx, |v, _| v.working()));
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
    fn optional_actions_stay_visible_with_tall_metadata(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        view.update(cx, |view, cx| {
            view.labels.update(cx, |editor, cx| {
                editor.set_text(
                    &(0..30)
                        .map(|i| format!("label-{i:02}-long"))
                        .collect::<Vec<_>>()
                        .join(","),
                    cx,
                );
            });
            view.add_labels(cx);
        });
        cx.simulate_resize(gpui::size(px(400.), px(300.)));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).controls[SUBMIT]);
        });
        for (keys, selector) in [
            ("tab", "archive-refresh"),
            (
                "shift-tab shift-tab shift-tab shift-tab shift-tab",
                "archive-cancel",
            ),
        ] {
            cx.simulate_keystrokes(keys);
            cx.update(|window, cx| {
                window.draw(cx).clear();
                window.draw(cx).clear();
            });
            let bounds = cx.debug_bounds(selector).unwrap();
            assert!(
                bounds.top() >= px(0.) && bounds.bottom() <= px(300.),
                "{selector}: {bounds:?}"
            );
        }
    }

    #[gpui::test]
    fn completion_precedes_optional_controls(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.simulate_resize(gpui::size(px(900.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let summary = cx.debug_bounds("archive-summary").unwrap();
        let notice = cx.debug_bounds("archive-notice").unwrap();
        let submit = cx.debug_bounds("archive-submit").unwrap();
        let refresh = cx.debug_bounds("archive-refresh").unwrap();
        assert!(summary.bottom() <= notice.top());
        assert!(notice.bottom() <= submit.top());
        assert!(submit.bottom() <= refresh.top());
    }

    #[gpui::test]
    fn tab_from_summary_follows_visual_order(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Review::new("Chat", "Draft", None, 1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&view.read(cx).summary.focus_handle(cx));
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[SUBMIT].is_focused(window)));
        assert!(!view.read_with(cx, |view, _| view.working()));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[REFRESH].is_focused(window)));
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
        cx.simulate_keystrokes("tab tab tab");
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
        cx.simulate_keystrokes("tab tab");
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
        cx.update(|window, cx| window.focus(&view.read(cx).controls[SUBMIT]));
        cx.update(|window, cx| assert!(view.read(cx).controls[SUBMIT].is_focused(window)));
        cx.update(|window, cx| window.focus(&view.read(cx).controls[TIMELINE]));
        cx.simulate_keystrokes("enter shift-tab space");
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
        cx.update(|window, cx| window.focus(&view.read(cx).controls[SUBMIT]));
        cx.update(|window, cx| assert!(view.read(cx).controls[SUBMIT].is_focused(window)));
        for key in ["enter", "space"] {
            cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: true,
            });
        }
        assert!(forces.borrow().is_empty());
        cx.simulate_keystrokes("space");
        assert!(forces.borrow().is_empty());
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(view.read(cx).controls[RETURN].is_focused(window));
        });
        cx.simulate_keystrokes("tab space enter");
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
        cx.simulate_keystrokes("tab tab tab tab tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[CANCEL].is_focused(window)));
        cx.simulate_keystrokes("shift-tab space");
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
    fn review_validation_allows_empty_summary_but_rejects_duplicate_and_long_labels() {
        let mut r = ev_client::ArchiveReview::default();
        assert!(r.validate().is_ok());
        r.summary = "Kept context".into();
        assert!(r.validate().is_ok());
        r.labels = vec!["same".into(), "same".into()];
        assert!(r.validate().is_err());
        r.labels = vec!["x".repeat(41)];
        assert!(r.validate().is_err());
    }
}
