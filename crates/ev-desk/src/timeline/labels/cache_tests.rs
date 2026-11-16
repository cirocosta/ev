//! the real cache/controller at capacity, without inventing screen geometry.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ev_draw::arena::HeapBlocks;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::{Batch, BoxFuture, DirectoryUpdate, SessionKey, Source, Wakes};

use super::*;

struct Empty;

impl Source for Empty {
    fn follow(
        &self,
        _key: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        _out: tokio::sync::mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        _out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }
}

fn context() -> ev_ui::Context {
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    let atlas = Atlas::default();
    let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
    let pool = Arc::new(ev_ui::surface::Pool::inline(
        Arc::clone(&shaper),
        atlas.clone(),
        arena.clone(),
    ));
    ev_ui::Context {
        shaper,
        shapes: Arc::new(ShapeCache::new(1 << 20)),
        atlas,
        arena,
        pool,
        scale: 1.0,
        waker: Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {})),
        appearance: ev_host::Appearance::Dark,
    }
}

fn basis() -> ChartBasis {
    ChartBasis {
        generation: 1,
        from: 0,
        to: 10,
        scroll: 0,
        width: 100,
        height: 100,
    }
}

fn cached(cx: &ev_ui::Context) -> Label {
    Label {
        chunk: ChunkBuilder::new().finish(Size::default(), &cx.arena),
        size: Size::default(),
    }
}

async fn done(what: &str, future: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .unwrap_or_else(|error| panic!("waiting for {what}: {error}"));
}

#[tokio::test]
async fn admission_finishes_before_eviction_and_pending_cache_keys_keep_their_arcs() {
    let cx = context();
    let hub = Hub::new(
        Arc::new(Empty),
        Wakes::new(|| {}),
        ev_live::Config::default(),
    );
    let inbox = Arc::new(Inbox::default());
    let mut labels = Labels::new(&hub, &cx, &Styles::new(&*cx.shaper), Arc::clone(&inbox));
    labels.admission = Admission::new(2);
    labels.set_active(true);
    labels.prepare_clock(basis(), 10_000, false);
    labels.map.insert(Arc::from("faxis"), Some(cached(&cx)));
    for n in 0..CAP - 1 {
        labels
            .map
            .insert(Arc::from(format!("sold{n}")), Some(cached(&cx)));
    }
    let axis = Arc::clone(labels.map.get_key_value("faxis").unwrap().0);
    labels.begin_paint();
    assert!(labels.get(Look::Span, "excluded").is_none());
    assert!(labels.get(Look::Faint, "axis").is_some());
    assert!(labels.get(Look::Range, "header").is_none());
    labels.flush();
    assert_eq!(labels.map.len(), 2);
    assert!(!labels.map.contains_key("sexcluded"));
    assert!(Arc::ptr_eq(
        &axis,
        labels.map.get_key_value("faxis").unwrap().0
    ));
    let pending = Arc::clone(labels.map.get_key_value("rheader").unwrap().0);
    let admitted = labels.admission.shared_keys();
    let identity = labels.sent;
    labels.begin_paint();
    assert!(labels.get(Look::Faint, "axis").is_some());
    assert!(labels.get(Look::Range, "header").is_none());
    labels.flush();
    assert_eq!(labels.sent, identity);
    assert!(Arc::ptr_eq(&admitted, &labels.admission.shared_keys()));
    assert!(Arc::ptr_eq(
        &pending,
        labels.map.get_key_value("rheader").unwrap().0
    ));
    let probe = labels.probe();
    done("actual missing-key batch posted", probe.posted_after(0)).await;
    let Some(crate::wiring::Mail::TimelineLabels(hint)) = inbox.pop() else {
        panic!("one actual completion hint");
    };
    assert!(hint.dispatch());
    labels.prepare_clock(basis(), 10_000, false);
    labels.begin_paint();
    assert!(labels.get(Look::Range, "header").is_some());
    assert!(labels.get(Look::Faint, "axis").is_some());
    labels.flush();
    assert!(labels.settled());
    drop(labels);
    done("normal close joins worker", probe.stopped()).await;
    assert_eq!(probe.work().jobs, 1);
}

#[tokio::test]
async fn excluded_missing_words_and_departed_none_do_not_strand_a_cached_current_set() {
    let cx = context();
    let hub = Hub::new(
        Arc::new(Empty),
        Wakes::new(|| {}),
        ev_live::Config::default(),
    );
    let mut labels = Labels::new(
        &hub,
        &cx,
        &Styles::new(&*cx.shaper),
        Arc::new(Inbox::default()),
    );
    labels.admission = Admission::new(2);
    labels.map.insert(Arc::from("rheader"), Some(cached(&cx)));
    labels.map.insert(Arc::from("faxis"), Some(cached(&cx)));
    labels.map.insert(Arc::from("sdeparted"), None);
    labels.set_active(true);
    labels.prepare_clock(basis(), 10_000, false);
    labels.begin_paint();
    for text in ["first", "second", "overflow", "overflow"] {
        assert!(labels.get(Look::Span, text).is_none());
    }
    assert!(labels.get(Look::Faint, "axis").is_some());
    assert!(labels.get(Look::Range, "header").is_some());
    labels.flush();
    assert!(
        labels.settled(),
        "all finally admitted chunks were used in this paint"
    );
    assert!(!labels.map.contains_key("sdeparted"));
    let probe = labels.probe();
    let work = probe.work();
    assert_eq!(
        (work.admitted, work.excluded_keys, work.overflow_occurrences),
        (2, 2, 2)
    );
    done(
        "complete cached descriptor consumed",
        probe.observed(labels.ownership, Some(labels.ticket)),
    )
    .await;
    drop(labels);
    done("parked service normal close", probe.stopped()).await;
    assert_eq!(probe.work().jobs, 0);
}

#[tokio::test]
async fn plain_runtime_drop_does_not_invent_a_join_receipt_for_held_native_work() {
    let cx = context();
    let hub = Hub::new(
        Arc::new(Empty),
        Wakes::new(|| {}),
        ev_live::Config::default(),
    );
    let inbox = Arc::new(Inbox::default());
    let mut labels = Labels::new(&hub, &cx, &Styles::new(&*cx.shaper), Arc::clone(&inbox));
    let probe = labels.probe();
    let held = probe.hold_header(probe::Phase::Native);
    labels.set_active(true);
    labels.prepare_clock(basis(), 10_000, false);
    labels.begin_paint();
    assert!(labels.get(Look::Range, "header").is_none());
    labels.flush();
    done("native call entered before runtime abort", held.entered()).await;
    let before = probe.work();
    drop(hub);
    drop(labels);
    let observer = probe.clone();
    let ended = tokio::time::timeout(
        Duration::from_secs(20),
        tokio::spawn(async move {
            observer.stopped().await;
        }),
    )
    .await
    .expect("whole async owner ended");
    assert!(ended.expect_err("no completed join receipt").is_panic());
    assert_eq!(probe.work().joined, before.joined);
    assert_eq!(probe.work().native_finished, before.native_finished);
    held.release();
    done(
        "detached native input owners actually released",
        probe.native_finished_after(before.native_finished),
    )
    .await;
    assert_eq!(probe.work().posts, 0);
    assert!(!inbox.waiting());
}
