//! The view menu: the strip's "+" opens a list of the views a session can
//! open (Files, Details, Terminal), each with its key. A row is a 28-point
//! control inside a floating surface of the `FLOAT` radius.

use ev_draw::color::Paint;
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use crate::theme::{Styles, height, radius, role, space};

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
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let panel = Style::column()
        .size(Sizing::Fixed(WIDTH), Sizing::FIT)
        .fill(raised)
        .border(1.0, border)
        .radius(radius::FLOAT)
        // optical: 6 inside a 12 surface keeps the rows' corners concentric
        .padding(Edges::all(6.0));
    let at = Anchor::Node {
        id: trigger,
        side: Side::Below,
        align: Align::End,
        offset: ev_draw::geom::Point::new(-space::S8, space::S4),
    };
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
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if on {
        // the keyboard's row: the fill the other menus show it with
        style = style.fill(ui.theme().row_focus);
    }
    let text = if item.enabled {
        styles.control
    } else {
        ev_draw::text::TextStyle {
            paint: Paint::indexed(role::TEXT_3),
            ..styles.control
        }
    };
    let draw = |ui: &mut Ui| {
        ui.label(Id::new("l"), item.label, &text, false);
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        if !item.key.is_empty() {
            ui.label(Id::new("k"), &item.key, &styles.faint, false);
        }
    };
    let id = Id::new("item").with(at);
    if item.enabled {
        ui.clickable(id, Role::MenuItem, item.label, &style, |ui, _| draw(ui))
            .clicked()
    } else {
        ui.group(id, Role::MenuItem, item.label, &style, draw);
        false
    }
}
