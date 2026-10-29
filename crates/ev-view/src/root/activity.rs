//! Activity order and filters, independent of the sidebar's tree and rows.

use std::collections::HashMap;

use ev_client::SessionInfo;

use super::Key;
use super::listing::{self, Entry};
use crate::attention::{self, Mark, Seen};

#[derive(Default)]
pub(super) struct Activity {
    pub query: String,
    pub machine: Option<String>,
    pub project: Option<String>,
    pub held: bool,
    order: Vec<Key>,
}

impl Activity {
    /// Returns current references, keeping identities still while the reader interacts.
    pub fn ordered<'a>(&mut self, entries: &[Entry<'a>], seen: Option<&Seen>) -> Vec<Entry<'a>> {
        let mut desired = entries.to_vec();
        desired.sort_by_cached_key(|&(machine, s)| {
            (
                rank(attention::mark(machine, s, seen)),
                std::cmp::Reverse(recency(s)),
                machine,
                s.id.as_str(),
            )
        });
        if self.held {
            // listing positions and allocations can change even when the identities do not.
            let mut current: HashMap<_, _> = desired
                .iter()
                .map(|&(machine, s)| ((machine, s.id.as_str()), (machine, s)))
                .collect();
            let mut held: Vec<_> = self
                .order
                .iter()
                .filter_map(|(machine, id)| current.remove(&(machine.as_str(), id.as_str())))
                .collect();
            held.extend(
                desired
                    .into_iter()
                    .filter(|&(machine, s)| current.remove(&(machine, s.id.as_str())).is_some()),
            );
            desired = held;
        }
        // remapping above must finish before these previous identities change.
        self.order.resize_with(desired.len(), Key::default);
        for ((machine, id), &(current, session)) in self.order.iter_mut().zip(&desired) {
            current.clone_into(machine);
            id.clone_from(&session.id);
        }
        desired
    }

    pub fn filtering(&self) -> bool {
        !self.query.trim().is_empty() || self.machine.is_some() || self.project.is_some()
    }

    /// The caller resolves the project label from its catalog, not from execution paths.
    pub fn matches(&self, (machine, s): Entry<'_>, project_label: &str) -> bool {
        if self.machine.as_deref().is_some_and(|key| key != machine)
            || self
                .project
                .as_deref()
                .is_some_and(|key| key != listing::project_key(s))
        {
            return false;
        }
        if self.query.trim().is_empty() {
            return true;
        }
        let query = self.query.to_lowercase();
        let title = s.display_title().to_lowercase();
        let machine = machine.to_lowercase();
        let project = project_label.to_lowercase();
        query.split_whitespace().all(|token| {
            title.contains(token) || machine.contains(token) || project.contains(token)
        })
    }
}

fn rank(mark: Mark) -> u8 {
    match mark {
        Mark::Approval | Mark::Question => 0,
        Mark::Running => 1,
        Mark::Unread | Mark::Failed => 2,
        Mark::Quiet => 3,
    }
}

fn recency(s: &SessionInfo) -> Option<ev_protocol::Time> {
    s.created
        .max(s.started)
        .max(s.ended.as_ref().map(|ended| ended.time))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> ev_protocol::Time {
        chrono::DateTime::from_timestamp(seconds, 0)
            .unwrap()
            .fixed_offset()
    }

    fn session(id: &str, created: Option<i64>) -> SessionInfo {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "cwd": "/work/not-a-project-label",
            "repo": "github.com/hidden/provenance",
            "title": id,
            "status": "idle",
            "created": created.map(at),
            "updated": at(1000),
        }))
        .unwrap()
    }

    fn ended(seconds: i64, status: &str) -> ev_client::Ended {
        ev_client::Ended {
            turn: String::new(),
            time: at(seconds),
            status: status.into(),
            error: String::new(),
        }
    }

    fn keys<'a>(entries: &[Entry<'a>]) -> Vec<(&'a str, &'a str)> {
        entries.iter().map(|&(m, s)| (m, s.id.as_str())).collect()
    }

    #[test]
    fn order_reuses_owned_buffers_and_overwrites_every_current_key() {
        let first = session("session-one", Some(1));
        let second = session("session-two", Some(2));
        let mut activity = Activity::default();
        activity.ordered(&[("machine-one", &first), ("machine-two", &second)], None);
        let storage = activity.order.as_ptr();
        let buffers: Vec<_> = activity
            .order
            .iter()
            .map(|(m, id)| (m.as_ptr(), id.as_ptr()))
            .collect();
        let a = session("a", Some(4));
        let b = session("b", Some(3));
        assert_eq!(
            keys(&activity.ordered(&[("x", &a), ("y", &b)], None)),
            [("x", "a"), ("y", "b")]
        );
        assert_eq!(
            activity.order,
            [("x".into(), "a".into()), ("y".into(), "b".into())]
        );
        assert_eq!(activity.order.as_ptr(), storage);
        assert_eq!(
            activity
                .order
                .iter()
                .map(|(m, id)| (m.as_ptr(), id.as_ptr()))
                .collect::<Vec<_>>(),
            buffers
        );
        activity.held = true;
        let replacement = session("a", Some(0));
        let c = session("c", Some(8));
        let ordered = activity.ordered(&[("z", &c), ("x", &replacement)], None);
        assert_eq!(keys(&ordered), [("x", "a"), ("z", "c")]);
        assert!(std::ptr::eq(ordered[0].1, &raw const replacement));
        activity.held = false;
        assert_eq!(keys(&activity.ordered(&[("z", &c)], None)), [("z", "c")]);
        assert_eq!(activity.order, [("z".into(), "c".into())]);
        assert_eq!(keys(&activity.ordered(&[], None)), [] as [(&str, &str); 0]);
        assert_eq!(activity.order, [] as [Key; 0]);
        assert_eq!(
            keys(&activity.ordered(&[("x", &a), ("z", &c)], None)),
            [("z", "c"), ("x", "a")]
        );
        assert_eq!(
            activity.order,
            [("z".into(), "c".into()), ("x".into(), "a".into())]
        );
    }

    #[test]
    fn tiers_put_waiting_before_running_before_unread_or_failed_before_quiet() {
        let mut approval = session("approval", Some(1));
        approval.status = ev_client::SESSION_APPROVAL.into();
        let mut question = session("question", Some(2));
        question.status = ev_client::SESSION_QUESTION.into();
        let mut running = session("running", Some(3));
        running.status = ev_client::SESSION_RUNNING.into();
        running.ended = Some(ended(100, "error"));
        let mut unread = session("unread", Some(4));
        unread.ended = Some(ended(200, "done"));
        let mut failed = session("failed", Some(5));
        failed.ended = Some(ended(150, "error"));
        let quiet = session("quiet", Some(900));
        let seen = Seen::new(at(0));
        let entries = [
            ("m", &quiet),
            ("m", &failed),
            ("m", &unread),
            ("m", &running),
            ("m", &approval),
            ("m", &question),
        ];
        assert_eq!(
            keys(&Activity::default().ordered(&entries, Some(&seen))),
            [
                ("m", "question"),
                ("m", "approval"),
                ("m", "running"),
                ("m", "unread"),
                ("m", "failed"),
                ("m", "quiet"),
            ]
        );
    }

    #[test]
    fn recency_preserves_optional_times_precision_and_equal_instant_offsets() {
        let times = [
            None,
            Some(at(-1)),
            Some(at(0)),
            Some(ev_protocol::Time::parse_from_rfc3339("1970-01-01T00:00:00.000000001Z").unwrap()),
            Some(
                ev_protocol::Time::parse_from_rfc3339("1970-01-01T01:00:00.000000001+01:00")
                    .unwrap(),
            ),
            Some(
                ev_protocol::Time::parse_from_rfc3339("1969-12-31T23:00:00.000000001-01:00")
                    .unwrap(),
            ),
        ];
        let mut s = session("times", None);
        for created in times {
            for started in times {
                for finished in times {
                    s.created = created;
                    s.started = started;
                    s.ended = finished.map(|time| ev_client::Ended {
                        time,
                        ..ended(0, "done")
                    });
                    let expected = created.into_iter().chain(started).chain(finished).max();
                    let representation = |time: ev_protocol::Time| {
                        (time.naive_utc(), time.offset().local_minus_utc())
                    };
                    assert_eq!(
                        recency(&s).map(representation),
                        expected.map(representation),
                        "created={created:?}, started={started:?}, ended={finished:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn recency_uses_the_latest_created_started_or_ended_time() {
        let mut created = session("created", Some(50));
        created.started = Some(at(2));
        created.ended = Some(ended(1, "done"));
        let mut started = session("started", Some(3));
        started.started = Some(at(40));
        started.ended = Some(ended(2, "done"));
        let mut finished = session("finished", Some(4));
        finished.started = Some(at(3));
        finished.ended = Some(ended(30, "done"));
        let missing = session("missing", None);
        let entries = [
            ("m", &missing),
            ("m", &finished),
            ("m", &started),
            ("m", &created),
        ];
        assert_eq!(
            keys(&Activity::default().ordered(&entries, None)),
            [
                ("m", "created"),
                ("m", "started"),
                ("m", "finished"),
                ("m", "missing"),
            ]
        );
    }

    #[test]
    fn metadata_updates_never_change_activity_order() {
        let mut old = session("old", Some(10));
        let mut new = session("new", Some(20));
        old.updated = at(9999);
        new.updated = at(1);
        let mut model = Activity::default();
        assert_eq!(
            keys(&model.ordered(&[("m", &old), ("m", &new)], None)),
            [("m", "new"), ("m", "old")]
        );
        old.updated = at(1);
        new.updated = at(9999);
        assert_eq!(
            keys(&model.ordered(&[("m", &new), ("m", &old)], None)),
            [("m", "new"), ("m", "old")]
        );
    }

    #[test]
    fn equal_activity_times_break_ties_by_machine_then_id() {
        let a = session("a", Some(10));
        let b = session("b", Some(10));
        let entries = [("z", &a), ("m", &b), ("m", &a)];
        let mut model = Activity::default();
        assert_eq!(
            keys(&model.ordered(&entries, None)),
            [("m", "a"), ("m", "b"), ("z", "a")]
        );
        assert_eq!(
            keys(&model.ordered(&[entries[2], entries[1], entries[0]], None)),
            [("m", "a"), ("m", "b"), ("z", "a")]
        );
    }

    #[test]
    fn held_order_remaps_current_references_appends_new_keys_and_drops_absent_keys() {
        let a = session("a", Some(30));
        let b = session("b", Some(20));
        let gone = session("gone", Some(10));
        let mut model = Activity::default();
        model.ordered(&[("m", &a), ("m", &b), ("m", &gone)], None);
        model.held = true;
        let mut current_a = a.clone();
        current_a.title = "new metadata".into();
        current_a.updated = at(9999);
        let mut current_b = b.clone();
        current_b.status = ev_client::SESSION_RUNNING.into();
        let new = session("new", Some(100));
        // the same id on another machine is a genuinely new identity.
        let entries = [
            ("other", &current_a),
            ("m", &new),
            ("m", &current_b),
            ("m", &current_a),
        ];
        let ordered = model.ordered(&entries, None);
        assert_eq!(
            keys(&ordered),
            [("m", "a"), ("m", "b"), ("m", "new"), ("other", "a")]
        );
        assert!(std::ptr::eq(ordered[0].1, &raw const current_a));
        assert!(std::ptr::eq(ordered[1].1, &raw const current_b));
        assert_eq!(ordered[0].1.title, "new metadata");
        assert_eq!(model.order.len(), 4);
    }

    #[test]
    fn releasing_hold_resumes_desired_activity_order() {
        let a = session("a", Some(20));
        let mut b = session("b", Some(10));
        let mut model = Activity::default();
        model.ordered(&[("m", &a), ("m", &b)], None);
        model.held = true;
        b.status = ev_client::SESSION_QUESTION.into();
        assert_eq!(
            keys(&model.ordered(&[("m", &b), ("m", &a)], None)),
            [("m", "a"), ("m", "b")]
        );
        model.held = false;
        assert_eq!(
            keys(&model.ordered(&[("m", &a), ("m", &b)], None)),
            [("m", "b"), ("m", "a")]
        );
    }

    #[test]
    fn query_matches_title_machine_and_project_label_tokens_with_and() {
        let mut s = session("raw title", None);
        s.meta = Some(
            serde_json::from_value(serde_json::json!({
                "title": {"text": "Visible TiTle"}
            }))
            .unwrap(),
        );
        let mut model = Activity {
            query: "  VISIBLE\nmac   SIDEBAR ".into(),
            ..Activity::default()
        };
        assert!(model.matches(("MacBook", &s), "Sidebar project"));
        model.query.push_str(" missing");
        assert!(!model.matches(("MacBook", &s), "Sidebar project"));
        for query in ["raw", "not-a-project-label", "hidden/provenance"] {
            model.query = query.into();
            assert!(!model.matches(("MacBook", &s), "Sidebar project"));
        }
        model.query = " \t\n ".into();
        assert!(model.matches(("MacBook", &s), "Sidebar project"));
    }

    #[test]
    fn query_machine_and_exact_project_key_filters_all_apply() {
        let mut s = session("sidebar", None);
        s.project_id = Some("p".into());
        let mut model = Activity {
            query: "sidebar".into(),
            machine: Some("mac".into()),
            project: Some(format!("{}p", listing::PROJECT_PREFIX)),
            ..Activity::default()
        };
        assert!(model.matches(("mac", &s), "Project"));
        assert!(!model.matches(("MAC", &s), "Project"));
        model.project = Some("p".into());
        assert!(!model.matches(("mac", &s), "Project"));
        model.project = Some(listing::GENERAL_KEY.into());
        assert!(!model.matches(("mac", &s), "Unassigned"));
        s.project_id = None;
        assert!(model.matches(("mac", &s), "Unassigned"));
        s.project_id = Some(String::new());
        assert!(model.matches(("mac", &s), "Unassigned"));
        model.query = "missing".into();
        assert!(!model.matches(("mac", &s), "Unassigned"));
    }
}
