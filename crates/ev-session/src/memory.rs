use crate::ErrorCode;
use crate::error::dirty_as_invalid;
use crate::journal::AppendClass;
use crate::{Arc, BTreeMap, Inner, Result, Session, SessionError, Value, json, lock, text};
use ev_protocol::{
    Fact, FactSource, Version,
    authority::{MessageRecord, ReplayTarget},
};
use ev_store::memory::{self, Draft, Edit, Pool};
use serde::Deserialize as _;

impl Session {
    pub fn project(&self) -> String {
        let owner = lock(&self.inner);
        project_key(&owner.state.session)
    }
    pub fn memory_facts(&self, all: bool) -> Vec<Fact> {
        let owner = lock(&self.inner);
        owner
            .state
            .memory_order
            .iter()
            .filter_map(|id| owner.state.memory.get(id))
            .filter_map(|v| serde_json::from_value::<Fact>(v.clone()).ok())
            .filter(|f| all || (!f.forgotten && f.level == "session"))
            .collect()
    }
    pub fn memory_history(&self, id: &str) -> Vec<Version> {
        self.events_mentioning("\"memory\"")
            .iter()
            .filter(|e| text(e, "type") == "memory" && text(&e["memory"], "id") == id)
            .filter_map(|e| Version::deserialize(&e["memory"]).ok())
            .collect()
    }
    pub fn memory_add(&self, client: &str, mut request: Value) -> Result<Value> {
        let _edit = lock(&self.memory_edits);
        let force = request["force"].as_bool().unwrap_or(false);
        let draft = if let Some(draft) = request.get_mut("draft") {
            draft.take()
        } else {
            if let Some(object) = request.as_object_mut() {
                object.remove("force");
            }
            request
        };
        let draft: Draft = serde_json::from_value(draft)?;
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        self.add_fact(
            &mut owner,
            draft,
            FactSource {
                client: client.into(),
                ..Default::default()
            },
            force,
        )
        .and_then(|f| serde_json::to_value(f).map_err(Into::into))
    }
    fn add_fact(
        &self,
        owner: &mut Inner,
        mut draft: Draft,
        source: FactSource,
        force: bool,
    ) -> Result<Fact> {
        let facts: Vec<_> = owner
            .state
            .session_facts()
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Fact>(v).ok())
            .collect();
        if facts.len() >= memory::MAX_SESSION {
            return Err(SessionError::conflict(
                "this session holds 100 facts; forget some first",
            ));
        }
        if !force && facts.iter().any(|f| memory::similar(&f.text, &draft.text)) {
            return Err(SessionError::conflict(
                "a similar session fact exists; update it instead",
            ));
        }
        draft.level = "session".into();
        draft.scope = text(&owner.state.session, "id").into();
        let version = memory::new_fact(draft, source, chrono::Utc::now().fixed_offset())
            .map_err(dirty_as_invalid)?;
        self.append_memory(owner, &version)?;
        Ok(version.fact)
    }
    pub fn memory_change(
        self: &Arc<Self>,
        client: &str,
        id: &str,
        request: Value,
    ) -> Result<Value> {
        let edit = lock(&self.memory_edits);
        let result = self.memory_change_inner(client, id, request);
        drop(edit);
        self.start_turn();
        result
    }
    fn memory_change_inner(&self, client: &str, id: &str, request: Value) -> Result<Value> {
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        let old: Fact = owner
            .state
            .memory
            .get(id)
            .ok_or_else(|| SessionError::new(ErrorCode::NotFound, "no such session fact"))
            .and_then(|v| Fact::deserialize(v).map_err(Into::into))?;
        if old.level != "session" {
            return Err(SessionError::new(
                ErrorCode::NotFound,
                format!(
                    "the fact moved out of this session to {} memory; edit it there",
                    old.level
                ),
            ));
        }
        let source = FactSource {
            client: client.into(),
            ..Default::default()
        };
        let now = old
            .updated
            .map_or(chrono::Utc::now().fixed_offset(), |previous| {
                memory::after(previous, chrono::Utc::now().fixed_offset())
            });
        let version = if let Some(updated) = request.get("revert").and_then(Value::as_str) {
            let old_version = owner
                .journal
                .mentioning("\"memory\"")
                .filter(|e| text(e, "type") == "memory" && text(&e["memory"], "id") == id)
                .filter_map(|e| serde_json::from_value::<Version>(e["memory"].clone()).ok())
                .find(|v| {
                    v.fact.updated.is_some_and(|t| {
                        t.to_rfc3339() == updated
                            || updated.parse::<ev_protocol::Time>().ok() == Some(t)
                    })
                })
                .ok_or_else(|| {
                    SessionError::new(ErrorCode::NotFound, "fact has no version at that time")
                })?;
            let mut fact = old_version.fact;
            fact.updated = Some(now);
            fact.created = old.created;
            fact.source = old.source.clone();
            Version {
                fact,
                change: "revert".into(),
                by: source,
                reason: String::new(),
                seq: 0,
            }
        } else {
            let mut edit: Edit =
                serde_json::from_value(request.get("edit").cloned().unwrap_or(request))?;
            if edit.level == "session" {
                edit.scope = text(&owner.state.session, "id").into();
            }
            if edit.level == "project" && edit.scope.is_empty() {
                edit.scope = project_key(&owner.state.session);
            }
            if edit.level == "machine" {
                edit.scope.clear();
            }
            memory::apply(&old, edit, source, now).map_err(dirty_as_invalid)?
        };
        if version.fact.level == "session" {
            validate_session_fact(&owner, &version.fact)?;
        }
        if version.fact.level != "session" {
            let store = self
                .config
                .memory
                .as_ref()
                .ok_or_else(|| SessionError::unavailable("memory store is disabled"))?;
            if owner.saving {
                return Err(SessionError::conflict(
                    "another save is in progress; retry after it finishes",
                ));
            }
            owner.saving = true;
            drop(owner);
            let stored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                store.receive_move(version.clone())
            }))
            .map_err(|_| SessionError::unavailable("memory store failed internally"))
            .and_then(|result| result.map_err(dirty_as_invalid));
            owner = lock(&self.inner);
            owner.saving = false;
            self.changed.notify_all();
            stored?;
        }
        self.append_memory(&mut owner, &version)?;
        Ok(json!(version.fact))
    }
    pub fn take_fact(&self, client: &str, mut version: Version) -> Result<Fact> {
        let _edit = lock(&self.memory_edits);
        let mut owner = lock(&self.inner);
        if owner.state.closed || owner.stopping {
            return Err(SessionError::closed());
        }
        self.action(&owner, client)?;
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        if owner.state.session_facts().len() >= memory::MAX_SESSION
            && !owner.state.memory.contains_key(&version.fact.id)
        {
            return Err(SessionError::conflict(
                "this session holds 100 facts; forget some first",
            ));
        }
        version.fact.level = "session".into();
        version.fact.scope = text(&owner.state.session, "id").into();
        version.change = "move".into();
        version.fact.forgotten = false;
        validate_session_fact(&owner, &version.fact)?;
        self.append_memory(&mut owner, &version)?;
        Ok(version.fact)
    }
    fn append_memory(&self, owner: &mut Inner, version: &Version) -> Result<()> {
        self.append(
            owner,
            "memory",
            "memory",
            json!(version),
            AppendClass::Normal,
        )?;
        // a proposal the store keeps may quote the text this replaced.
        if let Some(store) = &self.config.memory {
            store.session_fact_written();
        }
        Ok(())
    }
    /// Recall against the same checkpoint projection as the next request.
    pub(crate) fn recall(&self, target: ReplayTarget<'_>, query: &str, fresh: bool) -> Result<()> {
        self.recall_memory(target, Some((query, fresh)))
    }

    pub(crate) fn recall_corrections(&self, target: ReplayTarget<'_>) -> Result<()> {
        self.recall_memory(target, None)
    }

    fn recall_memory(
        &self,
        target: ReplayTarget<'_>,
        selection: Option<(&str, bool)>,
    ) -> Result<()> {
        let Some(store) = &self.config.memory else {
            return Ok(());
        };
        // decode after the lock: a copied line record shares its bytes.
        let (checkpoint, records, session_facts, project, turn, budget) = {
            let owner = lock(&self.inner);
            let start = owner.state.conversation_start(target);
            let records: Vec<_> = owner.state.memory_records(start).cloned().collect();
            let checkpoint = owner.state.checkpoint_memory(start);
            if selection.is_none() && records.is_empty() && checkpoint.is_none() {
                return Ok(());
            }
            (
                checkpoint,
                records,
                owner.state.session_facts(),
                recall_project(&owner.state.session).to_owned(),
                owner.state.turn.clone(),
                if owner.state.session["parent"].is_object() {
                    memory::CHILD_BUDGET
                } else {
                    memory::FIRST_BUDGET
                },
            )
        };
        let mut pool = Pool {
            facts: session_facts
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect(),
            project,
            machine: store.machine().to_owned(),
        };
        if !pool.project.is_empty() {
            pool.facts.extend(
                store
                    .facts("project", &pool.project, false)
                    .map_err(dirty_as_invalid)?,
            );
        }
        pool.facts.extend(
            store
                .facts("machine", "", false)
                .map_err(dirty_as_invalid)?,
        );
        // the checkpoint is evidence for corrections, not a guarantee that
        // unchanged facts survived. Leave their ordinary recall policy alone.
        let current =
            pool.current_facts(records.len() + checkpoint.as_ref().map_or(0, |facts| facts.len()));
        let mut stale: BTreeMap<_, _> = checkpoint
            .iter()
            .flat_map(|facts| facts.iter())
            .filter(|(_, fact)| current.needs_correction(fact))
            .map(|(id, fact)| (id.clone(), fact.clone()))
            .collect();
        let mut seen = BTreeMap::new();
        for record in &records {
            record.observe_memory(&mut seen, |id| {
                stale.remove(id);
            });
        }
        let first_recall = seen.is_empty();
        seen.append(&mut stale);
        let recall = match selection {
            Some((query, fresh)) => current.recall(&seen, query, budget, fresh || first_recall),
            None => current.corrections(&seen),
        };
        if recall.facts.is_empty() && recall.forgotten.is_empty() {
            return Ok(());
        }
        let body = memory::recall_text(&recall, &pool, &seen);
        let mut owner = lock(&self.inner);
        if owner.state.turn != turn || turn.is_none() {
            return Ok(());
        }
        self.append(
            &mut owner,
            "message",
            "message",
            json!({"role":"user","text":body,"memory":recall}),
            AppendClass::Normal,
        )
    }
    /// Carry only corrections to facts the compactor's prefix already shows.
    pub(crate) fn compaction_memory_corrections(
        &self,
        start: usize,
        split: usize,
        end: usize,
    ) -> Option<String> {
        let store = self.config.memory.as_ref()?;
        let (checkpoint, prefix, suffix, project) = {
            let owner = lock(&self.inner);
            let collect = |range| {
                owner
                    .state
                    .memory_records_in(range)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let suffix = collect(split..end);
            if suffix.is_empty() {
                return None;
            }
            (
                owner.state.checkpoint_memory(start),
                collect(start..split),
                suffix,
                recall_project(&owner.state.session).to_owned(),
            )
        };
        let mut seen = checkpoint.as_deref().cloned().unwrap_or_default();
        fold_seen(&mut seen, &prefix);
        if seen.is_empty() {
            return None;
        }
        let mut latest = seen.clone();
        fold_seen(&mut latest, &suffix);
        let pool = Pool {
            facts: latest.into_values().collect(),
            project,
            machine: store.machine().to_owned(),
        };
        let recall = pool.current_facts(seen.len()).corrections(&seen);
        (!recall.facts.is_empty() || !recall.forgotten.is_empty())
            .then(|| memory::recall_text(&recall, &pool, &seen))
    }

    pub(crate) fn memory_tool(&self, call: &ev_protocol::model::ToolCall) -> ev_tools::ToolResult {
        let _edit = lock(&self.memory_edits);
        let action = text(&call.arguments, "action");
        let outcome = if action == "search" && text(&call.arguments, "level").is_empty() {
            self.search_every_level(text(&call.arguments, "query"))
        } else {
            let level = match text(&call.arguments, "level") {
                "" => "session",
                level => level,
            };
            let scope = if level == "session" {
                text(&lock(&self.inner).state.session, "id").to_owned()
            } else if level == "project" {
                self.project()
            } else {
                String::new()
            };
            let source = {
                let owner = lock(&self.inner);
                FactSource {
                    session: text(&owner.state.session, "id").into(),
                    turn: owner.state.turn.clone().unwrap_or_default(),
                    call: call.id.clone(),
                    ..Default::default()
                }
            };
            if level == "session" {
                self.session_memory_tool(call, action, scope, source)
            } else {
                self.scoped_memory_tool(call, action, level, &scope, source)
            }
        };
        match outcome {
            Ok(mut facts) => {
                let limited =
                    action == "search" && facts.as_array().is_some_and(|facts| facts.len() > 20);
                if action == "search"
                    && let Some(facts) = facts.as_array_mut()
                {
                    facts.truncate(20);
                }
                let mut evidence = json!({"action":action,"facts":facts});
                if action == "search" {
                    evidence["limited"] = json!(limited);
                    evidence["limit"] = json!(20);
                }
                ev_tools::ToolResult {
                    text: evidence.to_string(),
                    facts: serde_json::from_value(json!({"memory":evidence})).ok(),
                    ..Default::default()
                }
            }
            Err(error) => ev_tools::ToolResult::failure(error),
        }
    }
    /// Searches what recall reads: the session's facts, and its project's
    /// and the machine's when a store keeps them.
    fn search_every_level(&self, query: &str) -> Result<Value> {
        let mut facts = self.memory_facts(false);
        if let Some(store) = &self.config.memory {
            let project = self.project();
            if !project.is_empty() {
                facts.extend(
                    store
                        .facts("project", &project, false)
                        .map_err(dirty_as_invalid)?,
                );
            }
            facts.extend(
                store
                    .facts("machine", "", false)
                    .map_err(dirty_as_invalid)?,
            );
        }
        Ok(json!(
            memory::search(&facts, query, 21).map_err(dirty_as_invalid)?
        ))
    }
    fn session_memory_tool(
        &self,
        call: &ev_protocol::model::ToolCall,
        action: &str,
        scope: String,
        source: FactSource,
    ) -> Result<Value> {
        match action {
            "search" => Ok(json!(
                memory::search(
                    &self.memory_facts(false),
                    text(&call.arguments, "query"),
                    21
                )
                .map_err(dirty_as_invalid)?
            )),
            "add" => {
                let draft = Draft {
                    level: "session".into(),
                    scope,
                    text: text(&call.arguments, "text").into(),
                    tags: Vec::deserialize(&call.arguments["tags"]).unwrap_or_default(),
                    pinned: false,
                };
                let mut owner = lock(&self.inner);
                Ok(json!(vec![
                    self.add_fact(&mut owner, draft, source, false)?
                ]))
            }
            "update" | "forget" => {
                let mut owner = lock(&self.inner);
                let id = text(&call.arguments, "id");
                let old: Fact = serde_json::from_value(
                    owner
                        .state
                        .memory
                        .get(id)
                        .ok_or_else(|| missing_fact(call, &scope))?
                        .clone(),
                )?;
                let edit = requested_edit(action, &call.arguments)?;
                let version = memory::apply(&old, edit, source, chrono::Utc::now().fixed_offset())
                    .map_err(dirty_as_invalid)?;
                validate_session_fact(&owner, &version.fact)?;
                self.append_memory(&mut owner, &version)?;
                Ok(json!(vec![version.fact]))
            }
            _ => Err(SessionError::invalid(
                "memory action must be add, update, forget, or search",
            )),
        }
    }
    fn scoped_memory_tool(
        &self,
        call: &ev_protocol::model::ToolCall,
        action: &str,
        level: &str,
        scope: &str,
        source: FactSource,
    ) -> Result<Value> {
        let store = self
            .config
            .memory
            .as_ref()
            .ok_or_else(|| SessionError::unavailable("memory is disabled"))?;
        match action {
            "search" => Ok(json!(
                store
                    .search(level, scope, text(&call.arguments, "query"), 21)
                    .map_err(dirty_as_invalid)?
            )),
            "add" => {
                let draft = Draft {
                    level: level.into(),
                    scope: scope.into(),
                    text: text(&call.arguments, "text").into(),
                    tags: Vec::deserialize(&call.arguments["tags"]).unwrap_or_default(),
                    pinned: false,
                };
                Ok(json!(vec![
                    store
                        .add(draft, source, false)
                        .map_err(dirty_as_invalid)?
                        .fact
                ]))
            }
            "update" | "forget" => {
                let id = text(&call.arguments, "id");
                let fact = store
                    .get(id)
                    .map_err(dirty_as_invalid)?
                    .ok_or_else(|| missing_fact(call, scope))?;
                if fact.level != level || (level == "project" && fact.scope != scope) {
                    return Err(SessionError::invalid(format!(
                        "fact does not belong to requested level {level}; update/forget must match the fact's level and scope; search that level first"
                    )));
                }
                let edit = requested_edit(action, &call.arguments)?;
                Ok(json!(
                    store
                        .change(id, edit, source)
                        .map_err(dirty_as_invalid)?
                        .into_iter()
                        .map(|v| v.fact)
                        .collect::<Vec<_>>()
                ))
            }
            _ => Err(SessionError::invalid(
                "memory action must be add, update, forget, or search",
            )),
        }
    }
}
impl crate::Manager {
    /// The text of a session's fact as its journal has it now, read without
    /// loading the session. `None` when no memory record names the fact.
    pub fn session_fact_text(&self, session: &str, fact: &str) -> Result<Option<String>> {
        if let Some(session) = self.loaded(session) {
            let owner = lock(&session.inner);
            let fact = owner.state.memory.get(fact);
            return Ok(fact.map(|fact| text(fact, "text").to_owned()));
        }
        self.passive(session, |_, lines| {
            let mentions = memchr::memmem::Finder::new(fact.as_bytes());
            lines
                .iter()
                .rev()
                .filter(|line| mentions.find(line).is_some())
                .map(|line| crate::journal::decode(line))
                .find(|event| {
                    text(event, "type") == "memory" && text(&event["memory"], "id") == fact
                })
                .map(|event| text(&event["memory"], "text").to_owned())
        })
    }
}
fn missing_fact(call: &ev_protocol::model::ToolCall, scope: &str) -> SessionError {
    let level = match text(&call.arguments, "level") {
        "" => "session",
        level => level,
    };
    SessionError::new(
        ErrorCode::NotFound,
        format!(
            "no fact {} in requested level {level} and current scope {scope:?}; level defaults to session; search the intended level, then retry with that level and returned id",
            text(&call.arguments, "id")
        ),
    )
}
/// The change an update or forget tool call asks of a fact. An update
/// changes what the call names and keeps the rest.
fn requested_edit(action: &str, arguments: &Value) -> Result<Edit> {
    let mut edit = Edit {
        reason: text(arguments, "reason").into(),
        ..Default::default()
    };
    if action == "forget" {
        edit.forgotten = Some(true);
        return Ok(edit);
    }
    let named = |key| arguments.get(key).filter(|value| !value.is_null());
    // an empty text is named, and stays the error it was.
    edit.text = named("text").map(|_| text(arguments, "text").into());
    edit.tags = named("tags")
        .map(Vec::deserialize)
        .transpose()
        .map_err(|_| SessionError::invalid("tags must be a list of words"))?;
    // an edit that changes nothing would still write a version, and a
    // project's versions sync to every machine.
    if edit.text.is_none() && edit.tags.is_none() && edit.reason.trim().is_empty() {
        return Err(SessionError::invalid(
            "update needs text, tags, or a reason: pass what should change; what you omit stays as it is",
        ));
    }
    Ok(edit)
}

fn recall_project(session: &Value) -> &str {
    let repository = text(&session["discovery"], "repository");
    if repository.is_empty() {
        text(session, "repository")
    } else {
        repository
    }
}

fn fold_seen(seen: &mut BTreeMap<String, Fact>, records: &[MessageRecord]) {
    for record in records {
        record.observe_memory(seen, |_| {});
    }
}

fn project_key(session: &Value) -> String {
    let managed = text(&session["discovery"], "repository");
    if managed.is_empty() {
        text(session, "repository").to_owned()
    } else {
        managed.to_owned()
    }
}
fn validate_session_fact(owner: &Inner, fact: &Fact) -> Result<()> {
    if fact.forgotten {
        return Ok(());
    }
    let others = owner.state.session_facts();
    if !others.iter().any(|value| text(value, "id") == fact.id)
        && others.len() >= memory::MAX_SESSION
    {
        return Err(SessionError::conflict(
            "this session holds 100 facts; forget some first",
        ));
    }
    if others.iter().any(|value| {
        text(value, "id") != fact.id && memory::similar(text(value, "text"), &fact.text)
    }) {
        return Err(SessionError::conflict(
            "a similar session fact exists; update it instead",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod recall_eval;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Manager, new_id};
    use ev_protocol::Recall;
    use std::fs;

    #[test]
    fn memory_search_reports_exact_limit_and_scope_recovery() {
        let root = std::env::temp_dir().join(format!("ev-memory-limits-{}", new_id()));
        let manager = Manager::open(Config::new(root.join("sessions"))).unwrap();
        let id = new_id();
        let session = manager.create_raw(json!({"id":id,"cwd":root,"settings":{"provider":"codex","model":"test","permissions":"ask"}}), Vec::new()).unwrap();
        let call = |arguments| ev_protocol::model::ToolCall {
            id: "memory-call".into(),
            name: "memory".into(),
            arguments,
        };
        for count in 1..=21 {
            let mut owner = lock(&session.inner);
            session.append(&mut owner,"memory","memory",json!({"id":format!("fact{count}"),"level":"session","scope":id,"text":format!("note {count}")}),AppendClass::Normal).unwrap();
            drop(owner);
            if count >= 20 {
                let result = session.memory_tool(&call(json!({"action":"search"})));
                assert!(!result.failed, "{}", result.text);
                let value: Value = serde_json::from_str(&result.text).unwrap();
                assert_eq!(value["facts"].as_array().unwrap().len(), 20);
                assert_eq!(value["limit"], 20);
                assert_eq!(value["limited"], count == 21);
            }
        }
        let result = session.memory_tool(&call(json!({"action":"forget","id":"not-here"})));
        assert!(result.failed);
        assert!(result.text.contains("requested level session"));
        assert!(result.text.contains("search the intended level"));
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_search_without_a_level_reads_every_level_the_session_sees() {
        let root = std::env::temp_dir().join(format!("ev-memory-search-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let store = Arc::new(ev_store::memory::Store::open(root.join("memory"), "here").unwrap());
        let mut config = Config::new(root.join("sessions"));
        config.memory = Some(store.clone());
        let manager = Manager::open(config).unwrap();
        let session = manager.create_raw(json!({"id":new_id(),"cwd":root,"repository":"github.com/example/project","settings":{"permissions":"ask","provider":"codex","model":"test-model"}}), Vec::new()).unwrap();
        let memory = |arguments: Value| {
            let result = session.memory_tool(&ev_protocol::model::ToolCall {
                id: "memory-call".into(),
                name: "memory".into(),
                arguments,
            });
            assert!(!result.failed, "{}", result.text);
            let value: Value = serde_json::from_str(&result.text).unwrap();
            let mut found: Vec<_> = value["facts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|fact| {
                    (
                        text(fact, "level").to_owned(),
                        text(fact, "text").to_owned(),
                    )
                })
                .collect();
            found.sort();
            found
        };
        for (level, text) in [
            ("session", "Deploy notes live in this conversation"),
            ("project", "Deploy runs from the release branch"),
            ("machine", "Deploy keys sit in the system keychain"),
        ] {
            memory(json!({"action":"add","level":level,"text":text}));
        }
        // another project's fact is not this session's to read.
        store
            .add(
                Draft {
                    level: "project".into(),
                    scope: "github.com/example/other".into(),
                    text: "Deploy elsewhere needs a different token".into(),
                    ..Draft::default()
                },
                FactSource::default(),
                false,
            )
            .unwrap();
        let every = [
            (
                "machine".to_owned(),
                "Deploy keys sit in the system keychain".to_owned(),
            ),
            (
                "project".to_owned(),
                "Deploy runs from the release branch".to_owned(),
            ),
            (
                "session".to_owned(),
                "Deploy notes live in this conversation".to_owned(),
            ),
        ];
        assert_eq!(memory(json!({"action":"search","query":"deploy"})), every);
        assert_eq!(memory(json!({"action":"search"})), every);
        assert_eq!(
            memory(json!({"action":"search","query":"release branch"})),
            every[1..2]
        );
        // a named level still reads that level alone.
        for (index, level) in ["machine", "project", "session"].into_iter().enumerate() {
            assert_eq!(
                memory(json!({"action":"search","level":level,"query":"deploy"})),
                every[index..=index]
            );
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_update_changes_only_what_it_names_and_a_bare_one_writes_nothing() {
        let root = std::env::temp_dir().join(format!("ev-memory-update-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let store = Arc::new(ev_store::memory::Store::open(root.join("memory"), "here").unwrap());
        let mut config = Config::new(root.join("sessions"));
        config.memory = Some(store.clone());
        let manager = Manager::open(config).unwrap();
        let session = manager.create_raw(json!({"id":new_id(),"cwd":root,"settings":{"permissions":"ask","provider":"codex","model":"test-model"}}), Vec::new()).unwrap();
        let memory = |arguments: Value| {
            session.memory_tool(&ev_protocol::model::ToolCall {
                id: "memory-call".into(),
                name: "memory".into(),
                arguments,
            })
        };
        // a session fact is journaled; a machine fact goes through the store.
        for level in ["session", "machine"] {
            let history = |id: &str| {
                if level == "session" {
                    session.memory_history(id)
                } else {
                    store.history(id).unwrap()
                }
            };
            let changed = |mut arguments: Value| {
                arguments["level"] = json!(level);
                let result = memory(arguments);
                assert!(!result.failed, "{level}: {}", result.text);
                let value: Value = serde_json::from_str(&result.text).unwrap();
                Fact::deserialize(&value["facts"][0]).unwrap()
            };
            let refused = |mut arguments: Value| {
                arguments["level"] = json!(level);
                let result = memory(arguments);
                assert!(result.failed, "{level}: {}", result.text);
                result.text
            };
            let text = format!("The {level} build needs the nightly toolchain");
            let id = changed(json!({"action":"add","text":text,"tags":["build"]})).id;

            let fact = changed(json!({"action":"update","id":id,"tags":["Rust","toolchain"]}));
            assert_eq!(fact.text, text, "{level}");
            assert_eq!(fact.tags, ["rust", "toolchain"], "{level}");

            let next = format!("The {level} build needs the stable toolchain");
            let fact = changed(
                json!({"action":"update","id":id,"text":next,"reason":"nightly was dropped"}),
            );
            assert_eq!(fact.text, next, "{level}");
            assert_eq!(fact.tags, ["rust", "toolchain"], "{level}");
            assert_eq!(
                history(&id).last().unwrap().reason,
                "nightly was dropped",
                "{level}"
            );

            let versions = history(&id).len();
            for bare in [
                json!({"action":"update","id":id}),
                json!({"action":"update","id":id,"text":null,"tags":null,"reason":" "}),
            ] {
                let error = refused(bare);
                assert!(
                    error.contains("update needs text, tags, or a reason"),
                    "{level}: {error}"
                );
            }
            let error = refused(json!({"action":"update","id":id,"text":""}));
            assert!(
                error.contains("the fact's text is empty"),
                "{level}: {error}"
            );
            let error = refused(json!({"action":"update","id":id,"tags":"rust"}));
            assert!(error.contains("tags must be a list"), "{level}: {error}");
            assert_eq!(history(&id).len(), versions, "{level}: a refusal wrote");

            let fact = changed(json!({"action":"forget","id":id,"reason":"the build moved"}));
            assert!(fact.forgotten, "{level}");
            assert_eq!(
                history(&id).last().unwrap().reason,
                "the build moved",
                "{level}"
            );
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_quoting_edit_of_a_session_fact_is_checked_where_the_fact_is_written() {
        let root = std::env::temp_dir().join(format!("ev-memory-quoted-{}", new_id()));
        let manager = Manager::open(Config::new(root.join("sessions"))).unwrap();
        let session = manager.create_raw(json!({"id":new_id(),"cwd":root,"settings":{"permissions":"ask","provider":"codex","model":"test-model"}}), Vec::new()).unwrap();
        let add = |words: &str| {
            let fact = json!({"level":"session","text":words,"force":true});
            let fact = session.memory_add("editor", fact).unwrap();
            text(&fact, "id").to_owned()
        };
        let edit =
            |id: &str, edit: Value| session.memory_change("editor", id, json!({"edit":edit}));
        // what accepting a forget proposal about `was` sends.
        let forget = |id: &str, was: &str| edit(id, json!({"forgotten":true,"quoted":was}));
        let refusal = |id: &str, was: &str| {
            let error = forget(id, was).unwrap_err();
            assert_eq!(error.code, ErrorCode::Conflict, "{}", error.message);
            error.message
        };
        let was = "Run journal benchmarks on persistent storage";
        let id = add(was);

        // the accept saw `was`; a person's edit lands before its change does.
        let now = "Journal benchmarks need a tmpfs since the storage move";
        edit(&id, json!({"text":now})).unwrap();
        let versions = session.memory_history(&id).len();
        assert!(refusal(&id, was).starts_with("the fact changed after this was proposed"));
        // and so does a pin.
        edit(&id, json!({"pinned":true})).unwrap();
        assert!(refusal(&id, now).starts_with("the fact is pinned now"));
        assert_eq!(session.memory_history(&id).len(), versions + 1);

        // raced, a forget only ever removes the text it quotes.
        for round in 0..24 {
            let was = format!("alpha{round} bravo{round} charlie{round} delta{round}");
            let now = format!("echo{round} foxtrot{round} golf{round} hotel{round}");
            let id = add(&was);
            let start = std::sync::Barrier::new(2);
            let raced = std::thread::scope(|scope| {
                let racer = scope.spawn(|| {
                    start.wait();
                    forget(&id, &was)
                });
                start.wait();
                edit(&id, json!({"text":now})).unwrap();
                racer.join().unwrap()
            });
            match raced {
                Ok(fact) => assert_eq!(text(&fact, "text"), was, "round {round}"),
                Err(error) => assert_eq!(error.code, ErrorCode::Conflict, "round {round}"),
            }
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_fork_owns_the_session_facts_it_copies_and_recalls_none_again() {
        let root = std::env::temp_dir().join(format!("ev-memory-fork-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.memory = Some(Arc::new(
            ev_store::memory::Store::open(root.join("memory"), "here").unwrap(),
        ));
        let manager = Manager::open(config).unwrap();
        let id = new_id();
        let session = manager.create_raw(json!({"id":id,"cwd":root,"instructions":"test","settings":{"permissions":"ask","provider":"codex","model":"test-model"}}), Vec::new()).unwrap();
        let record = |session: &Session, kind: &str, key: &str, value: Value| {
            let mut owner = lock(&session.inner);
            session
                .append(&mut owner, kind, key, value, AppendClass::Normal)
                .unwrap();
        };
        let turn = |session: &Session| {
            let input = new_id();
            record(
                session,
                "input",
                "input",
                json!({"id":input,"text":"question","mode":"queue"}),
            );
            record(session, "turn.start", "turn_start", json!({"id":new_id()}));
            record(
                session,
                "message",
                "message",
                json!({"role":"user","text":"question","input":input}),
            );
        };
        // a version as journals have always held it: the fact's fields lie
        // beside the change, with no `fact` object around them.
        record(
            &session,
            "memory",
            "memory",
            json!({"id":"m00000000a1","level":"session","scope":id,"text":"alpha note","change":"add","by":{"client":"test"}}),
        );
        turn(&session);
        let added = session.memory_tool(&ev_protocol::model::ToolCall {
            id: "memory-call".into(),
            name: "memory".into(),
            arguments: json!({"action":"add","text":"bravo detail"}),
        });
        assert!(!added.failed, "{}", added.text);
        session
            .recall(
                ReplayTarget::Native {
                    provider: "codex",
                    model: "test-model",
                },
                "question",
                true,
            )
            .unwrap();
        record(
            &session,
            "message",
            "message",
            json!({"role":"assistant","text":"answer"}),
        );
        let boundary = lock(&session.inner).state.last_seq;
        let shown =
            session.events()[usize::try_from(boundary).unwrap() - 2]["message"]["memory"]["facts"]
                .as_array()
                .map(Vec::len);
        assert_eq!(shown, Some(2));

        let target = new_id();
        let fork = manager.fork(&id, &target, boundary).unwrap();
        let facts = fork.memory_facts(false);
        assert_eq!(facts.len(), 2);
        assert!(facts.iter().all(|fact| fact.scope == target));
        // the source keeps its own.
        assert!(
            session
                .memory_facts(false)
                .iter()
                .all(|fact| fact.scope == id)
        );
        turn(&fork);
        let before = fork.events().len();
        fork.recall(
            ReplayTarget::Native {
                provider: "codex",
                model: "test-model",
            },
            "question",
            false,
        )
        .unwrap();
        let events = fork.events();
        assert_eq!(
            events.len(),
            before,
            "the fork recalled a fact it had already shown: {}",
            events[events.len() - 1]
        );
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recall_reads_only_what_the_conversation_showed_since_compaction() {
        let root = std::env::temp_dir().join(format!("ev-recall-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.memory = Some(Arc::new(
            ev_store::memory::Store::open(root.join("memory"), "here").unwrap(),
        ));
        let manager = Manager::open(config).unwrap();
        let id = new_id();
        let session = manager.create_raw(json!({"id":id,"cwd":root,"instructions":"test","settings":{"permissions":"ask","provider":"codex","model":"test-model"}}), Vec::new()).unwrap();
        let fact =
            |fact: &str, text: &str| json!({"id":fact,"level":"session","scope":id,"text":text});
        let record = |kind: &str, key: &str, value: Value| {
            let mut owner = lock(&session.inner);
            session
                .append(&mut owner, kind, key, value, AppendClass::Normal)
                .unwrap();
        };
        let call = |name: &str, facts: Value| {
            let call = new_id();
            record(
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":call,"name":name,"arguments":{}}]}),
            );
            record(
                "message",
                "message",
                json!({"role":"tool","tool_call_id":call,"text":"ok","facts":{"memory":{"action":"save","facts":facts}}}),
            );
        };
        for (key, text) in [
            ("a", "alpha current"),
            ("b", "bravo note"),
            ("d", "delta note"),
        ] {
            record("memory", "memory", fact(key, text));
        }
        let input = new_id();
        record(
            "input",
            "input",
            json!({"id":input,"text":"bravo please","mode":"queue"}),
        );
        record("turn.start", "turn_start", json!({"id":new_id()}));
        record(
            "message",
            "message",
            json!({"role":"user","text":"bravo please","input":input}),
        );
        // before the compaction start: none of this counts as seen.
        record(
            "message",
            "message",
            json!({"role":"user","text":"r1","memory":{"facts":[fact("a","alpha old"),fact("b","bravo note")],"forgotten":["d"]}}),
        );
        call("memory", json!([fact("c", "charlie note")]));
        let start = lock(&session.inner).state.message_records.len();
        record(
            "compact",
            "compact",
            json!({"start":start,"summary":"earlier"}),
        );
        // after it: a stale a, b then forgotten, an unknown e, and d.
        record(
            "message",
            "message",
            json!({"role":"user","text":"r2","memory":{"facts":[fact("a","alpha old"),fact("b","bravo note"),fact("e","echo note")],"forgotten":["b"]}}),
        );
        call("memory", json!([fact("d", "delta note")]));
        let query = session.recall_query();
        assert_eq!(query, "bravo please");
        session
            .recall(
                ReplayTarget::Native {
                    provider: "codex",
                    model: "test-model",
                },
                &query,
                false,
            )
            .unwrap();
        let owner = lock(&session.inner);
        let last = owner.state.message_records.last().unwrap().value();
        let recall = Recall::deserialize(&last["memory"]).unwrap();
        let ids = recall
            .facts
            .iter()
            .map(|fact| (fact.id.as_str(), fact.text.as_str()))
            .collect::<Vec<_>>();
        // a changed, b unseen and matching, c unseen without a match.
        assert_eq!(ids, [("a", "alpha current"), ("b", "bravo note")]);
        assert_eq!(recall.forgotten, ["e"]);
        assert_eq!(recall.more, 1);
        let body = text(&last, "text").split_once("\n\n").unwrap().1;
        assert_eq!(
            body,
            "This session:\n- a: alpha current (changed)\n- b: bravo note\n\nForgotten since you saw them: e.\n\n1 more fact is not shown; search memory when it could help."
        );
        drop(owner);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
