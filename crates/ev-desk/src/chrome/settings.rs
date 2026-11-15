//! The Settings page: a navigation of four tabs on the left, the tab's
//! title and description, and the tab's content.
//!
//! ```text
//!  Settings        General
//!  > General       Notifications, dictation, and remote workers for this viewer.
//!    Providers     ...
//!    Defaults
//!    Shortcuts
//!                  [ Reload ] [ Save changes ]
//!  Back to app
//! ```
//!
//! The looks follow the old viewer's page
//! (`144c5067:crates/ev-view/src/settings.rs:683-793`): a 200 point
//! navigation on the panel color with a hairline, a 24 point title, the
//! description muted, a column at most 928 points wide.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

pub mod general;
pub mod providers;
pub mod shortcuts;

use crate::settings::Tab;
use crate::theme::{Styles, scale, slots};

/// The width of the navigation.
const NAV_WIDTH: f32 = 200.0;
/// The widest content column.
const COLUMN: f32 = 928.0;

/// What the reader did in the frame of the page.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Out {
    /// A tab of the navigation.
    pub tab: Option<Tab>,
    /// "Back to app".
    pub back: bool,
}

pub(super) fn sized(base: TextStyle, size: f32, font: Option<ev_draw::text::FontId>) -> TextStyle {
    TextStyle {
        size,
        line_height: scale::line(size),
        font: font.unwrap_or(base.font),
        ..base
    }
}

pub(super) fn dim(base: TextStyle) -> TextStyle {
    TextStyle {
        paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
        ..base
    }
}

/// A navigation entry: 32 points tall, the tab showing filled and in the
/// ink, the others muted.
fn nav_item(ui: &mut Ui, styles: &Styles, tab: Tab, on: bool) -> bool {
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(32.0))
        .padding(Edges::xy(12.0, 0.0))
        .radius(8.0)
        .align(Align::Start, Align::Center);
    let mut text = sized(styles.body, 13.0, None);
    if on {
        style = style.fill(Paint::indexed(slots::SELECTED));
    } else {
        text = dim(text);
    }
    ui.clickable(
        Id::new("nav").with(tab as u64),
        Role::ListItem,
        tab.label(),
        &style,
        |ui, _| ui.label(Id::new("l"), tab.label(), &text, false),
    )
    .clicked()
}

fn navigation(ui: &mut Ui, styles: &Styles, tab: Tab, out: &mut Out) {
    let surface = ui.theme().surface;
    let border = ui.theme().border;
    let row = Style::row().size(Sizing::Fixed(NAV_WIDTH + 1.0), Sizing::GROW);
    ui.container(Id::new("nav-row"), &row, |ui| {
        let column = Style::column()
            .size(Sizing::Fixed(NAV_WIDTH), Sizing::GROW)
            .fill(surface)
            .padding(Edges {
                left: 12.0,
                right: 12.0,
                top: 16.0,
                bottom: 16.0,
            })
            .gap(4.0);
        ui.container(Id::new("nav"), &column, |ui| {
            let caption = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(12.0, 0.0));
            ui.container(Id::new("caption"), &caption, |ui| {
                ui.label(
                    Id::new("l"),
                    "Settings",
                    &dim(sized(styles.body, 12.0, None)),
                    false,
                );
            });
            ui.spacer(Sizing::GROW, Sizing::Fixed(8.0));
            for entry in Tab::ALL {
                if nav_item(ui, styles, entry, entry == tab) {
                    out.tab = Some(entry);
                }
            }
            ui.spacer(Sizing::GROW, Sizing::GROW);
            out.back = super::start::button(ui, styles, Id::new("back"), "Back to app", false);
        });
        let hairline = Style::row()
            .size(Sizing::Fixed(1.0), Sizing::GROW)
            .fill(border);
        ui.container(Id::new("hairline"), &hairline, |_| {});
    });
}

/// The column of the page: at most [`COLUMN`] wide, centered, with the
/// old viewer's 24 point gutter.
pub fn column(ui: &mut Ui, id: &'static str, gap: f32, body: impl FnOnce(&mut Ui)) {
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Center, Align::Start);
    ui.container(Id::new(id).with(0), &outer, |ui| {
        let style = Style::column()
            .size(Sizing::grow_between(0.0, COLUMN), Sizing::FIT)
            .padding(Edges::xy(24.0, 0.0))
            .gap(gap);
        ui.container(Id::new(id), &style, body);
    });
}

/// The parts of a tab besides its title: a banner under it, the content
/// that scrolls, and a footer that stays.
pub struct Parts<T, B, F> {
    /// Under the description, outside the scroll.
    pub top: T,
    /// The content.
    pub body: B,
    /// The footer, above the window's bottom edge.
    pub footer: F,
}

/// The page: the navigation and, beside it, the title of `tab`, its
/// description and the tab's parts. Reports what the reader did in the
/// navigation.
///
/// The parts share `cx`, which they get by turns: the page's state, to
/// read in one and write in another.
pub fn frame<C, T, B, F>(
    ui: &mut Ui,
    styles: &Styles,
    tab: Tab,
    cx: &mut C,
    parts: Parts<T, B, F>,
) -> Out
where
    T: FnOnce(&mut Ui, &mut C),
    B: FnOnce(&mut Ui, &mut C),
    F: FnOnce(&mut Ui, &mut C),
{
    let mut out = Out::default();
    let (background, border) = (ui.theme().background, ui.theme().border);
    let page = Style::row().grow().fill(background);
    ui.container(Id::new("settings-page"), &page, |ui| {
        navigation(ui, styles, tab, &mut out);
        let main = Style::column().grow().padding(Edges {
            left: 0.0,
            right: 0.0,
            top: 32.0,
            bottom: 0.0,
        });
        ui.container(Id::new("settings-main"), &main, |ui| {
            column(ui, "settings-head", 8.0, |ui| {
                let font = styles.crumb_title.font;
                ui.label(
                    Id::new("title"),
                    tab.title(),
                    &sized(styles.body, 24.0, Some(font)),
                    false,
                );
                ui.label(
                    Id::new("description"),
                    tab.description(),
                    &dim(sized(styles.body, 13.0, None)),
                    true,
                );
            });
            ui.spacer(Sizing::GROW, Sizing::Fixed(24.0));
            column(ui, "settings-top", 0.0, |ui| (parts.top)(ui, cx));
            let scroll = Style::column().size(Sizing::GROW, Sizing::GROW);
            ui.scroll(Id::new("settings-scroll").with(tab as u64), &scroll, |ui| {
                column(ui, "settings-body", 16.0, |ui| (parts.body)(ui, cx));
                ui.spacer(Sizing::GROW, Sizing::Fixed(32.0));
            });
            let hairline = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(1.0))
                .fill(border);
            ui.container(Id::new("footer-line"), &hairline, |_| {});
            column(ui, "settings-foot", 0.0, |ui| (parts.footer)(ui, cx));
        });
    });
    out
}

/// A button of the page's footer and its forms: 30 points tall; one that
/// cannot be used is only text.
pub fn action(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    label: &str,
    enabled: bool,
    filled: bool,
) -> bool {
    let border = ui.theme().border;
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(30.0))
        .padding(Edges::xy(14.0, 0.0))
        .radius(8.0)
        .border(1.0, border)
        .align(Align::Center, Align::Center);
    if filled {
        style = style.fill(Paint::indexed(slots::SELECTED));
    }
    let text = sized(styles.body, 13.0, None);
    if !enabled {
        let faint = TextStyle {
            paint: Paint::indexed(slots::FAINT),
            ..text
        };
        ui.container(id, &style, |ui| {
            ui.label(Id::new("l"), label, &faint, false);
        });
        return false;
    }
    ui.clickable(id, Role::Button, label, &style, |ui, _| {
        ui.label(Id::new("l"), label, &text, false);
    })
    .clicked()
}

/// A line of muted words.
pub fn note(ui: &mut Ui, styles: &Styles, id: &'static str, text: &str) {
    ui.label(
        Id::new(id),
        text,
        &dim(sized(styles.body, 12.5, None)),
        true,
    );
}

/// A section's title: 14 points, medium.
pub fn section_title(ui: &mut Ui, styles: &Styles, id: &'static str, text: &str) {
    let font = styles.crumb_title.font;
    ui.label(
        Id::new(id),
        text,
        &sized(styles.body, 14.0, Some(font)),
        false,
    );
}
