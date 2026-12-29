//! the full 101-node scene on an image-capable world. Existing matched-case
//! worlds and budgets keep their original assembly and sample boundaries.

use std::fmt::Write as _;
use std::sync::Arc;

use ev_draw::geom::Point;
use ev_host::{Button, Pointer, PointerKind};

use super::{Bench, Desk, Event, Present, Run, SAMPLES, Sums, WIDTH, finish};
use world::ImageWorld;

mod world;

fn source() -> String {
    let mut text = String::from("```mermaid\nflowchart TB\n");
    for n in 0..100 {
        writeln!(text, "A{n}-->A{};", n + 1).expect("source");
    }
    text.push_str("```\n");
    text
}

fn inline_point(desk: &Desk) -> Option<Point> {
    inline_point_with(desk, |key| {
        desk.pictures.fixture_ready_layout(key).is_some()
    })
}

fn inline_point_with(
    desk: &Desk,
    layout_ready: impl Fn(ev_draw::image::ImageKey) -> bool,
) -> Option<Point> {
    let revision = desk.preview_revision(desk.views.shown?)?.number;
    let preview = desk.shown_preview()?;
    if preview.shown() != Some(revision)
        || preview.asking()
        || !preview.drawn()
        || preview.failed().is_some()
    {
        return None;
    }
    let surface = preview.view.surface();
    for row in surface.shown_rows() {
        let clip = row.rect.intersect(surface.shown_viewport());
        if clip.is_empty() {
            continue;
        }
        let point = Point::new(clip.x + clip.w / 2.0, clip.y + clip.h / 2.0);
        let Some(hit) = surface.hit(point) else {
            continue;
        };
        if hit.id == row.id
            && hit.present
            && surface.hit_is_current(&hit)
            && hit.hit == Some(crate::feed::hit::EXPAND)
            && !preview.list().feed().sources().contains(&hit.id)
            && preview.expansion_key(hit.id).is_some_and(&layout_ready)
        {
            return Some(point);
        }
    }
    None
}

fn pointer(bench: &mut dyn Bench, kind: PointerKind, point: Point) {
    bench.send(Event::Pointer(
        Pointer::new(kind, (point.x, point.y)).with_button(Button::Left),
    ));
}

fn fixture<P: Present>(window: &mut ImageWorld<P>) -> Point {
    let text = source();
    window
        .world
        .desk()
        .stage_file("README.md", &text, crate::file_tabs::Staged::Normal);
    window.world.desk().switch_preview_tab();
    window.inline();
    let preview = window.world.desk().shown_preview().expect("preview");
    assert_eq!(
        preview.document().pieces.len(),
        1,
        "the full source is one accepted diagram"
    );
    let shape = window.expected();
    assert!(
        shape.fit < 0.75,
        "101-node source must retain its large independent fit"
    );
    inline_point(window.world.desk()).expect("current presented ready EXPAND hit")
}

fn open_at<P: Present>(window: &mut ImageWorld<P>, point: Point) {
    pointer(&mut window.world, PointerKind::Down, point);
    pointer(&mut window.world, PointerKind::Up, point);
    window.modal();
}

fn opening<P: Present>(window: &mut ImageWorld<P>, run: &mut Run) {
    let point = fixture(window);
    window.arm_modal(WIDTH);
    open_at(window, point);
    window.idle();
    for _ in 0..60 {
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
        window.world.desk().dismiss_expansion(false);
        assert!(
            window
                .world
                .desk()
                .shown_preview()
                .expect("preview")
                .expanded
                .is_none()
        );
        window.inline();
        let point = inline_point(window.world.desk()).expect("inline returned after close");
        window.arm_modal(WIDTH);
        // ownership through ready paint, including CPU preparation/waits;
        // GPU completion is awaited after the sample.
        run.sample(|| open_at(window, point));
        let next = &window
            .world
            .desk()
            .shown_preview()
            .expect("preview")
            .expanded
            .as_ref()
            .expect("new modal")
            .observer;
        assert!(
            !previous.ptr_eq(&Arc::downgrade(next)),
            "a fresh observer owns each opening"
        );
        window.idle();
    }
    run.note("scene_nodes", 101.0);
    run.note("fitted_tiles", f64::from(window.expected().tiles));
}

fn resizing<P: Present>(window: &mut ImageWorld<P>, run: &mut Run) {
    let point = fixture(window);
    window.arm_modal(WIDTH);
    open_at(window, point);
    window.idle();
    let mut sums = Sums::default();
    for n in 0..SAMPLES {
        let width = 1100.0 + 4.0 * (n % 50) as f32;
        window.arm_modal(width);
        // one live frame, as the existing resize case measures. converge
        // the new geometry and await its GPU work outside this sample.
        window.world.resize(run, &mut sums, width);
        window.modal();
        window.idle();
    }
    run.note("scene_nodes", 101.0);
    run.note("fitted_tiles", f64::from(window.expected().tiles));
    finish(&mut window.world, run, &sums);
}

pub(super) fn open(run: &mut Run) {
    #[cfg(target_os = "macos")]
    if let Some(mut window) = ImageWorld::metal() {
        opening(&mut window, run);
        return;
    }
    opening(&mut ImageWorld::null(), run);
}

pub(super) fn resize(run: &mut Run) {
    #[cfg(target_os = "macos")]
    if let Some(mut window) = ImageWorld::metal() {
        resizing(&mut window, run);
        return;
    }
    resizing(&mut ImageWorld::null(), run);
}
