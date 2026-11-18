use std::sync::Arc;
use std::time::Duration;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::render::RenderStats;
use ev_draw::text::FixedShaper;
use ev_host::{Host, PointerKind, Script, Window, WindowOptions};

use super::*;
use crate::{App, Driver, PaintCx, Theme, Ui};

const SURFACE: Id = Id::new("selection");
const RANGE: Extent = [(1, 0, 0), (1, 0, 4)];

struct AppWithSelection {
    visible: bool,
}

impl App for AppWithSelection {
    fn build(&mut self, _: &mut Ui) {}

    fn paint(&mut self, cx: &mut PaintCx) {
        if self.visible && observing(cx.window(), Some(SURFACE)) {
            painted(cx.window(), RANGE);
        }
    }
}

#[derive(Default)]
struct Tracking {
    serial: u64,
    calls: u64,
    skip: bool,
    available: Vec<(u64, Time)>,
}

impl Presenter for Tracking {
    fn present(
        &mut self,
        _: &Frame,
        _: &Palette,
        _: &mut dyn Window,
        _: &FrameTime,
    ) -> RenderStats {
        self.calls += 1;
        if !std::mem::take(&mut self.skip) {
            self.serial += 1;
        }
        RenderStats::default()
    }

    fn serial(&self) -> u64 {
        self.serial
    }

    fn presented_at(&self, serial: u64) -> Option<Time> {
        self.available.iter().find(|p| p.0 == serial).map(|p| p.1)
    }
}

#[test]
fn drain_matches_late_reports_without_drawing() {
    let shaper = Arc::new(FixedShaper);
    let theme = Theme::dark(&*shaper);
    let mut script = Script::new(Driver::new(
        AppWithSelection { visible: true },
        Tracking::default(),
        shaper,
        Atlas::default(),
        Arena::new(Arc::new(HeapBlocks::new()), 1 << 14),
        WindowOptions::default(),
        theme,
    ));
    let window = script.windows()[0];
    while script.frame(window) {}
    let previous = script.handler().presenter().serial();
    assert!(previous > 0);
    start(window, SURFACE);
    let pointer = Pointer::new(PointerKind::Moved, (10.0, 10.0));
    applied(window, pointer, None, Some(RANGE));
    script.handler_mut().presenter_mut().skip = true;
    for visible in [true, true, false, true] {
        script.handler_mut().app_mut().visible = visible;
        script.host_mut().window(window).unwrap().request_frame();
        assert!(script.frame(window));
    }
    let late = Time::from_nanos(30);
    let early = Time::from_nanos(20);
    script.handler_mut().presenter_mut().available = vec![(previous + 3, late)];
    poll(window, script.handler().presenter());
    script.handler_mut().presenter_mut().available = vec![(previous + 1, early)];

    let calls = script.handler().presenter().calls;
    let frames = script.frames_delivered(window);
    let due = script.host_mut().now() + Duration::from_millis(10);
    script.host_mut().set_timer(due, DRAIN_TIMER);
    script.advance(Duration::from_millis(10));
    assert!(!script.window(window).unwrap().frame_requested());
    assert_eq!(script.handler().presenter().calls, calls);
    assert_eq!(script.frames_delivered(window), frames);

    let report = stop().unwrap();
    assert_eq!(report.draws.len(), 4);
    assert_eq!(report.draws[0].serial, None);
    assert_eq!(report.draws[0].presented, None);
    assert_eq!(report.draws[0].highlight.unwrap().generation, 1);
    assert!(report.draws[2].highlight.is_none());
    let first = report.first_presentations();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].serial, Some(previous + 1));
    assert_eq!(first[0].presented, Some(early));

    let due = script.host_mut().now() + Duration::from_millis(10);
    script.host_mut().set_timer(due, DRAIN_TIMER);
    script.advance(Duration::from_millis(10));
    assert!(!script.window(window).unwrap().frame_requested());
}
