//! The Settings page, on the page shell ([`super::page_shell`]): a quiet
//! navigation of four tabs in the side column and, in the reading
//! column, the tab's title, its description, its content, and a footer
//! with the tab's actions.
//!
//! ```text
//!  General         Providers                          Back to app
//!  Providers       Manage model connections and authentication ...
//!  Defaults
//!  Shortcuts       Machine
//!                  alpha  beta  gamma
//!                  ...
//!                               [ Discard edits ] [ Reload ] [ Save ]
//! ```
//!
//! The old viewer's page (`144c5067:crates/ev-view/src/settings.rs:683-793`)
//! put the navigation on the panel color behind a hairline, under a
//! "Settings" caption. Here the whole page is on the background, so the
//! navigation reads as part of the page and not as a second sidebar: its
//! rows are list rows, the selected one on `fill_2`. In a window too
//! narrow for the navigation beside the column, the four tabs are a row
//! of ghost buttons under the title.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

pub mod general;
pub mod providers;
pub mod shortcuts;

use super::controls::{self, Button, Kind, button};
use super::page_shell::{self, Shell};
use crate::settings::Tab;
use crate::theme::{Styles, Type, bleed, height, page, radius, role, space};

pub use super::page_shell::Edge;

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

/// The text style of a type role in palette slot `slot`.
pub(super) fn typed(styles: &Styles, kind: Type, slot: u8) -> TextStyle {
    page_shell::typed(styles, kind, slot)
}

/// Words on the column's text edge: one reading bleed inside the box on
/// either side, so they wrap where a field's text would end.
pub(super) fn words(ui: &mut Ui, id: Id, text: &str, style: &TextStyle, wrap: bool) {
    page_shell::words(ui, id, text, style, (bleed::READING, wrap));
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

/// The navigation in the side column: the tabs from the page's top.
fn navigation(ui: &mut Ui, styles: &Styles, tab: Tab) -> Option<Tab> {
    let mut picked = None;
    for entry in Tab::ALL {
        if nav_item(ui, styles, entry, entry == tab) {
            picked = Some(entry);
        }
    }
    picked
}

/// The tabs as a row of ghost buttons, the selected one on `fill_2`:
/// the navigation of a narrow page, under its title. The buttons take
/// the chrome's padding to fit, and the row is inset by the difference,
/// so the first label still lands on the text edge.
fn segments(ui: &mut Ui, styles: &Styles, tab: Tab) -> Option<Tab> {
    let mut picked = None;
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
                picked = Some(entry);
            }
        }
    });
    picked
}

/// A column of the page's blocks, `gap` apart.
pub fn column(ui: &mut Ui, id: &'static str, gap: f32, body: impl FnOnce(&mut Ui)) {
    let style = Style::column().size(Sizing::GROW, Sizing::FIT).gap(gap);
    ui.container(Id::new(id), &style, body);
}

/// The parts of a tab besides its title: the content that scrolls, and
/// a footer that stays.
pub struct Parts<B, F> {
    /// The content, its blocks 24 apart.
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
/// navigation. A narrower page puts the tabs under the title and stacks
/// the footer's words over its buttons.
pub fn roomy(width: f32) -> bool {
    page_shell::roomy(width, page::NAV)
}

/// The page on the shell: the navigation and, beside it, the column
/// with the title of `tab`, its description and the tab's parts.
/// Reports what the reader did in the navigation and the shell.
///
/// The parts share `cx`, which they get by turns: the page's state, to
/// read in one and write in another.
pub fn frame<C, B, F>(ui: &mut Ui, styles: &Styles, tab: Tab, cx: &mut C, parts: Parts<B, F>) -> Out
where
    B: FnOnce(&mut Ui, &mut C),
    F: FnOnce(&mut Ui, &mut C),
{
    let side = roomy(parts.width);
    let shell = Shell {
        title: tab.title(),
        description: Some(tab.description()),
        bleed: bleed::READING,
        side: side.then_some(page::NAV),
        key: tab as u64,
        scroll_to: parts.scroll_to,
        // the Shortcuts tab has no footer for a hairline to edge
        footed: tab != Tab::Shortcuts,
        width: parts.width,
        action: None,
        notice: None,
    };
    let (mut listed, mut segmented) = (None, None);
    let (body, footer) = (parts.body, parts.footer);
    let shown = page_shell::page(
        ui,
        styles,
        &shell,
        cx,
        (
            |ui: &mut Ui, _: &mut C| listed = navigation(ui, styles, tab),
            |ui: &mut Ui, cx: &mut C| {
                if !side {
                    segmented = segments(ui, styles, tab);
                }
                body(ui, cx);
            },
            footer,
        ),
    );
    Out {
        tab: listed.or(segmented),
        back: shown.back,
        edge: shown.edge,
        scrolled: shown.scrolled,
    }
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
    page_shell::footer_row(ui, styles, (status, bleed::READING), stacked, body);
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

/// A section: its title (the title role) and, [`space::S12`] under it,
/// its rows [`space::S16`] apart.
pub fn section(
    ui: &mut Ui,
    styles: &Styles,
    id: &'static str,
    title: &str,
    body: impl FnOnce(&mut Ui),
) {
    page_shell::section(ui, styles, (id, bleed::READING), title, body);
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
