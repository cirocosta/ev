//! The Details tab's Schedules section: what it lists, and what its
//! controls send.

use crate::common;

use std::sync::{Arc, Mutex};

use common::details_view::{node, wait_for};
use common::{Fixture, Rig};
use ev_desk::app::Setup;
use ev_live::{
    BoxFuture, DirectoryUpdate, Firehose, Params, RequestError, ScheduleAct, ScheduleControl,
    ScheduleStatus, SessionKey, Source,
};
use serde_json::json;

/// Serves the fixture's journal and one ticker, which a control changes.
struct Scheduled {
    inner: Fixture,
    acts: Arc<Mutex<Vec<ScheduleAct>>>,
}

impl Source for Scheduled {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        self.inner.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn schedules(
        &self,
        _: SessionKey,
        act: Option<ScheduleAct>,
    ) -> BoxFuture<'static, Result<Vec<ScheduleStatus>, RequestError>> {
        let mut acts = self.acts.lock().expect("acts");
        acts.extend(act);
        let paused = matches!(acts.last(), Some(act) if act.control == ScheduleControl::Pause);
        let row = json!({"id":"a".repeat(32),"kind":"ticker","instruction":"Check the rollout",
            "state":if paused { "paused" } else { "active" },
            "interval":{"interval":180,"next_due":null,"pending":null,"revision":4,"paused":paused},
            "next_run":(!paused).then_some(4_102_444_800_i64),"expires":4_102_448_400_i64});
        let rows = vec![serde_json::from_value(row).expect("a row")];
        Box::pin(async move { Ok(rows) })
    }
}

#[test]
fn a_ticker_is_listed_and_paused_from_details() {
    let journal = json!({"seq":1,"time":"2026-11-01T12:00:00Z","type":"session",
        "session":{"id":"fixture","cwd":"/w"}});
    let acts = Arc::new(Mutex::new(Vec::new()));
    let source = Scheduled {
        inner: Fixture::parse(&journal.to_string()),
        acts: acts.clone(),
    };
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.desk().show_details();
    rig.nudge();
    wait_for(&mut rig, "Check the rollout");
    let pause = node(&rig, "Pause").expect("a ticker can be paused");
    rig.click(pause.x + pause.w / 2.0, pause.y + pause.h / 2.0);
    wait_for(&mut rig, "Resume");
    let acts = acts.lock().expect("acts");
    assert_eq!(acts.len(), 1);
    assert_eq!((acts[0].id.len(), acts[0].revision), (32, 4));
}
