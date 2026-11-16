//! a fixed missing-key conversation, with no live events or sleeping waits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_desk::{
    app::{Desk, Setup},
    staged::Staged,
    staged_feed::ID,
};
use ev_live::{BoxFuture, DirectoryUpdate, Firehose, Params, Source, Status};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{Rig, calm, events::Journal, listed, wakes::Notifications};

fn setup(compact: bool, tokens: bool) -> (Setup, Arc<Firehose>) {
    let mut journal = Journal::new(json!({}));
    let mut end = json!({"status": "error", "error": "no key", "reason": "credentials",
        "connection": "work-enterprise-connection-with-a-long-name"});
    if tokens {
        end["usage"] = json!({"input_tokens": 100, "output_tokens": 7});
    }
    if compact {
        journal.push(
            0,
            "input",
            json!({"id": "i", "mode": "queue", "compact": true}),
        );
        journal.push(0, "turn.start", json!({"id": "t"}));
        journal.push(
            0,
            "discard",
            json!({"input": "i", "reason": "compaction requested"}),
        );
        end["id"] = json!("t");
        journal.push(125, "turn.end", end);
    } else {
        journal.turn(1, (0, 125), "deploy", "", end);
    }
    let events = journal
        .text()
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let row = listed::summary(ID, None, 1_792_324_800_000);
    let key = row.key.clone();
    let source = Staged::new(
        vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: vec![row],
        }],
        HashMap::from([(ID.to_owned(), events)]),
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = Arc::new(|| 1_792_324_800_000);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    firehose.pause_live();
    (setup, firehose)
}

pub fn rig(compact: bool, tokens: bool) -> Rig {
    let (setup, firehose) = setup(compact, tokens);
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    finish(&mut rig, &notifications);
    rig
}

pub fn finish(rig: &mut Rig, notifications: &Notifications) {
    notifications.until(rig, "the missing-key fixture is ready", ready);
    rig.desk().focus_feed();
    // consume the last catalog publish before any frame is measured.
    rig.nudge();
}

pub fn ready(desk: &mut Desk) -> bool {
    rows_ready(desk) && desk.hub().projects().generation() == 1 && !desk.hub().projects_asking()
}

fn rows_ready(desk: &mut Desk) -> bool {
    !desk.sidebar().is_empty()
        && desk.feed().is_some_and(|f| {
            matches!(f.snapshot().status, Status::Live)
                && f.view().layout().is_some_and(|l| {
                    !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                })
        })
}

struct HeldCatalog {
    source: Arc<dyn Source>,
    held: Mutex<Option<oneshot::Receiver<()>>>,
    entered: std::sync::mpsc::Sender<Arc<str>>,
}

impl Source for HeldCatalog {
    fn follow(
        &self,
        session: ev_live::SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        self.source.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.source.watch(cancel, out)
    }

    fn work_projects(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Vec<ev_live::WorkProject>, ev_live::RequestError>> {
        let answer = self.source.work_projects(Arc::clone(&machine));
        let held = self
            .held
            .lock()
            .expect("catalog gate")
            .take()
            .expect("one alpha catalog ask");
        self.entered.send(machine).expect("catalog observer");
        Box::pin(async move {
            let _ = held.await;
            answer.await
        })
    }
}

/// the identical fixture with alpha's default catalog refusal held back.
pub fn held_catalog() -> (Rig, oneshot::Sender<()>, Notifications) {
    let (mut setup, firehose) = setup(false, false);
    let (release, held) = oneshot::channel();
    let (sent, entered) = std::sync::mpsc::channel();
    setup.source = Arc::new(HeldCatalog {
        source: setup.source,
        held: Mutex::new(Some(held)),
        entered: sent,
    });
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    notifications.until(&mut rig, "live rows while the catalog is held", rows_ready);
    assert_eq!(
        &*entered
            .recv_timeout(Duration::from_secs(20))
            .expect("catalog entered"),
        "alpha"
    );
    assert_eq!(rig.desk().hub().projects().generation(), 0);
    assert!(rig.desk().hub().projects_asking());
    (rig, release, notifications)
}

/// publish the refusal without pumping: finish must consume that publish.
pub fn publish_catalog(rig: &mut Rig, release: oneshot::Sender<()>) {
    let projects = rig.desk().hub().projects();
    assert_eq!(projects.generation(), 0);
    release.send(()).expect("alpha is waiting");
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("publication waiter")
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), projects.changed(0))
                .await
                .expect("alpha published");
        });
    assert_eq!(projects.generation(), 1);
    assert!(
        projects
            .load()
            .failed()
            .iter()
            .any(|(m, _)| &**m == "alpha")
    );
}
