use ev_protocol::{DirectoryListing, DirectoryStatus, FileEntry};

#[test]
fn directory_listing_preserves_git_decorations() {
    let json = r#"{"path":"src","entries":[{"name":"script.rs","directory":false,"git_status":"M"}],"truncated":false}"#;
    let listing: DirectoryListing = serde_json::from_str(json).unwrap();
    assert_eq!(
        serde_json::to_value(&listing).unwrap(),
        serde_json::from_str::<serde_json::Value>(json).unwrap()
    );
}

#[test]
fn directory_listing_matches_wire_shape() {
    let json = r#"{"path":"src","entries":[{"name":"nested","directory":true},{"name":"a.rs","directory":false}],"truncated":true}"#;
    let listing: DirectoryListing = serde_json::from_str(json).unwrap();
    assert_eq!(listing.path, "src");
    assert_eq!(
        listing.entries[0],
        FileEntry {
            name: "nested".into(),
            directory: true,
            git_status: String::new(),
        }
    );
    assert!(listing.truncated);
    assert_eq!(
        serde_json::to_value(&listing).unwrap(),
        serde_json::from_str::<serde_json::Value>(json).unwrap()
    );
}

#[test]
fn deferred_listings_and_status_match_wire_shape() {
    let json = r#"{"path":"src","entries":[{"name":"a.rs","directory":false}],"truncated":false,"git_deferred":true}"#;
    let listing: DirectoryListing = serde_json::from_str(json).unwrap();
    assert!(listing.git_deferred);
    assert_eq!(
        serde_json::to_value(&listing).unwrap(),
        serde_json::from_str::<serde_json::Value>(json).unwrap()
    );
    let status: DirectoryStatus =
        serde_json::from_str(r#"{"path":"src","entries":{"a.rs":"M"}}"#).unwrap();
    assert_eq!(status.entries["a.rs"], "M");
}
