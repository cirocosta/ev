//! Session routes: creation, events, control, and workspace and skill files.
use std::sync::Arc;

use ev_protocol::{Answer, Change, Decision, Input, MetaChange, Parent, Settings};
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

pub(crate) fn canvas_state(call: &Call) -> Reply {
    Ok(json_response(json!(session(call)?.canvas_state())))
}
pub(crate) fn canvas_save(call: &Call) -> Reply {
    let session = session(call)?;
    let request = call.decode(&["operation", "expected_revision", "scene"])?;
    Ok(json_response(json!(
        session.canvas_save(&call.client, request)?
    )))
}
pub(crate) fn canvas_decide(call: &Call) -> Reply {
    let session = session(call)?;
    let request = call.decode(&[
        "operation",
        "proposal",
        "expected_revision",
        "decision",
        "preview",
    ])?;
    Ok(json_response(json!(
        session.canvas_decide(&call.client, request)?
    )))
}

pub(crate) fn claim(call: &Call) -> Reply {
    session(call)?.claim(&call.client)?;
    Ok(done())
}
pub(crate) fn submit(call: &Call) -> Reply {
    let session = session(call)?;
    let input: InputRequest = call.decode(&[
        "id",
        "text",
        "mode",
        "review",
        "attachments",
        "canvas",
        "voice",
        "resume",
        "implementation",
    ])?;
    session.submit(&call.client, input.into())?;
    Ok(done())
}
/// Withdraws a queued input; one already delivered or withdrawn succeeds.
pub(crate) fn discard(call: &Call) -> Reply {
    session(call)?.discard(&call.client, call.param(1))?;
    Ok(done())
}
pub(crate) fn interrupt(call: &Call) -> Reply {
    let session = session(call)?;
    let request: Interrupt = call.decode(&["turn"])?;
    session.interrupt(&call.client, &request.turn)?;
    Ok(done())
}
pub(crate) fn decide(call: &Call) -> Reply {
    let session = session(call)?;
    let request: Decision = call.decode(&["approved", "reason"])?;
    let decision = Decision {
        approval: call.param(1).to_owned(),
        ..request
    };
    session.decide(&call.client, decision)?;
    Ok(done())
}
pub(crate) fn answer(call: &Call) -> Reply {
    let session = session(call)?;
    let request: Answer = call.decode(&["answers", "reason"])?;
    let answer = Answer {
        question: call.param(1).to_owned(),
        ..request
    };
    session.answer(&call.client, answer)?;
    Ok(done())
}
pub(crate) fn configure(call: &Call) -> Reply {
    let session = session(call)?;
    let mut change: Change = call.decode(&["provider", "model", "effort"])?;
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
    Ok(done())
}
pub(crate) fn meta(call: &Call) -> Reply {
    let session = session(call)?;
    let request: MetaRequest = call.decode(&["title", "description", "client", "if_title"])?;
    let change = MetaChange {
        title: request.title,
        description: request.description,
        client: call.client.clone(),
    };
    session.set_meta_if_title(&call.client, change, request.if_title.as_ref())?;
    Ok(done())
}
/// Sets the goal. The client's `id` makes a retry start no second goal.
pub(crate) fn set_goal(call: &Call) -> Reply {
    let session = session(call)?;
    let mut request: Value = call.decode(&["id", "objective", "budget"])?;
    request["action"] = json!("set");
    session.goal(&call.client, request)?;
    Ok(done())
}
/// Edits the goal's objective or budget, or pauses or resumes it; one
/// request does one, so it applies whole or not at all.
pub(crate) fn change_goal(call: &Call) -> Reply {
    let session = session(call)?;
    let mut request: Value = call.decode(&["objective", "budget", "paused"])?;
    let paused = request
        .as_object_mut()
        .and_then(|object| object.remove("paused"));
    let action = match paused {
        Some(_) if request.as_object().is_some_and(|object| !object.is_empty()) => {
            return Err(ServerError::invalid(
                "change the objective or budget, or pause or resume, not both",
            ));
        }
        Some(Value::Bool(true)) => "pause",
        Some(Value::Bool(false)) => "resume",
        Some(_) => return Err(ServerError::invalid("paused must be true or false")),
        None => "edit",
    };
    request["action"] = json!(action);
    session.goal(&call.client, request)?;
    Ok(done())
}
pub(crate) fn clear_goal(call: &Call) -> Reply {
    session(call)?.goal(&call.client, json!({"action":"clear"}))?;
    Ok(done())
}
pub(crate) fn planning(call: &Call) -> Reply {
    let session = session(call)?;
    let request: Planning = call.decode(&["enabled"])?;
    session.planning(&call.client, request.enabled)?;
    Ok(done())
}
pub(crate) fn voice(call: &Call) -> Reply {
    let session = session(call)?;
    let value: Value = call.decode(&["action", "role", "text", "by"])?;
    session.record_voice(&call.client, value)?;
    Ok(done())
}
pub(crate) fn associate_project(call: &Call) -> Reply {
    session(call)?;
    let request: ev_protocol::ProjectAssociation =
        call.decode(&["request_id", "expected_revision", "project_id"])?;
    Ok(json_response(json!(call.app.sessions.associate_project(
        call.param(0),
        &call.client,
        request
    )?)))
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
struct Interrupt {
    turn: String,
}
#[derive(Deserialize)]
struct Fork {
    id: String,
    seq: u64,
}
// persisted viewer inputs use lenient decoding; incoming requests must reject
// malformed attachments and voice markers before any input is accepted.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct InputRequest {
    id: String,
    text: String,
    mode: String,
    resume: Option<Box<str>>,
    implementation: Option<ev_protocol::PlanImplementation>,
    review: Option<ev_protocol::Review>,
    attachments: Vec<ev_protocol::Attachment>,
    canvas: Option<ev_protocol::CanvasContext>,
    voice: Option<ev_protocol::VoiceInput>,
}
impl From<InputRequest> for Input {
    fn from(value: InputRequest) -> Self {
        Self {
            id: value.id,
            text: value.text,
            mode: value.mode,
            canvas: value.canvas,
            resume: value.resume,
            implementation: value.implementation,
            review: value.review,
            attachments: value.attachments,
            voice: value.voice,
        }
    }
}
#[derive(Deserialize)]
struct Planning {
    enabled: bool,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Close {
    keep_workspace: bool,
    force: bool,
    review: Option<Value>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct MetaRequest {
    title: Option<String>,
    description: Option<String>,
    if_title: Option<ev_protocol::Edited>,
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
