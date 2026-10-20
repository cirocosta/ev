use super::*;

#[test]
fn closed_svg_fences_are_case_insensitive_and_keep_source() {
    for fence in ["```svg", "```SVG", "~~~sVg", "```svg title"] {
        let close = if fence.starts_with('~') { "~~~" } else { "```" };
        let blocks = parse(&format!(
            "{fence}\n<svg>\n  <text>hello</text>\n</svg>\n{close}\n"
        ));
        assert!(matches!(&blocks[..], [Block::Svg { source, .. }]
            if source.as_ref() == "<svg>\n  <text>hello</text>\n</svg>"));
    }
    assert!(matches!(
        &parse("```svg+xml\n<svg/>\n```")[..],
        [Block::Code { .. }]
    ));
}

#[test]
fn nested_svg_fences_use_the_same_closure_rules() {
    let blocks = parse("> ```svg\n> <svg/>\n> ```\n\n- image:\n\n  ```svg\n  <svg/>\n  ```\n");
    assert!(matches!(&blocks[0], Block::Quote(inner)
        if matches!(&inner[..], [Block::Svg { source, .. }] if source.as_ref() == "<svg/>")));
    assert!(matches!(&blocks[1], Block::List { items, .. }
        if matches!(items[0].last(), Some(Block::Svg { source, .. }) if source.as_ref() == "<svg/>")));
    for source in [
        "```svg\n<svg/>",
        "````svg\n<svg/>\n```",
        "~~~svg\n<svg/>\n```",
    ] {
        assert!(
            matches!(&parse(source)[..], [Block::Code { .. }]),
            "{source}"
        );
    }
}

#[test]
fn every_utf8_streaming_prefix_stays_code_until_closure() {
    let doc = "Here:\n\n```SvG\n<svg><text>caf\u{e9} \u{65e5}</text></svg>\n```\n\nDone.\n";
    let close = doc.find("```\n\nDone").unwrap() + 3;
    let mut growing = Growing::default();
    for end in (0..=doc.len()).filter(|&end| doc.is_char_boundary(end)) {
        let prefix = &doc[..end];
        growing.update(prefix);
        let [kept, tail] = growing.parts();
        let streamed: Vec<_> = kept.iter().chain(tail).cloned().collect();
        assert_eq!(streamed, parse(prefix), "prefix {end}");
        assert_eq!(
            streamed.iter().any(|b| matches!(b, Block::Svg { .. })),
            end >= close,
            "prefix {end}"
        );
        if end >= doc.find("<svg>").unwrap() && end < close {
            assert!(
                streamed.iter().any(|b| matches!(b, Block::Code { .. })),
                "prefix {end}"
            );
        }
    }
}

#[test]
fn source_panel_does_not_construct_visual_or_start_jobs() {
    let diagrams = Diagrams::new(Rc::new(HashSet::from([17])), None);
    let _panel = visual_panel("<svg/>", 17, "svg", "svg-switch", &diagrams, || {
        panic!("source-only panel must not construct the SVG visual")
    });
}

#[test]
fn malformed_svg_is_not_validated_by_markdown() {
    // parsing is independent of the UI and does not invoke the visual worker.
    let blocks = std::thread::spawn(|| {
        parse("```svg\nnot XML <svg broken\n```")
            .into_iter()
            .map(|block| {
                let Block::Svg { source, hash } = block else {
                    panic!("closed SVG fence")
                };
                (source, hash)
            })
            .collect::<Vec<_>>()
    })
    .join()
    .unwrap();
    assert_eq!(blocks[0].0.as_ref(), "not XML <svg broken");
}

#[test]
fn svg_hash_is_stable_namespaced_and_clones_share_source() {
    let blocks = parse("```svg\n<svg/>\n```\n\n```SVG\n<svg/>\n```\n");
    let Block::Svg { source, hash } = &blocks[0] else {
        panic!("SVG")
    };
    let Block::Svg { hash: second, .. } = &blocks[1] else {
        panic!("SVG")
    };
    assert_eq!(hash, second);
    let mut hasher = std::hash::DefaultHasher::new();
    ("svg", source.as_ref()).hash(&mut hasher);
    assert_eq!(*hash, hasher.finish());
    assert_ne!(*hash, diagram::hash(source));
    let Block::Svg { source: cloned, .. } = blocks[0].clone() else {
        panic!("SVG")
    };
    assert!(Arc::ptr_eq(source, &cloned));
    assert!(
        diagram_hashes(&blocks).is_empty(),
        "SVG does not join Mermaid scaling"
    );
}
