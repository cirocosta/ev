//! Which views painted each image, so that dropping it draws them again.

use std::sync::{Arc, Weak};

use collections::FxHashMap;
use smallvec::SmallVec;

use crate::{EntityId, ImageId, RenderImage};

#[derive(Default)]
pub(crate) struct ImageViews {
    views: FxHashMap<ImageId, (Weak<RenderImage>, SmallVec<[EntityId; 1]>)>,
    /// How many images to hold before forgetting those no one holds: an
    /// image released without `drop_image` is never asked for again.
    prune_at: usize,
}

/// The fewest images held before any are forgotten.
const PRUNE_FROM: usize = 64;

impl ImageViews {
    /// Notes that `view` painted `image`.
    pub(crate) fn painted(&mut self, image: &Arc<RenderImage>, view: EntityId) {
        let (_, views) = self
            .views
            .entry(image.id)
            .or_insert_with(|| (Arc::downgrade(image), SmallVec::new()));
        if !views.contains(&view) {
            views.push(view);
        }
        if self.views.len() > self.prune_at.max(PRUNE_FROM) {
            self.views.retain(|_, (image, _)| image.strong_count() > 0);
            self.prune_at = self.views.len() * 2;
        }
    }

    /// The views that painted `image`, which is dropped.
    pub(crate) fn take(&mut self, image: ImageId) -> SmallVec<[EntityId; 1]> {
        self.views
            .remove(&image)
            .map(|(_, views)| views)
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.views.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Frame, RgbaImage};

    fn image() -> Arc<RenderImage> {
        Arc::new(RenderImage::new([Frame::new(RgbaImage::new(1, 1))]))
    }

    /// Images released without being dropped are forgotten once the map
    /// has grown, and the held ones kept.
    #[test]
    fn released_images_are_forgotten() {
        let mut views = ImageViews::default();
        let view = EntityId::from(1_u64);
        let held: Vec<_> = (0..10).map(|_| image()).collect();
        for image in &held {
            views.painted(image, view);
        }
        for _ in 0..200 {
            views.painted(&image(), view);
        }
        assert!(views.len() < 2 * PRUNE_FROM, "{} images kept", views.len());
        for image in &held {
            assert_eq!(views.take(image.id).as_slice(), [view]);
        }
    }
}
