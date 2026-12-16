//! The view menu: the strip's "+" opens a list of the views a session can
//! open (Files, Details, Terminal), each with its key. A row is a 28-point
//! control inside a floating surface of the `FLOAT` radius.

use ev_ui::{Anchor, Id, Role, Sizing, Style, Ui};

use super::popup::{self, Popup};
use crate::theme::{Styles, space};

/// The menu's width.
const WIDTH: f32 = 220.0;

/// One row of the menu, made when the menu opens.
pub struct Item {
    pub label: &'static str,
    /// The key as the reader sees it; empty for none.
    pub key: String,
    pub enabled: bool,
}

/// What a frame of the menu says.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// The index of the row chosen, by a click or by Return.
    pub pick: Option<usize>,
    /// A press outside, or Escape: the menu closes.
    pub dismissed: bool,
}

/// Declares the menu below the node `trigger`, its right edge on the
/// trigger's.
pub fn menu(
    ui: &mut Ui,
    styles: &Styles,
    trigger: Id,
    items: &[Item],
    cursor: &std::cell::Cell<usize>,
) -> Out {
    let mut out = Out::default();
    let float = Id::new("view-menu-float");
    // a press on the button is the button's: it closes the menu itself
    let on_button = ui
        .rect(trigger)
        .zip(ui.input().pointer)
        .is_some_and(|(rect, at)| rect.contains(at));
    if ui.pressed_outside(float) && !on_button {
        out.dismissed = true;
        return out;
    }
    let panel = Popup::MENU.panel().size(Sizing::Fixed(WIDTH), Sizing::FIT);
    // under the trigger, its right edge on the trigger's and never closer
    // than 8 to the window's: hung from the trigger by a node anchor it
    // ended on the window's edge and its border was cut off. The
    // trigger's place is the frame on screen's, as an anchor's is
    let window = ui.input().size.w;
    let Some(button) = ui.rect(trigger) else {
        ui.request_frame();
        return out;
    };
    let right = (button.x + button.w).min(window - space::S8);
    let at = Anchor::Point(ev_draw::geom::Point::new(
        right - WIDTH,
        button.y + button.h + space::S4,
    ));
    // the menu is placed by where its button was laid out: the first
    // frame of a menu that was not there knows nothing of it yet. The
    // float is looked up here, in the scope it is declared in: from
    // another scope it is never found, and the open menu asked for a
    // frame on every refresh
    let placed = ui.rect(float).is_some();
    ui.floating(float, at, &panel, |ui| {
        // the menu takes the keyboard: a node of no size that has it, so
        // that Return is not the button's under the menu
        let keys = ui.clickable(
            Id::new("keys"),
            Role::Button,
            "Open view menu",
            &Style::row().size(Sizing::Fixed(0.0), Sizing::Fixed(0.0)),
            |_, _| {},
        );
        let grabbed = *ui.state::<bool>(Id::new("grabbed"));
        if !grabbed {
            *ui.state::<bool>(Id::new("grabbed")) = true;
            ui.focus(Id::new("keys"));
        }
        let at = cursor.get();
        if keys.clicked() {
            out.pick = items.get(at).filter(|item| item.enabled).map(|_| at);
        }
        let count = items.len().max(1);
        for event in ui
            .events()
            .filter(|e| e.target == Some(keys.id()) && !e.consumed())
        {
            let ev_host::Event::Key(key) = &event.event else {
                continue;
            };
            if key.state != ev_host::KeyState::Down {
                continue;
            }
            match key.key {
                ev_host::Key::Down => cursor.set((cursor.get() + 1) % count),
                ev_host::Key::Up => cursor.set((cursor.get() + count - 1) % count),
                ev_host::Key::Escape => out.dismissed = true,
                _ => continue,
            }
            event.consume();
        }
        for (n, item) in items.iter().enumerate() {
            if row(ui, styles, n as u64, item, n == cursor.get()) {
                out.pick = Some(n);
            }
        }
    });
    if !placed {
        ui.request_frame();
    }
    out
}

fn row(ui: &mut Ui, styles: &Styles, at: u64, item: &Item, on: bool) -> bool {
    let line = popup::Item {
        aside: popup::Aside::Text(&item.key),
        enabled: item.enabled,
        cursor: on,
        ..popup::Item::new(item.label)
    };
    popup::item(ui, styles, &Popup::MENU, Id::new("item").with(at), line)
}
