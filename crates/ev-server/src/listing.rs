//! Derived audit decoration; session journals remain the source of session state.
use crate::{App, api::ServerError};
use ev_protocol::{Goal, Time};
use ev_store::routine::RunResult;
use serde_json::{Value, json};

pub(crate) fn sessions(app: &App) -> Result<Vec<Value>, ServerError> {
    let enabled = app
        .providers
        .effective()
        .is_ok_and(|config| config.defaults.decisions.enabled);
    let now = chrono::Utc::now().fixed_offset();
    let mut infos = app.sessions.list()?;
    app.repositories.decorate(&mut infos);
    app.sessions.associate_legacy_projects(&mut infos)?;
    infos
        .into_iter()
        .map(|mut info| {
            let id = info["id"].as_str().unwrap_or_default();
            let result = app.results.get("jev", id).ok().flatten();
            if let Some(verdict) = verdict(&info, result.as_ref(), enabled, now) {
                info["jev"] = verdict;
            }
            Ok(info)
        })
        .collect()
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
    (now.signed_duration_since(time) <= chrono::Duration::minutes(10)).then(checking)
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
