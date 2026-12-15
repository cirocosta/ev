use ev_protocol::QueryOption;

#[test]
fn recommendations_are_explicit_and_backward_compatible() {
    let old: QueryOption = serde_json::from_str(r#"{"title":"First"}"#).unwrap();
    let explicit: QueryOption =
        serde_json::from_str(r#"{"title":"Second","recommended":true}"#).unwrap();
    assert!(!old.recommended);
    assert!(explicit.recommended);
    // decoding must not silently discard a model's explicit suggestion.
    assert_ne!(
        old,
        QueryOption {
            title: "First".into(),
            ..explicit
        }
    );
}
