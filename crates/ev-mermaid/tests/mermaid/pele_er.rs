//! The ER diagram port against Pele itself: tests/pele/er.json holds
//! Mermaid's documented ER diagrams and a few more, drawn by Pele's own
//! renderer with text measured at a fixed advance (see tests/pele/er.mjs).
//! Measured the same way, the port must place every entity where Pele
//! does, and draw every relationship along the same path.

use crate::common;

use common::{Element, path_points};
use ev_mermaid::{Diagram, FixedWidth};

/// Where Pele put each entity: its center.
fn pele_nodes(els: &[Element]) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for e in els {
        let class = e.class();
        let id = e.attrs.get("data-id").cloned().unwrap_or_default();
        if e.name != "g" || id.is_empty() {
            continue;
        }
        if class.starts_with("pele-node pele-entity") {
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
        if e.name == "g" && e.class().starts_with("pele-edge pele-er-") {
            let numbers = path_points(&els[i + 1].attrs["d"]);
            out.push(numbers);
        }
    }
    out
}

#[test]
fn lays_out_er_diagrams_as_pele_does() {
    common::matches_pele(
        include_str!("../pele/er.json"),
        |source| {
            let Ok(Diagram::Er(diagram)) = ev_mermaid::parse(source) else {
                return None;
            };
            let laid = ev_mermaid::er::layout(&diagram, &FixedWidth(0.6));
            Some((laid.nodes, laid.paths))
        },
        pele_nodes,
        pele_paths,
    );
}
