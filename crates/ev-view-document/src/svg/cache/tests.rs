use super::*;
use ev_gui::{
    AppContext as _, Context, IntoElement, ParentElement, Render, Styled, TestAppContext, div, px,
};

pub(in crate::svg) fn peek(hash: u64, cx: &App) -> Status {
    cx.global::<Cache>().entries[&hash].state.clone()
}

fn source(index: u64) -> Arc<str> {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="4"><title>{index}</title><rect width="8" height="4" fill="red"/></svg>"#).into()
}

struct Gallery {
    first: u64,
    count: u64,
    mounted: bool,
    sources: bool,
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut root = div().w(px(200.)).flex().flex_col();
        if self.mounted {
            for index in self.first..self.first + self.count {
                let block = crate::markdown::Block::Svg {
                    source: source(index),
                    hash: index,
                    size: None,
                };
                let diagrams = if self.sources {
                    crate::markdown::Diagrams::new(
                        std::rc::Rc::new(std::collections::HashSet::from([index])),
                        None,
                    )
                } else {
                    crate::markdown::Diagrams::default()
                };
                root = root.child(crate::markdown::render_block(&block, &diagrams));
            }
        }
        root
    }
}

#[ev_gui::test]
fn source_and_unmounted_panels_do_not_admit_jobs(cx: &mut TestAppContext) {
    let (gallery, cx) = cx.add_window_view(|_, _| Gallery {
        first: 0,
        count: 3,
        mounted: true,
        sources: true,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert!(!cx.has_global::<Cache>());
    });
    gallery.update(cx, |gallery, cx| {
        gallery.mounted = false;
        gallery.sources = false;
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert!(!cx.has_global::<Cache>());
    });
    gallery.update(cx, |gallery, cx| {
        gallery.mounted = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    let original = cx.update(|_, cx| {
        let cache = cx.global::<Cache>();
        assert_eq!(cache.entries.len(), 3);
        image_ids(cache)
    });
    for sources in [true, false] {
        gallery.update(cx, |gallery, cx| {
            gallery.sources = sources;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            let cache = cx.global::<Cache>();
            assert_eq!((cache.pending, cache.running), (0, 0));
            assert_eq!(image_ids(cache), original);
        });
    }
}

fn image_ids(cache: &Cache) -> Vec<ev_gui::ImageId> {
    (0..3)
        .map(|hash| {
            let Status::Ready(raster) = &cache.entries[&hash].state else {
                panic!("every mounted preview must be ready")
            };
            raster.image.id
        })
        .collect()
}

#[ev_gui::test]
fn saturated_queue_eventually_draws_every_panel(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Gallery {
        first: 0,
        count: 19,
        mounted: true,
        sources: false,
    });
    for _ in 0..24 {
        cx.update(|window, cx| {
            window.draw(cx).clear();
            let cache = cx.global::<Cache>();
            assert!(cache.pending <= MAX_PENDING);
            assert!(cache.running <= MAX_RUNNING);
        });
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let cache = cx.global::<Cache>();
        assert_eq!(
            cache.entries.len(),
            19,
            "deferred panels must retry after worker completion"
        );
        assert_eq!((cache.pending, cache.running), (0, 0));
        assert!(
            cache
                .entries
                .values()
                .all(|e| matches!(e.state, Status::Ready(_)))
        );
        assert_eq!(cache.deferred, [] as [EntityId; 0]);
    });
}

#[ev_gui::test]
fn two_views_share_pending_work_and_completed_image(cx: &mut TestAppContext) {
    struct Pair(ev_gui::Entity<Gallery>, ev_gui::Entity<Gallery>);
    impl Render for Pair {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().child(self.0.clone()).child(self.1.clone())
        }
    }
    let a = cx.new(|_| Gallery {
        first: 0,
        count: 1,
        mounted: false,
        sources: false,
    });
    let b = cx.new(|_| Gallery {
        first: 0,
        count: 1,
        mounted: false,
        sources: false,
    });
    let (_, cx) = cx.add_window_view(|_, _| Pair(a.clone(), b.clone()));
    for view in [&a, &b] {
        view.update(cx, |gallery, cx| {
            gallery.mounted = true;
            cx.notify();
        });
    }
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let cache = cx.global::<Cache>();
        assert_eq!(cache.entries.len(), 1);
        assert_eq!((cache.pending, cache.running), (1, 1));
        assert_eq!(cache.entries[&0].views.len(), 2);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let cache = cx.global::<Cache>();
        assert_eq!(cache.entries.len(), 1);
        assert_eq!((cache.pending, cache.running), (0, 0));
        assert!(matches!(cache.entries[&0].state, Status::Ready(_)));
    });
}

#[ev_gui::test]
fn over_capacity_gallery_quiesces_without_replacing_visible_images(cx: &mut TestAppContext) {
    let (gallery, cx) = cx.add_window_view(|_, _| Gallery {
        first: 0,
        count: 65,
        mounted: true,
        sources: false,
    });
    for _ in 0..40 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
    let identities = cx.update(|_, cx| {
        let cache = cx.global::<Cache>();
        assert_eq!((cache.pending, cache.running), (0, 0));
        cache
            .entries
            .iter()
            .map(|(&hash, entry)| {
                let Status::Ready(raster) = &entry.state else {
                    panic!("completed image")
                };
                (hash, raster.image.id)
            })
            .collect::<HashMap<_, _>>()
    });
    for _ in 0..5 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let cache = cx.global::<Cache>();
        assert_eq!((cache.pending, cache.running), (0, 0));
        for (&hash, entry) in &cache.entries {
            let Status::Ready(raster) = &entry.state else {
                panic!("no repeat work")
            };
            assert_eq!(Some(&raster.image.id), identities.get(&hash));
        }
        assert_eq!(cache.entries.len(), MAX_ENTRIES);
        assert!(!cache.entries.contains_key(&64));
    });
    // hide the other panels and the rejected visual itself for one frame.
    // reopening it must release the sticky failure and admit its image.
    gallery.update(cx, |gallery, cx| {
        gallery.first = 64;
        gallery.count = 1;
        gallery.sources = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    gallery.update(cx, |gallery, cx| {
        gallery.sources = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let cache = cx.global::<Cache>();
        assert_eq!((cache.pending, cache.running), (0, 0));
        assert!(matches!(cache.entries[&64].state, Status::Ready(_)));
        assert!(cache.entries.len() <= MAX_ENTRIES);
        assert!(cache.bytes <= MAX_BYTES);
    });
}

fn insert_ready(cache: &mut Cache, hash: u64, used: u64, cost: usize) {
    let source = source(hash);
    let mut raster = raster::rasterize(&source).unwrap();
    // synthetic retained costs exercise the cap without allocating 32 MiB per test.
    raster.byte_cost = cost;
    cache.bytes += source.len() + cost;
    cache.entries.insert(
        hash,
        Entry {
            source,
            used,
            state: Status::Ready(Arc::new(raster)),
            views: Vec::new(),
            leases: Vec::new(),
            task: None,
        },
    );
}

#[ev_gui::test]
fn entry_cap_evicts_lru_but_retains_recent_and_pending_entries(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut cache = Cache::default();
        for index in 0..MAX_ENTRIES as u64 {
            insert_ready(&mut cache, index, index + 1, 512);
        }
        cache.entries.get_mut(&0).unwrap().used = 1000;
        cache.entries.get_mut(&2).unwrap().state = Status::Pending;
        // pending work cannot be evicted, even if it is the oldest candidate.
        cache.entries.get_mut(&2).unwrap().used = 0;
        cache.make_room(1, true, cx);
        assert_eq!(cache.entries.len(), MAX_ENTRIES - 1);
        assert!(!cache.entries.contains_key(&1));
        assert!(cache.entries.contains_key(&0));
        assert!(cache.entries.contains_key(&2));
    });
}

#[ev_gui::test]
fn byte_cap_releases_old_images_and_accounts_for_sources(cx: &mut TestAppContext) {
    let old = cx.update(|cx| {
        let mut cache = Cache::default();
        insert_ready(&mut cache, 0, 1, MAX_BYTES / 2);
        insert_ready(&mut cache, 1, 2, MAX_BYTES / 2);
        let Status::Ready(old) = &cache.entries[&0].state else {
            unreachable!()
        };
        let old = Arc::downgrade(&old.image);
        cache.make_room(512, false, cx);
        assert!(!cache.entries.contains_key(&0));
        assert!(cache.entries.contains_key(&1));
        assert_eq!(cache.bytes, cache.entries[&1].source.len() + MAX_BYTES / 2);
        assert!(cache.bytes + 512 <= MAX_BYTES);
        old
    });
    // the atlas lets go of a dropped image once the update ends.
    assert!(
        old.upgrade().is_none(),
        "eviction must release the retained CPU image"
    );
}

#[ev_gui::test]
fn mounted_images_block_byte_eviction_until_their_element_drops(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut cache = Cache::default();
        insert_ready(&mut cache, 0, 1, MAX_BYTES - RESERVED_RASTER);
        let lease = Arc::new(());
        cache.entries.get_mut(&0).unwrap().pin(&lease);
        let bytes = cache.bytes;
        for _ in 0..10 {
            assert!(!cache.make_room(RESERVED_RASTER, true, cx));
            assert_eq!(cache.bytes, bytes);
            assert_eq!(cache.entries.len(), 1);
        }
        drop(lease);
        assert!(cache.make_room(RESERVED_RASTER, true, cx));
        assert!(cache.entries.is_empty());
        assert_eq!(cache.bytes, 0);
    });
}

#[ev_gui::test]
fn failed_preview_is_cached_without_another_worker_job(cx: &mut TestAppContext) {
    struct Invalid;
    impl Render for Invalid {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            super::super::visual(Arc::from("<svg><script/></svg>"), 77, None)
        }
    }
    let (view, cx) = cx.add_window_view(|_, _| Invalid);
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    let reason = cx.update(|_, cx| {
        let Status::Failed(reason) = peek(77, cx) else {
            panic!("unsupported element must fail")
        };
        reason
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| {
            window.draw(cx).clear();
            let cache = cx.global::<Cache>();
            assert_eq!((cache.pending, cache.running), (0, 0));
            assert_eq!(cache.entries.len(), 1);
            assert!(cache.entries[&77].task.is_none());
            let Status::Failed(again) = &cache.entries[&77].state else {
                panic!("failure must not be retried on redraw")
            };
            assert!(Arc::ptr_eq(&reason, again));
        });
    }
}
