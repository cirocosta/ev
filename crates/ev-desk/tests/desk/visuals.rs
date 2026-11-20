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

fn toggle_at(row: ShownRow<'_>) -> Point {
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
        let point = toggle_at(diagram_row(rig.desk(), preview).unwrap());
        rig.click(point.x, point.y);
        rig.nudge();
        let start = source.find("A --> B").unwrap();
        let end = source.len() - 1;
        for reverse in [false, true] {
            let row = diagram_row(rig.desk(), preview).unwrap();
            let a = common::text_point(row, u32::try_from(start).unwrap());
            let row = diagram_row(rig.desk(), preview).unwrap();
            let b = common::text_point(row, u32::try_from(end).unwrap());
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
        let point = toggle_at(diagram_row(rig.desk(), preview).unwrap());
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
        let first = common::text_point(feed_text(rig.desk(), "Before.").unwrap(), 0);
        let last = common::text_point(feed_text(rig.desk(), "After.").unwrap(), 5);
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

#[test]
fn an_idle_svg_pane_presents_known_size_loads_and_reloads_on_the_worker_wake() {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use ev_desk::app::Setup;
    use ev_draw::image::{Budgets, ImageStore, Pixels, TextureFactory};
    use ev_live::{Firehose, Params, SessionKey};

    struct HeldUpload {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl TextureFactory for HeldUpload {
        fn create(&self, _: &Pixels) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
            self.entered.send(()).map_err(|e| e.to_string())?;
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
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
    let before = revision(&mut rig);
    for load in 1..=2 {
        waiting
            .recv_timeout(Duration::from_secs(10))
            .expect("upload entered");
        rig.pump();
        assert_eq!(rig.pump(), 0, "the pane is idle while the texture is held");
        assert_eq!(store.stats().pending, 1);
        assert_eq!(rig.script.handler().stats().render.images, 0);
        release.send(()).unwrap();
        assert!(store.wait_idle(Duration::from_secs(10)));
        assert_eq!(store.stats().loads, load);
        assert!(rig.script.wake_pending(), "the worker notified the host");
        assert!(rig.script.frame(rig.window), "publication requests a frame");
        assert_eq!(rig.script.handler().stats().render.images, 1);
        assert_eq!(revision(&mut rig), before, "no row reprepare");
        if load == 1 {
            store.set_budgets(Budgets {
                decoded: 0,
                textures: 0,
            });
            for _ in 0..3 {
                store.advance_frame();
            }
            assert_eq!(store.stats().ready, 0, "the raster was evicted");
            // the retained chunk starts a reload on its first draw after eviction
            rig.nudge();
        }
    }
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
