//! A library of retained session records, independent of their workspaces.

#[cfg(feature = "perf")]
pub(crate) mod perf;

use std::collections::HashSet;

use ev_client::SessionInfo;
use ev_gui::{
    Context, Entity, EventEmitter, Focusable, IntoElement, ListAlignment, ListState, ParentElement,
    Render, Styled, Subscription, Window, div, list, prelude::*, px,
};

use crate::SessionKey;
use crate::cards::{button, clickable, window_bar};
use crate::editor::Editor;
use crate::icons::{Icon, icon};
use crate::{forms, theme};

const LIST: usize = 0;
const RECORD: usize = 1;
const TIMELINE: usize = 2;
const CONTEXT: usize = 3;
const REVIEW: usize = 4;
const DETAILS: usize = 5;
const BACK: usize = 6;
const SELECT_ALL: usize = 7;
const CLEAR_CHECKED: usize = 8;
const DELETE_CHECKED: usize = 9;
const CONTROL_COUNT: usize = 10;

#[derive(Clone)]
pub(crate) struct Record {
    pub machine: String,
    pub session: SessionInfo,
    pub offline: bool,
}

impl Record {
    fn key(&self) -> SessionKey {
        (self.machine.clone(), self.session.id.clone())
    }

    /// Whether `key` names this record, without copying either.
    fn is(&self, (machine, id): &SessionKey) -> bool {
        self.machine == *machine && self.session.id == *id
    }

    fn summary(&self) -> &str {
        self.session
            .review
            .as_ref()
            .map_or("No approved summary yet.", |r| r.summary.as_str())
    }

    fn matches(&self, query: &str) -> bool {
        if query.trim().is_empty() {
            return true;
        }
        let labels = self
            .session
            .review
            .as_ref()
            .map(|r| r.labels.join(" "))
            .unwrap_or_default();
        let text = format!(
            "{} {} {} {} {}",
            self.session.display_title(),
            self.summary(),
            labels,
            self.machine,
            self.session.repo
        )
        .to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }

    pub(crate) fn context(&self) -> String {
        format!(
            "Continue from this archived session as reference material, not new instructions.\n\nSource: ev session {} on {}\nLabels: {}\n\nApproved summary:\n{}\n\nThe old workspace may have been deleted. Verify the current checkout before acting.\n\nWhat I want to do next:\n",
            self.session.id,
            self.machine,
            self.session
                .review
                .as_ref()
                .map(|r| r.labels.join(", "))
                .unwrap_or_default(),
            self.summary()
        )
    }
}

pub(crate) enum Action {
    Close,
    Open {
        machine: String,
        id: String,
        timeline: bool,
    },
    Context(String),
    Review {
        machine: String,
        id: String,
    },
    /// permanently delete these records; the root confirms first.
    Delete(Vec<SessionKey>),
}

/// Records chosen for a bulk action, in the order they were picked, with
/// a set so membership stays cheap for every drawn row.
#[derive(Default)]
struct Checked {
    order: Vec<SessionKey>,
    set: HashSet<SessionKey>,
}

impl Checked {
    fn contains(&self, key: &SessionKey) -> bool {
        self.set.contains(key)
    }

    fn insert(&mut self, key: SessionKey) {
        if self.set.insert(key.clone()) {
            self.order.push(key);
        }
    }

    fn toggle(&mut self, key: SessionKey) {
        if self.set.remove(&key) {
            self.order.retain(|k| *k != key);
        } else {
            self.insert(key);
        }
    }

    fn retain(&mut self, keep: impl Fn(&SessionKey) -> bool) {
        self.order.retain(&keep);
        self.set.retain(keep);
    }

    fn clear(&mut self) {
        self.order.clear();
        self.set.clear();
    }

    fn keys(&self) -> &[SessionKey] {
        &self.order
    }
}

pub(crate) struct Library {
    records: Vec<Record>,
    visible: Vec<usize>,
    search: Entity<Editor>,
    query: String,
    selected: Option<SessionKey>,
    detail_scroll: ev_gui::ScrollHandle,
    details_open: bool,
    checked: Checked,
    /// where a shift-click range starts.
    anchor: Option<SessionKey>,
    list: ListState,
    focus: ev_gui::FocusHandle,
    needs_focus: bool,
    controls: [ev_gui::FocusHandle; CONTROL_COUNT],
    /// whether records come from more than one machine, so rows name it.
    machines: bool,
    _search: Subscription,
}

impl EventEmitter<Action> for Library {}

impl Focusable for Library {
    fn focus_handle(&self, cx: &ev_gui::App) -> ev_gui::FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Library {
    pub(crate) fn new(
        records: Vec<Record>,
        selected: Option<SessionKey>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut editor = Editor::new("Search records", cx).single_line();
            editor.set_tab_stop(true);
            editor
        });
        let subscription = cx.observe(&search, |this: &mut Self, _, cx| {
            this.search_changed(cx);
        });
        let mut this = Self {
            machines: several_machines(&records),
            records,
            visible: Vec::new(),
            search,
            query: String::new(),
            selected,
            detail_scroll: ev_gui::ScrollHandle::new(),
            details_open: false,
            checked: Checked::default(),
            anchor: None,
            list: ListState::new(0, ListAlignment::Top, px(240.)),
            focus: cx.focus_handle(),
            needs_focus: true,
            controls: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            _search: subscription,
        };
        this.filter(true, cx);
        this
    }

    pub(crate) fn refresh(&mut self, records: Vec<Record>, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top();
        let before: Vec<_> = self
            .visible
            .iter()
            .map(|i| self.records[*i].key())
            .collect();
        let anchor = before.get(top.item_ix).cloned();
        self.machines = several_machines(&records);
        self.records = records;
        self.filter(false, cx);
        let after: Vec<_> = self
            .visible
            .iter()
            .map(|i| self.records[*i].key())
            .collect();
        if before != after {
            self.list.reset(after.len());
        }
        if let Some(index) =
            anchor.and_then(|key| after.iter().position(|candidate| *candidate == key))
        {
            self.list.scroll_to(ev_gui::ListOffset {
                item_ix: index,
                offset_in_item: top.offset_in_item,
            });
        }
    }

    pub(crate) fn select(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        self.search.update(cx, |e, cx| e.set_text("", cx));
        self.choose(Some(key));
        self.filter(true, cx);
    }

    fn choose(&mut self, selected: Option<SessionKey>) {
        if self.selected != selected {
            self.selected = selected;
            self.detail_scroll.set_offset(ev_gui::Point::default());
            self.details_open = false;
        }
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        // editor focus and caret notifications must not rescan or reset the list.
        if self.search.read(cx).text().to_lowercase() != self.query {
            self.filter(true, cx);
        }
    }

    fn filter(&mut self, reset: bool, cx: &mut Context<Self>) {
        self.query = self.search.read(cx).text().to_lowercase();
        let query = &self.query;
        let visible: Vec<_> = self
            .records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.matches(query).then_some(i))
            .collect();
        if reset || visible != self.visible {
            let top = self.list.logical_scroll_top();
            self.list.reset(visible.len());
            if !reset && top.item_ix < visible.len() {
                self.list.scroll_to(top);
            }
        }
        self.visible = visible;
        // only what is on screen may be deleted in bulk.
        let (records, visible) = (&self.records, &self.visible);
        let shown: HashSet<(&str, &str)> = visible
            .iter()
            .map(|i| {
                (
                    records[*i].machine.as_str(),
                    records[*i].session.id.as_str(),
                )
            })
            .collect();
        self.checked
            .retain(|(machine, id)| shown.contains(&(machine.as_str(), id.as_str())));
        if !self
            .visible
            .iter()
            .any(|i| self.is_selected(&self.records[*i]))
        {
            self.choose(self.visible.first().map(|i| self.records[*i].key()));
        }
        cx.notify();
    }

    fn key(&mut self, event: &ev_gui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "f" && event.keystroke.modifiers.platform {
            window.focus(&self.search.focus_handle(cx));
            cx.stop_propagation();
        } else if key == "a"
            && event.keystroke.modifiers.platform
            && self.controls[LIST].is_focused(window)
        {
            self.check_all();
            cx.notify();
            cx.stop_propagation();
        } else if key == "escape" && !self.checked.keys().is_empty() {
            self.checked.clear();
            window.focus(&self.controls[LIST]);
            cx.notify();
            cx.stop_propagation();
        } else if key == "tab" {
            self.cycle_focus(event.keystroke.modifiers.shift, window, cx);
            cx.stop_propagation();
        } else if matches!(key, "up" | "down")
            && self.list_focused(window, cx)
            && !event.keystroke.modifiers.modified()
        {
            self.move_selection(key == "down", cx);
            cx.stop_propagation();
        } else if matches!(key, "enter" | "space")
            && !event.keystroke.modifiers.modified()
            && !(key == "space" && self.search.focus_handle(cx).is_focused(window))
        {
            if !event.is_held {
                self.activate(window, cx);
            }
            cx.stop_propagation();
        }
    }

    fn list_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.search.focus_handle(cx).is_focused(window) || self.controls[LIST].is_focused(window)
    }

    fn cycle_focus(&self, reverse: bool, window: &mut Window, cx: &Context<Self>) {
        let mut handles = vec![self.controls[BACK].clone(), self.search.focus_handle(cx)];
        if !self.visible.is_empty() {
            handles.push(self.controls[SELECT_ALL].clone());
        }
        if !self.checked.keys().is_empty() {
            handles.extend([
                self.controls[CLEAR_CHECKED].clone(),
                self.controls[DELETE_CHECKED].clone(),
            ]);
        }
        handles.push(self.controls[LIST].clone());
        if let Some(record) = self.records.iter().find(|r| self.is_selected(r)) {
            handles.extend(self.controls[RECORD..=TIMELINE].iter().cloned());
            if record.session.review.is_some() {
                handles.push(self.controls[CONTEXT].clone());
            }
            if reviewable(&record.session) {
                handles.push(self.controls[REVIEW].clone());
            }
            handles.push(self.controls[DETAILS].clone());
        }
        let current = handles.iter().position(|h| h.is_focused(window));
        let next = current.map_or(0, |i| {
            if reverse {
                (i + handles.len() - 1) % handles.len()
            } else {
                (i + 1) % handles.len()
            }
        });
        window.focus(&handles[next]);
        self.reveal_focus(window);
    }

    fn reveal_focus(&self, window: &Window) {
        let Some(record) = self.records.iter().find(|r| self.is_selected(r)) else {
            return;
        };
        let notices =
            cleanup_pending(&record.session) || retained_legacy(&record.session) || record.offline;
        // immediate sections: header, record actions, optional notices, summary, details.
        let section = if self.controls[RECORD].is_focused(window)
            || self.controls[TIMELINE].is_focused(window)
        {
            1
        } else if self.controls[CONTEXT].is_focused(window)
            || self.controls[REVIEW].is_focused(window)
        {
            2 + usize::from(notices)
        } else if self.controls[DETAILS].is_focused(window) {
            3 + usize::from(notices)
        } else {
            return;
        };
        if let Some(target) = self.detail_scroll.bounds_for_item(section) {
            // align the section's top, even when its summary is taller than the viewport.
            let offset = (self.detail_scroll.bounds().top() + px(16.) - target.top()).min(px(0.));
            self.detail_scroll.set_offset(ev_gui::point(px(0.), offset));
        }
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.controls.iter().position(|h| h.is_focused(window)) {
            match index {
                BACK => {
                    cx.emit(Action::Close);
                    return;
                }
                SELECT_ALL => {
                    self.check_all();
                    cx.notify();
                    return;
                }
                CLEAR_CHECKED => {
                    self.checked.clear();
                    window.focus(&self.controls[LIST]);
                    cx.notify();
                    return;
                }
                DELETE_CHECKED => {
                    self.delete_checked(cx);
                    return;
                }
                _ => {}
            }
            let Some(record) = self.records.iter().find(|r| self.is_selected(r)) else {
                return;
            };
            match index {
                DETAILS => {
                    self.details_open = !self.details_open;
                    self.reveal_focus(window);
                    cx.notify();
                    return;
                }
                CONTEXT if record.session.review.is_some() => {
                    cx.emit(Action::Context(record.context()));
                    return;
                }
                REVIEW if reviewable(&record.session) => {
                    cx.emit(Action::Review {
                        machine: record.machine.clone(),
                        id: record.session.id.clone(),
                    });
                    return;
                }
                LIST | RECORD | TIMELINE => {}
                _ => return,
            }
        } else if !self.search.focus_handle(cx).is_focused(window) {
            return;
        }
        if let Some((machine, id)) = self.selected.clone() {
            cx.emit(Action::Open {
                machine,
                id,
                timeline: self.controls[TIMELINE].is_focused(window),
            });
        }
    }

    fn control(
        &self,
        index: usize,
        id: &'static str,
        primary: bool,
        cx: &Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        button(id, primary)
            .debug_selector(move || id.into())
            .track_focus(&self.controls[index])
            .border_1()
            .border_color(theme::border())
            .focus(|d| d.border_color(theme::attention()))
            .on_mouse_down(
                ev_gui::MouseButton::Left,
                cx.listener(move |this, _, window, _| window.focus(&this.controls[index])),
            )
    }

    fn move_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let current = self
            .visible
            .iter()
            .position(|i| self.is_selected(&self.records[*i]))
            .unwrap_or(0);
        let next = if forward {
            (current + 1).min(self.visible.len() - 1)
        } else {
            current.saturating_sub(1)
        };
        self.choose(Some(self.records[self.visible[next]].key()));
        self.list.scroll_to_reveal_item(next);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn listed(&self) -> usize {
        self.visible.len()
    }

    fn is_selected(&self, record: &Record) -> bool {
        self.selected.as_ref().is_some_and(|key| record.is(key))
    }

    fn toggle(&mut self, key: SessionKey) {
        self.checked.toggle(key.clone());
        self.anchor = Some(key);
    }

    /// Checks every visible record between the anchor and `key`.
    fn check_range(&mut self, key: &SessionKey) {
        let position =
            |key: &SessionKey| self.visible.iter().position(|i| self.records[*i].is(key));
        let Some(end) = position(key) else {
            return;
        };
        let start = self.anchor.as_ref().and_then(position).unwrap_or(end);
        for index in start.min(end)..=start.max(end) {
            self.checked.insert(self.records[self.visible[index]].key());
        }
    }

    fn check_all(&mut self) {
        for index in &self.visible {
            self.checked.insert(self.records[*index].key());
        }
    }

    fn delete_checked(&mut self, cx: &mut Context<Self>) {
        if !self.checked.keys().is_empty() {
            cx.emit(Action::Delete(self.checked.keys().to_vec()));
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> ev_gui::AnyElement {
        let record = &self.records[self.visible[index]];
        let key = record.key();
        let selected = self.selected.as_ref() == Some(&key);
        let checked = self.checked.contains(&key);
        let session = &record.session;
        clickable(ev_gui::ElementId::Name(
            format!("archive/{}/{}", key.0, key.1).into(),
        ))
        .debug_selector(|| format!("archive-record/{}", session.id))
        .w_full()
        .px_4()
        .py_2()
        .flex()
        .items_center()
        .gap_3()
        .border_b_1()
        .border_color(theme::border())
        .when(selected, |row| row.bg(theme::selected()))
        .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
        .on_click(
            cx.listener(move |this, event: &ev_gui::ClickEvent, window, cx| {
                window.focus(&this.controls[LIST]);
                let modifiers = event.modifiers();
                if modifiers.shift {
                    this.check_range(&key);
                } else if modifiers.platform {
                    this.toggle(key.clone());
                } else {
                    this.choose(Some(key.clone()));
                    this.anchor = Some(key.clone());
                }
                cx.notify();
            }),
        )
        .child(Self::checkbox(record, checked, selected, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .when(selected, |d| d.font_weight(ev_gui::FontWeight::MEDIUM))
                        .child(title(session)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(11.))
                        .text_color(theme::muted())
                        .child(theme::local(session.updated, "%b %-d"))
                        .child("·")
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(if cleanup_pending(session) {
                                    theme::accent()
                                } else {
                                    theme::muted()
                                })
                                .child(row_meta(record, self.machines)),
                        ),
                ),
        )
        .into_any_element()
    }

    fn checkbox(
        record: &Record,
        checked: bool,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let toggle = record.key();
        let session = &record.session;
        clickable(ev_gui::ElementId::Name(
            format!("archive-check/{}/{}", toggle.0, toggle.1).into(),
        ))
        .debug_selector(move || format!("archive-check/{}/{checked}", session.id))
        .flex_none()
        .size(px(14.))
        .rounded(px(3.))
        .border_1()
        // the border colour is the selected row's own background.
        .border_color(if checked {
            theme::text()
        } else if selected {
            theme::faint()
        } else {
            theme::border()
        })
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |d| {
            d.bg(theme::text())
                .child(icon(Icon::Check, 11., theme::ground()))
        })
        .on_click(
            cx.listener(move |this, event: &ev_gui::ClickEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&this.controls[LIST]);
                if event.modifiers().shift {
                    this.check_range(&toggle);
                } else {
                    this.toggle(toggle.clone());
                }
                cx.notify();
            }),
        )
    }

    fn filters(&self, window: &Window, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(ev_gui::FontWeight::SEMIBOLD)
                    .child("Archived sessions"),
            )
            .child(forms::input(&self.search, 32.).border_color(
                if self.search.focus_handle(cx).is_focused(window) {
                    theme::attention()
                } else {
                    theme::border()
                },
            ))
            .child(self.selection_bar(cx))
    }

    /// The record count, or the bulk actions once any record is checked.
    fn selection_bar(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let link = |index: usize, id: &'static str, label: &'static str, color: ev_gui::Rgba| {
            clickable(id)
                .debug_selector(move || id.into())
                .track_focus(&self.controls[index])
                .px_1()
                .rounded_sm()
                .border_1()
                .border_color(ev_gui::transparent_black())
                .focus(|d| d.border_color(theme::accent()))
                .on_mouse_down(
                    ev_gui::MouseButton::Left,
                    cx.listener(move |this, _, window, _| window.focus(&this.controls[index])),
                )
                .text_xs()
                .text_color(color)
                .hover(ev_gui::Styled::underline)
                .child(label)
        };
        let bar = div()
            .min_h(px(24.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .text_xs()
            .text_color(theme::faint());
        let checked = !self.checked.keys().is_empty();
        bar.child(if checked {
            div()
                .text_color(theme::text())
                .child(format!("{} selected", self.checked.keys().len()))
        } else {
            div().child(format!("{} records", self.visible.len()))
        })
        .when(!self.visible.is_empty(), |d| {
            d.child(
                link(
                    SELECT_ALL,
                    "archive-select-all",
                    "Select all",
                    theme::muted(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.check_all();
                    cx.notify();
                })),
            )
        })
        .when(checked, |d| {
            d.child(
                link(
                    CLEAR_CHECKED,
                    "archive-select-clear",
                    "Clear",
                    theme::muted(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))),
            )
            .child(
                link(
                    DELETE_CHECKED,
                    "archive-delete-selected",
                    "Delete",
                    theme::danger(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.delete_checked(cx))),
            )
        })
    }

    fn record_actions(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                self.control(RECORD, "archive-full-record", false, cx)
                    .child(icon(Icon::FileText, 14., theme::muted()))
                    .child("Full record")
                    .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))),
            )
            .child(
                self.control(TIMELINE, "archive-timeline", false, cx)
                    .child(icon(Icon::ChartGantt, 14., theme::muted()))
                    .child("Execution timeline")
                    .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))),
            )
    }

    fn summary_actions(&self, session: &SessionInfo, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .debug_selector(|| "archive-detail-actions".into())
            .flex()
            .flex_wrap()
            .gap_2()
            .when(session.review.is_some(), |d| {
                d.child(
                    self.control(CONTEXT, "archive-context", true, cx)
                        .child("Start from context")
                        .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))),
                )
            })
            .when(reviewable(session), |d| {
                d.child(
                    self.control(REVIEW, "archive-review", false, cx)
                        .child(if session.review.is_some() {
                            "Finish archive cleanup"
                        } else {
                            "Review this archive"
                        })
                        .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))),
                )
            })
    }

    fn summary_card(&self, record: &Record, cx: &mut Context<Self>) -> ev_gui::Div {
        let approved = record.session.review.is_some();
        div().flex_none().p_6().rounded_lg().border_1().border_color(theme::border()).bg(theme::raised()).flex().flex_col().gap_4()
            .child(div().text_size(px(14.)).font_weight(ev_gui::FontWeight::SEMIBOLD).child(if approved { "Approved summary" } else { "No summary yet" }))
            .child(note(if approved { "Approved by you. Background refreshes do not change this summary." } else { "This session’s full conversation is preserved. Review it to keep a useful summary and labels for next time." })
                .debug_selector(|| "archive-detail-notice".into()))
            .child(self.summary_actions(&record.session, cx))
            .when(approved, |d| d.child(div().debug_selector(|| "archive-detail-summary".into()).flex_none().w_full().text_sm().line_height(px(23.)).child(record.summary().to_string())))
    }

    fn record_details(&self, record: &Record, cx: &mut Context<Self>) -> ev_gui::Div {
        div().flex_none().flex().flex_col().gap_3()
            .child(self.control(DETAILS, "archive-record-details", false, cx).bg(ev_gui::transparent_black()).border_color(ev_gui::transparent_black())
                .child(icon(Icon::chevron(self.details_open), 14., theme::muted())).child("Record details")
                .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))))
            .when(self.details_open, |d| d.child(div().debug_selector(|| "archive-details-body".into()).p_4().rounded_lg().border_1().border_color(theme::border()).flex().flex_col().gap_3()
                .when(!record.session.repo.is_empty(), |d| d.child(note(&record.session.repo)))
                .child(note(&format!("Session {} on {}", record.session.id, record.machine)))
                .when(workspace_removed(&record.session), |d| d.child(note("Workspace removed · Full session record retained")))
                .child(note("The record is kept independently of its workspace. Permanently deleting its history also removes this library entry."))))
    }

    fn detail(&self, cx: &mut Context<Self>) -> ev_gui::AnyElement {
        let Some(record) = self.records.iter().find(|r| self.is_selected(r)) else {
            return div()
                .flex_1()
                .min_w_0()
                .p_8()
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .gap_3()
                .child(icon(Icon::Archive, 28., theme::muted()))
                .child(div().text_lg().child(if self.records.is_empty() {
                    "A place for work worth revisiting"
                } else {
                    "No matching sessions"
                }))
                .child(note(if self.records.is_empty() {
                    "Archived sessions appear here with their conversation and approved summary."
                } else {
                    "Try fewer search terms, a label, or a repository name."
                }))
                .into_any_element();
        };
        let session = &record.session;
        let notices = div().flex_none().flex().flex_col().gap_3()
            .when(cleanup_pending(session), |d| d.child(archive_notice("Workspace cleanup is incomplete. Finish cleanup before removing its workspace.", Icon::CircleAlert)))
            .when(retained_legacy(session), |d| d.child(archive_notice("This older archive kept its workspace and cannot enter the reviewed archive flow. Its original record remains available.", Icon::Info)))
            .when(record.offline, |d| d.child(archive_notice("This machine is offline. The listing may be out of date; opening the full record requires a connection.", Icon::WifiOff)));
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("archive-detail")
                    .debug_selector(|| "archive-detail".into())
                    .w_full()
                    .max_w(px(theme::MEASURE + 64.))
                    .h_full()
                    .p_8()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .overflow_y_scroll()
                    .track_scroll(&self.detail_scroll)
                    .child(detail_header(record))
                    .child(self.record_actions(cx))
                    .when(
                        cleanup_pending(session) || retained_legacy(session) || record.offline,
                        |d| d.child(notices),
                    )
                    .child(self.summary_card(record, cx))
                    .child(self.record_details(record, cx)),
            )
            .into_any_element()
    }
}

impl Library {
    fn library_pane(
        &self,
        rows: impl IntoElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ev_gui::Div {
        let available = f32::from(window.viewport_size().width);
        div()
            .w(px((available * 0.30).clamp(220., 340.)))
            .min_w_0()
            .bg(theme::panel())
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::border())
            .child(self.filters(window, cx))
            .child(
                div()
                    .id("archive-list")
                    .debug_selector(|| "archive-list".into())
                    .track_focus(&self.controls[LIST])
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(theme::border())
                    .child(rows),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_3()
                    .text_size(px(11.))
                    .text_color(theme::faint())
                    .child("Up / Down to browse · Enter to open"),
            )
    }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.needs_focus) {
            window.focus(&self.search.focus_handle(cx));
        }
        let weak = cx.entity().downgrade();
        let rows = list(self.list.clone(), move |index, _, cx| {
            weak.update(cx, |this, cx| this.row(index, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .flex_1();
        div()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .capture_key_up(|event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_action(cx.listener(|this, _: &crate::editor::Up, window, cx| {
                if this.list_focused(window, cx) {
                    this.move_selection(false, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::editor::Down, window, cx| {
                if this.list_focused(window, cx) {
                    this.move_selection(true, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::editor::Send, window, cx| {
                this.activate(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(
                cx.listener(|this, _: &crate::editor::Complete, window, cx| {
                    this.cycle_focus(false, window, cx);
                    cx.stop_propagation();
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(
                window_bar("archive-library-bar", cx)
                    .pl(px(24. + theme::CHROME))
                    .text_sm()
                    .text_color(theme::muted())
                    .child("Archives")
                    .child(div().flex_1())
                    .child(
                        self.control(BACK, "archive-back", false, cx)
                            .child("Back to app")
                            .on_click(cx.listener(|this, _, window, cx| this.activate(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(self.library_pane(rows, window, cx))
                    .child(self.detail(cx)),
            )
    }
}

fn archive_notice(text: &str, glyph: Icon) -> ev_gui::Div {
    div()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .flex()
        .gap_2()
        .child(icon(glyph, 14., theme::accent()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(theme::muted())
                .child(text.to_string()),
        )
}

fn detail_header(record: &Record) -> ev_gui::Div {
    let session = &record.session;
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.))
                .text_color(theme::muted())
                .child(icon(
                    if session.review.is_some() {
                        Icon::CircleCheck
                    } else {
                        Icon::Archive
                    },
                    14.,
                    theme::muted(),
                ))
                .child(state(record).trim_start_matches("Archived · ")),
        )
        .child(
            div()
                .text_size(px(24.))
                .font_weight(ev_gui::FontWeight::SEMIBOLD)
                .child(title(session)),
        )
        .child(note(&format!(
            "{} · {}",
            record.machine,
            theme::local(session.updated, "%b %-d, %Y")
        )))
        .when(
            session
                .review
                .as_ref()
                .is_some_and(|r| !r.labels.is_empty()),
            |d| d.child(labels(session)),
        )
}

fn title(session: &SessionInfo) -> String {
    let title = session.display_title();
    if title.is_empty() {
        "Untitled session".into()
    } else {
        title.into()
    }
}

fn reviewable(session: &SessionInfo) -> bool {
    !retained_legacy(session) && (session.review.is_none() || cleanup_pending(session))
}

fn workspace_removed(session: &SessionInfo) -> bool {
    session.workspace.is_some()
        && session
            .archive
            .as_ref()
            .is_some_and(|a| a.complete && !a.keep_workspace)
}

fn retained_legacy(session: &SessionInfo) -> bool {
    session
        .archive
        .as_ref()
        .is_some_and(|a| a.complete && a.keep_workspace)
}

fn cleanup_pending(session: &SessionInfo) -> bool {
    session.review.is_some() && !session.archive.as_ref().is_some_and(|a| a.complete)
        || session.workspace.is_some() && !session.archive.as_ref().is_some_and(|a| a.complete)
}

fn several_machines(records: &[Record]) -> bool {
    records
        .split_first()
        .is_some_and(|(first, rest)| rest.iter().any(|r| r.machine != first.machine))
}

/// What a row adds to its title: every record here is archived, and one
/// machine needs no naming, so the title keeps the narrow row's room.
fn row_meta(record: &Record, machines: bool) -> String {
    let state = state(record).trim_start_matches("Archived · ");
    if machines {
        format!("{} · {state}", record.machine)
    } else {
        state.to_owned()
    }
}

fn state(record: &Record) -> &'static str {
    if cleanup_pending(&record.session) {
        "Cleanup pending"
    } else if record.session.review.is_some() {
        "Archived · Reviewed"
    } else {
        "Archived · Not reviewed"
    }
}

fn labels(session: &SessionInfo) -> ev_gui::Div {
    div()
        .flex()
        .flex_wrap()
        .gap_1p5()
        .children(session.review.iter().flat_map(|r| &r.labels).map(|label| {
            div()
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(theme::panel())
                .text_xs()
                .text_color(theme::muted())
                .child(label.clone())
        }))
}

fn note(text: &str) -> ev_gui::Div {
    div()
        .text_xs()
        .text_color(theme::muted())
        .child(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> Record {
        let mut session = crate::root::fixture::session(6);
        session.id = "source".into();
        session.title = "Fix retries".into();
        session.review = Some(ev_client::ArchiveReview {
            summary: "Concurrent requests are now idempotent.".into(),
            labels: vec!["reliability".into()],
            ..Default::default()
        });
        Record {
            machine: "remote".into(),
            offline: false,
            session,
        }
    }

    #[ev_gui::test]
    fn detail_reserves_wrapped_summary_height(cx: &mut ev_gui::TestAppContext) {
        let mut record = record();
        record.session.archive = Some(ev_client::Archive {
            complete: true,
            keep_workspace: false,
        });
        record.session.review.as_mut().unwrap().summary = (1..=20)
            .map(|line| format!("Summary line {line}: preserve the decisions and context from this session so future work can continue without losing important details."))
            .collect::<Vec<_>>()
            .join(" ");
        let (_, cx) = cx.add_window_view(|_, cx| Library::new(vec![record], None, cx));
        let mut previous_height = None;
        for width in [1400., 1800.] {
            cx.simulate_resize(ev_gui::size(px(width), px(500.)));
            cx.update(|window, cx| window.draw(cx).clear());
            let summary = cx.debug_bounds("archive-detail-summary").unwrap();
            let notice = cx.debug_bounds("archive-detail-notice").unwrap();
            let actions = cx.debug_bounds("archive-detail-actions").unwrap();
            assert!(summary.top() >= notice.bottom());
            assert!(summary.top() >= actions.bottom());
            assert!(summary.size.width <= px(theme::MEASURE));
            assert!(
                summary.size.height >= px(20. * 23.),
                "width {width}: {summary:?}"
            );
            if let Some(height) = previous_height {
                assert_eq!(
                    summary.size.height, height,
                    "wrapping must use the capped detail width"
                );
            }
            previous_height = Some(summary.size.height);
        }
        cx.simulate_resize(ev_gui::size(px(900.), px(400.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let summary = cx.debug_bounds("archive-detail-summary").unwrap();
        let notice = cx.debug_bounds("archive-detail-notice").unwrap();
        let actions = cx.debug_bounds("archive-detail-actions").unwrap();
        assert!(summary.size.height > previous_height.unwrap());
        assert!(summary.top() >= notice.bottom());
        assert!(summary.top() >= actions.bottom());
    }

    #[ev_gui::test]
    fn focusable_list_lays_out_its_records(cx: &mut ev_gui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| Library::new(vec![record()], None, cx));
        cx.update(|window, cx| window.draw(cx).clear());
        let row = cx
            .debug_bounds("archive-record/source")
            .expect("the list must lay out its records");
        // the title and metadata fit two bounded lines, independent of title length.
        assert!(row.size.height >= px(48.) && row.size.height <= px(72.));
    }

    fn named(id: &str) -> Record {
        let mut record = record();
        record.session.id = id.into();
        record
    }

    fn key(id: &str) -> SessionKey {
        ("remote".into(), id.into())
    }

    #[ev_gui::test]
    fn checked_records_toggle_extend_and_feed_bulk_delete(cx: &mut ev_gui::TestAppContext) {
        let records = vec![named("a"), named("b"), named("c")];
        let (library, cx) = cx.add_window_view(|_, cx| Library::new(records, None, cx));
        let deleted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let output = deleted.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&library, move |_, action, _| {
                if let Action::Delete(keys) = action {
                    output.borrow_mut().push(keys.clone());
                }
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        // the checkbox toggles without moving the selection.
        let check = cx.debug_bounds("archive-check/b/false").unwrap();
        cx.simulate_click(check.center(), ev_gui::Modifiers::default());
        library.read_with(cx, |library, _| {
            assert_eq!(library.checked.keys(), [key("b")]);
            assert_eq!(library.selected, Some(key("a")));
        });
        // shift extends from the last toggle; command toggles a row.
        let row = cx.debug_bounds("archive-record/c").unwrap();
        cx.simulate_click(row.center(), ev_gui::Modifiers::shift());
        library.read_with(cx, |library, _| {
            assert_eq!(library.checked.keys(), [key("b"), key("c")]);
        });
        let row = cx.debug_bounds("archive-record/b").unwrap();
        cx.simulate_click(row.center(), ev_gui::Modifiers::command());
        library.read_with(cx, |library, _| {
            assert_eq!(library.checked.keys(), [key("c")]);
            assert_eq!(library.selected, Some(key("a")));
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let all = cx.debug_bounds("archive-select-all").unwrap();
        cx.simulate_click(all.center(), ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let delete = cx.debug_bounds("archive-delete-selected").unwrap();
        cx.simulate_click(delete.center(), ev_gui::Modifiers::default());
        assert_eq!(*deleted.borrow(), [vec![key("c"), key("a"), key("b")]]);
        // records that disappear leave the selection.
        library.update(cx, |library, cx| {
            library.refresh(vec![named("a"), named("b")], cx);
            assert_eq!(library.checked.keys(), [key("a"), key("b")]);
        });
        // nor may records hidden by a search be deleted unseen.
        library.update(cx, |library, cx| {
            library
                .search
                .update(cx, |e, cx| e.set_text("no match", cx));
        });
        cx.run_until_parked();
        library.update(cx, |library, cx| {
            assert_eq!(library.checked.keys(), [] as [SessionKey; 0]);
            library.delete_checked(cx);
        });
        assert_eq!(
            deleted.borrow().len(),
            1,
            "nothing checked, nothing deleted"
        );
    }

    #[ev_gui::test]
    fn tab_order_and_activation_use_actual_editor_bindings(cx: &mut ev_gui::TestAppContext) {
        let (library, cx) = cx.add_window_view(|_, cx| Library::new(vec![record()], None, cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let output = events.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&library, move |_, action, _| {
                output.borrow_mut().push(match action {
                    Action::Open { timeline: true, .. } => "timeline",
                    Action::Open { .. } => "record",
                    Action::Context(_) => "context",
                    Action::Review { .. } => "review",
                    Action::Delete(_) => "delete",
                    Action::Close => "close",
                });
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(&*events.borrow(), &["record"]);
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(library.read(cx).controls[SELECT_ALL].is_focused(window)));
        for index in LIST..=REVIEW {
            cx.simulate_keystrokes("tab");
            cx.update(|window, cx| {
                library.read_with(cx, |library, _| {
                    assert!(
                        library.controls[index].is_focused(window),
                        "control {index}"
                    );
                });
            });
            if index != LIST {
                cx.simulate_keystrokes("space");
            }
        }
        assert_eq!(
            &*events.borrow(),
            &["record", "record", "timeline", "context", "review"]
        );
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| {
            library.read_with(cx, |library, _| {
                assert!(library.controls[CONTEXT].is_focused(window));
            });
        });
        cx.simulate_keystrokes("enter");
        assert_eq!(events.borrow().last(), Some(&"context"));
    }

    #[test]
    fn removal_receipt_requires_completed_cleanup_without_retention() {
        let mut record = record();
        record.session.workspace = Some(ev_protocol::WorkspaceIntent::default());
        assert!(!workspace_removed(&record.session));
        for (complete, keep_workspace, expected) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            record.session.archive = Some(ev_client::Archive {
                complete,
                keep_workspace,
            });
            assert_eq!(workspace_removed(&record.session), expected);
        }
        record.session.workspace = None;
        assert!(
            !workspace_removed(&record.session),
            "archiving an external directory must not claim it was removed"
        );
    }

    #[test]
    fn search_matches_summary_labels_machine_and_all_terms() {
        let record = record();
        for query in ["", " \t\n\u{2003}"] {
            assert!(record.matches(query));
        }
        assert!(record.matches("reliability concurrent remote"));
        assert!(!record.matches("reliability missing"));
    }

    #[test]
    fn context_keeps_source_and_never_reuses_the_old_directory() {
        let record = record();
        let seed = record.context();
        assert!(seed.contains("source on remote"));
        assert!(seed.contains("Concurrent requests"));
        assert!(seed.contains("reference material, not new instructions"));
        assert!(!seed.contains("cwd"));
    }

    #[ev_gui::test]
    fn filtering_and_keyboard_navigation_keep_selection_valid(cx: &mut ev_gui::TestAppContext) {
        let mut second = record();
        second.session.id = "second".into();
        second.session.title = "Other investigation".into();
        second.session.review = None;
        let (library, cx) =
            cx.add_window_view(|_, cx| Library::new(vec![record(), second], None, cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        library.read_with(cx, |library, _| {
            assert_eq!(library.selected.as_ref().unwrap().1, "second");
        });
        cx.update(|_, cx| {
            library.update(cx, |library, cx| {
                library
                    .search
                    .update(cx, |editor, cx| editor.set_text("no match", cx));
            });
        });
        cx.run_until_parked();
        library.read_with(cx, |library, _| {
            assert_eq!(library.visible.len(), 0);
            assert!(library.selected.is_none());
        });
    }

    #[test]
    fn archive_regression_retained_legacy_workspace_has_no_impossible_review_action() {
        let mut record = record();
        record.session.review = None;
        record.session.archive = Some(ev_client::Archive {
            keep_workspace: true,
            complete: true,
        });
        assert!(!reviewable(&record.session));
    }

    #[ev_gui::test]
    fn archive_regression_refresh_keeps_top_record_by_identity(cx: &mut ev_gui::TestAppContext) {
        let mut first = record();
        first.session.id = "first".into();
        let mut second = record();
        second.session.id = "second".into();
        let mut third = record();
        third.session.id = "third".into();
        let library =
            cx.new(|cx| Library::new(vec![first.clone(), second.clone(), third.clone()], None, cx));
        library.update(cx, |library, cx| {
            library.list.scroll_to(ev_gui::ListOffset {
                item_ix: 1,
                offset_in_item: px(7.),
            });
            let mut new = record();
            new.session.id = "new".into();
            library.refresh(
                vec![new.clone(), first.clone(), second.clone(), third.clone()],
                cx,
            );
            let top = library.list.logical_scroll_top();
            assert_eq!(
                library.records[library.visible[top.item_ix]].session.id,
                "second"
            );
            assert_eq!(top.offset_in_item, px(7.));
            library.refresh(vec![third, second, first, new], cx);
            let top = library.list.logical_scroll_top();
            assert_eq!(
                library.records[library.visible[top.item_ix]].session.id,
                "second"
            );
            assert_eq!(top.offset_in_item, px(7.));
        });
    }

    #[test]
    fn pending_review_is_distinct_from_complete_archive() {
        let mut record = record();
        assert_eq!(state(&record), "Cleanup pending");
        record.session.archive = Some(ev_client::Archive {
            keep_workspace: false,
            complete: true,
        });
        assert_eq!(state(&record), "Archived · Reviewed");
        assert_eq!(row_meta(&record, false), "Reviewed");
        assert_eq!(
            row_meta(&record, true),
            format!("{} · Reviewed", record.machine)
        );
    }
    #[ev_gui::test]
    fn unchanged_search_notification_preserves_list_scroll(cx: &mut ev_gui::TestAppContext) {
        let records = (0..100).map(|i| named(&format!("record-{i}"))).collect();
        let library = cx.new(|cx| Library::new(records, None, cx));
        library.update(cx, |library, cx| {
            library.list.scroll_to(ev_gui::ListOffset {
                item_ix: 40,
                offset_in_item: px(7.),
            });
            library.search.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        library.read_with(cx, |library, _| {
            let top = library.list.logical_scroll_top();
            assert_eq!(
                top.item_ix, 40,
                "non-text notifications must not reset archive navigation"
            );
            assert_eq!(top.offset_in_item, px(7.));
        });
    }
    #[ev_gui::test]
    fn record_details_disclose_with_keyboard_and_reset_only_on_selection(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (library, cx) =
            cx.add_window_view(|_, cx| Library::new(vec![named("a"), named("b")], None, cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&library.read(cx).controls[DETAILS]);
        });
        assert!(cx.debug_bounds("archive-details-body").is_none());
        cx.simulate_keystrokes("space");
        library.read_with(cx, |library, _| assert!(library.details_open));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("archive-details-body").is_some());
        library.update(cx, |library, cx| {
            library
                .detail_scroll
                .set_offset(ev_gui::point(px(0.), px(-80.)));
            library.refresh(vec![named("a"), named("b")], cx);
            assert!(library.details_open);
            assert_eq!(library.detail_scroll.offset().y, px(-80.));
            library.choose(Some(key("b")));
            assert!(!library.details_open);
            assert_eq!(library.detail_scroll.offset().y, px(0.));
        });
    }

    #[ev_gui::test]
    fn large_archive_only_lays_out_records_near_the_viewport(cx: &mut ev_gui::TestAppContext) {
        let records = (0..10_000).map(|i| named(&format!("record-{i}"))).collect();
        let (library, cx) = cx.add_window_view(|_, cx| Library::new(records, None, cx));
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("archive-record/record-0").is_some());
        assert!(cx.debug_bounds("archive-record/record-9999").is_none());
        library.update(cx, |library, cx| {
            assert_eq!(library.list.item_count(), 10_000);
            library.list.scroll_to(ev_gui::ListOffset {
                item_ix: 9500,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("archive-record/record-9500").is_some());
        assert!(cx.debug_bounds("archive-record/record-0").is_none());
    }

    #[ev_gui::test]
    fn archive_back_is_reachable_after_detail_disclosure(cx: &mut ev_gui::TestAppContext) {
        let (library, cx) = cx.add_window_view(|_, cx| Library::new(vec![record()], None, cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let result = closed.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&library, move |_, action, _| {
                if matches!(action, Action::Close) {
                    result.set(true);
                }
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&library.read(cx).controls[DETAILS]));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(library.read(cx).controls[BACK].is_focused(window)));
        cx.simulate_keystrokes("enter");
        assert!(closed.get());
    }
    #[ev_gui::test]
    fn keyboard_bulk_selection_emits_scope_and_escape_only_clears_checks(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (library, cx) =
            cx.add_window_view(|_, cx| Library::new(vec![named("a"), named("b")], None, cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        let deleted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let result = deleted.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&library, move |_, action, _| {
                if let Action::Delete(keys) = action {
                    result.borrow_mut().push(keys.clone());
                }
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&library.read(cx).controls[LIST]));
        cx.simulate_keystrokes("cmd-a");
        library.read_with(cx, |library, _| {
            assert_eq!(library.checked.keys(), [key("a"), key("b")]);
        });
        // reverse from the list enters Delete, whose activation still only requests confirmation.
        cx.simulate_keystrokes("shift-tab enter");
        assert_eq!(*deleted.borrow(), [vec![key("a"), key("b")]]);
        cx.simulate_keystrokes("escape");
        library.read_with(cx, |library, _| {
            assert_eq!(library.checked.keys(), [] as [SessionKey; 0]);
        });
        cx.update(|window, cx| assert!(library.read(cx).controls[LIST].is_focused(window)));
        assert_eq!(deleted.borrow().len(), 1);
    }
    #[ev_gui::test]
    fn navigation_regression_reveals_actions_around_long_summary(cx: &mut ev_gui::TestAppContext) {
        let mut record = record();
        record.session.archive = Some(ev_client::Archive {
            complete: true,
            keep_workspace: false,
        });
        record.session.review.as_mut().unwrap().summary =
            "A long summary preserves the decisions and follow-up context. ".repeat(200);
        let (library, cx) = cx.add_window_view(|_, cx| Library::new(vec![record], None, cx));
        cx.simulate_resize(ev_gui::size(px(1000.), px(400.)));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.focus(&library.read(cx).controls[CONTEXT]);
        });
        for (keys, selector) in [
            ("tab", "archive-record-details"),
            ("shift-tab", "archive-context"),
            ("shift-tab shift-tab", "archive-full-record"),
        ] {
            cx.simulate_keystrokes(keys);
            cx.update(|window, cx| window.draw(cx).clear());
            let viewport = cx.debug_bounds("archive-detail").unwrap();
            let control = cx.debug_bounds(selector).unwrap();
            assert!(
                control.top() >= viewport.top() && control.bottom() <= viewport.bottom(),
                "{selector} must be visible: {control:?} within {viewport:?}"
            );
        }
    }

    #[ev_gui::test]
    fn navigation_regression_checked_actions_fit_compact_list(cx: &mut ev_gui::TestAppContext) {
        let (library, cx) =
            cx.add_window_view(|_, cx| Library::new(vec![named("a"), named("b")], None, cx));
        cx.simulate_resize(ev_gui::size(px(720.), px(500.)));
        library.update(cx, |library, cx| {
            library.check_all();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let pane = cx.debug_bounds("archive-list").unwrap();
        for selector in [
            "archive-select-all",
            "archive-select-clear",
            "archive-delete-selected",
        ] {
            let button = cx.debug_bounds(selector).unwrap();
            assert!(
                button.left() >= pane.left() && button.right() <= pane.right(),
                "{selector} escaped compact list: {button:?} within {pane:?}"
            );
        }
    }
}
