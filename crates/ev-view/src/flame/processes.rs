//! Process evidence is independent from invocation accounting and polling time.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::{Chart, Children, Detail, Identity, Kind, Marker, Span, Transcript, ms};
use ev_protocol::{Entry, Item, ShellEnd, ShellLifetime, ToolCallItem, ToolResult};

pub(super) struct Process {
    owner: Option<(usize, usize)>,
    origin: Option<(usize, usize)>,
    id: String,
    session: String,
    call_id: String,
    start: i64,
    end: i64,
    label: String,
    detail: String,
    markers: Vec<ProcessMarker>,
}

struct ProcessMarker {
    time: i64,
    kind: Kind,
    detail: String,
    failed: bool,
    target: Option<(usize, usize)>,
}

pub(super) fn collect(t: &Transcript, children: &Children) -> Vec<Process> {
    let mut out = Vec::new();
    collect_in(t, None, &mut out);
    for (&owner, child) in children {
        collect_in(child, Some(owner), &mut out);
    }
    out.sort_by(|a, b| (a.start, a.owner, &a.id).cmp(&(b.start, b.owner, &b.id)));
    out
}

pub(super) fn intervals(processes: &[Process]) -> impl Iterator<Item = (i64, i64)> + '_ {
    processes.iter().flat_map(|p| {
        std::iter::once((p.start, p.end)).chain(
            p.markers
                .iter()
                .filter(|m| m.time < p.start || m.time > p.end)
                .map(|m| (m.time, m.time)),
        )
    })
}

fn tool(t: &Transcript, at: (usize, usize)) -> Option<&ToolCallItem> {
    match t.entries.get(at.0) {
        Some(Entry::Turn(turn)) => match turn.items.get(at.1) {
            Some(Item::Tool(tool)) => Some(tool),
            _ => None,
        },
        _ => None,
    }
}

fn collect_in(t: &Transcript, owner: Option<(usize, usize)>, out: &mut Vec<Process>) {
    collect_measured(t, owner, out);
    collect_legacy(t, owner, out);
}

/// The locations of the calls lifetimes name, and the origins of the
/// process handles they name.
struct Origins<'a> {
    calls: HashMap<&'a str, Vec<(usize, usize)>>,
    handles: HashMap<&'a str, (usize, usize)>,
}

/// Where lifetimes may have started: the locations of the calls they name,
/// including calls whose result has not arrived, and the origins of the
/// process handles they name. Only those are indexed.
fn lifecycle_origins(t: &Transcript) -> Origins<'_> {
    let wanted: HashSet<&str> = t
        .state
        .shell_processes
        .values()
        .map(|life| life.call_id.as_str())
        .collect();
    let mut calls: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    let mut handles = HashMap::new();
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        for (item, value) in turn.items.iter().enumerate() {
            let Item::Tool(tool) = value else { continue };
            if wanted.contains(tool.call.id.as_str()) {
                calls
                    .entry(tool.call.id.as_str())
                    .or_default()
                    .push((entry, item));
            }
            if let Some(process) = t.shells.process((entry, item))
                && t.state.shell_processes.contains_key(&process.id)
            {
                handles.insert(process.id.as_str(), process.origin);
            }
        }
    }
    Origins { calls, handles }
}

fn collect_measured(t: &Transcript, owner: Option<(usize, usize)>, out: &mut Vec<Process>) {
    // the timeline rebuilds on every event: a session without measured
    // lifetimes, as every one recorded before them, scans no calls.
    if t.state.shell_processes.is_empty() {
        return;
    }
    let Origins { calls, handles } = lifecycle_origins(t);
    let backgrounds: HashSet<_> = t
        .shells
        .observed_backgrounds()
        .map(|p| p.id.as_str())
        .collect();
    for life in t.state.shell_processes.values() {
        // call ids may repeat in later turns. A returned process handle is
        // authoritative; without one, link only an unambiguous call identity.
        let origin = handles.get(life.id.as_str()).copied().or_else(|| {
            calls
                .get(life.call_id.as_str())
                .and_then(|locations| match locations.as_slice() {
                    [at] if t
                        .shells
                        .process(*at)
                        .is_none_or(|p| p.id.is_empty() || p.id == life.id) =>
                    {
                        Some(*at)
                    }
                    _ => None,
                })
        });
        let observed = origin.and_then(|at| t.shells.process(at));
        let background = backgrounds.contains(life.id.as_str());
        // completed foreground calls already have an invocation span. Unresolved
        // results and lifecycle-only processes must remain visible.
        if !background
            && matches!(life.end, Some(ShellEnd::Exited { .. }))
            && origin
                .and_then(|at| tool(t, at))
                .is_some_and(|c| c.result.is_some())
        {
            continue;
        }
        let start = ms(life.started);
        let mut end = start;
        let mut markers = vec![ProcessMarker {
            time: start,
            kind: Kind::ProcessStart,
            detail: "measured start".into(),
            failed: false,
            target: origin,
        }];
        if let Some(observed) = observed {
            for o in &observed.observations {
                if let Some(result) = tool(t, o.at).and_then(|c| c.result.as_ref()) {
                    let before_loss = !matches!(&life.end, Some(ShellEnd::TrackingLost { time, .. }) if result.time > *time);
                    if o.running == Some(true) && before_loss {
                        end = end.max(ms(result.time));
                    }
                    markers.push(ProcessMarker {
                        time: ms(result.time),
                        kind: Kind::Observation,
                        detail: observation_detail(o, result),
                        failed: false,
                        target: Some(o.at),
                    });
                }
            }
        }
        let status = measured_status(life, start, &mut end, origin, &mut markers);
        for stop in &life.stop_requests {
            markers.push(ProcessMarker {
                time: ms(stop.time),
                kind: Kind::ProcessStop,
                detail: format!("stop requested{}", if stop.force { " (force)" } else { "" }),
                failed: false,
                target: origin,
            });
        }
        let label = format!("{} · {}", life.id, life.command);
        let detail = format!("{label} · {status} · pid {} · cwd {}", life.pid, life.cwd);
        out.push(Process {
            owner,
            origin,
            id: life.id.clone(),
            session: t.state.session.id.clone(),
            call_id: life.call_id.clone(),
            start,
            end,
            label,
            detail,
            markers,
        });
    }
}

fn collect_legacy(t: &Transcript, owner: Option<(usize, usize)>, out: &mut Vec<Process>) {
    for process in t.shells.observed_backgrounds() {
        if t.state.shell_processes.contains_key(&process.id) {
            continue;
        }
        let Some(origin) = tool(t, process.origin) else {
            continue;
        };
        let observations: Vec<_> = process
            .observations
            .iter()
            .filter_map(|o| tool(t, o.at)?.result.as_ref().map(|r| (o, r)))
            .collect();
        let (Some((_, first)), Some((last, result))) = (observations.first(), observations.last())
        else {
            continue;
        };
        let label = format!(
            "{} · {}",
            process.id,
            crate::tools::display_hint_in(origin, &t.state.session.cwd)
        );
        let detail = format!(
            "{label} · {} · {} recorded observations · observed coverage, not exact process lifetime; current liveness unknown/offline",
            observation_status(last.running, last.exit_code),
            observations.len()
        );
        let markers = observations
            .iter()
            .map(|(o, r)| ProcessMarker {
                time: ms(r.time),
                kind: Kind::Observation,
                detail: observation_detail(o, r),
                failed: o.exit_code.is_some_and(|c| c != 0),
                target: Some(o.at),
            })
            .collect();
        out.push(Process {
            owner,
            origin: Some(process.origin),
            id: process.id.clone(),
            session: t.state.session.id.clone(),
            call_id: origin.call.id.clone(),
            start: ms(first.time),
            end: ms(result.time),
            label,
            detail,
            markers,
        });
    }
}

fn measured_status(
    life: &ShellLifetime,
    start: i64,
    end: &mut i64,
    origin: Option<(usize, usize)>,
    markers: &mut Vec<ProcessMarker>,
) -> String {
    match &life.end {
        Some(ShellEnd::Exited {
            time,
            duration_ms,
            exit_code,
        }) => {
            *end = measured_end(start, *duration_ms);
            let intentional = life.stop_requests.iter().any(|r| r.time <= *time);
            let signal = if *exit_code < 0 {
                format!(" (signal {})", exit_code.unsigned_abs())
            } else {
                String::new()
            };
            let status = format!(
                "{} · exit {exit_code}{signal} · measured {duration_ms}ms · detection {}",
                if intentional {
                    "stop requested"
                } else {
                    "exited"
                },
                time.format("%H:%M:%S%.3f %:z")
            );
            markers.push(ProcessMarker {
                time: *end,
                kind: Kind::ProcessExit,
                detail: status.clone(),
                failed: *exit_code != 0 && !intentional,
                target: origin,
            });
            status
        }
        Some(ShellEnd::TrackingLost { time, reason }) => {
            // loss is a marker, not evidence the process ran until restart.
            markers.push(ProcessMarker {
                time: ms(*time),
                kind: Kind::ProcessLost,
                detail: format!("tracking lost: {reason} · exit unknown"),
                failed: false,
                target: origin,
            });
            format!(
                "tracking lost: {reason} · exit unknown; coverage stops at last running evidence"
            )
        }
        None => {
            "end unknown/offline · last running evidence only; current liveness unconfirmed".into()
        }
    }
}

fn measured_end(start: i64, duration: u64) -> i64 {
    // timestamp arithmetic saturates before converting back to chrono anywhere.
    start
        .saturating_add(i64::try_from(duration).unwrap_or(i64::MAX))
        .min(chrono::DateTime::<chrono::Utc>::MAX_UTC.timestamp_millis())
}

pub(super) fn append(chart: &mut Chart, processes: Vec<Process>) {
    if processes.is_empty() {
        return;
    }
    let heading = chart.rows.len();
    chart.process_heading = Some(heading);
    chart.rows.push(Vec::new());
    let first_row = heading + 1;
    let mut invocations = HashMap::new();
    for span in &chart.spans {
        if let Some(item) = span.id.item {
            invocations
                .entry((span.id.owner, item))
                .or_insert_with(Vec::new)
                .push(span.id);
        }
    }
    let mut frontier = Vec::new();
    for p in processes {
        let (start, end) = (chart.at_time(p.start), chart.at_time(p.end));
        let lane = frontier
            .iter()
            .position(|&until| until <= start)
            .unwrap_or(frontier.len());
        if lane == frontier.len() {
            frontier.push(end);
        } else {
            frontier[lane] = end;
        }
        let row = first_row + lane;
        chart
            .rows
            .resize_with(chart.rows.len().max(row + 1), Vec::new);
        let process_id = p.id.strip_prefix("sh").and_then(|n| n.parse().ok());
        let id = Identity {
            process: process_id,
            marker: None,
            owner: p.owner,
            item: p.origin,
            start: p.start,
            kind: Kind::Process,
        };
        let mut group = vec![id];
        if let Some(origin) = p.origin.and_then(|at| invocations.get(&(p.owner, at))) {
            group.extend(origin.iter().copied());
        }
        chart.rows[row].push(chart.spans.len());
        chart.times.push((p.start, p.end));
        chart.spans.push(Span {
            id,
            row,
            start,
            end,
            kind: Kind::Process,
            label: p.label.into(),
            detail: Detail::Text(p.detail.into()),
            target: p.owner.is_none().then_some(p.origin).flatten(),
            call: None,
        });
        let mut ordinals = HashMap::new();
        for ProcessMarker {
            time,
            kind,
            detail,
            failed,
            target,
        } in p.markers
        {
            let ordinal = ordinals.entry(kind).or_insert(0);
            let marker_id = Identity {
                process: process_id,
                marker: Some(*ordinal),
                owner: p.owner,
                item: target,
                start: time,
                kind,
            };
            *ordinal += 1;
            group.push(marker_id);
            if kind == Kind::Observation
                && let Some(call) = target.and_then(|at| invocations.get(&(p.owner, at)))
            {
                group.extend(call.iter().copied());
            }
            chart.markers.push(Marker {
                row,
                at: chart.at_time(time),
                id: marker_id,
                detail,
                target: p.owner.is_none().then_some(target).flatten(),
                failed,
            });
        }
        chart.relationships.push(super::Relationship {
            session: p.session,
            call_id: p.call_id,
            members: group,
        });
    }
}

fn observation_status(running: Option<bool>, exit: Option<i64>) -> String {
    match (running, exit) {
        (Some(true), _) => "running when last observed".into(),
        (_, Some(code)) => format!("completion observed · exit {code}"),
        (Some(false), None) => "not running when observed; exit unavailable".into(),
        (None, None) => "status unavailable".into(),
    }
}

fn observation_detail(observation: &ev_protocol::ShellObservation, result: &ToolResult) -> String {
    let mut detail = format!(
        "poll observation · {} · {}",
        result.time.format("%H:%M:%S%.3f %:z"),
        observation_status(observation.running, observation.exit_code)
    );
    if let Some(tests) = result.facts.as_ref().and_then(|f| f.tests.as_ref()) {
        let _ = write!(
            detail,
            " · {} tests: {} passed, {} failed, {} skipped",
            tests.totals.tests, tests.totals.passed, tests.totals.failed, tests.totals.skipped
        );
    }
    if observation.truncated {
        detail.push_str(" · output truncated");
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_duration_saturates_at_chrono_boundary() {
        assert_eq!(measured_end(0, 42), 42);
        assert_eq!(
            measured_end(1, u64::MAX),
            chrono::DateTime::<chrono::Utc>::MAX_UTC.timestamp_millis()
        );
    }
}
