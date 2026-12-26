//! The context menu of a tab: a right click opens it at the pointer. Its
//! first lines are the tab's full title and where it is (project and
//! machine), which a cut label cannot say; they are not controls. File tabs
//! can copy their absolute path before the Close Tab row.

use ev_draw::geom::Point;
use ev_ui::{Anchor, Edges, Id, Sizing, Style, Ui};

use super::popup::{self, Item, Popup};
use crate::panes::Resource;
use crate::theme::{Styles, space};

/// A tab's menu, while it is open.
pub struct TabMenu {
    pub title: String,
    /// "project - machine", or the machine alone.
    pub place: String,
    pub copy_path: CopyPath,
    pub(crate) assistant: Option<crate::named_assistants::Identity>,
    pub target: Resource,
    pub at: Point,
}

pub enum CopyPath {
    NotFile,
    Unavailable,
    Available(String),
}

/// What a frame of the menu says.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// Copy Absolute Path was chosen at this input order.
    pub copy: Option<usize>,
    pub(crate) assistant_details: bool,
    /// Close Tab was chosen.
    pub close: bool,
    /// A press outside: the menu closes.
    pub dismissed: bool,
}

const WIDTH: f32 = 260.0;

/// Declares the menu at the pointer.
pub fn menu(ui: &mut Ui, styles: &Styles, state: &TabMenu) -> Out {
    let mut out = Out::default();
    let float = Id::new("tab-menu");
    if ui.pressed_outside(float) {
        out.dismissed = true;
        return out;
    }
    let popup = Popup::MENU;
    let panel = popup.panel().size(Sizing::Fixed(WIDTH), Sizing::FIT);
    let focused = ui.focused();
    ui.floating(float, Anchor::Point(state.at), &panel, |ui| {
        // the head: the title and the place on the rows' text edge
        let head = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(popup.inset, space::S4))
            .gap(space::S2);
        ui.container(Id::new("head"), &head, |ui| {
            ui.label_truncated(Id::new("title"), &state.title, &styles.ui);
            ui.label_truncated(Id::new("place"), &state.place, &styles.caption);
        });
        popup.rule(ui, Id::new("rule"));
        if !matches!(state.copy_path, CopyPath::NotFile) {
            let id = Id::new("copy-path");
            let mut item = Item::new("Copy Absolute Path");
            if matches!(state.copy_path, CopyPath::Unavailable) {
                item.enabled = false;
                item.aside = "No absolute root";
            }
            let enabled = item.enabled;
            if popup::item(ui, styles, &popup, id, item) {
                out.copy = ui.last_click_order(ui.scoped(id));
            }
            // copying is a pointer action, not a change of keyboard owner
            if enabled && let Some(node) = focused {
                ui.pointer_focus(id, node);
            }
        }
        if state.assistant.is_some() {
            out.assistant_details = popup::item(
                ui,
                styles,
                &popup,
                Id::new("assistant-details"),
                Item::new("Assistant details"),
            );
        }
        out.close = popup::item(ui, styles, &popup, Id::new("close"), Item::new("Close Tab"));
    });
    out
}
