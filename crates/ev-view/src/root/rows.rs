//! Session-feed rows, ancestry controls, preparation status and archive navigation.

use gpui::{
    AnyElement, Context, Div, MouseButton, MouseDownEvent, ParentElement, Styled, div, prelude::*,
    px,
};

use super::ancestry::STEP;
use super::card::{self, Hover};
use super::listing::{Entry, archived};
use super::sidebar::{At, ROW_HEIGHT, SIDE_PAD, Side, SideRow};
use super::starting::State;
use super::{Key, Page, Root};
use crate::attention::{self, Mark};
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::session::flip;
use crate::theme;

impl Root {
    pub(super) fn archive_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(theme::border())
            .child(
                div()
                    .id("archive-library")
                    .debug_selector(|| "archive-library".into())
                    .tab_index(0)
                    .cursor_pointer()
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .hover(|row| row.bg(theme::hover()))
                    .when(matches!(self.page, Some(Page::Archive(_))), |row| {
                        row.bg(theme::selected())
                    })
                    .on_drop(
                        cx.listener(|root, drag: &super::project::Drag, _, cx| match drag {
                            super::project::Drag::Session(key) => {
                                root.begin_archive(key, cx);
                            }
                        }),
                    )
                    .on_click(cx.listener(|root, _, _, cx| root.show_archive(None, cx)))
                    .child("Archive"),
            )
            .into_any_element()
    }

    /// A new session the server still prepares; a click opens its page.
    fn setup_row(&self, id: &str, title: &str, state: State, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.shows_setup(id);
        let label = match state {
            State::Running => "Setting up",
            State::Sending => "Sending",
            State::Ready => "Ready",
            State::Failed => "Failed",
            State::Stopped => "Stopped",
        };
        let id = id.to_owned();
        clickable(gpui::ElementId::Name(format!("setup/{id}").into()))
            .flex()
            .items_center()
            .px_2()
            .py_1()
            .min_h(px(ROW_HEIGHT))
            .rounded_md()
            .when(selected, |row| row.bg(theme::selected()))
            .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
            .on_click(cx.listener(move |root, _, _, cx| root.show_setup(&id, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .child(title.to_owned()),
            )
            .child(
                div()
                    .ml_2()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(label),
            )
            .into_any_element()
    }

    /// Draws row `ix` of the sidebar's list.
    pub(super) fn side_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.side.get(ix) else {
            return div().into_any_element();
        };
        let machines = self
            .machines
            .as_ref()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let entry = |(mi, si): At| -> Option<Entry> {
            let m = machines.get(mi)?;
            Some((
                m.server.machine.as_str(),
                m.sessions.as_deref().ok()?.get(si)?,
            ))
        };
        let body = match &row.side {
            Side::Setup { id, title, state } => self.setup_row(id, title, *state, cx),
            Side::Message(text, danger) => message(text, *danger),
            Side::ChildrenMore {
                at,
                remaining,
                expanded,
            } => {
                let Some((machine, session)) = entry(*at) else {
                    return div().into_any_element();
                };
                let key = (machine.to_string(), session.id.clone());
                div()
                    .id(crate::cards::hashed("children-more", &key))
                    .debug_selector(|| format!("children-more/{machine}/{}", session.id))
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .px_2()
                    .rounded_md()
                    .text_xs()
                    .text_color(theme::faint())
                    .hover(|row| row.bg(theme::hover()).text_color(theme::muted()))
                    .focus(|row| row.bg(theme::selected()))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        cx.stop_propagation();
                        flip(&mut root.expanded_children, key.clone());
                        cx.notify();
                    }))
                    .child(if *expanded {
                        "View less".to_owned()
                    } else {
                        format!("View more ({remaining})")
                    })
                    .into_any_element()
            }
            Side::Session {
                at,
                descendants,
                unfolded,
                hidden,
                parent_gone,
                ..
            } => match entry(*at) {
                Some(entry) => {
                    let now = chrono::Utc::now().fixed_offset();
                    let fold = (*descendants, *unfolded);
                    self.session_row(entry, fold, *hidden, *parent_gone, now, cx)
                }
                None => div().into_any_element(),
            },
        };
        frame(row, body)
    }

    /// A toggle that folds the conversations a session started, after
    /// its title, with how many there are; it leaves the selection as
    /// it is. The inspector says where the session runs.
    pub(super) fn branch(
        (machine, s): Entry,
        (descendants, unfolded): (usize, bool),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if descendants == 0 {
            return None;
        }
        let key = (machine.to_string(), s.id.clone());
        let icon = if unfolded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let kids = clickable(gpui::ElementId::Name(
            format!("kids/{machine}/{}", s.id).into(),
        ))
        .debug_selector(|| format!("kids/{machine}/{}", s.id))
        .ml_2()
        .flex()
        .flex_none()
        .items_center()
        .px_1()
        .rounded_sm()
        .text_xs()
        .text_color(theme::faint())
        .hover(|b| b.bg(theme::hover()).text_color(theme::muted()))
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            flip(&mut root.unfolded, key.clone());
            cx.notify();
        }))
        .child(icons::icon(icon, 11., theme::faint()))
        .child(div().ml_0p5().child(descendants.to_string()))
        .into_any_element();
        Some(kids)
    }

    pub(super) fn session_row(
        &self,
        entry: Entry,
        fold: (usize, bool),
        hidden: Mark,
        parent_gone: bool,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, s) = entry;
        // a subagent of an archived session is archived with it.
        let gone = archived(s) || parent_gone;
        let machine = machine.to_string();
        let untitled = s.display_title().is_empty();
        let title = if untitled {
            "No input yet".to_string()
        } else {
            s.display_title().to_string()
        };
        // filtered matches are forced open; do not offer an ignored fold action.
        let kids = (!self.activity.borrow().filtering())
            .then(|| Self::branch(entry, fold, cx))
            .flatten();
        let mark = attention::mark(machine.as_str(), s, Some(&self.seen));
        let key: Key = (machine.clone(), s.id.clone());
        let card = self.shows_card(&key).then(|| self.card(&key, cx)).flatten();
        let unread = mark == Mark::Unread;
        let armed = self.is_armed(&key, &card::Act::Archive);
        let hover = Hover::Session(key.clone());
        // hover actions are built only for the row under the pointer. a
        // subagent shown archived under its parent but still open gets
        // neither: deleting it alone would only be refused.
        let pointed = armed || self.hover.as_ref() == Some(&hover);
        let action = if !pointed {
            None
        } else if archived(s) {
            Some(Self::delete_button(&key, cx))
        } else {
            (!gone).then(|| Self::archive_button(&machine, &s.id, armed, cx))
        };
        let draggable = s.parent.is_none() && !gone;
        let stale = self.stale(&machine);
        let detail = format!(
            "{} · {}",
            self.project_label(&super::listing::project_key(s)),
            machine
        );
        let shown = mark.min(hidden);
        let (status, status_color) = session_status(shown, stale);
        let age = s
            .created
            .into_iter()
            .chain(s.started)
            .chain(s.ended.as_ref().map(|end| end.time))
            .max()
            .unwrap_or(s.updated);
        self.session_row_control(&key, draggable, cx)
            .when(stale, |row| row.opacity(0.55))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .when(gone || untitled, |t| t.text_color(theme::faint()))
                                    .when(unread, |t| t.font_weight(gpui::FontWeight::MEDIUM))
                                    .child(title),
                            )
                            .children(self.voice_mark(&s.id, cx))
                            .children(kids)
                            .child(
                                div()
                                    .relative()
                                    .ml_2()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme::faint())
                                    .child(theme::ago(age, now))
                                    .children(action),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .text_size(px(11.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::faint())
                                    .child(detail),
                            )
                            .child(div().flex_none().text_color(status_color).child(status)),
                    ),
            )
            .children(card)
            .into_any_element()
    }

    fn session_row_control(
        &self,
        key: &Key,
        draggable: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let selected = (self.sidebar_keyboard && self.sidebar_cursor.as_ref() == Some(key))
            || self.selected.as_ref() == Some(key);
        let (machine, id) = key.clone();
        let hover = Hover::Session(key.clone());
        let drag_key = key.clone();
        let menu_key = key.clone();
        clickable(gpui::ElementId::Name(format!("{machine}/{id}").into()))
            .debug_selector(|| format!("{machine}/{id}"))
            .group("session-row")
            .when(draggable, |row| {
                row.on_drag(super::project::Drag::Session(drag_key), |drag, _, _, cx| {
                    cx.new(|_| drag.clone())
                })
            })
            .relative()
            .flex()
            .px_2()
            .py_1p5()
            .items_center()
            .min_h(px(52.))
            .rounded_md()
            .when(selected, |row| row.bg(theme::selected()))
            .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                root.hovered(hover.clone(), *on, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    root.open_menu(menu_key.clone(), e.position, cx);
                }),
            )
            .on_click(cx.listener(move |root, _, _, cx| {
                root.activate_session_row((machine.clone(), id.clone()), cx);
            }))
    }

    /// The mark of the session the voice is on.
    fn voice_mark(&self, id: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let voice = self.voice.as_ref()?.read(cx);
        let state = voice.on(id).filter(|s| s.attached())?;
        Some(crate::voice::sidebar_mark(
            state.status == ev_client::VOICE_MUTED,
        ))
    }

    /// The archived row's delete button opens the existing confirmation.
    fn delete_button(key: &Key, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let key = key.clone();
        clickable(gpui::ElementId::Name(
            format!("delete/{}/{}", key.0, key.1).into(),
        ))
        .debug_selector(|| format!("delete/{}/{}", key.0, key.1))
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .px_1()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(theme::hover())
        .invisible()
        .group_hover("session-row", gpui::StyleRefinement::visible)
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            root.hide_card(cx);
            root.prepare_delete(vec![key.clone()], cx);
        }))
        .child(icons::icon(Icon::Trash, 12., theme::danger()))
    }

    /// The row's archive button, which shows while the pointer is on it.
    /// While `armed`, it asks before it stops what runs or takes control.
    fn archive_button(
        machine: &str,
        id: &str,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let key: Key = (machine.to_string(), id.to_string());
        clickable(gpui::ElementId::Name(
            format!("archive/{machine}/{id}").into(),
        ))
        .debug_selector(|| format!("archive/{machine}/{id}"))
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .px_1()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(theme::hover())
        .when(!armed, |b| {
            b.invisible()
                .group_hover("session-row", gpui::StyleRefinement::visible)
        })
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            root.act(key.clone(), card::Act::Archive, cx);
        }))
        .when(armed, |b| {
            b.text_xs()
                .text_color(theme::danger())
                .child("Stop and archive?")
        })
        .when(!armed, |b| {
            b.child(icons::icon(Icon::Archive, 12., theme::muted()))
        })
    }
}

/// A row of the list around its `body`: in from the edge by its indent,
/// and a conversation further by its depth, beside one faint guide per
/// level of its branch.
fn frame(row: &SideRow, body: AnyElement) -> AnyElement {
    let depth = match row.side {
        Side::Session { depth, .. } => depth,
        Side::ChildrenMore { .. } => 1,
        _ => 0,
    };
    let inset = SIDE_PAD + row.indent;
    // the list lays rows out apart from the tree: they inherit no
    // text style.
    div()
        .w_full()
        .relative()
        .pl(px(inset + f32::from(depth) * STEP))
        .pr(px(SIDE_PAD))
        .font_family(theme::SANS)
        .text_color(theme::text())
        .text_base()
        .children((0..depth).map(|level| guide(inset + (f32::from(level) + 0.5) * STEP)))
        .child(body)
        .into_any_element()
}

/// A faint line down a row at `left`, beside a branch's rows.
fn guide(left: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(left))
        .w(px(1.))
        .bg(theme::fade(theme::faint(), 0.35))
}

/// Why the sidebar lists nothing, in red when it went wrong.
fn message(text: &str, danger: bool) -> AnyElement {
    let color = if danger {
        theme::danger()
    } else {
        theme::faint()
    };
    div()
        .px_2()
        .text_sm()
        .text_color(color)
        .child(text.to_string())
        .into_any_element()
}

fn session_status(shown: Mark, stale: bool) -> (&'static str, gpui::Rgba) {
    let status = if stale {
        "Offline"
    } else {
        match shown {
            Mark::Approval => "Approval",
            Mark::Question => "Question",
            Mark::Running => "Working",
            Mark::Unread => "New result",
            Mark::Failed => "Failed",
            Mark::Quiet => "",
        }
    };
    let status_color = if stale {
        theme::faint()
    } else {
        match shown {
            Mark::Question => theme::attention(),
            Mark::Approval | Mark::Unread => theme::accent(),
            Mark::Failed => theme::danger(),
            _ => theme::muted(),
        }
    };
    (status, status_color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_labels_carry_status_without_dots() {
        assert_eq!(
            session_status(Mark::Question, false),
            ("Question", theme::attention())
        );
        assert_eq!(
            session_status(Mark::Question, true),
            ("Offline", theme::faint())
        );
        for (mark, label) in [
            (Mark::Approval, "Approval"),
            (Mark::Unread, "New result"),
            (Mark::Running, "Working"),
            (Mark::Failed, "Failed"),
            (Mark::Quiet, ""),
        ] {
            assert_eq!(session_status(mark, false).0, label);
        }
    }
}
