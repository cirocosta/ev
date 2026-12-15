use ev_protocol::{Event, Streamed};

fn frame(json: &str) -> Event {
    serde_json::from_str(json).expect("decode frame")
}

#[test]
fn streamed_text_follows_frames_until_the_message() {
    let mut s = Streamed::default();
    let live = frame(
        r#"{"time":"2026-10-18T10:00:00Z","type":"live","live":{"status":{"activity":"responding"},"text":"Hello wo"}}"#,
    );
    assert!(s.apply(&live));
    // the live text was ahead of this frame.
    let overlap = frame(
        r#"{"time":"2026-10-18T10:00:00Z","type":"text","text":{"turn":"t","offset":6,"delta":"world"}}"#,
    );
    assert!(s.apply(&overlap));
    assert_eq!(s.text, "Hello world");
    // a frame without fields, as from a server that sends less, decodes.
    let empty = frame(r#"{"time":"2026-10-18T10:00:00Z","type":"text","text":{}}"#);
    assert!(!s.apply(&empty));
    let gap = frame(
        r#"{"time":"2026-10-18T10:00:00Z","type":"text","text":{"turn":"t","offset":40,"delta":"x"}}"#,
    );
    assert!(!s.apply(&gap));
    assert!(s.gap);
    let message = frame(
        r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"message","message":{"role":"assistant","text":"Hello world!"}}"#,
    );
    assert!(s.apply(&message));
    assert_eq!(s, Streamed::default());
}

#[test]
fn offsets_past_usize_mark_a_gap() {
    let mut s = Streamed::default();
    let far = frame(
        r#"{"time":"2026-10-18T10:00:00Z","type":"text","text":{"turn":"t","offset":18446744073709551615,"delta":"x"}}"#,
    );
    assert!(!s.apply(&far));
    assert!(s.gap);
}
