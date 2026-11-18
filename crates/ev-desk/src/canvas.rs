//! The composer's blank drawing sheet. Preview and export use the same
//! image-space arrow geometry.

use ev_draw::arena::Arena;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_host::{Cursor, Pointer, PointerKind};
use ev_live::{Image, SessionKey};
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::popup::Popup;
use crate::pane_ops::Origin;
use crate::theme::{Styles, role, space};

const WIDTH: u16 = 1024;
const HEIGHT: u16 = 640;
const MAX_ARROWS: usize = 256;
const STROKE: f32 = 5.0;
const INK: Rgba = Rgba::new(239, 68, 68, 255);
const PAPER: Paint = Paint::Literal(Rgba::new(255, 255, 255, 255));
const SHEET: Id = Id::new("drawing-sheet");
const MODAL: Id = Id::new("drawing");

#[derive(Clone, Copy)]
pub(crate) struct Arrow {
    from: Point,
    to: Point,
}

impl Arrow {
    fn segments(self) -> Option<[(Point, Point); 3]> {
        let dx = self.to.x - self.from.x;
        let dy = self.to.y - self.from.y;
        let length = dx.hypot(dy);
        if length < STROKE || !length.is_finite() {
            return None;
        }
        let (ux, uy) = (dx / length, dy / length);
        let head = (length * 0.35).min(STROKE * 4.0);
        let (back, side) = (head * 0.866_025_4, head * 0.5);
        let wing = |sign| {
            Point::new(
                self.to.x - ux * back - sign * uy * side,
                self.to.y - uy * back + sign * ux * side,
            )
        };
        Some([
            (self.from, self.to),
            (self.to, wing(1.0)),
            (self.to, wing(-1.0)),
        ])
    }

    fn instances(self, scale: f32) -> impl Iterator<Item = Instance> {
        let scaled = move |p: Point| Point::new(p.x * scale, p.y * scale);
        self.segments()
            .into_iter()
            .flatten()
            .map(move |(from, to)| {
                Instance::segment(scaled(from), scaled(to), STROKE * scale, INK.into())
            })
    }
}

/// Makes the PNG on the Hub's worker. The display's fit does not affect it.
pub(crate) fn export(arrows: &[Arrow]) -> Result<Image, String> {
    use tiny_skia::{Color, LineCap, PathBuilder, Pixmap, Stroke, Transform};

    let mut paper = Pixmap::new(u32::from(WIDTH), u32::from(HEIGHT))
        .ok_or_else(|| "Could not create the drawing".to_owned())?;
    paper.fill(Color::WHITE);
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(INK.r, INK.g, INK.b, INK.a);
    let stroke = Stroke {
        width: STROKE,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    for arrow in arrows {
        let Some(segments) = arrow.segments() else {
            continue;
        };
        let mut path = PathBuilder::new();
        for (from, to) in segments {
            path.move_to(from.x, from.y);
            path.line_to(to.x, to.y);
        }
        if let Some(path) = path.finish() {
            paper.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
    let bytes = paper
        .encode_png()
        .map_err(|error| format!("Could not encode the drawing: {error}"))?;
    Ok(Image {
        name: "Drawing.png".into(),
        mime: "image/png".into(),
        bytes: bytes.into(),
    })
}

#[derive(Default)]
pub(crate) enum Save {
    #[default]
    Idle,
    Exporting,
    Uploading(Image),
    Failed {
        why: String,
        image: Option<Image>,
    },
}

impl Save {
    pub(crate) fn busy(&self) -> bool {
        matches!(self, Self::Exporting | Self::Uploading(_))
    }
}

pub(crate) enum Action {
    Undo,
    Apply,
}

pub(crate) struct Canvas {
    pub origin: Origin,
    pub key: SessionKey,
    pub ticket: u64,
    pub save: Save,
    pub arrows: Vec<Arrow>,
    pub cancel: bool,
    cancel_button: Option<Id>,
    live: Option<Arrow>,
    motion_pending: bool,
    sheet: Option<Id>,
    float: Option<Id>,
    shown: Option<Rect>,
    settled: Option<(u32, Chunk)>,
}

impl Canvas {
    pub(crate) fn new(origin: Origin, key: SessionKey, ticket: u64) -> Self {
        Self {
            origin,
            key,
            ticket,
            save: Save::Idle,
            arrows: Vec::new(),
            cancel: false,
            cancel_button: None,
            live: None,
            motion_pending: false,
            sheet: None,
            float: None,
            shown: None,
            settled: None,
        }
    }

    pub(crate) fn cancel_stroke(&mut self) -> bool {
        self.motion_pending = false;
        self.live.take().is_some()
    }

    pub(crate) fn cancelled(&self, ui: &Ui) -> bool {
        self.cancel
            || self
                .cancel_button
                .is_some_and(|id| ui.response_full(id).clicked())
    }

    pub(crate) fn undo(&mut self) -> bool {
        if self.save.busy() || self.live.is_some() || self.arrows.pop().is_none() {
            return false;
        }
        self.changed();
        true
    }

    pub(crate) fn can_apply(&self) -> bool {
        !self.save.busy() && self.live.is_none() && !self.arrows.is_empty()
    }

    fn changed(&mut self) {
        self.settled = None;
        self.save = Save::Idle;
    }

    /// The sheet owns the drag from the first accepted press to release.
    pub(crate) fn pointer(&mut self, target: Option<Id>, p: &Pointer) -> bool {
        let Some(rect) = self.shown else { return false };
        let local = Point::new(p.position.0, p.position.1);
        let to = Point::new(
            ((local.x - rect.x) / rect.w).clamp(0.0, 1.0) * f32::from(WIDTH),
            ((local.y - rect.y) / rect.h).clamp(0.0, 1.0) * f32::from(HEIGHT),
        );
        match p.kind {
            PointerKind::Down => {
                self.cancel_stroke();
                if target.is_none() || target != self.sheet || !rect.contains(local) {
                    return false;
                }
                if !self.save.busy() && self.arrows.len() < MAX_ARROWS {
                    self.live = Some(Arrow { from: to, to });
                }
            }
            PointerKind::Moved => {
                let Some(arrow) = &mut self.live else {
                    return false;
                };
                self.motion_pending |= arrow.to != to;
                arrow.to = to;
            }
            PointerKind::Up => {
                self.motion_pending = false;
                let Some(mut arrow) = self.live.take() else {
                    return false;
                };
                arrow.to = to;
                if arrow.segments().is_some() {
                    self.arrows.push(arrow);
                    self.changed();
                }
            }
            PointerKind::Entered | PointerKind::Left => return false,
        }
        true
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui, styles: &Styles) -> Option<Action> {
        let size = ui.input().size;
        let padding = space::S16;
        let room_w = (size.w - 4.0 * padding).max(1.0);
        let room_h = (size.h - 10.0 * padding).max(1.0);
        let fit = (room_w / f32::from(WIDTH))
            .min(room_h / f32::from(HEIGHT))
            .min(1.0);
        let paper = Size::new(f32::from(WIDTH) * fit, f32::from(HEIGHT) * fit);
        let cover = Style::column()
            .size(Sizing::Fixed(size.w), Sizing::Fixed(size.h))
            .align(Align::Center, Align::Center)
            .fill(Rgba::new(0, 0, 0, 184));
        self.float = Some(ui.scoped(MODAL));
        let mut action = None;
        ui.modal(
            MODAL,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &cover,
            |ui| {
                let panel = Popup::PALETTE
                    .panel()
                    .size(Sizing::Fixed(paper.w + 2.0 * padding), Sizing::FIT)
                    .padding(Edges::all(padding))
                    .gap(space::S12);
                ui.container(Id::new("panel"), &panel, |ui| {
                    ui.label(Id::new("title"), "Draw", &styles.row_title_new, false);
                    let mut sheet = Style::column()
                        .size(Sizing::Fixed(paper.w), Sizing::Fixed(paper.h))
                        .align(Align::Center, Align::Center)
                        .fill(PAPER)
                        .border(1.0, Paint::indexed(role::LINE));
                    if !self.save.busy() && self.arrows.len() < MAX_ARROWS {
                        sheet = sheet.cursor(Cursor::Crosshair);
                    }
                    self.sheet = Some(
                        ui.control(SHEET, Role::Group, "Drawing surface", &sheet, |ui, _| {
                            if self.arrows.is_empty() && self.live.is_none() {
                                let hint = ev_draw::text::TextStyle {
                                    paint: Rgba::new(92, 89, 82, 255).into(),
                                    ..styles.label
                                };
                                ui.label(Id::new("hint"), "Drag to draw an arrow", &hint, false);
                            }
                        })
                        .id(),
                    );
                    let status = match &self.save {
                        Save::Exporting => Some(("Preparing drawing…", role::TEXT_2)),
                        Save::Uploading(_) => Some(("Uploading drawing…", role::TEXT_2)),
                        Save::Failed { why, .. } => Some((why.as_str(), role::DANGER)),
                        Save::Idle if self.arrows.len() == MAX_ARROWS => {
                            Some(("Undo an arrow to draw another", role::TEXT_2))
                        }
                        Save::Idle => None,
                    };
                    if let Some((text, ink)) = status {
                        let style = ev_draw::text::TextStyle {
                            paint: Paint::indexed(ink),
                            ..styles.label
                        };
                        ui.label(Id::new("status"), text, &style, true);
                    }
                    action = self.actions(ui, styles);
                });
            },
        );
        action
    }

    fn actions(&mut self, ui: &mut Ui, styles: &Styles) -> Option<Action> {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::End, Align::Center);
        let mut action = None;
        ui.container(Id::new("actions"), &row, |ui| {
            let can_edit = self.can_apply();
            if button(
                ui,
                styles,
                None,
                Id::new("undo"),
                Button::new(Kind::Secondary, "Undo").enabled(can_edit),
            ) {
                action = Some(Action::Undo);
            }
            if self.cancel_button.is_none() {
                ui.focus(Id::new("cancel"));
            }
            self.cancel_button = Some(ui.scoped(Id::new("cancel")));
            button(
                ui,
                styles,
                None,
                Id::new("cancel"),
                Button::new(Kind::Secondary, "Cancel"),
            );
            let label = if matches!(self.save, Save::Failed { .. }) {
                "Retry"
            } else {
                "Attach drawing"
            };
            if button(
                ui,
                styles,
                None,
                Id::new("attach"),
                Button::new(Kind::Primary, label).enabled(can_edit),
            ) {
                action = Some(Action::Apply);
            }
        });
        action
    }

    pub(crate) fn paint(&mut self, cx: &mut PaintCx, float: Id, arena: &Arena) {
        if self.float != Some(float) {
            return;
        }
        let shown = self.sheet.and_then(|sheet| cx.rect(sheet));
        if self.shown != shown && self.cancel_stroke() {
            cx.request_frame();
        }
        self.shown = shown;
        let motion = std::mem::take(&mut self.motion_pending);
        let Some((rect, clip)) = self.shown.zip(self.sheet.and_then(|sheet| cx.clip(sheet))) else {
            return;
        };
        let clip = rect.intersect(clip);
        if clip.is_empty() {
            return;
        }
        let fit = rect.w / f32::from(WIDTH);
        let slot = cx
            .frame()
            .slot(Slot::new(Point::new(rect.x, rect.y), clip, 1.0));
        if !self.arrows.is_empty() {
            if self
                .settled
                .as_ref()
                .is_none_or(|(key, _)| *key != fit.to_bits())
            {
                let mut builder = ChunkBuilder::new();
                for arrow in &self.arrows {
                    for instance in arrow.instances(fit) {
                        builder.fore(instance);
                    }
                }
                self.settled = Some((
                    fit.to_bits(),
                    builder.finish(Size::new(rect.w, rect.h), arena),
                ));
            }
            if let Some((_, chunk)) = &self.settled {
                cx.frame().draw(chunk, slot);
            }
        }
        if let Some(arrow) = self.live {
            for instance in arrow.instances(fit) {
                cx.frame().over(instance, slot);
            }
            if motion {
                // keep the display clock running while new points arrive.
                // a frame with no movement lets it pause again.
                cx.request_frame();
            }
        }
    }
}
