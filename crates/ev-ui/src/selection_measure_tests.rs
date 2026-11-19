use std::sync::Arc;
use std::time::Duration;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::color::{Paint, Palette};
use ev_draw::frame::Frame;
use ev_draw::geom::{Point, Size};
use ev_draw::render::RenderStats;
use ev_draw::text::{FixedShaper, FontId, Lines, StyleRun, TextStyle, shape};
use ev_host::{Button, Event, Host, PointerKind, Script, Window, WindowOptions};

use super::*;
use crate::surface::{Change, Pool, Prepare, PrepareCx, Prepared, Row, RowList, Surface};
use crate::{App, Driver, PaintCx, Sizing, Style, SurfaceView, Theme, Ui};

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
    measured_calls: usize,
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
        if std::mem::take(&mut self.skip) {
            return RenderStats {
                skipped: true,
                ..RenderStats::default()
            };
        }
        self.serial += 1;
        RenderStats::default()
    }

    fn serial(&self) -> u64 {
        self.serial
    }

    fn present_measured(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> (RenderStats, Option<RenderTiming>) {
        self.measured_calls += 1;
        let stats = self.present(frame, palette, window, time);
        (
            stats,
            Some(RenderTiming {
                atlas_uploaded_bytes: self.measured_calls,
                ..RenderTiming::default()
            }),
        )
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
    assert!(report.draws[0].skipped);
    assert_eq!(report.draws[0].presented, None);
    assert_eq!(
        report.draws[0].render_timing.unwrap().atlas_uploaded_bytes,
        1
    );
    assert_eq!(report.draws[0].highlight.unwrap().generation, 1);
    assert!(report.draws[2].highlight.is_none());
    let first = report.first_presentations();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].serial, Some(previous + 1));
    assert_eq!(first[0].presented, Some(early));
    assert_eq!(first[0].render_timing.unwrap().atlas_uploaded_bytes, 2);

    let due = script.host_mut().now() + Duration::from_millis(10);
    script.host_mut().set_timer(due, DRAIN_TIMER);
    script.advance(Duration::from_millis(10));
    assert!(!script.window(window).unwrap().frame_requested());
    script.host_mut().window(window).unwrap().request_frame();
    assert!(script.frame(window));
    assert_eq!(script.handler().presenter().calls, calls + 1);
    assert_eq!(script.handler().presenter().measured_calls, 4);
}

#[derive(Clone)]
struct SelectionRow;

impl Row for SelectionRow {
    fn id(&self) -> u64 {
        1
    }

    fn rev(&self) -> u32 {
        0
    }

    fn depth(&self) -> u8 {
        0
    }
}

impl RowList for SelectionRow {
    type Row = Self;

    fn len(&self) -> usize {
        1
    }

    fn get(&self, index: usize) -> Option<Self> {
        (index == 0).then_some(Self)
    }
}

const TEXT: &str = "abcdefghijkl";

impl Prepare for SelectionRow {
    type Row = Self;

    fn estimate(&self, _: &Self, _: f32) -> f32 {
        32.0
    }

    fn prepare(&self, _: &Self, cx: &mut PrepareCx<'_>) -> Prepared {
        let style = TextStyle {
            font: FontId(0),
            size: 10.0,
            line_height: 16.0,
            paint: Paint::indexed(2),
            underline: false,
            strike: false,
            background: None,
        };
        let runs = [StyleRun { len: 12, style }];
        let shaped = Arc::new(shape(cx.shaper, TEXT, &runs));
        let mut lines = Lines::default();
        shaped.wrap(None, &mut lines);
        cx.builder.text(
            Point::new(80.0, 8.0),
            &shaped,
            &Arc::new(lines),
            cx.shaper,
            cx.atlas,
            cx.scale,
        );
        cx.builder.select_last_text(0);
        let chunk = cx.builder.finish(Size::new(cx.width, 32.0), cx.arena);
        Prepared {
            height: 32.0,
            chunk,
        }
    }
}

const VIEWPORT: Id = Id::new("viewport");
const BODY: Id = Id::new("body");

struct ClippedView {
    view: SurfaceView<SelectionRow, SelectionRow>,
    width: f32,
}

impl App for ClippedView {
    fn build(&mut self, ui: &mut Ui) {
        ui.container(
            VIEWPORT,
            &Style::column()
                .size(Sizing::Fixed(self.width), Sizing::GROW)
                .clip(),
            |ui| {
                ui.container(
                    BODY,
                    &Style::row().size(Sizing::Fixed(400.0), Sizing::GROW),
                    |ui| {
                        self.view.declare(ui);
                    },
                );
            },
        );
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        self.view.paint(cx);
    }
}

#[test]
fn clipped_selection_only_matches_the_revealed_serial() {
    let shaper = Arc::new(FixedShaper);
    let theme = Theme::dark(&*shaper);
    let atlas = Atlas::default();
    let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 14);
    let pool = Pool::inline(shaper.clone(), atlas.clone(), arena.clone());
    let mut surface = Surface::new(Arc::new(SelectionRow), &pool);
    surface.set_rows(
        SelectionRow,
        &[Change {
            old: 0..0,
            new: 0..1,
        }],
    );
    surface.scroll_to_top();
    let mut view = SurfaceView::new(SURFACE, surface);
    view.enable_selection(Paint::indexed(3), |_, _, range, _, out| {
        out.push_str(&TEXT[range.start as usize..range.end as usize]);
        true
    });
    let mut script = Script::new(Driver::new(
        ClippedView { view, width: 400.0 },
        Tracking::default(),
        shaper,
        atlas,
        arena,
        WindowOptions::default(),
        theme,
    ));
    let window = script.windows()[0];
    while script.frame(window) {
        pool.run_pending(8);
    }
    start(window, Id::within(Id::within(VIEWPORT, BODY), SURFACE));
    for (stamp, kind, x) in [
        (1, PointerKind::Down, 86.1),
        (2, PointerKind::Moved, 98.1),
        (3, PointerKind::Moved, 110.1),
        (4, PointerKind::Moved, 122.1),
        (5, PointerKind::Up, 122.1),
    ] {
        let pointer = Pointer::new(kind, (x, 16.0))
            .with_button(Button::Left)
            .with_time(Time::from_nanos(stamp));
        script.send(window, Event::Pointer(pointer));
    }
    script.handler_mut().app_mut().width = 40.0;
    assert!(script.frame(window));
    let hidden = script.handler().presenter().serial();
    script.handler_mut().app_mut().width = 400.0;
    script.host_mut().window(window).unwrap().request_frame();
    assert!(script.frame(window));
    let reveal = script.handler().presenter().serial();
    script.handler_mut().presenter_mut().available = vec![
        (hidden, Time::from_nanos(20)),
        (reveal, Time::from_nanos(30)),
    ];
    script.command(ev_host::Command::Timer(DRAIN_TIMER));
    let report = stop().unwrap();
    assert_eq!(report.applied.iter().filter(|r| r.changed).count(), 3);
    assert_eq!(
        script
            .handler_mut()
            .app_mut()
            .view
            .measured_selection()
            .as_deref(),
        Some("bcdefg")
    );
    assert!(report.draws[0].presented.is_some());
    assert!(report.draws[0].highlight.is_none());
    let first = report.first_presentations();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].serial, Some(reveal));
    assert_eq!(
        first[0].highlight.unwrap().source,
        Source::Pointer(Time::from_nanos(4))
    );
    assert_eq!(first[0].presented, Some(Time::from_nanos(30)));
}

#[test]
fn a_stationary_edge_drag_attributes_new_extents_without_pointer_packets() {
    let window = WindowId(1);
    let pointer = Pointer::new(PointerKind::Moved, (0.0, 0.0));
    let extended = [RANGE[0], (2, 0, 5)];
    let contracted = [RANGE[0], (2, 0, 2)];
    start(window, SURFACE);
    applied(window, pointer, None, Some(RANGE));
    // The outside move is coalesced with the first scroll update.
    edge(window, Some(RANGE), Some(extended));
    painted(window, extended);
    let first = ACTIVE.with(|active| active.borrow().as_ref().unwrap().frame.unwrap());
    edge(window, Some(extended), Some(extended));
    painted(window, extended);
    let still = ACTIVE.with(|active| active.borrow().as_ref().unwrap().frame.unwrap());
    edge(window, Some(extended), Some(contracted));
    painted(window, contracted);
    let last = ACTIVE.with(|active| active.borrow().as_ref().unwrap().frame.unwrap());
    let report = stop().unwrap();

    assert_eq!(report.applied.len(), 1);
    assert_eq!(report.edge_changes, 2);
    assert_eq!(first.source, Source::Edge(1));
    assert_eq!(first.generation, still.generation);
    assert_eq!(last.source, Source::Edge(2));
    assert_eq!(first.generation + 1, last.generation);
}

#[test]
fn record_limits_preserve_coverage_counts() {
    let window = WindowId(1);
    start(window, SURFACE);
    let stamp = |n| Time::from_nanos(u64::try_from(n).unwrap());
    let record = |serial: Option<usize>| Draw {
        time: FrameTime::new(stamp(0), stamp(0), 0),
        phases: PhaseTimes::default(),
        begin: stamp(0),
        end: stamp(0),
        serial: serial.map(|n| stamp(n).as_nanos()),
        skipped: false,
        render_timing: None,
        highlight: None,
        presented: None,
    };
    for n in 1..=PENDING + 2 {
        draw(window, record(Some(n)));
    }
    let presented = stamp(10);
    let mut presenter = Tracking::default();
    presenter.available = (1..=PENDING + 2)
        .map(|n| (stamp(n).as_nanos(), presented))
        .collect();
    poll(window, &presenter);
    draw(window, record(Some(PENDING + 3)));
    presenter.available = vec![(stamp(PENDING + 3).as_nanos(), presented)];
    poll(window, &presenter);
    for _ in PENDING + 4..=RECORDS + 3 {
        draw(window, record(None));
    }
    for n in 1..=RECORDS + 2 {
        let pointer = Pointer::new(PointerKind::Moved, (0.0, 0.0)).with_time(stamp(n));
        if n <= RECORDS + 1 {
            received(window, pointer, || pointer.time);
        }
        applied(window, pointer, None, None);
    }
    let report = stop().unwrap();
    assert_eq!(report.evicted, 2);
    assert_eq!(report.overflow, 6);
    assert_eq!(report.draws.len(), RECORDS);
    assert_eq!(report.received.len(), RECORDS);
    assert_eq!(report.applied.len(), RECORDS);
    assert!(
        report.draws[..2]
            .iter()
            .all(|draw| draw.presented.is_none())
    );
    assert!(
        report.draws[2..PENDING + 3]
            .iter()
            .all(|draw| draw.presented == Some(presented))
    );
    assert_eq!(report.received[RECORDS - 1].pointer.time, stamp(RECORDS));
    assert_eq!(report.applied[RECORDS - 1].pointer.time, stamp(RECORDS));
}
