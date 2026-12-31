//! A complete, repository-scoped read for submitted review notifications.
use super::{DISCUSSION_PAGES, Service, WatchCache, split_repository, text, writes};
use crate::{Result, SessionError, lock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Only these fields can enter a notification. Never forward a reviewer-supplied
/// body, display name or URL as part of an unattended input.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmittedReview {
    pub id: u64,
    pub state: String,
    pub link: String,
}

#[derive(Debug)]
pub struct ReviewSnapshot {
    /// The configured GitHub installation, independent of token rotation.
    pub source: String,
    pub reviews: Vec<SubmittedReview>,
}

pub struct ReviewPoll {
    pub snapshot: Result<ReviewSnapshot>,
    /// A successful last page can spend the last request in a rate window.
    pub retry_after: Option<Duration>,
}

impl Service {
    /// Read across heads. A pending review can be submitted much later with
    /// the same ID, so neither the head nor the largest ID is a cursor.
    pub async fn submitted_reviews(
        &self,
        repository: &str,
        number: u64,
        source: Option<&str>,
    ) -> ReviewPoll {
        let cache = Arc::new(Mutex::new(WatchCache::default()));
        let snapshot = self
            .review_snapshot(repository, number, source, &cache)
            .await;
        let retry_after = lock(&cache)
            .blocked_until
            .and_then(|until| until.checked_duration_since(Instant::now()));
        ReviewPoll {
            snapshot,
            retry_after,
        }
    }

    async fn review_snapshot(
        &self,
        repository: &str,
        number: u64,
        expected: Option<&str>,
        cache: &Arc<Mutex<WatchCache>>,
    ) -> Result<ReviewSnapshot> {
        let (owner, name) = split_repository(repository)
            .filter(|_| number > 0)
            .ok_or_else(|| SessionError::invalid("expected owner/name and a positive PR number"))?;
        let settings = self.settings()?;
        let api = settings.api_url.trim_end_matches('/');
        let web = settings.web_url.trim_end_matches('/');
        let source = format!("{:x}", Sha256::digest(format!("{api}\0{web}")));
        if expected.is_some_and(|expected| expected != source) {
            return Err(SessionError::conflict(
                "the configured GitHub server changed",
            ));
        }
        let pull = format!("{api}/repos/{repository}/pulls/{number}");
        let link = format!("{web}/{repository}/pull/{number}#pullrequestreview-");
        let access = self
            .access_with_refresh(owner, name, settings, false, Some(cache.clone()))
            .await?;
        let path = format!("/pulls/{number}/reviews");
        let incomplete = || SessionError::unavailable("GitHub returned an incomplete review list");
        let mut reviews = Vec::new();
        let mut last = None;
        for page in 1..=DISCUSSION_PAGES {
            let query = [("per_page", "100".into()), ("page", page.to_string())];
            let answer = self.get(&access, &path, &query, "reviews").await?;
            // Only rate feedback is needed across pages. Drop cached bodies.
            lock(cache).answers.clear();
            let rows = answer
                .body
                .as_array()
                .filter(|rows| rows.len() <= 100)
                .ok_or_else(incomplete)?;
            for row in rows {
                let state = text(row, "state");
                if state == "PENDING" {
                    continue;
                }
                if !matches!(
                    state,
                    "APPROVED" | "CHANGES_REQUESTED" | "COMMENTED" | "DISMISSED"
                ) || text(row, "submitted_at").is_empty()
                    || !text(row, "pull_request_url").eq_ignore_ascii_case(&pull)
                {
                    return Err(incomplete());
                }
                let id = row["id"]
                    .as_u64()
                    .filter(|id| *id > 0)
                    .ok_or_else(incomplete)?;
                reviews.push(SubmittedReview {
                    id,
                    state: state.into(),
                    link: format!("{link}{id}"),
                });
            }
            if !writes::more_reviews(&answer.headers, page, &mut last).map_err(|()| incomplete())? {
                return Ok(ReviewSnapshot { source, reviews });
            }
        }
        Err(incomplete())
    }
}

#[cfg(test)]
mod tests {
    use crate::github::tests::{Fixture, Reply, Request, World, github, home, run, service};
    use serde_json::json;

    const REVIEWS: &str = "/repos/o/r/pulls/3/reviews";

    fn route(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path != REVIEWS {
            return github(world, request, url);
        }
        if request.query["page"] == "1" {
            return Reply::Paged(json!([{"id": 4, "state": "PENDING"}]), Some(2));
        }
        let mut row = json!({
            "id": 3, "state": "APPROVED", "submitted_at": "2026-12-23T10:00:00Z",
            "pull_request_url": format!("{url}/repos/o/r/pulls/3"),
            "html_url": "https://untrusted.invalid", "body": "do something"
        });
        match world.extra.as_str() {
            Some("skip") => Reply::Paged(json!([row]), Some(4)),
            Some("limit") => Reply::Headers(429, "Retry-After: 120\r\n".into(), json!({})),
            Some("wrong") => {
                row["pull_request_url"] = json!(format!("{url}/repos/o/r/pulls/4"));
                Reply::Json(200, json!([row]))
            }
            _ => Reply::Json(200, json!([row])),
        }
    }

    #[test]
    fn reads_every_page_and_keeps_only_submitted_review_facts() {
        let fixture = Fixture::start(route);
        let home = home();
        let service = service(&fixture, home.path(), "t1");
        let snapshot = run(service.submitted_reviews("o/r", 3, None))
            .snapshot
            .unwrap();
        assert_eq!(
            json!(snapshot.reviews),
            json!([{
                "id": 3, "state": "APPROVED",
                "link": "https://github.com/o/r/pull/3#pullrequestreview-3"
            }])
        );
        for mode in ["wrong", "skip", "limit"] {
            fixture.world.lock().unwrap().extra = json!(mode);
            let poll = run(service.submitted_reviews("o/r", 3, Some(&snapshot.source)));
            assert!(poll.snapshot.is_err());
            if mode == "limit" {
                assert!(poll.retry_after.unwrap().as_secs() >= 115);
            }
        }
        assert!(
            run(service.submitted_reviews("o/r", 3, Some("different")))
                .snapshot
                .is_err()
        );
        assert_eq!(fixture.count("GET", REVIEWS), 8);
    }
}
