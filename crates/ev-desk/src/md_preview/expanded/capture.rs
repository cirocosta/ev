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
}
