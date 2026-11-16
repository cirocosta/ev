//! A bounded large-scene fixture; setup prepares inline content before timing.

use std::fmt::Write as _;

use ev_draw::geom::Point;
use ev_host::{Button, Pointer, PointerKind};

use super::{
    Bench, CALM, Desk, Event, Run, SAMPLES, Spec, Sums, finish, preview_world, with_world,
};

fn point(desk: &mut Desk) -> Option<Point> {
    let surface = desk.shown_preview()?.view.surface();
    let row = surface.shown_rows().next()?;
    let point = Point::new(row.rect.x + row.rect.w / 2.0, row.rect.y + 64.0);
    (surface.hit(point)?.hit == Some(crate::feed::hit::EXPAND)).then_some(point)
}

fn pointer(bench: &mut dyn Bench, kind: PointerKind, point: Point) {
    bench.send(Event::Pointer(
        Pointer::new(kind, (point.x, point.y)).with_button(Button::Left),
    ));
}

fn ready(desk: &mut Desk) -> bool {
    desk.shown_preview()
        .and_then(|p| p.expanded.as_ref())
        .is_some_and(|view| view.declared.is_some() && !view.waiting())
        && desk.pictures_pending() == 0
}

fn fixture(bench: &mut dyn Bench) -> Point {
    let mut text = String::from("```mermaid\nflowchart TB\n");
    for n in 0..100 {
        writeln!(text, "A{n}-->A{};", n + 1).expect("source");
    }
    text.push_str("```\n");
    preview_world(bench, &text);
    bench.settle(&mut |desk| point(desk).is_some());
    point(bench.desk()).expect("presented ready canvas")
}

pub(super) fn open(run: &mut Run) {
    with_world(
        Spec {
            follows: 1,
            replay: 200,
            ..CALM
        },
        run,
        |bench, run| {
            let point = fixture(bench);
            // warm the same window-sized grid once, then measure repeated complete
            // ready ownership transitions, including the frame and preparation.
            pointer(bench, PointerKind::Down, point);
            pointer(bench, PointerKind::Up, point);
            bench.settle(&mut ready);
            for _ in 0..60 {
                bench.desk().dismiss_expansion(false);
                bench.nudge();
                bench.frame();
                run.sample(|| {
                    pointer(bench, PointerKind::Down, point);
                    pointer(bench, PointerKind::Up, point);
                    bench.settle(&mut ready);
                });
            }
            run.note("scene_nodes", 101.0);
        },
    );
}

pub(super) fn resize(run: &mut Run) {
    with_world(
        Spec {
            follows: 1,
            replay: 200,
            ..CALM
        },
        run,
        |bench, run| {
            let point = fixture(bench);
            pointer(bench, PointerKind::Down, point);
            pointer(bench, PointerKind::Up, point);
            bench.settle(&mut ready);
            let mut sums = Sums::default();
            for n in 0..SAMPLES {
                bench.resize(run, &mut sums, 1100.0 + 4.0 * (n % 50) as f32);
            }
            run.note("scene_nodes", 101.0);
            finish(bench, run, &sums);
        },
    );
}
