//! The class diagram port against Pele itself: tests/pele/class.json
//! holds Mermaid's documented class diagrams and a few more, drawn by
//! Pele's own renderer with text measured at a fixed advance (see
//! tests/pele/class.mjs). Measured the same way, the port must place
//! every class, note, interface, and namespace where Pele does, and draw
//! every edge along the same path.

mod common;

use common::{Element, elements, path_points};
use ev_mermaid::{Diagram, FixedWidth, Seg};
use serde_json::Value;

const CLOSE: f64 = 0.02;

/// Where Pele put each class, note, and interface: its center.
fn pele_nodes(els: &[Element]) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for e in els {
        let id = e.attrs.get("data-id").cloned().unwrap_or_default();
        if e.name != "g" || id.is_empty() || !e.class().starts_with("pele-node") {
            continue;
        }
        let t = &e.attrs["transform"];
        let inner = t.trim_start_matches("translate(").trim_end_matches(')');
        let (x, y) = inner.split_once(',').expect("a translate");
        out.push((id, x.parse().expect("x"), y.parse().expect("y")));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Each namespace's box: its top left corner and size.
fn pele_groups(els: &[Element]) -> Vec<(String, f64, f64, f64, f64)> {
    let mut out = Vec::new();
    for (i, e) in els.iter().enumerate() {
        if e.name == "g" && e.class().starts_with("pele-cluster pele-namespace") {
            let r = &els[i + 1];
            let num = |k: &str| f64::from(r.num(k));
            out.push((
                e.attrs["data-id"].clone(),
                num("x"),
                num("y"),
                num("width"),
                num("height"),
            ));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The numbers of each edge's path, in order.
fn pele_paths(els: &[Element]) -> Vec<Vec<f64>> {
    let mut out = Vec::new();
    for (i, e) in els.iter().enumerate() {
        if e.name == "g" && e.class().starts_with("pele-edge ") {
            out.push(path_points(&els[i + 1].attrs["d"]));
        }
    }
    out
}

/// The middle of each edge label, from its patch.
fn pele_labels(els: &[Element]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for (i, e) in els.iter().enumerate() {
        if e.name == "g" && e.class() == "pele-edge-label" {
            let r = &els[i + 1];
            let num = |k: &str| f64::from(r.num(k));
            out.push((num("x") + num("width") / 2., num("y") + num("height") / 2.));
        }
    }
    out
}

/// Each cardinality and its middle: Pele writes its baseline 0.35 em
/// below.
fn pele_cards(els: &[Element]) -> Vec<(String, f64, f64)> {
    els.iter()
        .filter(|e| e.name == "text" && e.class() == "pele-cardinality")
        .map(|e| {
            (
                e.text.clone(),
                f64::from(e.num("x")),
                f64::from(e.num("y")) - 11. * 0.35,
            )
        })
        .collect()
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

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < CLOSE
}

/// How the edge labels or cardinalities differ from Pele's, if they do.
fn text_differs(els: &[Element], laid: &ev_mermaid::class::Laid) -> Option<String> {
    let want = pele_labels(els);
    let same = want.len() == laid.labels.len()
        && laid
            .labels
            .iter()
            .zip(&want)
            .all(|(a, b)| close(a.0, b.0) && close(a.1, b.1));
    if !same {
        return Some(format!("labels {:.2?}\nwant {want:?}", laid.labels));
    }
    let want = pele_cards(els);
    let same = want.len() == laid.cards.len()
        && laid
            .cards
            .iter()
            .zip(&want)
            .all(|(a, b)| a.0 == b.0 && close(a.1, b.1) && close(a.2, b.2));
    (!same).then(|| format!("cards {:.2?}\nwant {want:?}", laid.cards))
}

#[test]
fn lays_out_class_diagrams_as_pele_does() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("pele/class.json")).expect("fixture parses");
    let mut failures = Vec::new();
    for (n, case) in cases.iter().enumerate() {
        let source = case["source"].as_str().expect("a source");
        let els = elements(case["svg"].as_str().expect("an svg"));
        let diagram = match ev_mermaid::parse(source) {
            Ok(Diagram::Class(diagram)) => diagram,
            other => {
                failures.push(format!("case {n}: does not parse: {other:?}\n{source}"));
                continue;
            }
        };
        let laid = ev_mermaid::class::layout(&diagram, &FixedWidth(0.6));
        let mut got: Vec<(String, f64, f64)> = laid
            .nodes
            .iter()
            .map(|(id, x, y, _, _)| (id.clone(), *x, *y))
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let want = pele_nodes(&els);
        let same = got.len() == want.len()
            && got
                .iter()
                .zip(&want)
                .all(|(a, b)| a.0 == b.0 && close(a.1, b.1) && close(a.2, b.2));
        if !same {
            failures.push(format!(
                "case {n}: nodes {got:.2?}\nwant {want:?}\n{source}"
            ));
            continue;
        }
        let mut got = laid.groups.clone();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let want = pele_groups(&els);
        let same = got.len() == want.len()
            && got.iter().zip(&want).all(|(a, b)| {
                a.0 == b.0
                    && close(a.1, b.1)
                    && close(a.2, b.2)
                    && close(a.3, b.3)
                    && close(a.4, b.4)
            });
        if !same {
            failures.push(format!(
                "case {n}: groups {got:.2?}\nwant {want:?}\n{source}"
            ));
            continue;
        }
        if let Some(failure) = text_differs(&els, &laid) {
            failures.push(format!("case {n}: {failure}\n{source}"));
            continue;
        }
        let want = pele_paths(&els);
        if want.len() != laid.paths.len() {
            failures.push(format!(
                "case {n}: {} paths, want {}\n{source}",
                laid.paths.len(),
                want.len()
            ));
            continue;
        }
        for (k, (path, want)) in laid.paths.iter().zip(&want).enumerate() {
            let got = numbers(path);
            let same = got.len() == want.len() && got.iter().zip(want).all(|(a, b)| close(*a, *b));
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
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
