//! Bounded readable provider evidence, separate from model conversation.
use crate::{Event, State};
use serde::{Deserialize, Serialize};

pub const TYPE_THINKING: &str = "thinking";
pub const THINKING_BYTES: usize = 1 << 20;
pub const THINKING_EVENTS: usize = 4096;
pub const THINKING_DELTA_BYTES: usize = 4096;
pub const THINKING_TURN_BYTES: usize = 4 << 20;
pub const THINKING_TURN_EVENTS: usize = 16384;
pub const THINKING_TURN_SEGMENTS: usize = 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkingBudget {
    pub bytes: usize,
    pub events: usize,
    pub segments: usize,
}
impl ThinkingBudget {
    pub fn exhausted(&self) -> bool {
        // leave no tail that can strand the next UTF-8 scalar between segments.
        self.bytes > THINKING_TURN_BYTES - 4
            || self.events >= THINKING_TURN_EVENTS
            || self.segments >= THINKING_TURN_SEGMENTS
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Thinking {
    Delta {
        turn: String,
        segment: String,
        delta: String,
    },
    End {
        turn: String,
        segment: String,
        duration_ms: Option<u64>,
        truncated: bool,
        interrupted: bool,
    },
}
impl Thinking {
    pub fn identity(&self) -> (&str, &str) {
        match self {
            Self::Delta { turn, segment, .. } | Self::End { turn, segment, .. } => (turn, segment),
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkingState {
    pub segment: String,
    pub bytes: usize,
    pub events: usize,
}
impl State {
    pub(crate) fn check_thinking(&self, e: &Event) -> Result<(), String> {
        let thinking = e.thinking.as_deref().ok_or("missing thinking")?;
        let (turn, segment) = thinking.identity();
        if self.closed || turn.is_empty() || self.turn.as_deref() != Some(turn) {
            return Err("thinking outside its active turn".into());
        }
        if segment.is_empty() || segment.len() > 64 {
            return Err("invalid thinking segment identity".into());
        }
        let refused = match &self.thinking {
            Some(open) => open.segment != segment,
            // an open segment passed this when it opened and leaves only by closing.
            None => self.thinking_closed.iter().any(|id| id == segment),
        };
        if refused {
            return Err("thinking segment transition does not match open segment".into());
        }
        match thinking {
            Thinking::Delta { delta, .. } => {
                let bytes = self.thinking.as_ref().map_or(0, |s| s.bytes);
                let events = self.thinking.as_ref().map_or(0, |s| s.events);
                if delta.is_empty()
                    || delta.len() > THINKING_DELTA_BYTES
                    || bytes + delta.len() > THINKING_BYTES
                    || events >= THINKING_EVENTS
                    || self.thinking_budget.bytes + delta.len() > THINKING_TURN_BYTES
                    || self.thinking_budget.events >= THINKING_TURN_EVENTS
                    || (self.thinking.is_none()
                        && self.thinking_budget.segments >= THINKING_TURN_SEGMENTS)
                {
                    return Err("thinking capture exceeds limit".into());
                }
            }
            Thinking::End {
                duration_ms,
                interrupted,
                ..
            } => {
                if self.thinking.is_none() || (*interrupted && duration_ms.is_some()) {
                    return Err(
                        "thinking end requires an open segment and conservative timing".into(),
                    );
                }
            }
        }
        Ok(())
    }
    pub(crate) fn apply_thinking(&mut self, e: &Event) -> Result<(), String> {
        self.check_thinking(e)?;
        match e.thinking.as_deref().unwrap() {
            Thinking::Delta { segment, delta, .. } => {
                self.thinking_budget.bytes += delta.len();
                self.thinking_budget.events += 1;
                if self.thinking.is_none() {
                    self.thinking_budget.segments += 1;
                }
                let open = self.thinking.get_or_insert_with(|| ThinkingState {
                    segment: segment.clone(),
                    ..Default::default()
                });
                open.bytes += delta.len();
                open.events += 1;
            }
            Thinking::End { segment, .. } => {
                self.thinking = None;
                self.thinking_closed.push(segment.clone());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn event(seq: u64, kind: &str, payload: serde_json::Value) -> Event {
        let mut value = json!({"seq":seq,"time":"2026-06-01T12:00:00Z","type":kind});
        value[kind.replace('.', "_")] = payload;
        serde_json::from_value(value).unwrap()
    }
    fn initial() -> crate::Transcript {
        crate::Transcript::from_events(&[
            event(1, "session", json!({"id":"s"})),
            event(2, "turn.start", json!({"id":"t"})),
        ])
    }
    fn delta(seq: u64, segment: &str, text: &str) -> Event {
        event(
            seq,
            "thinking",
            json!({"op":"delta","turn":"t","segment":segment,"delta":text}),
        )
    }
    #[test]
    fn turn_byte_and_event_budgets_survive_segment_boundaries() {
        for (chunk, per_segment, total) in [
            (
                "x".repeat(THINKING_DELTA_BYTES),
                THINKING_BYTES / THINKING_DELTA_BYTES,
                THINKING_TURN_BYTES / THINKING_DELTA_BYTES,
            ),
            ("x".into(), THINKING_EVENTS, THINKING_TURN_EVENTS),
        ] {
            let mut t = initial();
            for n in 0..total {
                let segment = format!("s{}", n / per_segment);
                t.push(&delta(t.state.last_seq + 1, &segment, &chunk));
                if (n + 1) % per_segment == 0 {
                    t.push(&event(t.state.last_seq + 1, "thinking", json!({"op":"end","turn":"t","segment":segment,"duration_ms":null,"truncated":n + 1 == total,"interrupted":false})));
                }
            }
            assert!(
                t.state
                    .validate_event(&delta(t.state.last_seq + 1, "overflow", "x"))
                    .is_err()
            );
            assert!(t.state.thinking_budget.exhausted());
            t.push(&event(
                t.state.last_seq + 1,
                "turn.end",
                json!({"id":"t","status":"done"}),
            ));
            t.push(&event(
                t.state.last_seq + 1,
                "turn.start",
                json!({"id":"t"}),
            ));
            assert!(
                t.state
                    .validate_event(&delta(t.state.last_seq + 1, "fresh", "x"))
                    .is_ok()
            );
        }
    }
    #[test]
    fn turn_segment_budget_is_authoritative() {
        let mut t = initial();
        for n in 0..THINKING_TURN_SEGMENTS {
            let segment = format!("s{n}");
            t.push(&delta(t.state.last_seq + 1, &segment, "x"));
            t.push(&event(t.state.last_seq + 1, "thinking", json!({"op":"end","turn":"t","segment":segment,"duration_ms":null,"truncated":n + 1 == THINKING_TURN_SEGMENTS,"interrupted":false})));
        }
        assert!(
            t.state
                .validate_event(&delta(t.state.last_seq + 1, "overflow", "x"))
                .is_err()
        );
    }
    #[test]
    fn thinking_requires_active_turn_and_valid_payload() {
        let mut t = initial();
        assert!(
            t.state
                .validate_event(&event(
                    3,
                    "thinking",
                    json!({"op":"delta","turn":"other","segment":"a","delta":"x"})
                ))
                .is_err()
        );
        assert!(t.state.validate_event(&delta(3, "a", "")).is_err());
        assert!(
            t.state
                .validate_event(&delta(3, "a", &"x".repeat(THINKING_DELTA_BYTES + 1)))
                .is_err()
        );
        t.push(&delta(3, "a", " \n"));
        assert!(
            t.state
                .validate_event(&delta(4, "b", "different segment"))
                .is_err()
        );
        t.push(&event(4,"thinking",json!({"op":"end","turn":"t","segment":"a","duration_ms":123,"truncated":false,"interrupted":false})));
        assert!(t.state.validate_event(&delta(5, "a", "reused")).is_err());
        assert!(t.state.validate_event(&delta(5, "b", "new")).is_ok());
    }
    #[test]
    fn an_end_with_a_newer_field_closes_the_segment() {
        let mut t = initial();
        t.push(&delta(3, "a", "x"));
        t.push(&event(4,"thinking",json!({"op":"end","turn":"t","segment":"a","duration_ms":5,"truncated":false,"interrupted":false,"deferred_ms":3})));
        assert!(t.state.thinking.is_none());
    }
    #[test]
    fn thinking_coalesces_without_response_or_model_messages() {
        let mut t = initial();
        t.push(&delta(3, "a", " \n"));
        t.push(&delta(4, "a", "readable "));
        t.push(&event(5,"thinking",json!({"op":"end","turn":"t","segment":"a","duration_ms":123,"truncated":false,"interrupted":false})));
        let turn = t.turns().next().unwrap();
        assert_eq!(turn.items.len(), 1);
        assert_eq!(turn.calls, [] as [crate::Response; 0]);
        assert_eq!(t.state.messages, 0);
        assert!(
            matches!(&turn.items[0],crate::Item::Thinking { text, duration_ms: Some(123), ended: true, .. } if text == " \nreadable ")
        );
    }
    #[test]
    fn unfinished_segment_is_interrupted_without_duration() {
        let mut t = initial();
        t.push(&delta(3, "a", "readable"));
        assert!(t.state.validate_event(&event(4,"thinking",json!({"op":"end","turn":"t","segment":"a","duration_ms":123,"truncated":false,"interrupted":true}))).is_err());
        t.push(&event(
            4,
            "turn.end",
            json!({"id":"t","status":"interrupted"}),
        ));
        assert!(matches!(
            &t.turns().next().unwrap().items[0],
            crate::Item::Thinking {
                duration_ms: None,
                interrupted: true,
                ..
            }
        ));
    }
    #[test]
    fn capture_bounds_are_authoritative() {
        let mut t = initial();
        let text = "x".repeat(THINKING_DELTA_BYTES);
        for n in 0..THINKING_BYTES / THINKING_DELTA_BYTES {
            t.push(&delta(3 + n as u64, "a", &text));
        }
        assert!(
            t.state
                .validate_event(&delta(t.state.last_seq + 1, "a", "x"))
                .is_err()
        );
        let mut t = initial();
        for n in 0..THINKING_EVENTS {
            t.push(&delta(3 + n as u64, "a", "x"));
        }
        assert!(
            t.state
                .validate_event(&delta(t.state.last_seq + 1, "a", "x"))
                .is_err()
        );
    }
}
