//! The tab bar: one tab per open session with a status dot, its title cut
//! to fit, and a close button on hover; a button at the left toggles the
//! sidebar.
//!
//! A click on a tab activates it; the close button and a middle click
//! close it. The bar only reports what the user did ([`TabAction`]); the
//! application decides what it means.

use ev_draw::geom::Rect;
use ev_host::{Button, Event, PointerKind};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::feed::FeedTab;
use crate::tabs::Tabs;
use crate::theme::size;

/// What the user did in the bar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TabAction {
    /// Show the tab at this index.
    Activate(usize),
    /// Close the tab at this index.
    Close(usize),
    /// Show or hide the sidebar.
    ToggleSidebar,
}

/// The width of a tab when `count` share `area` pixels, in whole steps of
/// eight so that titles are not cut again at every pixel of a resize.
#[allow(clippy::cast_precision_loss)] // a handful of tabs
pub fn tab_width(area: f32, count: usize) -> f32 {
    let n = count.max(1) as f32;
    let each = ((area - 8.0 * n) / n).clamp(96.0, size::TAB);
    (each / 8.0).floor() * 8.0
}

/// The room a title has inside a tab of `width`: the dot, the gaps and the
/// close button come out of it.
pub fn title_room(width: f32) -> f32 {
    width - 12.0 - 7.0 - 6.0 - 6.0 - 20.0 - 6.0
}

/// Whether a middle click ended over `rect` since the last frame.
fn middle_clicked(ui: &Ui, rect: Rect) -> bool {
    ui.events().any(|e| {
        matches!(&e.event, Event::Pointer(p)
            if p.kind == PointerKind::Up
                && p.button == Some(Button::Other(2))
                && rect.contains(ev_draw::geom::Point::new(p.position.0, p.position.1)))
    })
}

/// Declares the bar. `width` is each tab's width.
pub fn tab_bar(ui: &mut Ui, tabs: &Tabs<FeedTab>, width: f32, out: &mut Vec<TabAction>) {
    let t = ui.theme();
    let (surface, caption, body, raised) = (t.surface, t.caption, t.body, t.raised);
    let bar = Style::row()
        .layer()
        .size(Sizing::GROW, Sizing::Fixed(size::TABS))
        .fill(surface)
        .padding(Edges::xy(8.0, 5.0))
        .gap(4.0)
        .align(Align::Start, Align::Center);
    let active = tabs.active();
    ui.container(Id::new("tabs"), &bar, |ui| {
        let toggle = Style::row()
            .size(Sizing::Fixed(28.0), Sizing::Fixed(28.0))
            .radius(7.0)
            .align(Align::Center, Align::Center);
        let r = ui.clickable(
            Id::new("toggle-sidebar"),
            Role::Button,
            "Toggle Sidebar",
            &toggle,
            |ui, _| {
                ui.label(Id::new("l"), "\u{2630}", &caption, false);
            },
        );
        if r.clicked() {
            out.push(TabAction::ToggleSidebar);
        }
        for (index, tab) in tabs.iter().enumerate() {
            let selected = active == Some(index);
            let mut style = Style::row()
                .size(Sizing::Fixed(width), Sizing::Fixed(28.0))
                .padding(Edges::xy(12.0, 0.0))
                .gap(6.0)
                .radius(7.0)
                .align(Align::Start, Align::Center);
            if selected {
                style = style.fill(raised);
            }
            let id = Id::new("tab").with(tab.serial);
            let dot = tab.data.dot();
            let r = ui.clickable(id, Role::Tab, tab.data.label(), &style, |ui, response| {
                let dot_style = Style::row()
                    .size(Sizing::Fixed(7.0), Sizing::Fixed(7.0))
                    .fill(ev_draw::color::Paint::indexed(dot))
                    .radius(3.5);
                ui.container(Id::new("dot"), &dot_style, |_| {});
                let text = if selected { body } else { caption };
                ui.label(Id::new("title"), tab.data.label(), &text, false);
                ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                if response.hovered() || selected {
                    let close = Style::row()
                        .size(Sizing::Fixed(20.0), Sizing::Fixed(20.0))
                        .radius(5.0)
                        .align(Align::Center, Align::Center);
                    let x = ui.clickable(
                        Id::new("close"),
                        Role::Button,
                        "Close Tab",
                        &close,
                        |ui, _| {
                            ui.label(Id::new("x"), "\u{d7}", &caption, false);
                        },
                    );
                    if x.clicked() {
                        out.push(TabAction::Close(index));
                    }
                } else {
                    ui.spacer(Sizing::Fixed(20.0), Sizing::Fixed(20.0));
                }
            });
            if r.clicked() && !out.contains(&TabAction::Close(index)) {
                out.push(TabAction::Activate(index));
            }
            if r.rect().is_some_and(|rect| middle_clicked(ui, rect)) {
                out.push(TabAction::Close(index));
            }
        }
    });
}
