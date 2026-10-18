//! The state diagram port against Pele itself: tests/pele/state.json holds
//! Mermaid's documented state diagrams and a few more, drawn by Pele's own
//! renderer with text measured at a fixed advance (see
//! tests/pele/state.mjs). Measured the same way, the port must place every
//! state, composite, and note where Pele does, and draw every transition
//! along the same path.

mod common;

use common::{Element, elements};
use ev_mermaid::{Diagram, FixedWidth, Seg};
use serde_json::Value;

const CLOSE: f64 = 0.02;

/// Where Pele put each node: its center, or a composite's box.
fn pele_nodes(els: &[Element]) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for (i, e) in els.iter().enumerate() {
        let class = e.class();
        let id = e.attrs.get("data-id").cloned().unwrap_or_default();
        if e.name != "g" || id.is_empty() {
            continue;
        }
        if class.contains("pele-state-composite") {
            let rect = &els[i + 1];
            let num = |key: &str| f64::from(rect.num(key));
            out.push((
                id,
                num("x") + num("width") / 2.,
                num("y") + num("height") / 2.,
            ));
        } else if class.starts_with("pele-node") || class.starts_with("pele-note") {
            let t = &e.attrs["transform"];
            let inner = t.trim_start_matches("translate(").trim_end_matches(')');
            let (x, y) = inner.split_once(',').expect("a translate");
            out.push((id, x.parse().expect("x"), y.parse().expect("y")));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The numbers of each transition's path, in order.
fn pele_paths(els: &[Element]) -> Vec<Vec<f64>> {
    let mut out = Vec::new();
    for (i, e) in els.iter().enumerate() {
        if e.name == "g" && e.class().starts_with("pele-edge pele-") {
            let d = &els[i + 1].attrs["d"];
            let numbers = d
                .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .filter(|t| !t.is_empty())
                .map(|t| t.parse().expect("a number"))
                .collect();
            out.push(numbers);
        }
    }
    out
}

fn numbers(segs: &[Seg]) -> Vec<f64> {
    segs.iter()
        .flat_map(|s| match *s {
            Seg::Move(p) | Seg::Line(p) => vec![p.x, p.y],
            Seg::Cubic(a, b, c) => vec![a.x, a.y, b.x, b.y, c.x, c.y],
            Seg::Close => vec![],
        })
        .map(f64::from)
        .collect()
}

#[test]
fn lays_out_state_diagrams_as_pele_does() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("pele/state.json")).expect("fixture parses");
    let mut failures = Vec::new();
    for (n, case) in cases.iter().enumerate() {
        let source = case["source"].as_str().expect("a source");
        let els = elements(case["svg"].as_str().expect("an svg"));
        let Ok(Diagram::State(diagram)) = ev_mermaid::parse(source) else {
            failures.push(format!("case {n}: does not parse:\n{source}"));
            continue;
        };
        let laid = ev_mermaid::state::layout(&diagram, &FixedWidth(0.6));
        let mut got: Vec<(String, f64, f64)> = laid
            .nodes
            .iter()
            .map(|(id, x, y, _, _)| (id.clone(), *x, *y))
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let want = pele_nodes(&els);
        let same_nodes = got.len() == want.len()
            && got
                .iter()
                .zip(&want)
                .all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < CLOSE && (a.2 - b.2).abs() < CLOSE);
        if !same_nodes {
            failures.push(format!(
                "case {n}: nodes {got:.2?}\nwant {want:?}\n{source}"
            ));
            continue;
        }
        let want = pele_paths(&els);
        if want.len() != laid.paths.len() {
            failures.push(format!(
                "case {n}: {} paths, want {}",
                laid.paths.len(),
                want.len()
            ));
            continue;
        }
        for (k, (path, want)) in laid.paths.iter().zip(&want).enumerate() {
            let got = numbers(path);
            let same =
                got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < CLOSE);
            if !same {
                failures.push(format!(
                    "case {n} path {k}: {got:.2?}\nwant {want:?}\n{source}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ; first:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
