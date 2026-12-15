use ev_mermaid::{
    FixedWidth, Item, Seg,
    eventmodeling::{self, Diagram},
    source,
};
fn parse(s: &str) -> Diagram {
    eventmodeling::parse(&source::prepare(s).unwrap()).unwrap()
}
fn relations(d: &Diagram) -> Vec<(&str, &str)> {
    d.relations
        .iter()
        .map(|&(s, t)| (d.frames[s].id.as_str(), d.frames[t].id.as_str()))
        .collect()
}
fn bounds(d: &Diagram) {
    let scene = eventmodeling::draw(d, &FixedWidth(0.6));
    let point = |x: f32, y: f32| {
        assert!(x.is_finite() && y.is_finite());
        assert!(
            x >= 0. && y >= 0. && x <= scene.width && y <= scene.height,
            "{x},{y} outside {},{}",
            scene.width,
            scene.height
        );
    };
    for item in &scene.items {
        match item {
            Item::Rect { x, y, w, h, .. } => {
                point(*x, *y);
                point(x + w, y + h);
            }
            Item::Text {
                x,
                y,
                text,
                font,
                anchor,
                ..
            } => {
                use ev_mermaid::Measure;
                let w = FixedWidth(0.6).width(text, *font);
                let left = if *anchor == ev_mermaid::Anchor::Middle {
                    x - w / 2.
                } else {
                    *x
                };
                point(left, y - font.line_height() / 2.);
                point(left + w, y + font.line_height() / 2.);
            }
            Item::Path { segs, .. } => {
                for seg in segs {
                    match seg {
                        Seg::Move(p) | Seg::Line(p) => point(p.x, p.y),
                        Seg::Cubic(a, b, c) => {
                            point(a.x, a.y);
                            point(b.x, b.y);
                            point(c.x, c.y);
                        }
                        Seg::Close => {}
                    }
                }
            }
        }
    }
}
#[test]
fn pele_documentation_corpus() {
    let corpus: Vec<String> =
        serde_json::from_str(include_str!("../pele/eventmodeling-docs.json")).unwrap();
    assert_eq!(corpus.len(), 12);
    for example in corpus {
        bounds(&parse(&example));
    }
}
#[test]
fn nearest_other_lane_reset_and_explicit_sources() {
    let d = parse(
        "eventmodeling\ntf 01 evt A\ntf 02 evt B\ntf 03 rmo C\ntf 04 rmo D\nrf 05 ui E\nrf 06 cmd F ->> 02 ->> 01 ->> 99\ntf 07 evt G ->> 08\ntf 08 cmd H",
    );
    assert_eq!(
        relations(&d),
        [
            ("02", "03"),
            ("02", "04"),
            ("01", "06"),
            ("02", "06"),
            ("07", "08")
        ]
    );
    bounds(&d);
}
#[test]
fn namespace_lane_order_and_source_order() {
    let d = parse(
        "eventmodeling\ntf 03 evt External.Changed\ntf 01 cmd Cart.Add\ntf 02 evt Plain\ntf 04 evt Cart.Added\ntf 05 cmd Cart.Remove\ntf 06 evt a.b.c",
    );
    assert_eq!(
        d.lanes.iter().map(|l| l.label.as_str()).collect::<Vec<_>>(),
        ["C/RM: Cart", "Events", "Stream: External", "Stream: Cart"]
    );
    assert_eq!(
        d.frames.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
        ["03", "01", "02", "04", "05", "06"]
    );
    assert_eq!(d.frames[0].name, "Changed");
    assert_eq!(d.frames[5].name, "a.b.c");
    assert_eq!(d.frames[0].lane, 2);
    assert_eq!(d.frames[2].lane, 1);
    let scene = eventmodeling::draw(&d, &FixedWidth(0.6));
    let xs: Vec<_> = scene
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Text { x, text, .. } if d.frames.iter().any(|f| &f.name == text) => Some(*x),
            _ => None,
        })
        .collect();
    assert!(xs.windows(2).all(|x| x[0] < x[1]));
    bounds(&d);
}
#[test]
fn data_notes_specifications_and_accessibility() {
    let d = parse(
        "eventmodeling title Checkout\ntf 01 cmd Update [[Payload]] {ignored}\ntf 02 evt Updated `json` {value: 1}\naccTitle: Accessible\naccDescr {\nDescription\n}\nentity Updated\ndata Payload {\nvalue: 2\n}\nnote 02 `md` {\nfirst line\nsecond line\n}\ngwt 01 given evt Before evt Other when cmd Update then evt Updated\ngwt 02 given evt A then evt B",
    );
    assert_eq!(d.title.as_deref(), Some("Checkout"));
    assert_eq!(d.acc_title.as_deref(), Some("Accessible"));
    assert_eq!(d.acc_descr.as_deref(), Some("Description"));
    assert_eq!(d.frames[0].data.as_deref(), Some("value: 2"));
    assert_eq!(d.frames[1].data_type.as_deref(), Some("json"));
    assert_eq!(d.notes[0].text, "first line\nsecond line");
    assert_eq!(d.specifications[0].given, ["Before", "Other"]);
    assert_eq!(d.specifications[1].when, Vec::<String>::new());
    assert_eq!(d.entities, ["Updated"]);
    let scene = eventmodeling::draw(&d, &FixedWidth(0.6));
    assert!(scene.texts().any(|s| s == "When  Update"));
    bounds(&d);
}
#[test]
fn malformed_and_resource_bounds() {
    for s in [
        "eventmodeling\ntf 1234 evt A",
        "eventmodeling\ntf 01 evt A\nrf 01 ui B",
        "eventmodeling\ntf 01 evt data",
        "eventmodeling\ntf 01 evt A {",
        "eventmodeling\ngwt 01 given then evt A",
        "eventmodeling\ntf 01 evt A `bad` {x}",
        "eventmodeling\nunknown A",
    ] {
        assert!(
            eventmodeling::parse(&source::prepare(s).unwrap()).is_err(),
            "{s}"
        );
    }
    let mut s = String::from("eventmodeling\n");
    for i in 0..501 {
        use std::fmt::Write;
        writeln!(s, "tf {i} evt A").unwrap();
    }
    assert!(matches!(
        eventmodeling::parse(&source::prepare(&s).unwrap()),
        Err(ev_mermaid::Error::Limit(_))
    ));
    let long = format!(
        "eventmodeling\ntf 01 evt {} {{ {} }}\nnote 01 {{\n{}\n}}",
        "A".repeat(4000),
        "é".repeat(4000),
        "x".repeat(4000)
    );
    bounds(&parse(&long));
    bounds(&parse("eventmodeling"));
}

#[test]
fn raw_lines_preserve_literal_blocks_and_quotes() {
    let source = "eventmodeling\n// outside\ntf 01 evt A [[D]] {ignored}\ntf 02 evt B \"{ \"a\": 1 }\"\ntf 03 evt C [[Missing]]\ndata D {\n  %% kept\n  description: string\n    nested: true\n}\n/* ignored */";
    let lines = source
        .lines()
        .enumerate()
        .map(|(i, text)| source::Line {
            text: text.to_string(),
            num: i + 1,
        })
        .collect::<Vec<_>>();
    let d = eventmodeling::parse(&lines).unwrap();
    assert_eq!(
        d.frames[0].data.as_deref(),
        Some("%% kept\ndescription: string\n  nested: true")
    );
    assert_eq!(d.frames[1].data.as_deref(), Some("\"a\": 1"));
    assert_eq!(d.frames[2].data, None);
    bounds(&d);
}
#[test]
fn multiline_data_keeps_brace_heavy_literal_lines() {
    let payload = format!("x{}", "}".repeat(32_000));
    for newline in ["\n", "\r\n"] {
        let source = format!(
            "eventmodeling{newline}tf 01 evt A {{{newline}  {payload}{newline}  }}{newline}tf 02 cmd B"
        );
        let ev_mermaid::Diagram::EventModeling(diagram) = ev_mermaid::parse(&source).unwrap()
        else {
            panic!("expected event modeling");
        };
        assert_eq!(diagram.frames[0].data.as_deref(), Some(payload.as_str()));
        assert_eq!(diagram.frames[1].name, "B");
    }
}

#[test]
fn raw_data_block_closure_rules_are_preserved() {
    for (source, expected) in [
        ("eventmodeling\ntf 01 evt A {first} {last}", "first} {last"),
        ("eventmodeling\ntf 01 evt A {\nvalue\n\u{2003}}", "value"),
    ] {
        let lines = source
            .split('\n')
            .enumerate()
            .map(|(i, text)| source::Line {
                text: text.to_string(),
                num: i + 1,
            })
            .collect::<Vec<_>>();
        let diagram = eventmodeling::parse(&lines).unwrap();
        assert_eq!(diagram.frames[0].data.as_deref(), Some(expected));
    }
    assert!(matches!(
        eventmodeling::parse(&source::prepare("eventmodeling\ntf 01 evt A {\nx}").unwrap()),
        Err(ev_mermaid::Error::Syntax { .. })
    ));
}

#[test]
fn repeated_data_and_dense_relations_are_bounded() {
    use std::fmt::Write;
    let mut source = String::from("eventmodeling\n");
    for id in 0..100 {
        writeln!(source, "tf {id} evt A [[D]]").unwrap();
    }
    writeln!(source, "data D {{\n{}\n}}", "x".repeat(3000)).unwrap();
    assert!(matches!(
        eventmodeling::parse(&source::prepare(&source).unwrap()),
        Err(ev_mermaid::Error::Limit(_))
    ));
    let mut source = String::from("eventmodeling\n");
    for id in 0..50 {
        writeln!(source, "rf {id} evt A").unwrap();
    }
    for id in 50..75 {
        write!(source, "tf {id} cmd B").unwrap();
        for source_id in 0..50 {
            write!(source, " ->> {source_id}").unwrap();
        }
        source.push('\n');
    }
    assert!(matches!(
        eventmodeling::parse(&source::prepare(&source).unwrap()),
        Err(ev_mermaid::Error::Limit(_))
    ));
}

#[test]
fn frames_advance_and_do_not_overlap_within_lanes() {
    let d = parse("eventmodeling\ntf 01 cmd A\ntf 02 evt B\ntf 03 cmd C\ntf 04 cmd D\ntf 05 evt E");
    let scene = eventmodeling::draw(&d, &FixedWidth(0.6));
    let boxes = scene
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
            } if (paint.alpha - 0.22).abs() < f32::EPSILON => Some((*x, *y, *w, *h)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(boxes.len(), d.frames.len());
    for pair in boxes.windows(2) {
        assert!(pair[1].0 > pair[0].0);
    }
    for (i, frame) in d.frames.iter().enumerate() {
        for (j, earlier) in d.frames[..i].iter().enumerate() {
            if earlier.lane == frame.lane {
                assert!(boxes[j].0 + boxes[j].2 < boxes[i].0);
                assert_eq!(boxes[j].1, boxes[i].1);
            }
        }
    }
    bounds(&d);
}
