//! The Plan line above the message box (`docs/ev-view/planning.md`,
//! "Draft and review"): a state label, then the draft's path (a link to
//! the file) or a note about it, the "Plan changed" note, the button
//! that implements a ready plan, and the refresh icon "Recheck plan".
//!
//! `144c5067:crates/ev-view/src/session/planning.rs:221` is the old
//! line. Everything it shows is borrowed from the snapshot and from
//! constants, so a steady frame formats nothing.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::icons::{Icon, Mark};
use crate::theme::{role, slots};

/// What the line says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View<'a> {
    /// The state: "Plan mode", "Plan ready" or "Plan".
    pub label: &'a str,
    /// The label is in the planning color (the mode is on or the plan is
    /// ready), not the faint ink of a mode that is off.
    pub lit: bool,
    /// The draft's path, once the file is known to exist.
    pub path: Option<&'a str>,
    /// What stands in the path's place while the file is not known:
    /// "Plan draft not created yet", "Plan draft check failed", ...
    pub note: &'a str,
    /// The file changed after the model presented it.
    pub changed: bool,
    /// The implement button's label, when it shows.
    pub implement: Option<&'a str>,
}

/// What the reader did to the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Open the draft in a file tab.
    Open,
    /// Implement the ready plan, or send the same request again.
    Implement,
    /// Read the draft again.
    Recheck,
}

/// The line's tooltip-less name of its refresh control.
pub const RECHECK: &str = "Recheck plan";

/// Declares the line and returns what the reader did.
pub fn show(ui: &mut Ui, view: &View, marks: &mut Vec<Mark>) -> Option<Act> {
    let caption = ui.theme().caption;
    let ink = |slot| TextStyle {
        paint: Paint::indexed(slot),
        ..caption
    };
    let mut act = None;
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: 8.0,
            top: 0.0,
            right: 8.0,
            bottom: 4.0,
        })
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("plan-line"), &row, |ui| {
        let label = ink(if view.lit {
            role::MODE_PLAN
        } else {
            slots::FAINT
        });
        ui.label(Id::new("plan-state"), view.label, &label, false);
        if let Some(path) = view.path {
            let blue = TextStyle {
                paint: Paint::indexed(slots::LINK),
                ..caption
            };
            let r = ui.clickable(
                Id::new("plan-path"),
                Role::Button,
                path,
                &Style::row()
                    .size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT)
                    .padding(Edges::xy(0.0, 4.0)),
                |ui, _| {
                    ui.label(Id::new("l"), path, &blue, true);
                },
            );
            if r.clicked() {
                act = Some(Act::Open);
            }
        } else {
            let room = Style::row().size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT);
            ui.container(Id::new("plan-room"), &room, |ui| {
                ui.label(Id::new("plan-note"), view.note, &ink(slots::FAINT), true);
            });
        }
        if view.changed {
            let note = "Plan changed; review and present it again";
            // second ink: the old viewer's muted. Amber means "this waits for
            // you" and nothing else
            ui.label(Id::new("plan-changed"), note, &ink(role::TEXT_2), false);
        }
        if let Some(label) = view.implement {
            let style = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(24.0))
                .padding(Edges::xy(10.0, 0.0))
                .radius(12.0)
                .border(1.0, Paint::indexed(role::MODE_PLAN))
                .align(Align::Center, Align::Center);
            let r = ui.clickable(
                Id::new("plan-implement"),
                Role::Button,
                label,
                &style,
                |ui, _| {
                    ui.label(Id::new("l"), label, &ink(role::MODE_PLAN), false);
                },
            );
            if r.clicked() {
                act = Some(Act::Implement);
            }
        }
        let button = Style::row()
            .size(Sizing::Fixed(24.0), Sizing::Fixed(24.0))
            .radius(6.0)
            .align(Align::Center, Align::Center);
        let r = ui.clickable(
            Id::new("plan-recheck"),
            Role::Button,
            RECHECK,
            &button,
            |ui, _| {
                marks.push(Mark {
                    id: ui.scoped(Id::new("icon")),
                    icon: Icon::RotateCw,
                    size: 14.0,
                    slot: slots::FAINT,
                });
                let at = Style::row().size(Sizing::Fixed(14.0), Sizing::Fixed(14.0));
                ui.container(Id::new("icon"), &at, |_| {});
            },
        );
        if r.clicked() {
            act = Some(Act::Recheck);
        }
    });
    act
}
