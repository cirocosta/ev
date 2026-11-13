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
use crate::{forms, theme};

const LIST: usize = 0;
const RECORD: usize = 1;
const TIMELINE: usize = 2;
const CONTEXT: usize = 3;
const REVIEW: usize = 4;
const CONTROL_COUNT: usize = 5;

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
        self.selected = Some(key);
        self.filter(true, cx);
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
            self.selected = self.visible.first().map(|i| self.records[*i].key());
        }
        cx.notify();
    }

    fn key(&mut self, event: &ev_gui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "f" && event.keystroke.modifiers.platform {
            window.focus(&self.search.focus_handle(cx));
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
        let mut handles = vec![self.search.focus_handle(cx)];
        handles.push(self.controls[LIST].clone());
        if let Some(record) = self.records.iter().find(|r| self.is_selected(r)) {
            handles.extend(self.controls[RECORD..=TIMELINE].iter().cloned());
            if record.session.review.is_some() {
                handles.push(self.controls[CONTEXT].clone());
            }
            if reviewable(&record.session) {
                handles.push(self.controls[REVIEW].clone());
            }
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
    }

    fn activate(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(index) = self.controls.iter().position(|h| h.is_focused(window)) {
            let Some(record) = self.records.iter().find(|r| self.is_selected(r)) else {
                return;
            };
            match index {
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
        self.selected = Some(self.records[self.visible[next]].key());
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
        let toggle = key.clone();
        let session = &record.session;
        clickable(ev_gui::ElementId::Name(
            format!("archive/{}/{}", key.0, key.1).into(),
        ))
        .debug_selector(|| format!("archive-record/{}", session.id))
        .w_full()
        .px_4()
        .py_1()
        .flex()
        .items_center()
        .gap_2()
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
                    this.selected = Some(key.clone());
                    this.anchor = Some(key.clone());
                }
                cx.notify();
            }),
        )
        .child(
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
            .when(checked, |d| d.bg(theme::text()))
            .on_click(cx.listener(move |this, event: &ev_gui::ClickEvent, _, cx| {
                cx.stop_propagation();
                if event.modifiers().shift {
                    this.check_range(&toggle);
                } else {
                    this.toggle(toggle.clone());
                }
                cx.notify();
            })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(title(session)),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(row_meta(record, self.machines)),
        )
        .into_any_element()
    }

    fn filters(&self, window: &Window, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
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
        let link = |id: &'static str, label: &'static str, color: ev_gui::Rgba| {
            clickable(id)
                .debug_selector(move || id.into())
                .text_xs()
                .text_color(color)
                .hover(ev_gui::Styled::underline)
                .child(label)
        };
        let bar = div()
            .h(px(18.))
            .flex()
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
                link("archive-select-all", "Select all", theme::muted()).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.check_all();
                        cx.notify();
                    },
                )),
            )
        })
        .when(checked, |d| {
            d.child(
                link("archive-select-clear", "Clear", theme::muted()).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.checked.clear();
                        cx.notify();
                    },
                )),
            )
            .child(
                link("archive-delete-selected", "Delete", theme::danger())
                    .on_click(cx.listener(|this, _, _, cx| this.delete_checked(cx))),
            )
        })
    }

    fn detail(&self, cx: &mut Context<Self>) -> ev_gui::AnyElement {
        let record = self.records.iter().find(|r| self.is_selected(r));
        let Some(record) = record else {
            return div().flex_1().p_8().flex().flex_col().gap_3()
                .child(div().text_lg().child(if self.records.is_empty() { "A place for work worth revisiting" } else { "No matching sessions" }))
                .child(note(if self.records.is_empty() { "Archive a session to retain its record. Review its summary and labels to make it useful later." } else { "Try fewer search terms or a different label." })).into_any_element();
        };
        let session = &record.session;
        let open = record.key();
        let timeline = open.clone();
        let review = open.clone();
        let seed = record.context();
        let approved = session.review.is_some();
        let header = detail_header(record);
        let tabs = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(div().text_sm().text_color(theme::muted()).child("Summary"))
            .child(
                self.control(RECORD, "archive-full-record", false, cx)
                    .child("Full record")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(Action::Open {
                            machine: open.0.clone(),
                            id: open.1.clone(),
                            timeline: false,
                        });
                    })),
            )
            .child(
                self.control(TIMELINE, "archive-timeline", false, cx)
                    .child("Execution timeline")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(Action::Open {
                            machine: timeline.0.clone(),
                            id: timeline.1.clone(),
                            timeline: true,
                        });
                    })),
            );
        let actions = div()
            .debug_selector(|| "archive-detail-actions".into())
            .flex()
            .flex_wrap()
            .gap_2()
            .when(approved, |d| {
                d.child(
                    self.control(CONTEXT, "archive-context", true, cx)
                        .child("Start from context")
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(Action::Context(seed.clone()))),
                        ),
                )
            })
            .when(reviewable(session), |d| {
                d.child(
                    self.control(REVIEW, "archive-review", false, cx)
                        .child(if approved {
                            "Finish archive cleanup"
                        } else {
                            "Review this archive"
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(Action::Review {
                                machine: review.0.clone(),
                                id: review.1.clone(),
                            });
                        })),
                )
            });
        div().id("archive-detail").flex_1().min_w_0().flex().flex_col().overflow_y_scroll().px_8().py_6()
            .child(div().flex_none().w_full().max_w(px(theme::MEASURE)).flex().flex_col().gap_6()
                .child(header)
                .when(workspace_removed(session), |d| d.child(note("Workspace removed · Full session record retained")))
                .child(tabs)
                .child(div().debug_selector(|| "archive-detail-summary".into()).flex_none().w_full().text_sm().line_height(px(23.)).child(record.summary().to_string()))
                .child(note(if approved { "Approved by you. Background summary refreshes do not change this record." } else { "This older session has not been reviewed. Its full record is still available." }).debug_selector(|| "archive-detail-notice".into()))
                .when(cleanup_pending(session), |d| d.child(div().text_sm().text_color(theme::danger()).child("Workspace cleanup is incomplete. Finish cleanup before removing its workspace.")))
                .when(retained_legacy(session), |d| d.child(note("This legacy archive kept its workspace and cannot enter the reviewed archive flow. Its original record remains available.")))
                .when(record.offline, |d| d.child(note("This machine is offline. The listing may be out of date; opening the full record requires a connection.")))
                .child(actions)
                .child(note("The session record is retained independently of its workspace. Permanently deleting its history also removes this library entry."))).into_any_element()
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
                    .text_sm()
                    .text_color(theme::muted())
                    .child("Archive"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .w(px(310.))
                            .min_w(px(250.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(theme::border())
                            .child(self.filters(window, cx))
                            .child(
                                div()
                                    .id("archive-list")
                                    .track_focus(&self.controls[LIST])
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h_0()
                                    .border_1()
                                    .border_color(theme::border())
                                    .focus(|d| d.border_color(theme::attention()))
                                    .child(rows),
                            ),
                    )
                    .child(self.detail(cx)),
            )
    }
}

fn detail_header(record: &Record) -> ev_gui::Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .text_xs()
                .text_color(theme::faint())
                .child(state(record)),
        )
        .child(
            div()
                .text_size(px(23.))
                .font_weight(ev_gui::FontWeight::MEDIUM)
                .child(title(&record.session)),
        )
        .child(note(&format!(
            "{} · {}",
            record.machine,
            theme::local(record.session.updated, "%b %-d, %Y")
        )))
        .child(labels(&record.session))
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
            assert!(notice.top() >= summary.bottom());
            assert!(actions.top() >= notice.bottom());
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
        assert!(notice.top() >= summary.bottom());
        assert!(actions.top() >= notice.bottom());
    }

    #[ev_gui::test]
    fn focusable_list_lays_out_its_records(cx: &mut ev_gui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| Library::new(vec![record()], None, cx));
        cx.update(|window, cx| window.draw(cx).clear());
        let row = cx
            .debug_bounds("archive-record/source")
            .expect("the list must lay out its records");
        // one compact line, about a third of the former three-line row.
        assert!(row.size.height > px(20.) && row.size.height <= px(32.));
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
                });
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(&*events.borrow(), &["record"]);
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
}
