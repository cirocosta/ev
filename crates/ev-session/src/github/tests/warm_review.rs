use super::*;
use crate::github::tests::{Fixture, Reply, Request, World, home, run};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};

#[test]
fn loading_reports_unknown_continuation() {
    let page = render_first("o/r", None, true, false);
    assert_eq!(page["source"], "loading");
    assert_eq!(page.get("has_more"), Some(&Value::Null));
    assert_eq!(page.get("next"), Some(&Value::Null));
    assert!(page.get("paging").is_none());
}

fn lists(_: &mut World, request: &Request, _: &str) -> Reply {
    let rows = if request.path == "/repos/o/maximal/pulls" {
        (1..=30)
            .map(|number| json!({"id": number, "number": number, "title": "x".repeat(4100)}))
            .collect()
    } else {
        vec![json!({"id": 1, "number": 1})]
    };
    Reply::Json(200, Value::Array(rows))
}

#[test]
fn background_budget_reaches_cold_repositories_next_window() {
    let fixture = Fixture::start(lists);
    let home = home();
    let path = home.path().join(super::super::SETTINGS_FILE);
    std::fs::write(&path, json!({"api_url":fixture.url,"token":"fixture", "repositories":["o/a","o/b","o/c"], "warm_pull_requests_per_hour":3}).to_string()).unwrap();
    let service = Arc::new(Service::new(path, home.path().join("state")));
    run(async {
        service.warm_pull_pass().await;
        service.warm_pull_pass().await;
        assert_eq!(fixture.count("GET", "/repos/o/a/pulls"), 1);
        assert_eq!(fixture.count("GET", "/repos/o/b/pulls"), 1);
        assert_eq!(fixture.count("GET", "/repos/o/c/pulls"), 0);
        // advance only the monotonic timestamps used by the scheduler.
        {
            let mut warm = crate::lock(&service.warm);
            for (_, rate) in &mut warm.rates {
                // only A's attempt expires; B still occupies one background slot.
                rate.attempts[0] -= HOUR;
            }
            for slot in warm.slots.values_mut() {
                if let Some(snapshot) = &mut slot.snapshot {
                    snapshot.checked_at -= HOUR;
                }
            }
        }
        service.warm_pull_pass().await;
        assert_eq!(
            fixture.count("GET", "/repos/o/c/pulls"),
            1,
            "C must get a turn when budget reopens"
        );
    });
}

#[test]
fn refusing_an_attempt_does_not_age_a_checked_page() {
    let fixture = Fixture::start(lists);
    let home = home();
    let path = home.path().join(super::super::SETTINGS_FILE);
    std::fs::write(&path, json!({"api_url":fixture.url,"token":"fixture", "repositories":["o/a"], "warm_pull_requests_per_hour":1}).to_string()).unwrap();
    let service = Arc::new(Service::new(path, home.path().join("state")));
    run(async {
        service.warm_pull_pass().await;
        assert_eq!(fixture.count("GET", "/repos/o/a/pulls"), 0);
        let live = service.warm_pulls("o", "a", 1, true, None).await.unwrap();
        let refused = service.warm_pulls("o", "a", 1, true, None).await.unwrap();
        assert_eq!(fixture.count("GET", "/repos/o/a/pulls"), 1);
        assert_eq!(refused["source"], "warm");
        assert_eq!(refused["stale"], false);
        assert_eq!(refused["fetched_at"], live["fetched_at"]);
    });
}

static PROJECTION: Mutex<Option<(Sender<()>, Receiver<()>)>> = Mutex::new(None);

pub(super) fn hold_projection(repo: &str) {
    if repo == "o/maximal"
        && let Some((entered, release)) = crate::lock(&PROJECTION).take()
    {
        entered.send(()).unwrap();
        release.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn warm_hit_completes_while_another_repository_projects_a_maximal_page() {
    let fixture = Fixture::start(lists);
    let home = home();
    let path = home.path().join(super::super::SETTINGS_FILE);
    std::fs::write(
        &path,
        json!({"api_url":fixture.url,"token":"fixture", "repositories":["o/ready","o/maximal"]})
            .to_string(),
    )
    .unwrap();
    let service = Arc::new(Service::new(path, home.path().join("state")));
    run(async {
        service
            .warm_pulls("o", "ready", 1, false, None)
            .await
            .unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        *crate::lock(&PROJECTION) = Some((entered_tx, release_rx));
        let other = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.warm_pulls("o", "maximal", 1, true, None).await }
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let lock_available = service.warm.try_lock().is_ok();
        let hit = if lock_available {
            Some(
                service
                    .warm_pulls("o", "ready", 1, false, None)
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        release_tx.send(()).unwrap();
        let page = other.await.unwrap().unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 30);
        assert!(page.to_string().len() > 125_000);
        assert!(
            lock_available,
            "maximal projection holds the shared warm-cache lock"
        );
        assert_eq!(hit.unwrap()["source"], "warm");
        assert_eq!(fixture.count("GET", "/repos/o/ready/pulls"), 1);
    });
}
