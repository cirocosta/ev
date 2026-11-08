//! Session routes: creation, the session, its events and commands, and
//! workspace and skill files.
use std::sync::Arc;

use ev_protocol::command::{Accepted, Command, Configure};
use ev_protocol::{Change, MetaChange, Parent, Settings};
use ev_session::Session;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ServerError;
use crate::routes::{Call, Pending, Reply, bytes_response, done, json_response, tagged_response};

/// The session a route names, loaded. Handlers that act through the
/// manager load it too, so an unknown id answers 404 before the body is
/// decoded.
fn session(call: &Call) -> Result<Arc<Session>, ServerError> {
    Ok(call.app.sessions.get(call.param(0))?)
}
/// The session a file route names, once its workspace is there.
fn workspace(call: &Call) -> Result<Arc<Session>, ServerError> {
    let session = session(call)?;
    session.verify_workspace()?;
    Ok(session)
}

pub(crate) fn list(call: &Call) -> Reply {
    let (body, tag) = crate::listing::listing(&call.app)?;
    tagged_response(body, &tag, &call.headers)
}

pub(crate) fn create(call: &Call) -> Reply {
    let app = &call.app;
    let request: Create = call.decode(&[
        "id",
        "cwd",
        "general",
        "project_id",
        "env",
        "provider",
        "model",
        "effort",
        "permissions",
        "parent",
    ])?;
    let mut settings = app.providers.defaults()?;
    let catalog = app.providers.catalog()?;
    select_model(&mut settings, &catalog, &request.provider, &request.model)?;
    if !request.effort.is_empty() {
        settings.effort = request.effort;
    }
    if !request.permissions.is_empty() {
        settings.permissions = request.permissions;
    }
    if !matches!(settings.permissions.as_str(), "ask" | "full-access") {
        return Err(ServerError::invalid(
            "permissions must be full-access or ask",
        ));
    }
    let cwd = if request.cwd.is_empty() {
        app.config.cwd.to_string_lossy().into_owned()
    } else {
        expand_home(&request.cwd)?
    };
    let environment = environment(app, request.env);
    let session = if request.general {
        if !request.cwd.is_empty() || request.parent.is_some() {
            return Err(ServerError::invalid(
                "general sessions cannot specify cwd or parent",
            ));
        }
        app.sessions.create_general_in_project(
            &request.id,
            environment,
            settings,
            request.project_id.as_deref(),
        )?
    } else if let Some(project_id) = request.project_id.as_deref() {
        if request.parent.is_some() {
            return Err(ServerError::invalid(
                "a child inherits its project association",
            ));
        }
        app.sessions
            .create_in_project(&request.id, &cwd, environment, &settings, project_id)?
    } else {
        app.sessions
            .create(&request.id, &cwd, environment, settings, request.parent)?
    };
    Ok(json_response(session.info()))
}

/// The environment of a new session: the one a trusted caller supplies,
/// else the server's. A network caller cannot set one.
fn environment(app: &crate::App, supplied: Vec<String>) -> Vec<String> {
    if app.trusted && !supplied.is_empty() {
        supplied
    } else {
        std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()
    }
}

pub(crate) fn events(call: Call) -> Pending {
    Box::pin(async move {
        let after = call.after()?;
        let id = call.params.into_iter().next().unwrap_or_default();
        crate::stream::events(call.app, id, after).await
    })
}

/// The session's row of the listing; it never loads the session.
pub(crate) fn show(call: &Call) -> Reply {
    let id = call.param(0);
    if !ev_session::valid_id(id) {
        return Err(ServerError::invalid(
            "session ids are 32 lowercase hex characters",
        ));
    }
    let (body, tag) = crate::listing::row(&call.app, id)?;
    tagged_response(body, &tag, &call.headers)
}

/// Runs one command on the session. The session resolves first, so an
/// unknown one answers 404 before the body is decoded; the answer's `seq`
/// is read after the command, from the session that ran it, so it is at
/// or after every record the command appended.
pub(crate) fn command(call: &Call) -> Reply {
    let session = session(call)?;
    let command: Command = serde_json::from_slice(&call.body)
        .map_err(|e| ServerError::invalid(format!("invalid command: {e}")))?;
    let client = call.client.as_str();
    match command {
        Command::Claim(_) => session.claim(client)?,
        Command::Input(input) => session.submit(client, input.into())?,
        Command::Discard(discard) => session.discard(client, &discard.input)?,
        Command::Interrupt(interrupt) => session.interrupt(client, &interrupt.expect.turn)?,
        Command::Decide(decision) => session.decide(client, decision.into())?,
        Command::Answer(answer) => session.answer(client, answer.into())?,
        Command::Configure(change) => configure(call, &session, change)?,
        Command::Meta(meta) => {
            let change = MetaChange {
                title: meta.title,
                description: meta.description,
                client: client.to_owned(),
            };
            let expected = meta.expect.as_ref().map(|expect| &expect.title);
            session.set_meta_if_title(client, change, expected)?;
        }
        Command::Planning(planning) => session.planning(client, planning.enabled)?,
        Command::GoalSet(goal) => {
            if goal.id.is_empty() {
                return Err(ServerError::invalid(
                    "a goal needs the id the client chose, so a repeat starts no second goal",
                ));
            }
            session.goal(client, goal_change("set", &goal)?)?;
        }
        Command::GoalEdit(goal) => session.goal(client, goal_change("edit", &goal)?)?,
        Command::GoalPause(_) => session.goal(client, json!({"action":"pause"}))?,
        Command::GoalResume(_) => session.goal(client, json!({"action":"resume"}))?,
        Command::GoalClear(_) => session.goal(client, json!({"action":"clear"}))?,
        Command::Project(project) => {
            // the manager decides under the lock of the session it loads,
            // which an unload in between can make another than `session`.
            let (ack, seq) =
                call.app
                    .sessions
                    .associate_project(call.param(0), client, project.into())?;
            return Ok(json_response(json!(Accepted {
                seq,
                project: Some(ack),
            })));
        }
        Command::Voice(voice) => session.record_voice(client, encode(&voice)?)?,
    }
    Ok(json_response(json!(Accepted {
        seq: session.last_seq(),
        project: None,
    })))
}
fn goal_change(action: &str, fields: &impl serde::Serialize) -> Result<Value, ServerError> {
    let mut change = encode(fields)?;
    change["action"] = json!(action);
    Ok(change)
}
fn encode(fields: &impl serde::Serialize) -> Result<Value, ServerError> {
    serde_json::to_value(fields).map_err(|e| ServerError::internal(e.to_string()))
}
fn configure(call: &Call, session: &Session, change: Configure) -> Result<(), ServerError> {
    let mut change = Change {
        provider: change.provider,
        model: change.model,
        effort: change.effort,
    };
    if !change.provider.is_empty() {
        let mut settings = Settings::default();
        select_model(
            &mut settings,
            &call.app.providers.catalog()?,
            &change.provider,
            &change.model,
        )?;
        change.model = settings.model;
    }
    session.configure(&call.client, change)?;
    Ok(())
}
pub(crate) fn close(call: &Call) -> Reply {
    session(call)?;
    let request: Close = if call.body.is_empty() {
        Close::default()
    } else {
        call.decode(&["keep_workspace", "force", "review"])?
    };
    let sessions = &call.app.sessions;
    if let Some(review) = request.review {
        sessions.archive_reviewed(call.param(0), &call.client, review, request.force)?;
    } else {
        sessions.archive(
            call.param(0),
            &call.client,
            request.keep_workspace,
            request.force,
        )?;
    }
    Ok(done())
}
/// Confirms cleanup of an archived session's workspace, as archive decided.
pub(crate) fn confirm_archive_cleanup(call: &Call) -> Reply {
    session(call)?;
    call.app.sessions.confirm_archive_cleanup(call.param(0))?;
    Ok(done())
}
/// Deleting is idempotent: a retry finds no session and succeeds.
pub(crate) fn delete(call: &Call) -> Reply {
    let id = call.param(0);
    call.app.sessions.delete(id)?;
    remove_companion(&call.app, id);
    Ok(done())
}
pub(crate) fn fork(call: &Call) -> Reply {
    session(call)?;
    let request: Fork = call.decode(&["id", "seq"])?;
    Ok(json_response(
        call.app
            .sessions
            .fork(call.param(0), &request.id, request.seq)?
            .info(),
    ))
}
pub(crate) fn label(call: &Call) -> Reply {
    session(call)?;
    Ok(json_response(call.app.background.refresh_label(
        call.param(0),
        &std::sync::atomic::AtomicBool::new(false),
    )?))
}
pub(crate) fn verdicts(call: &Call) -> Reply {
    session(call)?;
    Ok(json_response(
        json!({"verdicts":call.app.background.verdicts(call.param(0))?}),
    ))
}
pub(crate) fn changes(call: &Call) -> Reply {
    Ok(json_response(session(call)?.changes()?))
}

pub(crate) fn read_file(call: &Call) -> Reply {
    let session = workspace(call)?;
    Ok(json_response(crate::files::read_session(
        &session,
        call.query("path"),
    )?))
}
pub(crate) fn save_file(call: &Call) -> Reply {
    let session = workspace(call)?;
    let request: Value = call.decode(&["path", "content", "version", "git_head"])?;
    Ok(json_response(session.save_file(&call.client, request)?))
}
pub(crate) fn list_files(call: &Call) -> Reply {
    let session = workspace(call)?;
    Ok(json_response(crate::files::list(
        &session.cwd(),
        call.query("path"),
    )?))
}
pub(crate) fn file_status(call: &Call) -> Reply {
    let session = workspace(call)?;
    Ok(json_response(crate::files::status(
        &session.cwd(),
        call.query("path"),
    )?))
}
pub(crate) fn all_files(call: &Call) -> Reply {
    Ok(json_response(crate::files::all(&workspace(call)?.cwd())?))
}
pub(crate) fn image(call: &Call) -> Reply {
    let session = workspace(call)?;
    let (data, mime) = crate::files::image(&session.cwd(), call.query("path"))?;
    Ok(bytes_response(data, mime, "no-store"))
}
pub(crate) fn put_blob(call: &Call) -> Reply {
    Ok(json_response(session(call)?.put_blob(&call.body)?))
}
pub(crate) fn blob(call: &Call) -> Reply {
    let data = session(call)?.blob(call.param(1))?;
    let mime = crate::files::image_type(&data).unwrap_or("application/octet-stream");
    Ok(bytes_response(
        data,
        mime,
        "private, max-age=31536000, immutable",
    ))
}

/// The session and directory of an installed skill a route names.
fn skill(call: &Call) -> Result<(Arc<Session>, String), ServerError> {
    let session = workspace(call)?;
    let skill = call.query("skill");
    if skill.is_empty() {
        return Err(ServerError::invalid(
            "skill is required; provide the installed skill location",
        ));
    }
    let root = session.skill_root(skill)?;
    Ok((session, root))
}
pub(crate) fn read_skill_file(call: &Call) -> Reply {
    let (_, root) = skill(call)?;
    Ok(json_response(crate::files::read(
        &root,
        call.query("path"),
    )?))
}
pub(crate) fn save_skill_file(call: &Call) -> Reply {
    let (session, _) = skill(call)?;
    let request: Value = call.decode(&["path", "content", "version", "git_head"])?;
    Ok(json_response(session.save_skill_file(
        &call.client,
        call.query("skill"),
        request,
    )?))
}
pub(crate) fn list_skill_files(call: &Call) -> Reply {
    let (_, root) = skill(call)?;
    Ok(json_response(crate::files::list(
        &root,
        call.query("path"),
    )?))
}
pub(crate) fn skill_file_status(call: &Call) -> Reply {
    let (_, root) = skill(call)?;
    Ok(json_response(crate::files::status(
        &root,
        call.query("path"),
    )?))
}
pub(crate) fn skill_image(call: &Call) -> Reply {
    let (_, root) = skill(call)?;
    let (data, mime) = crate::files::image(&root, call.query("path"))?;
    Ok(bytes_response(data, mime, "no-store"))
}

/// Removes a deleted session's companion once any background pass ends;
/// the delete has already succeeded, so the response does not wait.
fn remove_companion(app: &crate::App, id: &str) {
    let background = app.background.clone();
    let id = id.to_owned();
    tokio::runtime::Handle::current().spawn_blocking(move || {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        if let Err(error) = background.remove_companion(&id, &cancel) {
            eprintln!("ev: companion cleanup for session {id}: {error}");
        }
    });
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Create {
    id: String,
    cwd: String,
    general: bool,
    project_id: Option<String>,
    env: Vec<String>,
    provider: String,
    model: String,
    effort: String,
    permissions: String,
    parent: Option<Parent>,
}
#[derive(Deserialize)]
struct Fork {
    id: String,
    seq: u64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Close {
    keep_workspace: bool,
    force: bool,
    review: Option<Value>,
}

fn select_model(
    settings: &mut Settings,
    catalog: &Value,
    provider: &str,
    model: &str,
) -> Result<(), ServerError> {
    if !provider.is_empty() && provider != settings.provider {
        let providers = catalog.get("providers").and_then(Value::as_array);
        let entry = providers
            .and_then(|providers| {
                providers
                    .iter()
                    .find(|p| p.get("name").and_then(Value::as_str) == Some(provider))
            })
            .ok_or_else(|| ServerError::invalid(format!("unknown provider {provider:?}")))?;
        settings.provider = provider.into();
        settings.model = entry
            .get("models")
            .and_then(Value::as_array)
            .and_then(|m| m.first())
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into();
    }
    if !model.is_empty() {
        settings.model = model.into();
    }
    if settings.model.is_empty() {
        return Err(ServerError::invalid(
            "provider has no default model; specify a model",
        ));
    }
    Ok(())
}
pub(crate) fn expand_home(path: &str) -> Result<String, ServerError> {
    if path != "~" && !path.starts_with("~/") {
        return Ok(path.into());
    }
    let home = std::env::var("HOME")
        .map_err(|_| ServerError::invalid("cannot resolve execution host home"))?;
    Ok(std::path::Path::new(&home)
        .join(path.strip_prefix("~/").unwrap_or(""))
        .to_string_lossy()
        .into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_callers_create_sessions_with_the_servers_environment() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        let supplied = vec!["EV_SUPPLIED=1".to_owned()];
        assert_eq!(environment(&app, supplied.clone()), supplied);
        app.trusted = false;
        assert!(!environment(&app, supplied).contains(&"EV_SUPPLIED=1".to_owned()));
        app.sessions.shutdown().unwrap();
    }
}
