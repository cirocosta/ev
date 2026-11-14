//! completed execution metadata, never approval or request latency.
use ev_protocol::{Time, ToolCallItem, ToolResult};

fn span(result: &ToolResult) -> Option<(Time, Time)> {
    if result.skipped {
        return None;
    }
    let run = result.run?;
    if run.duration_ms < 0 {
        return None;
    }
    let delta = chrono::Duration::try_milliseconds(run.duration_ms)?;
    Some((run.start, run.start.checked_add_signed(delta)?))
}

pub(crate) fn completed(result: Option<&ToolResult>) -> Option<String> {
    let (start, end) = span(result?)?;
    Some(Shown::of((end - start).num_milliseconds()).text())
}

pub(crate) fn group(calls: &[&ToolCallItem]) -> Option<String> {
    let mut group = Group::default();
    for call in calls {
        group.add(call);
    }
    Some(group.shown()?.text())
}

/// The wall-clock span of a group's calls, taken a call at a time.
#[derive(Clone, Copy, Default)]
pub(crate) struct Group {
    span: Option<(Time, Time)>,
    /// a call without a completed run leaves the whole group untimed.
    untimed: bool,
}

impl Group {
    pub(crate) fn add(&mut self, call: &ToolCallItem) {
        match call.result.as_ref().and_then(span) {
            Some((a, b)) => {
                self.span = Some(self.span.map_or((a, b), |(s, e)| (s.min(a), e.max(b))));
            }
            None => self.untimed = true,
        }
    }

    /// What the group's duration shows, once every call has run.
    pub(crate) fn shown(self) -> Option<Shown> {
        let (start, end) = self.span.filter(|_| !self.untimed)?;
        Some(Shown::of((end - start).num_milliseconds()))
    }
}

/// A duration at the precision its text has, so that a layout can tell
/// whether the text changed without building it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Shown {
    Millis(i64),
    /// tenths of a second, under a minute.
    Tenths(i64),
    Minutes(i64),
}

impl Shown {
    fn of(ms: i64) -> Self {
        if ms < 1000 {
            Self::Millis(ms)
        } else if ms < 60_000 {
            Self::Tenths((ms + 50) / 100)
        } else {
            Self::Minutes(ms / 60_000)
        }
    }

    fn text(self) -> String {
        match self {
            Self::Millis(ms) => format!("{ms}ms"),
            Self::Tenths(tenths) if tenths % 10 == 0 => format!("{}s", tenths / 10),
            Self::Tenths(tenths) => format!("{}.{:01}s", tenths / 10, tenths % 10),
            Self::Minutes(minutes) => format!("{minutes}m"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(ms: i64) -> ToolResult {
        ToolResult {
            seq: 0,
            attachments: None,
            time: "2026-10-20T12:00:00Z".parse().unwrap(),
            text: String::new(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: Some(ev_protocol::Run {
                start: "2026-10-20T12:00:00Z".parse().unwrap(),
                duration_ms: ms,
            }),
        }
    }

    #[test]
    fn precise_completed_durations_validate_metadata() {
        for (ms, expected) in [
            (0, "0ms"),
            (323, "323ms"),
            (232, "232ms"),
            (4300, "4.3s"),
            (720_000, "12m"),
            (1000, "1s"),
            (1234, "1.2s"),
            (128_000, "2m"),
        ] {
            assert_eq!(completed(Some(&result(ms))).as_deref(), Some(expected));
        }
        assert_eq!(completed(None), None);
        assert_eq!(completed(Some(&result(-1))), None);
        let mut r = result(3);
        r.run = None;
        assert_eq!(completed(Some(&r)), None);
        r = result(3);
        r.skipped = true;
        assert_eq!(completed(Some(&r)), None);
        r = result(i64::MAX);
        assert_eq!(completed(Some(&r)), None);
        r = result(1);
        r.run.as_mut().unwrap().start = chrono::DateTime::<chrono::Utc>::MAX_UTC.fixed_offset();
        assert_eq!(completed(Some(&r)), None);
    }

    /// a layout compares `Shown` where it used to hash the text: both
    /// tell the same durations apart.
    #[test]
    fn shown_durations_differ_exactly_when_their_texts_do() {
        let mut texts = std::collections::HashMap::new();
        for ms in 0..130_000 {
            let shown = Shown::of(ms);
            assert_eq!(*texts.entry(shown.text()).or_insert(shown), shown, "{ms}");
        }
    }

    #[test]
    fn groups_use_overlapping_wall_clock_span_and_require_every_call() {
        let make = |result| ToolCallItem {
            call: ev_protocol::ToolCall {
                id: "test".into(),
                name: "shell".into(),
                arguments: serde_json::json!({}),
            },
            result,
            child: None,
            time: "2026-10-20T12:00:00Z".parse().unwrap(),
        };
        let a = make(Some(result(2000)));
        let mut b = make(Some(result(2000)));
        b.result.as_mut().unwrap().run.as_mut().unwrap().start +=
            chrono::Duration::milliseconds(1000);
        assert_eq!(group(&[&a, &b]).as_deref(), Some("3s"));
        assert_eq!(group(&[&b, &a]).as_deref(), Some("3s"));
        assert_eq!(group(&[&a, &make(None)]), None);
        assert_eq!(group(&[]), None);
    }
}
