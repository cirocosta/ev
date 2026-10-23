use ev_protocol::{Event, State};

#[test]
fn aside_close_is_durable_and_blocks_new_work() {
    let mut state = State::default();
    let header: Event = serde_json::from_str(
        r#"{"seq":1,"type":"session","time":"2026-10-19T09:00:00Z","session":{"id":"aside","cwd":"","fork":{"session":"source","seq":3},"aside":{"policy_version":1,"policy":"fixed","request_hash":"hash","display_cwd":"/removed"}}}"#,
    )
    .unwrap();
    state.apply(&header).unwrap();
    assert_eq!(
        state.session.aside.as_ref().unwrap().display_cwd,
        "/removed"
    );
    let close: Event =
        serde_json::from_str(r#"{"seq":2,"type":"aside.close","time":"2026-10-19T09:00:01Z"}"#)
            .unwrap();
    state.apply(&close).unwrap();
    assert!(state.aside_closing);
    let input: Event = serde_json::from_str(
        r#"{"seq":3,"type":"input","time":"2026-10-19T09:00:02Z","input":{"id":"late","mode":"queue","text":"late"}}"#,
    )
    .unwrap();
    assert!(state.apply(&input).is_err());
    assert_eq!(state.last_seq, 2);
}

#[test]
fn aside_cannot_advertise_an_executable_directory() {
    let header: Event = serde_json::from_str(
        r#"{"seq":1,"type":"session","time":"2026-10-19T09:00:00Z","session":{"id":"aside","cwd":"/tmp","fork":{"session":"source","seq":3},"aside":{"policy_version":1,"policy":"fixed","request_hash":"hash","display_cwd":"/removed"}}}"#,
    ).unwrap();
    let mut state = State::default();
    assert!(state.apply(&header).is_err());
    assert_eq!(state.last_seq, 0);
}

#[test]
fn recorded_aside_is_not_a_persistent_observer() {
    let header: Event = serde_json::from_str(
        r#"{"seq":1,"type":"session","time":"2026-10-19T09:00:00Z","session":{"id":"aside","cwd":"","companion":{"root":"source"},"fork":{"session":"source","seq":3},"aside":{"policy_version":1,"policy":"fixed","request_hash":"hash","display_cwd":"/removed"}}}"#,
    ).unwrap();
    let mut state = State::default();
    assert!(state.apply(&header).is_err());
    assert_eq!(state.last_seq, 0);
}
