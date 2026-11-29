//! Continuous pose over the independently prepared fit-density overview.

use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::ImageDraw;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Viewport {
    pub zoom: f32,
    pub pan: Point,
    size: Size,
    overview: Size,
    left_aligned: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Point::default(),
            size: Size::default(),
            overview: Size::default(),
            left_aligned: false,
        }
    }
}

/// How far one arrow key moves a drawing, as the old pan buttons did.
const ARROW_STEP: f32 = 240.0;

/// The move an unmodified arrow press asks of a drawing: positive x shows
/// more of its right, positive y more of its bottom.
pub(crate) fn arrow(key: &ev_host::KeyEvent) -> Option<(f32, f32)> {
    use ev_host::{Key, KeyState};
    if key.state != KeyState::Down || !key.modifiers.is_empty() {
        return None;
    }
    match key.key {
        Key::Left => Some((-ARROW_STEP, 0.0)),
        Key::Right => Some((ARROW_STEP, 0.0)),
        Key::Up => Some((0.0, -ARROW_STEP)),
        Key::Down => Some((0.0, ARROW_STEP)),
        _ => None,
    }
}

impl Viewport {
    pub fn resize(&mut self, size: Size, overview: Size) {
        // scale pan from the centered fit so the same diagram point stays
        // at the viewport center. Inline keeps its left-aligned x offset.
        if !self.left_aligned && self.overview.w > 0.0 {
            self.pan.x *= overview.w / self.overview.w;
        }
        if self.overview.h > 0.0 {
            self.pan.y *= overview.h / self.overview.h;
        }
        self.size = size;
        self.overview = overview;
        self.clamp();
    }

    pub(crate) fn inline(size: Size, overview: Size) -> Self {
        let mut view = Self {
            left_aligned: true,
            ..Self::default()
        };
        view.resize(size, overview);
        view
    }

    pub fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = Point::default();
    }

    pub fn magnify(&mut self, amount: f32, point: Point) {
        self.magnify_bounded(amount, point, 32.0);
    }

    pub(crate) fn magnify_bounded(&mut self, amount: f32, point: Point, max: f32) {
        if amount.is_finite() && point.x.is_finite() && point.y.is_finite() {
            self.zoom_at(
                (self.zoom * (1.0 + amount).max(0.01)).clamp(1.0, max),
                point,
            );
        }
    }

    pub(crate) fn center_zoom(&mut self, zoom: f32) {
        self.zoom_at(zoom, Point::new(self.size.w / 2.0, self.size.h / 2.0));
    }

    fn zoom_at(&mut self, next: f32, point: Point) {
        let ratio = next / self.zoom;
        let center = if self.left_aligned {
            0.0
        } else {
            self.size.w / 2.0
        };
        self.pan.x = (point.x - center) * (1.0 - ratio) + self.pan.x * ratio;
        self.pan.y = (point.y - self.size.h / 2.0) * (1.0 - ratio) + self.pan.y * ratio;
        self.zoom = next;
        self.clamp();
    }

    pub fn scroll(&mut self, delta: (f32, f32)) {
        if delta.0.is_finite() && delta.1.is_finite() {
            self.pan.x += delta.0;
            self.pan.y += delta.1;
            self.clamp();
        }
    }

    fn clamp(&mut self) {
        let x = ((self.overview.w * self.zoom - self.size.w) / 2.0).max(0.0);
        let y = ((self.overview.h * self.zoom - self.size.h) / 2.0).max(0.0);
        self.pan.x = if self.left_aligned {
            self.pan
                .x
                .clamp((self.size.w - self.overview.w * self.zoom).min(0.0), 0.0)
        } else {
            self.pan.x.clamp(-x, x)
        };
        self.pan.y = self.pan.y.clamp(-y, y);
    }

    /// Where the whole picture lies in the viewport, as drawn now.
    pub fn content(&self) -> Rect {
        self.refinement(ImageDraw::new(
            Rect::new(0.0, 0.0, self.overview.w, self.overview.h),
            ev_draw::image::ImageKey(0),
        ))
        .rect
    }

    pub fn clip(&self) -> Rect {
        Rect::new(0.0, 0.0, self.size.w, self.size.h)
    }

    pub fn visible_in(&self, clip: Rect) -> Rect {
        let clip = clip.intersect(self.clip());
        let origin = self
            .refinement(ImageDraw::new(Rect::default(), ev_draw::image::ImageKey(0)))
            .rect;
        Rect::new(
            (clip.x - origin.x) / self.zoom,
            (clip.y - origin.y) / self.zoom,
            clip.w / self.zoom,
            clip.h / self.zoom,
        )
    }

    pub fn refinement(&self, mut image: ImageDraw) -> ImageDraw {
        if self.left_aligned {
            image.rect = Rect::new(
                image.rect.x * self.zoom + self.pan.x,
                self.size.h / 2.0 + (image.rect.y - self.overview.h / 2.0) * self.zoom + self.pan.y,
                image.rect.w * self.zoom,
                image.rect.h * self.zoom,
            );
            image
        } else {
            image.rect.x += (self.size.w - self.overview.w) / 2.0;
            self.image(image)
        }
    }

    pub fn image(&self, mut image: ImageDraw) -> ImageDraw {
        // overview draws are centered horizontally by preparation, vertically here.
        image.rect = Rect::new(
            self.size.w / 2.0 + (image.rect.x - self.size.w / 2.0) * self.zoom + self.pan.x,
            self.size.h / 2.0 + (image.rect.y - self.overview.h / 2.0) * self.zoom + self.pan.y,
            image.rect.w * self.zoom,
            image.rect.h * self.zoom,
        );
        image
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_draw::image::ImageKey;

    #[test]
    fn pointer_anchor_round_trip_bounds_and_fit() {
        let mut view = Viewport::default();
        view.resize(Size::new(400.0, 300.0), Size::new(400.0, 300.0));
        let image = ImageDraw::new(Rect::new(140.0, 120.0, 20.0, 10.0), ImageKey(1))
            .source(Rect::new(0.2, 0.3, 0.4, 0.5));
        view.magnify(1.0, Point::new(140.0, 120.0));
        let draw = view.image(image);
        assert_eq!(draw.rect.min(), Point::new(140.0, 120.0));
        assert_eq!(draw.src, image.src);
        view.magnify(-0.5, Point::new(140.0, 120.0));
        assert_eq!(view.image(image), image);
        view.magnify(1000.0, Point::new(200.0, 150.0));
        assert_eq!(view.zoom, 32.0);
        view.scroll((f32::MAX, -f32::MAX));
        assert_eq!(view.pan, Point::new(6200.0, -4650.0));
        view.magnify(f32::NAN, Point::default());
        view.scroll((f32::INFINITY, 0.0));
        assert_eq!(view.zoom, 32.0);
        view.fit();
        assert_eq!(view.image(image), image);
    }

    #[test]
    fn inline_left_edge_anchor_and_clip_survive_zoom_bounds_and_fit() {
        let mut view = Viewport::inline(Size::new(400.0, 100.0), Size::new(1200.0, 100.0));
        let image = ImageDraw::new(Rect::new(100.0, 40.0, 20.0, 10.0), ImageKey(1));
        view.magnify(1.0, Point::new(100.0, 40.0));
        assert_eq!(view.refinement(image).rect.min(), Point::new(100.0, 40.0));
        assert_eq!(view.clip(), Rect::new(0.0, 0.0, 400.0, 100.0));
        view.scroll((-f32::MAX, f32::MAX));
        assert_eq!(view.pan, Point::new(-2000.0, 50.0));
        view.magnify(1000.0, Point::new(0.0, 0.0));
        assert_eq!(view.zoom, 32.0);
        view.fit();
        assert_eq!(view.refinement(image), image);
        view.magnify(-0.99, Point::new(100.0, 40.0));
        assert_eq!(
            view.refinement(image),
            image,
            "inline zoom never shrinks below overview"
        );
    }

    #[test]
    fn resize_keeps_an_off_center_landmark_centered() {
        let mut view = Viewport::default();
        view.resize(Size::new(400.0, 300.0), Size::new(400.0, 200.0));
        view.magnify(2.0, Point::new(200.0, 150.0));
        view.scroll((60.0, -36.0));
        let landmark = ImageDraw::new(Rect::new(180.0, 112.0, 1.0, 1.0), ImageKey(1));
        assert_eq!(
            view.refinement(landmark).rect.min(),
            Point::new(200.0, 150.0)
        );

        view.resize(Size::new(600.0, 450.0), Size::new(600.0, 300.0));
        let landmark = ImageDraw::new(Rect::new(270.0, 168.0, 1.5, 1.5), ImageKey(1));
        assert_eq!(
            view.refinement(landmark).rect.min(),
            Point::new(300.0, 225.0)
        );
    }

    #[test]
    fn small_axis_stays_centered_and_resize_clamps() {
        let mut view = Viewport::default();
        view.resize(Size::new(400.0, 300.0), Size::new(100.0, 50.0));
        view.magnify(1.0, Point::new(10.0, 10.0));
        view.scroll((90.0, 90.0));
        assert_eq!(view.pan, Point::default());
        let draw = view.image(ImageDraw::new(
            Rect::new(150.0, 0.0, 100.0, 50.0),
            ImageKey(1),
        ));
        assert_eq!(draw.rect, Rect::new(100.0, 100.0, 200.0, 100.0));
        view.resize(Size::new(100.0, 50.0), Size::new(100.0, 50.0));
        view.scroll((90.0, -90.0));
        assert_eq!(view.pan, Point::new(50.0, -25.0));
        view.resize(Size::new(400.0, 300.0), Size::new(100.0, 50.0));
        assert_eq!(view.pan, Point::default());
    }
}
