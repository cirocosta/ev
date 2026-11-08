use ev_mermaid::{
    Anchor, FixedWidth, Font, Item, Paint, Point, Role, Scene, Seg, Stroke, Weight, svg,
};

#[test]
fn escapes_labels_as_xml_text() {
    let scene = Scene {
        width: 200.,
        height: 40.,
        items: vec![Item::Text {
            x: 10.,
            y: 20.,
            text: "<script> & ]]> \"quoted\" \0\u{fffe} café".into(),
            font: Font::sans(14., Weight::Regular),
            role: Role::Text,
            anchor: Anchor::Start,
        }],
    };
    let out = svg(&scene);
    assert!(out.contains("&lt;script&gt; &amp; ]]&gt; \"quoted\" \u{fffd}\u{fffd} café"));
    assert!(!out.contains("<script>"));
    assert!(!out.contains('\0'));
}

#[test]
fn decoded_entities_cannot_inject_svg() {
    let scene = ev_mermaid::render(
        "flowchart LR\nA[\"&lt;script&gt;alert(1)&lt;/script&gt; ]]&gt; #0;\"]\n",
        &FixedWidth(0.56),
    )
    .unwrap();
    let out = svg(&scene);
    assert!(!out.contains("<script>"));
    assert!(!out.contains("]]>"));
    assert!(!out.contains('\0'));
    assert!(out.contains("&lt;script&gt;"));
}

#[test]
fn serializes_scene_geometry_and_font_properties() {
    let scene = Scene {
        width: 100.,
        height: 50.,
        items: vec![
            Item::Rect {
                x: 1.,
                y: 2.,
                w: 30.,
                h: 40.,
                radius: 3.,
                fill: Some(Paint {
                    role: Role::Surface,
                    alpha: 0.5,
                }),
                stroke: Some(Stroke {
                    role: Role::Line,
                    width: 2.,
                    dash: Some((3., 4.)),
                }),
            },
            Item::Path {
                segs: vec![
                    Seg::Move(Point { x: 1., y: 2. }),
                    Seg::Line(Point { x: 3., y: 4. }),
                    Seg::Cubic(
                        Point { x: 5., y: 6. },
                        Point { x: 7., y: 8. },
                        Point { x: 9., y: 10. },
                    ),
                    Seg::Close,
                ],
                fill: None,
                stroke: None,
            },
            Item::Text {
                x: 5.,
                y: 6.,
                text: "label".into(),
                font: Font {
                    size: 12.,
                    weight: Weight::Semibold,
                    mono: true,
                    italic: true,
                },
                role: Role::Text,
                anchor: Anchor::Middle,
            },
        ],
    };
    let out = svg(&scene);
    for expected in [
        "viewBox=\"0 0 100 50\"",
        "rx=\"3\"",
        "fill-opacity=\"0.5\"",
        "stroke-dasharray=\"3 4\"",
        "d=\"M1,2 L3,4 C5,6 7,8 9,10 Z \" fill=\"none\"",
        "text-anchor=\"middle\"",
        "font-family=\"IBM Plex Mono\"",
        "font-style=\"italic\"",
        "font-weight=\"600\"",
    ] {
        assert!(out.contains(expected), "missing {expected} in {out}");
    }
}

#[test]
fn converts_every_example() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/examples");
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "mmd") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let scene = ev_mermaid::render(&source, &FixedWidth(0.56))
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        let out = svg(&scene);
        assert!(out.starts_with("<svg "));
        assert!(out.ends_with("</svg>"));
        assert!(!out.contains("NaN"), "{}", path.display());
    }
}

#[test]
fn escaped_tags_survive_edge_labels() {
    for edge in ["A -->|\"&lt;b&gt;\"| B", "A -- \"&lt;b&gt;\" --> B"] {
        let source = format!("flowchart LR\n{edge}\nN[\"&lt;b&gt;\"]");
        let out = svg(&ev_mermaid::render(&source, &FixedWidth(0.56)).unwrap());
        assert_eq!(out.matches("&lt;b&gt;").count(), 2, "{edge}: {out}");
    }
}
