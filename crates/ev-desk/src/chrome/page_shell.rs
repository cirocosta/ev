//! The shell of every full-window page (Settings, Archives, the machine
//! page, a project page): no header row of its own under the strip, the
//! whole page on the background, an optional side column on the left (a
//! navigation list, a list of records), and one reading column with the
//! page's title in the display role, "Back to app" (and one more ghost
//! button before it, such as Refresh) on the title's row, an optional
//! description and notice under it, and the page's sections, 24 apart. A footer bar may
//! stay under the column; a hairline shows above it only while content
//! lies under it, and the strip shows its scroll edge while the column
//! is scrolled.
//!
//! ```text
//!  side column     | Title                              Back to app
//!  (rows on fill_2)| What the page is for.
//!                  |
//!                  | Section
//!                  | rows 16 apart ...
//!                  |----------------------------------------------- (only
//!                  | status            [ Secondary ] [ Primary ]    while
//! ```                                                               under)
//!
//! Every word of the column sits on its text edge, one bleed (the
//! reading one, or the chrome one for a column of list rows such as the
//! memory panel) inside the column's box, so a field, a filled button or
//! a selected row, which start at the box, hang past the words. The
//! shell lays out the page; the page declares its side, its body and its
//! footer and keeps their state.

use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use super::controls::{Button, Kind, button};
use crate::theme::{Styles, Type, page, role, space};

/// How a page is laid out in one frame.
#[derive(Copy, Clone, Debug)]
pub struct Shell<'a> {
    /// The page's title, in the display role.
    pub title: &'a str,
    /// The line under the title, in `ui` and the second ink.
    pub description: Option<&'a str>,
    /// How far the column's words sit inside its box:
    /// [`crate::theme::bleed::READING`], or
    /// [`crate::theme::bleed::CHROME`] for a column of list rows.
    pub bleed: f32,
    /// The side column's width, when the page has one this frame.
    pub side: Option<f32>,
    /// Tells the column's scroll apart (a tab, a record): each keeps its
    /// own offset.
    pub key: u64,
    /// Scrolls the column to this offset once (clamped to its content).
    pub scroll_to: Option<f32>,
    /// The page has a footer: a hairline may edge it.
    pub footed: bool,
    /// The page's width this frame (the window's less the sidebar's): a
    /// narrow page takes the narrow gutter.
    pub width: f32,
    /// A ghost button on the title's row before "Back to app" (the
    /// machine page's Refresh), and whether it takes a click now.
    pub action: Option<(&'a str, bool)>,
    /// An optional quiet action before the primary page action.
    pub secondary_action: Option<&'a str>,
    /// A line under the description, in `label` and `text_2`: what went
    /// wrong while the page keeps what it had.
    pub notice: Option<&'a str>,
    /// "Back to app" ends the title's row; a page that is a tab of its own
    /// closes as a tab does and has none.
    pub back: bool,
}

impl Shell<'_> {
    fn gutter(&self) -> f32 {
        if self.side.is_some() || roomy(self.width, 0.0) {
            page::GUTTER
        } else {
            page::GUTTER_NARROW
        }
    }

    fn side_gap(&self) -> f32 {
        if self.side.is_some() { page::GAP } else { 0.0 }
    }

    /// The width inside the reading column before the body is laid out.
    pub(super) fn content_width(&self) -> f32 {
        (self.width - 2.0 * self.gutter() - self.side.unwrap_or(0.0) - self.side_gap())
            .clamp(0.0, column_width(self.bleed))
    }
}

/// What the reader did in the shell, and what it was laid out from.
#[derive(Default, Debug, PartialEq, Eq)]
// button responses and scroll state describe independent facts
#[allow(clippy::struct_excessive_bools)]
pub struct Out {
    /// "Back to app".
    pub back: bool,
    /// The title row's other button ([`Shell::action`]).
    pub action: bool,
    /// The title row's secondary button.
    pub secondary_action: bool,
    /// What the footer's hairline was decided from (see [`Edge`]).
    pub edge: Option<Edge>,
    /// The column is scrolled: content lies under the strip, which shows
    /// its scroll edge.
    pub scrolled: bool,
    /// The column's scroll by its full id: the node that clips marks
    /// declared in the body.
    pub scroll: Option<Id>,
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

/// The text style of a type role in palette slot `slot`, from the fonts
/// the window's styles hold.
pub fn typed(styles: &Styles, kind: Type, slot: u8) -> TextStyle {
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

/// Words on a column's text edge: `bleed` inside the box on either side,
/// so they wrap where a field's text would end.
pub fn words(ui: &mut Ui, id: Id, text: &str, style: &TextStyle, (bleed, wrap): (f32, bool)) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed, 0.0));
    ui.container(id, &row, |ui| ui.label(Id::new("l"), text, style, wrap));
}

/// A section: its title in the title role on the text edge and, 12 under
/// it, its rows 16 apart.
pub fn section(
    ui: &mut Ui,
    styles: &Styles,
    (id, bleed): (&'static str, f32),
    title: &str,
    body: impl FnOnce(&mut Ui),
) {
    let outer = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12);
    ui.container(Id::new(id), &outer, |ui| {
        words(
            ui,
            Id::new("title"),
            title,
            &typed(styles, Type::TITLE, role::TEXT),
            (bleed, false),
        );
        let rows = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S16);
        ui.container(Id::new("rows"), &rows, body);
    });
}

/// The row of a footer: its words (label, the second ink) on the text
/// edge, its buttons ending on the column's right edge, 12 above and
/// below. On a narrow page (`stacked`) the words go over the buttons.
pub fn footer_row(
    ui: &mut Ui,
    styles: &Styles,
    (status, bleed): (&str, f32),
    stacked: bool,
    body: impl FnOnce(&mut Ui),
) {
    let ink = typed(styles, Type::LABEL, role::TEXT_2);
    let line = if stacked {
        Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, space::S12))
            .gap(space::S8)
            .align(Align::Start, Align::End)
    } else {
        Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, space::S12))
            .gap(space::S8)
            .align(Align::Start, Align::Center)
    };
    ui.container(Id::new("footer"), &line, |ui| {
        if !stacked || !status.is_empty() {
            words(ui, Id::new("status"), status, &ink, (bleed, true));
        }
        let buttons = Style::row()
            .size(Sizing::FIT, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("buttons"), &buttons, body);
    });
}

/// The column's box: the measure and a `bleed` on either side.
pub fn column_width(bleed: f32) -> f32 {
    page::MEASURE + 2.0 * bleed
}

/// Whether a page `width` wide leaves the column room beside a side
/// column of `side`: half the measure at least.
pub fn roomy(width: f32, side: f32) -> bool {
    width >= 2.0 * page::GUTTER + side + page::GAP + page::MEASURE / 2.0
}

/// The title's row: the title in the display role on the text edge and
/// "Back to app" at the row's end; the description under it.
fn head(ui: &mut Ui, styles: &Styles, shell: &Shell, out: &mut Out) {
    let head = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new("page-head"), &head, |ui| {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("title-row"), &line, |ui| {
            words(
                ui,
                Id::new("title"),
                shell.title,
                &typed(styles, Type::DISPLAY, role::TEXT),
                (shell.bleed, true),
            );
            if let Some(label) = shell.secondary_action {
                let action = Button::new(Kind::Ghost, label);
                out.secondary_action =
                    button(ui, styles, None, Id::new("secondary-action"), action);
            }
            if let Some((label, enabled)) = shell.action {
                let action = Button::new(Kind::Ghost, label).enabled(enabled);
                out.action = button(ui, styles, None, Id::new("action"), action);
            }
            if shell.back {
                let back = Button::new(Kind::Ghost, "Back to app");
                out.back = button(ui, styles, None, Id::new("back"), back);
            }
        });
        if let Some(description) = shell.description {
            words(
                ui,
                Id::new("description"),
                description,
                &typed(styles, Type::UI, role::TEXT_2),
                (shell.bleed, true),
            );
        }
        if let Some(notice) = shell.notice {
            words(
                ui,
                Id::new("notice"),
                notice,
                &typed(styles, Type::LABEL, role::TEXT_2),
                (shell.bleed, true),
            );
        }
    });
}

/// The page: the side column (`side`, declared only when the shell has
/// one), and beside it the column with the title, "Back to app", the
/// description and the page's body (`body`, its blocks 24 apart), which
/// scroll together, and the footer (`footer`), which stays.
///
/// The parts share `cx`, which they get by turns: the page's state, to
/// read in one and write in another.
pub fn page<C>(
    ui: &mut Ui,
    styles: &Styles,
    shell: &Shell,
    cx: &mut C,
    parts: (
        impl FnOnce(&mut Ui, &mut C),
        impl FnOnce(&mut Ui, &mut C),
        impl FnOnce(&mut Ui, &mut C),
    ),
) -> Out {
    page_flow(ui, styles, shell, cx, parts, Flow::Scrolling)
}

/// A finite page body that owns its scrolling, such as a virtual list.
/// The header and gutters are shared with the ordinary scrolling page.
pub fn viewport<C>(
    ui: &mut Ui,
    styles: &Styles,
    shell: &Shell,
    cx: &mut C,
    body: impl FnOnce(&mut Ui, &mut C),
) -> Out {
    page_flow(
        ui,
        styles,
        shell,
        cx,
        (|_, _| {}, body, |_, _| {}),
        Flow::Viewport,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Scrolling,
    Viewport,
}

#[allow(clippy::too_many_lines)]
fn page_flow<C>(
    ui: &mut Ui,
    styles: &Styles,
    shell: &Shell,
    cx: &mut C,
    parts: (
        impl FnOnce(&mut Ui, &mut C),
        impl FnOnce(&mut Ui, &mut C),
        impl FnOnce(&mut Ui, &mut C),
    ),
    flow: Flow,
) -> Out {
    let (side, body, footer) = parts;
    let mut out = Out::default();
    let scroll_id = Id::new("page-scroll").with(shell.key);
    let content_id = Id::new("page-body").with(shell.key);
    let gutter = shell.gutter();
    let style = Style::row()
        .grow()
        .fill(Paint::indexed(role::BG))
        .padding(Edges::xy(gutter, 0.0))
        .align(Align::Center, Align::Start);
    ui.container(Id::new("page"), &style, |ui| {
        if let Some(width) = shell.side {
            let column = Style::column()
                .size(Sizing::Fixed(width), Sizing::GROW)
                .padding(Edges {
                    left: 0.0,
                    right: 0.0,
                    top: page::TOP,
                    bottom: 0.0,
                });
            ui.container(Id::new("page-side"), &column, |ui| side(ui, cx));
        }
        // the gap beside the side column belongs to the scroll, so the
        // wheel turns the page over it too
        let gap = shell.side_gap();
        let main = Style::column().size(
            Sizing::grow_between(0.0, gap + column_width(shell.bleed)),
            Sizing::GROW,
        );
        ui.container(Id::new("page-main"), &main, |ui| {
            // content lies under the footer while its end is below the
            // scroll's, in the frame on screen (a node's id is scoped by
            // its parent: each is asked for where it is declared)
            let view = ui.rect(scroll_id);
            let view_id = ui.scoped(scroll_id);
            if flow == Flow::Scrolling {
                out.scrolled = ui.scroll_offset_of(scroll_id) > 0.5;
                out.scroll = Some(view_id);
            }
            let (mut content, mut content_full) = (None, view_id);
            if let Some(offset) = shell.scroll_to {
                ui.set_scroll_offset(scroll_id, offset);
            }
            let content_body = |ui: &mut Ui| {
                content = ui.rect(content_id);
                content_full = ui.scoped(content_id);
                let style = Style::column()
                    .size(
                        Sizing::GROW,
                        if flow == Flow::Viewport {
                            Sizing::GROW
                        } else {
                            Sizing::FIT
                        },
                    )
                    .padding(Edges {
                        left: gap,
                        right: 0.0,
                        top: if gutter == page::GUTTER {
                            page::TOP
                        } else {
                            space::S24
                        },
                        bottom: if flow == Flow::Viewport {
                            0.0
                        } else {
                            space::S48
                        },
                    })
                    .gap(space::S24);
                ui.container(content_id, &style, |ui| {
                    head(ui, styles, shell, &mut out);
                    body(ui, cx);
                });
            };
            if flow == Flow::Scrolling {
                let scroll = Style::column().size(Sizing::GROW, Sizing::GROW);
                ui.scroll(scroll_id, &scroll, content_body);
            } else {
                content_body(ui);
            }
            let under = flow == Flow::Scrolling
                && matches!((view, content), (Some(v), Some(c)) if Edge::under(v, c));
            if flow == Flow::Scrolling {
                out.edge = Some(Edge {
                    view: view_id,
                    content: content_full,
                    under,
                });
            }
            let foot = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges {
                    left: gap,
                    right: 0.0,
                    top: 0.0,
                    bottom: 0.0,
                });
            ui.container(Id::new("page-foot"), &foot, |ui| {
                let mut line = Style::row().size(Sizing::GROW, Sizing::Fixed(1.0));
                if under && shell.footed {
                    line = line.fill(Paint::indexed(role::LINE));
                }
                ui.container(Id::new("footer-line"), &line, |_| {});
                footer(ui, cx);
            });
        });
    });
    out
}
