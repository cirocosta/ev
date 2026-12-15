//! The layout port against Pele itself: tests/pele/compound.json holds
//! random graphs laid out by Pele's `compoundLayout` (see
//! tests/pele/generate.mjs), and the port must place every node and
//! route every edge the same way.

use ev_mermaid::layout::compound::{CEdge, CNode, Dir, layout};
use ev_mermaid::layout::layered::Options;
use serde_json::Value;

const CLOSE: f64 = 0.01;

fn num(v: &Value) -> f64 {
    v.as_f64().expect("a number")
}

fn dir(v: &Value) -> Option<Dir> {
    match v.as_str()? {
        "BT" => Some(Dir::BottomTop),
        "LR" => Some(Dir::LeftRight),
        "RL" => Some(Dir::RightLeft),
        _ => Some(Dir::TopBottom),
    }
}

fn nodes(input: &Value) -> Vec<CNode> {
    input["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|n| {
            let mut c = CNode::new(num(&n["w"]), num(&n["h"]));
            c.parent = usize::try_from(n["parent"].as_i64().expect("parent")).ok();
            c.is_group = n["isGroup"].as_bool().expect("isGroup");
            c.dir = dir(&n["dir"]);
            c.pad_x = num(&n["padX"]);
            c.pad_top = num(&n["padTop"]);
            c.pad_bottom = num(&n["padBottom"]);
            c.min_w = num(&n["minW"]);
            c.seq = usize::try_from(n["seq"].as_u64().expect("seq")).expect("seq fits");
            let span = num(&n["span"]);
            c.span = if span < 0. { f64::INFINITY } else { span };
            c
        })
        .collect()
}

fn edges(input: &Value) -> Vec<CEdge> {
    input["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .map(|e| {
            let index = |k: &str| usize::try_from(e[k].as_u64().expect("index")).expect("fits");
            let mut c = CEdge::new(index("src"), index("dst"));
            c.minlen = i32::try_from(e["minlen"].as_i64().expect("minlen")).expect("fits");
            c.label_w = num(&e["labelW"]);
            c.label_h = num(&e["labelH"]);
            c
        })
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < CLOSE
}

#[test]
fn lays_out_random_graphs_as_pele_does() {
    let fixture: Value =
        serde_json::from_str(include_str!("../pele/compound.json")).expect("fixture parses");
    let o = &fixture["options"];
    let opt = Options {
        node_sep: num(&o["nodeSep"]),
        edge_sep: num(&o["edgeSep"]),
        rank_sep: num(&o["rankSep"]),
        port_sep: num(&o["portSep"]),
        head_room: num(&o["headRoom"]),
        ..Options::default()
    };
    let mut failures = Vec::new();
    for case in fixture["cases"].as_array().expect("cases") {
        let seed = case["seed"].as_u64().expect("seed");
        let input = &case["input"];
        let mut ns = nodes(input);
        let mut es = edges(input);
        let size = layout(&mut ns, &mut es, dir(&input["dir"]).expect("dir"), &opt);
        let want = case["size"].as_array().expect("size");
        if !close(size.width, num(&want[0])) || !close(size.height, num(&want[1])) {
            failures.push(format!(
                "seed {seed}: size {:.2}x{:.2}, want {}x{}",
                size.width, size.height, want[0], want[1]
            ));
            continue;
        }
        for (i, (got, want)) in ns
            .iter()
            .zip(case["nodes"].as_array().expect("nodes"))
            .enumerate()
        {
            let want: Vec<f64> = want.as_array().expect("node").iter().map(num).collect();
            if ![got.x, got.y, got.w, got.h]
                .iter()
                .zip(&want)
                .all(|(a, b)| close(*a, *b))
            {
                failures.push(format!(
                    "seed {seed} node {i}: {:.2},{:.2} {:.2}x{:.2}, want {want:?}",
                    got.x, got.y, got.w, got.h
                ));
            }
        }
        for (i, (got, want)) in es
            .iter()
            .zip(case["edges"].as_array().expect("edges"))
            .enumerate()
        {
            let route: Vec<f64> = want["route"]
                .as_array()
                .expect("route")
                .iter()
                .map(num)
                .collect();
            let flat: Vec<f64> = got
                .route
                .iter()
                .flat_map(|p| [p.x, p.y, f64::from(p.axis)])
                .collect();
            let same =
                flat.len() == route.len() && flat.iter().zip(&route).all(|(a, b)| close(*a, *b));
            if !same {
                failures.push(format!(
                    "seed {seed} edge {i}: route {flat:.2?}, want {route:?}"
                ));
            }
            let label: Vec<f64> = want["label"]
                .as_array()
                .expect("label")
                .iter()
                .map(num)
                .collect();
            if got.label_w > 0. && (!close(got.label_x, label[0]) || !close(got.label_y, label[1]))
            {
                failures.push(format!(
                    "seed {seed} edge {i}: label {:.2},{:.2}, want {label:?}",
                    got.label_x, got.label_y
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} differences, first: {:#?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
}
