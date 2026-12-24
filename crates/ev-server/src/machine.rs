use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{App, error::ServerError};

#[derive(Default)]
pub(crate) struct Cache(Mutex<Option<(Instant, Value)>>);
impl Cache {
    pub fn report(&self, app: &App) -> Result<Value, ServerError> {
        let mut cache = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, report)) = &*cache
            && at.elapsed() < Duration::from_secs(2)
        {
            return Ok(report.clone());
        }
        let started = Instant::now();
        // read in place: an owned listing copies every summary.
        let infos = app.sessions.list_legacy_shared()?;
        let loaded = app.sessions.loaded_shells();
        let groups = loaded
            .values()
            .flatten()
            // an exited shell's group id may name another group by now.
            .filter(|shell| shell.running)
            .map(|shell| shell.pid)
            .filter(|pid| *pid != 0)
            .collect::<BTreeSet<_>>();
        let sampled = crate::procs::snapshot(&groups);
        let (usage, problem) = match sampled {
            Ok(usage) => (usage, None),
            Err(error) => (BTreeMap::new(), Some(error.to_string())),
        };
        let mut sessions = Vec::new();
        for info in &infos {
            let Some(id) = info["id"].as_str() else {
                continue;
            };
            let Some(shells) = loaded.get(id) else {
                continue;
            };
            let shells=shells.iter().map(|shell|{
                let metrics=usage.get(&shell.pid).copied().unwrap_or_default();
                json!({"id":shell.id,"command":command_line(&shell.command),"pid":shell.pid,"running":shell.running,"exit_code":shell.exit_code,"started":shell.started,"processes":metrics.processes,"cpu_ms":metrics.cpu_ms,"rss":metrics.rss})
            }).collect::<Vec<_>>();
            sessions.push(json!({"id":id,"title":info["title"],"cwd":info["cwd"],"status":info["status"],"shells":shells}));
        }
        let projects = projects(infos.iter().map(|info| &**info));
        let timeout = Duration::from_secs(2).saturating_sub(started.elapsed());
        let runtime = tokio::runtime::Handle::current();
        let projects = std::thread::scope(|scope| {
            let runtime = &runtime;
            let tasks: Vec<_> = projects
                .into_iter()
                .take(16)
                .map(|(cwd, sessions, running)| {
                    scope.spawn(move || {
                        let _entered = runtime.enter();
                        let mut report = json!({"dir":cwd,"sessions":sessions,"running":running});
                        match git(&cwd, timeout) {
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
        let mut report =
            json!({"time":chrono::Utc::now().to_rfc3339(),"sessions":sessions,"projects":projects});
        if let Some(problem) = problem {
            report["process_error"] = json!(problem);
        }
        *cache = Some((Instant::now(), report.clone()));
        Ok(report)
    }
}
fn git(cwd: &str, timeout: Duration) -> Result<Value, ServerError> {
    let bytes = crate::files::git_with_timeout(
        cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
        ],
        timeout,
    )?;
    Ok(parse_status(&bytes))
}
fn parse_status(bytes: &[u8]) -> Value {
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
    report
}

fn command_line(command: &str) -> &str {
    &command[..command.floor_char_boundary(200)]
}
fn projects<'a>(infos: impl Iterator<Item = &'a Value>) -> Vec<(String, usize, usize)> {
    let mut projects = Vec::<(String, usize, usize)>::new();
    let mut positions = HashMap::new();
    for info in infos {
        let Some(cwd) = info["cwd"].as_str().filter(|cwd| !cwd.is_empty()) else {
            continue;
        };
        let index = if let Some(index) = positions.get(cwd) {
            *index
        } else {
            if projects.len() == 16 {
                continue;
            }
            let index = projects.len();
            positions.insert(cwd, index);
            projects.push((cwd.into(), 0, 0));
            index
        };
        projects[index].1 += 1;
        projects[index].2 += usize::from(matches!(
            info["status"].as_str(),
            Some("running" | "approval" | "question")
        ));
    }
    projects
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_recent_projects_and_counts_waiting_sessions() {
        let mut infos = (0..20)
            .map(|index| json!({"cwd":format!("/{:02}",20-index),"status":"idle"}))
            .collect::<Vec<_>>();
        infos.push(json!({"cwd":"/20","status":"approval"}));
        infos.push(json!({"cwd":"/19","status":"question"}));
        let result = projects(infos.iter());
        assert_eq!(result.len(), 16);
        assert_eq!(result[0], ("/20".into(), 2, 1));
        assert_eq!(result[1], ("/19".into(), 2, 1));
        assert!(result.iter().all(|(path, _, _)| path != "/01"));
        assert!(command_line(&"é".repeat(101)).len() <= 200);
    }
    #[test]
    fn parses_git_rename_as_one_path_and_keeps_branch_counters() {
        let report = parse_status(b"# branch.head topic\0# branch.upstream origin/topic\0# branch.ab +3 -2\x002 R. moved name\0old name\x001 .M changed\0? untracked\0");
        assert_eq!(
            report,
            json!({"branch":"topic","upstream":"origin/topic","ahead":3,"behind":2,"dirty":3})
        );
    }
}
