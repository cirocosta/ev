//! The Settings page: a quiet navigation of four tabs and, beside it, one
//! reading column with the tab's title, its description and its content;
//! a footer with the tab's actions stays under the column.
//!
//! ```text
//!  General         Providers
//!  Providers       Manage model connections and authentication ...
//!  Defaults
//!  Shortcuts       Machine
//!                  alpha  beta  gamma
//!                  ...
//!  Back to app                  [ Discard edits ] [ Reload ] [ Save ]
//! ```
//!
//! The old viewer's page (`144c5067:crates/ev-view/src/settings.rs:683-793`)
//! put the navigation on the panel color behind a hairline, under a
//! "Settings" caption. Here the whole page is on the background, so the
//! navigation reads as part of the page and not as a second sidebar: its
//! rows are list rows, the selected one on `fill_2`. Every word of the
//! page sits on its column's text edge, one reading bleed inside the
//! column's box; a field, a filled button or a selected row starts at the
//! box and so hangs past the words ([`page`]). In a window too narrow for
//! the navigation beside the column, the four tabs are a row of ghost
//! buttons at the top of the column.

use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

pub mod general;
pub mod providers;
pub mod shortcuts;

use super::controls::{self, Button, Kind, button};
use crate::settings::Tab;
use crate::theme::{Styles, Type, bleed, height, page, radius, role, scale, space};

/// What the reader did in the frame of the page.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Out {
    /// A tab of the navigation.
    pub tab: Option<Tab>,
    /// "Back to app".
    pub back: bool,
    /// What the footer's hairline was decided from.
    pub edge: Option<Edge>,
    /// The page is scrolled: content sits under the strip, which shows
    /// its scroll edge.
    pub scrolled: bool,
}

/// The footer's hairline is decided from the frame on screen, a frame
/// late: the scroll and its content, by their full ids, and what was
/// decided. The paint, which sees the new layout, asks for one more frame
/// when the decision no longer holds ([`Edge::stale`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    /// The scroll.
    pub view: Id,
    /// The content in it.
    pub content: Id,
    /// Content was found under the footer.
    pub under: bool,
}

impl Edge {
    /// Whether content lies under the footer of `view`.
    fn under(view: Rect, content: Rect) -> bool {
        content.y + content.h > view.y + view.h + 0.5
    }

    /// Whether the layout given by `rect` (the new one) decides otherwise.
    pub fn stale(&self, rect: impl Fn(Id) -> Option<Rect>) -> bool {
        match (rect(self.view), rect(self.content)) {
            (Some(view), Some(content)) => Edge::under(view, content) != self.under,
            _ => false,
        }
    }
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

/// The text style of a type role in palette slot `slot`, from the fonts
/// the window's styles hold.
pub(super) fn typed(styles: &Styles, kind: Type, slot: u8) -> TextStyle {
    let font = if kind.mono {
        styles.fonts.mono
    } else {
        match kind.weight {
            600 => styles.fonts.bold,
            500 => styles.ui_medium.font,
            _ => styles.fonts.regular,
        }
    };
    TextStyle {
        font,
        size: kind.size,
        line_height: kind.line,
        paint: Paint::indexed(slot),
        ..styles.ui
    }
}

/// Words on the column's text edge: one reading bleed inside the box on
/// either side, so they wrap where a field's text would end.
pub(super) fn words(ui: &mut Ui, id: Id, text: &str, style: &TextStyle, wrap: bool) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::READING, 0.0));
    ui.container(id, &row, |ui| ui.label(Id::new("l"), text, style, wrap));
}

/// A navigation row: [`height::LIST`] tall, the selected tab on `fill_2`
/// in the ink, the others in the second ink. The toolkit draws the hover
/// and, for a row with the keyboard, the focus fill.
fn nav_item(ui: &mut Ui, styles: &Styles, tab: Tab, on: bool) -> bool {
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::LIST))
        .padding(Edges::xy(bleed::READING, 0.0))
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if on {
        style = style.fill(Paint::indexed(role::FILL_2));
    }
    let text = typed(styles, Type::UI, if on { role::TEXT } else { role::TEXT_2 });
    ui.clickable(
        Id::new("nav").with(tab as u64),
        Role::ListItem,
        tab.label(),
        &style,
        |ui, _| ui.label(Id::new("l"), tab.label(), &text, false),
    )
    .clicked()
}

/// The navigation beside the column: the tabs from the page's top, "Back
/// to app" at the bottom on the footer's line.
fn navigation(ui: &mut Ui, styles: &Styles, tab: Tab, out: &mut Out) {
    let column = Style::column()
        .size(Sizing::Fixed(page::NAV), Sizing::GROW)
        .padding(Edges {
            left: 0.0,
            right: 0.0,
            top: page::TOP,
            bottom: space::S12,
        });
    ui.container(Id::new("nav"), &column, |ui| {
        for entry in Tab::ALL {
            if nav_item(ui, styles, entry, entry == tab) {
                out.tab = Some(entry);
            }
        }
        ui.spacer(Sizing::GROW, Sizing::GROW);
        let back = Button::new(Kind::Ghost, "Back to app");
        out.back = button(ui, styles, None, Id::new("back"), back);
    });
}

/// The tabs as a row of ghost buttons, the selected one on `fill_2`:
/// the navigation of a narrow page, at the top of its column under
/// "Back to app". The
/// buttons take the chrome's padding to fit, and the row is inset by the
/// difference, so the first label still lands on the text edge.
fn segments(ui: &mut Ui, styles: &Styles, tab: Tab, out: &mut Out) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::READING - bleed::CHROME, 0.0))
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("segments"), &row, |ui| {
        for entry in Tab::ALL {
            let spec = Button::new(Kind::Ghost, entry.label())
                .chrome()
                .on(entry == tab);
            if button(ui, styles, None, Id::new("nav").with(entry as u64), spec) {
                out.tab = Some(entry);
            }
        }
    });
}

/// The column of the page: [`page::COLUMN`] at most; its words one bleed
/// inside its box.
pub fn column(ui: &mut Ui, id: &'static str, gap: f32, body: impl FnOnce(&mut Ui)) {
    let style = Style::column().size(Sizing::GROW, Sizing::FIT).gap(gap);
    ui.container(Id::new(id), &style, body);
}

/// The parts of a tab besides its title: the content that scrolls, and
/// a footer that stays.
pub struct Parts<B, F> {
    /// The content, its blocks [`space::S32`] apart.
    pub body: B,
    /// The footer, above the window's bottom edge.
    pub footer: F,
    /// Scrolls the body to this offset once (clamped to the content): a
    /// pose that must show a part of the page below the fold.
    pub scroll_to: Option<f32>,
    /// The page's width in this frame: the window's less the sidebar's.
    /// The navigation goes beside the column only when both fit.
    pub width: f32,
}

/// Whether a page `width` wide leaves the column room beside the
/// navigation: half the measure at least. A narrower page puts the tabs
/// at the top of the column and stacks the footer's words over its
/// buttons.
pub fn roomy(width: f32) -> bool {
    width >= 2.0 * page::GUTTER + page::NAV + page::GAP + page::MEASURE / 2.0
}

/// The page: the navigation and, beside it, the column with the title of
/// `tab`, its description and the tab's parts. The title scrolls with the
/// content, so nothing shows through under a header; a hairline shows
/// above the footer only while content lies under it. Reports what the
/// reader did in the navigation.
///
/// The parts share `cx`, which they get by turns: the page's state, to
/// read in one and write in another.
#[allow(clippy::too_many_lines)]
pub fn frame<C, B, F>(ui: &mut Ui, styles: &Styles, tab: Tab, cx: &mut C, parts: Parts<B, F>) -> Out
where
    B: FnOnce(&mut Ui, &mut C),
    F: FnOnce(&mut Ui, &mut C),
{
    let mut out = Out::default();
    let side = roomy(parts.width);
    let scroll_id = Id::new("settings-scroll").with(tab as u64);
    let content_id = Id::new("settings-body").with(tab as u64);
    let gutter = if side {
        page::GUTTER
    } else {
        page::GUTTER_NARROW
    };
    let style = Style::row()
        .grow()
        .fill(Paint::indexed(role::BG))
        .padding(Edges::xy(gutter, 0.0))
        .align(Align::Center, Align::Start);
    ui.container(Id::new("settings-page"), &style, |ui| {
        if side {
            navigation(ui, styles, tab, &mut out);
        }
        // the gap beside the navigation belongs to the scroll, so the
        // wheel turns the page over it too
        let gap = if side { page::GAP } else { 0.0 };
        let main =
            Style::column().size(Sizing::grow_between(0.0, gap + page::COLUMN), Sizing::GROW);
        ui.container(Id::new("settings-main"), &main, |ui| {
            // content lies under the footer while its end is below the
            // scroll's, in the frame on screen (a node's id is scoped by
            // its parent: each is asked for where it is declared)
            let view = ui.rect(scroll_id);
            out.scrolled = ui.scroll_offset_of(scroll_id) > 0.5;
            let view_id = ui.scoped(scroll_id);
            let (mut content_rect, mut content_full) = (None, view_id);
            let scroll = Style::column().size(Sizing::GROW, Sizing::GROW);
            if let Some(offset) = parts.scroll_to {
                ui.set_scroll_offset(scroll_id, offset);
            }
            ui.scroll(scroll_id, &scroll, |ui| {
                content_rect = ui.rect(content_id);
                content_full = ui.scoped(content_id);
                let content = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges {
                        left: gap,
                        right: 0.0,
                        top: if side { page::TOP } else { space::S24 },
                        bottom: space::S48,
                    })
                    .gap(space::S32);
                ui.container(content_id, &content, |ui| {
                    if !side {
                        let top = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .gap(space::S8);
                        ui.container(Id::new("narrow-nav"), &top, |ui| {
                            let back = Button::new(Kind::Ghost, "Back to app");
                            out.back = button(ui, styles, None, Id::new("back"), back);
                            segments(ui, styles, tab, &mut out);
                        });
                    }
                    column(ui, "settings-head", space::S4, |ui| {
                        words(
                            ui,
                            Id::new("title"),
                            tab.title(),
                            &typed(styles, Type::DISPLAY, role::TEXT),
                            false,
                        );
                        words(
                            ui,
                            Id::new("description"),
                            tab.description(),
                            &typed(styles, Type::UI, role::TEXT_2),
                            true,
                        );
                    });
                    (parts.body)(ui, cx);
                });
            });
            let under = matches!((view, content_rect), (Some(v), Some(c)) if Edge::under(v, c));
            out.edge = Some(Edge {
                view: view_id,
                content: content_full,
                under,
            });
            let foot = Style::row().size(Sizing::GROW, Sizing::FIT).padding(Edges {
                left: gap,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            });
            ui.container(Id::new("settings-foot"), &foot, |ui| {
                let column = Style::column().size(Sizing::GROW, Sizing::FIT);
                ui.container(Id::new("foot"), &column, |ui| {
                    let mut line = Style::row().size(Sizing::GROW, Sizing::Fixed(1.0));
                    // a wide Shortcuts tab has no footer for it to edge
                    let footed = !side || tab != Tab::Shortcuts;
                    if under && footed {
                        line = line.fill(Paint::indexed(role::LINE));
                    }
                    ui.container(Id::new("footer-line"), &line, |_| {});
                    (parts.footer)(ui, cx);
                });
            });
        });
    });
    out
}

/// The row of a tab's footer: its words on the text edge, its buttons
/// ending on the column's right edge, [`space::S12`] above and below.
/// On a narrow page (`stacked`) the words go over the buttons.
pub fn footer_row(
    ui: &mut Ui,
    styles: &Styles,
    status: &str,
    stacked: bool,
    body: impl FnOnce(&mut Ui),
) {
    let ink = typed(styles, Type::LABEL, role::TEXT_2);
    let mut line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, space::S12))
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    if stacked {
        line = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, space::S12))
            .gap(space::S8)
            .align(Align::Start, Align::End);
    }
    ui.container(Id::new("footer"), &line, |ui| {
        if !stacked || !status.is_empty() {
            words(ui, Id::new("status"), status, &ink, true);
        }
        let buttons = Style::row()
            .size(Sizing::FIT, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("buttons"), &buttons, body);
    });
}

/// A button of the page and its forms on the button component: the ink
/// one when `filled` (the one action of its region), a secondary one
/// otherwise; one that cannot be used is the disabled look.
pub fn action(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    label: &str,
    enabled: bool,
    filled: bool,
) -> bool {
    let kind = if filled {
        Kind::Primary
    } else {
        Kind::Secondary
    };
    button(
        ui,
        styles,
        None,
        id,
        Button::new(kind, label).enabled(enabled),
    )
}

/// A line of words in the `label` role and the second ink, on the text
/// edge: help text, notes, what a tab says of itself.
pub fn note(ui: &mut Ui, styles: &Styles, id: &'static str, text: &str) {
    words(
        ui,
        Id::new(id),
        text,
        &typed(styles, Type::LABEL, role::TEXT_2),
        true,
    );
}

/// A section's title: the `title` role, on the text edge.
pub fn section_title(ui: &mut Ui, styles: &Styles, id: &'static str, text: &str) {
    words(
        ui,
        Id::new(id),
        text,
        &typed(styles, Type::TITLE, role::TEXT),
        false,
    );
}

/// A section: its title and, [`space::S12`] under it, its rows
/// [`space::S16`] apart.
pub fn section(
    ui: &mut Ui,
    styles: &Styles,
    id: &'static str,
    title: &str,
    body: impl FnOnce(&mut Ui),
) {
    let outer = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12);
    ui.container(Id::new(id), &outer, |ui| {
        section_title(ui, styles, "title", title);
        let rows = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S16);
        ui.container(Id::new("rows"), &rows, body);
    });
}

/// The look of a field of the page: [`height::CONTROL`] tall, the `ui`
/// role, its text one reading bleed in (so it lands on the text edge of
/// the words above it), no fill, the field's resting and focused edges.
/// The placeholder says what an empty field means: the second ink.
pub fn field_style(ui: &Ui, styles: &Styles) -> TextFieldStyle {
    let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
    style.text = typed(styles, Type::UI, role::TEXT);
    style.placeholder = typed(styles, Type::UI, role::TEXT_2);
    style.radius = radius::CONTROL;
    style.fill = None;
    controls::field_edge(&mut style);
    // the toolkit puts the padding inside the resting edge
    let edge = style.border.map_or(0.0, |(width, _)| width);
    style.padding = Edges::xy(
        bleed::READING - edge,
        (height::CONTROL - Type::UI.line) / 2.0 - edge,
    );
    style
}

/// A value that cannot be edited now, where its field would be: the same
/// box on `fill_1` with no edge, the value in the second ink.
pub fn value_box(ui: &mut Ui, styles: &Styles, id: Id, value: &str) {
    let boxed = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .padding(Edges::xy(bleed::READING, 0.0))
        .radius(radius::CONTROL)
        .fill(Paint::indexed(role::FILL_1))
        .align(Align::Start, Align::Center);
    ui.container(id, &boxed, |ui| {
        ui.label(
            Id::new("value"),
            value,
            &typed(styles, Type::UI, role::TEXT_2),
            false,
        );
    });
}

/// A field's label: the `label` role in the second ink on the text edge,
/// [`space::S4`] above what it names.
pub fn field_label(ui: &mut Ui, styles: &Styles, text: &str) {
    words(
        ui,
        Id::new("label"),
        text,
        &typed(styles, Type::LABEL, role::TEXT_2),
        false,
    );
}
