//! The machine page: what one ev server is doing, as a full-window page
//! (`144c5067:crates/ev-view/src/machine.rs`). This is its shell: the
//! bar with "Back to app", the machine's name, and its memory, the panel
//! of the session's Details in the machine's scope. The host rows and
//! their charts, providers, activity, projects, running commands and
//! sessions are not built yet.
//!
//! Layout: a page of the design system, a centered column of 640 with 48
//! above the `display` title, sections 32 apart, 12 from a section's
//! heading to its content, helper text in `label` and `text_2`.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use super::controls::{Button, Kind, button};
use super::memory::{Panel, Place, Send};
use crate::icons::Mark;
use crate::theme::{Styles, Type, bleed, height, role, space};

/// The width of the page's column.
const COLUMN: f32 = 640.0;

/// What the page says under its Memory heading.
pub const MEMORY_HELP: &str = "Facts every session on this machine starts with.";

/// The page's state while it is open.
pub struct MachinePage {
    /// The machine, by name.
    pub machine: std::sync::Arc<str>,
    /// Its memory.
    pub memory: Panel,
}

/// What the reader did in the page in one frame.
#[derive(Default)]
pub struct Out {
    /// "Back to app".
    pub back: bool,
    /// A change of the machine's memory to send.
    pub memory: Option<Send>,
    /// The first palette mark the page declared and the node that clips
    /// the marks.
    pub marks: Option<(usize, Id)>,
}

/// Declares the page for one frame.
pub fn declare(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, page: &mut MachinePage) -> Out {
    let mut out = Out::default();
    let first = marks.len();
    let mut clip = None;
    let background = ui.theme().background;
    let root = Style::column().grow().fill(background);
    ui.container(Id::new("machine-page"), &root, |ui| {
        let bar = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
            .padding(Edges::xy(space::S24, 0.0))
            .align(Align::Start, Align::Center);
        ui.container(Id::new("machine-bar"), &bar, |ui| {
            ui.label(Id::new("title"), "Machine", &styles.control_muted, false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            out.back = button(
                ui,
                styles,
                None,
                Id::new("machine-back"),
                Button::new(Kind::Ghost, "Back to app"),
            );
        });
        let scroll = Style::column()
            .size(Sizing::GROW, Sizing::GROW)
            .padding(Edges {
                left: space::S48,
                right: space::S48,
                top: space::S48,
                bottom: space::S48,
            })
            .align(Align::Start, Align::Center);
        // the node that clips the icons, in the scope it is declared in
        clip = Some(ui.scoped(Id::new("machine-scroll")));
        ui.scroll(Id::new("machine-scroll"), &scroll, |ui| {
            let column = Style::column()
                .size(
                    Sizing::grow_between(0.0, COLUMN + 2.0 * bleed::CHROME),
                    Sizing::FIT,
                )
                .gap(space::S32);
            ui.container(Id::new("machine-column"), &column, |ui| {
                let display = role_style(styles, Type::DISPLAY);
                padded(ui, Id::new("name"), |ui| {
                    ui.label(Id::new("t"), &page.machine, &display, false);
                });
                memory(ui, styles, marks, page, &mut out);
            });
        });
    });
    out.marks = clip.map(|clip| (first, clip));
    out
}

/// A role of weight 600 (`display`, `title`) in the text ink, on the
/// window's semibold font.
fn role_style(styles: &Styles, role_type: Type) -> TextStyle {
    TextStyle {
        size: role_type.size,
        line_height: role_type.line,
        paint: Paint::indexed(role::TEXT),
        ..styles.ui_strong
    }
}

/// A row on the column's text edge: the panel's rows hang their fill
/// [`bleed::CHROME`] out of it, so the column is that much wider.
fn padded(ui: &mut Ui, id: Id, children: impl FnOnce(&mut Ui)) {
    let style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::CHROME, 0.0));
    ui.container(id, &style, children);
}

/// The Memory section: its heading, what it holds, and the panel.
fn memory(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut MachinePage,
    out: &mut Out,
) {
    let section = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12);
    ui.container(Id::new("memory"), &section, |ui| {
        let head = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4);
        ui.container(Id::new("head"), &head, |ui| {
            let title = role_style(styles, Type::TITLE);
            padded(ui, Id::new("title"), |ui| {
                ui.label(Id::new("t"), "Memory", &title, false);
            });
            padded(ui, Id::new("help"), |ui| {
                ui.label(Id::new("t"), MEMORY_HELP, &styles.label, true);
            });
        });
        let place = Place {
            session: false,
            scope: "this machine",
        };
        out.memory = super::memory::show(ui, styles, marks, &mut page.memory, &place).send;
    });
}
