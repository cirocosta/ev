use ev_protocol::session_labels::{Label, SetLabels, canonicalize};
use serde_json::json;

#[test]
fn pairs_use_exact_keys_and_values_and_split_only_at_the_first_equals() {
    for pair in [
        "project=ev".to_owned(),
        "9.Team-Test_/ref=check #12 = ready".to_owned(),
        format!("{}={}", "x".repeat(128), "é".repeat(128)),
    ] {
        let label = Label::parse(&pair).unwrap();
        assert_eq!(label.to_string(), pair);
        assert_eq!(
            serde_json::to_value(&label).unwrap(),
            json!({"key":label.key, "value":label.value})
        );
    }
    assert_ne!(
        Label::parse("k=é").unwrap(),
        Label::parse("k=e\u{301}").unwrap()
    );
    for pair in [
        "project",
        "=",
        "=ev",
        "a=",
        "a= x",
        "b=x ",
        "k=\u{a0}x",
        "a=x,y",
        "a=x\ry",
        "a=x\u{7f}y",
        "k=x\u{85}y",
        "_a=x",
        "/a=x",
        ".a=x",
        "-a=x",
        "é=x",
        "aé=x",
        "a b=x",
        "a:b=x",
    ] {
        assert!(Label::parse(pair).is_err(), "{pair:?}");
    }
    assert!(Label::parse(&format!("{}=x", "a".repeat(129))).is_err());
    assert!(Label::parse(&format!("key={}z", "é".repeat(128))).is_err());
}

#[test]
fn canonical_labels_are_sorted_and_have_at_most_32_distinct_keys() {
    let mut labels = ["z=1", "a=1", "A=1"].map(|pair| Label::parse(pair).unwrap());
    canonicalize(&mut labels).unwrap();
    assert_eq!(
        labels.each_ref().map(|label| label.key.as_str()),
        ["A", "a", "z"]
    );
    labels[2] = Label::parse("A=2").unwrap();
    assert!(canonicalize(&mut labels).is_err());
    let mut many = (0..32)
        .map(|i| Label::parse(&format!("key{i}=x")).unwrap())
        .collect::<Vec<_>>();
    canonicalize(&mut many).unwrap();
    many.push(Label::parse("extra=x").unwrap());
    assert!(canonicalize(&mut many).is_err());
    many.clear();
    canonicalize(&mut many).unwrap();
}

#[test]
fn malformed_retired_labels_still_report_journal_damage() {
    let first = json!({"id":"a".repeat(32), "name":"One"});
    let last = json!({"id":"b".repeat(32), "name":"Two"});
    for labels in [
        json!([first, first]),
        json!([last, first]),
        json!([{"id":"a".repeat(32),"name":" "}]),
        json!([{"id":"a".repeat(32),"name":"one\nline"}]),
        json!([{"id":"a".repeat(32),"name":"x".repeat(257)}]),
    ] {
        let edit = json!({"request_id":"a".repeat(32), "expected_incarnation":"b".repeat(32),
                          "expected_revision":0, "labels":labels});
        assert!(serde_json::from_value::<ev_protocol::RecordedLabelEdit>(edit).is_err());
        assert!(serde_json::from_value::<ev_protocol::Session>(json!({"labels":labels})).is_err());
    }
}

#[test]
fn label_requests_require_pairs_and_refuse_extra_fields() {
    for label in [
        json!({"id":"a".repeat(32), "name":"Inbox"}),
        json!({"key":"project", "value":"ev", "id":"a".repeat(32)}),
        json!({"key":"project"}),
    ] {
        let edit = json!({"request_id":"a".repeat(32), "expected_incarnation":"b".repeat(32),
                          "expected_revision":0, "labels":[label]});
        assert!(serde_json::from_value::<SetLabels>(edit).is_err());
    }
}
