//! The state diagram port against Pele itself: tests/pele/state.json holds
//! Mermaid's documented state diagrams and a few more, drawn by Pele's own
//! renderer with text measured at a fixed advance (see
//! tests/pele/state.mjs). Measured the same way, the port must place every
//! state, composite, and note where Pele does, and draw every transition
//! along the same path.

use crate::common;

use common::Element;
use ev_mermaid::{Diagram, FixedWidth};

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

#[test]
fn lays_out_state_diagrams_as_pele_does() {
    common::matches_pele(
        include_str!("../pele/state.json"),
        |source| {
            let Ok(Diagram::State(diagram)) = ev_mermaid::parse(source) else {
                return None;
            };
            let laid = ev_mermaid::state::layout(&diagram, &FixedWidth(0.6));
            Some((laid.nodes, laid.paths))
        },
        pele_nodes,
        pele_paths,
    );
}
