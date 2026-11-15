//! The chips above the composer's box: one slim pill for each image,
//! after the old viewer's `chip` (`144c5067:crates/ev-view/src/session/
//! attaching.rs:1229`): 28 points tall, a 20 point thumbnail, the name
//! (at most 180 points), what the chip says (`Preparing`, `37%`, the size,
//! or `Failed`), a Retry on a failed chip, and a remove cross.
//!
//! The tree has no image node: the thumbnail's node is reserved here and
//! the picture is drawn from `App::paint` (`Desk::paint_chips`), dimmed
//! while the chip prepares or uploads. A chip that has no picture yet
//! shows an image mark, and a failed one an alert mark.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::chrome::attach::{Attachments, State};
use crate::icons::{Icon, Mark};
use crate::theme::slots;

/// A chip's height.
const HEIGHT: f32 = 28.0;
/// The thumbnail's side.
pub const THUMB: f32 = 20.0;
/// The most the name takes.
const NAME: f32 = 180.0;
/// The buttons' side.
const BUTTON: f32 = 18.0;

/// A thumbnail to draw: its node, its chip, and whether it is dimmed.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Thumb {
    pub node: Id,
    pub chip: u64,
    pub dim: bool,
}

/// What the reader did to the chips.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Out {
    pub retry: Option<u64>,
    pub remove: Option<u64>,
}

/// Declares the chips; `thumbs` is rebuilt for the paint pass.
// one chip's nodes, top to bottom
#[allow(clippy::too_many_lines)]
pub fn show(
    ui: &mut Ui,
    chips: &Attachments,
    locked: &[u64],
    thumbs: &mut Vec<Thumb>,
    marks: &mut Vec<Mark>,
) -> Out {
    thumbs.clear();
    let mut out = Out::default();
    if chips.is_empty() {
        return out;
    }
    let t = ui.theme();
    let caption = t.caption;
    let tint = |slot: u8| TextStyle {
        paint: Paint::indexed(slot),
        ..caption
    };
    let (name, faint, failed, busy) = (
        tint(ev_ui::slot::TEXT),
        tint(slots::FAINT),
        tint(slots::FAILED),
        tint(ev_ui::slot::TEXT_DIM),
    );
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: 8.0,
            top: 0.0,
            right: 8.0,
            bottom: 6.0,
        })
        .gap(6.0)
        .align(Align::Start, Align::Center)
        .clip();
    ui.container(Id::new("chips"), &row, |ui| {
        for chip in chips.chips() {
            let bad = matches!(chip.state, State::Failed(_));
            let dim = matches!(
                chip.state,
                State::Checking | State::Preparing | State::Uploading(_)
            );
            let pill = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(HEIGHT))
                .padding(Edges {
                    left: 4.0,
                    top: 0.0,
                    right: 6.0,
                    bottom: 0.0,
                })
                .radius(HEIGHT / 2.0)
                .fill(Paint::indexed(ev_ui::slot::RAISED))
                .border(
                    1.0,
                    Paint::indexed(if bad {
                        slots::FAILED
                    } else {
                        ev_ui::slot::BORDER
                    }),
                )
                .align(Align::Start, Align::Center);
            ui.container(Id::new("chip").with(chip.id), &pill, |ui| {
                let thumb = Style::row()
                    .size(Sizing::Fixed(THUMB), Sizing::Fixed(THUMB))
                    .radius(5.0)
                    .align(Align::Center, Align::Center);
                let node = ui.scoped(Id::new("thumb"));
                ui.container(Id::new("thumb"), &thumb, |_| {});
                if chip.icon && !bad {
                    thumbs.push(Thumb {
                        node,
                        chip: chip.id,
                        dim,
                    });
                } else {
                    marks.push(Mark {
                        id: node,
                        icon: if bad { Icon::CircleAlert } else { Icon::Image },
                        size: 12.0,
                        slot: if bad { slots::FAILED } else { slots::FAINT },
                    });
                }
                ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
                let text = Style::row()
                    .size(Sizing::fit(0.0, NAME), Sizing::FIT)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("name"), &text, |ui| {
                    ui.label_truncated(Id::new("n"), &chip.name, &name);
                });
                ui.spacer(Sizing::Fixed(6.0), Sizing::Fixed(1.0));
                let style = if bad {
                    &failed
                } else if dim {
                    &busy
                } else {
                    &faint
                };
                ui.label(Id::new("detail"), &chip.detail, style, false);
                // a chip of a send in flight stays as it is; one whose file
                // is gone has nothing to try again
                let free = !locked.contains(&chip.id);
                if bad && chip.can_retry() && free {
                    ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
                    if button(ui, marks, "retry", "Retry", Icon::RotateCw) {
                        out.retry = Some(chip.id);
                    }
                }
                if free {
                    ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
                    if button(ui, marks, "remove", "Remove", Icon::X) {
                        out.remove = Some(chip.id);
                    }
                }
            });
        }
    });
    out
}

/// A round button with an icon; true when clicked.
fn button(ui: &mut Ui, marks: &mut Vec<Mark>, id: &'static str, label: &str, icon: Icon) -> bool {
    let style = Style::row()
        .size(Sizing::Fixed(BUTTON), Sizing::Fixed(BUTTON))
        .radius(BUTTON / 2.0)
        .align(Align::Center, Align::Center);
    ui.clickable(Id::new(id), Role::Button, label, &style, |ui, _| {
        let at = Style::row().size(Sizing::Fixed(11.0), Sizing::Fixed(11.0));
        marks.push(Mark {
            id: ui.scoped(Id::new("mark")),
            icon,
            size: 11.0,
            slot: ev_ui::slot::TEXT_DIM,
        });
        ui.container(Id::new("mark"), &at, |_| {});
    })
    .clicked()
}
