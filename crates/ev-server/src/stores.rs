use ev_protocol::FactSource;
use ev_store::memory::{Draft, Edit};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ServerError;
use crate::routes::{Call, Pending, Reply, json_response};

/// Who changes memory: the calling client on this machine.
fn by(call: &Call) -> FactSource {
    FactSource {
        client: call.client.clone(),
        machine: call.app.memory.machine().to_owned(),
        ..FactSource::default()
    }
}

pub(crate) fn list_projects(call: &Call) -> Reply {
    Ok(json_response(call.app.sessions.work_projects()?.list()?))
}
pub(crate) fn put_project(call: &Call) -> Reply {
    #[derive(Deserialize)]
    struct Put {
        definition: ev_protocol::WorkProject,
        previous: Option<ev_protocol::WorkProject>,
    }
    let value: Value = call.decode(&["definition", "previous"])?;
    if value.get("previous").is_none() {
        return Err(ServerError::invalid("provide previous project or null"));
    }
    let request: Put =
        serde_json::from_value(value).map_err(|e| ServerError::invalid(e.to_string()))?;
    if request.definition.id != call.param(0) {
        return Err(ServerError::invalid("project id must match route"));
    }
    call.app
        .sessions
        .work_projects()?
        .put(request.definition.clone(), request.previous.as_ref())?;
    Ok(json_response(request.definition))
}
pub(crate) fn remove_project(call: &Call) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Delete {
        previous: ev_protocol::WorkProject,
    }
    let request: Delete = call.json()?;
    if request.previous.id != call.param(0) {
        return Err(ServerError::invalid("project id must match route"));
    }
    call.app
        .sessions
        .work_projects()?
        .remove(&request.previous)?;
    Ok(json_response(json!({"removed":true})))
}

pub(crate) fn watch(call: Call) -> Pending {
    Box::pin(async move {
        let after = call.after()?;
        crate::stream::memory(call.app, after).await
    })
}
pub(crate) fn add_fact(call: &Call) -> Reply {
    let app = &call.app;
    let mut request: Value = call.decode(&["level", "scope", "text", "tags", "pinned", "force"])?;
    let force = request
        .as_object_mut()
        .and_then(|o| o.remove("force"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let draft: Draft =
        serde_json::from_value(request.clone()).map_err(|e| ServerError::invalid(e.to_string()))?;
    if draft.level == "session" {
        let session = app.sessions.get(&draft.scope)?;
        request["force"] = json!(force);
        return Ok(json_response(session.memory_add(&call.client, request)?));
    }
    Ok(json_response(app.memory.add(draft, by(call), force)?.fact))
}
pub(crate) fn change_fact(call: &Call) -> Reply {
    let request: Value = call.decode(&[
        "text",
        "tags",
        "pinned",
        "forgotten",
        "level",
        "scope",
        "verify",
        "reason",
        "session",
    ])?;
    change(call, request)
}
/// Returns a fact to its version at `to`; `session` names the session
/// that keeps a session fact.
pub(crate) fn revert_fact(call: &Call) -> Reply {
    let mut request: Value = call.decode(&["to", "session", "reason"])?;
    let to = request
        .as_object_mut()
        .and_then(|object| object.remove("to"))
        .filter(|to| !to.is_null())
        .ok_or_else(|| ServerError::invalid("give the time to revert to"))?;
    request["revert"] = to;
    change(call, request)
}
/// Applies a change or a revert to a fact, wherever its level keeps it.
fn change(call: &Call, mut request: Value) -> Reply {
    let app = &call.app;
    let id = call.param(0);
    let session = request
        .as_object_mut()
        .and_then(|o| o.remove("session"))
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if !session.is_empty() {
        let owner = app.sessions.get(&session)?;
        // a fact that moved out of the session leaves a copy behind that
        // only says where it went: the store holds the one to change.
        if owner
            .memory_facts(true)
            .iter()
            .any(|fact| fact.id == id && fact.level == "session")
        {
            return Ok(json_response(owner.memory_change(
                &call.client,
                id,
                request,
            )?));
        }
    }
    let revert = request.as_object_mut().and_then(|o| o.remove("revert"));
    let edit: Edit =
        serde_json::from_value(request).map_err(|e| ServerError::invalid(e.to_string()))?;
    if edit.level == "session" {
        let target = if session.is_empty() {
            edit.scope.as_str()
        } else {
            session.as_str()
        };
        let owner = app.sessions.get(target)?;
        let fact = app
            .memory
            .get(id)?
            .filter(|fact| !fact.forgotten)
            .ok_or_else(|| ServerError::not_found("no such memory fact"))?;
        let now = fact.updated.map_or_else(
            || chrono::Utc::now().fixed_offset(),
            |time| ev_store::memory::after(time, chrono::Utc::now().fixed_offset()),
        );
        let version = ev_store::memory::apply(&fact, edit.clone(), by(call), now)?;
        let moved = owner.take_fact(&call.client, version)?;
        app.memory.change(id, edit, by(call))?;
        return Ok(json_response(moved));
    }
    let versions = if let Some(revert) = revert.filter(|v| !v.is_null()) {
        app.memory.revert(
            id,
            serde_json::from_value(revert)
                .map_err(|_| ServerError::invalid("revert must be a timestamp"))?,
            by(call),
        )?
    } else {
        app.memory.change(id, edit, by(call))?
    };
    Ok(json_response(
        &versions
            .last()
            .ok_or_else(|| ServerError::internal("fact change recorded no version"))?
            .fact,
    ))
}
pub(crate) fn fact_history(call: &Call) -> Reply {
    let app = &call.app;
    let id = call.param(0);
    let query = &call.query;
    let mut versions = app.memory.history(id)?;
    if let Some(session) = query.get("session").filter(|s| !s.is_empty()) {
        versions.extend(app.sessions.get(session)?.memory_history(id));
    }
    versions.sort_by_key(|v| v.fact.updated);
    if versions.is_empty() {
        return Err(ServerError::not_found("no such memory fact"));
    }
    Ok(json_response(json!({"versions":versions})))
}
pub(crate) fn proposals(call: &Call) -> Reply {
    Ok(json_response(
        json!({"proposals":call.app.memory.proposals()?}),
    ))
}
pub(crate) fn decide_proposal(call: &Call) -> Reply {
    let app = &call.app;
    let id = call.param(0);
    let request: Decision = call.json()?;
    let proposal = app
        .memory
        .proposal(id)?
        .ok_or_else(|| ServerError::not_found("no open proposal"))?;
    // the same decision again answers the one recorded.
    if proposal.status != "open" {
        let decided = if request.accept {
            "accepted"
        } else {
            "rejected"
        };
        if proposal.status == decided {
            return Ok(json_response(proposal));
        }
        return Err(ServerError::conflict(
            "the proposal was already decided the other way",
        ));
    }
    if request.accept {
        let edit = match proposal.kind.as_str() {
            "forget" => Edit {
                forgotten: Some(true),
                reason: proposal.reason.clone(),
                ..Edit::default()
            },
            "promote" => Edit {
                level: proposal.level.clone(),
                scope: proposal.scope.clone(),
                reason: proposal.reason.clone(),
                ..Edit::default()
            },
            _ => return Err(ServerError::invalid("unknown proposal kind")),
        };
        let session = if proposal.session.is_empty() {
            None
        } else {
            Some(app.sessions.get(&proposal.session)?)
        };
        let fact = match &session {
            None => app.memory.get(&proposal.fact)?,
            Some(session) => session
                .memory_facts(true)
                .into_iter()
                .find(|fact| fact.id == proposal.fact),
        };
        // the proposal quotes the fact it was made about; a person's later
        // edit or pin outranks it.
        if let Some(fact) = fact {
            if fact.text != proposal.text {
                return Err(ServerError::conflict(
                    "the fact changed after this was proposed; the proposal no longer applies",
                ));
            }
            if proposal.kind == "forget" && fact.pinned {
                return Err(ServerError::conflict(
                    "the fact is pinned now; unpin it to forget it, or reject the proposal",
                ));
            }
        }
        match session {
            None => {
                app.memory.change(&proposal.fact, edit, by(call))?;
            }
            Some(session) => {
                session.memory_change(
                    &call.client,
                    &proposal.fact,
                    serde_json::to_value(edit).map_err(|e| ServerError::invalid(e.to_string()))?,
                )?;
            }
        }
    }
    Ok(json_response(app.memory.decide(
        id,
        request.accept,
        &call.client,
    )?))
}
pub(crate) fn digest(call: &Call) -> Reply {
    Ok(json_response(
        json!({"projects":call.app.memory.digests()?}),
    ))
}
pub(crate) fn versions(call: &Call) -> Reply {
    Ok(json_response(
        json!({"versions":call.app.memory.project_versions(call.query("project"))?}),
    ))
}
pub(crate) fn facts(call: &Call) -> Reply {
    let app = &call.app;
    let query = &call.query;
    let all = query.get("all").is_some_and(|s| s == "1");
    let mut level = query.get("level").map_or("", String::as_str);
    let mut scope = query.get("scope").map_or("", String::as_str);
    if let Some(session) = query.get("session").filter(|s| !s.is_empty()) {
        level = "";
        scope = session;
    }
    let seq = app.memory.seq()?;
    let mut facts = Vec::new();
    let mut project = String::new();
    match level {
        "" | "session" if scope.is_empty() => {
            return Err(ServerError::invalid(
                "give a session, or level project or machine",
            ));
        }
        "" | "session" => {
            let session = app.sessions.get(scope)?;
            facts.extend(session.memory_facts(all));
            if level.is_empty() {
                project = session.project();
                if !project.is_empty() {
                    facts.extend(app.memory.facts("project", &project, all)?);
                }
                facts.extend(app.memory.facts("machine", "", all)?);
            }
        }
        "machine" | "project" => facts.extend(app.memory.facts(level, scope, all)?),
        _ => {
            return Err(ServerError::invalid(
                "level is session, project, or machine; or give a session",
            ));
        }
    }
    let ids: Vec<_> = facts.iter().map(|fact| fact.id.clone()).collect();
    let tidied = app.memory.tidied(&ids)?;
    let replaced = if all {
        app.memory.replaced(&ids)?
    } else {
        std::collections::BTreeMap::new()
    };
    Ok(json_response(
        json!({"facts":facts,"seq":seq,"epoch":app.memory.epoch(),"machine":app.memory.machine(),"project":project,"tidied":tidied,"replaced":replaced}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    accept: bool,
}
