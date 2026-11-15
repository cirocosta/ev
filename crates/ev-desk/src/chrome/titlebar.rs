//! The tab strip, as the old viewer draws it: 28 points tall below the
//! toolbar, on the page's own ground, with tabs 200 points wide. The
//! selected tab has the full ink and a muted line under it; a tab under
//! the pointer has a hover fill and a close button.
//!
//! The strip shows only when more than one tab is open: with one tab the
//! old window has no strip, and the toolbar's title is the only mark of
//! the session (see [`shows_strip`]). Opening a second tab brings the
//! strip, closing down to one takes it away.
//!
//! A click on a tab activates it; the close button and a middle click
//! close it. The title is cut with an ellipsis by the toolkit, to whatever
//! room the tab leaves it. The strip only reports what the user did
//! ([`TabAction`]); the application decides what it means. The sidebar's
//! toggle is in the toolbar, not here.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button};
use crate::feed::FeedTab;
use crate::icons::{Icon, Mark};
use crate::tabs::Tabs;
use crate::theme::{Styles, size, slots};

/// What the user did in the strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TabAction {
    /// Show the tab at this index.
    Activate(usize),
    /// Close the tab at this index.
    Close(usize),
    /// Show or hide the sidebar.
    ToggleSidebar,
}

/// Whether the strip shows for `tabs` open tabs: the old window draws it
/// for a column of more than one tab.
pub fn shows_strip(tabs: usize) -> bool {
    tabs > 1
}

/// Declares the strip.
pub fn tab_bar(
    ui: &mut Ui,
    styles: &Styles,
    tabs: &Tabs<FeedTab>,
    marks: &mut Vec<Mark>,
    out: &mut Vec<TabAction>,
) {
    let background = ui.theme().background;
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(size::TABS))
        .fill(background)
        .padding(Edges::xy(8.0, 0.0))
        .gap(4.0)
        .align(Align::Start, Align::Center);
    let active = tabs.active();
    ui.container(Id::new("tabs"), &bar, |ui| {
        for (index, tab) in tabs.iter().enumerate() {
            let selected = active == Some(index);
            let style = Style::column()
                .size(Sizing::Fixed(size::TAB), Sizing::Fixed(size::TABS))
                .radius(0.0);
            let id = Id::new("tab").with(tab.serial);
            let dot = tab.data.dot();
            let r = ui.clickable(id, Role::Tab, tab.data.label(), &style, |ui, response| {
                let row = Style::row()
                    .size(Sizing::GROW, Sizing::GROW)
                    .padding(Edges::xy(8.0, 0.0))
                    .gap(4.0)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("row"), &row, |ui| {
                    if dot != slots::IDLE {
                        let mark = Style::row()
                            .size(Sizing::Fixed(7.0), Sizing::Fixed(7.0))
                            .fill(Paint::indexed(dot))
                            .radius(3.5);
                        ui.container(Id::new("dot"), &mark, |_| {});
                    }
                    let text = if selected {
                        styles.control
                    } else {
                        styles.control_muted
                    };
                    let title = Style::row()
                        .size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT)
                        .align(Align::Start, Align::Center);
                    ui.container(Id::new("title-box"), &title, |ui| {
                        ui.label_truncated(Id::new("title"), tab.data.label(), &text);
                    });
                    let close = IconButton {
                        size: (20.0, 20.0),
                        icon: 12.0,
                        radius: 4.0,
                        on: false,
                        enabled: true,
                    };
                    if response.hovered() {
                        if icon_button(ui, marks, Id::new("close"), "Close Tab", Icon::X, close) {
                            out.push(TabAction::Close(index));
                        }
                    } else {
                        ui.spacer(Sizing::Fixed(20.0), Sizing::Fixed(20.0));
                    }
                });
                // the line under the selected tab
                let line = Style::row().size(Sizing::GROW, Sizing::Fixed(1.0));
                let line = if selected {
                    line.fill(Paint::indexed(ev_ui::slot::TEXT_DIM))
                } else {
                    line
                };
                ui.container(Id::new("line"), &line, |_| {});
            });
            if r.clicked() && !out.contains(&TabAction::Close(index)) {
                out.push(TabAction::Activate(index));
            }
            if r.middle_clicked() {
                out.push(TabAction::Close(index));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_shows_for_more_than_one_tab() {
        assert!(!shows_strip(0));
        assert!(!shows_strip(1));
        assert!(shows_strip(2));
        assert!(shows_strip(12));
    }
}
