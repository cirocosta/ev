//! Resizing the rig's window, as the host reports a drag of its edge:
//! layouts that change with the width (Home's control row, the composer)
//! are tested at more than the default size.

use super::Rig;
use ev_draw::geom::Rect;
use ev_host::Event;

impl Rig {
    /// The conversation input in the presented frame of a single-pane fixture.
    pub fn composer_rect(&self) -> Rect {
        let desk = self.script.handler().app();
        let tabs = desk.tabs();
        let at = tabs
            .find(desk.active_key().expect("active session"))
            .expect("session tab");
        let id = tabs
            .get(at)
            .unwrap()
            .data
            .composer
            .field_id
            .expect("declared composer");
        self.script
            .handler()
            .geometry()
            .rect(id)
            .expect("visible composer")
    }

    /// Gives the window a content size of `width` by `height` points and
    /// draws until it rests.
    pub fn resize(&mut self, width: f32, height: f32) {
        self.send(Event::Resized {
            size: (width, height),
            scale: 2.0,
        });
        self.pump();
        // a layout that measures itself settles in the frames after
        self.nudge();
    }
}
