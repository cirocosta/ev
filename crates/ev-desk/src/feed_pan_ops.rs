//! Claim feed diagram gestures before horizontal workbench routing.
use crate::{app::Desk, feed::view::PanScene, panes::Resource};
use ev_draw::geom::Point;
use ev_host::{Event, ScrollPhase as Phase, ScrollUnit};
use ev_ui::{EventCx, Id};

#[derive(Default)]
// scroll phase, axis and pinch are tracked separately
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Input {
    owner: Option<(u64, Option<PanScene>)>,
    decided: bool,
    started: bool,
    cancelled: bool,
    vertical: bool,
    pinch: Option<(u64, Option<PanScene>)>,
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
            if let Some((serial, _)) = self.feed_pan.pinch {
                self.feed_pan.pinch = Some((serial, None));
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
                    self.tabs.iter().find_map(|tab| {
                        if target != tab.data.presented_node
                            || target.is_none()
                            || !self.resource_visible(Resource::Session(tab.serial))
                        {
                            return None;
                        }
                        if !tab.data.contains_presented(point) {
                            return None;
                        }
                        Some((tab.serial, tab.data.pan_at(point)))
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
            if horizontal
                && self
                    .feed_pan
                    .owner
                    .is_some_and(|(_, scene)| scene.is_none())
            {
                self.feed_pan.owner = None;
            }
        }
        let Some((serial, scene)) = self.feed_pan.owner else {
            return false;
        };
        let visible = self.resource_visible(Resource::Session(serial)) && !self.covered();
        let mut changed = false;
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
                    let unit = if scroll.unit == ScrollUnit::Lines {
                        40.0
                    } else {
                        1.0
                    };
                    tab.data.view().scroll_by(cx, -scroll.delta.1 * unit);
                    tab.data.reader_scrolled();
                }
            } else if let Some(scene) = scene
                && tab.data.pan_scene(scene.row) == Some(scene)
            {
                if !matches!(scroll.phase, Phase::MayBegin | Phase::Cancelled) {
                    let unit = if scroll.unit == ScrollUnit::Lines {
                        40.0
                    } else {
                        1.0
                    };
                    changed = tab.data.pan_scene_by(
                        scene,
                        -scroll.delta.0 * unit,
                        self.md_retirement.tiles(self.wiring.hub()),
                    );
                }
            } else {
                self.feed_pan.owner = Some((serial, None));
            }
        } else {
            self.feed_pan.owner = Some((serial, None));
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
            self.feed_pan.pinch = self.tabs.iter().find_map(|tab| {
                if target != tab.data.presented_node
                    || target.is_none()
                    || !self.resource_visible(Resource::Session(tab.serial))
                {
                    return None;
                }
                Some((tab.serial, Some(tab.data.diagram_at(point)?)))
            });
        }
        let Some((serial, scene)) = self.feed_pan.pinch else {
            return false;
        };
        let visible = self.resource_visible(Resource::Session(serial)) && !self.covered();
        let mut changed = false;
        if visible
            && let Some(tab) = self
                .tabs
                .find_serial(serial)
                .and_then(|i| self.tabs.get_mut(i))
            && let Some(scene) = scene
            && tab.data.pan_scene(scene.row) == Some(scene)
        {
            if magnify.phase != Phase::Cancelled {
                changed = tab.data.magnify_scene(
                    scene,
                    magnify.amount,
                    point,
                    self.md_retirement.tiles(self.wiring.hub()),
                );
            }
        } else {
            self.feed_pan.pinch = Some((serial, None));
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
}
