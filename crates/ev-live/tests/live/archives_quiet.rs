//! An open library does not rebuild for a directory that moved without
//! changing an archived record: a live session that ticks must cost the
//! window no snapshot and no frame.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    BoxFuture, Config, DirectoryUpdate, Hub, SessionKey, SessionStatus, Source, Summary, Wakes,
};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

fn session(id: &str, title: &str, status: SessionStatus, updated: i64) -> Summary {
    Summary {
        key: SessionKey::new("alpha", id),
        title: title.into(),
        status,
        updated_ms: updated,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    }
}

/// Lists a closed session and a live one whose `updated` moves with
/// each step the test takes, and a closed one more at the last step.
struct Ticking(Arc<tokio::sync::Notify>, Arc<std::sync::atomic::AtomicU32>);

impl Source for Ticking {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let step = Arc::clone(&self.0);
        let at = Arc::clone(&self.1);
        Box::pin(async move {
            loop {
                let n = at.load(std::sync::atomic::Ordering::SeqCst);
                let mut sessions = vec![
                    session(
                        "live",
                        "still going",
                        SessionStatus::Running,
                        1000 + i64::from(n),
                    ),
                    session("done", "closed long ago", SessionStatus::Closed, 100),
                ];
                if n >= 100 {
                    sessions.push(session("late", "closed lately", SessionStatus::Closed, 500));
                }
                if out
                    .send(DirectoryUpdate::Listing {
                        machine: "alpha".into(),
                        sessions,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = step.notified() => {}
                }
            }
        })
    }
}

#[test]
fn a_live_session_that_ticks_builds_no_archive_snapshot() {
    let (wake, woken) = mpsc::channel();
    let step = Arc::new(tokio::sync::Notify::new());
    let at = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let hub = Hub::new(
        Arc::new(Ticking(Arc::clone(&step), Arc::clone(&at))) as Arc<dyn Source>,
        Wakes::new(move || {
            let _ = wake.send(());
        }),
        Config {
            workers: 2,
            shutdown_grace: Duration::from_millis(200),
            publish_interval: Duration::from_millis(1),
            ..Config::default()
        },
    );
    let slot = hub.archives();
    slot.watch(true);
    hub.directory().watch(true);
    hub.set_archives(true, "");
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        while !done() {
            woken
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("never: {what}"));
            hub.wakes().take();
        }
    };
    wait("the first records", &|| slot.load().total == 1);
    let first = slot.load().built;
    // lists collected so far: the task may have looked at an empty
    // directory before the listing came, so the count is taken here
    let collected = hub.archive_lists_built();
    // the live session ticks: every tick is a directory generation
    for n in 1..=30 {
        let seen = hub.directory().generation();
        at.store(n, std::sync::atomic::Ordering::SeqCst);
        step.notify_one();
        while hub.directory().generation() == seen {
            woken.recv_timeout(Duration::from_secs(10)).expect("a tick");
            hub.wakes().take();
        }
    }
    // nothing was built either: the ticks collected no list at all
    assert_eq!(
        hub.archive_lists_built(),
        collected,
        "the ticks collected no list at all"
    );
    // an archived record arrives: its snapshot is the next one built
    at.store(100, std::sync::atomic::Ordering::SeqCst);
    step.notify_one();
    wait("the late record", &|| slot.load().total == 2);
    assert_eq!(
        slot.load().built,
        first + 1,
        "the ticks of a live session built no snapshot"
    );
    // the late record is collected at least once (how many directory
    // generations its listing spans is not what this test claims)
    assert!(
        hub.archive_lists_built() > collected,
        "a changed record collects a list"
    );
}
