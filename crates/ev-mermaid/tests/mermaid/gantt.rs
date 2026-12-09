use ev_mermaid::{FixedWidth, Item, Role, gantt, source};
fn parse(s: &str) -> Result<gantt::Diagram, ev_mermaid::Error> {
    gantt::parse(&source::prepare(s)?)
}
#[test]
fn documentation_corpus() {
    let examples: Vec<String> =
        serde_json::from_str(include_str!("../pele/gantt-docs.json")).unwrap();
    for (i, example) in examples.iter().enumerate() {
        let d = parse(example).unwrap_or_else(|e| panic!("example {i}: {e}"));
        let scene = gantt::draw(&d, &FixedWidth(0.6));
        assert!(scene.width.is_finite() && scene.height.is_finite());
        assert!(scene.items.len() < 5000);
    }
}
#[test]
fn dependencies_calendar_and_inclusive_dates() {
    let d=parse("gantt\nexcludes weekends\nA : a, 2024-01-05, 2d\nB : b, after a, 1d\nC : c, 2024-01-01, until b").unwrap();
    assert_eq!(d.tasks[0].end - d.tasks[0].start, 4 * 86_400_000);
    assert_eq!(d.tasks[1].start, d.tasks[0].end);
    assert_eq!(d.tasks[2].end, d.tasks[1].start);
    let d = parse("gantt\ninclusiveEndDates\nA : 2024-02-28, 2024-02-29").unwrap();
    assert_eq!(d.tasks[0].end - d.tasks[0].start, 2 * 86_400_000);
}
#[test]
fn rejects_unresolvable_and_unbounded_schedules() {
    for body in [
        "A : a, after b, 1d\nB : b, after a, 1d",
        "A : after missing, 1d",
        "A : 2d",
        "A : 9999-12-31, 2d",
        "A : 2024-01-01, 99999999999999999999y",
        "excludes monday,tuesday,wednesday,thursday,friday,saturday,sunday\nA : 2024-01-01, 1d",
        "tickInterval 1millisecond\nA : 2024-01-01, 1d",
    ] {
        assert!(parse(&format!("gantt\n{body}")).is_err(), "{body}");
    }
}
#[test]
fn includes_override_weekends_and_months_clamp() {
    let d = parse(
        "gantt\nexcludes weekends\nincludes 2024-01-06\nA : 2024-01-05, 1d\nB : 2024-01-31, 1M",
    )
    .unwrap();
    assert_eq!(d.tasks[0].end - d.tasks[0].start, 86_400_000);
    let plain = parse("gantt\nA : 2024-01-31, 1M").unwrap();
    assert_eq!(plain.tasks[0].end - plain.tasks[0].start, 29 * 86_400_000);
}
#[test]
fn statuses_milestones_vertical_markers_and_axis_geometry() {
    let d=parse("gantt\ntopAxis\naxisFormat %H:%M\ndateFormat HH:mm\nA : active, a, 12:00, 1h\nDone : done, after a, 1h\nCritical : crit, after a, 1h\nRelease : milestone, after a, 0d\nMarker : vert, 12:30, 0d").unwrap();
    let scene = gantt::draw(&d, &FixedWidth(0.6));
    for role in [Role::TaskActive, Role::TaskDone, Role::Critical] {
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i,Item::Rect{fill:Some(p),..} if p.role==role))
        );
    }
    assert!(scene.texts().any(|s| s == "12:00"));
    assert!(
        scene
            .items
            .iter()
            .any(|i| matches!(i, Item::Path { fill: Some(_), .. }))
    );
    assert_eq!(gantt::draw(&d, &FixedWidth(0.6)), scene);
}

#[test]
fn explicit_markers_and_time_only_charts_are_deterministic() {
    let d = parse("gantt\ndateFormat HH:mm\ntodayMarker 12:30\nA : 12:00, 1h").unwrap();
    assert_eq!(d.tasks[0].start, 12 * 3_600_000);
    assert_eq!(d.marker, Some(12 * 3_600_000 + 30 * 60_000));
    let scene = gantt::draw(&d, &FixedWidth(0.6));
    assert!(
        scene
            .items
            .iter()
            .any(|i| matches!(i,Item::Path{stroke:Some(p),..} if p.role==Role::Critical))
    );
    assert_eq!(parse("gantt\nA : 2024-01-01, 1d").unwrap().marker, None);
}

#[test]
fn numeric_date_formats_and_duration_units() {
    for (format, start) in [
        ("YYYY/MM/DD HH:mm:ss.SSS", "2024/02/29 03:04:05.006"),
        ("DD.MM.YYYY", "29.02.2024"),
        ("YYYY", "2024"),
        ("x", "1709164800000"),
        ("X", "1709164800"),
    ] {
        let d = parse(&format!("gantt\ndateFormat {format}\nA : {start}, 1s")).unwrap();
        assert_eq!(d.tasks[0].end - d.tasks[0].start, 1000);
    }
    for (unit, amount) in [
        ("1ms", 1),
        ("1s", 1000),
        ("1m", 60_000),
        ("1h", 3_600_000),
        ("1d", 86_400_000),
        ("1w", 604_800_000),
        ("0.5h", 1_800_000),
        ("1y", 366 * 86_400_000),
    ] {
        let d = parse(&format!("gantt\nA : 2024-01-01, {unit}")).unwrap();
        assert_eq!(d.tasks[0].end - d.tasks[0].start, amount, "{unit}");
    }
}

#[test]
fn named_calendar_dates_and_weekly_axis_alignment() {
    let d = parse("gantt\ndateFormat DD.MM.YYYY\nexcludes 06.01.2024, sunday\ntickInterval 1week\nweekday monday\nA : 05.01.2024, 3d").unwrap();
    assert_eq!(d.tasks[0].end - d.tasks[0].start, 5 * 86_400_000);
    assert!(d.ticks.iter().all(|t| (t / 86_400_000 + 4) % 7 == 1));
    let d =
        parse("gantt\ntopAxis\naxisFormat %Y\ntickInterval 1month\nA : 2024-01-01, 90d").unwrap();
    assert_eq!(d.ticks.len(), 3);
    assert!(d.top_axis);
}

#[test]
fn boundary_dates_missing_ids_and_invalid_syntax_are_actionable() {
    for body in [
        "A : 2023-02-29, 1d",
        "A : 0000-01-01, 1d",
        "A : 2024-01-01, -1d",
        "A : a, 2024-01-01, until absent",
        "A : a, 2024-01-01, 1d\nB : a, 2024-01-02, 1d",
        "axisFormat %z\nA : 2024-01-01, 1d",
    ] {
        assert!(parse(&format!("gantt\n{body}")).is_err(), "{body}");
    }
    for start in ["0001-01-01", "9999-12-30"] {
        assert!(parse(&format!("gantt\nA : {start}, 1d")).is_ok());
    }
    let error = parse("gantt\nA : after missing, 1d").unwrap_err();
    assert!(error.to_string().contains("missing"));
}

#[test]
fn measured_labels_and_all_scene_geometry_are_contained() {
    use ev_mermaid::{Measure, Seg};
    let d = parse(&format!(
        "gantt\ntitle {}\nsection {}\nA : a, 2024-01-01, 1d\n{} : vert, 2024-01-02, 0d",
        "Title".repeat(200),
        "Section".repeat(100),
        "Marker".repeat(100)
    ))
    .unwrap();
    let measure = FixedWidth(0.6);
    let scene = gantt::draw(&d, &measure);
    let point = |x: f32, y: f32| {
        assert!(x.is_finite() && y.is_finite());
        assert!(
            x >= 0. && x <= scene.width && y >= 0. && y <= scene.height,
            "{x},{y} in {}x{}",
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
                x, y, text, font, ..
            } => {
                point(*x, y - font.line_height() / 2.);
                point(x + measure.width(text, *font), y + font.line_height() / 2.);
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
fn forward_multi_dependencies_and_generated_ids_preserve_schedule() {
    let d=parse("gantt\nC : c, after a b, 1d\nA : a, 2024-01-01, 1d\nB : b, 2024-01-02, 3d\nD : 2024-01-01, until a b\nE : after task1, 1d").unwrap();
    assert_eq!(d.tasks[0].start, d.tasks[2].end);
    assert_eq!(d.tasks[3].end, d.tasks[1].start);
    assert_eq!(d.tasks[3].id, "task1");
    assert_eq!(d.tasks[4].start, d.tasks[3].end);
}

#[test]
fn dependency_and_row_budgets_are_checked_before_layout() {
    let repeated = "a ".repeat(1001);
    let s = format!("gantt\nA : a, 2024-01-01, 1d\nB : after {repeated}, 1d");
    assert!(
        parse(&s)
            .unwrap_err()
            .to_string()
            .contains("1000 dependency")
    );
    let s = format!("gantt\nA : 2024-01-01, 1d\n{}", "A : 1d\n".repeat(500));
    assert!(parse(&s).unwrap_err().to_string().contains("500 tasks"));
    let d =
        parse("gantt\ntickInterval 9223372036854775807millisecond\nA : 2024-01-01, 1d").unwrap();
    assert_eq!(d.ticks, Vec::<i64>::new());
    assert!(parse("gantt\ntickInterval 1month\nA : 9999-12-01, 1d").is_ok());
    assert!(parse("gantt\ndateFormat MM-DD\nA : 01-01, 1d").is_err());
}

#[test]
fn vertical_markers_use_start_while_milestones_use_midpoint() {
    let d =
        parse("gantt\nA : 2024-01-01, 4d\nV : vert, 2024-01-02, 2d\nM : milestone, 2024-01-02, 2d")
            .unwrap();
    let scene = gantt::draw(&d, &FixedWidth(0.6));
    let marker = scene
        .items
        .iter()
        .find_map(|item| match item {
            Item::Path {
                segs,
                stroke: Some(p),
                ..
            } if p.role == Role::Task => Some(segs),
            _ => None,
        })
        .unwrap();
    assert!(matches!(marker[0], ev_mermaid::Seg::Move(p) if (p.x - 360.).abs() < 0.001));
    let milestone = scene
        .items
        .iter()
        .find_map(|item| match item {
            Item::Path {
                segs,
                fill: Some(p),
                ..
            } if p.role == Role::Task => Some(segs),
            _ => None,
        })
        .unwrap();
    assert!(matches!(milestone[0], ev_mermaid::Seg::Move(p) if (p.x - 560.).abs() < 0.001));
}

#[test]
fn bracket_literals_parse_and_format_calendar_exclusions() {
    for (format, start, excluded) in [
        ("YYYY-MM-DD[T]HH:mm", "2024-01-01T12:00", "2024-01-02T12:00"),
        (
            "YYYY-MM-DD[YYYY]HH:mm",
            "2024-01-01YYYY12:00",
            "2024-01-02YYYY12:00",
        ),
        (
            "YYYY-MM-DD[at]HH:mm",
            "2024-01-01at12:00",
            "2024-01-02at12:00",
        ),
    ] {
        let exclusion = format!("excludes {excluded}\n");
        let d = parse(&format!(
            "gantt\ndateFormat {format}\n{exclusion}A : {start}, 2d"
        ))
        .unwrap();
        assert_eq!(d.tasks[0].start, 1_704_110_400_000);
        assert_eq!(d.tasks[0].end - d.tasks[0].start, 3 * 86_400_000);
    }
}

#[test]
fn bracket_literals_do_not_supply_date_fields_or_accept_unclosed_brackets() {
    for format in ["[YYYY]", "[YYYY]MM-DD", "YYYY-MM-DD[T", "YYYY-MM-DD]"] {
        assert!(parse(&format!("gantt\ndateFormat {format}\nA : 2024-01-01, 1d")).is_err());
    }
    assert!(parse("gantt\ndateFormat YYYY-MM-DD[T]HH:mm\nA : 2024-01-01X12:00, 1h").is_err());
}

#[test]
fn formatted_includes_override_case_insensitive_exclusions() {
    for included in ["2024-01-06T12:00", "2024-01-06t12:00"] {
        let d = parse(&format!(
            "gantt\ndateFormat YYYY-MM-DD[T]HH:mm\nexcludes WEEKENDS\nincludes {included}\nA : 2024-01-05T12:00, 1d"
        ))
        .unwrap();
        assert_eq!(d.tasks[0].end - d.tasks[0].start, 86_400_000);
    }
}

#[test]
fn numeric_calendar_matching_and_named_rules_remain_supported() {
    for (format, start, excluded) in [
        ("x", "1704412800000", "1704499200000"),
        ("X", "1704412800", "1704499200"),
        ("YYYY-MM-DD", "2024-01-05", "SATURDAY"),
        ("YYYY-MM-DD", "2024-01-05", "WEEKENDS"),
    ] {
        let d = parse(&format!(
            "gantt\ndateFormat {format}\nexcludes {excluded}\nA : {start}, 1d"
        ))
        .unwrap();
        let expected_days = if excluded == "WEEKENDS" { 3 } else { 2 };
        assert_eq!(
            d.tasks[0].end - d.tasks[0].start,
            expected_days * 86_400_000
        );
    }
}
