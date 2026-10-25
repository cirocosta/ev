//! Recorded shell coverage, deliberately separate from invocation accounting.

use std::fmt::Write as _;

use super::{Chart, Children, Detail, Identity, Kind, Marker, Span, Transcript};
use ev_protocol::{Entry, Item, ToolCallItem, ToolResult};

pub(super) fn append(chart: &mut Chart, t: &Transcript, children: &Children) {
    let first_row = chart.rows.len();
    let mut frontier = Vec::new();
    append_in(chart, t, None, first_row, &mut frontier);
    let mut followed: Vec<_> = children.iter().collect();
    followed.sort_by_key(|(call, _)| **call);
    for (&owner, child) in followed {
        append_in(chart, child, Some(owner), first_row, &mut frontier);
    }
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

fn append_in(
    chart: &mut Chart,
    t: &Transcript,
    owner: Option<(usize, usize)>,
    first_row: usize,
    frontier: &mut Vec<f64>,
) {
    for process in t.shells.observed_backgrounds() {
        let Some(origin) = tool(t, process.origin) else {
            continue;
        };
        let observations: Vec<_> = process
            .observations
            .iter()
            .filter_map(|o| tool(t, o.at)?.result.as_ref().map(|r| (o, r)))
            .collect();
        let Some((first, first_result)) = observations.first() else {
            continue;
        };
        let (last, last_result) = observations.last().expect("first observation");
        let (start, end) = (
            chart.at_time(super::ms(first_result.time)),
            chart.at_time(super::ms(last_result.time)),
        );
        let lane = frontier
            .iter()
            .position(|&until| until < start)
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
        let status = observation_status(last.running, last.exit_code);
        let label = format!(
            "{} · {}",
            process.id,
            crate::tools::display_hint_in(origin, &t.state.session.cwd)
        );
        let detail = format!(
            "{label} · {status} · {} recorded observations · observed coverage, not exact process lifetime",
            observations.len()
        );
        let id = Identity {
            owner,
            item: Some(process.origin),
            start: super::ms(origin.time),
            kind: Kind::Process,
        };
        chart.rows[row].push(chart.spans.len());
        chart
            .times
            .push((super::ms(first_result.time), super::ms(last_result.time)));
        chart.spans.push(Span {
            id,
            row,
            start,
            end,
            kind: Kind::Process,
            label: label.into(),
            detail: Detail::Text(detail.into()),
            target: owner.is_none().then_some(first.at),
            call: None,
        });
        for (observation, result) in observations {
            chart
                .markers
                .push(marker(chart, owner, row, observation, result));
        }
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

fn marker(
    chart: &Chart,
    owner: Option<(usize, usize)>,
    row: usize,
    observation: &ev_protocol::ShellObservation,
    result: &ToolResult,
) -> Marker {
    let status = observation_status(observation.running, observation.exit_code);
    let mut detail = format!("{} · {status}", result.time.format("%H:%M:%S%.3f %:z"));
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
    Marker {
        row,
        at: chart.at_time(super::ms(result.time)),
        failed: observation.exit_code.is_some_and(|c| c != 0),
        id: Identity {
            owner,
            item: Some(observation.at),
            start: super::ms(result.time),
            kind: Kind::Observation,
        },
        detail,
        target: owner.is_none().then_some(observation.at),
    }
}
