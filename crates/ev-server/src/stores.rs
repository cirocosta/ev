use std::collections::HashMap;

use axum::http::Method;
use axum::response::Response;
use ev_protocol::FactSource;
use ev_store::memory::{Draft, Edit};
use ev_store::project::Definition;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    api::{ServerError, decode, json_response},
};

#[allow(clippy::too_many_lines)] // keep related method and path contracts in one table
pub(crate) fn dispatch(
    app: &App,
    method: &Method,
    path: &[&str],
    query: &HashMap<String, String>,
    client: &str,
    body: &[u8],
) -> Result<Response, ServerError> {
    let by = FactSource {
        client: client.into(),
        machine: app.memory.machine().to_owned(),
        ..FactSource::default()
    };
    match (method.as_str(), path) {
        ("GET", ["v1", "project-catalog"]) => {
            Ok(json_response(json!(app.sessions.work_projects()?.list()?)))
        }
        ("GET", ["v1", "project-catalog", id]) => {
            Ok(json_response(json!(app.sessions.work_projects()?.get(id)?)))
        }
        ("PUT", ["v1", "project-catalog", id]) => {
            #[derive(Deserialize)]
            struct Put {
                definition: ev_protocol::WorkProject,
                previous: Option<ev_protocol::WorkProject>,
            }
            let value: Value = decode(body, &["definition", "previous"])?;
            if value.get("previous").is_none() {
                return Err(ServerError::invalid("provide previous project or null"));
            }
            let request: Put =
                serde_json::from_value(value).map_err(|e| ServerError::invalid(e.to_string()))?;
            if request.definition.id != *id {
                return Err(ServerError::invalid("project id must match route"));
            }
            app.sessions
                .work_projects()?
                .put(request.definition.clone(), request.previous.as_ref())?;
            Ok(json_response(json!(request.definition)))
        }
        ("DELETE", ["v1", "project-catalog", id]) => {
            #[derive(Deserialize)]
            struct Delete {
                previous: ev_protocol::WorkProject,
            }
            let request: Delete = decode(body, &["previous"])?;
            if request.previous.id != *id {
                return Err(ServerError::invalid("project id must match route"));
            }
            app.sessions.work_projects()?.remove(&request.previous)?;
            Ok(json_response(json!({"removed":true})))
        }
        ("GET", ["v1", "projects"]) => {
            let projects: Vec<_> = app
                .projects
                .list()?
                .into_iter()
                .map(|(alias, definition)| project(&alias, &definition))
                .collect();
            Ok(json_response(json!(projects)))
        }
        ("GET", ["v1", "projects", alias]) => {
            Ok(json_response(project(alias, &app.projects.get(alias)?)))
        }
        ("PUT", ["v1", "projects", alias]) => {
            let value: Value = decode(body, &["definition", "previous"])?;
            if !value
                .as_object()
                .is_some_and(|o| o.contains_key("previous"))
            {
                return Err(ServerError::invalid(
                    "provide previous project definition, or null for a new project",
                ));
            }
            let request: ProjectMutation =
                serde_json::from_value(value).map_err(|e| ServerError::invalid(e.to_string()))?;
            let definition = request
                .definition
                .ok_or_else(|| ServerError::invalid("provide the project definition"))?;
            app.projects
                .put(alias, definition.clone(), request.previous)?;
            Ok(json_response(project(alias, &definition)))
        }
        ("DELETE", ["v1", "projects", alias]) => {
            let request: ProjectMutation = decode(body, &["previous"])?;
            let previous = request
                .previous
                .ok_or_else(|| ServerError::invalid("provide the previous project definition"))?;
            app.projects.remove(alias, previous)?;
            Ok(json_response(json!({"removed":true})))
        }
        ("GET", ["v1", "memory"]) => memory_list(app, query),
        ("POST", ["v1", "memory", "facts"]) => {
            let mut request: Value =
                decode(body, &["level", "scope", "text", "tags", "pinned", "force"])?;
            let force = request
                .as_object_mut()
                .and_then(|o| o.remove("force"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let draft: Draft = serde_json::from_value(request.clone())
                .map_err(|e| ServerError::invalid(e.to_string()))?;
            if draft.level == "session" {
                let session = app.sessions.get(&draft.scope)?;
                request["force"] = json!(force);
                return Ok(json_response(session.memory_add(client, request)?));
            }
            Ok(json_response(json!(app.memory.add(draft, by, force)?.fact)))
        }
        ("POST", ["v1", "memory", "facts", id]) => {
            let mut request: Value = decode(
                body,
                &[
                    "text",
                    "tags",
                    "pinned",
                    "forgotten",
                    "level",
                    "scope",
                    "verify",
                    "reason",
                    "session",
                    "revert",
                ],
            )?;
            let session = request
                .as_object_mut()
                .and_then(|o| o.remove("session"))
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            if !session.is_empty() {
                let owner = app.sessions.get(&session)?;
                if owner.memory_facts(true).iter().any(|fact| fact.id == *id) {
                    return Ok(json_response(owner.memory_change(client, id, request)?));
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
                let version = ev_store::memory::apply(&fact, edit.clone(), by.clone(), now)?;
                let moved = owner.take_fact(client, version)?;
                app.memory.change(id, edit, by)?;
                return Ok(json_response(json!(moved)));
            }
            let versions = if let Some(revert) = revert.filter(|v| !v.is_null()) {
                app.memory.revert(
                    id,
                    serde_json::from_value(revert)
                        .map_err(|_| ServerError::invalid("revert must be a timestamp"))?,
                    by,
                )?
            } else {
                app.memory.change(id, edit, by)?
            };
            Ok(json_response(json!(
                versions
                    .last()
                    .ok_or_else(|| ServerError::internal("fact change recorded no version"))?
                    .fact
            )))
        }
        ("GET", ["v1", "memory", "facts", id, "history"]) => {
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
        ("GET", ["v1", "memory", "proposals"]) => {
            Ok(json_response(json!({"proposals":app.memory.proposals()?})))
        }
        ("POST", ["v1", "memory", "proposals", id]) => {
            let request: Decision = decode(body, &["accept"])?;
            let proposal = app
                .memory
                .proposal(id)?
                .ok_or_else(|| ServerError::not_found("no open proposal"))?;
            if proposal.status != "open" {
                return Err(ServerError::not_found("no open proposal"));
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
                if proposal.session.is_empty() {
                    app.memory.change(&proposal.fact, edit, by)?;
                } else {
                    app.sessions.get(&proposal.session)?.memory_change(
                        client,
                        &proposal.fact,
                        serde_json::to_value(edit)
                            .map_err(|e| ServerError::invalid(e.to_string()))?,
                    )?;
                }
            }
            Ok(json_response(json!(app.memory.decide(
                id,
                request.accept,
                client
            )?)))
        }
        ("GET", ["v1", "memory", "digest"]) => {
            Ok(json_response(json!({"projects":app.memory.digests()?})))
        }
        ("GET", ["v1", "memory", "versions"]) => Ok(json_response(
            json!({"versions":app.memory.project_versions(query.get("project").map_or("",String::as_str))?}),
        )),
        _ => Err(ServerError::not_found("unknown store route")),
    }
}
fn project(alias: &str, definition: &Definition) -> Value {
    json!({"alias":alias,"repository":definition.repository,"base_branch":definition.base_branch,"repository_key":definition.identity(),"endpoint_hash":definition.endpoint_hash()})
}
fn memory_list(app: &App, query: &HashMap<String, String>) -> Result<Response, ServerError> {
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
struct ProjectMutation {
    #[serde(default)]
    definition: Option<Definition>,
    previous: Option<Definition>,
}
#[derive(Deserialize)]
struct Decision {
    accept: bool,
}
