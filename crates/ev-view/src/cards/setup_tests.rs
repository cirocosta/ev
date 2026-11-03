use super::*;

#[test]
fn setup_steps_only_confirm_recorded_success() {
    let mut setup = ev_protocol::Setup {
        start: chrono::Utc::now().fixed_offset(),
        end: None,
        repository: "repo".into(),
        base_ref: "main".into(),
        path: "/work".into(),
        branch: "ev/task/s".into(),
        commit: "abc".into(),
        skills: Vec::new(),
        instructions: String::new(),
        instruction_sources: Vec::new(),
        failed: false,
        error: None,
    };
    assert_eq!(setup_status(&setup), "pending");
    let pending = setup_steps(&setup);
    assert!(pending[0].starts_with("Selected base commit"));
    assert!(!pending[0].contains("repo"));
    assert!(!pending[1].contains("/work"));
    assert!(pending[1].starts_with("Pending"));
    assert!(pending[2].starts_with("Pending"));
    setup.end = Some(setup.start);
    assert_eq!(setup_status(&setup), "ready");
    assert!(setup_steps(&setup)[1].starts_with("Created independent workspace volume"));
    assert!(setup_steps(&setup)[2].starts_with("Loaded instructions and skills"));
    setup.failed = true;
    assert_eq!(setup_status(&setup), "failed");
    assert!(setup_steps(&setup)[1].starts_with("Not completed"));
    assert!(setup_steps(&setup)[2].starts_with("Not completed"));
}
