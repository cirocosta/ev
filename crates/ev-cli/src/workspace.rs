//! Explicit executing-server catalog and workspace operations.
use crate::{Error, Result, app::App, args::Args};
use ev_protocol::{AttachRequest, GitSource, SourceMutation};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write as _, os::unix::fs::OpenOptionsExt as _};

fn required<'a>(args: &'a Args, name: &str) -> Result<&'a str> {
    let value = args.get(name);
    if value.is_empty() {
        return Err(Error::Usage(format!(
            "--{name} is required (use --remote local for this server)"
        )));
    }
    Ok(value)
}
fn revision(args: &Args, name: &str) -> Result<u64> {
    required(args, name)?
        .parse()
        .map_err(|_| Error::Usage(format!("--{name} must be an integer")))
}
fn print(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub fn sources(app: &App, input: &[String]) -> Result<()> {
    let args = Args::plain(
        input,
        &[
            "remote",
            "alias",
            "endpoint",
            "default-branch",
            "expected-revision",
        ],
        &[],
    )?;
    let client = app.connect(required(&args, "remote")?)?;
    let words: Vec<_> = args.words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["list"] => print(&client.git_sources()?),
        ["get", id] => print(&client.git_source(id)?),
        [action @ ("create" | "update"), id] => {
            let previous = if *action == "update" { Some(revision(&args, "expected-revision")?) } else { None };
            let source = GitSource { id: (*id).into(), revision: previous.map_or(Some(1), |n| n.checked_add(1)).ok_or_else(|| Error::Usage("revision overflow".into()))?, alias: required(&args, "alias")?.into(), endpoint: required(&args, "endpoint")?.into(), default_branch: required(&args, "default-branch")?.into() };
            let mutation = match previous { Some(expected_revision) => SourceMutation::Update { source, expected_revision }, None => SourceMutation::Create { source } };
            print(&client.mutate_git_source(&mutation)?)
        }
        ["remove", id] => print(&client.mutate_git_source(&SourceMutation::Remove { id: (*id).into(), expected_revision: revision(&args, "expected-revision")? })?),
        _ => Err(Error::Usage("git-sources list|get SOURCE|create SOURCE|update SOURCE|remove SOURCE --remote SERVER; create/update require --alias --endpoint --default-branch, update/remove require --expected-revision".into())),
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct SavedRequest {
    remote: String,
    session: String,
    request: AttachRequest,
}

pub fn workspace(app: &App, input: &[String]) -> Result<()> {
    let args = Args::plain(
        input,
        &[
            "remote",
            "source",
            "source-revision",
            "branch",
            "path",
            "operation",
        ],
        &[],
    )?;
    let remote = required(&args, "remote")?;
    let client = app.connect(remote)?;
    let words: Vec<_> = args.words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["inspect", session] => print(&client.workspace_inspect(session)?),
        ["operation", "get", session, op] => print(&client.volume_operation_get(session, op)?),
        ["operation", "cancel", session, op] => {
            client.claim(session)?;
            print(&client.volume_operation_cancel(session, op)
                .map_err(|e| operation_error(&e, session, op, remote))?)
        }
        ["operation", "retry", session, op] => {
            client.claim(session)?;
            print(&client.volume_operation_retry(session, op)
                .map_err(|e| operation_error(&e, session, op, remote))?)
        }
        ["attach", session] => {
            let operation = required(&args, "operation")?;
            let directory = app.paths.state.join("attachment-requests");
            fs::create_dir_all(&directory)?;
            if operation.len() > 128 || !operation.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                return Err(Error::Usage("--operation must be 1-128 ASCII letters, digits, hyphens or underscores".into()));
            }
            let path = directory.join(format!("{operation}.json"));
            let saved = if path.exists() {
                let saved: SavedRequest = serde_json::from_slice(&fs::read(&path)?)?;
                if saved.remote != remote || saved.session != *session || saved.request.operation != operation
                    || saved.request.source.id != required(&args, "source")?
                    || saved.request.source.revision != revision(&args, "source-revision")?
                    || saved.request.destination != required(&args, "path")?
                    || (!args.get("branch").is_empty() && saved.request.branch != args.get("branch")) {
                    return Err(Error::Usage("operation identity is already bound to a different request; inspect the recorded operation, do not replace it".into()));
                }
                saved
            } else {
                let source = client.git_source(required(&args, "source")?)?;
                if source.removed || source.source.revision != revision(&args, "source-revision")? { return Err(Error::Usage("source changed or removed; refresh git-sources before attachment".into())); }
                let branch = if args.get("branch").is_empty() { source.source.default_branch.clone() } else { args.get("branch").into() };
                let saved = SavedRequest { remote: remote.into(), session: (*session).into(), request: AttachRequest { operation: operation.into(), source: source.source, server: "local".into(), branch, destination: required(&args, "path")?.into() } };
                saved.request.validate().map_err(Error::Usage)?;
                let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
                file.write_all(&serde_json::to_vec(&saved)?)?;
                file.sync_all()?;
                fs::File::open(&directory)?.sync_all()?;
                saved
            };
            client.claim(session)?;
            match client.workspace_attach(session, &saved.request) {
                Ok(submission) => print(&submission),
                Err(error) => Err(Error::Message(format!("{error}; response loss does not prove failure. Request saved at {}. Observe: ev workspace operation get {session} {operation} --remote {remote}. Resend this identical attach command only; explicitly retry failed/pending work with workspace operation retry.", path.display()))),
            }
        }
        _ => Err(Error::Usage("workspace inspect SESSION | attach SESSION --operation ID --source SOURCE --source-revision N --path PATH [--branch BRANCH] | operation get|retry|cancel SESSION OP; all require --remote SERVER".into())),
    }
}

fn operation_error(
    error: &ev_client::Error,
    session: &str,
    operation: &str,
    remote: &str,
) -> Error {
    Error::Message(format!(
        "{error}; a lost response does not establish the outcome. Observe with: ev workspace operation get {session} {operation} --remote {remote}. Keep this operation identity; never replace it."
    ))
}
