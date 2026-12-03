//! Session routes: creation, the session, its events and commands, and
//! workspace and skill files.
use std::sync::Arc;

use ev_protocol::command::{Accepted, Command, Configure};
use ev_protocol::{ArchiveRequest, Change, MetaChange, Parent, Settings};
use ev_session::{Session, SessionError, SkillRoot};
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

pub(crate) async fn list(call: Call) -> Reply {
    #[cfg(test)]
    let queued = std::time::Instant::now();
    // queue catalogue readers before taking a blocking worker.
    let turn = call.app.listing.turn.clone().lock_owned().await;
    let permit = call.app.handlers.clone().acquire_owned().await;
    crate::api::blocking(permit, move || {
        #[cfg(test)]
        let queue_time = crate::api::HandlerQueueTime(queued.elapsed());
        let hint = crate::listing::Hint::parse(
            call.query.get("status").map(String::as_str),
            call.query.get("top_level").map(String::as_str),
            call.query.get("last").map(String::as_str),
        );
        let (body, tag, memo) = if let Some(hint) = hint {
            crate::listing::filtered(&call.app, hint, turn)?
        } else {
            let (body, tag, memo) = crate::listing::listing(&call.app)?;
            (body, tag, Some(memo))
        };
        let mut response = tagged_response(body, &tag, &call.headers)?;
        // an unchanged poll carries no body to compress.
        if response.status() == axum::http::StatusCode::OK
            && let Some(memo) = memo
        {
            response.extensions_mut().insert(memo);
        }
        #[cfg(test)]
        response.extensions_mut().insert(queue_time);
        Ok(response)
    })
    .await
}

pub(crate) fn create(call: &Call) -> Reply {
    let app = &call.app;
    let request: Create = call.json()?;
    let mut settings = app.providers.defaults()?;
    let catalog = app.providers.catalog()?;
    select_model(&mut settings, &catalog, &request.provider, &request.model)?;
    if !request.effort.is_empty() {
        settings.effort = request.effort;
    }
    if !request.permissions.is_empty() {
        settings.permissions = request.permissions;
    }
    if !ev_protocol::valid_permissions(&settings.permissions) {
        return Err(ServerError::invalid(
            "permissions must be full-access, ask or read-only",
        ));
    }
    let permissions = settings.permissions.clone();
    let cwd = if request.cwd.is_empty() {
        app.config.cwd.to_string_lossy().into_owned()
    } else {
        expand_home(&request.cwd)?
    };
    let environment = app.environment(request.env);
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
    Ok(json_response(session.created(&permissions)?))
}

pub(crate) fn events(call: Call) -> Pending {
    Box::pin(async move {
        let after = call.after()?;
        let view = if call.query("view") == "compact" {
            crate::stream::EventView::Compact
        } else {
            crate::stream::EventView::Full
        };
        let id = call.params.into_iter().next().unwrap_or_default();
        crate::stream::events(call.app, id, after, view).await
    })
}

/// The session's entry of the listing; it never loads the session. A
/// row whose directory another request is reading for the first time
/// waits for that read off the workers, then answers with its origin.
pub(crate) fn show(call: Call) -> Pending {
    Box::pin(async move {
        loop {
            let (app, id) = (call.app.clone(), call.param(0).to_owned());
            // waiting here holds no thread.
            let permit = app.handlers.clone().acquire_owned().await;
            match crate::api::blocking(permit, move || crate::listing::row(&app, &id)).await? {
                Ok((body, tag)) => return tagged_response(body, &tag, &call.headers),
                Err(cwd) => call.app.repositories.settled(&cwd).await,
            }
        }
    })
}

pub(crate) fn questions(call: &Call) -> Reply {
    Ok(json_response(
        session(call)?.questions(&call.app.owner_domain, None)?,
    ))
}

pub(crate) fn question(call: &Call) -> Reply {
    let mut cards = session(call)?.questions(&call.app.owner_domain, Some(call.param(1)))?;
    Ok(json_response(cards.pop().expect("one question requested")))
}

pub(crate) fn question_operation(call: &Call) -> Reply {
    let request: ev_protocol::async_question::Request = call.json()?;
    if request.target.owner != call.app.owner_domain
        || request.target.session != call.param(0)
        || request.target.question != call.param(1)
    {
        return Err(ServerError::conflict(
            "async question belongs to another owner, session or path",
        ));
    }
    if request.action.name() != call.param(2) {
        return Err(ServerError::invalid(
            "the async question action does not match the route",
        ));
    }
    Ok(json_response(
        session(call)?.question_operation(&call.client, &request)?,
    ))
}

/// Runs one command on the session, which resolves first, so an unknown
/// one answers 404 before the body is decoded. `seq` is read afterwards
/// from the session that ran the command.
pub(crate) fn command(call: &Call) -> Reply {
    let session = session(call)?;
    let command: Command = serde_json::from_slice(&call.body)
        .map_err(|e| ServerError::invalid(format!("invalid command: {e}")))?;
    let client = call.client.as_str();
    match command {
        Command::Claim(_) => session.claim(client)?,
        Command::Input(input) => session.submit(client, input.into())?,
        Command::PlanInput(plan) => {
            session.submit_plan_input(client, plan.input.into(), &plan.lineage)?;
        }
        Command::Shell(shell) => session.submit_shell(client, shell)?,
        Command::Discard(discard) => session.discard(client, &discard.input)?,
        Command::Interrupt(interrupt) => {
            let turn = interrupt.expect.as_ref().map(|expect| expect.turn.as_str());
            if let Some(confirmation) = &interrupt.stop_children {
                if interrupt.take_control {
                    return Err(ServerError::invalid(
                        "take_control cannot be combined with stop_children",
                    ));
                }
                session.interrupt_with_children(client, turn, confirmation)?;
            } else if turn == Some("") {
                return Err(ServerError::invalid(
                    "expect.turn names a turn; omit expect to interrupt whichever runs",
                ));
            } else {
                session.interrupt_with_control(
                    client,
                    turn.unwrap_or_default(),
                    interrupt.take_control,
                )?;
            }
        }
        Command::Decide(decision) => {
            let take_control = decision.take_control;
            session.decide_with_control(client, decision.into(), take_control)?;
        }
        Command::Answer(answer) => {
            let take_control = answer.take_control;
            session.answer_with_control(client, answer.into(), take_control)?;
        }
        Command::Configure(change) => configure(call, &session, change)?,
        Command::Meta(meta) => {
            // the session names the client.
            let change = MetaChange {
                title: meta.title,
                description: meta.description,
                request: meta.request_id,
                ..MetaChange::default()
            };
            let (seq, title_edit) =
                session.set_meta_if_title(client, change, meta.expect.as_ref())?;
            return Ok(json_response(Accepted {
                seq,
                title_edit,
                ..Accepted::default()
            }));
        }
        Command::Planning(planning) => {
            let (seq, lineage) = session.planning_receipt(client, planning.enabled)?;
            return Ok(json_response(Accepted {
                seq,
                lineage: Some(lineage),
                ..Accepted::default()
            }));
        }
        Command::GoalSet(goal) => session.goal(client, goal_change("set", &goal)?)?,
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
            return Ok(json_response(Accepted {
                seq,
                project: Some(ack),
                ..Accepted::default()
            }));
        }
        Command::Voice(voice) => session.record_voice(client, encode(&voice)?)?,
    }
    Ok(json_response(Accepted {
        seq: session.last_seq(),
        ..Accepted::default()
    }))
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
    if change == Change::default() {
        session.configure(&call.client, change)?;
        return Ok(());
    }
    let catalog = call.app.providers.settings_catalog()?;
    if !change.provider.is_empty() {
        // reject catalog errors before the client is prompted to claim control.
        let mut settings = Settings::default();
        select_model(&mut settings, &catalog, &change.provider, &change.model)?;
        change.model = settings.model;
    }
    session.configure_checked(&call.client, |current| {
        validate_effort(&catalog, current, &change)?;
        Ok(change)
    })?;
    Ok(())
}

fn validate_effort(catalog: &Value, current: &Settings, change: &Change) -> ev_session::Result<()> {
    let current_provider = nonempty(&current.provider).unwrap_or("codex");
    let provider = nonempty(&change.provider).unwrap_or(current_provider);
    let model = nonempty(&change.model).unwrap_or(&current.model);
    if change.effort.is_empty() && provider == current_provider && model == current.model {
        // leave existing settings alone when the command changes no selection.
        return Ok(());
    }
    let Some(entry) = catalog_provider(catalog, provider) else {
        return Ok(());
    };
    let model = nonempty(model)
        .or_else(|| entry["default_model"].as_str())
        .unwrap_or_default();
    let Some(allowed) = entry["model_efforts"][model]
        .as_array()
        .or_else(|| entry["efforts"].as_array())
    else {
        return Ok(());
    };
    let effort = nonempty(&change.effort).unwrap_or(&current.effort);
    let accepts = |values: &[Value]| values.iter().any(|value| value.as_str() == Some(effort));
    if !allowed.is_empty()
        && !accepts(allowed)
        && !entry["legacy_efforts"]
            .as_array()
            .is_some_and(|values| accepts(values))
    {
        let allowed = allowed.iter().filter_map(Value::as_str).collect::<Vec<_>>();
        return Err(SessionError::invalid(format!(
            "effort {effort:?} is not supported for model {model:?} on provider {provider:?}; allowed efforts: {}",
            allowed.join(", ")
        )));
    }
    Ok(())
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}
/// Archives the session: its turn stops and it takes no more input.
pub(crate) fn archive(call: &Call) -> Reply {
    let request: ArchiveRequest = if call.body.is_empty() {
        ArchiveRequest::default()
    } else {
        call.json()?
    };
    let session = match call.app.sessions.get(call.param(0)) {
        Ok(session) => session,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Err(error)
            if error.reason == Some("archive_reclaim_disabled")
                && request.reclaim_volume
                && !request.keep_workspace =>
        {
            let incarnation = request.expected_incarnation.as_deref().ok_or_else(|| {
                SessionError::invalid("volume reclaim retry requires expected_incarnation")
            })?;
            call.app
                .sessions
                .resume_volume_reclaim(call.param(0), incarnation, request.force)?;
            return Ok(done());
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Err(error)
            if error.reason == Some("archive_reclaim_disabled")
                && request.keep_workspace
                && !request.reclaim_volume
                && !request.force
                && request.review.is_none() =>
        {
            let incarnation = request.expected_incarnation.as_deref().ok_or_else(|| {
                SessionError::invalid("keeping a pending workspace requires expected_incarnation")
            })?;
            call.app
                .sessions
                .keep_volume_reclaim(call.param(0), incarnation)?;
            return Ok(done());
        }
        Err(error) => return Err(error.into()),
    };
    call.app
        .sessions
        .archive_loaded(&session, &call.client, request, |session| {
            call.app.terminals.close_session(session);
        })?;
    Ok(done())
}
/// Closes the session's terminals once it is closed: their shells would
/// run on in a directory that may be gone.
fn close_terminals_if_closed(call: &Call, session: &Arc<Session>) {
    if session.is_closed() {
        call.app.terminals.close_session(session);
    }
}
/// Confirms cleanup of an archived session's workspace, as archive decided.
pub(crate) fn confirm_archive_cleanup(call: &Call) -> Reply {
    let session = call.app.sessions.get(call.param(0))?;
    // a shell still in the workspace can keep its teardown from finishing.
    close_terminals_if_closed(call, &session);
    call.app.sessions.confirm_archive_cleanup_loaded(&session)?;
    Ok(done())
}
/// Deleting is idempotent: a retry finds no session and succeeds.
pub(crate) fn delete(call: &Call) -> Reply {
    let id = call.param(0);
    call.app
        .sessions
        .delete_with(id, |session| call.app.terminals.close_session(session))?;
    // a delete appends nothing the projector hears of: told here, it
    // finds the session gone and forgets what it raised for it.
    call.app.notice_queue.changed(id);
    // the delete has succeeded; the background removes the companion.
    call.app.background.remove_companion(id)?;
    Ok(done())
}
pub(crate) fn fork(call: &Call) -> Reply {
    // a matching target can confirm the request even after the source is deleted.
    let request: Fork = call.json()?;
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
    Ok(json_response(
        json!({"verdicts":call.app.background.verdicts(call.param(0))?}),
    ))
}
pub(crate) fn changes(call: &Call) -> Reply {
    let session = session(call)?;
    let changes = if call.query("view") == "summary" {
        session.changes_summary()?
    } else {
        session.changes()?
    };
    Ok(json_response(changes))
}

pub(crate) fn file_change(call: &Call) -> Reply {
    let session = session(call)?;
    let path = call.query("path");
    if path.is_empty() {
        return Err(ServerError::invalid("recorded file path is required"));
    }
    Ok(json_response(session.file_change(path)))
}

pub(crate) fn read_file(call: &Call) -> Reply {
    let session = session(call)?;
    Ok(json_response(crate::files::read_session(
        &session,
        call.query("path"),
        call.query("git_head") == "defer",
    )?))
}
pub(crate) fn read_file_head(call: &Call) -> Reply {
    let session = session(call)?;
    let version = call.query("version");
    if version.is_empty() {
        return Err(ServerError::invalid("file version is required"));
    }
    let head = crate::files::read_session_head(&session, call.query("path"), version)?;
    Ok(json_response(json!({"git_head": head})))
}
pub(crate) fn save_file(call: &Call) -> Reply {
    let session = workspace(call)?;
    let request: Value = call.decode(&["path", "content", "version", "git_head"])?;
    Ok(json_response(session.save_file(&call.client, request)?))
}
pub(crate) fn list_files(call: &Call) -> Reply {
    let session = workspace(call)?;
    crate::files::list(&call.app.listings, &session.cwd(), call.query("path"))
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
pub(crate) fn document_image(call: &Call) -> Reply {
    let session = workspace(call)?;
    let root = session.cwd();
    if !root.starts_with('/') || call.query("expected_root") != root {
        return Err(ServerError::conflict("The image workspace changed"));
    }
    // compare the captured cwd spelling and use that same snapshot for
    // the ordinary workspace root resolution. asset components beneath
    // the resolved workspace are opened without following links.
    let (data, mime) = crate::files::image(&root, call.query("path"))?;
    Ok(bytes_response(data, mime, "no-store"))
}
pub(crate) fn put_blob(call: &Call) -> Reply {
    Ok(json_response(session(call)?.put_blob(&call.body)?))
}
pub(crate) fn blob(call: &Call) -> Reply {
    let data = call
        .app
        .sessions
        .stored_blob(call.param(0), call.param(1))?;
    let mime = crate::files::image_type(&data).unwrap_or("application/octet-stream");
    Ok(bytes_response(
        data,
        mime,
        "private, max-age=31536000, immutable",
    ))
}

/// The validated directory of an installed skill a route names.
fn skill(call: &Call) -> Result<SkillRoot, ServerError> {
    let session = workspace(call)?;
    let skill = call.query("skill");
    if skill.is_empty() {
        return Err(ServerError::invalid(
            "skill is required; provide the installed skill location",
        ));
    }
    Ok(session.skill_root(skill)?)
}
pub(crate) fn read_skill_file(call: &Call) -> Reply {
    let root = skill(call)?;
    Ok(json_response(crate::files::read(
        root.path(),
        call.query("path"),
    )?))
}
pub(crate) fn save_skill_file(call: &Call) -> Reply {
    let root = skill(call)?;
    let request: Value = call.decode(&["path", "content", "version", "git_head"])?;
    Ok(json_response(root.save_file(&call.client, request)?))
}
pub(crate) fn list_skill_files(call: &Call) -> Reply {
    let root = skill(call)?;
    crate::files::list(&call.app.listings, root.path(), call.query("path"))
}
pub(crate) fn skill_file_status(call: &Call) -> Reply {
    let root = skill(call)?;
    Ok(json_response(crate::files::status(
        root.path(),
        call.query("path"),
    )?))
}
pub(crate) fn skill_image(call: &Call) -> Reply {
    let root = skill(call)?;
    let (data, mime) = crate::files::image(root.path(), call.query("path"))?;
    Ok(bytes_response(data, mime, "no-store"))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
struct Fork {
    id: String,
    seq: u64,
}
fn catalog_provider<'a>(catalog: &'a Value, provider: &str) -> Option<&'a Value> {
    catalog["providers"]
        .as_array()?
        .iter()
        .find(|p| p["name"].as_str() == Some(provider))
}

fn select_model(
    settings: &mut Settings,
    catalog: &Value,
    provider: &str,
    model: &str,
) -> ev_session::Result<()> {
    if !provider.is_empty() && provider != settings.provider {
        let entry = catalog_provider(catalog, provider)
            .ok_or_else(|| SessionError::invalid(format!("unknown provider {provider:?}")))?;
        settings.provider = provider.into();
        settings.model = entry
            .get("models")
            .and_then(Value::as_array)
            .and_then(|m| m.first())
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into();
        if model.is_empty() && entry["invalid_default_model"].as_bool() == Some(true) {
            return Err(SessionError::invalid(format!(
                "default model {:?} for provider {provider:?} is invalid; specify an exact model ID",
                settings.model
            )));
        }
    }
    if !model.is_empty() {
        settings.model = model.into();
    }
    if settings.model.is_empty() {
        return Err(SessionError::invalid(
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
