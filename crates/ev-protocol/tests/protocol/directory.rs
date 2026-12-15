use ev_protocol::{DirectoryListing, DirectoryStatus};

/// Listings keep their wire shape: fields at their defaults stay off it.
#[test]
fn directory_listings_and_status_match_wire_shape() {
    for json in [
        r#"{"path":"src","entries":[{"name":"script.rs","directory":false,"git_status":"M"}],"truncated":false}"#,
        r#"{"path":"src","entries":[{"name":"nested","directory":true},{"name":"a.rs","directory":false}],"truncated":true}"#,
        r#"{"path":"src","entries":[{"name":"a.rs","directory":false}],"truncated":false,"git_deferred":true}"#,
    ] {
        let listing: DirectoryListing = serde_json::from_str(json).unwrap();
        assert_eq!(
            serde_json::to_value(&listing).unwrap(),
            serde_json::from_str::<serde_json::Value>(json).unwrap()
        );
    }
    let status: DirectoryStatus =
        serde_json::from_str(r#"{"path":"src","entries":{"a.rs":"M"}}"#).unwrap();
    assert_eq!(status.entries["a.rs"], "M");
}
