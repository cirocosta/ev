//! Diagrams in the running window: the worker lays one out, the row paints
//! again, the frame demands its tiles, and a theme switch rasterizes the
//! tiles again in the new colors while the old ones stay.

use crate::common;

use common::{Rig, journal};
use ev_desk::{app::Desk, feed::hit::Hit};
use ev_draw::geom::Point;
use ev_host::{Appearance, Event, Pointer, PointerKind, Scroll, ScrollUnit, code};
use ev_ui::surface::ShownRow;

const ANSWER: &str = "Here is the flow:\n\n```mermaid\nflowchart LR\n  A[Start] --> B[Parse] --> C[Check]\n```\n\nAnd that is all.";

fn diagram_row(desk: &mut Desk, preview: bool) -> Option<ShownRow<'_>> {
    let diagram = |row: &ShownRow<'_>| {
        row.chunk
            .is_some_and(|chunk| chunk.hit_rect(Hit::Source.id()).is_some())
    };
    if preview {
        desk.shown_preview()?
            .view
            .surface()
            .shown_rows()
            .find(diagram)
    } else {
        desk.feed()?.view().surface().shown_rows().find(diagram)
    }
}

fn toggle_at(row: &ShownRow<'_>) -> Point {
    let hit = row.chunk.unwrap().hit_rect(Hit::Source.id()).unwrap();
    Point::new(
        row.rect.x + hit.x + hit.w / 2.0,
        row.rect.y + hit.y + hit.h / 2.0,
    )
}

#[test]
fn diagram_source_supports_precise_and_whole_block_copy_in_both_surfaces() {
    let source = format!(
        "flowchart LR\n  A --> B\n\t%% {}café  \n\n  B --> C",
        "wrapped ".repeat(21)
    );
    let answer = format!("Before.\n\n```mermaid\n{source}\n```\n\nAfter.");
    for preview in [false, true] {
        let mut rig = if preview {
            let (mut rig, _) = crate::md_preview::with_file("Graphs.md", &answer);
            crate::md_preview::toggle(&mut rig);
            crate::md_preview::shown(&mut rig);
            rig
        } else {
            Rig::with_journal(&journal(&[("draw it", &answer)]))
        };
        rig.settle("the Diagram source button is painted", |desk| {
            diagram_row(desk, preview).is_some()
        });
        let point = toggle_at(&diagram_row(rig.desk(), preview).unwrap());
        rig.click(point.x, point.y);
        rig.nudge();
        let start = source.find("A --> B").unwrap();
        let end = source.len() - 1;
        for reverse in [false, true] {
            let row = diagram_row(rig.desk(), preview).unwrap();
            let a = common::text_point(&row, u32::try_from(start).unwrap());
            let row = diagram_row(rig.desk(), preview).unwrap();
            let b = common::text_point(&row, u32::try_from(end).unwrap());
            let (from, to) = if reverse { (b, a) } else { (a, b) };
            rig.drag_text(from, to);
            rig.cmd('c', code::C);
            assert_eq!(
                rig.script.host().clipboard.as_deref(),
                Some(&source[start..end])
            );
        }
        rig.click_label("Copy code");
        assert_eq!(
            rig.script.host().clipboard.as_deref(),
            Some(source.as_str())
        );
        let point = toggle_at(&diagram_row(rig.desk(), preview).unwrap());
        rig.click(point.x, point.y);
        rig.nudge();
        assert!(
            rig.rect_of("Copy code").is_none(),
            "the drawing has no code action"
        );
    }
}

fn feed_text<'a>(desk: &'a mut Desk, text: &str) -> Option<ShownRow<'a>> {
    let feed = desk.feed()?;
    let id = feed
        .snapshot()
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            ev_live::RowBody::Text(block) if &*block.text == text => Some(row.id.0),
            _ => None,
        })?;
    feed.view().surface().shown_rows().find(|row| row.id == id)
}

#[test]
fn a_selection_copies_displayed_fallback_source_even_after_it_scrolls_away() {
    let broken = "pie title Nothing\n  \"Missing colon\" 2";
    let broken_svg = "<svg width=\"10\" height=\"10\"><script>alert(1)</script></svg>";
    let ready = "flowchart LR\nA --> B";
    let answer = format!(
        "Before.\n\n```mermaid\n{broken}\n```\n\n```svg\n{broken_svg}\n```\n\n```mermaid\n{ready}\n```\n\nAfter.\n\n{}",
        "More text after the selection.\n\n".repeat(450)
    );
    let mut rig = Rig::with_journal(&journal(&[("draw it", &answer)]));
    rig.resize(1200.0, 1100.0);
    let scroll_top = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .unwrap()
            .view()
            .surface_mut()
            .scroll_to_top();
        rig.nudge();
    };
    for reverse in [false, true] {
        scroll_top(&mut rig);
        rig.settle("both fallbacks and the drawing are presented", |desk| {
            let text_visible = |desk: &mut Desk, text: &str| {
                feed_text(desk, text)
                    .and_then(|row| row.chunk)
                    .is_some_and(|chunk| chunk.texts().iter().any(|t| t.selection_start == Some(0)))
            };
            text_visible(desk, broken)
                && text_visible(desk, broken_svg)
                && diagram_row(desk, false).is_some()
                && text_visible(desk, "After.")
        });
        assert!(svg_hit(rig.desk(), broken_svg, Hit::ExpandSvg).is_none());
        let first = common::text_point(&feed_text(rig.desk(), "Before.").unwrap(), 0);
        let last = common::text_point(&feed_text(rig.desk(), "After.").unwrap(), 5);
        let (from, to) = if reverse {
            (last, first)
        } else {
            (first, last)
        };
        if reverse {
            for (kind, point) in [
                (PointerKind::Down, from),
                (PointerKind::Moved, to),
                (PointerKind::Up, to),
            ] {
                rig.send(Event::Pointer(Pointer::new(kind, (point.x, point.y))));
            }
        } else {
            rig.drag_text(from, to);
        }
        rig.send(Event::Scroll(
            Scroll::new((0.0, -100_000.0), ScrollUnit::Pixels).with_position((to.x, to.y)),
        ));
        rig.nudge();
        assert!(
            feed_text(rig.desk(), broken).is_none(),
            "the fallback scrolled away"
        );
        if reverse {
            rig.resize(1030.0, 1100.0);
            rig.nudge();
            assert!(feed_text(rig.desk(), broken).is_none());
        }
        rig.cmd('c', code::C);
        assert_eq!(
            rig.script.host().clipboard.as_deref(),
            Some(format!("Before.\n{broken}\n{broken_svg}\nAfter").as_str())
        );
    }
}

fn settle_images(rig: &mut Rig, what: &str, done: impl Fn(&ev_draw::image::ImageStats) -> bool) {
    let started = std::time::Instant::now();
    loop {
        rig.pump();
        let stats = rig.images.stats();
        if done(&stats) {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "never: {what}: {stats:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn svg_hit(desk: &mut Desk, source: &str, hit: Hit) -> Option<Point> {
    let row = feed_text(desk, source)?;
    let hit = row.chunk?.hit_rect(hit.id())?;
    Some(Point::new(
        row.rect.x + hit.x + hit.w / 2.0,
        row.rect.y + hit.y + hit.h / 2.0,
    ))
}

#[test]
fn ready_feed_svg_opens_the_shared_preview() {
    let source = "<svg xmlns='http://www.w3.org/2000/svg' width='48' height='24'><rect width='48' height='24' opacity='.5'/></svg>";
    let answer = format!("```svg\n{source}\n```");
    let mut rig = Rig::with_journal(&journal(&[("draw it", &answer)]));
    rig.settle("SVG Expand is presented", |desk| {
        svg_hit(desk, source, Hit::ExpandSvg).is_some()
    });
    let point = svg_hit(rig.desk(), source, Hit::ExpandSvg).unwrap();
    let stale = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .hit(point)
        .unwrap();
    let toggle = svg_hit(rig.desk(), source, Hit::Source).unwrap();
    rig.click(toggle.x, toggle.y);
    rig.desk().feed_click(&ev_ui::Click {
        hit: stale,
        double: false,
    });
    assert!(rig.desk().preview().is_none(), "stale recorded hit");
    rig.nudge();
    assert!(svg_hit(rig.desk(), source, Hit::ExpandSvg).is_none());
    rig.click(point.x, point.y);
    assert!(rig.desk().preview().is_none());
    let toggle = svg_hit(rig.desk(), source, Hit::Source).unwrap();
    rig.click(toggle.x, toggle.y);
    rig.settle("Expand returns with the diagram", |desk| {
        svg_hit(desk, source, Hit::ExpandSvg).is_some()
    });
    let point = svg_hit(rig.desk(), source, Hit::ExpandSvg).unwrap();
    rig.click(point.x, point.y);
    let key = rig.desk().preview_overview_key().expect("SVG preview");
    let store = rig.images.clone();
    rig.settle("the preview's SVG overview is ready", |_| {
        matches!(store.peek(key), ev_draw::image::ImageState::Ready(_))
    });
    rig.nudge();
    assert!(rig.desk().preview_drawn().is_some());
    assert!(rig.rect_of("100%").is_some());
    assert!(rig.rect_of("1:1").is_none());
    assert!(rig.rect_of("Annotate").is_none());
}

#[test]
fn svg_crop_retries_when_one_slot_opens() {
    use common::image_queue::{free_slot, release_workers, saturate};
    use ev_draw::render::Drawn;

    let source = "<svg xmlns='http://www.w3.org/2000/svg' width='640' height='320'><rect width='640' height='320'/></svg>";
    let answer = format!("```svg\n{source}\n```");
    let mut rig = Rig::with_journal(&journal(&[("draw it", &answer)]));
    rig.settle("ready SVG", |desk| {
        svg_hit(desk, source, Hit::ExpandSvg).is_some()
    });
    let point = svg_hit(rig.desk(), source, Hit::ExpandSvg).unwrap();
    rig.click(point.x, point.y);
    let overview = rig.desk().preview_overview_key().unwrap();
    let held = saturate(&mut rig);
    let store = rig.images.clone();
    let entries = store.stats().entries;
    // keep the same crop alive while the queue is full.
    rig.click_label("+");
    rig.settle("zoomed crop registered", |_| {
        store.stats().entries > entries
    });
    let drawn = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved_all()
            .into_iter()
            .filter_map(|draw| match draw {
                Drawn::Image(_, _, key) => Some(key),
                Drawn::Instance(..) => None,
            })
            .collect::<Vec<_>>()
    };
    let before = drawn(&rig);
    assert!(before.contains(&overview), "still showing the overview");
    free_slot(&mut rig);
    assert_eq!(store.stats().pending, 1026, "retry the SVG crop");
    release_workers(&mut rig, held);
    assert!(
        drawn(&rig).iter().any(|key| !before.contains(key)),
        "present the crop"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // fit and reopen use the same in-flight crop
#[allow(clippy::float_cmp)] // only draws with the exact overlay clip count
fn svg_crop_keeps_the_overview_during_fit_and_close_reopen() {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use ev_desk::app::Setup;
    use ev_draw::image::{ImageKey, ImageStore, Pixels, TextureFactory};
    use ev_draw::render::Drawn;
    use ev_live::{Firehose, Params, SessionKey};

    type Hold = (mpsc::Sender<()>, mpsc::Receiver<()>);
    #[derive(Default)]
    struct Gate(Mutex<Option<Hold>>);
    impl TextureFactory for Gate {
        fn create(&self, _: &Pixels) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
            let hold = self.0.lock().unwrap().take();
            if let Some((entered, release)) = hold {
                entered.send(()).unwrap();
                release
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|e| e.to_string())?;
            }
            Ok(Box::new(()))
        }
    }

    let source = "<svg xmlns='http://www.w3.org/2000/svg' width='640' height='320'><rect width='640' height='320' opacity='.5'/></svg>";
    let answer = format!("```svg\n{source}\n```");
    let store = ImageStore::new();
    let gate = Arc::new(Gate::default());
    store.attach_textures(gate.clone());
    let mut setup = Setup::new(Arc::new(common::Fixture::parse(&journal(&[(
        "draw", &answer,
    )]))));
    setup.images = Some(store.clone());
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let mut rig = Rig::with_setup(
        setup,
        Arc::new(Firehose::new(Params {
            sessions: 1,
            ..common::calm()
        })),
    );
    let images = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved_all()
            .into_iter()
            .filter_map(|draw| match draw {
                Drawn::Image(image, slot, key) if (image.opacity - 1.0).abs() < f32::EPSILON => {
                    Some((image, slot.clip, key))
                }
                _ => None,
            })
            .collect::<Vec<(_, _, ImageKey)>>()
    };
    let open = |rig: &mut Rig| {
        rig.settle("ready SVG", |desk| {
            svg_hit(desk, source, Hit::ExpandSvg).is_some()
        });
        let p = svg_hit(rig.desk(), source, Hit::ExpandSvg).unwrap();
        rig.click(p.x, p.y);
        let key = rig.desk().preview_overview_key().unwrap();
        // A load counter can advance before the worker delivers its wake.
        // Wait for the specific overview to be presented, not just loaded.
        let started = std::time::Instant::now();
        while !images(rig).iter().any(|(_, _, drawn)| *drawn == key) {
            rig.pump();
            assert!(started.elapsed() < Duration::from_secs(5), "{key:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
        key
    };
    let zoom = |rig: &mut Rig| {
        for _ in 0..4 {
            rig.click_label("+");
        }
    };
    let old = open(&mut rig);
    assert!(store.wait_idle(Duration::from_secs(5)));
    rig.pump();
    let before = store.stats().loads;
    let (entered, waiting) = mpsc::channel();
    let (release, held) = mpsc::channel();
    *gate.0.lock().unwrap() = Some((entered, held));
    zoom(&mut rig);
    // The settle timer requests a frame; the rig must deliver it before
    // the worker can receive a crop to upload.
    let started = std::time::Instant::now();
    loop {
        match waiting.try_recv() {
            Ok(()) => break,
            Err(mpsc::TryRecvError::Disconnected) => panic!("SVG upload gate disconnected"),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no SVG crop upload"
        );
        rig.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(images(&rig).iter().any(|(_, _, key)| *key == old));
    let image = rig.desk().preview_drawn().unwrap().1;
    let center = (image.x + image.w / 2.0, image.y + image.h / 2.0);
    rig.send(Event::Scroll(
        Scroll::new((8.0, 0.0), ScrollUnit::Pixels).with_position(center),
    ));
    rig.nudge();
    assert!(images(&rig).iter().any(|(_, _, key)| *key == old));
    rig.click_label("Fit");
    assert!(images(&rig).iter().any(|(_, _, key)| *key == old));
    zoom(&mut rig);
    let before_pan = rig.desk().preview_drawn().unwrap().1;
    rig.send(Event::Scroll(Scroll {
        phase: ev_host::ScrollPhase::Began,
        ..Scroll::new((12.0, 0.0), ScrollUnit::Pixels).with_position(center)
    }));
    rig.pump();
    assert!((rig.desk().preview_drawn().unwrap().1.x - before_pan.x).abs() >= 10.0);
    // Dismiss both a pending settle and a crop whose texture is still in flight.
    rig.click_label("Close");
    assert!(!store.contains(old));

    let new = open(&mut rig);
    assert_ne!(new, old);
    let clip = images(&rig)
        .iter()
        .find(|(_, _, key)| *key == new)
        .unwrap()
        .1;
    zoom(&mut rig);
    assert_eq!(
        store.stats().loads,
        before + 1,
        "no second crop before retirement"
    );
    assert!(images(&rig).iter().any(|(_, _, key)| *key == new));
    release.send(()).unwrap();
    settle_images(&mut rig, "the current crop after stale worker exits", |s| {
        s.loads == before + 2
    });
    rig.nudge();
    let rendered = images(&rig);
    let [(crop, _, key)] = rendered
        .iter()
        .filter(|(_, c, _)| *c == clip)
        .collect::<Vec<_>>()[..]
    else {
        panic!("the translucent picture must draw exactly once: {rendered:?}");
    };
    assert_ne!(*key, new);
    assert!(crop.fallback.is_none());
    let crop_density =
        f64::from(store.size(*key).unwrap().0) * f64::from(crop.src.w) / f64::from(crop.rect.w);
    let overview_density =
        f64::from(store.size(new).unwrap().0) / f64::from(rig.desk().preview_drawn().unwrap().1.w);
    assert!(
        crop_density > overview_density,
        "crop increases pixel density"
    );
    for _ in 0..4 {
        rig.nudge();
    }
    assert_eq!(
        store.stats().loads,
        before + 2,
        "warm frames do not rerasterize"
    );
    rig.click_label("Close");
    assert!(rig.desk().preview().is_none());
    assert!(!store.contains(new) && !store.contains(*key));
}

#[test]
#[allow(clippy::too_many_lines)] // one pane exercises the initial load and subsequent reload
fn an_idle_svg_pane_presents_known_size_loads_and_reloads_on_the_worker_wake() {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use ev_desk::app::Setup;
    use ev_draw::image::{Budgets, ImageStore, Pixels, TextureFactory};
    use ev_live::{Firehose, Params, SessionKey};

    struct HeldUpload {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<Result<(), String>>>,
    }

    impl TextureFactory for HeldUpload {
        fn create(&self, _: &Pixels) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
            self.entered.send(()).map_err(|e| e.to_string())?;
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .map_err(|e| e.to_string())??;
            Ok(Box::new(()))
        }
    }

    let (entered, waiting) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let store = ImageStore::new();
    store.attach_textures(Arc::new(HeldUpload {
        entered,
        release: Mutex::new(held),
    }));
    let answer = "```svg\n<svg xmlns='http://www.w3.org/2000/svg' width='48' height='24'><rect width='48' height='24'/></svg>\n```";
    let mut setup = Setup::new(Arc::new(common::Fixture::parse(&journal(&[(
        "draw", answer,
    )]))));
    setup.images = Some(store.clone());
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the SVG row is presented", |desk| {
        diagram_row(desk, false).is_some()
    });
    let revision = |rig: &mut Rig| {
        let id = diagram_row(rig.desk(), false).unwrap().id;
        let feed = rig.desk().feed().unwrap();
        feed.row_rev(feed.index_of(id).unwrap())
    };
    let mut before = revision(&mut rig);
    for load in 1..=2 {
        waiting
            .recv_timeout(Duration::from_secs(10))
            .expect("upload entered");
        rig.pump();
        assert_eq!(rig.pump(), 0, "the pane is idle while the texture is held");
        assert_eq!(store.stats().pending, 1);
        assert_eq!(rig.script.handler().stats().render.images, 0);
        release.send(Ok(())).unwrap();
        assert!(store.wait_idle(Duration::from_secs(10)));
        assert_eq!(store.stats().loads, load);
        assert!(rig.script.wake_pending(), "the worker notified the host");
        assert!(rig.script.frame(rig.window), "publication requests a frame");
        assert_eq!(rig.script.handler().stats().render.images, 1);
        if load == 1 {
            assert_ne!(revision(&mut rig), before, "prepare once to add Expand");
            rig.settle("Expand is presented", |desk| {
                diagram_row(desk, false)
                    .and_then(|row| row.chunk?.hit_rect(Hit::ExpandSvg.id()))
                    .is_some()
            });
            before = revision(&mut rig);
            store.set_budgets(Budgets {
                decoded: 0,
                textures: 0,
            });
            for _ in 0..3 {
                store.advance_frame();
            }
            assert!(store.wait_idle(Duration::from_secs(10)));
            assert_eq!(store.stats().ready, 0, "the raster was evicted");
            // the retained chunk starts a reload on its first draw after eviction
            rig.nudge();
        } else {
            assert_eq!(revision(&mut rig), before, "reload keeps the prepared row");
        }
    }
    for _ in 0..3 {
        store.advance_frame();
    }
    assert!(store.wait_idle(Duration::from_secs(10)));
    rig.nudge();
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    release.send(Err("test reload failed".into())).unwrap();
    assert!(store.wait_idle(Duration::from_secs(10)));
    rig.settle("failed reload replaces the row with source", |desk| {
        diagram_row(desk, false).is_none()
            && desk
                .feed()
                .unwrap()
                .view()
                .surface()
                .shown_rows()
                .any(|row| {
                    row.chunk.is_some_and(|chunk| {
                        chunk
                            .texts()
                            .iter()
                            .any(|text| text.selection_start == Some(0))
                    })
                })
    });
}

#[test]
fn a_diagram_is_laid_out_on_a_worker_drawn_in_tiles_and_redrawn_in_the_other_theme() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    // the layout is one load; the row paints again when it lands, and the
    // frame that draws the tiles demands them
    settle_images(&mut rig, "the diagram's tiles are ready", |s| s.ready >= 2);
    let dark = rig.images.stats();
    assert_eq!(dark.failed, 0, "{dark:?}");
    // the other theme: new tiles are made, the old ones stay until the
    // budgets say otherwise
    rig.send(Event::Appearance(Appearance::Light));
    settle_images(&mut rig, "the light tiles are ready", |s| {
        s.ready > dark.ready
    });
    // every load of the switch has ended before the count is taken
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(10)));
    rig.pump();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(10)));
    let both = rig.images.stats();
    assert!(
        both.entries > dark.entries && both.failed == 0,
        "{dark:?} then {both:?}"
    );
    // and back: the dark tiles are still there, so nothing is made again
    let loads = both.loads;
    rig.send(Event::Appearance(Appearance::Dark));
    for _ in 0..20 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        rig.images.stats().loads,
        loads,
        "the first theme's tiles were kept: {dark:?} {both:?} {:?}",
        rig.images.stats()
    );
}

#[test]
fn an_svg_pictures_source_switch_is_named_source() {
    let source = "<svg xmlns='http://www.w3.org/2000/svg' width='48' height='24'><rect width='48' height='24' opacity='.5'/></svg>";
    let answer = format!("```svg\n{source}\n```");
    let mut rig = Rig::with_journal(&journal(&[("draw it", &answer)]));
    rig.settle("the picture's switch is declared", |desk| {
        svg_hit(desk, source, Hit::Source).is_some()
    });
    rig.pump();
    // the switch the screen reader reaches says what the picture paints
    let labels: Vec<String> = {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .filter(|n| n.role() == ev_ui::Role::Button)
            .map(|n| n.label().to_owned())
            .collect()
    };
    assert!(labels.iter().any(|l| l == "Source"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "Diagram"), "{labels:?}");
}
