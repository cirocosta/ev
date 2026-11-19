//! The server's always-on duration histograms and counts, and the table
//! that declares each metric they report.
use serde::ser::{SerializeStruct, Serializer};
use serde::{Deserialize, Serialize};

/// One metric `GET /v1/server/timing` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metric {
    /// Its key in the response.
    pub name: &'static str,
    pub kind: Kind,
    pub unit: Unit,
    /// What it measures, in one line.
    pub meaning: &'static str,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A [`Histogram`] of durations.
    Histogram,
    /// A monotonic total since the server started.
    Counter,
    /// The largest duration seen since the session loaded.
    Maximum,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Nanoseconds,
    Count,
}

const fn metric(name: &'static str, kind: Kind, unit: Unit, meaning: &'static str) -> Metric {
    Metric {
        name,
        kind,
        unit,
        meaning,
    }
}

/// Every metric the route reports, each declared once. The response
/// takes each metric's key from here, and the docs list exactly these.
pub const METRICS: &[Metric] = {
    use Kind::{Counter, Histogram, Maximum};
    use Unit::{Count, Nanoseconds};
    &[
        metric(
            "journal_sync",
            Histogram,
            Nanoseconds,
            "The duration of each journal sync.",
        ),
        metric(
            "worst_sync_ns",
            Maximum,
            Nanoseconds,
            "A session's longest sync of its written records since it loaded.",
        ),
        metric(
            "lock_wait",
            Histogram,
            Nanoseconds,
            "Time a thread blocked on a contended lock taken through the session crate's `lock` helper, including each session's own.",
        ),
        metric(
            "requests",
            Histogram,
            Nanoseconds,
            "Time to answer each HTTP request, as a histogram per route: the server's processing time, from reading the request head to the handler's response being ready, before compression and any socket write.",
        ),
        metric(
            "other_ns",
            Counter,
            Nanoseconds,
            "Turn-thread time outside the other regimes.",
        ),
        metric(
            "model_ns",
            Counter,
            Nanoseconds,
            "Turn-thread time in provider calls (model turns, compaction, diagram repair, goal audit) and the hosted Claude Code runtime's run.",
        ),
        metric(
            "tools_ns",
            Counter,
            Nanoseconds,
            "Turn-thread time in tool calls, including a subagent wait inside one.",
        ),
        metric(
            "human_ns",
            Counter,
            Nanoseconds,
            "Turn-thread time waiting for a person's approval or answer.",
        ),
        metric(
            "journal_ns",
            Counter,
            Nanoseconds,
            "Turn-thread time writing and syncing journal records.",
        ),
        metric(
            "lock_ns",
            Counter,
            Nanoseconds,
            "Turn-thread time blocked on a contended lock in the session code.",
        ),
        metric(
            "dropped",
            Counter,
            Count,
            "Transient frames a full subscriber queue could not take.",
        ),
        metric(
            "removed",
            Counter,
            Count,
            "Subscribers removed because their full queue could not take a record, a `live` frame, or a passive subscriber's text delta.",
        ),
        metric(
            "reattached",
            Counter,
            Count,
            "Event streams that attached again to a loaded session after their subscription ended, within the same response.",
        ),
    ]
};

/// `name`, if [`METRICS`] declares it. Called in a const block inside a
/// generic `serialize`, so an undeclared name fails once that is
/// instantiated, as in this crate's tests and the server's build, but
/// not a bare `cargo check` of this crate.
const fn declared(name: &'static str) -> &'static str {
    let mut at = 0;
    while at < METRICS.len() {
        let (a, b) = (METRICS[at].name.as_bytes(), name.as_bytes());
        if a.len() == b.len() {
            let mut byte = 0;
            while byte < a.len() && a[byte] == b[byte] {
                byte += 1;
            }
            if byte == a.len() {
                return name;
            }
        }
        at += 1;
    }
    panic!("a metric missing from METRICS");
}

// fields default so a viewer still reads a server that predates them.
// Serialize is written out so each metric key goes through `declared`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Timing {
    /// Time spent in each journal sync.
    pub journal_sync: Histogram,
    /// Time threads blocked on a contended lock taken through the session
    /// crate's `lock` helper, including each session's own lock.
    pub lock_wait: Histogram,
    /// Turn-thread time by regime since the server started, all sessions.
    pub turn: Regimes,
    /// The same for each loaded session that has spent any, by id.
    pub sessions: Vec<SessionTiming>,
    /// Subscriber counts since the server started, all sessions.
    pub fanout: Fanout,
    /// Request time of each route that has served a request, in the
    /// route table's order, then `other` for requests no route matched.
    pub requests: Vec<RequestTiming>,
}
/// One route's request times.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestTiming {
    /// The method and the router's path pattern, such as
    /// `GET /v1/sessions/{}`, or `other`.
    pub route: String,
    pub time: Histogram,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SessionTiming {
    pub id: String,
    pub turn: Regimes,
    /// The longest sync of the session's written records since it
    /// loaded; none from a server that predates it.
    pub worst_sync_ns: Option<u64>,
    pub fanout: Fanout,
    /// The session's subscriptions, by subscription id.
    pub subscribers: Vec<SubscriberTiming>,
}
/// One subscription's own counts: `removed` is 1 once the session removed
/// it, and `reattached` counts its stream's attaches again before this
/// one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubscriberTiming {
    pub id: u64,
    /// Whether it lets the session unload, as a viewer's does.
    pub passive: bool,
    pub fanout: Fanout,
}
/// What a session's subscribers' full queues cost them. Each field is a
/// count since the server started, read as it stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Fanout {
    /// Transient frames a full queue could not take.
    pub dropped: u64,
    /// Subscribers removed because their full queue could not take a
    /// record, a `live` frame, or a passive subscriber's text delta.
    pub removed: u64,
    /// Event streams that attached again to a loaded session after their
    /// subscription ended, within the same response.
    pub reattached: u64,
}
/// How a turn thread's wall time splits. Work a turn hands to other
/// threads stays in the regime the turn thread waits in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Regimes {
    /// Everything outside the other regimes.
    pub other_ns: u64,
    /// Provider calls (model turns, compaction, diagram repair, goal
    /// audit) and the hosted Claude Code runtime's run.
    pub model_ns: u64,
    /// Tool calls, including a subagent wait inside one.
    pub tools_ns: u64,
    /// Waiting for a person's approval or answer.
    pub human_ns: u64,
    /// Writing and syncing journal records.
    pub journal_ns: u64,
    /// Blocked on a contended lock in the session code.
    pub lock_ns: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Histogram {
    /// The exclusive upper edge of every bucket but the last, in
    /// nanoseconds and strictly increasing. The last bucket has no edge.
    pub upper_ns: Vec<u64>,
    /// Durations counted in each bucket: one more than `upper_ns` has.
    pub counts: Vec<u64>,
    /// The sum of `counts`.
    pub count: u64,
    /// The sum of the recorded durations in nanoseconds, wrapping at
    /// 2^64.
    pub sum_ns: u64,
}

// each `let Self { .. }` names every field, so a new one does not build
// until it is written here.
impl Serialize for Timing {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            journal_sync,
            lock_wait,
            turn,
            sessions,
            fanout,
            requests,
        } = self;
        let mut out = serializer.serialize_struct("Timing", 6)?;
        out.serialize_field(const { declared("journal_sync") }, journal_sync)?;
        out.serialize_field(const { declared("lock_wait") }, lock_wait)?;
        out.serialize_field("turn", turn)?;
        out.serialize_field("sessions", sessions)?;
        out.serialize_field("fanout", fanout)?;
        out.serialize_field(const { declared("requests") }, requests)?;
        out.end()
    }
}
impl Serialize for SessionTiming {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            id,
            turn,
            worst_sync_ns,
            fanout,
            subscribers,
        } = self;
        let mut out = serializer.serialize_struct("SessionTiming", 5)?;
        out.serialize_field("id", id)?;
        out.serialize_field("turn", turn)?;
        out.serialize_field(const { declared("worst_sync_ns") }, worst_sync_ns)?;
        out.serialize_field("fanout", fanout)?;
        out.serialize_field("subscribers", subscribers)?;
        out.end()
    }
}
impl Serialize for Fanout {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            dropped,
            removed,
            reattached,
        } = self;
        let mut out = serializer.serialize_struct("Fanout", 3)?;
        out.serialize_field(const { declared("dropped") }, dropped)?;
        out.serialize_field(const { declared("removed") }, removed)?;
        out.serialize_field(const { declared("reattached") }, reattached)?;
        out.end()
    }
}
impl Serialize for Regimes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            other_ns,
            model_ns,
            tools_ns,
            human_ns,
            journal_ns,
            lock_ns,
        } = self;
        let mut out = serializer.serialize_struct("Regimes", 6)?;
        out.serialize_field(const { declared("other_ns") }, other_ns)?;
        out.serialize_field(const { declared("model_ns") }, model_ns)?;
        out.serialize_field(const { declared("tools_ns") }, tools_ns)?;
        out.serialize_field(const { declared("human_ns") }, human_ns)?;
        out.serialize_field(const { declared("journal_ns") }, journal_ns)?;
        out.serialize_field(const { declared("lock_ns") }, lock_ns)?;
        out.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Keys that hold metrics rather than name one.
    const STRUCTURE: &[&str] = &[
        "turn",
        "sessions",
        "fanout",
        "id",
        "subscribers",
        "passive",
        "upper_ns",
        "counts",
        "count",
        "sum_ns",
        "route",
        "time",
    ];

    /// A response with every field and list filled, each number distinct.
    fn full() -> Timing {
        let histogram = |n: u64| Histogram {
            upper_ns: vec![1024],
            counts: vec![n, n + 1],
            count: 2 * n + 1,
            sum_ns: n * 1000,
        };
        let regimes = |n: u64| Regimes {
            other_ns: n,
            model_ns: n + 1,
            tools_ns: n + 2,
            human_ns: n + 3,
            journal_ns: n + 4,
            lock_ns: n + 5,
        };
        let fanout = |n: u64| Fanout {
            dropped: n,
            removed: n + 1,
            reattached: n + 2,
        };
        Timing {
            journal_sync: histogram(1),
            lock_wait: histogram(2),
            turn: regimes(10),
            sessions: vec![SessionTiming {
                id: "s".into(),
                turn: regimes(20),
                worst_sync_ns: Some(25),
                fanout: fanout(30),
                subscribers: vec![SubscriberTiming {
                    id: 7,
                    passive: true,
                    fanout: fanout(40),
                }],
            }],
            fanout: fanout(50),
            requests: vec![RequestTiming {
                route: "GET /v1/info".into(),
                time: histogram(3),
            }],
        }
    }

    fn keys(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    into.push(key.clone());
                    keys(value, into);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| keys(item, into)),
            _ => {}
        }
    }

    #[test]
    fn the_response_round_trips_under_declared_names() {
        let timing = full();
        let value = serde_json::to_value(&timing).unwrap();
        // a declared name that differs from its field would not decode
        assert_eq!(serde_json::from_value::<Timing>(value).unwrap(), timing);
    }

    #[test]
    fn every_metric_is_declared_and_every_declaration_written() {
        let mut seen = Vec::new();
        keys(&serde_json::to_value(full()).unwrap(), &mut seen);
        for key in &seen {
            assert!(
                STRUCTURE.contains(&key.as_str()) || METRICS.iter().any(|m| m.name == key),
                "{key} is in the response but not in METRICS"
            );
        }
        for metric in METRICS {
            assert!(
                seen.iter().any(|key| key == metric.name),
                "{} is declared but never written",
                metric.name
            );
        }
    }

    #[test]
    fn a_session_row_from_an_older_server_has_no_worst_sync() {
        let row: SessionTiming =
            serde_json::from_value(serde_json::json!({"id": "s", "turn": {"model_ns": 5}}))
                .unwrap();
        assert_eq!((row.id.as_str(), row.turn.model_ns), ("s", 5));
        assert_eq!(row.worst_sync_ns, None);
    }

    #[test]
    fn metric_names_are_unique() {
        for (at, metric) in METRICS.iter().enumerate() {
            assert!(
                METRICS[at + 1..].iter().all(|m| m.name != metric.name),
                "{} is declared twice",
                metric.name
            );
        }
    }

    /// The docs row a declaration expects.
    fn row(metric: &Metric) -> String {
        let kind = match metric.kind {
            Kind::Histogram => "histogram",
            Kind::Counter => "counter",
            Kind::Maximum => "maximum",
        };
        let unit = match metric.unit {
            Unit::Nanoseconds => "ns",
            Unit::Count => "count",
        };
        format!(
            "| `{}` | {kind} | {unit} | {} |",
            metric.name, metric.meaning
        )
    }

    #[test]
    fn the_docs_list_exactly_the_declared_metrics() {
        let guide = include_str!("../../../docs/http-api-routes.md");
        let section = guide
            .split_once("\n### Timing metrics\n")
            .expect("docs/http-api-routes.md has a Timing metrics section")
            .1;
        let section = section.split_once("\n#").map_or(section, |(body, _)| body);
        let documented: Vec<&str> = section
            .lines()
            .filter(|line| line.starts_with("| `"))
            .collect();
        let expected: Vec<String> = METRICS.iter().map(row).collect();
        assert!(
            documented == expected,
            "the Timing metrics table in docs/http-api-routes.md must be exactly:\n\n\
             | Metric | Kind | Unit | Meaning |\n| --- | --- | --- | --- |\n{}\n",
            expected.join("\n")
        );
    }
}
