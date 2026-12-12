//! these preflights exercise real publication and renderer visibility before
//! the cases may report timing. No gauge sample runs in these tests.

use super::*;
use crate::perf::preview_expand::{fixture, open_at};
use ev_draw::image::{ImageState, Pixels, TextureFactory};
use std::any::Any;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex, mpsc};

struct UploadGate {
    armed: AtomicBool,
    entered: mpsc::Sender<()>,
    released: Mutex<bool>,
    release: Condvar,
}

impl TextureFactory for UploadGate {
    fn create(&self, _: &Pixels) -> Result<Box<dyn Any + Send + Sync>, String> {
        if self.armed.load(Ordering::Acquire) {
            self.entered.send(()).expect("upload entered");
            let mut released = self.released.lock().expect("release");
            while !*released {
                let (next, timeout) = self
                    .release
                    .wait_timeout(released, Duration::from_secs(20))
                    .expect("upload release");
                assert!(!timeout.timed_out(), "held upload not released");
                released = next;
            }
        }
        Ok(Box::new(()))
    }
}

impl UploadGate {
    fn new() -> (Arc<Self>, mpsc::Receiver<()>) {
        let (entered, receiver) = mpsc::channel();
        (
            Arc::new(Self {
                armed: AtomicBool::new(false),
                entered,
                released: Mutex::new(false),
                release: Condvar::new(),
            }),
            receiver,
        )
    }
    fn release(&self) {
        *self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.release.notify_all();
    }
}

struct ReleaseUpload(Arc<UploadGate>);
impl Drop for ReleaseUpload {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn modal_keys(window: &ImageWorld<NullPresenter>) -> Vec<ImageKey> {
    let expected = window.expected();
    let fitted = fitted_keys(window);
    window
        .world
        .script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .iter()
        .filter_map(|draw| match draw {
            // retained inline fallback pixels share the modal clip, but are
            // not evidence that the new fitted tiles have published.
            ev_draw::render::Drawn::Image(_, slot, key)
                if fitted.contains(key)
                    && slot
                        .clip
                        .iter()
                        .zip([
                            expected.canvas.x,
                            expected.canvas.y,
                            expected.canvas.w,
                            expected.canvas.h,
                        ])
                        .all(|(a, b)| (*a - b).abs() <= 0.5) =>
            {
                Some(*key)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn full_scene_waits_for_real_upload_publication_and_resolves_every_fitted_tile() {
    let mut window = ImageWorld::null();
    let (gate, entered) = UploadGate::new();
    let _release = ReleaseUpload(Arc::clone(&gate));
    window.images.attach_textures(gate.clone());
    let point = fixture(&mut window);
    assert!(
        window.images.wait_idle(Duration::from_secs(20)),
        "already-demanded inline work"
    );
    gate.armed.store(true, Ordering::Release);
    window.arm_modal(WIDTH);
    super::super::pointer(&mut window.world, ev_host::PointerKind::Down, point);
    super::super::pointer(&mut window.world, ev_host::PointerKind::Up, point);
    window.pump();
    entered
        .recv_timeout(Duration::from_secs(20))
        .expect("renderer demanded modal upload");
    window.pump();
    assert_eq!(window.slot.load(Ordering::Acquire) & READY, 0);
    assert!(modal_keys(&window).is_empty(), "held images cannot resolve");
    assert!(window.world.stats().render.images_missing > 0);
    gate.release();
    window.modal();
    assert!(
        window.images.wait_idle(Duration::from_secs(20)),
        "demanded modal work"
    );
    let keys = modal_keys(&window);
    assert_eq!(keys.len(), window.expected().tiles as usize);
    let doc = window
        .world
        .desk()
        .shown_preview()
        .expect("preview")
        .document()
        .clone();
    let row = doc.ids[0];
    let layout = window
        .world
        .desk()
        .shown_preview()
        .expect("preview")
        .expansion_key(row)
        .expect("key");
    let scene = window
        .world
        .desk()
        .pictures
        .ready_layout(layout)
        .expect("scene");
    let expected = window.expected();
    let grid = scene.grid(expected.fit * 2.0);
    let mut wanted = Vec::new();
    for y in 0..grid.rows {
        for x in 0..grid.cols {
            wanted.push(crate::pictures::Pictures::tile_key(
                layout,
                true,
                expected.fit * 2.0,
                (x, y),
            ));
        }
    }
    assert_eq!(keys, wanted);
    assert!(
        keys.iter()
            .all(|key| matches!(window.images.peek(*key), ImageState::Ready(_)))
    );
    assert_eq!(window.world.stats().render.images_missing, 0);
    assert_eq!(window.pump(), 0, "ready fixture requests no idle frame");
}

#[test]
fn invalidated_revision_and_resize_need_a_new_current_paint_and_owner() {
    let mut window = ImageWorld::null();
    let point = fixture(&mut window);
    window.arm_modal(WIDTH);
    open_at(&mut window, point);
    assert_eq!(modal_keys(&window), fitted_keys(&window));
    // warm observations still need all the fitted draws in the modal clip.
    let frames = window.world.frames();
    window.arm_modal(WIDTH);
    window.modal();
    assert!(window.world.frames() > frames);
    assert_eq!(modal_keys(&window), fitted_keys(&window));
    let previous = Arc::downgrade(
        &window
            .world
            .desk()
            .shown_preview()
            .expect("preview")
            .expanded
            .as_ref()
            .expect("modal")
            .observer,
    );
    window
        .world
        .desk()
        .shown_preview_mut()
        .expect("preview")
        .expanded
        .as_mut()
        .expect("modal")
        .changed();
    assert!(
        !modal_ready(window.world.script.handler().app(), WIDTH, HEIGHT),
        "retained chunk is stale"
    );
    window.arm_modal(WIDTH);
    window.modal();
    assert_eq!(modal_keys(&window), fitted_keys(&window));
    window.arm_modal(1100.0);
    window
        .world
        .script
        .resize(window.world.window, (1100.0, HEIGHT), 2.0);
    assert_eq!(
        window.slot.load(Ordering::Acquire) & READY,
        0,
        "old geometry rejected in frame callback"
    );
    window.modal();
    assert_eq!(modal_keys(&window), fitted_keys(&window));
    window.world.desk().dismiss_expansion(false);
    window.inline();
    let point = inline_point(window.world.desk()).expect("returned inline");
    window.arm_modal(1100.0);
    open_at(&mut window, point);
    assert_eq!(modal_keys(&window), fitted_keys(&window));
    let next = &window
        .world
        .desk()
        .shown_preview()
        .expect("preview")
        .expanded
        .as_ref()
        .expect("modal")
        .observer;
    assert!(!previous.ptr_eq(&Arc::downgrade(next)));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "explicit unmeasured offscreen Metal preflight"]
fn metal_setup_publishes_the_full_scene_without_timing() {
    use ev_ui::Presenter;

    let mut window = ImageWorld::metal().expect("offscreen Metal device");
    let point = fixture(&mut window);
    window.arm_modal(WIDTH);
    open_at(&mut window, point);
    window.idle();
    assert!(window.try_idle(), "explicit Metal setup GPU completion");
    let check = |window: &ImageWorld<ev_ui::MetalPresenter>| {
        // Metal exposes aggregate image counts, including inline content.
        // check the fitted keys in the store separately.
        let render = window.world.stats().render;
        let fitted = fitted_keys(window);
        assert_eq!(fitted.len(), window.expected().tiles as usize);
        assert!(
            fitted
                .iter()
                .all(|key| matches!(window.images.peek(*key), ImageState::Ready(_)))
        );
        assert!(render.images >= window.expected().tiles);
        assert_eq!(render.images_missing, 0);
        let images = window.images.stats();
        eprintln!(
            "offscreen Metal/CoreText setup {:?} total_image_draws={} total_missing={} fitted_keys_ready_in_store={} loads={} pending={}",
            window.expected(),
            render.images,
            render.images_missing,
            fitted.len(),
            images.loads,
            images.pending
        );
    };
    check(&window);

    // a second observation of the same pose needs its own tile evidence.
    let serial = window.world.script.handler().presenter().serial();
    window.arm_modal(WIDTH);
    window.modal();
    window.idle();
    assert!(window.world.script.handler().presenter().serial() > serial);
    check(&window);
}

fn fitted_keys<P: Present>(window: &ImageWorld<P>) -> Vec<ImageKey> {
    let expected = window.expected();
    let scene = window
        .world
        .script
        .handler()
        .app()
        .pictures
        .ready_layout(expected.key)
        .expect("accepted scene");
    let grid = scene.grid(expected.fit * 2.0);
    (0..grid.rows)
        .flat_map(|y| {
            (0..grid.cols).map(move |x| {
                crate::pictures::Pictures::tile_key(expected.key, true, expected.fit * 2.0, (x, y))
            })
        })
        .collect()
}

#[test]
fn no_attached_renderer_store_cannot_claim_ready_or_start_modal_loads() {
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 20);
    let atlas = Atlas::default();
    let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
    let mut window = build(
        Arc::new(FixedShaper),
        atlas,
        arena,
        ImageStore::new(),
        NullPresenter(renderer),
        |_| true,
    );
    let point = fixture(&mut window);
    let loads = window.images.stats().loads;
    window.arm_modal(WIDTH);
    super::super::pointer(&mut window.world, ev_host::PointerKind::Down, point);
    super::super::pointer(&mut window.world, ev_host::PointerKind::Up, point);
    window.pump();
    assert!(
        window
            .world
            .desk()
            .shown_preview()
            .expect("preview")
            .expanded
            .as_ref()
            .expect("selected modal")
            .drawn
            .is_some()
    );
    let keys = fitted_keys(&window);
    assert!(keys.iter().all(|key| window.images.contains(*key)));
    assert!(
        keys.iter()
            .all(|key| matches!(window.images.peek(*key), ImageState::Pending { .. }))
    );
    assert_eq!(
        window.images.stats().loads,
        loads,
        "renderer without a store issued no tile demands"
    );
    assert_eq!(window.slot.load(Ordering::Acquire) & READY, 0);
    assert_eq!(window.world.stats().render.images, 0);
    assert!(window.world.stats().render.images_missing >= window.expected().tiles);
}

#[test]
fn withheld_real_completion_wake_leaves_ready_pixels_unpublished_until_forwarded() {
    let mut window = ImageWorld::null();
    let (gate, entered) = UploadGate::new();
    let _release = ReleaseUpload(Arc::clone(&gate));
    window.images.attach_textures(gate.clone());
    let point = fixture(&mut window);
    assert!(
        window.images.wait_idle(Duration::from_secs(20)),
        "inline demanded work"
    );
    gate.armed.store(true, Ordering::Release);
    window.arm_modal(WIDTH);
    super::super::pointer(&mut window.world, ev_host::PointerKind::Down, point);
    super::super::pointer(&mut window.world, ev_host::PointerKind::Up, point);
    window.pump();
    entered
        .recv_timeout(Duration::from_secs(20))
        .expect("visible modal upload held");
    window.pump();
    let (completed, publication) = mpsc::channel();
    window.images.set_waker(Arc::new(move || {
        let _ = completed.send(());
    }));
    while window.received.try_recv().is_ok() {}
    window.slot.fetch_and(!OBSERVE, Ordering::AcqRel);
    gate.release();
    assert!(
        window.images.wait_idle(Duration::from_secs(20)),
        "already-demanded held tiles finish"
    );
    publication
        .recv_timeout(Duration::from_secs(20))
        .expect("real completion recorded but not forwarded");
    let keys = fitted_keys(&window);
    assert!(
        keys.iter()
            .all(|key| matches!(window.images.peek(*key), ImageState::Ready(_)))
    );
    window.pump();
    assert_eq!(
        window.slot.load(Ordering::Acquire) & READY,
        0,
        "ready pixels alone cannot publish a new prepared canvas"
    );
    assert!(
        modal_keys(&window).is_empty(),
        "the last painted frame still missed the held keys"
    );
    let waker = window.world.desk().cx.waker.clone();
    let forward = waker.clone();
    window.images.set_waker(Arc::new(move || forward.wake()));
    waker.wake(); // forward the real publication whose notification was held.
    window.modal();
    assert_eq!(modal_keys(&window), keys);
    assert_eq!(window.world.stats().render.images_missing, 0);
    assert_eq!(
        window.pump(),
        0,
        "no repeated observation without another completion"
    );
}

#[test]
fn false_backend_drain_is_not_successful_idle() {
    let mut window = ImageWorld::null();
    window.drain = |_| false;
    assert!(!(window.drain)(window.world.script.handler().presenter()));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| window.idle()));
    window.drain = |_| true;
    assert!(
        result.is_err(),
        "a backend drain timeout must fail the perf case"
    );
}

#[test]
fn poisoned_upload_release_remains_safe_for_cleanup() {
    let (gate, _) = UploadGate::new();
    let worker_gate = Arc::clone(&gate);
    assert!(
        std::thread::spawn(move || {
            let _locked = worker_gate.released.lock().expect("gate lock");
            panic!("worker failed while holding gate mutex");
        })
        .join()
        .is_err()
    );
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gate.release()));
    assert!(
        result.is_ok(),
        "cleanup must recover the poisoned gate mutex"
    );
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _release = ReleaseUpload(Arc::clone(&gate));
        panic!("original assertion with poisoned gate");
    }))
    .expect_err("original assertion remains");
    assert_eq!(
        failed.downcast_ref::<&str>(),
        Some(&"original assertion with poisoned gate")
    );
    assert!(
        *gate
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    );
}

#[test]
fn final_false_drain_fails_but_does_not_replace_an_existing_panic() {
    let failed = std::panic::catch_unwind(|| {
        let mut window = ImageWorld::null();
        window.drain = |_| false;
        drop(window);
    });
    assert!(failed.is_err(), "final drain timeout cannot report success");
    let failed = std::panic::catch_unwind(|| {
        let mut window = ImageWorld::null();
        window.drain = |_| false;
        panic!("original fixture failure");
    })
    .expect_err("the original failure remains");
    assert_eq!(
        failed.downcast_ref::<&str>(),
        Some(&"original fixture failure")
    );
}

#[test]
fn upload_release_guard_unblocks_a_held_worker_during_unwind() {
    let (gate, entered) = UploadGate::new();
    gate.armed.store(true, Ordering::Release);
    let worker_gate = Arc::clone(&gate);
    let worker = std::thread::spawn(move || {
        worker_gate.create(&Pixels::from_straight(1, 1, vec![0; 4]).expect("pixels"))
    });
    entered
        .recv_timeout(Duration::from_secs(20))
        .expect("worker is held");
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _release = ReleaseUpload(Arc::clone(&gate));
        panic!("pre-release assertion");
    }));
    assert!(failed.is_err());
    assert!(worker.join().expect("released worker finishes").is_ok());
}
