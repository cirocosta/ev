//! readiness must wait for the catalog publication the first frame consumes.

use crate::common::{credentials, rest::assert_rests};

#[test]
fn the_credentials_fixture_rejects_a_held_project_catalog() {
    let (mut rig, release, notifications) = credentials::held_catalog();
    assert!(
        !credentials::ready(rig.desk()),
        "the actual fixture readiness accepted an outstanding catalog publication"
    );
    credentials::publish_catalog(&mut rig, release);
    credentials::finish(&mut rig, &notifications);
    assert!(credentials::ready(rig.desk()));
    assert_eq!(rig.desk().hub().projects().generation(), 1);
    assert!(!rig.desk().hub().projects_asking());
    assert_rests(
        &mut rig,
        "the catalog refusal was consumed before measurement",
    );
}
