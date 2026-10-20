//! The bell in the top bar, with a quiet count of what is unread, and
//! the notification center it opens: compact rows, today's first, each
//! with its actions.

use ev_client::Notification;
use gpui::{
    AnyElement, Bounds, Context, Div, Entity, FontWeight, IntoElement, ListAlignment, ListState,
    ParentElement, Pixels, Render, Styled, Subscription, Window, anchored, deferred, div, list,
    point, prelude::*, px, size,
};

use super::toasts::{actions, done_line};
use super::{Inbox, Key, look};
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::root::project_name;
use crate::theme;

/// The bell's size and where it sits: at the right end of the sidebar's
/// part of the top bar, past the traffic lights.
pub const BELL: f32 = 28.;
const WIDTH: f32 = 380.;
const HEADER: f32 = 40.;

/// Where the bell sits in the window.
pub fn bell_bounds(sidebar: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(px(sidebar - 10. - BELL), px((theme::BAR - BELL) / 2.)),
        size(px(BELL), px(BELL)),
    )
}

pub struct Bell {
    inbox: Entity<Inbox>,
    _inbox: Subscription,
}

impl Bell {
    pub fn new(inbox: Entity<Inbox>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&inbox, |_, _, cx| cx.notify());
        Self {
            inbox,
            _inbox: observe,
        }
    }
}

impl Render for Bell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inbox = self.inbox.read(cx);
        let unread = inbox.unread();
        let open = inbox.open;
        let handle = self.inbox.clone();
        clickable("bell")
            .relative()
            .size(px(BELL))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .when(open, |b| b.bg(theme::selected()))
            .when(!open, |b| b.hover(|b| b.bg(theme::hover())))
            .on_click(move |_, _, cx| handle.update(cx, Inbox::toggle_center))
            .child(icons::icon(
                Icon::Bell,
                15.,
                if unread > 0 {
                    theme::muted()
                } else {
                    theme::faint()
                },
            ))
            .children((unread > 0).then(|| count(unread)))
    }
}

/// A small blue count at the bell's corner.
fn count(unread: usize) -> Div {
    let label = if unread > 9 {
        "9+".to_string()
    } else {
        unread.to_string()
    };
    div()
        .absolute()
        .top(px(2.))
        .right(px(1.))
        .h(px(13.))
        .min_w(px(13.))
        .px(px(3.5))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::attention())
        .text_color(theme::on_attention())
        .text_size(px(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

pub struct Center {
    inbox: Entity<Inbox>,
    /// A long list's rows and the list that draws those in view.
    rows: Vec<Row>,
    list: ListState,
    _inbox: Subscription,
}

/// A row of a long list: a day's label, or a notification.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Label(&'static str),
    Card(Key),
}

/// How many cards the panel lays out whole; a longer list draws only
/// the cards in view.
const WHOLE: usize = 12;

impl Center {
    pub fn new(inbox: Entity<Inbox>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&inbox, |_, _, cx| cx.notify());
        Self {
            inbox,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            _inbox: observe,
        }
    }

    /// The notifications, today's first, as rows under their labels.
    fn layout(inbox: &Inbox) -> Vec<Row> {
        let now = chrono::Utc::now().fixed_offset();
        let today = theme::local(now, "%Y-%m-%d");
        let (mut fresh, mut older) = (Vec::new(), Vec::new());
        for (machine, n) in inbox.all() {
            let row = Row::Card((machine.to_string(), n.id.clone()));
            if theme::local(n.updated, "%Y-%m-%d") == today {
                fresh.push(row);
            } else {
                older.push(row);
            }
        }
        let mut rows = Vec::new();
        for (label, group) in [("Today", fresh), ("Earlier", older)] {
            if !group.is_empty() {
                rows.push(Row::Label(label));
                rows.extend(group);
            }
        }
        rows
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let inbox = self.inbox.read(cx);
        let now = chrono::Utc::now().fixed_offset();
        let body = match self.rows.get(ix) {
            Some(Row::Label(label)) => day(label).into_any_element(),
            Some(Row::Card(key)) => match inbox.get(key) {
                Some(n) => card(key, n, inbox, &self.inbox, now),
                None => div().into_any_element(),
            },
            None => div().into_any_element(),
        };
        // the list lays rows out apart from the tree: they inherit no
        // text style.
        div()
            .px_1p5()
            .pb_0p5()
            .font_family(theme::SANS)
            .text_color(theme::text())
            .child(body)
            .into_any_element()
    }

    /// The panel's list: whole when short, else only the rows in view.
    fn body(&mut self, tall: f32, cx: &mut Context<Self>) -> AnyElement {
        let rows = Self::layout(self.inbox.read(cx));
        let cards = rows.iter().filter(|r| matches!(r, Row::Card(_))).count();
        if cards == 0 {
            self.rows = rows;
            return div().px_1p5().child(nothing()).into_any_element();
        }
        if cards <= WHOLE {
            let now = chrono::Utc::now().fixed_offset();
            let inbox = self.inbox.read(cx);
            let children: Vec<AnyElement> = rows
                .iter()
                .map(|row| match row {
                    Row::Label(label) => day(label).into_any_element(),
                    Row::Card(key) => inbox.get(key).map_or_else(
                        || div().into_any_element(),
                        |n| card(key, n, inbox, &self.inbox, now),
                    ),
                })
                .collect();
            self.rows = rows;
            return div()
                .id("notification-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_1p5()
                .pb_1p5()
                .flex()
                .flex_col()
                .gap_0p5()
                .children(children)
                .into_any_element();
        }
        if rows != self.rows {
            self.list.reset(rows.len());
            self.rows = rows;
        }
        let me = cx.entity().downgrade();
        let list = list(self.list.clone(), move |ix, _, cx| {
            me.update(cx, |center, cx| center.row(ix, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full();
        // a long list fills the panel below its header.
        div()
            .h(px(tall - HEADER - 8.))
            .child(list)
            .into_any_element()
    }
}

impl Render for Center {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _trace = crate::perf::span(c"center");
        if !self.inbox.read(cx).open {
            return div().into_any_element();
        }
        let tall = (f32::from(window.viewport_size().height) - theme::BAR - 24.).max(240.);
        let body = self.body(tall, cx);
        let inbox = self.inbox.read(cx);
        let unread = inbox.unread();
        // under the bell, wherever the sidebar's edge was dragged.
        let bell = bell_bounds(crate::layout::Panes::sidebar_width(cx));
        let handle = self.inbox.clone();
        let panel = div()
            .id("notification-center")
            .occlude()
            .w(px(WIDTH))
            .max_h(px(tall))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .font_family(theme::SANS)
            .text_color(theme::text())
            .on_mouse_down_out(move |e, _, cx| {
                // the bell toggles the panel itself.
                if !bell.contains(&e.position) {
                    handle.update(cx, |inbox, cx| {
                        inbox.open = false;
                        cx.notify();
                    });
                }
            })
            .child(header(unread, &self.inbox))
            .child(body)
            .children(inbox.notice.clone().map(|notice| {
                div()
                    .px_3p5()
                    .pb_2()
                    .text_size(px(12.))
                    .text_color(theme::danger())
                    .child(notice)
            }));
        deferred(
            anchored()
                .position(point(px(8.), px(theme::BAR - 2.)))
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .with_priority(3)
        .into_any_element()
    }
}

fn header(unread: usize, inbox: &Entity<Inbox>) -> Div {
    let handle = inbox.clone();
    div()
        .flex_none()
        .h(px(HEADER))
        .px_3p5()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Notifications"),
        )
        .children((unread > 0).then(|| {
            div()
                .text_size(px(12.))
                .text_color(theme::faint())
                .child(format!("{unread} unread"))
        }))
        .child(div().flex_1())
        .children((unread > 0).then(|| {
            clickable("read-all")
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(theme::muted())
                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                .on_click(move |_, _, cx| handle.update(cx, Inbox::read_all))
                .child(icons::icon(Icon::CheckCheck, 13., theme::muted()))
                .child("Mark all read")
        }))
}

fn day(label: &'static str) -> Div {
    div()
        .px_2()
        .py_1()
        .text_size(px(10.5))
        .text_color(theme::faint())
        .child(label)
}

/// One notification as a compact row: its icon, title, time, the faint
/// detail, where it happened, and its actions.
fn card(
    key: &Key,
    n: &Notification,
    inbox: &Inbox,
    handle: &Entity<Inbox>,
    now: ev_protocol::Time,
) -> AnyElement {
    let (icon, color) = look(n);
    let open = (key.clone(), handle.clone());
    let place = place(&key.0, n);
    let mut body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(if n.read {
                            FontWeight::NORMAL
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(n.title.clone()),
                )
                .children((!n.read).then(|| {
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme::attention())
                }))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(theme::faint())
                        .child(theme::ago(n.updated, now)),
                ),
        )
        .children((!n.detail.is_empty()).then(|| {
            div()
                .text_size(px(12.5))
                .text_color(theme::muted())
                .when(n.actions.is_empty(), Styled::truncate)
                .when(!n.actions.is_empty(), |d| d.line_clamp(3))
                .child(n.detail.clone())
        }))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme::faint())
                .truncate()
                .child(place),
        );
    if !n.done.is_empty() {
        body = body.child(div().pt_1().child(done_line(&n.done)));
    } else if !n.actions.is_empty() {
        body = body.child(
            div()
                .pt_1p5()
                .child(actions(key, n, inbox, "center", handle)),
        );
    }
    clickable(gpui::ElementId::Name(
        format!("center/{}/{}", key.0, key.1).into(),
    ))
    .px_2()
    .py_2()
    .line_height(px(16.))
    .flex()
    .items_start()
    .gap_2()
    .rounded(px(6.))
    .when(!n.read, |c| c.bg(theme::ground()))
    .hover(|c| c.bg(theme::hover()))
    .on_click(move |_, _, cx| {
        let (key, handle) = &open;
        handle.update(cx, |inbox, cx| inbox.open(key, cx));
    })
    .child(div().pt(px(2.)).child(icons::icon(icon, 14., color)))
    .child(body)
    .into_any_element()
}

/// Where a notification happened: its machine and project.
fn place(machine: &str, n: &Notification) -> String {
    let project = if !n.target.repo.is_empty() {
        project_name(&n.target.repo)
    } else if !n.target.cwd.is_empty() {
        project_name(&n.target.cwd)
    } else {
        String::new()
    };
    if project.is_empty() {
        machine.to_string()
    } else {
        format!("{project} \u{b7} {machine}")
    }
}

fn nothing() -> Div {
    div()
        .py_10()
        .flex()
        .flex_col()
        .items_center()
        .gap_1p5()
        .child(icons::icon(Icon::Bell, 18., theme::faint()))
        .child(
            div()
                .text_size(px(13.))
                .text_color(theme::muted())
                .child("Nothing needs you"),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::faint())
                .child("Approvals, questions, and finished work show here"),
        )
}

/// A small switch, on in attention blue.
pub fn switch(on: bool) -> Div {
    let knob = div()
        .size(px(12.))
        .rounded_full()
        .bg(theme::on_attention())
        .shadow_sm();
    div()
        .w(px(26.))
        .h(px(16.))
        .p(px(2.))
        .flex()
        .items_center()
        .when(on, Styled::justify_end)
        .rounded_full()
        .bg(if on {
            theme::attention()
        } else {
            theme::selected()
        })
        .child(knob)
}

#[cfg(test)]
mod tests;
