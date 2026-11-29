//! The synthetic capture waits for a current, actually painted canvas.

use ev_draw::geom::Point;
use ev_draw::image::{ImageKey, ImageState};
use ev_live::row::document::Document;
use std::sync::Arc;

use super::Expanded;

impl Expanded {
    pub(crate) fn pose_ready(&self, key: ImageKey, document: &Arc<Document>) -> bool {
        if self.closed
            || self.scene.key != key
            || !self
                .scene
                .document
                .as_ref()
                .is_some_and(|doc| Arc::ptr_eq(doc, document))
        {
            return false;
        }
        let Some(layout) = self.layout.as_ref() else {
            return false;
        };
        if layout.needs_frame || layout.placeholders != 0 || self.drawn.is_none() {
            return false;
        }
        let surface = self.view.surface();
        let Some(row) = surface.shown_rows().next() else {
            return false;
        };
        let point = Point::new(row.rect.x + row.rect.w / 2.0, row.rect.y + row.rect.h / 2.0);
        // observer sampling may have invalidated a retained Preparing chunk.
        if !surface
            .hit(point)
            .is_some_and(|hit| surface.hit_is_current(&hit))
        {
            return false;
        }
        row.chunk.is_some_and(|chunk| {
            !chunk.images().is_empty()
                && chunk.images().iter().all(|image| {
                    matches!(
                        self.scene.pictures.store().peek(image.key),
                        ImageState::Ready(_)
                    )
                })
        })
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn check_pose(&self) -> Result<(), String> {
        // the canvas covers the window; the picture sits fitted at its middle
        let panel = self.drawn.ok_or("expanded picture has not been painted")?;
        let view = self.view.surface().shown_viewport();
        let (width, height, fit) = super::fitted(self.scene.diagram.size(), (640.0, 800.0));
        let near = |a: f32, b: f32| (a - b).abs() <= 0.5;
        if self.window.w.to_bits() != 640.0f32.to_bits()
            || self.window.h.to_bits() != 800.0f32.to_bits()
            || self
                .geometry
                .is_none_or(|(_, _, scale, _)| scale != 2.0f32.to_bits())
            || !near(view.x, 0.0)
            || !near(view.y, 0.0)
            || !near(view.w, 640.0)
            || !near(view.h, 800.0)
            || !near(panel.w, width)
            || !near(panel.h, height)
            || !near(panel.x, (640.0 - width) / 2.0)
            || !near(panel.y, (800.0 - height) / 2.0)
            || !(fit > 0.0 && fit <= 1.0 && width <= 544.5 && height <= 704.5)
        {
            return Err(format!(
                "expanded geometry: picture={panel:?}, canvas={view:?}, fit={fit}, scene={:?}",
                self.scene.diagram.size()
            ));
        }
        let row = self
            .view
            .surface()
            .shown_rows()
            .next()
            .ok_or("canvas row absent")?;
        let chunk = row.chunk.ok_or("canvas chunk absent")?;
        if row.rect.y < view.y - 0.5
            || row.rect.y + row.rect.h > view.y + view.h + 0.5
            || chunk.images().is_empty()
            || chunk.images().len() > 9
            || chunk.images().iter().any(|image| {
                image.rect.x < -0.5
                    || image.rect.y < -0.5
                    || image.rect.x + image.rect.w > view.w + 0.5
                    || image.rect.y + image.rect.h > view.h + 0.5
            })
        {
            return Err(format!(
                "expanded tiles exceed canvas: row={:?}, canvas={view:?}",
                row.rect
            ));
        }
        eprintln!(
            "expanded pose geometry: panel={panel:?}, canvas={view:?}, scene={:?}, fit={fit}, tiles={}",
            self.scene.diagram.size(),
            chunk.images().len()
        );
        Ok(())
    }
}
