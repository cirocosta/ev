use std::sync::atomic::AtomicBool;

use axum::{http::Method, response::Response};
use ev_store::routine::{Job, Schedule};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    api::{ServerError, decode, json_response},
};

pub(crate) fn dispatch(
    app: &App,
    method: &Method,
    path: &[&str],
    body: &[u8],
) -> Result<Response, ServerError> {
    match (method.as_str(), path) {
        ("GET", ["v1", "routines"]) => {
            let routines = app
                .jobs
                .list()?
                .iter()
                .map(|job| view(app, job))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json_response(json!({"routines":routines})))
        }
        ("POST", ["v1", "routines"]) => {
            let mut job: Job = decode(
                body,
                &[
                    "id", "name", "prompt", "schedule", "trigger", "cwd", "model", "effort",
                    "enabled",
                ],
            )?;
            job.repo = crate::files::repository(&job.cwd);
            let job = app.jobs.put(job, chrono::Utc::now().fixed_offset())?;
            app.background.wake();
            Ok(json_response(view(app, &job)?))
        }
        ("POST", ["v1", "routines", "delete"]) => {
            let request: RoutineRequest = decode(body, &["id"])?;
            app.jobs.delete(&request.id)?;
            app.background.wake();
            Ok(json_response(json!({})))
        }
        ("POST", ["v1", "routines", "run"]) => {
            let request: RoutineRequest = decode(body, &["id"])?;
            app.background
                .run_workflow(&request.id, &AtomicBool::new(false))?;
            app.background.wake();
            Ok(json_response(json!({})))
        }
        ("POST", ["v1", "routines", "preview"]) => {
            let request: PreviewRequest = decode(body, &["schedule"])?;
            let outcome = (|| -> Result<Value, ServerError> {
                request.schedule.check()?;
                let mut next = Vec::new();
                let mut after = chrono::Utc::now().fixed_offset();
                for _ in 0..5 {
                    let Ok(time) = request.schedule.next(after) else {
                        break;
                    };
                    next.push(time);
                    after = time;
                }
                Ok(json!({"describe":request.schedule.describe(),"next":next}))
            })();
            Ok(json_response(
                outcome.unwrap_or_else(|error| json!({"error":error.message})),
            ))
        }
        _ => Err(ServerError::not_found("unknown routine route")),
    }
}
fn view(app: &App, job: &Job) -> Result<Value, ServerError> {
    let mut value = serde_json::to_value(job).map_err(|e| ServerError::internal(e.to_string()))?;
    let scheduled = job
        .trigger
        .as_ref()
        .is_none_or(ev_store::routine::Trigger::scheduled);
    value["describe"] = json!(if scheduled {
        job.schedule.describe()
    } else {
        format!(
            "on {} change",
            job.trigger.as_ref().map_or("", |t| t.kind.as_str())
        )
    });
    let last = app.results.get("jobs", &job.id)?;
    if job.enabled && scheduled {
        let after = last.as_ref().map_or_else(
            || {
                job.activated
                    .unwrap_or_else(|| chrono::Utc::now().fixed_offset())
            },
            |last| last.time,
        );
        if let Ok(next) = job.schedule.next(after) {
            value["next"] = json!(next);
        }
    }
    if let Some(last) = last {
        value["last"] = json!({"time":last.time,"session":last.data.get("session").and_then(Value::as_str).unwrap_or_default(),"error":last.error});
    }
    Ok(value)
}
#[derive(Deserialize)]
struct RoutineRequest {
    id: String,
}
#[derive(Deserialize)]
struct PreviewRequest {
    schedule: Schedule,
}
