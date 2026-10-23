//! What a machine did: one lane per session over the last hour, with its
//! turns, tool calls, and approvals.

use ev_client::{
    Activity, SESSION_APPROVAL, SESSION_QUESTION, SESSION_RUNNING, SessionActivity, Span,
};
use ev_protocol::Time;
use gpui::{
    AnyElement, Context, Div, ElementId, IntoElement, ParentElement, Rgba, Styled, div, prelude::*,
    px, relative,
};

use crate::cards::clickable;
use crate::machine::MachineView;
use crate::session::{OpenSession, short};
use crate::theme;

const LABELS: f32 = 200.;

/// A session's lane: subagents follow their parent, one level in.
struct Lane<'a> {
    pub session: &'a SessionActivity,
    pub nested: bool,
}

/// The lanes of a report: sessions in the server's order (most recently
/// updated first), each followed by the subagents it started.
fn lanes(activity: &Activity) -> Vec<Lane<'_>> {
    let sessions = &activity.sessions;
    if sessions.iter().all(|s| s.info.parent.is_none()) {
        return sessions
            .iter()
            .map(|session| Lane {
                session,
                nested: false,
            })
            .collect();
    }
    let ids: rustc_hash::FxHashSet<&str> = sessions.iter().map(|s| s.info.id.as_str()).collect();
    let mut children: rustc_hash::FxHashMap<&str, Vec<&SessionActivity>> =
        rustc_hash::FxHashMap::default();
    let mut roots = Vec::new();
    for session in sessions {
        match session
            .info
            .parent
            .as_ref()
            .map(|p| p.session.as_str())
            .filter(|parent| ids.contains(parent))
        {
            Some(parent) => children.entry(parent).or_default().push(session),
            None => roots.push(session),
        }
    }
    let mut lanes = Vec::with_capacity(sessions.len());
    for session in roots {
        lanes.push(Lane {
            session,
            nested: false,
        });
        if let Some(children) = children.get(session.info.id.as_str()) {
            lanes.extend(children.iter().map(|&session| Lane {
                session,
                nested: true,
            }));
        }
    }
    lanes
}

/// Where `time` falls between `since` and `now`, from 0 to 1.
#[allow(clippy::cast_precision_loss)] // a position on a strip needs no precision
fn at(time: Time, since: Time, now: Time) -> f32 {
    let total = (now - since).num_milliseconds().max(1) as f32;
    ((time - since).num_milliseconds() as f32 / total).clamp(0., 1.)
}

fn span_end(span: &Span, now: Time) -> Time {
    span.end.unwrap_or(now).min(now)
}

/// The share of each of `buckets` equal parts of the window in which any
/// session ran a turn.
#[allow(clippy::cast_precision_loss)] // a share needs no precision
fn busy(activity: &Activity, buckets: i32) -> Vec<f32> {
    let (since, now) = (activity.since, activity.now);
    let mut turns: Vec<(Time, Time)> = activity
        .sessions
        .iter()
        .flat_map(|s| &s.spans)
        .filter(|s| s.kind == "turn")
        .map(|s| (s.start.max(since), span_end(s, now)))
        .filter(|(start, end)| start < end)
        .collect();
    turns.sort();
    // merge overlaps, so that two sessions at once count once.
    let mut merged = 0;
    for index in 0..turns.len() {
        let (start, end) = turns[index];
        if merged > 0 && start <= turns[merged - 1].1 {
            turns[merged - 1].1 = turns[merged - 1].1.max(end);
        } else {
            turns[merged] = (start, end);
            merged += 1;
        }
    }
    turns.truncate(merged);
    let step = (now - since) / buckets.max(1);
    let mut next = 0;
    (0..buckets)
        .map(|i| {
            let from = since + step * i;
            let to = from + step;
            while next < turns.len() && turns[next].1 <= from {
                next += 1;
            }
            let covered: i64 = turns[next..]
                .iter()
                .take_while(|(start, _)| *start < to)
                .map(|(start, end)| ((*end).min(to) - (*start).max(from)).num_milliseconds())
                .filter(|ms| *ms > 0)
                .sum();
            covered as f32 / step.num_milliseconds().max(1) as f32
        })
        .collect()
}

/// Local quarter hours inside the window.
fn ticks(since: Time, now: Time) -> Vec<Time> {
    const QUARTER: i64 = 15 * 60;
    let offset = i64::from(
        since
            .with_timezone(&chrono::Local)
            .offset()
            .local_minus_utc(),
    );
    let local = since.timestamp() + offset;
    let mut next = local.div_euclid(QUARTER) * QUARTER + QUARTER - offset;
    let mut ticks = Vec::new();
    while next < now.timestamp() {
        if let Some(t) = chrono::DateTime::from_timestamp(next, 0) {
            ticks.push(t.fixed_offset());
        }
        next += QUARTER;
    }
    ticks
}

fn color(kind: &str) -> Rgba {
    match kind {
        "tool" => theme::tool(),
        "approval" => theme::accent(),
        _ => theme::model(),
    }
}

/// The machine page's activity section: a lane per session over the
/// last hour, by the server's clock, with the current time at the right.
pub fn section(machine: &str, a: &Activity, cx: &mut Context<MachineView>) -> Div {
    let shares = busy(a, 60);
    #[allow(clippy::cast_precision_loss)] // a share needs no precision
    let share = shares.iter().sum::<f32>() / shares.len().max(1) as f32;
    let heading = div()
        .flex()
        .items_center()
        .text_sm()
        .text_color(theme::faint())
        .child("Activity")
        .child(
            div()
                .ml_auto()
                .text_xs()
                .child(format!("Last hour · busy {:.0}%", share * 100.)),
        );
    let body = if a.sessions.is_empty() {
        div()
            .text_sm()
            .text_color(theme::faint())
            .child("No activity in the last hour")
    } else {
        chart(machine, a, cx)
    };
    div().flex().flex_col().gap_4().child(heading).child(body)
}

fn chart(machine: &str, a: &Activity, cx: &mut Context<MachineView>) -> Div {
    let ticks = ticks(a.since, a.now);
    let axis = div()
        .flex()
        .items_end()
        .h(px(20.))
        .child(div().w(px(LABELS)).flex_none())
        .child(
            div()
                .relative()
                .flex_1()
                .h_full()
                .text_xs()
                .text_color(theme::faint())
                // a label too close to "now" would run into it.
                .children(
                    ticks
                        .iter()
                        .filter(|t| at(**t, a.since, a.now) < 0.85)
                        .map(|t| {
                            div()
                                .absolute()
                                .bottom_0()
                                .left(relative(at(*t, a.since, a.now)))
                                .pl_1()
                                .border_l_1()
                                .border_color(theme::border())
                                .child(theme::local(*t, "%H:%M"))
                        }),
                )
                .child(div().absolute().bottom_0().right_0().child("now")),
        );
    let mut rows = div().flex().flex_col().gap_1().child(axis);
    for (index, lane) in lanes(a).into_iter().enumerate() {
        rows = rows.child(lane_row(machine, a, &lane, &ticks, index, cx));
    }
    rows
}

fn lane_row(
    machine: &str,
    a: &Activity,
    lane: &Lane,
    ticks: &[Time],
    index: usize,
    cx: &mut Context<MachineView>,
) -> AnyElement {
    let s = &lane.session.info;
    let request = OpenSession {
        machine: machine.to_string(),
        session: s.id.clone(),
    };
    let title = activity_title(s);
    let live = matches!(
        s.status.as_str(),
        SESSION_RUNNING | SESSION_APPROVAL | SESSION_QUESTION
    );
    let label = div()
        .w(px(LABELS))
        .flex_none()
        .pr_3()
        .flex()
        .items_center()
        .text_xs()
        .when(lane.nested, Styled::pl_4)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(if live { theme::muted() } else { theme::faint() })
                .child(title),
        );
    // spans in order of kind, so tools draw over turns and approvals over
    // both.
    let mut spans: Vec<&Span> = lane.session.spans.iter().collect();
    spans.sort_by_key(|s| match s.kind.as_str() {
        "turn" => 0,
        "tool" => 1,
        _ => 2,
    });
    let track = div()
        .relative()
        .flex_1()
        .h(px(8.))
        .rounded_sm()
        .bg(theme::hover())
        .children(ticks.iter().map(|t| {
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(px(1.))
                .left(relative(at(*t, a.since, a.now)))
                .bg(theme::border())
        }))
        .children(spans.into_iter().map(|span| {
            let start = at(span.start, a.since, a.now);
            let end = at(span_end(span, a.now), a.since, a.now);
            div()
                .absolute()
                .top_0()
                .h_full()
                .left(relative(start))
                .w(relative((end - start).max(0.002)))
                .rounded_sm()
                .bg(color(&span.kind))
        }));
    clickable(ElementId::NamedInteger("lane".into(), index as u64))
        .flex()
        .items_center()
        .h(px(28.))
        .px_1()
        .rounded_md()
        .hover(|row| row.bg(theme::panel()))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(request.clone())))
        .child(label)
        .child(track)
        .into_any_element()
}

fn activity_title(session: &ev_client::SessionInfo) -> String {
    let title = session.display_title();
    if title.is_empty() {
        short(&session.id).to_string()
    } else {
        title.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> Activity {
        let raw = r#"{"now":"2026-01-02T04:00:00Z","since":"2026-01-02T03:00:00Z","sessions":[
            {"id":"kid","cwd":"/w","status":"idle","updated":"2026-01-02T03:59:00Z","parent":{"session":"top","call":"c"},
             "spans":[{"kind":"turn","start":"2026-01-02T03:10:00Z","end":"2026-01-02T03:20:00Z"}]},
            {"id":"top","cwd":"/w","status":"running","updated":"2026-01-02T03:58:00Z",
             "spans":[{"kind":"turn","start":"2026-01-02T02:50:00Z","end":"2026-01-02T03:15:00Z"},
                      {"kind":"turn","start":"2026-01-02T03:57:00Z"}]},
            {"id":"orphan","cwd":"/w","status":"idle","updated":"2026-01-02T03:30:00Z","parent":{"session":"gone","call":"c"},
             "spans":[{"kind":"tool","start":"2026-01-02T03:30:00Z","end":"2026-01-02T03:31:00Z"}]}]}"#;
        serde_json::from_str(raw).unwrap()
    }

    #[test]
    fn activity_titles_use_session_display_title() {
        let mut session = report().sessions.remove(0).info;
        session.title = "first\nsecond".into();
        session.label = Some(
            serde_json::from_value(serde_json::json!({
                "title":"Generated 雪", "description":"", "summary":"", "state":"done"
            }))
            .unwrap(),
        );
        assert_eq!(activity_title(&session), "Generated 雪");
        session.label = None;
        assert_eq!(activity_title(&session), "first");
        session.title.clear();
        assert_eq!(activity_title(&session), short(&session.id));
    }

    #[test]
    fn subagents_follow_their_parent() {
        let a = report();
        let got: Vec<_> = lanes(&a)
            .iter()
            .map(|l| (l.session.info.id.as_str(), l.nested))
            .collect();
        assert_eq!(got, [("top", false), ("kid", true), ("orphan", false)]);
    }

    #[test]
    fn busy_counts_overlapping_turns_once() {
        let shares = busy(&report(), 4);
        // 03:00-03:15 covered by top, 03:10-03:20 by kid; 03:57-04:00 open.
        assert!((shares[0] - 1.).abs() < 1e-3, "{shares:?}");
        assert!((shares[1] - 1. / 3.).abs() < 1e-3, "{shares:?}");
        assert!(shares[2].abs() < 1e-3, "{shares:?}");
        assert!((shares[3] - 0.2).abs() < 1e-3, "{shares:?}");
    }

    #[test]
    fn ticks_fall_on_quarter_hours_inside_the_window() {
        let a = report();
        let ticks = ticks(a.since, a.now);
        assert!((3..=4).contains(&ticks.len()), "{ticks:?}");
        assert!(ticks.iter().all(|t| *t > a.since && *t < a.now));
        assert!(ticks.windows(2).all(|w| (w[1] - w[0]).num_minutes() == 15));
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::*;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_activity() {
        let since: Time = "2026-01-02T03:00:00Z".parse().unwrap();
        for count in [8, 300, 2000] {
            for style in ["roots", "family", "orphans"] {
                let sessions = (0..count)
                    .map(|i| {
                        let mut info = crate::root::fixture::session(i);
                        if style != "roots" && i % 4 != 0 {
                            let parent = if style == "family" {
                                format!("{:032x}", i / 4 * 4)
                            } else {
                                format!("missing-{i}")
                            };
                            info.parent = Some(
                                serde_json::from_value(
                                    serde_json::json!({"session":parent,"call":"c"}),
                                )
                                .unwrap(),
                            );
                        }
                        SessionActivity {
                            info,
                            spans: Vec::new(),
                        }
                    })
                    .collect();
                let activity = Activity {
                    since,
                    now: since + chrono::Duration::hours(1),
                    sessions,
                };
                headless::measure(&format!("viewer.lanes.{count}.{style}"), count, || {
                    let timer = Timer::start();
                    black_box(lanes(black_box(&activity)));
                    (timer.stop(), 1)
                });
            }
        }
        for count in [8, 300, 10000] {
            for overlap in [false, true] {
                let spans = (0..count)
                    .map(|i| {
                        let slot = if overlap { i % 10 } else { i };
                        let start = since
                            + chrono::Duration::milliseconds(i64::try_from(slot).unwrap() * 100);
                        Span {
                            kind: "turn".into(),
                            start,
                            end: Some(start + chrono::Duration::milliseconds(50)),
                            name: String::new(),
                        }
                    })
                    .collect();
                let activity = Activity {
                    since,
                    now: since + chrono::Duration::hours(1),
                    sessions: vec![SessionActivity {
                        info: crate::root::fixture::session(0),
                        spans,
                    }],
                };
                headless::measure(
                    &format!("viewer.busy.{count}.overlap{overlap}"),
                    count,
                    || {
                        let timer = Timer::start();
                        black_box(busy(black_box(&activity), 60));
                        (timer.stop(), 1)
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn lanes_preserve_duplicate_roots_cycles_and_report_order() {
        let since: Time = "2026-01-02T03:00:00Z".parse().unwrap();
        let relations = [
            ("kid", Some("top")),
            ("top", None),
            ("orphan", Some("missing")),
            ("grand", Some("kid")),
            ("cycle-a", Some("cycle-b")),
            ("cycle-b", Some("cycle-a")),
            ("self", Some("self")),
            ("top", None),
            ("kid", Some("top")),
        ];
        let sessions = relations
            .iter()
            .enumerate()
            .map(|(i, &(id, parent))| {
                let mut info = crate::root::fixture::session(i);
                info.id = id.into();
                info.parent = parent.map(|parent| {
                    serde_json::from_value(serde_json::json!({"session":parent,"call":"c"}))
                        .unwrap()
                });
                SessionActivity {
                    info,
                    spans: Vec::new(),
                }
            })
            .collect();
        let activity = Activity {
            since,
            now: since + chrono::Duration::hours(1),
            sessions,
        };
        let got: Vec<_> = lanes(&activity)
            .iter()
            .map(|lane| {
                (
                    activity
                        .sessions
                        .iter()
                        .position(|session| std::ptr::eq(session, lane.session))
                        .unwrap(),
                    lane.nested,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (1, false),
                (0, true),
                (8, true),
                (2, false),
                (7, false),
                (0, true),
                (8, true)
            ]
        );
    }

    #[allow(clippy::cast_precision_loss)]
    fn reference_busy(activity: &Activity, buckets: i32) -> Vec<f32> {
        let (since, now) = (activity.since, activity.now);
        let mut turns: Vec<_> = activity
            .sessions
            .iter()
            .flat_map(|s| &s.spans)
            .filter(|s| s.kind == "turn")
            .map(|s| (s.start.max(since), span_end(s, now)))
            .filter(|(start, end)| start < end)
            .collect();
        turns.sort();
        let mut merged: Vec<(Time, Time)> = Vec::new();
        for (start, end) in turns {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        let step = (now - since) / buckets.max(1);
        (0..buckets)
            .map(|i| {
                let from = since + step * i;
                let to = from + step;
                let covered: i64 = merged
                    .iter()
                    .map(|(start, end)| ((*end).min(to) - (*start).max(from)).num_milliseconds())
                    .filter(|ms| *ms > 0)
                    .sum();
                covered as f32 / step.num_milliseconds().max(1) as f32
            })
            .collect()
    }

    #[test]
    fn busy_sweep_matches_clipped_open_and_submillisecond_windows() {
        let since: Time = "2026-01-02T03:00:00Z".parse().unwrap();
        for width in [0, 1, 3600, 3_600_000] {
            for count in [0, 1, 8, 60, 128] {
                let spans = (0..count)
                    .map(|i| {
                        let start = since
                            + chrono::Duration::microseconds((i * 137_977) % 9_000_000 - 1_000_000);
                        Span {
                            kind: if i % 7 == 0 { "tool" } else { "turn" }.into(),
                            start,
                            end: (i % 11 != 0).then_some(
                                start
                                    + chrono::Duration::microseconds(
                                        (i * 83_333) % 1_400_000 - 200_000,
                                    ),
                            ),
                            name: String::new(),
                        }
                    })
                    .collect();
                let activity = Activity {
                    since,
                    now: since + chrono::Duration::milliseconds(width),
                    sessions: vec![SessionActivity {
                        info: crate::root::fixture::session(0),
                        spans,
                    }],
                };
                for buckets in [-1, 0, 1, 4, 60] {
                    assert_eq!(
                        busy(&activity, buckets),
                        reference_busy(&activity, buckets),
                        "width={width}, count={count}, buckets={buckets}"
                    );
                }
            }
        }
    }
}
