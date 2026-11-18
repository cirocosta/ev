//! The Archives library through the hub: which sessions are records, in
//! what order, what the search keeps, and that a closed library builds
//! nothing.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    ArchiveLine, ArchiveSnap, ArchiveState, BoxFuture, Config, DirectoryUpdate, Extra, Hub,
    SessionKey, SessionStatus, Source, Summary, Wakes,
};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

/// Lists the sessions it was given, and again with one more closed
/// session when `later` is notified.
struct Listed(Vec<Summary>, Arc<tokio::sync::Notify>);

impl Source for Listed {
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
        let mut sessions = self.0.clone();
        let later = Arc::clone(&self.1);
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: sessions.clone(),
                })
                .await;
            tokio::select! {
                () = cancel.cancelled() => {}
                () = later.notified() => {
                    sessions.push(session("more", "closed later", SessionStatus::Closed, 9));
                    let _ = out
                        .send(DirectoryUpdate::Listing {
                            machine: "alpha".into(),
                            sessions,
                        })
                        .await;
                    cancel.cancelled().await;
                }
            }
        })
    }
}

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

fn reviewed(mut s: Summary, text: &str, labels: &[&str], repo: &str) -> Summary {
    s.extra = Some(Arc::new(Extra {
        archive: Some(Arc::new(ArchiveLine {
            reviewed: true,
            summary: text.into(),
            labels: labels.iter().map(|l| Arc::<str>::from(*l)).collect(),
            repo: repo.into(),
            ..ArchiveLine::default()
        })),
        ..Extra::default()
    }));
    s
}

fn child_of(mut s: Summary, parent: &str) -> Summary {
    s.parent = Some(SessionKey::new("alpha", parent));
    s
}

fn rig(sessions: Vec<Summary>) -> (Hub, mpsc::Receiver<()>) {
    let (hub, woken, _) = rig_with_later(sessions);
    (hub, woken)
}

fn rig_with_later(sessions: Vec<Summary>) -> (Hub, mpsc::Receiver<()>, Arc<tokio::sync::Notify>) {
    let (wake, woken) = mpsc::channel();
    let later = Arc::new(tokio::sync::Notify::new());
    let hub = Hub::new(
        Arc::new(Listed(sessions, Arc::clone(&later))) as Arc<dyn Source>,
        Wakes::new(move || {
            let _ = wake.send(());
        }),
        Config {
            workers: 2,
            shutdown_grace: Duration::from_millis(200),
            ..Config::default()
        },
    );
    (hub, woken, later)
}

/// Waits, woken by the slot, until `done` holds of the snapshot.
fn until(
    hub: &Hub,
    woken: &mpsc::Receiver<()>,
    what: &str,
    done: impl Fn(&ArchiveSnap) -> bool,
) -> Arc<ArchiveSnap> {
    let slot = hub.archives();
    slot.watch(true);
    loop {
        let snap = slot.load();
        if done(&snap) {
            return snap;
        }
        woken
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("never: {what}"));
        hub.wakes().take();
    }
}

fn ids(snap: &ArchiveSnap) -> Vec<String> {
    snap.rows
        .iter()
        .map(|r| r.summary.key.id.to_string())
        .collect()
}

#[test]
fn records_are_closed_reviewed_or_owned_by_a_closed_session_and_newest_first() {
    let (hub, woken) = rig(vec![
        session("open", "still going", SessionStatus::Idle, 900),
        session("old", "closed long ago", SessionStatus::Closed, 100),
        session("new", "closed lately", SessionStatus::Closed, 500),
        reviewed(
            session("kept", "reviewed", SessionStatus::Idle, 300),
            "x",
            &[],
            "",
        ),
        child_of(session("sub", "delegated", SessionStatus::Idle, 700), "old"),
        session("free", "idle and alone", SessionStatus::Idle, 800),
    ]);
    hub.set_archives(true, "");
    let snap = until(&hub, &woken, "the records", |s| s.total == 4);
    assert_eq!(ids(&snap), ["sub", "new", "kept", "old"]);
    assert_eq!(snap.total, 4);
    assert_eq!(snap.rows[2].state(), ArchiveState::Reviewed);
    assert_eq!(snap.rows[1].state(), ArchiveState::NotReviewed);
    assert_eq!(snap.position(&SessionKey::new("alpha", "kept")), Some(2));
    assert_eq!(snap.position(&SessionKey::new("alpha", "open")), None);
}

#[test]
fn the_search_matches_title_summary_label_machine_and_repository() {
    let (hub, woken) = rig(vec![
        reviewed(
            session("a", "Fix retries", SessionStatus::Closed, 3),
            "Requests are idempotent",
            &["reliability"],
            "github.com/acme/billing",
        ),
        session("b", "Write docs", SessionStatus::Closed, 2),
    ]);
    hub.set_archives(true, "");
    let mut before = until(&hub, &woken, "all", |s| s.rows.len() == 2);
    for (query, want) in [
        ("RETRIES", vec!["a"]),
        ("idempotent", vec!["a"]),
        ("reliab", vec!["a"]),
        ("acme billing", vec!["a"]),
        ("alpha", vec!["a", "b"]),
        ("docs retries", vec![]),
    ] {
        hub.set_archives(true, query);
        let snap = until(&hub, &woken, query, |s| &*s.query == query);
        assert_eq!(ids(&snap), want, "{query}");
        assert_eq!(snap.total, 2, "the total ignores the search");
        assert_eq!(snap.prev, before.built);
        assert!(snap.built > before.built);
        if ids(&before) == want {
            assert!(snap.changed.is_none(), "{query}: the same results");
            assert!(
                Arc::ptr_eq(&snap.rows, &before.rows),
                "{query}: shared rows"
            );
        }
        for (at, record) in snap.rows.iter().enumerate() {
            assert_eq!(snap.position(&record.summary.key), Some(at));
        }
        before = snap;
    }
}

#[test]
fn a_closed_library_builds_nothing_and_drops_what_it_held() {
    let (hub, woken, later) = rig_with_later(vec![session("a", "x", SessionStatus::Closed, 1)]);
    hub.set_archives(true, "");
    until(&hub, &woken, "open", |s| s.rows.len() == 1);
    hub.set_archives(false, "");
    let snap = until(&hub, &woken, "closed", |s| s.rows.is_empty());
    assert_eq!(snap.total, 0);
    let generation = hub.archives().generation();
    // the directory changes while the library is closed: once it shows
    // the new session, the library still built nothing
    let directory = hub.directory();
    directory.watch(true);
    later.notify_one();
    while directory.load().total < 2 {
        woken
            .recv_timeout(Duration::from_secs(10))
            .expect("the listing");
        hub.wakes().take();
    }
    assert_eq!(hub.archives().generation(), generation);
    // opened again, it lists both
    hub.set_archives(true, "");
    until(&hub, &woken, "reopened", |s| s.rows.len() == 2);
}

/// The summary the directory makes of a listing entry.
fn listed(extra: &serde_json::Value) -> Summary {
    let mut info = serde_json::json!({
        "id": "s1", "cwd": "/tmp", "status": "closed", "updated": "2026-01-01T00:00:00Z",
    });
    info.as_object_mut()
        .expect("an object")
        .extend(extra.as_object().expect("an object").clone());
    let info = serde_json::from_value(info).expect("a listing entry");
    Summary::from_info(
        &Arc::from("alpha"),
        &info,
        &mut ev_live::Interner::default(),
    )
}

fn record(summary: Summary) -> ev_live::ArchiveRecord {
    ev_live::ArchiveRecord {
        summary: Arc::new(summary),
        offline: false,
    }
}

#[test]
fn the_listing_says_how_far_an_archive_got() {
    let bare = record(listed(&serde_json::json!({})));
    assert!(
        bare.summary.extra.is_none(),
        "a bare closed session adds nothing"
    );
    assert_eq!(bare.state(), ArchiveState::NotReviewed);
    assert!(bare.reviewable());

    let workspace = serde_json::json!({"workspace": {"kind": "managed"}});
    let review = serde_json::json!({"review": {"summary": "done", "labels": ["a"]}});
    let mut pending = workspace.as_object().expect("object").clone();
    pending.extend(review.as_object().expect("object").clone());
    pending.insert("archive".into(), serde_json::json!({"complete": false}));
    let pending = record(listed(&pending.into()));
    assert_eq!(pending.state(), ArchiveState::CleanupPending);
    assert!(pending.reviewable(), "finish archive cleanup");

    let mut done = review.as_object().expect("object").clone();
    done.insert("archive".into(), serde_json::json!({"complete": true}));
    let done = record(listed(&done.into()));
    assert_eq!(done.state(), ArchiveState::Reviewed);
    assert!(!done.reviewable());
    let line = done.line().expect("a line");
    assert_eq!((&*line.summary, line.labels.len()), ("done", 1));

    let kept = record(listed(
        &serde_json::json!({"archive": {"complete": true, "keep_workspace": true}}),
    ));
    assert!(
        !kept.reviewable(),
        "an older archive that kept its workspace"
    );
}

#[test]
fn a_new_snapshot_names_the_one_region_that_changed() {
    let (hub, woken, later) = rig_with_later(vec![
        session("a", "first", SessionStatus::Closed, 5),
        session("b", "second", SessionStatus::Closed, 4),
    ]);
    hub.set_archives(true, "");
    let before = until(&hub, &woken, "two records", |s| s.rows.len() == 2);
    // a record that closes later and is newer sorts first: nothing else moves
    later.notify_one();
    let after = until(&hub, &woken, "three records", |s| s.rows.len() == 3);
    assert_eq!(after.prev, before.built, "relative to the snapshot before");
    assert_eq!(after.changed, Some((0..0, 0..1)));
    // the same rows, another search: the region is the rows that left
    hub.set_archives(true, "first");
    let narrowed = until(&hub, &woken, "one record", |s| s.rows.len() == 1);
    assert_eq!(narrowed.prev, after.built);
    assert_eq!(narrowed.changed, Some((0..3, 0..1)));
    assert_eq!(ids(&narrowed), ["a"]);
}
