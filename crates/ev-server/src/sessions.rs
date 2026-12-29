//! Session routes: creation, the session, its events and commands, and
//! workspace and skill files.
use std::sync::Arc;

use ev_protocol::command::{Accepted, Command, Configure, GoalGuard, InputCommand, InputReceipt};
use ev_protocol::{ArchiveRequest, Change, CreateSession, ForkSession, MetaChange};
use ev_session::{Session, SessionError, SkillRoot};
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

// a file browser can outlive a chapter. check the session we will read,
// even when the same directory is used by its replacement.
fn browse_root(call: &Call, session: &Session) -> Result<String, ServerError> {
    if let Some(expected) = call.query.get("expected_incarnation") {
        session.check_incarnation(expected)?;
    }
    let root = session.cwd();
    if let Some(expected) = call.query.get("expected_root")
        && expected != &root
    {
        return Err(ServerError::conflict("The workspace changed"));
    }
    Ok(root)
}

fn listing_root(call: &Call) -> Result<String, ServerError> {
    let session = workspace(call)?;
    browse_root(call, &session)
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

pub(crate) async fn page(call: Call) -> Reply {
    let query = crate::listing::PageQuery::parse(&call.query)?;
    let page_turn = call.app.listing.page_turn.clone().lock_owned().await;
    let turn = call.app.listing.turn.clone().lock_owned().await;
    let permit = call.app.handlers.clone().acquire_owned().await;
    crate::api::blocking(permit, move || {
        let _page_turn = page_turn;
        let body = crate::listing::page(&call.app, &query, turn)?;
        Ok(bytes_response(body, "application/json", "no-store"))
    })
    .await
}

/// Check retired create fields before decoding the current request.
pub(crate) fn refuse_retired_create_fields(call: &Call) -> Result<(), ServerError> {
    let body = call.json::<Value>()?;
    if body.get("project_id").is_some() {
        return Err(ServerError::invalid(
            "projects are retired: remove project_id and organize sessions with labels",
        ));
    }
    // Refuse a create that asks for less access than it would get.
    // `full-access` still passes: older clients always send it.
    let asked = [
        body.get("permissions"),
        body.pointer("/settings/permissions"),
    ];
    if asked
        .into_iter()
        .flatten()
        .any(|mode| !(mode.is_null() || mode == "" || mode == "full-access"))
    {
        return Err(ServerError::invalid(
            "permission modes are retired: every session has full access, so this one was not started; remove permissions to start it with full access",
        ));
    }
    Ok(())
}

pub(crate) fn create(call: &Call) -> Reply {
    let app = &call.app;
    refuse_retired_create_fields(call)?;
    let mut request: CreateSession = call.json()?;
    if let Some(labels) = &mut request.labels {
        ev_protocol::session_labels::canonicalize(labels).map_err(ServerError::invalid)?;
    }
    if request.general && (!request.cwd.is_empty() || request.parent.is_some()) {
        return Err(ServerError::invalid(
            "general sessions cannot specify cwd or parent",
        ));
    }
    let cwd = if request.cwd.is_empty() {
        app.config.cwd.to_string_lossy().into_owned()
    } else {
        expand_home(&request.cwd)?
    };
    let settings =
        match app
            .providers
            .session_settings(&request.provider, &request.model, &request.effort)
        {
            Ok(settings) => settings,
            Err(error) => {
                // A successful create can outlive the provider it selected.
                if let Some(session) = app.sessions.existing_create(&request, &cwd)? {
                    return Ok(json_response(session.info()));
                }
                return Err(error.into());
            }
        };
    let environment = app.environment(request.env);
    let session = if request.general {
        app.sessions.create_general(
            &request.id,
            environment,
            settings,
            request.labels.as_deref(),
        )?
    } else {
        app.sessions.create_with_labels(
            &request.id,
            &cwd,
            environment,
            settings,
            request.parent,
            request.labels.as_deref(),
        )?
    };
    Ok(json_response(session.info()))
}

/// The server's assistant, created on first use. A retry, or another
/// client asking at the same time, gets the same session.
pub(crate) fn assistant(call: &Call) -> Reply {
    let app = &call.app;
    let session = app.sessions.assistant(
        app.owner_domain.server_id.as_str(),
        &call.client,
        app.environment(Vec::new()),
        || {
            app.providers
                .session_settings("", "", "")
                .map_err(|error| SessionError::invalid(error.to_string()))
        },
    )?;
    Ok(json_response(session.info()))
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

/// A bounded, uncached sample of local child workers, with no journal I/O.
pub(crate) fn linked_status(call: &Call) -> Reply {
    #[derive(serde::Serialize)]
    struct Observation<'a> {
        parent: &'a str,
        incarnation: &'a str,
        lineage: &'a str,
        children: Vec<ev_session::LinkedObservation<'a>>,
    }
    let parent = call.param(0);
    let incarnation = call.param(1);
    let lineage = call.query("lineage");
    let children = call.query("children");
    if call.query.len() != 2 || children.len() > 33 * ev_session::MAX_LINKED_OBSERVATIONS - 1 {
        return Err(ServerError::invalid(
            "expected lineage and 1–20 child session ids",
        ));
    }
    let ids: Vec<_> = children.split(',').collect();
    let children = call
        .app
        .sessions
        .observe_linked(parent, incarnation, lineage, &ids)?;
    let body = serde_json::to_vec(&Observation {
        parent,
        incarnation,
        lineage,
        children,
    })
    .expect("linked observation is JSON");
    Ok(bytes_response(body, "application/json", "no-store"))
}

pub(crate) fn set_labels(call: &Call) -> Reply {
    let edit: ev_protocol::session_labels::SetLabels = call.json()?;
    Ok(json_response(
        call.app.sessions.set_labels(call.param(0), edit)?,
    ))
}

pub(crate) fn input_status(call: &Call) -> Reply {
    Ok(json_response(session(call)?.input_status(call.param(1))?))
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
        Command::Claim(claim) => {
            session.claim_guarded(client, claim.expected_incarnation.as_deref())?;
        }
        Command::Release(guard) => session.release(client, &guard)?,
        Command::Input(input) => return submit(&session, client, input, None, None),
        Command::PlanInput(plan) => {
            return submit(
                &session,
                client,
                plan.input,
                Some(&plan.lineage),
                plan.expected_planning,
            );
        }
        Command::Shell(shell) => session.submit_shell(client, shell)?,
        Command::Discard(discard) => session.discard(client, &discard.input)?,
        Command::Interrupt(interrupt) => session.interrupt_command(client, &interrupt)?,
        Command::Answer(mut answer) => {
            if let Some(guard) = answer.guard.take() {
                if answer.take_control {
                    return Err(ServerError::invalid("a guarded answer cannot take control"));
                }
                session.answer_guarded(client, answer.into(), &guard)?;
            } else {
                let take_control = answer.take_control;
                session.answer_with_control(client, answer.into(), take_control)?;
            }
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
            let (seq, lineage) = session.planning_receipt(
                client,
                planning.enabled,
                planning.expected_incarnation.as_deref(),
            )?;
            return Ok(json_response(Accepted {
                seq,
                lineage: Some(lineage),
                ..Accepted::default()
            }));
        }
        Command::GoalSet(mut goal) => {
            let guard = GoalGuard {
                expected_incarnation: goal.expected_incarnation.take(),
                expect: goal.expect.take(),
                take_control: std::mem::take(&mut goal.take_control),
            };
            session.goal_guarded(client, goal_change("set", &goal)?, guard)?;
        }
        Command::GoalEdit(mut goal) => {
            let guard = GoalGuard {
                expected_incarnation: goal.expected_incarnation.take(),
                expect: goal.expect.take(),
                take_control: std::mem::take(&mut goal.take_control),
            };
            session.goal_guarded(client, goal_change("edit", &goal)?, guard)?;
        }
        Command::GoalPause(guard) => {
            session.goal_guarded(client, json!({"action":"pause"}), guard)?;
        }
        Command::GoalResume(guard) => {
            session.goal_guarded(client, json!({"action":"resume"}), guard)?;
        }
        Command::GoalClear(guard) => {
            session.goal_guarded(client, json!({"action":"clear"}), guard)?;
        }
        Command::Voice(voice) => session.record_voice(client, encode(&voice)?)?,
    }
    Ok(json_response(Accepted {
        seq: session.last_seq(),
        ..Accepted::default()
    }))
}

fn submit(
    session: &Arc<Session>,
    client: &str,
    mut input: InputCommand,
    plan_lineage: Option<&str>,
    expected_planning: Option<bool>,
) -> Reply {
    let expected = input.expected_incarnation.take();
    let id = input.id.clone();
    let options = ev_protocol::command::SubmitOptions {
        expected_incarnation: expected.as_deref(),
        plan_lineage,
        expected_planning,
        take_control: input.take_control,
    };
    let admission = session.submit_receipt(client, input.into(), options)?;
    let mut answer = Accepted {
        seq: session.last_seq(),
        ..Accepted::default()
    };
    if let Some(receipt) = admission {
        answer.input = Some(InputReceipt {
            id,
            seq: receipt.seq,
        });
        answer.lineage = Some(receipt.lineage);
    }
    Ok(json_response(answer))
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
    let expected = change.expected_incarnation;
    if let Some(expected) = expected.as_deref() {
        session.check_incarnation(expected)?;
    }
    let change = Change {
        provider: change.provider,
        model: change.model,
        effort: change.effort,
    };
    if change == Change::default() {
        session.configure_checked(&call.client, expected.as_deref(), |_| Ok(change))?;
        return Ok(());
    }
    let resolve = call.app.providers.prepare_change(change)?;
    session.configure_checked(&call.client, expected.as_deref(), |current| {
        resolve(current).map_err(|error| SessionError::invalid(error.to_string()))
    })?;
    Ok(())
}

/// Archives the session: its turn stops and it takes no more input.
pub(crate) fn archive(call: &Call) -> Reply {
    let session = call.app.sessions.get(call.param(0))?;
    let request = if call.body.is_empty() {
        ArchiveRequest::default()
    } else {
        call.json()?
    };
    call.app
        .sessions
        .archive_session(&session, &call.client, request, |session| {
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
/// Prepares a session's sources again after one failed. The journal says
/// how it goes; an attempt in progress is left alone.
pub(crate) fn retry_workspace(call: &Call) -> Reply {
    call.app.sessions.retry_preparation(call.param(0))?;
    Ok(done())
}
/// Retries teardown of an archived session's shells and tool resources.
pub(crate) fn confirm_archive_cleanup(call: &Call) -> Reply {
    let session = session(call)?;
    // Check the selected incarnation before draining even one terminal.
    if let Some(expected) = call.params.get(1) {
        session.check_incarnation(expected)?;
    }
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
    let mut request: ForkSession = call.json()?;
    if let Some(labels) = &mut request.labels {
        ev_protocol::session_labels::canonicalize(labels).map_err(ServerError::invalid)?;
    }
    Ok(json_response(
        call.app
            .sessions
            .fork_with_labels(
                call.param(0),
                &request.id,
                request.seq,
                request.expected_incarnation.as_deref(),
                request.labels.as_deref(),
            )?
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
    let summary = call.query("view") == "summary";
    let root = browse_root(call, &session)?;
    let changes = if call.query.contains_key("expected_root") {
        session.workspace_changes(&root, !summary, None)?
    } else if summary {
        session.changes_summary()?
    } else {
        session.changes()?
    };
    Ok(json_response(changes))
}

pub(crate) fn file_change(call: &Call) -> Reply {
    let session = session(call)?;
    let root = browse_root(call, &session)?;
    let path = call.query("path");
    if path.is_empty() {
        return Err(ServerError::invalid("recorded file path is required"));
    }
    if call.query.contains_key("expected_root") {
        return Ok(json_response(session.workspace_changes(
            &root,
            true,
            Some(path),
        )?));
    }
    Ok(json_response(session.file_change(path)))
}

pub(crate) fn read_file(call: &Call) -> Reply {
    let session = session(call)?;
    Ok(json_response(crate::files::read_session(
        &session,
        call.query("path"),
        call.query("git_head") == "defer",
        call.query.get("known_version").map(String::as_str),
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
    crate::files::list(&call.app.listings, &listing_root(call)?, call.query("path"))
}
pub(crate) fn file_status(call: &Call) -> Reply {
    Ok(json_response(crate::files::status(
        &listing_root(call)?,
        call.query("path"),
    )?))
}
pub(crate) fn all_files(call: &Call) -> Reply {
    Ok(json_response(crate::files::all(&listing_root(call)?)?))
}
pub(crate) fn image(call: &Call) -> Reply {
    let session = workspace(call)?;
    let (data, mime) = crate::files::image(&session.cwd(), call.query("path"))?;
    Ok(bytes_response(data, mime, "no-store"))
}
pub(crate) fn document_file(call: &Call) -> Reply {
    if !call.query("expected_root").starts_with('/')
        || call.query("expected_incarnation").is_empty()
    {
        return Err(ServerError::invalid(
            "Specify the document workspace and incarnation",
        ));
    }
    // unlike editor reads, a preview can originate in an assistant reply.
    // walk the captured root without following links below it.
    let file = ev_session::read_file(&listing_root(call)?, call.query("path"))?;
    if file["version"] == call.query("known_version") {
        return Ok(json_response(Value::Null));
    }
    Ok(json_response(file))
}
pub(crate) fn document_image(call: &Call) -> Reply {
    let session = workspace(call)?;
    if let Some(expected) = call.query.get("expected_incarnation") {
        session.check_incarnation(expected)?;
    }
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
pub(crate) fn put_blob_guarded(call: &Call) -> Reply {
    Ok(json_response(
        session(call)?.put_blob_guarded(&call.body, call.param(1))?,
    ))
}
pub(crate) fn read_transcript(call: &Call) -> Reply {
    let bytes = call
        .app
        .sessions
        .read_transcript(call.param(0), call.param(1))?;
    Ok(bytes_response(
        bytes,
        "text/plain; charset=utf-8",
        "no-store",
    ))
}

pub(crate) fn read_records(call: &Call) -> Reply {
    let bytes = call
        .app
        .sessions
        .read_records(call.param(0), call.param(1), call.after()?)?;
    Ok(bytes_response(
        bytes,
        "application/x-ndjson; charset=utf-8",
        "no-store",
    ))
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
