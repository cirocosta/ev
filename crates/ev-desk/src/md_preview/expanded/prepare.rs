//! Only the independently fitted window-sized grid enters this painter.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::{ImageDraw, ImageKey};
use ev_draw::text::Lines;
use ev_live::row::document::Document;
use ev_raster::diagram::Diagram;
use ev_ui::surface::{Prepare, PrepareCx, Prepared, Row, RowList};

use super::observe::{Keys, Observer, Status, status};
use crate::pictures::Pictures;
use crate::text::run;
use crate::theme::Styles;

pub(super) struct Scene {
    pub key: ImageKey,
    pub diagram: Arc<Diagram>,
    #[cfg(any(target_os = "macos", feature = "perf"))]
    pub document: Option<Arc<Document>>,
    #[cfg(not(any(target_os = "macos", feature = "perf")))]
    pub _doc: Option<Arc<Document>>,
    pub pictures: Arc<Pictures>,
    pub observer: Arc<Observer>,
}

#[derive(Clone)]
pub(super) struct Canvas {
    pub scene: Arc<Scene>,
    pub revision: u32,
    pub epoch: u64,
    pub height: f32,
    pub fit: f32,
    pub dark: bool,
}

impl Row for Canvas {
    fn id(&self) -> u64 {
        1
    }
    fn rev(&self) -> u32 {
        self.revision
    }
    fn depth(&self) -> u8 {
        0
    }
}

#[derive(Clone)]
pub(super) struct CanvasList(pub Canvas);
impl RowList for CanvasList {
    type Row = Canvas;
    fn len(&self) -> usize {
        1
    }
    fn get(&self, index: usize) -> Option<Canvas> {
        (index == 0).then(|| self.0.clone())
    }
}

pub(super) struct CanvasPrepare {
    pub styles: Styles,
}
impl Prepare for CanvasPrepare {
    type Row = Canvas;
    fn estimate(&self, row: &Canvas, _: f32) -> f32 {
        row.height
    }
    fn prepare(&self, row: &Canvas, cx: &mut PrepareCx<'_>) -> Prepared {
        let scene = &row.scene;
        let factor = cx.scale.0;
        let per_unit = row.fit * factor;
        let grid = scene.diagram.grid(per_unit);
        let keys = Arc::new(Keys(
            (0..grid.rows)
                .flat_map(|y| {
                    (0..grid.cols)
                        .map(move |x| Pictures::tile_key(scene.key, row.dark, per_unit, (x, y)))
                })
                .collect(),
        ));
        // publish before register/peek. a job held across close cannot revive it.
        if let Some(keys) = scene.observer.publish(row.epoch, keys) {
            let mut ready = 0;
            let mut failed = false;
            let (width, _) = scene.diagram.size();
            let left = ((cx.width - width * row.fit) / 2.0).max(0.0);
            for (index, key) in keys.0.iter().copied().enumerate() {
                #[allow(clippy::cast_possible_truncation)] // bounded window tile grid
                let (col, y) = (index as u32 % grid.cols, index as u32 / grid.cols);
                let Some((x, y, w, h)) = grid.tile(col, y) else {
                    continue;
                };
                scene
                    .pictures
                    .register_overview(scene.key, key, row.dark, per_unit, (x, y, w, h));
                match status(scene.pictures.store(), key) {
                    Status::Ready => ready += 1,
                    Status::Failed | Status::Missing => failed = true,
                    Status::Pending => {}
                }
                #[allow(clippy::cast_precision_loss)] // device coordinates of this finite window
                let rect = Rect::new(
                    left + x as f32 / factor,
                    y as f32 / factor,
                    w as f32 / factor,
                    h as f32 / factor,
                );
                cx.builder.image(ImageDraw::new(rect, key));
            }
            if ready != keys.0.len() {
                let words = if failed {
                    "Diagram unavailable"
                } else {
                    "Preparing diagram..."
                };
                let style = ev_draw::text::TextStyle {
                    paint: Paint::indexed(crate::theme::role::TEXT_2),
                    ..self.styles.caption
                };
                let shaped = ev_draw::text::shape(cx.shaper, words, &[run(words, style)]);
                let mut lines = Lines::default();
                shaped.wrap(None, &mut lines);
                cx.builder.text(
                    Point::new(left, 0.0),
                    &Arc::new(shaped),
                    &Arc::new(lines),
                    cx.shaper,
                    cx.atlas,
                    cx.scale,
                );
            }
        }
        Prepared {
            height: row.height,
            chunk: cx.builder.finish(Size::new(cx.width, row.height), cx.arena),
        }
    }
}
