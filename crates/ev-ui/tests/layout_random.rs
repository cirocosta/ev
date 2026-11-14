//! Random trees (depth up to 6, up to 300 nodes) from a seeded generator
//! must satisfy the layout invariants and lay out the same way twice.

// test arithmetic on small counts
#![allow(clippy::cast_precision_loss)]

mod common;

use std::rc::Rc;

use common::Rig;
use ev_draw::color::Paint;
use ev_draw::text::{FontId, TextStyle};
use ev_ui::{Align, Direction, Edges, Id, Sizing, Style, Ui};

use std::sync::atomic::{AtomicUsize, Ordering};

const MAX_NODES: usize = 300;

/// How many parents had room for all their children, so the containment
/// check ran.
static CHECKED: AtomicUsize = AtomicUsize::new(0);
const MAX_DEPTH: u32 = 6;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    #[allow(clippy::cast_precision_loss)] // small integers
    fn float(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (self.below(1000) as f32 / 1000.0) * (hi - lo)
    }

    /// An index below `n`.
    #[allow(clippy::cast_possible_truncation)] // n is tiny
    fn pick(&mut self, n: usize) -> usize {
        self.below(n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

struct Gen {
    style: Style,
    /// A label's text and whether it wraps.
    text: Option<(String, bool)>,
    children: Vec<usize>,
}

fn sizing(rng: &mut Rng) -> Sizing {
    match rng.below(5) {
        0 => Sizing::Fixed(rng.float(0.0, 80.0)),
        1 => Sizing::FIT,
        2 => {
            let min = rng.float(0.0, 40.0);
            Sizing::fit(min, min + rng.float(0.0, 100.0))
        }
        3 => {
            let min = rng.float(0.0, 30.0);
            let max = if rng.chance(50) {
                f32::INFINITY
            } else {
                min + rng.float(0.0, 100.0)
            };
            Sizing::Grow {
                weight: rng.float(0.0, 4.0),
                min,
                max,
            }
        }
        _ => Sizing::Percent(rng.float(0.0, 100.0)),
    }
}

fn align(rng: &mut Rng) -> Align {
    [Align::Start, Align::Center, Align::End][rng.pick(3)]
}

fn style(rng: &mut Rng) -> Style {
    Style {
        width: sizing(rng),
        height: sizing(rng),
        direction: if rng.chance(50) {
            Direction::Row
        } else {
            Direction::Column
        },
        padding: Edges {
            left: rng.float(0.0, 8.0),
            top: rng.float(0.0, 8.0),
            right: rng.float(0.0, 8.0),
            bottom: rng.float(0.0, 8.0),
        },
        gap: rng.float(0.0, 6.0),
        align_main: align(rng),
        align_cross: align(rng),
        ..Style::default()
    }
}

fn generate(seed: u64) -> Vec<Gen> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut nodes = vec![Gen {
        style: style(&mut rng),
        text: None,
        children: Vec::new(),
    }];
    let target = 1 + rng.pick(MAX_NODES);
    // breadth first, so the depth limit and the node budget both bite
    let mut queue = std::collections::VecDeque::from([(0usize, 1u32)]);
    while let Some((parent, depth)) = queue.pop_front() {
        if depth >= MAX_DEPTH {
            continue;
        }
        let count = rng.pick(6);
        for _ in 0..count {
            if nodes.len() >= target {
                return nodes;
            }
            let id = nodes.len();
            let words = ["a", "bb", "ccc", "dddd", "eeeee", "ab cd", "long text here"];
            let text = rng
                .chance(30)
                .then(|| (words[rng.pick(7)].repeat(1 + rng.pick(3)), rng.chance(60)));
            nodes.push(Gen {
                style: style(&mut rng),
                text,
                children: Vec::new(),
            });
            nodes[parent].children.push(id);
            if nodes[id].text.is_none() {
                queue.push_back((id, depth + 1));
            }
        }
    }
    nodes
}

fn text_style() -> TextStyle {
    TextStyle {
        font: FontId(0),
        size: 10.0,
        line_height: 12.0,
        paint: Paint::indexed(3),
    }
}

fn declare(ui: &mut Ui, nodes: &[Gen], i: usize) {
    let id = Id::new("n").with(i as u64);
    let node = &nodes[i];
    match &node.text {
        Some((text, wrap)) => ui.label(id, text, &text_style(), *wrap),
        None => ui.container(id, &node.style, |ui| {
            for &child in &node.children {
                declare(ui, nodes, child);
            }
        }),
    }
}

fn lay_out(nodes: &Rc<Vec<Gen>>, window: (f32, f32), scale: f32) -> Rig {
    let shared = nodes.clone();
    Rig::new(window.0, window.1, scale, move |ui: &mut Ui| {
        declare(ui, &shared, 0);
    })
}

fn rect(rig: &Rig, i: usize) -> [f32; 4] {
    let r = rig
        .rect(Id::new("n").with(i as u64))
        .unwrap_or_else(|| panic!("node {i} has no rectangle"));
    [r.x, r.y, r.w, r.h]
}

/// Checks every invariant for one tree; `tolerance` covers the device
/// pixel rounding of positions.
fn check(nodes: &[Gen], rig: &Rig, tolerance: f32, seed: u64) {
    for (i, node) in nodes.iter().enumerate() {
        let r = rect(rig, i);
        assert!(
            r.iter().all(|v| v.is_finite()),
            "seed {seed}: node {i} {r:?}"
        );
        assert!(r[2] >= 0.0 && r[3] >= 0.0, "seed {seed}: node {i} {r:?}");

        // each sizing rule's own promise, on both axes
        if node.text.is_none() {
            for (axis, sizing) in [(2usize, node.style.width), (3, node.style.height)] {
                let size = r[axis];
                match sizing {
                    Sizing::Fixed(v) => assert!(
                        (size - v).abs() <= tolerance,
                        "seed {seed}: node {i} fixed {v} got {size}"
                    ),
                    Sizing::Fit { min, max } | Sizing::Grow { min, max, .. } => {
                        assert!(
                            size >= min - tolerance,
                            "seed {seed}: node {i} {size} below min {min}"
                        );
                        assert!(
                            size <= max + tolerance,
                            "seed {seed}: node {i} {size} above max {max}"
                        );
                    }
                    Sizing::Percent(_) => {}
                }
            }
        }

        if node.children.is_empty() {
            continue;
        }
        let p = r;
        let pad = node.style.padding;
        let row = node.style.direction == Direction::Row;
        let content = [
            p[0] + pad.left,
            p[1] + pad.top,
            (p[2] - pad.left - pad.right).max(0.0),
            (p[3] - pad.top - pad.bottom).max(0.0),
        ];
        let kids: Vec<[f32; 4]> = node.children.iter().map(|&c| rect(rig, c)).collect();
        // siblings never overlap on the main axis
        let (start, extent) = if row { (0, 2) } else { (1, 3) };
        for pair in kids.windows(2) {
            let end = pair[0][start] + pair[0][extent];
            assert!(
                pair[1][start] >= end - tolerance,
                "seed {seed}: siblings of node {i} overlap: {pair:?}"
            );
        }
        // when everything fits, everything is inside the content box
        let (main, cross) = if row { (2, 3) } else { (3, 2) };
        let total: f32 =
            kids.iter().map(|k| k[main]).sum::<f32>() + node.style.gap * (kids.len() - 1) as f32;
        let avail = |a: usize| content[a];
        let fits =
            total <= avail(main) + 1e-3 && kids.iter().all(|k| k[cross] <= avail(cross) + 1e-3);
        if fits {
            CHECKED.fetch_add(1, Ordering::Relaxed);
            for (k, &c) in kids.iter().zip(&node.children) {
                assert!(
                    k[0] >= content[0] - tolerance
                        && k[1] >= content[1] - tolerance
                        && k[0] + k[2] <= content[0] + content[2] + tolerance
                        && k[1] + k[3] <= content[1] + content[3] + tolerance,
                    "seed {seed}: child {c} {k:?} outside the content box {content:?} of {i}"
                );
            }
        }
    }
}

#[test]
fn random_trees_satisfy_the_layout_invariants() {
    let mut total_nodes = 0;
    for seed in 1..=150u64 {
        let nodes = Rc::new(generate(seed));
        assert!(nodes.len() <= MAX_NODES);
        total_nodes += nodes.len();
        for scale in [1.0, 2.0, 1.5] {
            let window = (
                50.0 + (seed % 7) as f32 * 120.0,
                40.0 + (seed % 5) as f32 * 150.0,
            );
            let rig = lay_out(&nodes, window, scale);
            check(&nodes, &rig, 1.0 / scale + 1e-3, seed);
        }
    }
    assert!(
        total_nodes > 5000,
        "the generator makes real trees: {total_nodes}"
    );
    let checked = CHECKED.load(Ordering::Relaxed);
    assert!(
        checked > 500,
        "containment was checked for {checked} parents"
    );
}

#[test]
fn layout_is_deterministic_across_two_runs() {
    for seed in [3u64, 17, 99, 123, 4096] {
        let nodes = Rc::new(generate(seed));
        let a = lay_out(&nodes, (640.0, 480.0), 2.0);
        let b = lay_out(&nodes, (640.0, 480.0), 2.0);
        for i in 0..nodes.len() {
            let (ra, rb) = (rect(&a, i), rect(&b, i));
            assert_eq!(
                ra.map(f32::to_bits),
                rb.map(f32::to_bits),
                "seed {seed} node {i}"
            );
        }
    }
}

#[test]
fn relaying_out_the_same_tree_after_a_resize_and_back_is_stable() {
    let nodes = Rc::new(generate(77));
    let mut rig = lay_out(&nodes, (640.0, 480.0), 1.0);
    let before: Vec<_> = (0..nodes.len()).map(|i| rect(&rig, i)).collect();
    rig.send(common::events::resized(200.0, 100.0, 1.0));
    rig.settle();
    rig.send(common::events::resized(640.0, 480.0, 1.0));
    rig.settle();
    let after: Vec<_> = (0..nodes.len()).map(|i| rect(&rig, i)).collect();
    assert_eq!(before, after, "layout keeps no state between frames");
}
