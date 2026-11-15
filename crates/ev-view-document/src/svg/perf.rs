//! Shipped SVG preparation and real Markdown panel frames.
//!
//! Preparation includes XML preflight, options, warm bundled-font lookup, capped
//! 2x rasterization, straight-BGRA conversion, and `RenderImage` construction.
//! Frames use the production cache lookup in hidden windows and measure CPU
//! scene construction, not GPU upload or presentation. Setup is untimed.

use std::{collections::HashSet, hint::black_box, rc::Rc};

use ev_gui::{App, AppContext as _, Context, IntoElement, Render, Window};

use super::{cache, raster};
use crate::{
    bench::{self, Case, Sample, Timer},
    markdown::{self, Block, Diagrams},
};

const FIXTURES: [&str; 3] = [
    include_str!("../../../ev-visuals/tests/svg/small-diagram.svg"),
    include_str!("../../../ev-visuals/tests/svg/medium-chart.svg"),
    include_str!("../../../ev-visuals/tests/svg/complex-illustration.svg"),
];

pub const CASES: &[Case] = &[
    Case::new("svg.production.small_prepare", 50_000, |_| {
        prepare(FIXTURES[0])
    }),
    Case::new("svg.production.medium_prepare", 50_000, |_| {
        prepare(FIXTURES[1])
    }),
    // a worker prepares it; no frame waits on it.
    Case::new("svg.production.complex_prepare", 100_000, |_| {
        prepare(FIXTURES[2])
    }),
    Case::new("svg.production.translucent_prepare", 50_000, |_| {
        prepare(include_str!("../../tests/svg/translucent-overlay.svg"))
    }),
    Case::new("svg.production.parse_fences", 2_000, |_| parse_fences()),
    Case::new("svg.production.cached_panel", 8_333, |cx| frames(cx, false)),
    Case::new("svg.production.source_toggle", 8_333, |cx| frames(cx, true)),
];

fn parse_fences() -> Vec<Sample> {
    let source = FIXTURES
        .map(|svg| format!("```svg\n{svg}\n```\n\n"))
        .concat();
    (0..100)
        .map(|_| {
            let start = Timer::start();
            let blocks = markdown::parse(black_box(&source));
            let sample = start.stop();
            assert_eq!(blocks.len(), FIXTURES.len());
            black_box(blocks);
            sample
        })
        .collect()
}

fn prepare(source: &str) -> Vec<Sample> {
    // explicitly initialize the shared bundled font database before timing.
    let warm = raster::rasterize(source).expect("supported production SVG fixture");
    assert!(
        warm.image
            .as_bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] != 0)
    );
    drop(warm);
    (0..100)
        .map(|_| {
            let start = Timer::start();
            let output = raster::rasterize(black_box(source)).expect("validated SVG fixture");
            let sample = start.stop();
            black_box(output);
            sample
        })
        .collect()
}

struct Panels {
    blocks: Vec<Block>,
    visual: Diagrams,
    source: Diagrams,
    showing_source: bool,
}

impl Render for Panels {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        markdown::render(
            &self.blocks,
            if self.showing_source {
                &self.source
            } else {
                &self.visual
            },
        )
    }
}

fn frames(cx: &mut App, toggle: bool) -> Vec<Sample> {
    let mut blocks = Vec::new();
    let mut hashes = HashSet::new();
    for fixture in FIXTURES {
        let parsed = markdown::parse(&format!("```svg\n{fixture}\n```"));
        for block in &parsed {
            let Block::Svg { source, hash, .. } = block else {
                panic!("SVG benchmark fence must parse as a visual")
            };
            let raster = raster::rasterize(source).expect("supported production fixture");
            // no async executor runs inside this synchronous benchmark driver.
            // seed the actual production entries, not a benchmark-only image view.
            cache::seed(source.clone(), *hash, raster, cx);
            hashes.insert(*hash);
        }
        blocks.extend(parsed);
    }
    let window = bench::window(cx, |_, cx| {
        cx.new(|_| Panels {
            blocks,
            visual: Diagrams::default(),
            source: Diagrams::new(Rc::new(hashes), None),
            showing_source: false,
        })
    });
    bench::draw(cx, window);
    let samples = (0..100)
        .map(|index| {
            let start = Timer::start();
            window
                .update(cx, |panels, _, cx| {
                    panels.showing_source = toggle && index % 2 == 0;
                    cx.notify();
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}
