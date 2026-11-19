//! The chips above the composer's box: one slim pill for each image,
//! after the old viewer's `chip` (`144c5067:crates/ev-view/src/session/
//! attaching.rs:1229`): a control tall, a 20 point thumbnail 4 in (so
//! its corner is concentric with the pill's), the name (at most 180
//! points), what the chip says (`Preparing`, `37%`, the size, or
//! `Failed`), a Retry on a failed chip, and a remove cross. A chip is a
//! static card: the quiet fill and no edge; a failed one says so in the
//! danger ink and its alert mark. The first chip starts on the box's
//! edge, 4 above it.
//!
//! The tree has no image node: the thumbnail's node is reserved here and
//! the picture is drawn from `App::paint` (`Desk::paint_chips`), dimmed
//! while the chip prepares or uploads. A chip that has no picture yet
//! shows an image mark, and a failed one an alert mark.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use crate::chrome::attach::{Attachments, State};
use crate::chrome::controls::{IconButton, icon_button};
use crate::chrome::metrics;
use crate::icons::{Icon, Mark};
use crate::theme::{height, icon, role, space};

/// A chip's height.
const HEIGHT: f32 = height::CONTROL;
/// The thumbnail's side.
pub const THUMB: f32 = height::INLINE;
/// The thumbnail's inset in the pill, on each side.
const INSET: f32 = (HEIGHT - THUMB) / 2.0;
/// The thumbnail's corner: concentric with the pill's, its radius less
/// the inset.
pub const THUMB_RADIUS: f32 = HEIGHT / 2.0 - INSET;
/// The most the name takes.
const NAME: f32 = 180.0;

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
    pub annotate: Option<u64>,
}

/// Declares the chips; `thumbs` is rebuilt for the paint pass.
// one chip's nodes, top to bottom
#[allow(clippy::too_many_lines)]
pub fn show(
    ui: &mut Ui,
    chips: &Attachments,
    editable: impl Fn(u64) -> bool,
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
        tint(role::TEXT),
        tint(role::TEXT_3),
        tint(role::DANGER),
        tint(role::TEXT_2),
    );
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: metrics::STACK_GAP,
        })
        .gap(space::S4)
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
                    left: INSET,
                    top: 0.0,
                    right: INSET,
                    bottom: 0.0,
                })
                .radius(HEIGHT / 2.0)
                .fill(Paint::indexed(role::FILL_1))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("chip").with(chip.id), &pill, |ui| {
                let thumb = Style::row()
                    .size(Sizing::Fixed(THUMB), Sizing::Fixed(THUMB))
                    .radius(THUMB_RADIUS)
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
                        size: icon::SMALL,
                        slot: if bad { role::DANGER } else { role::TEXT_3 },
                    });
                }
                ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                let text = Style::row()
                    .size(Sizing::fit(0.0, NAME), Sizing::FIT)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("name"), &text, |ui| {
                    ui.label_truncated(Id::new("n"), &chip.name, &name);
                });
                ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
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
                let free = editable(chip.id);
                if bad && chip.can_retry() && free {
                    ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                    if button(ui, marks, "retry", "Retry", Icon::RotateCw) {
                        out.retry = Some(chip.id);
                    }
                }
                if free && (chip.annotatable().is_some() || chip.state == State::Local) {
                    ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                    if button(ui, marks, "annotate", "Annotate", Icon::Pencil) {
                        out.annotate = Some(chip.id);
                    }
                }
                if free {
                    ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                    if button(ui, marks, "remove", "Remove", Icon::X) {
                        out.remove = Some(chip.id);
                    }
                }
            });
        }
    });
    out
}

/// A round inline button with an icon; true when clicked. Its corner is
/// the pill's, less the inset.
fn button(ui: &mut Ui, marks: &mut Vec<Mark>, id: &'static str, label: &str, icon: Icon) -> bool {
    let look = IconButton {
        radius: THUMB / 2.0,
        ..IconButton::INLINE
    };
    icon_button(ui, marks, Id::new(id), label, icon, look)
}
