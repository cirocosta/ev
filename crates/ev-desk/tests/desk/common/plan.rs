//! What the Plan tests share: the journals of a session in Plan mode, and
//! waiting on a node of the frame that is on screen.

use std::time::{Duration, Instant};

use super::{Bus, Rig};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// A finished conversation.
pub fn calm() -> String {
    std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl"))
        .expect("fixture")
        .trim_end()
        .to_owned()
}

/// Plan mode turned on, with the model's turn that presented version
/// `version` of the draft (none: Plan mode only).
pub fn planning(version: Option<&str>) -> String {
    let mut lines = vec![
        r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"planning","planning":{"enabled":true}}"#
            .to_owned(),
    ];
    if let Some(version) = version {
        lines.extend(presented("p1", 19, version));
    }
    format!("{}\n{}", calm(), lines.join("\n"))
}

/// The events of a turn on input `input` that presents `version`,
/// numbered from `seq`.
pub fn presented(input: &str, seq: u32, version: &str) -> Vec<String> {
    let at = |n: u32| format!("2026-10-18T10:07:{:02}Z", n % 60);
    vec![
        format!(
            r#"{{"seq":{},"time":"{}","type":"input","input":{{"id":"{input}","text":"plan it","mode":"queue"}}}}"#,
            seq,
            at(seq)
        ),
        format!(
            r#"{{"seq":{},"time":"{}","type":"turn.start","turn_start":{{"id":"t-{input}"}}}}"#,
            seq + 1,
            at(seq + 1)
        ),
        format!(
            r#"{{"seq":{},"time":"{}","type":"message","message":{{"role":"user","text":"plan it","input":"{input}"}}}}"#,
            seq + 2,
            at(seq + 2)
        ),
        format!(
            r#"{{"seq":{},"time":"{}","type":"message","message":{{"role":"assistant","tool_calls":[{{"id":"pp-{input}","name":"present_plan","arguments":{{}}}}]}}}}"#,
            seq + 3,
            at(seq + 3)
        ),
        format!(
            r#"{{"seq":{},"time":"{}","type":"message","message":{{"role":"tool","tool_call_id":"pp-{input}","facts":{{"proposal":{{"version":"{version}"}}}}}}}}"#,
            seq + 4,
            at(seq + 4)
        ),
        format!(
            r#"{{"seq":{},"time":"{}","type":"turn.end","turn_end":{{"id":"t-{input}","status":"done"}}}}"#,
            seq + 5,
            at(seq + 5)
        ),
    ]
}

impl Rig {
    /// Pumps until `done` holds of the frame on screen. The same wait as
    /// `settle`, for what only the rig can see (a node's label).
    pub fn settle_frame(&mut self, what: &str, mut done: impl FnMut(&Rig) -> bool) {
        let started = Instant::now();
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "never settled: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until a node labelled `label` is on screen.
    pub fn until_shown(&mut self, label: &str) {
        self.settle_frame(&format!("{label:?} shown"), |rig| {
            rig.rect_of(label).is_some()
        });
    }

    /// Waits until no node labelled `label` is on screen.
    pub fn until_gone(&mut self, label: &str) {
        self.settle_frame(&format!("{label:?} gone"), |rig| {
            rig.rect_of(label).is_none()
        });
    }

    /// Answers the first read of the draft with `text` at `version` and
    /// waits for the line to show it as ready.
    pub fn plan_is_ready(&mut self, bus: &Bus, text: &str, version: &str) {
        self.settle("the draft was asked for", |_| !bus.file_calls().is_empty());
        bus.answer_read(0, Ok((text, version)));
        self.until_shown("Implement until verified");
    }
}
