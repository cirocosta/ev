//! Derived audit decoration; session journals remain the source of session state.
use crate::{App, api::ServerError};
use axum::body::Bytes;
use ev_protocol::{Goal, Time};
use ev_store::routine::RunResult;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long one listing answers requests while its generations stand.
/// It bounds how long a change they miss, such as a journal another
/// process wrote, goes unlisted.
const MAX_AGE: Duration = Duration::from_secs(60);
/// How long after a turn ends its verdict shows as checking.
const CHECKING: chrono::Duration = chrono::Duration::minutes(10);

/// The last listing's body and tag, derived from the sessions and kept
/// while nothing it shows changed, so an unchanged poll costs no
/// session locks, encoding, or hashing.
#[derive(Default)]
pub(crate) struct Cache(Mutex<Option<Listed>>);
struct Listed {
    key: Key,
    until: Instant,
    body: Bytes,
    tag: String,
}
/// What a listing shows besides the time: changes move one of these.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    sessions: u64,
    results: u64,
    decisions: bool,
}

/// The listing's JSON body and its strong tag.
pub(crate) fn listing(app: &App) -> Result<(Bytes, String), ServerError> {
    let decisions = app
        .providers
        .effective()
        .is_ok_and(|config| config.defaults.decisions.enabled);
    // read before listing: a change after this moves the key again.
    let key = Key {
        sessions: app.sessions.listing_generation(),
        results: app
            .results
            .version()
            .map_err(|e| ServerError::internal(e.to_string()))?,
        decisions,
    };
    // one listing at a time; the others wait for it and reuse it.
    let mut listed = app
        .listing
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(listed) = listed
        .as_ref()
        .filter(|listed| listed.key == key && Instant::now() < listed.until)
    {
        return Ok((listed.body.clone(), listed.tag.clone()));
    }
    let (infos, until) = sessions(app, decisions)?;
    // encode the summaries as they are: a `Value` of them all would copy
    // every one first.
    let mut body = serde_json::to_vec(&infos).map_err(|e| ServerError::internal(e.to_string()))?;
    body.push(b'\n');
    let tag = format!("\"{:x}\"", Sha256::digest(&body));
    let body = Bytes::from(body);
    *listed = Some(Listed {
        key,
        until,
        body: body.clone(),
        tag: tag.clone(),
    });
    Ok((body, tag))
}
/// The decorated summaries, and when the same sessions could list
/// differently by time alone.
pub(crate) fn sessions(app: &App, enabled: bool) -> Result<(Vec<Value>, Instant), ServerError> {
    let started = Instant::now();
    let now = chrono::Utc::now().fixed_offset();
    let mut infos = app.sessions.list()?;
    let mut until = started + MAX_AGE;
    if let Some(due) = app.repositories.decorate(&mut infos) {
        until = until.min(due);
    }
    let infos = infos
        .into_iter()
        .map(|mut info| {
            let id = info["id"].as_str().unwrap_or_default();
            let result = app.results.get("jev", id).ok().flatten();
            if let Some(verdict) = verdict(&info, result.as_ref(), enabled, now) {
                info["jev"] = verdict;
            }
            if let Some(ended) = info["ended"]["time"]
                .as_str()
                .and_then(|time| Time::parse_from_rfc3339(time).ok())
                && let Ok(left) = (ended + CHECKING - now).to_std()
            {
                // a checking verdict lapses then.
                until = until.min(started + left);
            }
            info
        })
        .collect();
    Ok((infos, until))
}
pub(crate) fn verdict(
    info: &Value,
    result: Option<&RunResult>,
    enabled: bool,
    now: Time,
) -> Option<Value> {
    let ended = info.get("ended")?;
    let turn = ended["turn"].as_str()?;
    let checking = || json!({"turn":turn,"ended":ended["time"],"verdict":"checking"});
    if let Some(goal) = info
        .get("goal")
        .and_then(|goal| serde_json::from_value::<Goal>(goal.clone()).ok())
    {
        if let Some(last) = goal.last().filter(|last| last.turn == turn) {
            return serde_json::to_value(last).ok();
        }
        if goal.status == "auditing" {
            return Some(checking());
        }
        if goal.status == "working" {
            return None;
        }
    }
    if info["status"] != "idle" || info["parent"].is_object() || ended["status"] != "done" {
        return None;
    }
    if let Some(last) = result
        .and_then(|result| result.data["verdicts"].as_array())
        .and_then(|verdicts| verdicts.last())
        .filter(|last| last["turn"] == turn)
    {
        return Some(last.clone());
    }
    if !enabled || turn.is_empty() {
        return None;
    }
    if let Some(result) = result.filter(|result| result.marker == turn && !result.error.is_empty())
    {
        return Some(
            json!({"turn":turn,"ended":ended["time"],"verdict":"unavailable","reason":result.error,"time":result.time}),
        );
    }
    let time = ended["time"]
        .as_str()
        .and_then(|time| Time::parse_from_rfc3339(time).ok())?;
    (now.signed_duration_since(time) <= CHECKING).then(checking)
}
#[cfg(all(test, feature = "perf"))]
mod perf;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shows_pending_failure_and_durable_verdict_without_requiring_current_policy() {
        let now = chrono::Utc::now().fixed_offset();
        let info =
            json!({"id":"s","status":"idle","ended":{"turn":"t","status":"done","time":now}});
        assert_eq!(
            verdict(&info, None, true, now).unwrap()["verdict"],
            "checking"
        );
        assert!(verdict(&info, None, false, now).is_none());
        assert!(verdict(&info, None, true, now + chrono::Duration::minutes(11)).is_none());
        let mut result = RunResult {
            marker: "t".into(),
            time: now,
            error: "provider unavailable".into(),
            ..RunResult::default()
        };
        assert_eq!(
            verdict(&info, Some(&result), true, now).unwrap()["verdict"],
            "unavailable"
        );
        result.data = json!({"verdicts":[{"turn":"t","verdict":"verified"}]});
        assert_eq!(
            verdict(&info, Some(&result), false, now).unwrap()["verdict"],
            "verified"
        );
        let mut child = info.clone();
        child["parent"] = json!({"session":"p"});
        assert!(verdict(&child, Some(&result), true, now).is_none());
        let mut goal = info;
        goal["goal"] = json!({"status":"working"});
        assert!(verdict(&goal, Some(&result), true, now).is_none());
        goal["goal"]["status"] = json!("auditing");
        assert_eq!(
            verdict(&goal, Some(&result), false, now).unwrap()["verdict"],
            "checking"
        );
    }
}
