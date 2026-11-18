//! Diagrams in the running window: the worker lays one out, the row paints
//! again, the frame demands its tiles, and a theme switch rasterizes the
//! tiles again in the new colors while the old ones stay.

use crate::common;

use common::{Rig, journal};
use ev_desk::{app::Desk, feed::hit::Hit};
use ev_draw::geom::Point;
use ev_host::{Appearance, Event, code};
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
