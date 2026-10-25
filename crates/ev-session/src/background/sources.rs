//! Optional read-only GitHub and Jira workflow sources.
use super::{
    AtomicBool, Job, Ordering, Result, SessionError, Time, Value, WorkflowSources, clip,
    execution_id, json,
};
use serde::Deserialize;
use std::os::unix::process::CommandExt as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const SOURCE_BYTES: usize = 8 << 20;
const SOURCE_PAGES: usize = 100;
pub(super) struct NativeSources {
    pub environment: BTreeMap<String, String>,
}
impl WorkflowSources for NativeSources {
    fn poll(&self, job: &Job, cancel: &AtomicBool) -> Result<Vec<Value>> {
        let trigger = job.trigger.clone().unwrap_or_default();
        match trigger.kind.as_str() {
            "github" => self.github(&trigger.repository, cancel),
            "jira" => self.jira(&trigger.jql, cancel),
            _ => Err(SessionError::invalid(
                "unsupported external workflow source",
            )),
        }
    }
}
impl NativeSources {
    fn github(&self, repository: &str, cancel: &AtomicBool) -> Result<Vec<Value>> {
        let trigger = ev_store::routine::Trigger {
            kind: "github".into(),
            repository: repository.into(),
            ..Default::default()
        };
        trigger
            .check(&ev_store::routine::Schedule::default())
            .map_err(super::store_error)?;
        let until = Instant::now() + Duration::from_secs(30);
        let mut total = 0;
        let mut seen = BTreeSet::new();
        let mut sources = Vec::new();
        for page in 1..=SOURCE_PAGES {
            let endpoint = format!("repos/{repository}/pulls?state=all&per_page=100&page={page}");
            let data = command(
                &self.environment,
                &[
                    "api",
                    "--hostname",
                    "github.com",
                    "--method",
                    "GET",
                    &endpoint,
                ],
                until,
                cancel,
            )?;
            total += data.len();
            if total > SOURCE_BYTES {
                return Err(SessionError::invalid(
                    "GitHub poll exceeds 8 MiB; use a smaller repository",
                ));
            }
            let prs: Vec<PullRequest> = serde_json::from_slice(&data)
                .map_err(|_| SessionError::invalid("GitHub returned invalid pull requests"))?;
            let last = prs.len() < 100;
            for pr in prs {
                if pr.number <= 0 || !seen.insert(pr.number) {
                    return Err(SessionError::invalid(
                        "GitHub pagination repeated or omitted a pull request ID; retry the poll",
                    ));
                }
                sources.push(pr.source(repository)?);
            }
            if last {
                return Ok(sources);
            }
        }
        Err(SessionError::invalid(
            "GitHub pagination exceeds 100 pages; poll incomplete",
        ))
    }
    fn jira(&self, jql: &str, cancel: &AtomicBool) -> Result<Vec<Value>> {
        let value = |key: &str| self.environment.get(key).map_or("", String::as_str);
        let (host, email, token) = (
            value("JIRA_HOST"),
            value("JIRA_EMAIL"),
            value("JIRA_ACCESS_TOKEN"),
        );
        if host.is_empty() || email.is_empty() || token.is_empty() {
            return Err(SessionError::invalid(
                "jira polling requires JIRA_HOST, JIRA_EMAIL and JIRA_ACCESS_TOKEN on the server",
            ));
        }
        let host = jira_host(host)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| SessionError::unavailable("could not initialize Jira HTTPS client"))?;
            poll_jira(
                &client,
                &JiraCredentials {
                    host: &host,
                    email,
                    token,
                },
                jql,
                cancel,
            )
            .await
        })
    }
}
struct JiraCredentials<'a> {
    host: &'a str,
    email: &'a str,
    token: &'a str,
}
async fn poll_jira(
    client: &reqwest::Client,
    credentials: &JiraCredentials<'_>,
    jql: &str,
    cancel: &AtomicBool,
) -> Result<Vec<Value>> {
    let until = Instant::now() + Duration::from_secs(30);
    let mut next = String::new();
    let mut tokens = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut total = 0;
    let mut sources = Vec::new();
    for _ in 0..SOURCE_PAGES {
        let mut payload =
            json!({"jql":jql,"maxResults":100,"fields":["summary","description","updated"]});
        if !next.is_empty() {
            payload["nextPageToken"] = json!(next);
        }
        let (page, size) = jira_page(client, credentials, payload, until, cancel).await?;
        total += size;
        if total > SOURCE_BYTES {
            return Err(SessionError::invalid(
                "jira poll exceeds8 MiB; narrow the JQL",
            ));
        }
        for issue in page.issues {
            if issue.id.is_empty() || !seen.insert(issue.id.clone()) {
                return Err(SessionError::invalid(
                    "jira returned missing or duplicate issue IDs; poll incomplete",
                ));
            }
            sources.push(issue.source(credentials.host)?);
        }
        if page.last {
            return Ok(sources);
        }
        if page.next.is_empty() || !tokens.insert(page.next.clone()) {
            return Err(SessionError::invalid(
                "jira pagination has missing or repeated nextPageToken; poll incomplete",
            ));
        }
        next = page.next;
    }
    Err(SessionError::invalid(
        "jira pagination exceeds100 pages; narrow the JQL",
    ))
}
async fn jira_page(
    client: &reqwest::Client,
    credentials: &JiraCredentials<'_>,
    payload: Value,
    until: Instant,
    cancel: &AtomicBool,
) -> Result<(JiraPage, usize)> {
    if cancel.load(Ordering::Acquire) || Instant::now() >= until {
        return Err(SessionError::unavailable(
            "jira poll cancelled or timed out",
        ));
    }
    let request = client
        .post(format!("{}/rest/api/3/search/jql", credentials.host))
        .basic_auth(credentials.email, Some(credentials.token))
        .header("Accept", "application/json")
        .json(&payload)
        .timeout(until.saturating_duration_since(Instant::now()))
        .send();
    let mut response = tokio::select! {
        () = cancelled(cancel) => return Err(SessionError::unavailable("jira poll cancelled")),
        response = request => response.map_err(|_|SessionError::unavailable("jira search failed; check HTTPS connectivity and server credentials"))?,
    };
    if response.status().as_u16() != 200 {
        return Err(SessionError::unavailable(format!(
            "jira search returned HTTP {}; check credentials and JQL",
            response.status().as_u16()
        )));
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            ()=cancelled(cancel)=>return Err(SessionError::unavailable("jira poll cancelled")),
            chunk=response.chunk()=>chunk.map_err(|_|SessionError::unavailable("jira response could not be read"))?,
        };
        let Some(chunk) = chunk else {
            break;
        };
        if bytes.len() + chunk.len() > SOURCE_BYTES {
            return Err(SessionError::invalid("jira response exceeds 8 MiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let page = serde_json::from_slice(&bytes)
        .map_err(|_| SessionError::invalid("jira returned invalid search data"))?;
    Ok((page, bytes.len()))
}
async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
fn command(
    environment: &BTreeMap<String, String>,
    args: &[&str],
    until: Instant,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    let failure = || {
        SessionError::unavailable(
            "GitHub poll failed; install gh and authenticate with gh auth login --hostname github.com",
        )
    };
    // no working directory of its own: relative PATH entries are the server's.
    let child = Command::new(ev_tools::shell::program(
        "gh",
        std::path::Path::new(""),
        environment,
    ))
    .args(args)
    .env_clear()
    .envs(environment)
    .env("GH_PROMPT_DISABLED", "1")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .process_group(0)
    .spawn()
    .map_err(|_| failure())?;
    let group = rustix::process::Pid::from_child(&child);
    let mut process = PollProcess { child, group };
    let mut stdout = process.child.stdout.take().ok_or_else(failure)?;
    let flags = rustix::fs::fcntl_getfl(&stdout).map_err(|_| failure())?;
    rustix::fs::fcntl_setfl(&stdout, flags | rustix::fs::OFlags::NONBLOCK)
        .map_err(|_| failure())?;
    let mut bytes = Vec::new();
    loop {
        if cancel.load(Ordering::Acquire) || Instant::now() >= until {
            return Err(SessionError::unavailable(
                "GitHub poll cancelled or timed out",
            ));
        }
        read_available(&mut stdout, &mut bytes)?;
        if let Some(status) = process.child.try_wait().map_err(|_| failure())? {
            read_available(&mut stdout, &mut bytes)?;
            return if status.success() {
                Ok(bytes)
            } else {
                Err(failure())
            };
        }
        thread::sleep(Duration::from_millis(10));
    }
}
struct PollProcess {
    child: std::process::Child,
    group: rustix::process::Pid,
}
impl Drop for PollProcess {
    fn drop(&mut self) {
        // descendants can retain stdout after gh exits. Close their group on
        // every outcome; no blocking pipe-reader thread survives the poll.
        let _ = rustix::process::kill_process_group(self.group, rustix::process::Signal::KILL);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn read_available(stdout: &mut std::process::ChildStdout, bytes: &mut Vec<u8>) -> Result<()> {
    let mut buffer = [0; 8192];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => {
                if bytes.len() + count > SOURCE_BYTES {
                    return Err(SessionError::invalid("GitHub response exceeds 8 MiB"));
                }
                bytes.extend_from_slice(&buffer[..count]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => {
                return Err(SessionError::unavailable("GitHub output could not be read"));
            }
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Branch {
    sha: String,
    #[serde(rename = "ref")]
    reference: String,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct PullRequest {
    number: i64,
    title: String,
    // GitHub sends null for a pull request without a description.
    body: Option<String>,
    #[serde(rename = "html_url")]
    url: String,
    draft: bool,
    state: String,
    merged_at: Option<Time>,
    updated_at: Option<Time>,
    head: Branch,
    base: Branch,
}
impl PullRequest {
    fn source(&self, repository: &str) -> Result<Value> {
        // match the selected state of the original adapter; an updated timestamp
        // alone does not create an execution when the selected state is unchanged.
        let digest = json!({"Title":self.title,"Body":self.body.as_deref().unwrap_or_default(),"State":self.state,"HeadSHA":self.head.sha,"HeadRef":self.head.reference,"BaseSHA":self.base.sha,"BaseRef":self.base.reference,"Draft":self.draft,"Merged":self.merged_at.is_some()});
        Ok(
            json!({"kind":"github","id":format!("{repository}#{}",self.number),"version":execution_id(repository,&serde_json::to_string(&digest)?),"title":self.title,"url":self.url,"summary":clip(self.body.as_deref().unwrap_or_default(),16384),"time":self.updated_at}),
        )
    }
}
fn jira_host(raw: &str) -> Result<String> {
    let raw = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let url = reqwest::Url::parse(&raw).map_err(|_| {
        SessionError::invalid("JIRA_HOST must be an HTTPS host without path or credentials")
    })?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(SessionError::invalid(
            "JIRA_HOST must be an HTTPS host without path or credentials",
        ));
    }
    Ok(url.as_str().trim_end_matches('/').into())
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct JiraFields {
    summary: String,
    updated: String,
    description: Value,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct JiraIssue {
    id: String,
    key: String,
    fields: JiraFields,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct JiraPage {
    issues: Vec<JiraIssue>,
    #[serde(rename = "nextPageToken")]
    next: String,
    #[serde(rename = "isLast")]
    last: bool,
}
impl JiraIssue {
    fn source(&self, host: &str) -> Result<Value> {
        let updated = self
            .fields
            .updated
            .parse::<Time>()
            .or_else(|_| {
                chrono::DateTime::parse_from_str(&self.fields.updated, "%Y-%m-%dT%H:%M:%S%.f%z")
            })
            .map_err(|_| SessionError::invalid("jira returned invalid issue updated time"))?;
        let mut url =
            reqwest::Url::parse(host).map_err(|_| SessionError::invalid("invalid Jira host"))?;
        url.path_segments_mut()
            .map_err(|()| SessionError::invalid("invalid Jira host"))?
            .extend(["browse", &self.key]);
        Ok(
            json!({"kind":"jira","id":self.id,"version":self.fields.updated,"title":format!("{}: {}",self.key,self.fields.summary),"url":url.as_str(),"summary":clip(&self.fields.description.to_string(),16384),"time":updated}),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jira_host_rejects_credential_and_redirect_destinations() {
        assert_eq!(
            jira_host("team.atlassian.net").unwrap(),
            "https://team.atlassian.net"
        );
        for host in [
            "http://localhost",
            "https://user:secret@host",
            "https://host/path",
            "https://host/?key=secret",
            "https://host/#fragment",
        ] {
            assert!(jira_host(host).is_err());
        }
    }
    #[test]
    fn selected_github_state_ignores_timestamp_but_detects_branch_changes() {
        let mut pr:PullRequest=serde_json::from_value(json!({"number":1,"title":"T","body":"B","state":"open","head":{"sha":"a","ref":"task"},"base":{"sha":"b","ref":"main"},"updated_at":"2026-10-23T12:00:00Z"})).unwrap();
        let before = pr.source("o/r").unwrap();
        pr.updated_at = Some("2026-10-24T12:00:00Z".parse().unwrap());
        assert_eq!(before["version"], pr.source("o/r").unwrap()["version"]);
        pr.head.sha = "changed".into();
        assert_ne!(before["version"], pr.source("o/r").unwrap()["version"]);
    }
    #[test]
    fn a_pull_request_without_a_description_decodes() {
        let pr: PullRequest =
            serde_json::from_value(json!({"number":1,"title":"T","body":null,"state":"open"}))
                .unwrap();
        assert_eq!(pr.source("o/r").unwrap()["summary"], "");
    }
}

#[cfg(test)]
mod process_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    #[test]
    fn completed_poll_does_not_wait_for_descendant_held_stdout() {
        let root = std::env::temp_dir().join(format!("ev-poll-test-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("gh");
        std::fs::write(&script, b"#!/bin/sh\nsleep 20 &\nprintf '[]'\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let environment =
            BTreeMap::from([("PATH".into(), format!("{}:/usr/bin:/bin", root.display()))]);
        let start = Instant::now();
        assert_eq!(
            command(
                &environment,
                &[],
                Instant::now() + Duration::from_secs(2),
                &AtomicBool::new(false)
            )
            .unwrap(),
            b"[]"
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cancelled_poll_kills_owned_process_group_and_returns_promptly() {
        let root = std::env::temp_dir().join(format!("ev-poll-cancel-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("gh");
        std::fs::write(&script, b"#!/bin/sh\nsleep 20 &\nwait\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let environment =
            BTreeMap::from([("PATH".into(), format!("{}:/usr/bin:/bin", root.display()))]);
        let cancel = AtomicBool::new(false);
        let start = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(30));
                cancel.store(true, Ordering::Release);
            });
            assert!(
                command(
                    &environment,
                    &[],
                    Instant::now() + Duration::from_secs(2),
                    &cancel
                )
                .is_err()
            );
        });
        assert!(start.elapsed() < Duration::from_secs(1));
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod pagination_tests;
