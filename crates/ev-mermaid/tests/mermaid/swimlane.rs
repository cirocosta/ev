//! Native swimlane semantics and geometry. The full documentation corpus is
//! copied verbatim from Pele 1dd58b7ebb0ec654fa7dc4304d50cf8fd3a65d7b,
//! tests/corpus/swimlane-docs.json (MIT; see NOTICE). This is a semantic
//! compatibility suite, not a pixel-equivalence claim: titles are horizontal
//! and dense-edge routing deliberately uses a bounded, non-iterative layout.

use std::fmt::Write;

use ev_mermaid::{FixedWidth, Item, Measure, Point, Role, Scene, Seg};

fn scene(source: &str) -> Scene {
    ev_mermaid::parse(source)
        .expect("parses")
        .layout(&FixedWidth(0.6))
}

fn at(scene: &Scene, label: &str) -> (f32, f32) {
    scene
        .items
        .iter()
        .find_map(|item| match item {
            Item::Text { x, y, text, .. } if text == label => Some((*x, *y)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing text {label}"))
}

fn point(scene: &Scene, p: Point) {
    assert!(p.x.is_finite() && p.y.is_finite());
    assert!(
        p.x >= -0.1 && p.x <= scene.width + 0.1,
        "x {} outside {}",
        p.x,
        scene.width
    );
    assert!(
        p.y >= -0.1 && p.y <= scene.height + 0.1,
        "y {} outside {}",
        p.y,
        scene.height
    );
}

fn contained(scene: &Scene) {
    assert!(scene.width.is_finite() && scene.height.is_finite());
    assert!(scene.width > 0. && scene.height > 0.);
    for item in &scene.items {
        match item {
            Item::Rect { x, y, w, h, .. } => {
                assert!(*w >= 0. && *h >= 0.);
                point(scene, Point { x: *x, y: *y });
                point(scene, Point { x: x + w, y: y + h });
            }
            Item::Text {
                x, y, text, font, ..
            } => {
                let width = FixedWidth(0.6).width(text, *font);
                point(
                    scene,
                    Point {
                        x: x - width / 2.,
                        y: y - font.size / 2.,
                    },
                );
                point(
                    scene,
                    Point {
                        x: x + width / 2.,
                        y: y + font.size / 2.,
                    },
                );
            }
            Item::Path { segs, .. } => {
                for seg in segs {
                    match *seg {
                        Seg::Move(p) | Seg::Line(p) => point(scene, p),
                        Seg::Cubic(a, b, c) => {
                            point(scene, a);
                            point(scene, b);
                            point(scene, c);
                        }
                        Seg::Close => {}
                    }
                }
            }
        }
    }
}

fn lanes(scene: &Scene) -> Vec<(f32, f32, f32, f32)> {
    scene
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Rect {
                x,
                y,
                w,
                h,
                radius,
                fill: None,
                ..
            } if *radius == 0. => Some((*x, *y, *w, *h)),
            _ => None,
        })
        .collect()
}

fn inside(p: (f32, f32), b: (f32, f32, f32, f32)) -> bool {
    p.0 > b.0 && p.0 < b.0 + b.2 && p.1 > b.1 && p.1 < b.1 + b.3
}

#[test]
fn full_pele_documentation_corpus_has_contained_geometry_and_real_nodes() {
    let docs: Vec<String> =
        serde_json::from_str(include_str!("../pele/swimlane-docs.json")).expect("corpus");
    assert_eq!(docs.len(), 13, "entire upstream corpus");
    for (i, source) in docs.iter().enumerate() {
        let s = scene(source);
        contained(&s);
        assert!(!lanes(&s).is_empty(), "example {i}");
        assert!(
            s.items.iter().any(|item| matches!(
                item,
                Item::Text {
                    role: Role::Text,
                    ..
                }
            )),
            "example {i} has nodes"
        );
    }
}

#[test]
fn directions_preserve_lane_order_membership_and_shared_ranks() {
    for dir in ["LR", "RL", "TB", "TD", "BT"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph Alpha\na1 --> a2\nend\nsubgraph Beta\nb1 --> b2\nend\na1 --> b2"
        ));
        direction_geometry(&s, dir);
    }
}

fn direction_geometry(s: &Scene, dir: &str) {
    contained(s);
    let boxes = lanes(s);
    assert_eq!(boxes.len(), 2);
    for label in ["a1", "a2"] {
        assert!(inside(at(s, label), boxes[0]), "{dir}: {label}");
    }
    for label in ["b1", "b2"] {
        assert!(inside(at(s, label), boxes[1]), "{dir}: {label}");
    }
    shared_rank_geometry(s, dir, &boxes);
}

fn shared_rank_geometry(s: &Scene, dir: &str, boxes: &[(f32, f32, f32, f32)]) {
    let sideways = matches!(dir, "LR" | "RL");
    let orient = |p: (f32, f32)| if sideways { p } else { (p.1, p.0) };
    let [a1, a2, b1, b2] = ["a1", "a2", "b1", "b2"].map(|label| orient(at(s, label)));
    assert_eq!(a1.0, b1.0);
    assert_eq!(a2.0, b2.0);
    assert_eq!(a1.0 < a2.0, !matches!(dir, "RL" | "BT"));
    let first = orient((boxes[0].0, boxes[0].1));
    let second = orient((boxes[1].0, boxes[1].1));
    let size = orient((boxes[0].2, boxes[0].3));
    assert_eq!(first.0, second.0);
    assert!(first.1 + size.1 <= second.1 + 0.01);
}

#[test]
fn repeated_slots_center_each_rank_independently() {
    for dir in ["TB", "BT", "LR", "RL"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph Shared\na[First]\nb[Much wider second label]\nc[Left]\nd[Right label]\ne[Last]\nend\na --> b\nb --> c\nb --> d\nc --> e\nd --> e"
        ));
        contained(&s);
        let [first, wide, left, right, last] = [
            "First",
            "Much wider second label",
            "Left",
            "Right label",
            "Last",
        ]
        .map(|label| {
            let (x, y) = at(&s, label);
            if matches!(dir, "LR" | "RL") {
                (y, x)
            } else {
                (x, y)
            }
        });
        // Three single-item rows and one two-item row use the same slot.
        // Stale accumulated usage would shift a later row off its center.
        assert_eq!(first.0, wide.0);
        assert_eq!(wide.0, last.0);
        assert_eq!(left.1, right.1);
        assert!(left.0 < wide.0 && wide.0 < right.0);
    }
}

#[test]
fn subgraph_directions_are_ignored() {
    let source =
        "swimlane-beta LR\nsubgraph First\na --> b\nend\nsubgraph Second\nc --> d\nend\nb --> c";
    let s = scene(source);
    let changed = scene(
        &source
            .replace("subgraph First", "subgraph First\ndirection BT")
            .replace("subgraph Second", "subgraph Second\ndirection TD"),
    );
    assert_eq!(s, changed);
}

#[test]
fn loose_nodes_use_one_unnamed_lane_after_declared_lanes() {
    let s = scene("swimlane-beta LR\nloose --> other\nsubgraph Named\na --> b\nend\nother --> a");
    contained(&s);
    let boxes = lanes(&s);
    assert_eq!(boxes.len(), 2);
    assert!(inside(at(&s, "a"), boxes[0]));
    assert!(inside(at(&s, "loose"), boxes[1]));
    assert!(inside(at(&s, "other"), boxes[1]));
    assert!(!s.texts().any(|t| t.contains("__swimlane")));
}

#[test]
fn nested_and_empty_groups_stay_inside_their_lane() {
    for dir in ["LR", "RL", "TB", "BT"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph Outer\nsubgraph Inner [Nested process]\na --> b\nend\nsubgraph Empty [Empty process]\nend\nend\nsubgraph Vacant\nend\nb --> x"
        ));
        contained(&s);
        let boxes = lanes(&s);
        assert_eq!(boxes.len(), 3);
        for label in ["a", "b", "Nested process", "Empty process"] {
            assert!(inside(at(&s, label), boxes[0]), "{dir}: {label}");
        }
        assert!(inside(at(&s, "Vacant"), boxes[1]));
        assert!(inside(at(&s, "x"), boxes[2]));
    }
}

#[test]
fn cycles_decisions_labels_and_parallel_edges_are_drawn() {
    let s = scene(
        "swimlane-beta LR\nsubgraph Intake\na[Start] --> b{Ready?}\nend\nsubgraph Work\nc[Finish]\nend\nb -->|Yes| c\nb -->|No| a\nc -->|Retry| a\na -->|Again| a\nb -.->|Maybe| c",
    );
    contained(&s);
    for label in [
        "Start", "Ready?", "Finish", "Yes", "No", "Retry", "Again", "Maybe",
    ] {
        at(&s, label);
    }
    let edge_count = s
        .items
        .iter()
        .filter(|i| {
            matches!(
                i,
                Item::Path {
                    fill: None,
                    stroke: Some(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(edge_count, 6);
}

#[test]
fn long_labels_and_dense_edges_have_finite_contained_bounded_output() {
    for dir in ["LR", "RL", "TB", "BT"] {
        let mut source = format!("swimlane-beta {dir}\n");
        for lane in 0..3 {
            writeln!(
                source,
                "subgraph L{lane} [{}]",
                "Long lane title ".repeat(14)
            )
            .unwrap();
            for n in 0..8 {
                writeln!(
                    source,
                    "n{lane}_{n}[{} {lane} {n}]",
                    "Long node text ".repeat(8)
                )
                .unwrap();
            }
            source.push_str("end\n");
        }
        for n in 0..8 {
            for m in 0..8 {
                writeln!(
                    source,
                    "n0_{n} -->|{}| n1_{m}\nn1_{m} --> n2_{n}",
                    "edge label ".repeat(8)
                )
                .unwrap();
            }
        }
        let s = scene(&source);
        contained(&s);
        assert!(s.items.len() < 6000);
        assert!(s.width < 1_000_000. && s.height < 1_000_000.);
    }
}

#[test]
fn rejects_malformed_syntax_and_input_limits() {
    for source in [
        "swimlane-beta LR\na -->",
        "swimlane-beta LR\nsubgraph Missing\na",
        "swimlane-betax LR\na",
        "swimlanes LR\na",
        "swimlane-beta sideways\na",
    ] {
        assert!(ev_mermaid::parse(source).is_err(), "{source}");
    }
    let mut source = String::from("swimlane-beta\n");
    for n in 0..501 {
        writeln!(source, "n{n}").unwrap();
    }
    assert!(ev_mermaid::parse(&source).is_err());
}

#[test]
fn long_links_reserve_the_requested_rank_distance_without_dummy_expansion() {
    let short = scene("swimlane-beta TB\na --> b");
    let long = scene("swimlane-beta TB\na ------> b");
    assert!(at(&long, "b").1 - at(&long, "a").1 > at(&short, "b").1 - at(&short, "a").1);
    contained(&long);
}

#[test]
fn complete_node_and_nested_group_boxes_fit_in_lane_bands() {
    for dir in ["LR", "RL", "TB", "BT"] {
        let title = "nested long title ".repeat(24);
        let source = format!(
            "swimlane-beta {dir}\nsubgraph First\nsubgraph Inner [{title}]\nsubgraph Deep\na[{}] --> b\nend\nend\nsubgraph Empty [{title}]\nend\nend\nsubgraph Second\nc --> d\nend\nb --> c",
            "long node ".repeat(14)
        );
        let s = scene(&source);
        contained(&s);
        let bands = lanes(&s);
        for item in &s.items {
            if let Item::Rect {
                x,
                y,
                w,
                h,
                fill: Some(paint),
                ..
            } = item
            {
                if paint.role != Role::Surface
                    && !(paint.role == Role::SurfaceAlt && paint.alpha < 1.)
                {
                    continue;
                }
                assert!(
                    bands.iter().any(|&(bx, by, bw, bh)| *x >= bx
                        && *y >= by
                        && x + w <= bx + bw + 0.1
                        && y + h <= by + bh + 0.1),
                    "{dir}: node/group outside lanes: {item:?}"
                );
            }
        }
    }
}

#[test]
fn first_declared_membership_wins_when_a_node_is_mentioned_again() {
    let s = scene("swimlane-beta TB\nsubgraph First\na --> b\nend\nsubgraph Second\na --> c\nend");
    let bands = lanes(&s);
    assert!(inside(at(&s, "a"), bands[0]));
    assert!(inside(at(&s, "b"), bands[0]));
    assert!(inside(at(&s, "c"), bands[1]));
}

#[test]
fn maximum_size_cyclic_graph_does_not_expand_long_links_into_dummy_nodes() {
    let mut source = String::from("swimlane-beta BT\n");
    for n in 0..500 {
        writeln!(source, "n{n}").unwrap();
    }
    for n in 0..499 {
        writeln!(source, "n{n} ----------> n{}\nn{} --> n{n}", n + 1, n + 1).unwrap();
    }
    let s = scene(&source);
    contained(&s);
    assert!(s.items.len() < 7000);
}

#[test]
fn routed_edges_clear_unrelated_rectangular_nodes() {
    let s = scene(
        "swimlane-beta TB\nsubgraph First\na[Start] --> b[Middle] --> c[Finish]\nd[Another start] --> e[An unusually tall<br/>node with several<br/>lines of text] --> f[Other end]\nend\nsubgraph Second\nx --> y --> z\nend\na --> c\nf --> a\nb --> z\nz --> x",
    );
    contained(&s);
    let boxes: Vec<_> = s
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Rect {
                x,
                y,
                w,
                h,
                fill: Some(paint),
                ..
            } if paint.role == Role::Surface => Some((*x, *y, *w, *h)),
            _ => None,
        })
        .collect();
    let check = |p: Point| {
        assert!(
            !boxes.iter().any(|&(x, y, w, h)| p.x > x + 0.1
                && p.x < x + w - 0.1
                && p.y > y + 0.1
                && p.y < y + h - 0.1),
            "edge enters node at {p:?}"
        );
    };
    for item in &s.items {
        let Item::Path {
            segs,
            fill: None,
            stroke: Some(stroke),
        } = item
        else {
            continue;
        };
        if stroke.role != Role::Line {
            continue;
        }
        let mut at = Point::default();
        for seg in segs {
            match *seg {
                Seg::Move(p) => {
                    at = p;
                    check(p);
                }
                Seg::Line(end) => {
                    for k in 0..=100 {
                        let t = f32::from(u16::try_from(k).unwrap()) / 100.;
                        check(Point {
                            x: at.x * (1. - t) + end.x * t,
                            y: at.y * (1. - t) + end.y * t,
                        });
                    }
                    at = end;
                }
                Seg::Cubic(first, second, end) => {
                    for k in 0..=100 {
                        let fraction = f32::from(u16::try_from(k).unwrap()) / 100.;
                        let remaining = 1. - fraction;
                        check(Point {
                            x: remaining * remaining * remaining * at.x
                                + 3. * remaining * remaining * fraction * first.x
                                + 3. * remaining * fraction * fraction * second.x
                                + fraction * fraction * fraction * end.x,
                            y: remaining * remaining * remaining * at.y
                                + 3. * remaining * remaining * fraction * first.y
                                + 3. * remaining * fraction * fraction * second.y
                                + fraction * fraction * fraction * end.y,
                        });
                    }
                    at = end;
                }
                Seg::Close => {}
            }
        }
    }
}

#[test]
fn previously_declared_groups_can_be_nested_by_reference() {
    let s = scene(
        "swimlane-beta TB\nsubgraph Child\na --> b\nend\nsubgraph Middle\nChild\nend\nsubgraph Outer\nMiddle\nend",
    );
    contained(&s);
    let frames: Vec<_> = s
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Rect {
                x,
                y,
                w,
                h,
                fill: Some(paint),
                ..
            } if paint.role == Role::SurfaceAlt && paint.alpha < 1. => Some((*x, *y, *w, *h)),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 2);
    let (child, parent) = (frames[0], frames[1]);
    assert!(
        child.0 >= parent.0
            && child.1 >= parent.1
            && child.0 + child.2 <= parent.0 + parent.2
            && child.1 + child.3 <= parent.1 + parent.3,
        "child={child:?} parent={parent:?}"
    );
}

#[test]
fn long_return_edge_labels_fit_in_their_route_margin() {
    for dir in ["LR", "RL", "TB", "BT"] {
        let source = format!(
            "swimlane-beta {dir}\na --> b --> c\nc -->|{}| a",
            "a substantial return label ".repeat(30)
        );
        contained(&scene(&source));
    }
}

#[test]
fn group_endpoints_and_empty_top_level_lanes_render_real_edges() {
    let s = scene(
        "swimlane-beta LR\nsubgraph First\nsubgraph Inner\na[Step]\nend\nend\nsubgraph Empty\nend\nInner -->|handoff| Empty\na -->|contained| Inner",
    );
    contained(&s);
    at(&s, "handoff");
    at(&s, "contained");
    let paths: Vec<_> = s
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Path {
                segs,
                fill: None,
                stroke: Some(stroke),
            } if stroke.role == Role::Line => Some(segs),
            _ => None,
        })
        .collect();
    assert_eq!(paths.len(), 2);
    assert!(paths.iter().all(|segs| segs.len() >= 2));
}

#[test]
fn self_loop_labels_and_curves_fit_their_own_lane_in_every_direction() {
    for dir in ["LR", "RL", "TB", "BT"] {
        for label in [
            "This self loop label is deliberately longer than the node".to_owned(),
            "many lines<br/>".repeat(20),
        ] {
            for lane in ["First", "Second"] {
                let source = format!(
                    "swimlane-beta {dir}\nsubgraph First\na[Node]\nend\nsubgraph Second\nb[Node]\nend\n{} -->|{label}| {}",
                    if lane == "First" { "a" } else { "b" },
                    if lane == "First" { "a" } else { "b" },
                );
                let s = scene(&source);
                contained(&s);
                let b = lanes(&s)[usize::from(lane == "Second")];
                // retain only loop geometry, then check it in lane-local coordinates.
                let mut own = Scene {
                    width: b.2,
                    height: b.3,
                    items: s
                        .items
                        .into_iter()
                        .filter(|item| match item {
                            Item::Rect {
                                fill: Some(paint), ..
                            } => paint.role == Role::Canvas,
                            Item::Text { text, .. } => {
                                text != "Node" && text != "First" && text != "Second"
                            }
                            Item::Path { .. } => true,
                            Item::Rect { .. } => false,
                        })
                        .collect(),
                };
                for item in &mut own.items {
                    match item {
                        Item::Rect { x, y, .. } | Item::Text { x, y, .. } => {
                            *x -= b.0;
                            *y -= b.1;
                        }
                        Item::Path { segs, .. } => {
                            for seg in segs {
                                let shift = |p: &mut Point| {
                                    p.x -= b.0;
                                    p.y -= b.1;
                                };
                                match seg {
                                    Seg::Move(p) | Seg::Line(p) => shift(p),
                                    Seg::Cubic(a, b, c) => {
                                        shift(a);
                                        shift(b);
                                        shift(c);
                                    }
                                    Seg::Close => {}
                                }
                            }
                        }
                    }
                }
                assert_ne!(own.items.len(), 0);
                contained(&own);
            }
        }
    }
}

#[test]
fn empty_lane_handoffs_have_contained_labels_and_nonzero_paths() {
    for dir in ["LR", "RL", "TB", "TD", "BT"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph A\nend\nsubgraph B\nend\nA -->|This is a deliberately very long handoff label for two empty lanes| B"
        ));
        contained(&s);
        let paths: Vec<_> = s
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Path { segs, .. } => Some(segs),
                _ => None,
            })
            .collect();
        assert_eq!(paths.len(), 2, "shaft and arrowhead: {dir}");
        for path in paths {
            let points: Vec<_> = path
                .iter()
                .flat_map(|seg| match *seg {
                    Seg::Move(p) | Seg::Line(p) => vec![p],
                    Seg::Cubic(a, b, c) => vec![a, b, c],
                    Seg::Close => vec![],
                })
                .collect();
            assert!(
                points
                    .iter()
                    .any(|p| (p.x - points[0].x).hypot(p.y - points[0].y) > 2.),
                "collapsed path: {dir} {path:?}"
            );
        }
    }
}

#[test]
fn sibling_nested_groups_do_not_overlap_when_ranks_interleave() {
    for dir in ["LR", "RL", "TB", "TD", "BT"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph Lane\nsubgraph One\na --> b\nend\nsubgraph Two\nc --> d\nend\nend\na --> c"
        ));
        contained(&s);
        let frames: Vec<_> = s
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Rect {
                    x,
                    y,
                    w,
                    h,
                    fill: Some(paint),
                    ..
                } if paint.role == Role::SurfaceAlt && paint.alpha < 1. => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .collect();
        assert_eq!(frames.len(), 2);
        let (a, b) = (frames[0], frames[1]);
        assert!(
            a.0 + a.2 <= b.0 + 0.1
                || b.0 + b.2 <= a.0 + 0.1
                || a.1 + a.3 <= b.1 + 0.1
                || b.1 + b.3 <= a.1 + 0.1,
            "overlap: {dir} {a:?} {b:?}"
        );
        let lane = lanes(&s)[0];
        for b in frames {
            assert!(
                b.0 >= lane.0
                    && b.1 >= lane.1
                    && b.0 + b.2 <= lane.0 + lane.2 + 0.1
                    && b.1 + b.3 <= lane.1 + lane.3 + 0.1,
                "outside owner: {dir} {b:?} {lane:?}"
            );
        }
    }
}

#[test]
fn unlabeled_adjacent_lane_edges_have_a_shaft_and_arrowhead() {
    for dir in ["LR", "RL", "TB", "TD", "BT"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph A\nend\nsubgraph B\nend\nA --> B"
        ));
        contained(&s);
        let boxes = lanes(&s);
        assert!(
            if matches!(dir, "LR" | "RL") {
                boxes[1].1 - (boxes[0].1 + boxes[0].3) >= 20.
            } else {
                boxes[1].0 - (boxes[0].0 + boxes[0].2) >= 20.
            },
            "no usable relation corridor: {dir} {boxes:?}"
        );
        for item in &s.items {
            if let Item::Path { segs, .. } = item {
                let points: Vec<_> = segs
                    .iter()
                    .filter_map(|seg| match *seg {
                        Seg::Move(p) | Seg::Line(p) => Some(p),
                        _ => None,
                    })
                    .collect();
                assert!(points.len() >= 2);
                assert!(
                    points
                        .iter()
                        .any(|p| (p.x - points[0].x).hypot(p.y - points[0].y) > 2.),
                    "collapsed path: {dir} {segs:?}"
                );
            }
        }
    }
}

#[test]
fn populated_group_handoff_labels_fit_in_every_direction() {
    for dir in ["LR", "RL", "TB", "TD", "BT"] {
        for endpoints in ["A", "Inner"] {
            let s = scene(&format!(
                "swimlane-beta {dir}\nsubgraph A\nsubgraph Inner\na --> b\nend\nend\nsubgraph B\nc --> d\nend\n{endpoints} -->|{}| B",
                "long populated group handoff ".repeat(20)
            ));
            contained(&s);
        }
    }
}

#[test]
fn deep_sibling_slots_include_titles_empty_groups_and_direct_children() {
    for dir in ["LR", "RL", "TB", "TD", "BT"] {
        let s = scene(&format!(
            "swimlane-beta {dir}\nsubgraph Lane\nsubgraph Wrapper\nx --> y\nsubgraph One [{}]\na --> b\nend\nsubgraph Two [{}]\nc --> d\nend\nsubgraph Vacant [{}]\nend\nend\nend\na --> c",
            "One long title ".repeat(8),
            "Two long title ".repeat(8),
            "Empty long title ".repeat(8)
        ));
        contained(&s);
        let frames: Vec<_> = s
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Rect {
                    x,
                    y,
                    w,
                    h,
                    fill: Some(paint),
                    ..
                } if paint.role == Role::SurfaceAlt && paint.alpha < 1. => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .collect();
        assert_eq!(frames.len(), 4);
        let smallest = |label: &str| {
            *frames
                .iter()
                .filter(|&&b| inside(at(&s, label), b))
                .min_by(|a, b| (a.2 * a.3).total_cmp(&(b.2 * b.3)))
                .unwrap()
        };
        let siblings = [
            smallest("a"),
            smallest("c"),
            smallest("Empty long title ".repeat(8).trim_end()),
        ];
        let owner = smallest("x");
        for (i, &a) in siblings.iter().enumerate() {
            assert!(
                a.0 >= owner.0
                    && a.1 >= owner.1
                    && a.0 + a.2 <= owner.0 + owner.2 + 0.1
                    && a.1 + a.3 <= owner.1 + owner.3 + 0.1,
                "outside nested owner: {dir} {a:?} {owner:?}"
            );
            assert!(
                !inside(at(&s, "x"), a) && !inside(at(&s, "y"), a),
                "direct child enters sibling: {dir}"
            );
            for &b in &siblings[i + 1..] {
                assert!(
                    a.0 + a.2 <= b.0 + 0.1
                        || b.0 + b.2 <= a.0 + 0.1
                        || a.1 + a.3 <= b.1 + 0.1
                        || b.1 + b.3 <= a.1 + 0.1,
                    "deep overlap: {dir} {a:?} {b:?}"
                );
            }
        }
    }
}

/// Mermaid 13 dropped the suffix and kept the older header as an alias.
#[test]
fn both_headers_draw_the_same_diagram() {
    for body in [
        "\na --> b",
        " LR\na --> b",
        " TB\nsubgraph First\na --> b\nend\nsubgraph Second\nc\nend\nb --> c",
    ] {
        assert_eq!(
            scene(&format!("swimlane{body}")),
            scene(&format!("swimlane-beta{body}")),
            "{body:?}"
        );
    }
}
