//! The document-owned expanded Mermaid canvas. Only this owner subscribes
//! to its finite visible tile set; inline diagrams keep their existing path.

use std::sync::Arc;
use std::time::Duration;

use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::image::ImageKey;
use ev_draw::instance::Instance;
use ev_live::row::document::Document;
use ev_raster::diagram::Diagram;
use ev_ui::surface::{Change, Surface};
use ev_ui::{Align, Anchor, Context, Edges, Id, PaintCx, Role, Sizing, Style, SurfaceView, Ui};

use super::Retirement;
use crate::pictures::Pictures;
use crate::theme::Styles;

pub(crate) mod observe;
#[cfg(any(target_os = "macos", feature = "perf"))]
mod pose;
mod prepare;
#[cfg(all(test, feature = "probe"))]
mod tests;
use observe::{Keys, Observer};
use prepare::{Canvas, CanvasList, CanvasPrepare, Scene};

pub(crate) struct Expanded {
    view: SurfaceView<CanvasList, CanvasPrepare>,
    scene: Arc<Scene>,
    row: Canvas,
    pub(crate) observer: Arc<Observer>,
    // close takes the last published set into this complete retired owner.
    closed_keys: Option<Arc<Keys>>,
    geometry: Option<(u32, u32, u32, u64)>,
    pub(crate) declared: Option<Id>,
    panel: Option<Id>,
    pub(crate) drawn: Option<Rect>,
    window: Rect,
    focus: bool,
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
        doc: Arc<Document>,
    ) -> Self {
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
            geometry: None,
            declared: None,
            panel: None,
            drawn: None,
            window: Rect::default(),
            focus: true,
            closed: false,
            #[cfg(all(test, feature = "probe"))]
            dropped: tests::DropNote::default(),
        }
    }

    pub(crate) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.closed_keys = self.observer.close();
        self.scene.pictures.clear_expanded(&self.observer);
        self.declared = None;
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
            self.row.epoch = self.row.epoch.wrapping_add(1);
            if let Some(keys) = self.observer.advance(self.row.epoch) {
                retirement.keys(hub, keys);
            }
            let (_, height, fit) = fitted(self.scene.diagram.size(), (size.w, size.h));
            self.row.height = height.max(1.0);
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
                    .padding(Edges::all(16.0));
                let response = ui.control(
                    Id::new("panel"),
                    Role::Group,
                    "Expanded diagram",
                    &panel,
                    |ui, _| {
                        if self.focus {
                            ui.focus(Id::new("expanded-canvas"));
                        }
                        self.view
                            .declare_sized(ui, Sizing::GROW, Sizing::Fixed(self.row.height));
                    },
                );
                self.panel = Some(response.id());
            },
        );
        self.focus = false;
    }

    pub(crate) fn paint(&mut self, cx: &mut PaintCx, float: Id) -> bool {
        if self.declared != Some(float) {
            return false;
        }
        self.drawn = self.panel.and_then(|id| cx.rect(id));
        let slot = cx
            .frame()
            .slot(Slot::new(Point::default(), self.window, 1.0));
        cx.frame().mid(
            Instance::quad(self.window, Paint::Literal(Rgba::new(0, 0, 0, 184))),
            slot,
        );
        if let Some(panel) = self.drawn {
            cx.frame().mid(
                Instance::quad(panel, Paint::indexed(ev_ui::slot::RAISED)).radius(8.0),
                slot,
            );
        }
        cx.frame().layer();
        self.view.paint(cx);
        true
    }

    pub(crate) fn waiting(&self) -> bool {
        self.view.layout().is_some_and(|layout| layout.needs_frame)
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
