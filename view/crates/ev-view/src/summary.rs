//! Facts about a session that the inspector shows: where its time went,
//! which tools it used, which files it touched, and its linked sessions.

use ev_protocol::{Item, Time, Transcript};

/// A stretch of a turn spent waiting on the model or running tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Model,
    Tools,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    /// Consecutive stretches of all turns, in milliseconds; time between
    /// turns is left out.
    pub activity: Vec<(Activity, i64)>,
    /// Tool names with how often each ran, most used first.
    pub tools: Vec<(String, usize)>,
    /// Files in the order first touched, with what happened to them.
    pub files: Vec<(String, Touch)>,
    /// Subagent sessions: machine (empty for this one), id, status.
    pub children: Vec<(String, String, String)>,
}

/// The strongest thing a session did to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touch {
    Read,
    Edited,
    Written,
}

impl Touch {
    pub fn label(self) -> &'static str {
        match self {
            Touch::Read => "read",
            Touch::Edited => "edited",
            Touch::Written => "written",
        }
    }
}

#[cfg(test)]
pub fn summarize(t: &Transcript, now: Time) -> Summary {
    summarize_with(t, now, &mut Memo::default())
}

/// What `summarize_with` keeps of the leading finished turns, which never
/// change. Start a new memo when the transcript starts over.
#[derive(Debug, Default)]
pub struct Memo {
    turns: usize,
    /// Their summary, with tools in the order first used.
    summary: Summary,
}

/// Summarizes `t`, adding to `memo` the turns that finished since, so
/// that an event costs the turns that run, not the whole session.
pub fn summarize_with(t: &Transcript, now: Time, memo: &mut Memo) -> Summary {
    if t.turns().count() < memo.turns {
        *memo = Memo::default();
    }
    let mut turns = t.turns().skip(memo.turns).peekable();
    while let Some(turn) = turns.next_if(|turn| turn.end.is_some()) {
        add(&mut memo.summary, turn, now);
        memo.turns += 1;
    }
    let mut summary = memo.summary.clone();
    for turn in turns {
        add(&mut summary, turn, now);
    }
    summary
        .tools
        .sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    summary
}

fn add(summary: &mut Summary, turn: &ev_protocol::Turn, now: Time) {
    let end = turn.end.as_ref().map_or(now, |(time, _)| *time);
    let mut busy: Vec<(Time, Time)> = Vec::new();
    for item in &turn.items {
        let Item::Tool(tool) = item else { continue };
        let finished = tool.result.as_ref().map_or(end, |r| r.time);
        busy.push((tool.time, finished.min(end)));
        count(&mut summary.tools, &tool.call.name);
        touch(&mut summary.files, &tool.call);
        if let Some(child) = &tool.child {
            let status = crate::tools::status(&tool.call, tool.result.as_ref()).label();
            summary
                .children
                .push((child.machine.clone(), child.session.clone(), status));
        }
    }
    stretches(&mut summary.activity, turn.start, end, busy);
}

fn count(tools: &mut Vec<(String, usize)>, name: &str) {
    match tools.iter_mut().find(|(n, _)| n == name) {
        Some((_, n)) => *n += 1,
        None => tools.push((name.to_string(), 1)),
    }
}

fn touch(files: &mut Vec<(String, Touch)>, call: &ev_protocol::ToolCall) {
    let kind = match call.name.as_str() {
        "read_file" => Touch::Read,
        "edit_file" => Touch::Edited,
        "write_file" => Touch::Written,
        _ => return,
    };
    let Some(path) = call
        .arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    match files.iter_mut().find(|(p, _)| p == path) {
        Some((_, touch)) => *touch = (*touch).max(kind),
        None => files.push((path.to_string(), kind)),
    }
}

/// Splits a turn into model and tool stretches, merging tool calls that
/// overlap, such as parallel subagents.
pub fn stretches(
    out: &mut Vec<(Activity, i64)>,
    start: Time,
    end: Time,
    mut busy: Vec<(Time, Time)>,
) {
    busy.sort();
    let mut push = |activity: Activity, from: Time, to: Time| {
        let ms = (to - from).num_milliseconds();
        if ms <= 0 {
            return;
        }
        match out.last_mut() {
            Some((last, total)) if *last == activity => *total += ms,
            _ => out.push((activity, ms)),
        }
    };
    let mut cursor = start;
    for (from, to) in busy {
        if to <= cursor {
            continue;
        }
        let from = from.max(cursor);
        push(Activity::Model, cursor, from);
        push(Activity::Tools, from, to);
        cursor = to;
    }
    push(Activity::Model, cursor, end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Event;

    fn transcript(name: &str) -> Transcript {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let events: Vec<Event> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        Transcript::from_events(&events)
    }

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap()
    }

    #[test]
    fn splits_time_between_model_and_tools() {
        let s = summarize(&transcript("subagent"), now());
        let kinds: Vec<_> = s.activity.iter().map(|(a, _)| *a).collect();
        assert_eq!(
            kinds,
            [
                Activity::Model,
                Activity::Tools,
                Activity::Model,
                Activity::Tools,
                Activity::Model
            ]
        );
        let total: i64 = s.activity.iter().map(|(_, ms)| ms).sum();
        assert!((12_000..13_000).contains(&total), "total {total}");
        assert_eq!(
            s.tools,
            [("machines".to_string(), 1), ("subagent".to_string(), 1)]
        );
        assert_eq!(
            s.children,
            [(
                "xps".into(),
                "5d78c9487205e9d3a984ef650fa028ed".into(),
                "done".into()
            )]
        );
    }

    #[test]
    fn a_memo_summarizes_what_a_fresh_summary_does() {
        for name in ["multiturn", "subagent", "approval", "edge"] {
            let path = format!(
                "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
                env!("CARGO_MANIFEST_DIR")
            );
            let (mut t, mut memo) = (Transcript::default(), Memo::default());
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let e: Event = serde_json::from_str(line).unwrap();
                t.push(&e);
                assert_eq!(
                    summarize_with(&t, now(), &mut memo),
                    summarize(&t, now()),
                    "{name} after event {}",
                    e.seq
                );
            }
        }
    }

    #[test]
    fn overlapping_calls_count_once() {
        let mut out = Vec::new();
        let at = |s: i64| now() + chrono::Duration::seconds(s);
        stretches(
            &mut out,
            at(0),
            at(20),
            vec![(at(4), at(18)), (at(4), at(19))],
        );
        assert_eq!(
            out,
            [
                (Activity::Model, 4000),
                (Activity::Tools, 15000),
                (Activity::Model, 1000)
            ]
        );
    }

    #[test]
    fn files_keep_the_strongest_touch() {
        let mut files = Vec::new();
        let call = |name: &str, path: &str| ev_protocol::ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments: serde_json::json!({ "path": path }),
        };
        touch(&mut files, &call("read_file", "a.go"));
        touch(&mut files, &call("edit_file", "a.go"));
        touch(&mut files, &call("read_file", "a.go"));
        touch(&mut files, &call("read_file", "b.go"));
        assert_eq!(
            files,
            [("a.go".into(), Touch::Edited), ("b.go".into(), Touch::Read)]
        );
    }
}
