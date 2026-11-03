use super::{Candidate, PublicReport, check_cancel, validate_url};
use crate::{Result, SessionError};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// All commands target the fixed public ev repository and use explicit host state.
pub struct GitHub {
    directory: PathBuf,
    environment: BTreeMap<String, String>,
    command: PathBuf,
}
impl GitHub {
    pub fn new(directory: PathBuf, environment: BTreeMap<String, String>) -> Self {
        Self {
            directory,
            environment,
            command: "gh".into(),
        }
    }
    #[cfg(test)]
    #[must_use]
    pub fn with_command(mut self, command: PathBuf) -> Self {
        self.command = command;
        self
    }
    pub fn candidates(&self, summary: &str, cancel: &AtomicBool) -> Result<Vec<Candidate>> {
        let query = format!(
            "q=repo:cirocosta/ev is:issue {}",
            serde_json::to_string(summary)?
        );
        let value = self.api(
            &[
                "--method",
                "GET",
                "search/issues",
                "-f",
                &query,
                "-f",
                "per_page=10",
            ],
            None,
            cancel,
        )?;
        if value["incomplete_results"].as_bool() != Some(false) {
            return Err(SessionError::unavailable(
                "GitHub issue search was incomplete",
            ));
        }
        let items = value["items"]
            .as_array()
            .ok_or_else(|| SessionError::invalid("GitHub returned unreadable issue search"))?;
        if items.len() > 10 {
            return Err(SessionError::invalid(
                "GitHub issue search exceeded its bound",
            ));
        }
        items
            .iter()
            .map(|item| {
                let url = item["html_url"].as_str().unwrap_or_default();
                validate_url(url)?;
                let number = item["number"]
                    .as_u64()
                    .filter(|number| *number > 0)
                    .ok_or_else(|| SessionError::invalid("GitHub issue has no valid number"))?;
                Ok(Candidate {
                    number,
                    title: clip(item["title"].as_str().unwrap_or_default(), 200),
                    body: clip(item["body"].as_str().unwrap_or_default(), 2000),
                })
            })
            .collect()
    }
    pub fn find(&self, id: &str, cancel: &AtomicBool) -> Result<Option<String>> {
        if !crate::valid_id(id) {
            return Err(SessionError::invalid("invalid bug report identity"));
        }
        let marker = format!("<!-- ev-report:{id} -->");
        for page in 1..=40 {
            let page = format!("page={page}");
            let value = self.api(
                &[
                    "--method",
                    "GET",
                    "repos/cirocosta/ev/issues",
                    "-f",
                    "state=all",
                    "-f",
                    "per_page=50",
                    "-f",
                    &page,
                ],
                None,
                cancel,
            )?;
            let issues = value
                .as_array()
                .ok_or_else(|| SessionError::invalid("GitHub returned unreadable issues"))?;
            if issues.len() > 50 {
                return Err(SessionError::invalid(
                    "GitHub issue page exceeded its bound",
                ));
            }
            for issue in issues {
                if !issue.is_object() {
                    return Err(SessionError::invalid("GitHub returned a malformed issue"));
                }
                if issue.get("pull_request").is_none()
                    && issue["body"]
                        .as_str()
                        .is_some_and(|body| body.contains(&marker))
                {
                    let url = issue["html_url"].as_str().unwrap_or_default();
                    validate_url(url)?;
                    return Ok(Some(url.into()));
                }
            }
            if issues.len() < 50 {
                return Ok(None);
            }
        }
        Err(SessionError::unavailable(
            "GitHub issue listing exceeded its reconciliation limit",
        ))
    }
    pub fn publish(&self, report: &PublicReport, cancel: &AtomicBool) -> Result<String> {
        if !crate::valid_id(&report.id)
            || !report
                .body
                .contains(&format!("<!-- ev-report:{} -->", report.id))
            || report.title.is_empty()
            || report.title.len() > 150
            || report.body.len() > 16 << 10
        {
            return Err(SessionError::invalid(
                "public bug issue needs bounded text and its report marker",
            ));
        }
        let input = json!({"title":report.title,"body":report.body});
        let value = self.api(
            &["--method", "POST", "repos/cirocosta/ev/issues"],
            Some(&input),
            cancel,
        )?;
        let url = value["html_url"].as_str().unwrap_or_default();
        validate_url(url)?;
        Ok(url.into())
    }
    fn api(&self, args: &[&str], input: Option<&Value>, cancel: &AtomicBool) -> Result<Value> {
        check_cancel(cancel)?;
        ev_store::fs::private_dir(&self.directory)
            .map_err(crate::memory::store_error_dirty_invalid)?;
        let temporary = input.map(|_| {
            self.directory
                .join(format!(".ev-bug-{}.json", crate::new_id()))
        });
        let _cleanup = Cleanup(temporary.clone());
        if let (Some(value), Some(path)) = (input, temporary.as_ref()) {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            file.write_all(&serde_json::to_vec(value)?)?;
        }
        let mut arguments = vec![
            self.command.to_string_lossy().into_owned(),
            "api".into(),
            "--hostname".into(),
            "github.com".into(),
        ];
        arguments.extend(args.iter().map(|arg| (*arg).to_owned()));
        if let Some(path) = &temporary {
            // gh runs in the directory, so a relative directory would
            // otherwise be applied twice.
            let name = path.file_name().unwrap_or(path.as_os_str());
            arguments.extend(["--input".into(), name.to_string_lossy().into_owned()]);
        }
        let command = format!(
            "{} 2>/dev/null",
            arguments
                .iter()
                .map(|arg| quote(arg))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let manager = ev_tools::shell::Manager::new(self.environment.clone());
        let until = Instant::now() + Duration::from_secs(20);
        let mut observation = manager
            .run(&command, &self.directory, Duration::ZERO, cancel)
            .map_err(|_| request_error())?;
        let mut output = String::new();
        loop {
            if observation.truncated || output.len() + observation.output.len() > 8 << 20 {
                return Err(SessionError::unavailable(
                    "GitHub response exceeded its output bound",
                ));
            }
            output.push_str(&observation.output);
            if !observation.running {
                if observation.exit_code != Some(0) {
                    return Err(request_error());
                }
                break;
            }
            if cancel.load(std::sync::atomic::Ordering::Acquire) || Instant::now() >= until {
                return Err(SessionError::unavailable(
                    "GitHub request cancelled or timed out; its mutation outcome may be unknown",
                ));
            }
            observation = manager
                .poll(&observation.id, Duration::from_millis(10), cancel)
                .map_err(|_| request_error())?;
        }
        serde_json::from_str(&output)
            .map_err(|_| SessionError::invalid("GitHub returned unreadable JSON"))
    }
}
fn request_error() -> SessionError {
    SessionError::unavailable(
        "GitHub request failed; check gh authentication on the executing server",
    )
}
fn quote(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}
fn clip(text: &str, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].into()
}
struct Cleanup(Option<PathBuf>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}
#[cfg(test)]
pub(super) fn fixture_command(directory: &std::path::Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = directory.join("fake-gh");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}
