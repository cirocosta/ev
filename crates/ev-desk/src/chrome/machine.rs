//! The machine page: what one ev server is doing, as a full-window page
//! (`144c5067:crates/ev-view/src/machine.rs`), on the page shell
//! ([`super::page_shell`]): the machine's name as the page's title, "Back
//! to app" on its row, and its memory, the panel of the session's Details
//! in the machine's scope. The host rows and their charts, providers,
//! activity, projects, running commands and sessions are not built yet.
//!
//! The column's words sit one chrome bleed in: the memory panel's rows
//! hang their fill that far out of them.

use ev_ui::{Id, Ui};

use super::memory::{Panel, Place, Send};
use super::page_shell::{self, Shell};
use crate::icons::Mark;
use crate::theme::{Styles, Type, bleed, role};

/// What the page says under its Memory heading.
pub const MEMORY_HELP: &str = "Facts every session on this machine starts with.";

/// The page's state while it is open.
pub struct MachinePage {
    /// The machine, by name.
    pub machine: std::sync::Arc<str>,
    /// Its memory.
    pub memory: Panel,
    /// The page was scrolled in its last frame: the strip, declared
    /// before it, shows its scroll edge. Layout only.
    pub scrolled: bool,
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
    /// The page is scrolled.
    pub scrolled: bool,
}

/// Declares the page for one frame, `width` wide (the window's less the
/// sidebar's).
pub fn declare(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut MachinePage,
    width: f32,
) -> Out {
    let mut out = Out::default();
    let first = marks.len();
    let machine = std::sync::Arc::clone(&page.machine);
    let shell = Shell {
        title: &machine,
        description: None,
        bleed: bleed::CHROME,
        side: None,
        key: 0,
        scroll_to: None,
        footed: false,
        width,
    };
    let shown = page_shell::page(
        ui,
        styles,
        &shell,
        &mut (marks, page, &mut out),
        (
            |_: &mut Ui, _: &mut (&mut Vec<Mark>, &mut MachinePage, &mut Out)| {},
            |ui: &mut Ui, (marks, page, out): &mut (&mut Vec<Mark>, &mut MachinePage, &mut Out)| {
                memory(ui, styles, marks, page, out);
            },
            |_: &mut Ui, _: &mut (&mut Vec<Mark>, &mut MachinePage, &mut Out)| {},
        ),
    );
    out.back = shown.back;
    out.scrolled = shown.scrolled;
    out.marks = shown.scroll.map(|clip| (first, clip));
    out
}

/// The Memory section: its heading, what it holds, and the panel.
fn memory(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut MachinePage,
    out: &mut Out,
) {
    let edge = (bleed::CHROME, true);
    page_shell::section(ui, styles, ("memory", bleed::CHROME), "Memory", |ui| {
        page_shell::words(
            ui,
            Id::new("help"),
            MEMORY_HELP,
            &page_shell::typed(styles, Type::LABEL, role::TEXT_2),
            edge,
        );
        let place = Place {
            session: false,
            scope: "this machine",
        };
        out.memory = super::memory::show(ui, styles, marks, &mut page.memory, &place).send;
    });
}
