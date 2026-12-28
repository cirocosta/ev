//! Claim diagram gestures before horizontal workbench routing: in a feed,
//! and in a Markdown preview.
use crate::{app::Desk, feed::view::PanScene, panes::Resource};
use ev_draw::geom::Point;
use ev_host::{Event, ScrollPhase as Phase, ScrollUnit};
use ev_ui::{EventCx, Id};

/// The surface a gesture belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    /// The feed of the session tab with this serial.
    Feed(u64),
    /// The preview surface with this view serial.
    Preview(u64),
}

#[derive(Default)]
// scroll phase, axis and pinch are tracked separately
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Input {
    owner: Option<(Owner, Option<PanScene>)>,
    decided: bool,
    started: bool,
    cancelled: bool,
    vertical: bool,
    pinch: Option<(Owner, Option<PanScene>)>,
    pinch_decided: bool,
}

impl Desk {
    #[allow(clippy::float_cmp)]
    // exact zero separates phase markers from motion
    // keep phase ownership and cancellation ordered per input packet
    #[allow(clippy::too_many_lines)]
    pub(crate) fn feed_pan_input(
        &mut self,
        cx: &mut EventCx,
        target: Option<Id>,
        event: &Event,
    ) -> bool {
        if matches!(event, Event::Focus(false)) {
            self.feed_pan.cancelled |= self.feed_pan.owner.take().is_some();
            if let Some((owner, _)) = self.feed_pan.pinch {
                self.feed_pan.pinch = Some((owner, None));
            }
            return false;
        }
        if let Event::Magnify(magnify) = event {
            return self.feed_pinch_input(cx, target, magnify);
        }
        let Event::Scroll(scroll) = event else {
            return false;
        };
        let fresh = matches!(scroll.phase, Phase::None | Phase::MayBegin | Phase::Began);
        if fresh {
            self.feed_pan.owner = None;
            self.feed_pan.decided = false;
            self.feed_pan.started = false;
            self.feed_pan.cancelled = false;
            self.feed_pan.vertical = false;
        }
        if self.feed_pan.cancelled {
            if scroll.phase == Phase::MomentumEnded {
                self.feed_pan.cancelled = false;
            }
            cx.handled_preserving_press();
            return true;
        }
        let point = Point::new(scroll.position.0, scroll.position.1);
        let horizontal = scroll.delta.0.is_finite()
            && scroll.delta.1.is_finite()
            && scroll.delta.0 != 0.0
            && scroll.delta.0.abs() > scroll.delta.1.abs();
        let moved = scroll.delta != (0.0, 0.0);
        if !self.feed_pan.started && !self.feed_pan.decided && (fresh || moved) {
            self.feed_pan.started = true;
            self.feed_pan.owner = (!self.covered())
                .then(|| {
                    self.tabs
                        .iter()
                        .find_map(|tab| {
                            if target != tab.data.presented_node
                                || target.is_none()
                                || !self.resource_visible(Resource::Session(tab.serial))
                            {
                                return None;
                            }
                            if !tab.data.contains_presented(point) {
                                return None;
                            }
                            Some((Owner::Feed(tab.serial), tab.data.pan_at(point)))
                        })
                        .or_else(|| {
                            let source = self.preview_under(target, point)?;
                            let preview = self.views.preview(source)?;
                            Some((Owner::Preview(source), preview.pan_at(point)))
                        })
                })
                .flatten();
        }
        if scroll.phase == Phase::Cancelled && self.feed_pan.owner.take().is_some() {
            self.feed_pan.cancelled = true;
            cx.handled_preserving_press();
            return true;
        }
        if !self.feed_pan.decided {
            if !moved || matches!(scroll.phase, Phase::MayBegin | Phase::Cancelled) {
                return false;
            }
            self.feed_pan.decided = true;
            self.feed_pan.vertical = !horizontal;
            // a preview scrolls its own page; it claims only a sideways
            // gesture over a drawing that can move
            if let Some((owner, scene)) = self.feed_pan.owner
                && ((horizontal && scene.is_none())
                    || (!horizontal && matches!(owner, Owner::Preview(_))))
            {
                self.feed_pan.owner = None;
            }
        }
        let Some((owner, scene)) = self.feed_pan.owner else {
            return false;
        };
        let unit = if scroll.unit == ScrollUnit::Lines {
            40.0
        } else {
            1.0
        };
        let mut changed = false;
        match owner {
            Owner::Feed(serial) => {
                let visible = self.resource_visible(Resource::Session(serial)) && !self.covered();
                if visible
                    && let Some(tab) = self
                        .tabs
                        .find_serial(serial)
                        .and_then(|i| self.tabs.get_mut(i))
                {
                    if self.feed_pan.vertical {
                        if !matches!(scroll.phase, Phase::MayBegin | Phase::Cancelled)
                            && scroll.delta.1.is_finite()
                            && scroll.delta.1 != 0.0
                        {
                            #[cfg(target_os = "macos")]
                            let before = tab.data.scroll_position();
                            tab.data.view().scroll_by(cx, -scroll.delta.1 * unit);
                            tab.data.reader_scrolled();
                            // a wheel against either end moves nothing
                            #[cfg(target_os = "macos")]
                            if (tab.data.scroll_position() - before).abs() > 0.01 {
                                self.workbench.list_wheels.record(Resource::Session(serial));
                            }
                        }
                    } else if let Some(scene) = scene
                        && tab.data.pan_scene(scene.row) == Some(scene)
                    {
                        if !matches!(scroll.phase, Phase::MayBegin | Phase::Cancelled) {
                            changed = tab.data.pan_scene_by(
                                scene,
                                -scroll.delta.0 * unit,
                                self.md_retirement.tiles(self.wiring.hub()),
                            );
                        }
                    } else {
                        self.feed_pan.owner = Some((owner, None));
                    }
                } else {
                    self.feed_pan.owner = Some((owner, None));
                }
            }
            Owner::Preview(source) => {
                let visible = self.preview_visible(source) && !self.covered();
                let preview = self.views.preview_mut(source).filter(|_| visible);
                if let Some(preview) = preview
                    && let Some(scene) = scene
                    && preview.scene_current(scene)
                {
                    if !matches!(scroll.phase, Phase::MayBegin | Phase::Cancelled) {
                        changed = preview.pan_scene_by(
                            scene,
                            -scroll.delta.0 * unit,
                            self.md_retirement.tiles(self.wiring.hub()),
                        );
                    }
                } else {
                    self.feed_pan.owner = Some((owner, None));
                }
            }
        }
        // Ended precedes momentum on macOS; retain ownership until its tail ends.
        if matches!(scroll.phase, Phase::None | Phase::MomentumEnded) {
            self.feed_pan.owner = None;
        }
        cx.handled_preserving_press();
        if changed {
            cx.request_frame();
        }
        true
    }

    /// Pans a ready drawing with the arrow keys while one of its header
    /// actions has keyboard focus. The key is taken only when the drawing
    /// moves; at an edge, or when nothing is zoomed vertically, it goes on
    /// to ordinary handling.
    pub(crate) fn diagram_key_input(
        &mut self,
        cx: &mut EventCx,
        target: Option<Id>,
        event: &Event,
    ) -> bool {
        let (Event::Key(key), Some(focused)) = (event, target) else {
            return false;
        };
        let Some(by) = crate::diagram::viewport::arrow(key) else {
            return false;
        };
        if self.covered() {
            return false;
        }
        let retirement = self.md_retirement.tiles(self.wiring.hub());
        let feed = self
            .tabs
            .iter()
            .find(|tab| {
                tab.data.diagram_keyed(focused)
                    && self.resource_visible(Resource::Session(tab.serial))
            })
            .map(|tab| tab.serial);
        let moved = if let Some(serial) = feed {
            self.tabs
                .find_serial(serial)
                .and_then(|i| self.tabs.get_mut(i))
                .is_some_and(|tab| tab.data.key_pan(focused, by, retirement))
        } else {
            let source = self.views.iter().find_map(|view| {
                let source = view.serial;
                let preview = self.views.preview(source)?;
                (self.resource_visible(Resource::View(view.serial))
                    && preview.diagram_keyed(focused))
                .then_some(source)
            });
            source
                .and_then(|source| self.views.preview_mut(source))
                .is_some_and(|preview| preview.key_pan(focused, by, retirement))
        };
        if moved {
            cx.handled();
            cx.request_frame();
        }
        moved
    }

    fn feed_pinch_input(
        &mut self,
        cx: &mut EventCx,
        target: Option<Id>,
        magnify: &ev_host::Magnify,
    ) -> bool {
        let point = Point::new(magnify.position.0, magnify.position.1);
        if magnify.phase == Phase::Began {
            self.feed_pan.pinch = None;
            self.feed_pan.pinch_decided = false;
        }
        if !self.feed_pan.pinch_decided && !self.covered() {
            self.feed_pan.pinch_decided = true;
            self.feed_pan.pinch = self
                .tabs
                .iter()
                .find_map(|tab| {
                    if target != tab.data.presented_node
                        || target.is_none()
                        || !self.resource_visible(Resource::Session(tab.serial))
                    {
                        return None;
                    }
                    Some((Owner::Feed(tab.serial), Some(tab.data.diagram_at(point)?)))
                })
                .or_else(|| {
                    let source = self.preview_under(target, point)?;
                    let preview = self.views.preview(source)?;
                    Some((Owner::Preview(source), Some(preview.diagram_at(point)?)))
                });
        }
        let Some((owner, scene)) = self.feed_pan.pinch else {
            return false;
        };
        let retirement = self.md_retirement.tiles(self.wiring.hub());
        let mut changed = false;
        let mut lost = true;
        match owner {
            Owner::Feed(serial) => {
                let visible = self.resource_visible(Resource::Session(serial)) && !self.covered();
                if visible
                    && let Some(tab) = self
                        .tabs
                        .find_serial(serial)
                        .and_then(|i| self.tabs.get_mut(i))
                    && let Some(scene) = scene
                    && tab.data.pan_scene(scene.row) == Some(scene)
                {
                    lost = false;
                    if magnify.phase != Phase::Cancelled {
                        changed = tab
                            .data
                            .magnify_scene(scene, magnify.amount, point, retirement);
                    }
                }
            }
            Owner::Preview(source) => {
                let visible = self.preview_visible(source) && !self.covered();
                if visible
                    && let Some(preview) = self.views.preview_mut(source)
                    && let Some(scene) = scene
                    && preview.scene_current(scene)
                {
                    lost = false;
                    if magnify.phase != Phase::Cancelled {
                        changed = preview.magnify_scene(scene, magnify.amount, point, retirement);
                    }
                }
            }
        }
        if lost {
            self.feed_pan.pinch = Some((owner, None));
        }
        if matches!(magnify.phase, Phase::Ended | Phase::Cancelled) {
            self.feed_pan.pinch = None;
        }
        cx.handled_preserving_press();
        if changed {
            cx.request_frame();
        }
        true
    }

    /// The file tab whose visible preview presented the node `target`
    /// and shows `point`.
    fn preview_under(&self, target: Option<Id>, point: Point) -> Option<u64> {
        target?;
        self.views.iter().find_map(|view| {
            if !self.resource_visible(Resource::View(view.serial)) {
                return None;
            }
            let source = view.serial;
            let preview = self.views.preview(source)?;
            (target == preview.presented_node && preview.view.presented_clip().contains(point))
                .then_some(source)
        })
    }

    /// Whether the preview of the file tab `source` is on screen.
    pub(crate) fn preview_visible(&self, source: u64) -> bool {
        self.resource_visible(Resource::View(source))
            && self
                .views
                .preview(source)
                .is_some_and(|preview| preview.shown().is_some())
    }
}
