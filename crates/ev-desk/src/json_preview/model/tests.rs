use super::*;

fn lines(model: &Model) -> Vec<String> {
    model
        .rows
        .iter()
        .map(|row| {
            let mut text = "  ".repeat(row.depth.into());
            if let Some(key) = &row.key {
                text.push_str(&model.source[key.clone()]);
                text.push_str(": ");
            }
            text.push_str(row.text(&model.source));
            if row.comma {
                text.push(',');
            }
            text
        })
        .collect()
}

#[test]
fn preserves_order_duplicate_keys_number_spelling_and_escapes() {
    let model = prepare(
        r#"{ "z" : -0.01E+003, "a\u0061": "\u0041\/\n\\\"", "z": 1e999999 }"#.to_owned(),
        Format::Document,
        false,
    );
    assert_eq!(
        lines(&model),
        [
            "{",
            r#"  "z": -0.01E+003,"#,
            r#"  "a\u0061": "\u0041\/\n\\\"","#,
            r#"  "z": 1e999999"#,
            "}"
        ]
    );
}

#[test]
fn formats_empty_containers_and_scalars() {
    let model = prepare(
        "[ { }, [ ], true, false, null, \"é\" ]".to_owned(),
        Format::Document,
        false,
    );
    assert_eq!(
        lines(&model),
        [
            "[", "  {},", "  [],", "  true,", "  false,", "  null,", "  \"é\"", "]"
        ]
    );
    assert_eq!(
        lines(&prepare("-0".to_owned(), Format::Document, false)),
        ["-0"]
    );
}

#[test]
fn a_byte_order_mark_is_not_part_of_the_json() {
    let shown = |text: &str, format| lines(&prepare(text.to_owned(), format, false));
    assert_eq!(
        shown("\u{feff}{\"é\": [1]}", Format::Document),
        ["{", "  \"é\": [", "    1", "  ]", "}"]
    );
    assert_eq!(
        shown("\u{feff}true\n\"é\"", Format::Lines),
        ["true", "\"é\""]
    );
    // the columns of an error do not count it
    assert_eq!(
        shown("\u{feff}[01]", Format::Document),
        shown("[01]", Format::Document)
    );
    // only the first one is a mark
    let twice = prepare("\u{feff}\u{feff}1".to_owned(), Format::Document, false);
    assert!(matches!(
        &twice.rows[..],
        [Row {
            body: Body::Error(_),
            ..
        }]
    ));
}

#[test]
fn invalid_document_has_one_diagnostic_and_no_partial_rows() {
    for source in [
        "[true,]",
        "[true",
        "true false",
        "[01]",
        "{\n\"x\":\"\\uD800\"}",
    ] {
        let model = prepare(source.to_owned(), Format::Document, false);
        assert!(
            matches!(&model.rows[..], [Row { body: Body::Error(message), .. }] if message.contains("column")),
            "{source}"
        );
    }
}

#[test]
fn jsonl_recovers_after_bad_physical_records() {
    let model = prepare(
        "true\r\n \t\r\n[1,]\r\n\u{a0}\nfalse".to_owned(),
        Format::Lines,
        false,
    );
    let rows = lines(&model);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0], "true");
    assert!(rows[1].starts_with("Line 3, column "));
    assert!(rows[2].starts_with("Line 4, column "));
    assert_eq!(rows[3], "false");
}

#[test]
fn enforces_depth_and_row_limits_without_exposing_partial_values() {
    let nest = |depth| format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
    assert_eq!(prepare(nest(64), Format::Document, false).rows.len(), 129);
    assert_eq!(
        lines(&prepare(nest(65), Format::Document, false)),
        ["JSON preview limit: 64 container levels."]
    );
    let wide = format!("[{}0]", "0,".repeat(MAX_ROWS));
    assert_eq!(prepare(wide.clone(), Format::Document, false).rows.len(), 1);
    let model = prepare(format!("true\n{wide}\nfalse\n"), Format::Lines, false);
    assert_eq!(lines(&model), ["true"]);
    assert!(model.notice.unwrap().contains("10,000-row"));
}

#[test]
fn oversized_document_is_refused_and_jsonl_keeps_only_complete_records() {
    let source = format!("true\n{}false\n", " ".repeat(MAX_BYTES));
    let document = prepare(source.clone(), Format::Document, false);
    assert!(document.rows.is_empty());
    assert!(document.notice.unwrap().contains("2.5 MiB"));
    let records = prepare(source, Format::Lines, false);
    assert_eq!(lines(&records), ["true"]);
    assert!(records.notice.unwrap().contains("2.5 MiB"));
}
