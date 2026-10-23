use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{App, api::ServerError};

#[derive(Default)]
pub(crate) struct Cache(Mutex<Option<(Instant, Value)>>);
impl Cache {
    pub fn report(&self, app: &App) -> Result<Value, ServerError> {
        let mut cache = self
            .0
            .lock()
            .map_err(|_| ServerError::internal("machine report owner failed"))?;
        if let Some((at, report)) = &*cache
            && at.elapsed() < Duration::from_secs(2)
        {
            return Ok(report.clone());
        }
        let infos = app.sessions.list()?;
        let loaded = app.sessions.loaded_shells();
        let mut sessions = Vec::new();
        for info in &infos {
            let Some(id) = info["id"].as_str() else {
                continue;
            };
            let Some(shells) = loaded.get(id) else {
                continue;
            };
            sessions.push(json!({"id":id,"title":info["title"],"cwd":info["cwd"],"status":info["status"],"shells":shells}));
        }
        let mut projects = BTreeMap::<String, (usize, usize)>::new();
        for info in &infos {
            let Some(cwd) = info["cwd"].as_str().filter(|cwd| !cwd.is_empty()) else {
                continue;
            };
            let counts = projects.entry(cwd.into()).or_default();
            counts.0 += 1;
            counts.1 += usize::from(info["status"] == "running");
        }
        let runtime = tokio::runtime::Handle::current();
        let projects = std::thread::scope(|scope| {
            let runtime = &runtime;
            let tasks: Vec<_> = projects
                .into_iter()
                .take(16)
                .map(|(cwd, (sessions, running))| {
                    scope.spawn(move || {
                        let _entered = runtime.enter();
                        let mut report = json!({"dir":cwd,"sessions":sessions,"running":running});
                        match git(&cwd) {
                            Ok(git) => report["git"] = git,
                            Err(error) => report["error"] = json!(error.to_string()),
                        }
                        report
                    })
                })
                .collect();
            tasks
                .into_iter()
                .filter_map(|task| task.join().ok())
                .collect::<Vec<_>>()
        });
        let report =
            json!({"time":chrono::Utc::now().to_rfc3339(),"sessions":sessions,"projects":projects});
        *cache = Some((Instant::now(), report.clone()));
        Ok(report)
    }
}
fn git(cwd: &str) -> Result<Value, ServerError> {
    let bytes = crate::files::git(
        cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
        ],
    )?;
    let mut report = json!({"branch":"","dirty":0});
    let mut dirty = 0;
    let mut records = bytes.split(|b| *b == 0);
    while let Some(record) = records.next() {
        let text = String::from_utf8_lossy(record);
        if let Some(head) = text.strip_prefix("# branch.head ") {
            report["branch"] = json!(head);
        } else if let Some(upstream) = text.strip_prefix("# branch.upstream ") {
            report["upstream"] = json!(upstream);
        } else if let Some(counts) = text.strip_prefix("# branch.ab ") {
            let mut counts = counts.split_whitespace();
            report["ahead"] = json!(
                counts
                    .next()
                    .and_then(|n| n.trim_start_matches('+').parse::<u64>().ok())
                    .unwrap_or(0)
            );
            report["behind"] = json!(
                counts
                    .next()
                    .and_then(|n| n.trim_start_matches('-').parse::<u64>().ok())
                    .unwrap_or(0)
            );
        } else if !record.is_empty() && !record.starts_with(b"#") {
            dirty += 1;
            if record.starts_with(b"2 ") {
                let _ = records.next();
            }
        }
    }
    report["dirty"] = json!(dirty);
    Ok(report)
}
