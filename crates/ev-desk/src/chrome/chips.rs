//! The chips above the composer's box: one slim pill for each image,
//! after the old viewer's `chip` (`144c5067:crates/ev-view/src/session/
//! attaching.rs:1229`): a control tall, a 20 point thumbnail 4 in (so
//! its corner is concentric with the pill's), the name (at most 180
//! points), what the chip says (`Preparing`, `37%`, the size, or
//! `Failed`), a Retry on a failed chip, and a remove cross. On editable
//! images the body opens the canvas. Ready session images also have a Preview
//! button. Edit, Preview and Remove share the pill as sibling controls. The first chip starts on the box's edge, 4 above it.
//!
//! The tree has no image node: the thumbnail's node is reserved here and
//! the picture is drawn from `App::paint` (`Desk::paint_chips`), dimmed
//! while the chip prepares or uploads. A chip that has no picture yet
//! shows an image mark, and a failed one an alert mark.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_host::Cursor;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::chrome::attach::{Attachments, State};
use crate::chrome::controls::{IconButton, icon_button};
use crate::chrome::metrics;
use crate::icons::{self, Icon, Mark};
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

/// A preview button bound to the chip version it presented.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreviewButton {
    pub node: Id,
    pub chip: u64,
    pub ticket: u64,
}

/// What the reader did to the chips.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Out {
    pub retry: Option<u64>,
    pub remove: Option<u64>,
    pub annotate: Option<u64>,
    pub preview: Option<(u64, u64)>,
}

/// Declares the chips; `thumbs` is rebuilt for the paint pass.
// one chip's nodes, top to bottom
#[allow(clippy::too_many_lines)]
pub(crate) fn show(
    ui: &mut Ui,
    chips: &Attachments,
    editable: impl Fn(u64) -> bool,
    mut previews: Option<&mut Vec<PreviewButton>>,
    thumbs: &mut Vec<Thumb>,
    marks: &mut Vec<Mark>,
) -> Out {
    thumbs.clear();
    if let Some(buttons) = previews.as_mut() {
        buttons.clear();
    }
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
                .radius(HEIGHT / 2.0)
                .fill(Paint::indexed(role::FILL_1))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("chip").with(chip.id), &pill, |ui| {
                let free = editable(chip.id);
                let edit = free && (chip.annotatable().is_some() || chip.state == State::Local);
                let body = Style::row()
                    .size(Sizing::FIT, Sizing::Fixed(HEIGHT))
                    .padding(Edges::xy(INSET, 0.0))
                    .radius(HEIGHT / 2.0)
                    .align(Align::Start, Align::Center);
                let mut contents = |ui: &mut Ui| {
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
                    if edit {
                        ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                        let pencil = Style::row()
                            .size(Sizing::Fixed(THUMB), Sizing::Fixed(THUMB))
                            .align(Align::Center, Align::Center);
                        ui.container(Id::new("pencil"), &pencil, |ui| {
                            icons::declare(
                                ui,
                                marks,
                                Id::new("icon"),
                                Icon::Pencil,
                                icon::SMALL,
                                role::TEXT_2,
                            );
                        });
                    }
                };
                if edit {
                    // a press on an older image revision must not open its replacement
                    if ui
                        .clickable(
                            Id::new("edit").with(chip.ticket()),
                            Role::Button,
                            &chip.edit_label,
                            &body.cursor(Cursor::PointingHand),
                            |ui, _| contents(ui),
                        )
                        .clicked()
                    {
                        out.annotate = Some(chip.id);
                    }
                } else {
                    ui.container(Id::new("body"), &body, contents);
                }
                if free
                    && chip.annotatable().is_some()
                    && let Some(buttons) = previews.as_mut()
                {
                    let ticket = chip.ticket();
                    let id = Id::new("preview").with(ticket);
                    buttons.push(PreviewButton {
                        node: ui.scoped(id),
                        chip: chip.id,
                        ticket,
                    });
                    if icon_button(
                        ui,
                        marks,
                        id,
                        "Preview image",
                        Icon::Search,
                        IconButton {
                            radius: THUMB_RADIUS,
                            ..IconButton::INLINE
                        },
                    ) {
                        out.preview = Some((chip.id, ticket));
                    }
                }
                if bad && chip.can_retry() && free {
                    let look = IconButton {
                        radius: THUMB_RADIUS,
                        ..IconButton::INLINE
                    };
                    if icon_button(ui, marks, Id::new("retry"), "Retry", Icon::RotateCw, look) {
                        out.retry = Some(chip.id);
                    }
                    ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                }
                if free && remove_button(ui, marks) {
                    out.remove = Some(chip.id);
                }
            });
        }
    });
    out
}

fn remove_button(ui: &mut Ui, marks: &mut Vec<Mark>) -> bool {
    let target = Style::row()
        .size(Sizing::Fixed(THUMB + INSET), Sizing::Fixed(HEIGHT))
        .padding(Edges {
            right: INSET,
            ..Edges::xy(0.0, 0.0)
        })
        .radius(HEIGHT / 2.0)
        .align(Align::Center, Align::Center);
    ui.clickable(
        Id::new("remove"),
        Role::Button,
        "Remove",
        &target,
        |ui, _| {
            icons::declare(
                ui,
                marks,
                Id::new("icon"),
                Icon::X,
                icon::SMALL,
                role::TEXT_2,
            );
        },
    )
    .clicked()
}
