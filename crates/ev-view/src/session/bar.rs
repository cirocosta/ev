//! Session navigation and compact controls, with details in the inspector.

use ev_client::LABEL_BLOCKED;
use ev_gui::{
    Context, Div, Entity, InteractiveElement, ParentElement, Stateful, Styled, div, prelude::*,
};

use super::{Connection, SessionView, labelling};
use crate::attention::{Status, Tone};
use crate::cards;
use crate::crumbs::{self, Trail};
use crate::icons::Icon;
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FoldingMenu {
    pub(super) target: Option<usize>,
    turn: Option<usize>,
    visible: FoldState,
    groups: FoldState,
    turns: FoldState,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct FoldState {
    total: usize,
    open: usize,
}

impl FoldState {
    fn add(&mut self, open: bool) {
        self.total += 1;
        self.open += usize::from(open);
    }

    fn collapse(&self) -> bool {
        self.open > 0
    }

    fn mixed(&self) -> bool {
        self.open > 0 && self.open < self.total
    }

    fn content(&self, scope: &'static str, label: String) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_1()
            .child(
                div()
                    .debug_selector(move || format!("{scope}-fold-icon"))
                    .flex_none()
                    .child(crate::icons::icon(
                        if self.collapse() {
                            Icon::FoldVertical
                        } else {
                            Icon::UnfoldVertical
                        },
                        14.,
                        theme::faint(),
                    )),
            )
            .child(
                div()
                    .debug_selector(move || format!("{scope}-fold-label"))
                    .flex_1()
                    .child(label),
            )
            .children(self.mixed().then(|| {
                div()
                    .debug_selector(move || format!("{scope}-fold-mixed"))
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child("Mixed")
            }))
    }
}

impl SessionView {
    /// Navigation and controls in a window `width` wide.
    pub(super) fn bar(&self, title: String, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let inspector_open = crate::layout::Panes::of(cx).inspector_open;
        let room = if self.presentation.external {
            width
        } else {
            width
                - crate::layout::Panes::sidebar_width(cx)
                - crate::layout::Panes::inspector_width(cx)
                - crate::layout::Panes::chrome_inset(cx)
        };
        let crumbs = self.crumbs(title, room, &cx.entity(), inspector_open);
        let fold_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
        let measure_fold = fold_bounds.clone();
        cards::window_bar("session-bar", cx)
            .child(crumbs.debug_selector(|| "bar-crumbs".into()))
            .children(self.transcript.state.session.fork.is_some().then(|| {
                div().ml_1().flex_none().child(
                    bar_button("fork-source", false, Icon::GitFork, FORKED)
                        .on_click(cx.listener(|view, _, _, cx| view.open_fork_source(cx))),
                )
            }))
            .children(
                (self.transcript.state.can_stop() && self.stop_in_header())
                    .then(|| self.stop_button(cx)),
            )
            .children(self.has_file().then(|| {
                div().ml_1().flex_none().child(
                    bar_button(
                        "file-resume",
                        self.files.visible,
                        Icon::FileText,
                        "Return to open file",
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.resume_file(cx))),
                )
            }))
            .child(
                div()
                    .ml_4()
                    .flex_none()
                    .child(
                        bar_button(
                            "fold-all",
                            self.folding_menu.is_some(),
                            Icon::FoldVertical,
                            "Transcript folding",
                        )
                        .relative()
                        .child(
                            ev_gui::canvas(
                                move |bounds, _, _| measure_fold.set(Some(bounds)),
                                |_, (), _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.folding_menu = if view.folding_menu.is_some() {
                                None
                            } else {
                                Some(view.folding_menu_state(view.visible_turn()))
                            };
                            cx.notify();
                        })),
                    )
                    .children(
                        self.folding_menu
                            .map(|menu| Self::folding_menu(menu, fold_bounds, cx)),
                    ),
            )
            .child(
                div().ml_1().flex_none().child(
                    self.changes_button().on_click(
                        cx.listener(|view, _, window, cx| view.toggle_changes(window, cx)),
                    ),
                ),
            )
            .child(
                div().ml_1().flex_none().child(
                    bar_button(
                        "timeline-toggle",
                        self.strip.open,
                        Icon::ChartGantt,
                        "Timeline",
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_timeline(cx))),
                ),
            )
            .children(
                (!inspector_open).then(|| div().ml_1().flex_none().child(inspector_toggle(false))),
            )
    }

    /// keep actions steady under the pointer until this menu is dismissed.
    fn folding_menu_state(&self, target: Option<usize>) -> FoldingMenu {
        let entries = self.turn_entries();
        let turn = target.and_then(|entry| entries.iter().position(|e| *e == entry));
        let mut visible = FoldState::default();
        let mut groups = FoldState::default();
        for key in self.activity_keys(None) {
            let open = !self.folds.activities.contains(&key);
            groups.add(open);
            if Some(key.row_entry()) == target {
                visible.add(open);
            }
        }
        let mut turns = FoldState::default();
        for entry in entries {
            turns.add(self.folds.open.contains(&entry));
        }
        FoldingMenu {
            target,
            turn,
            visible,
            groups,
            turns,
        }
    }

    fn folding_menu(
        state: FoldingMenu,
        trigger: std::rc::Rc<std::cell::Cell<Option<ev_gui::Bounds<ev_gui::Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> ev_gui::AnyElement {
        let FoldingMenu {
            target,
            turn,
            visible,
            groups,
            turns,
        } = state;
        let mut menu = div()
            .id("folding-menu")
            .debug_selector(|| "folding-menu".into())
            .occlude()
            .w(ev_gui::px(320.))
            .py_1()
            .rounded_md()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .text_sm()
            .text_color(theme::text())
            .on_mouse_down_out(
                cx.listener(move |view, event: &ev_gui::MouseDownEvent, _, cx| {
                    // the trigger owns its toggle; do not close then reopen on the same click.
                    if !trigger
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        view.folding_menu = None;
                        cx.notify();
                    }
                }),
            );
        for (scope, state, label) in [
            (
                "turn",
                visible,
                turn.map_or_else(
                    || "groups in visible turn".into(),
                    |n| format!("groups in Turn {}", n + 1),
                ),
            ),
            ("groups", groups, "groups in all turns".into()),
            ("turns", turns, "all turns".into()),
        ] {
            let collapse = state.collapse();
            let action = if collapse { "Collapse" } else { "Expand" };
            let id = match (scope, collapse) {
                ("turn", true) => "groups-collapse-turn",
                ("turn", false) => "groups-expand-turn",
                ("groups", true) => "groups-collapse-all",
                ("groups", false) => "groups-expand-all",
                (_, true) => "turns-collapse-all",
                (_, false) => "turns-expand-all",
            };
            if scope == "turns" {
                menu = menu.child(div().my_1().h(ev_gui::px(1.)).bg(theme::border()));
            }
            let enabled = state.total > 0;
            menu = menu.child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .when(!enabled, |row| row.opacity(0.4))
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(theme::hover()))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                // the menu draws in the bar; folding redraws the rows.
                                view.folding_menu = None;
                                let bar = view.panes.bar_id();
                                let app: &mut ev_gui::App = cx;
                                app.notify(bar);
                                if scope == "turns" {
                                    view.fold_all(collapse, cx);
                                } else {
                                    view.fold_groups(
                                        if scope == "turn" { target } else { None },
                                        collapse,
                                        cx,
                                    );
                                }
                            }))
                    })
                    .child(state.content(scope, format!("{action} {label}"))),
            );
        }
        ev_gui::deferred(
            ev_gui::anchored()
                .snap_to_window_with_margin(ev_gui::px(8.))
                .child(menu),
        )
        .with_priority(2)
        .into_any_element()
    }

    /// The crumbs from the project to `title`, with the middle ones
    /// folded when the path is long or the bar has no room for it.
    fn crumbs(
        &self,
        title: String,
        width: f32,
        view: &Entity<Self>,
        inspector_open: bool,
    ) -> Stateful<Div> {
        let trail = &self.trail;
        let mut labels: Vec<&str> = trail
            .project
            .iter()
            .map(|(_, name)| name.as_str())
            .collect();
        labels.extend(trail.parents.iter().map(|p| p.label.as_str()));
        labels.push(&title);
        let open = self.crumbs_open.as_ref() == Some(&self.parent_ids());
        let narrow = !crumbs::fits(
            &labels,
            width - CHROME - self.controls_width(inspector_open) - labelling::REFRESH,
        );
        let folded = crumbs::hidden(trail.parents.len(), open, narrow);
        crumbs::render(trail, self.title_crumb(title, view), &folded, view)
            .id("crumbs")
            .on_hover(Self::hover_refresh(labelling::TITLE, view))
            .when(self.refresh_shown(labelling::TITLE), |crumbs| {
                crumbs.child(Self::refresh_label_button(
                    labelling::TITLE,
                    self.refreshing_label,
                    self.set_by_person(super::Field::Title),
                    self.replacing_title,
                    view,
                ))
            })
    }

    /// Shows where the session sits, as the window's listing says.
    pub fn set_trail(&mut self, trail: Trail, cx: &mut Context<Self>) {
        if self.trail != trail {
            self.trail = trail;
            cx.notify();
        }
    }

    /// Shows the crumbs that the bar folded into "...".
    pub fn expand_crumbs(&mut self, cx: &mut Context<Self>) {
        self.crumbs_open = Some(self.parent_ids());
        cx.notify();
    }

    fn parent_ids(&self) -> Vec<String> {
        self.trail.parents.iter().map(|p| p.id.clone()).collect()
    }

    /// The session's state for the inspector: from its log and the live
    /// status, which are fresher than a listing.
    pub fn state_line(&self) -> crate::attention::Status {
        let (tone, word, detail) = match &self.connection {
            Connection::Connecting => (Tone::Idle, "Connecting", String::new()),
            Connection::Lost(why) => (Tone::Blocked, "Reconnecting", why.clone()),
            Connection::Ended(Some(why)) => (Tone::Failed, "Stopped", why.clone()),
            Connection::Ended(None) => (Tone::Closed, "Closed", String::new()),
            Connection::Live => return self.live_state_line(),
        };
        Status { tone, word, detail }
    }

    /// The session state once the stream is live.
    fn live_state_line(&self) -> Status {
        let state = &self.transcript.state;
        let last = self.transcript.turns().next_back();
        let status = if state.closed {
            "closed"
        } else if state.approval.is_some() {
            "approval"
        } else if state.question.is_some() {
            "question"
        } else if state.can_stop() {
            "running"
        } else {
            "idle"
        };
        // the approval's call in one line, as a listing's hint says it.
        let waiting = match (&state.approval, &state.question) {
            (Some(a), _) => last
                .and_then(|turn| cards::approval_hint(turn, a, &state.session.cwd))
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| a.tool.clone()),
            (None, Some(q)) => q
                .questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_default(),
            (None, None) => String::new(),
        };
        let activity = crate::tools::activity(&self.activity);
        let facts = crate::attention::Facts {
            status,
            activity: if state.turn.is_none() && state.can_stop() {
                "background work"
            } else {
                &activity
            },
            started: last.filter(|t| t.end.is_none()).map(|t| t.start),
            ended: last
                .and_then(|t| t.end.as_ref())
                .map(|(time, end)| (*time, end.status.as_str(), end.error.as_str())),
            waiting: &waiting,
            blocked: self
                .label
                .as_ref()
                .filter(|l| l.state == LABEL_BLOCKED)
                .map(|l| l.next.as_str()),
        };
        crate::attention::status(&facts, chrono::Utc::now().fixed_offset())
    }

    /// Stop stays in the header only when another surface hides the composer.
    fn controls_width(&self, inspector_open: bool) -> f32 {
        let inspector = if inspector_open { 0. } else { BUTTON + 4. };
        let button = |shown: bool| if shown { BUTTON + 4. } else { 0. };
        let fork = self.transcript.state.session.fork.is_some();
        2. * BUTTON
            + if self.transcript.state.can_stop() && self.stop_in_header() {
                if self.takes().is_some() {
                    176.
                } else {
                    BUTTON + 16.
                }
            } else {
                0.
            }
            + self.changes_button_width()
            + 24.
            + inspector
            + button(self.has_file())
            + button(fork)
    }

    fn changes_label(&self) -> String {
        let (added, removed) = self.change_totals();
        if removed == 0 {
            format!("+{added},0")
        } else {
            format!("+{added},-{removed}")
        }
    }

    fn changes_button_width(&self) -> f32 {
        let (added, removed) = self.change_totals();
        let digits = |n: u64| n.checked_ilog10().unwrap_or(0) + 1;
        // leave room for signs, comma, monospace digits, and padding.
        let chars = digits(added) + digits(removed) + 2 + u32::from(removed > 0);
        16. + f32::from(u16::try_from(chars).unwrap()) * 8.
    }

    fn changes_button(&self) -> Stateful<Div> {
        let label = self.changes_label();
        let comma = label.find(',').unwrap();
        let end = label.len();
        let tint = |color: ev_gui::Rgba| ev_gui::HighlightStyle {
            color: Some(color.into()),
            ..Default::default()
        };
        let text = ev_gui::StyledText::new(label).with_highlights([
            (0..comma, tint(theme::added())),
            (comma + 1..end, tint(theme::removed())),
        ]);
        named(
            cards::clickable("changes-toggle")
                .flex()
                .items_center()
                .justify_center()
                .w(ev_gui::px(self.changes_button_width()))
                .h(ev_gui::px(21.))
                .rounded_md()
                .font_family(theme::MONO)
                .text_xs()
                .hover(|button| button.bg(theme::hover()))
                .when(self.changing.open, |button| button.bg(theme::selected()))
                .text_color(theme::faint())
                .child(text),
            "changes-toggle",
            "Changes",
        )
    }

    /// Opens the conversation this one was forked from.
    fn open_fork_source(&mut self, cx: &mut Context<Self>) {
        if let Some(fork) = &self.transcript.state.session.fork {
            cx.emit(super::OpenAt {
                session: super::OpenSession {
                    machine: self.machine.clone(),
                    session: fork.session.clone(),
                },
                seq: fork.seq,
            });
        }
    }

    /// Stops the running turn; it names the take-over when another client
    /// has control.
    pub(super) fn stop_button(&self, cx: &mut Context<Self>) -> Div {
        let label = match (&self.steering.stopping, self.takes()) {
            (Some(_), _) => "Stopping",
            (None, Some(_)) => "Take control and stop",
            (None, None) => "Stop",
        };
        // taking control stays spelled out: an icon alone would hide it.
        let button = cards::icon_button("stop", Icon::Square, theme::danger());
        let button = if self.steering.stopping.is_none() && self.takes().is_some() {
            button.child(
                div()
                    .ml_1p5()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(label),
            )
        } else {
            button
        };
        let button = named(button, "stop", label).when(self.steering.stopping.is_some(), |b| {
            b.opacity(0.4).cursor_default()
        });
        let button = if self.steering.stopping.is_some() {
            button
        } else {
            button.on_click(cx.listener(|view, _, _, cx| view.interrupt(cx)))
        };
        div().ml_2().flex_none().child(button)
    }
}

/// What the bar takes beside its crumbs and controls: its padding and
/// some room.
const CHROME: f32 = 20. + 48.;

/// The right panel's control, at the window's right edge in either header.
pub(super) fn inspector_toggle(open: bool) -> Stateful<Div> {
    bar_button(
        "inspector-toggle",
        open,
        Icon::PanelRight,
        "Toggle files and session details",
    )
    .on_click(|_, _, cx| {
        crate::layout::Panes::toggle(cx);
        crate::layout::Panes::save(cx);
    })
}

/// A quiet icon button in the session's bar, as the panel toggles draw
/// it, named on hover.
fn bar_button(id: &'static str, active: bool, icon: Icon, label: &'static str) -> Stateful<Div> {
    named(cards::panel_toggle(id, icon, active), id, label)
}

fn named(button: Stateful<Div>, id: &'static str, label: &'static str) -> Stateful<Div> {
    button
        .flex_none()
        .debug_selector(move || id.into())
        .tooltip(move |_, cx| cx.new(|_| cards::Tip(label)).into())
}

/// The fork marker's tooltip: forking copies history, never files.
const FORKED: &str = "Forked conversation: open the original. Both use the same files.";

/// About how wide a bar button is: its 13 px icon and padding.
const BUTTON: f32 = 29.;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Key;
    use crate::session::rows::inspected_tool_view;
    use ev_gui::px;
    use serde_json::json;

    struct Header(Entity<SessionView>);

    impl ev_gui::Render for Header {
        fn render(&mut self, _: &mut ev_gui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bar = self.0.update(cx, |view, cx| {
                view.bar("A long session title ".repeat(20), 500., cx)
            });
            div().w(px(500.)).child(bar)
        }
    }

    fn exercise_folding_menu(view: &Entity<SessionView>, cx: &mut ev_gui::VisualTestContext) {
        let folding = cx.debug_bounds("fold-all").unwrap().center();
        view.update(cx, |view, cx| view.fold_all(false, cx));
        let (before, target) =
            view.read_with(cx, |view, _| (view.folds.clone(), view.visible_turn()));
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("folding-menu").is_some());
        for (collapse, expand) in [
            ("groups-collapse-turn", "groups-expand-turn"),
            ("groups-collapse-all", "groups-expand-all"),
            ("turns-collapse-all", "turns-expand-all"),
        ] {
            assert_ne!(
                cx.debug_bounds(collapse).is_some(),
                cx.debug_bounds(expand).is_some()
            );
        }

        view.read_with(cx, |view, _| {
            assert_eq!(
                view.folds, before,
                "opening the menu must not fold anything"
            );
            assert_eq!(view.folding_menu.map(|menu| menu.target), Some(target));
        });
        let empty_groups = cx.debug_bounds("groups-expand-all").unwrap().center();
        cx.simulate_click(empty_groups, ev_gui::Modifiers::default());
        assert!(view.read_with(cx, |view, _| view.folding_menu.is_some()));
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        assert!(view.read_with(cx, |view, _| view.folding_menu.is_none()));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let collapse = cx.debug_bounds("turns-collapse-all").unwrap().center();
        cx.simulate_click(collapse, ev_gui::Modifiers::default());
        view.read_with(cx, |view, _| {
            assert!(view.folds.open.is_empty());
            assert!(view.folding_menu.is_none());
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("turns-collapse-all").is_none());
        let expand = cx.debug_bounds("turns-expand-all").unwrap().center();
        cx.simulate_click(expand, ev_gui::Modifiers::default());
        assert!(view.read_with(cx, |view, _| view.folds.open.contains(&0)));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        view.update(cx, |view, cx| {
            view.escape(cx);
            assert!(view.folding_menu.is_none());
            assert!(
                view.steering.stopping.is_none(),
                "Escape closes rather than interrupts"
            );
        });
        cx.update(|window, cx| window.draw(cx).clear());
    }

    fn exercise_mixed_and_empty_menu(
        view: &Entity<SessionView>,
        cx: &mut ev_gui::VisualTestContext,
    ) {
        // a narrow header must leave the label, icon and partial-state badge readable.
        let saved = view.update(cx, |view, cx| {
            let saved = (view.transcript.clone(), view.folds.clone());
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
            let turn = view.transcript.entries[0].clone();
            if let ev_protocol::Entry::Turn(first) = &mut view.transcript.entries[0]
                && let ev_protocol::Entry::Turn(second) = &turn
            {
                first.items.extend(second.items.clone());
            }
            view.transcript.entries.push(turn);
            view.folds.activities.clear();
            let keys = view.activity_keys(Some(0));
            assert_eq!(keys.len(), 2);
            view.folds.activities.insert(keys[0]);
            view.folds.open.clear();
            view.folds.open.extend([0, 999]); // stale choices do not affect state.
            view.folding_menu = Some(view.folding_menu_state(Some(0)));
            cx.notify();
            saved
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert_mixed_menu_bounds(cx);
        view.update(cx, |view, cx| view.fold_groups(None, false, cx));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            cx.debug_bounds("groups-fold-mixed").is_some(),
            "open menu keeps its snapshot"
        );
        let collapse = cx.debug_bounds("groups-collapse-all").unwrap().center();
        cx.simulate_click(collapse, ev_gui::Modifiers::default());
        view.read_with(cx, |view, _| {
            assert!(view.folding_menu.is_none());
            assert!(
                view.activity_keys(None)
                    .iter()
                    .all(|key| view.folds.activities.contains(key))
            );
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let folding = cx.debug_bounds("fold-all").unwrap().center();
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("groups-expand-all").is_some());
        assert!(cx.debug_bounds("groups-collapse-all").is_none());
        let expand = cx.debug_bounds("groups-expand-all").unwrap().center();
        cx.simulate_click(expand, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("groups-collapse-all").is_some());
        assert!(cx.debug_bounds("groups-expand-all").is_none());
        assert!(cx.debug_bounds("groups-fold-mixed").is_none());

        view.update(cx, |view, cx| {
            view.transcript.entries.clear();
            view.folding_menu = Some(view.folding_menu_state(None));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        for id in [
            "groups-expand-turn",
            "groups-expand-all",
            "turns-expand-all",
        ] {
            let empty = cx.debug_bounds(id).unwrap().center();
            cx.simulate_click(empty, ev_gui::Modifiers::default());
            assert!(view.read_with(cx, |view, _| view.folding_menu.is_some()));
        }
        view.update(cx, |view, cx| {
            (view.transcript, view.folds) = saved;
            view.folding_menu = None;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
    }

    fn assert_mixed_menu_bounds(cx: &mut ev_gui::VisualTestContext) {
        for (id, icon, label, mixed) in [
            (
                "groups-collapse-turn",
                "turn-fold-icon",
                "turn-fold-label",
                "turn-fold-mixed",
            ),
            (
                "groups-collapse-all",
                "groups-fold-icon",
                "groups-fold-label",
                "groups-fold-mixed",
            ),
            (
                "turns-collapse-all",
                "turns-fold-icon",
                "turns-fold-label",
                "turns-fold-mixed",
            ),
        ] {
            let row = cx.debug_bounds(id).unwrap();
            let icon = cx.debug_bounds(icon).unwrap();
            let label = cx.debug_bounds(label).unwrap();
            let mixed = cx.debug_bounds(mixed).unwrap();
            assert!(row.contains(&icon.origin));
            assert!(icon.right() <= label.left());
            assert!(label.right() <= mixed.left());
            assert!(mixed.right() <= row.right());
            assert!(
                label.size.height <= px(24.),
                "label must remain single-line"
            );
        }
    }

    #[ev_gui::test]
    fn folding_menu_closes_though_folding_draws_only_rows(cx: &mut ev_gui::TestAppContext) {
        let batch = crate::session::batch(super::super::fixture::diff_session(2, 1));
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.apply(batch, cx);
            view.folds.open.extend(view.turn_entries());
            view.relayout(true);
            view
        });
        cx.run_until_parked();
        let folding = cx.debug_bounds("fold-all").unwrap().center();
        cx.simulate_click(folding, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let collapse = cx.debug_bounds("turns-collapse-all").unwrap().center();
        let drawn = view.read_with(cx, |view, cx| view.panes.chrome_renders(cx));
        cx.simulate_click(collapse, ev_gui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let (bar, inspector) = view.read_with(cx, |view, cx| view.panes.chrome_renders(cx));
        assert!(bar > drawn.0, "the menu stayed open");
        assert_eq!(inspector, drawn.1, "a fold drew the inspector");
    }

    #[test]
    fn fold_state_chooses_collapse_for_mixed_scopes() {
        let mut state = FoldState::default();
        assert_eq!(state.total, 0);
        assert!(!state.collapse());
        assert!(!state.mixed());
        state.add(false);
        assert!(!state.collapse());
        assert!(!state.mixed());
        state.add(true);
        assert!(state.collapse());
        assert!(state.mixed());
        let mut expanded = FoldState::default();
        expanded.add(true);
        assert!(expanded.collapse());
        assert!(!expanded.mixed());
    }

    #[ev_gui::test]
    fn icon_controls_leave_room_for_navigation_while_running(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            let mut panes = crate::layout::Panes::default();
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        for (running, edits) in [(true, 0), (false, 0), (true, 100_000), (false, 100_000)] {
            let view = cx.new(|cx| {
                let mut view = crate::session::closed_view("test", "test", cx);
                view.trail.project = Some(("ev".into(), "ev".into()));
                apply(&mut view, cx, "session", json!({"id":"test","cwd":"/tmp"}));
                apply(&mut view, cx, "turn.start", json!({"id":"turn"}));
                if !running {
                    apply(
                        &mut view,
                        cx,
                        "turn.end",
                        json!({"id":"turn","status":"done"}),
                    );
                }
                apply(
                    &mut view,
                    cx,
                    "file.edit",
                    json!({
                        "client":"person", "edit": {
                            "path":"/tmp/a.rs", "added":edits, "removed":edits,
                            "before_hash":"a".repeat(16), "after_hash":"b".repeat(16)
                        }
                    }),
                );
                view
            });
            let (_, cx) = cx.add_window_view(|_, _| Header(view.clone()));
            cx.update(|window, cx| window.draw(cx).clear());
            let bar = cx.debug_bounds("session-bar").unwrap();
            assert!(
                cx.debug_bounds("stop").is_none(),
                "stop is no longer a header action"
            );
            let crumbs = cx.debug_bounds("bar-crumbs").unwrap();
            assert!(
                crumbs.size.width >= px(if edits == 0 { 200. } else { 100. }),
                "navigation should get the remaining width"
            );
            let mut right = crumbs.right();
            // text totals share the icon buttons' height.
            let toggle = cx.debug_bounds("inspector-toggle").unwrap();
            for selector in [
                "fold-all",
                "changes-toggle",
                "timeline-toggle",
                "inspector-toggle",
            ] {
                let bounds = cx.debug_bounds(selector);
                if selector == "stop" {
                    assert!(bounds.is_none());
                    continue;
                }
                let bounds = bounds.unwrap();
                assert_eq!(bounds.size.height, toggle.size.height, "{selector}");
                if selector == "changes-toggle" {
                    assert!(bounds.size.width > toggle.size.width);
                } else {
                    assert_eq!(bounds.size.width, toggle.size.width, "{selector}");
                }
                assert!(bounds.left() >= right, "{selector} overlaps its neighbor");
                assert!(
                    bounds.right() <= bar.right() - px(24.),
                    "{selector} overflows the header"
                );
                right = bounds.right();
            }
            exercise_folding_menu(&view, cx);
            exercise_mixed_and_empty_menu(&view, cx);
            let timeline = cx.debug_bounds("timeline-toggle").unwrap().center();
            for expected in [true, false] {
                cx.simulate_click(timeline, ev_gui::Modifiers::default());
                assert_eq!(view.read_with(cx, |view, _| view.strip.open), expected);
            }
            let changes = cx.debug_bounds("changes-toggle").unwrap().center();
            for expected in [true, false] {
                cx.simulate_click(changes, ev_gui::Modifiers::default());
                assert_eq!(view.read_with(cx, |view, _| view.changing.open), expected);
            }
        }
    }

    #[ev_gui::test]
    fn change_totals_follow_session_edits_without_opening_the_pane(
        cx: &mut ev_gui::TestAppContext,
    ) {
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            apply(&mut view, cx, "session", json!({"id":"test","cwd":"/tmp"}));
            assert_eq!(view.changes_label(), "+0,0");
            for (added, removed, expected, totals) in [
                (2, 0, "+2,0", (2, 0)),
                (0, 3, "+2,-3", (2, 3)),
                (1000, 200, "+1002,-203", (1002, 203)),
            ] {
                apply(
                    &mut view,
                    cx,
                    "file.edit",
                    json!({
                        "client":"person", "edit": {
                            "path":"/tmp/a.rs", "added":added, "removed":removed,
                            "before_hash":"a".repeat(16), "after_hash":"b".repeat(16)
                        }
                    }),
                );
                assert!(!view.changing.open);
                assert_eq!(view.changes_label(), expected);
                assert_eq!(view.change_totals(), totals);
                assert_eq!(view.changes_model().totals(), totals);
            }
            view
        });
    }

    fn with_background(mut check: impl FnMut(&mut SessionView, &mut Context<SessionView>)) {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            for (kind, payload) in [
                ("session", json!({"id":"parent","cwd":"/tmp"})),
                ("turn.start", json!({"id":"turn"})),
                ("message", json!({"role":"assistant","tool_calls":[{"id":"call","name":"subagent","arguments":{"task":"work"}}]})),
                ("delegation", json!({"action":"start","child":ev_protocol::child_id("parent", "call"),"call":"call","task":"work","permissions":"ask","status":"starting"})),
                ("message", json!({"role":"tool","tool_call_id":"call","text":"handle"})),
                ("turn.end", json!({"id":"turn","status":"done"})),
            ] {
                apply(&mut view, cx, kind, payload);
            }
            view.connection = Connection::Live;
            check(&mut view, cx);
            view
        });
    }

    fn apply(
        view: &mut SessionView,
        cx: &mut Context<SessionView>,
        kind: &str,
        payload: serde_json::Value,
    ) {
        let mut event = json!({"seq":view.transcript.state.last_seq + 1,"time":"2026-10-18T10:00:00Z","type":kind});
        event[kind.replace('.', "_")] = payload;
        view.apply(
            vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                Box::new(serde_json::from_value(event).unwrap()),
            ))],
            cx,
        );
    }

    #[test]
    fn change_totals_count_the_children_followed() {
        with_background(|view, cx| {
            view.replayed = true;
            // Changes follows every child, finished and folded ones too.
            view.changing.open = true;
            apply(
                view,
                cx,
                "delegation",
                json!({
                    "action":"update", "child":ev_protocol::child_id("parent", "call"),
                    "call":"call", "task":"work", "permissions":"ask", "status":"done"
                }),
            );
            assert!(view.folds.calls.is_empty());
            assert_eq!(view.children.len(), 1);
            let call = *view.children.keys().next().unwrap();
            let events = crate::session::diff_events(2, 1);
            view.child_changed(
                call,
                events
                    .into_iter()
                    .map(|event| {
                        crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))
                    })
                    .collect(),
                cx,
            );
            let expected = view.changes_model().totals();
            assert!(expected.0 > 0);
            view.changing.open = true;
            view.sync_children(cx);
            view.relayout(false);
            assert_eq!(view.change_totals(), expected);
            assert_eq!(view.changes_model().totals(), expected);
            // with Changes closed, a finished, folded child is no longer
            // followed: opening a session must not replay every subagent.
            view.changing.open = false;
            view.sync_children(cx);
            view.relayout(false);
            assert!(view.children.is_empty());
            assert_eq!(view.change_totals(), (0, 0));
        });
    }

    #[test]
    fn background_children_are_explicit_in_session_details() {
        with_background(|view, _| {
            assert!(view.transcript.state.turn.is_none());
            assert!(view.transcript.state.can_stop());
            let line = view.state_line();
            assert_eq!(line.word, "Running");
            assert_eq!(line.detail, "background work");
        });
    }

    #[test]
    fn inspector_reports_connection_state_instead_of_stale_activity() {
        with_background(|view, _| {
            for (connection, word, detail) in [
                (Connection::Connecting, "Connecting", ""),
                (
                    Connection::Lost("offline".into()),
                    "Reconnecting",
                    "offline",
                ),
                (
                    Connection::Ended(Some("broken stream".into())),
                    "Stopped",
                    "broken stream",
                ),
                (Connection::Ended(None), "Closed", ""),
            ] {
                view.connection = connection;
                let line = view.state_line();
                assert_eq!(line.word, word);
                assert_eq!(line.detail, detail);
            }
        });
    }

    #[test]
    fn lifecycle_rebuilds_only_spawn_cards() {
        with_background(|view, cx| {
            for (kind, payload) in [
                ("turn.start", json!({"id":"next"})),
                (
                    "message",
                    json!({"role":"assistant","tool_calls":[{"id":"ls","name":"shell","arguments":{"command":"ls"}}]}),
                ),
                (
                    "message",
                    json!({"role":"tool","tool_call_id":"ls","text":"exit 0"}),
                ),
            ] {
                apply(view, cx, kind, payload);
            }
            let card = |view: &SessionView, entry: usize| {
                let Some(ev_protocol::Entry::Turn(turn)) = view.transcript.entries.get(entry)
                else {
                    panic!("no turn at {entry}");
                };
                let Some(ev_protocol::Item::Tool(tool)) = turn.items.last() else {
                    panic!("no call in turn {entry}");
                };
                inspected_tool_view(
                    &view.tool_views,
                    Key::top(entry, turn.items.len() - 1),
                    tool,
                )
            };
            let turns = view.turn_entries();
            let (spawn, shell) = (card(view, turns[0]), card(view, turns[1]));
            apply(
                view,
                cx,
                "delegation",
                json!({"action":"update","child":ev_protocol::child_id("parent", "call"),"status":"running"}),
            );
            assert!(std::rc::Rc::ptr_eq(&shell, &card(view, turns[1])));
            // a pending delegation's status no longer carries its progress
            // text, so the rebuild shows as a fresh card.
            assert!(!std::rc::Rc::ptr_eq(&spawn, &card(view, turns[0])));
        });
    }

    #[test]
    fn lifecycle_refreshes_completed_turn_summary() {
        with_background(|view, cx| {
            for (kind, payload) in [
                (
                    "delegation",
                    json!({"action":"update","child":ev_protocol::child_id("parent", "call"),"status":"running"}),
                ),
                ("delegation", json!({"action":"pause"})),
                (
                    "delegation",
                    json!({"action":"update","child":ev_protocol::child_id("parent", "call"),"status":"done","text":"result"}),
                ),
            ] {
                apply(view, cx, kind, payload);
                assert_eq!(
                    view.summary,
                    crate::summary::summarize(&view.transcript, chrono::Utc::now().fixed_offset())
                );
            }
        });
    }
}
