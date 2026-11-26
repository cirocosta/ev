//! The expanded Mermaid canvas shared by documents and feed rows. Inline feed
//! presentation also shares its bounded viewport math and visible refinement.

use std::sync::Arc;
use std::time::Duration;

use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::{ImageDraw, ImageKey, ImageState, RetiredImage};
use ev_draw::instance::Instance;
use ev_live::row::document::Document;
use ev_raster::diagram::Diagram;
use ev_ui::surface::{Change, Surface};
use ev_ui::{Align, Anchor, Context, Edges, Id, PaintCx, Role, Sizing, Style, SurfaceView, Ui};

use super::{Retirement, TileRetirement};
use crate::pictures::Pictures;
use crate::theme::Styles;

pub(crate) mod observe;
#[cfg(any(target_os = "macos", feature = "perf"))]
mod pose;
mod prepare;
pub(crate) mod refine;
#[cfg(all(test, feature = "probe"))]
mod tests;
pub(crate) mod viewport;
use observe::{Keys, Observer};
use prepare::{Canvas, CanvasList, CanvasPrepare, Scene};

pub(crate) struct Expanded {
    view: SurfaceView<CanvasList, CanvasPrepare>,
    scene: Arc<Scene>,
    row: Canvas,
    pub(crate) observer: Arc<Observer>,
    // close takes the last published set into this complete retired owner.
    closed_keys: Option<Arc<Keys>>,
    retired_images: Vec<RetiredImage>,
    geometry: Option<(u32, u32, u32, u64)>,
    pub(crate) declared: Option<Id>,
    panel: Option<Id>,
    pub(crate) drawn: Option<Rect>,
    window: Rect,
    canvas: Option<Id>,
    fit_button: Option<Id>,
    fit_rect: Option<Rect>,
    fit_pressed: bool,
    clip: Rect,
    layout: Option<ev_ui::surface::SurfaceLayout>,
    viewport: viewport::Viewport,
    scroll_canvas: Option<bool>,
    refinement: refine::Refinement,
    inline: Vec<ImageDraw>,
    waker: ev_host::Waker,
    focus: bool,
    styles: Styles,
    closed: bool,
    #[cfg(all(test, feature = "probe"))]
    dropped: tests::DropNote,
}

pub(crate) fn fitted((w, h): (f32, f32), (width, height): (f32, f32)) -> (f32, f32, f32) {
    let fit = ((width - 96.0).max(1.0) / w)
        .min((height - 96.0).max(1.0) / h)
        .min(1.0);
    (w * fit, h * fit, fit)
}

impl Expanded {
    pub(crate) fn new(
        cx: &Context,
        styles: &Styles,
        pictures: &Arc<Pictures>,
        owner: u64,
        key: ImageKey,
        diagram: Arc<Diagram>,
        doc: impl Into<Option<Arc<Document>>>,
    ) -> Self {
        let doc = doc.into();
        let observer = Arc::new(Observer::new(owner));
        pictures.attach_expanded(&observer);
        let scene = Arc::new(Scene {
            key,
            diagram,
            #[cfg(any(target_os = "macos", feature = "perf"))]
            document: doc,
            #[cfg(not(any(target_os = "macos", feature = "perf")))]
            _doc: doc,
            pictures: Arc::clone(pictures),
            observer: Arc::clone(&observer),
        });
        let row = Canvas {
            scene: Arc::clone(&scene),
            revision: 1,
            epoch: 0,
            height: 1.0,
            fit: 1.0,
            dark: pictures.dark(),
        };
        let prepare = Arc::new(CanvasPrepare { styles: *styles });
        let mut surface = Surface::new(prepare, &cx.pool);
        surface.set_rows(
            CanvasList(row.clone()),
            &[Change {
                old: 0..0,
                new: 0..1,
            }],
        );
        let mut view = SurfaceView::new(Id::new("expanded-canvas"), surface);
        // even an initial scene never themes or enumerates tiles on UI.
        view.set_budget(Duration::ZERO, Duration::ZERO);
        Self {
            view,
            scene,
            row,
            observer,
            closed_keys: None,
            retired_images: Vec::new(),
            geometry: None,
            declared: None,
            panel: None,
            drawn: None,
            window: Rect::default(),
            canvas: None,
            fit_button: None,
            fit_rect: None,
            fit_pressed: false,
            clip: Rect::default(),
            layout: None,
            viewport: viewport::Viewport::default(),
            scroll_canvas: None,
            refinement: refine::Refinement::default(),
            inline: Vec::new(),
            waker: cx.waker.clone(),
            focus: true,
            styles: *styles,
            closed: false,
            #[cfg(all(test, feature = "probe"))]
            dropped: tests::DropNote::default(),
        }
    }

    pub(crate) fn retain_inline(&mut self, inline: Vec<ImageDraw>) {
        self.inline = inline;
    }

    pub(crate) fn routes_key(&self, target: Option<Id>, key: ev_host::Key) -> bool {
        use ev_host::Key;
        self.drawn.is_some()
            && (key == Key::Tab
                || (matches!(key, Key::Enter | Key::Space) && target == self.fit_button))
    }

    pub(crate) fn input(&mut self, event: &ev_host::Event) -> bool {
        use ev_host::{Event, ScrollPhase as Phase, ScrollUnit};
        let before = (self.viewport.zoom, self.viewport.pan);
        match event {
            Event::Magnify(m) if self.clip.contains(Point::new(m.position.0, m.position.1)) => {
                self.viewport.magnify(
                    m.amount,
                    Point::new(m.position.0 - self.clip.x, m.position.1 - self.clip.y),
                );
            }
            Event::Scroll(s) => {
                let inside = self.clip.contains(Point::new(s.position.0, s.position.1));
                let canvas = match s.phase {
                    Phase::None => {
                        self.scroll_canvas = None;
                        inside
                    }
                    Phase::MayBegin | Phase::Began => {
                        self.scroll_canvas = Some(inside);
                        inside
                    }
                    Phase::Cancelled => {
                        self.scroll_canvas = Some(false);
                        false
                    }
                    Phase::MomentumEnded => self.scroll_canvas.take().unwrap_or(false),
                    // finger-up is not the end of ownership: inertia keeps the same target.
                    _ => *self.scroll_canvas.get_or_insert(inside),
                };
                if canvas {
                    let unit = if s.unit == ScrollUnit::Lines {
                        24.0
                    } else {
                        1.0
                    };
                    self.viewport.scroll((s.delta.0 * unit, s.delta.1 * unit));
                }
            }
            Event::Pointer(p)
                if p.button
                    .is_none_or(|button| button == ev_host::Button::Left) =>
            {
                let inside = self
                    .fit_rect
                    .is_some_and(|r| r.contains(Point::new(p.position.0, p.position.1)));
                match p.kind {
                    ev_host::PointerKind::Down => self.fit_pressed = inside,
                    ev_host::PointerKind::Up if std::mem::take(&mut self.fit_pressed) && inside => {
                        self.viewport.fit();
                    }
                    _ => {}
                }
            }
            Event::Focus(false) => {
                self.fit_pressed = false;
                self.scroll_canvas = None;
            }
            Event::Key(k) if k.state == ev_host::KeyState::Down && k.key == ev_host::Key::Home => {
                self.viewport.fit();
            }
            _ => {}
        }
        (self.viewport.zoom, self.viewport.pan) != before
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub(crate) fn cancel_primary(&mut self) -> bool {
        std::mem::take(&mut self.fit_pressed)
    }

    pub(crate) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.closed_keys = self.observer.close();
        self.scene.pictures.clear_expanded(&self.observer);
        self.declared = None;
        self.refinement.close(&mut self.retired_images);
    }

    pub(crate) fn admission_changed(&self) -> bool {
        !self.closed && self.refinement.admission_changed(&self.scene.pictures)
    }

    pub(crate) fn changed(&mut self) {
        self.row.revision = self.row.revision.wrapping_add(1);
        self.update_row();
    }

    fn update_row(&mut self) {
        self.view.surface_mut().set_rows(
            CanvasList(self.row.clone()),
            &[Change {
                old: 0..1,
                new: 0..1,
            }],
        );
    }

    pub(crate) fn declare(
        &mut self,
        ui: &mut Ui,
        theme: u64,
        hub: &ev_live::Hub,
        retirement: &Retirement,
    ) {
        let size = ui.input().size;
        let scale = ui.input().scale.0;
        let geometry = (size.w.to_bits(), size.h.to_bits(), scale.to_bits(), theme);
        if self.geometry != Some(geometry) {
            self.geometry = Some(geometry);
            self.refinement.clear(retirement.tiles(hub));
            self.row.epoch = self.row.epoch.wrapping_add(1);
            if let Some(keys) = self.observer.advance(self.row.epoch) {
                retirement.keys(hub, keys);
            }
            let (_, _, fit) = fitted(self.scene.diagram.size(), (size.w, size.h - 32.0));
            self.row.height = (size.h - 128.0).max(1.0);
            self.row.fit = fit;
            self.row.dark = self.scene.pictures.dark();
            self.changed();
        }
        self.window = Rect::new(0.0, 0.0, size.w, size.h);
        let cover = Style::column()
            .size(Sizing::Fixed(size.w), Sizing::Fixed(size.h))
            .align(Align::Center, Align::Center);
        let modal = Id::new("expanded-diagram");
        self.declared = Some(ui.scoped(modal));
        ui.modal(
            modal,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &cover,
            |ui| {
                let panel = Style::column()
                    .size(Sizing::Fixed((size.w - 64.0).max(1.0)), Sizing::FIT)
                    .padding(Edges::all(16.0))
                    .fill(Paint::indexed(ev_ui::slot::RAISED))
                    .radius(8.0);
                let response = ui.control(
                    Id::new("panel"),
                    Role::Group,
                    "Expanded diagram",
                    &panel,
                    |ui, _| {
                        if self.focus {
                            ui.focus(Id::new("expanded-canvas"));
                        }
                        self.fit_button = Some(ui.scoped(Id::new("fit")));
                        let fit = ui.clickable(
                            Id::new("fit"),
                            Role::Button,
                            "Fit",
                            &Style::row().size(Sizing::Fixed(48.0), Sizing::Fixed(32.0)),
                            |ui, _| ui.label(Id::new("label"), "Fit", &self.styles.caption, false),
                        );
                        if fit.clicked() {
                            self.viewport.fit();
                        }
                        self.canvas = Some(ui.scoped(Id::new("expanded-canvas")));
                        ui.reserve_with(
                            Id::new("expanded-canvas"),
                            Role::List,
                            Sizing::GROW,
                            Sizing::Fixed(self.row.height),
                            ev_ui::NO_RING,
                        );
                    },
                );
                self.panel = Some(response.id());
            },
        );
        self.focus = false;
    }

    // keep overview, refinement and overlays in paint order
    #[allow(clippy::too_many_lines)]
    pub(crate) fn paint(
        &mut self,
        cx: &mut PaintCx,
        float: Id,
        retirement: TileRetirement<'_>,
    ) -> bool {
        if self.declared != Some(float) {
            return false;
        }
        self.drawn = self.panel.and_then(|id| cx.rect(id));
        let slot = cx
            .frame()
            .slot(Slot::new(Point::default(), self.window, 1.0));
        // float chrome has already painted; dim only outside the opaque panel.
        let panel = self.drawn.unwrap_or_default();
        for rect in [
            Rect::new(0.0, 0.0, self.window.w, panel.y),
            Rect::new(
                0.0,
                panel.y + panel.h,
                self.window.w,
                self.window.h - panel.y - panel.h,
            ),
            Rect::new(0.0, panel.y, panel.x, panel.h),
            Rect::new(
                panel.x + panel.w,
                panel.y,
                self.window.w - panel.x - panel.w,
                panel.h,
            ),
        ] {
            if !rect.is_empty() {
                cx.frame().mid(
                    Instance::quad(rect, Paint::Literal(Rgba::new(0, 0, 0, 184))),
                    slot,
                );
            }
        }
        cx.frame().layer();
        self.fit_rect = self.fit_button.and_then(|id| cx.rect(id));
        let Some(rect) = self.canvas.and_then(|id| cx.rect(id)) else {
            self.refinement.clear(retirement);
            return true;
        };
        self.clip = rect
            .intersect(self.window)
            .intersect(self.canvas.and_then(|id| cx.clip(id)).unwrap_or_default());
        if self.clip.is_empty()
            || ![self.clip.x, self.clip.y, self.clip.w, self.clip.h]
                .into_iter()
                .all(f32::is_finite)
        {
            self.refinement.clear(retirement);
            self.layout = None;
            return true;
        }
        let layout = self
            .view
            .surface_mut()
            .layout(rect, cx.scale(), Duration::ZERO);
        if layout.needs_frame {
            cx.request_frame();
        }
        let (w, h) = self.scene.diagram.size();
        self.viewport.resize(
            Size::new(rect.w, rect.h),
            Size::new(w * self.row.fit, h * self.row.fit),
        );
        let slot = cx.frame().slot(Slot::new(rect.min(), self.clip, 1.0));
        let overview_ready = self.view.surface().shown_rows().any(|row| {
            row.chunk.is_some_and(|chunk| {
                !chunk.images().is_empty()
                    && chunk.images().iter().all(|image| {
                        matches!(
                            self.scene.pictures.store().peek(image.key),
                            ImageState::Ready(_)
                        )
                    })
            })
        });
        if overview_ready {
            self.inline.clear();
        }
        for image in &self.inline {
            let mut draw = *image;
            draw.rect = Rect::new(
                draw.rect.x * self.row.fit,
                draw.rect.y * self.row.fit,
                draw.rect.w * self.row.fit,
                draw.rect.h * self.row.fit,
            );
            let draw = self.viewport.refinement(draw);
            if draw.is_valid()
                && !draw
                    .rect
                    .translate(rect.x, rect.y)
                    .intersect(self.clip)
                    .is_empty()
            {
                cx.frame().image(draw, slot);
            }
        }
        for row in self.view.surface().shown_rows() {
            if let Some(chunk) = row.chunk {
                if !chunk.images().iter().any(|image| {
                    matches!(
                        self.scene.pictures.store().peek(image.key),
                        ev_draw::image::ImageState::Ready(_)
                    )
                }) {
                    cx.frame().draw(chunk, slot);
                    continue;
                }
                // the overview remains below incomplete visible refinement.
                for image in chunk.images() {
                    let draw = self.viewport.image(*image);
                    if draw.is_valid()
                        && !draw
                            .rect
                            .translate(rect.x, rect.y)
                            .intersect(self.clip)
                            .is_empty()
                    {
                        cx.frame().image(draw, slot);
                    }
                }
            }
        }
        self.refinement.paint(
            &self.scene.pictures,
            &self.scene.diagram,
            refine::Demand {
                layout: self.scene.key,
                dark: self.row.dark,
                fit: self.row.fit,
                factor: cx.scale().0,
                clip: self.clip.translate(-rect.x, -rect.y),
            },
            &self.viewport,
            &self.waker,
            retirement,
            |draw| cx.frame().image(draw, slot),
        );
        self.layout = Some(layout);
        true
    }

    pub(crate) fn waiting(&self) -> bool {
        self.layout
            .as_ref()
            .is_some_and(|layout| layout.needs_frame)
    }
}

impl super::MdPreview {
    pub(crate) fn expansion_key(&self, row: u64) -> Option<ImageKey> {
        self.diagram_keys.map.get(&row).copied()
    }

    pub(crate) fn declare_expansion(
        &mut self,
        ui: &mut Ui,
        hub: &ev_live::Hub,
        retirement: &Retirement,
    ) {
        if let Some(expanded) = &mut self.expanded {
            expanded.declare(ui, self.theme_epoch, hub, retirement);
        }
    }
}
