//! Complete-view retirement and fit bounds, with no production probe state.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Waker};
use ev_live::{Config, Firehose, Hub, Params, Wakes};
use ev_ui::{Context, surface::Pool};

use super::*;

#[derive(Default)]
pub(super) struct DropNote(Option<mpsc::Sender<std::thread::ThreadId>>);
impl Drop for DropNote {
    fn drop(&mut self) {
        if let Some(sender) = &self.0 {
            let _ = sender.send(std::thread::current().id());
        }
    }
}

fn context() -> Context {
    let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 14);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    Context {
        shaper: Arc::clone(&shaper),
        shapes: Arc::new(ShapeCache::new(1 << 18)),
        pool: Arc::new(Pool::inline(
            Arc::clone(&shaper),
            atlas.clone(),
            arena.clone(),
        )),
        atlas,
        arena,
        scale: 2.0,
        appearance: Appearance::Dark,
        waker: Waker::new(Arc::default(), Arc::new(|| {})),
    }
}

#[test]
fn close_retains_the_complete_view_scene_document_and_current_keys_until_worker_drop() {
    retire_owner(false);
}

#[test]
fn whole_preview_teardown_retains_the_modal_and_active_find_until_worker_drop() {
    retire_owner(true);
}

fn retire_owner(whole_preview: bool) {
    let cx = context();
    let pictures = Arc::new(Pictures::none());
    let doc = Arc::new(ev_live::row::document::derive("# Keep me\n"));
    let doc_weak = Arc::downgrade(&doc);
    let scene = Arc::new(ev_raster::diagram::layout("flowchart LR\nA-->B").expect("diagram"));
    let mut expanded = Box::new(Expanded::new(
        &cx,
        &Styles::new(&*cx.shaper),
        &pictures,
        9,
        ImageKey::of(b"layout"),
        scene,
        doc,
    ));
    let weak = Arc::downgrade(&expanded.scene);
    let observer = Arc::downgrade(&expanded.observer);
    let keys = Arc::new(Keys(vec![ImageKey::of(b"tile")]));
    let keys_weak = Arc::downgrade(&keys);
    expanded.observer.publish(0, keys).expect("active");
    let (sent, dropped) = mpsc::channel();
    expanded.dropped = DropNote(Some(sent));
    let source = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..Params::default()
    }));
    source.pause_live();
    let hub = Hub::new(source, Wakes::new(|| {}), Config::default());
    let retirement = Retirement::default();
    retirement.hold(true);
    if whole_preview {
        let mut preview = super::super::MdPreview::new(
            &cx,
            &Styles::new(&*cx.shaper),
            &pictures,
            ev_live::SessionKey::new("alpha", "preview"),
            0,
        );
        preview.expanded = Some(expanded);
        preview.start_search(&cx.waker);
        retirement.retire(&hub, Box::new(preview));
    } else {
        retirement.expanded(&hub, expanded);
    }
    assert!(weak.upgrade().is_some());
    assert!(doc_weak.upgrade().is_some());
    assert!(keys_weak.upgrade().is_some());
    assert_eq!(
        pictures.sample_expanded(&cx.waker),
        None,
        "closed route cannot wake"
    );
    assert!(dropped.try_recv().is_err());
    retirement.hold(false);
    let thread = dropped
        .recv_timeout(Duration::from_secs(20))
        .expect("full-view fields destroyed");
    assert_ne!(thread, std::thread::current().id());
    assert!(weak.upgrade().is_none());
    assert!(doc_weak.upgrade().is_none());
    assert!(keys_weak.upgrade().is_none());
    assert!(observer.upgrade().is_none());
}

#[test]
fn independent_fit_has_no_inline_floor_and_visits_only_a_window_sized_tile_grid() {
    for scene in [
        (60.0, 40.0),
        (60_000.0, 40.0),
        (40.0, 60_000.0),
        (60_000.0, 40_000.0),
    ] {
        for window in [(360.0, 240.0), (1200.0, 800.0)] {
            let (width, height, fit) = fitted(scene, window);
            assert!(fit > 0.0 && fit <= 1.0);
            assert!(width <= (window.0 - 96.0).max(1.0) + 0.01);
            assert!(height <= (window.1 - 96.0).max(1.0) + 0.01);
            if scene.0 > 1000.0 || scene.1 > 1000.0 {
                assert!(fit < 0.75);
            }
            for scale in [1.0f32, 2.0] {
                let cols = (width * scale / 512.0).ceil();
                let rows = (height * scale / 512.0).ceil();
                assert!(cols <= ((window.0 - 96.0) * scale / 512.0).ceil());
                assert!(rows <= ((window.1 - 96.0) * scale / 512.0).ceil());
            }
        }
    }
}

#[test]
fn a_preparation_resumed_after_close_cannot_register_or_recreate_notifications() {
    use ev_draw::chunk::ChunkBuilder;
    use ev_draw::geom::Scale;
    use ev_ui::surface::{Prepare, PrepareCx};
    let cx = context();
    let pictures = Arc::new(Pictures::none());
    let mut expanded = Expanded::new(
        &cx,
        &Styles::new(&*cx.shaper),
        &pictures,
        9,
        ImageKey::of(b"layout"),
        Arc::new(ev_raster::diagram::layout("flowchart LR\nA-->B").expect("diagram")),
        Arc::new(Document::default()),
    );
    let row = expanded.row.clone();
    let (entered, started) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let shaper = Arc::clone(&cx.shaper);
    let (atlas, arena) = (cx.atlas.clone(), cx.arena.clone());
    let styles = Styles::new(&*shaper);
    let work = std::thread::spawn(move || {
        entered.send(()).expect("entered");
        held.recv_timeout(Duration::from_secs(20)).expect("release");
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &*shaper,
            atlas: &atlas,
            arena: &arena,
            scale: Scale(2.0),
            width: 640.0,
        };
        let prepared = prepare::CanvasPrepare { styles }.prepare(&row, &mut cx);
        assert_eq!(prepared.chunk.images(), []);
    });
    started
        .recv_timeout(Duration::from_secs(20))
        .expect("worker paused");
    expanded.close();
    drop(expanded);
    release.send(()).expect("release");
    work.join().expect("worker");
    assert_eq!(pictures.store().stats().entries, 0);
    assert_eq!(pictures.store().stats().loads, 0);
    assert_eq!(pictures.sample_expanded(&cx.waker), None);
}

#[test]
fn close_after_publication_allows_only_the_admitted_finite_grid_without_demands_or_reports() {
    use ev_draw::chunk::ChunkBuilder;
    use ev_draw::frame::Frame;
    use ev_draw::geom::{Scale, Size};
    use ev_draw::image::FrameImages;
    use ev_ui::surface::{Prepare, PrepareCx};
    let cx = context();
    let pictures = Arc::new(Pictures::none());
    let mut source = String::from("flowchart LR\n");
    for n in 0..20 {
        use std::fmt::Write as _;
        writeln!(source, "A{n}-->A{};", n + 1).expect("source");
    }
    let diagram = Arc::new(ev_raster::diagram::layout(&source).expect("scene"));
    let (_, height, fit) = fitted(diagram.size(), (360.0, 240.0));
    let grid = diagram.grid(fit * 2.0);
    let count = usize::try_from(grid.cols * grid.rows).expect("window grid");
    assert!(count > 1);
    let mut expanded = Expanded::new(
        &cx,
        &Styles::new(&*cx.shaper),
        &pictures,
        9,
        ImageKey::of(b"layout"),
        diagram,
        Arc::new(Document::default()),
    );
    expanded.row.fit = fit;
    expanded.row.height = height;
    let row = expanded.row.clone();
    let (entered, started) = mpsc::channel();
    let (release, held) = mpsc::channel();
    *expanded.observer.published_hook.lock() = Some(Box::new(move || {
        entered.send(()).expect("published");
        held.recv_timeout(Duration::from_secs(20))
            .expect("release admitted prepare");
    }));
    let (shaper, atlas, arena) = (Arc::clone(&cx.shaper), cx.atlas.clone(), cx.arena.clone());
    let styles = Styles::new(&*shaper);
    let work = std::thread::spawn(move || {
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &*shaper,
            atlas: &atlas,
            arena: &arena,
            scale: Scale(2.0),
            width: 264.0,
        };
        prepare::CanvasPrepare { styles }.prepare(&row, &mut cx)
    });
    started
        .recv_timeout(Duration::from_secs(20))
        .expect("published before close");
    let notes = pictures.noted_rows();
    expanded.close();
    release.send(()).expect("finish finite admitted work");
    let prepared = work.join().expect("worker");
    assert_eq!(prepared.chunk.images().len(), count);
    assert_eq!(
        pictures.store().stats().entries,
        count,
        "only the admitted window grid registered"
    );
    let mut frame = Frame::new();
    frame.begin(Size::new(360.0, 240.0), Scale(2.0), Rgba::TRANSPARENT);
    let slot = frame.slot(Slot::new(
        Point::default(),
        Rect::new(0.0, 0.0, 264.0, height),
        1.0,
    ));
    frame.draw(&prepared.chunk, slot);
    FrameImages::new().resolve(None, &frame);
    assert_eq!(pictures.store().stats().loads, 0);
    assert_eq!(pictures.noted_rows(), notes);
    assert_eq!(pictures.sample_expanded(&cx.waker), None);
    assert!(
        expanded
            .observer
            .publish(0, Arc::new(Keys(Vec::new())))
            .is_none()
    );
    assert!(expanded.declared.is_none());
}

#[cfg(feature = "linux-sdl-capture")]
#[test]
fn canceled_primary_gesture_cannot_fit_the_modal_on_release() {
    use ev_host::{Event, Pointer, PointerKind};

    let cx = context();
    let pictures = Arc::new(Pictures::none());
    let diagram = Arc::new(ev_raster::diagram::layout("flowchart LR\nA-->B").unwrap());
    let mut view = Expanded::new(
        &cx,
        &Styles::new(&*cx.shaper),
        &pictures,
        1,
        ImageKey::of(b"cancel-primary"),
        diagram,
        None,
    );
    view.fit_rect = Some(Rect::new(20.0, 20.0, 50.0, 24.0));
    view.viewport.magnify(1.0, Point::default());
    let down = Event::Pointer(Pointer::new(PointerKind::Down, (30.0, 30.0)));
    let up = Event::Pointer(Pointer::new(PointerKind::Up, (30.0, 30.0)));

    assert!(!view.input(&down));
    assert!(view.cancel_primary());
    assert!(!view.input(&up));
    assert_eq!(view.viewport.zoom, 2.0);

    assert!(!view.input(&down));
    assert!(view.input(&up));
    assert_eq!(view.viewport.zoom, 1.0);
}
