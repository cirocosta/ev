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
    Some(format((end - start).num_milliseconds()))
}

pub(crate) fn group(calls: &[&ToolCallItem]) -> Option<String> {
    let mut start = None;
    let mut end = None;
    for call in calls {
        let (a, b) = span(call.result.as_ref()?)?;
        start = Some(start.map_or(a, |s: Time| s.min(a)));
        end = Some(end.map_or(b, |e: Time| e.max(b)));
    }
    Some(format((end? - start?).num_milliseconds()))
}

fn format(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        let tenths = (ms + 50) / 100;
        if tenths % 10 == 0 {
            format!("{}s", tenths / 10)
        } else {
            format!("{}.{:01}s", tenths / 10, tenths % 10)
        }
    } else {
        format!("{}m", ms / 60_000)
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
