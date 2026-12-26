//! Assistants keep independent conversations in successive journal chapters.
//!
//! A journal has a size limit, so the conversation is kept as chapters. Each
//! is an ordinary general session whose header says which chapter it is. The
//! assistant is the chapter that is open; the ones before it are closed and
//! stay readable. No other record says which one that is.
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::Arc;

use crate::{Manager, Result, Session, SessionError, lock, text};
use ev_protocol::{
    Settings,
    assistants::{AssistantId, NamedAssistantId},
};

mod catalog;
mod history;
pub use catalog::CatalogEntry;
use catalog::{Project, Stored};

/// An idle chapter past this size gives way to the next: well below the
/// journal's limit, since one long turn can write several MiB.
const CHAPTER_BYTES: u64 = 48 << 20;

/// How far past its limit a chapter goes on for a question that waits, as
/// ending it closes the question. The bound leaves the journal room for a
/// long turn, since nobody may ever answer.
const CARD_BYTES: u64 = 8 << 20;

/// The id of a chapter: the same for every client that asks, so that two
/// that ask at once create one session, and different on each server.
fn chapter_id(server: &str, chapter: u64) -> String {
    let name = format!("ev-assistant-v1\0{server}\0{chapter}");
    format!("{:x}", Sha256::digest(name.as_bytes()))[..32].into()
}

pub(crate) fn is_assistant(description: &Value) -> bool {
    description.get("assistant").is_some()
}

pub(crate) fn owner(description: &Value) -> Option<AssistantId> {
    let assistant = description.get("assistant")?.as_object()?;
    match assistant.get("owner") {
        None => Some(AssistantId::Default),
        Some(id) => Some(AssistantId::Named(
            NamedAssistantId::try_from(id.as_str()?.to_owned()).ok()?,
        )),
    }
}

pub(crate) fn is_standing(description: &Value) -> bool {
    owner(description) == Some(AssistantId::Default)
}

/// Whether the row belongs in pre-catalog client discovery. A journal whose
/// header cannot be read names no owner and stays listed as damaged: hiding
/// it would lose the only sign of the session.
pub fn legacy_visible(description: &Value) -> bool {
    !is_assistant(description) || is_standing(description)
}

/// Refuses to end the assistant, whoever asks.
pub(crate) fn refuse_close(description: &Value) -> Result<()> {
    if is_assistant(description) {
        return Err(SessionError {
            reason: Some("assistant"),
            ..SessionError::conflict("the assistant stays open; it cannot be closed or archived")
        });
    }
    Ok(())
}

/// Refuses to delete a named assistant's history. Closed chapters of the
/// standing assistant can go.
pub(crate) fn refuse_delete(description: &Value) -> Result<()> {
    if is_assistant(description) && !is_standing(description) {
        return Err(SessionError {
            reason: Some("assistant"),
            ..SessionError::conflict(
                "named assistant chapters keep the conversation's history and cannot be deleted",
            )
        });
    }
    Ok(())
}

/// The last chapter the listing has.
struct Last {
    id: String,
    chapter: u64,
    open: bool,
}

impl Manager {
    /// Observe the latest open assistant chapter without creating or rolling it.
    /// The result can close immediately; callers must fence any mutation against
    /// that exact chapter and incarnation rather than treating this as a lease.
    pub fn current_assistant_chapter(&self) -> Result<Option<Arc<Session>>> {
        let Some(last) = self
            .last_chapter(&AssistantId::Default)?
            .filter(|last| last.open)
        else {
            return Ok(None);
        };
        let session = self.get(&last.id)?;
        session.check_chapter(&AssistantId::Default, last.chapter)?;
        if session.is_closed() {
            return Ok(None);
        }
        Ok(Some(session))
    }

    /// The open chapter of `server`'s assistant, which `client` is about to
    /// read; it is created when there is none. `settings` are for a first
    /// chapter: a later one keeps those of the chapter before it.
    pub fn assistant(
        &self,
        server: &str,
        client: &str,
        environment: Vec<String>,
        settings: impl FnOnce() -> Result<Settings>,
    ) -> Result<Arc<Session>> {
        self.assistant_within(server, client, environment, settings, CHAPTER_BYTES)
    }

    fn assistant_within(
        &self,
        server: &str,
        client: &str,
        environment: Vec<String>,
        settings: impl FnOnce() -> Result<Settings>,
        limit: u64,
    ) -> Result<Arc<Session>> {
        let Some(last) = self.last_chapter(&AssistantId::Default)? else {
            let first = json!({"chapter":1});
            return self.write_chapter(server, first, environment, settings()?);
        };
        let session = self.get(&last.id)?;
        session.check_chapter(&AssistantId::Default, last.chapter)?;
        if last.open && !session.end_chapter(client, limit)? {
            return Ok(session);
        }
        let mut next = json!({"chapter":last.chapter + 1,"previous":last.id});
        let settings = {
            let view = &lock(&session.inner).state.view;
            // the name a person gave the assistant is not one chapter's.
            // in the header, no crash or other client comes between them.
            let named = view.meta.title.as_ref().map(|title| &title.text);
            let before = view.session.assistant.as_ref();
            // unless a person changed it here, it came from the one before
            let kept = before
                .and_then(|assistant| assistant.title.as_ref())
                .filter(|_| view.meta.title_revision == 0);
            if let Some(title) = named.or(kept) {
                next["title"] = json!(title);
            }
            view.session.settings.clone()
        };
        self.write_chapter(server, next, environment, settings)
    }

    fn last_chapter(&self, identity: &AssistantId) -> Result<Option<Last>> {
        Ok(self
            .list_shared()?
            .iter()
            .filter(|row| owner(row).as_ref() == Some(identity))
            .map(|row| Last {
                id: text(row, "id").to_owned(),
                chapter: row["assistant"]["chapter"].as_u64().unwrap_or_default(),
                open: text(row, "status") != "closed",
            })
            .max_by_key(|last| last.chapter))
    }

    fn write_chapter(
        &self,
        server: &str,
        assistant: Value,
        environment: Vec<String>,
        settings: Settings,
    ) -> Result<Arc<Session>> {
        let chapter = assistant["chapter"].as_u64().unwrap_or_default();
        let session = self.create_general_described(
            &chapter_id(server, chapter),
            environment,
            settings,
            Some(assistant),
            None,
        )?;
        session.check_chapter(&AssistantId::Default, chapter)?;
        Ok(session)
    }

    /// Open only the requested named conversation and preserve its pinned cwd.
    pub fn open_assistant(
        &self,
        server: &str,
        id: &NamedAssistantId,
        client: &str,
        environment: Vec<String>,
        settings: impl FnOnce() -> Result<Settings>,
    ) -> Result<Arc<Session>> {
        self.open_assistant_within(server, id, client, environment, settings, CHAPTER_BYTES)
    }

    fn open_assistant_within(
        &self,
        server: &str,
        id: &NamedAssistantId,
        client: &str,
        environment: Vec<String>,
        settings: impl FnOnce() -> Result<Settings>,
        limit: u64,
    ) -> Result<Arc<Session>> {
        let _open = lock(&self.assistant_open);
        let stored = {
            let _catalog = lock(&self.assistant_catalog);
            self.named_config(id)?
        };
        if let Some(project) = stored.project() {
            project.verify()?;
        }
        let identity = AssistantId::Named(id.clone());
        let (chapter, previous, settings) = if let Some(last) = self.last_chapter(&identity)? {
            let session = self.get(&last.id)?;
            session.check_chapter(&identity, last.chapter)?;
            let (recorded, settings) = {
                let inner = lock(&session.inner);
                (
                    project_binding(&inner.state.session)?,
                    inner.state.view.session.settings.clone(),
                )
            };
            if recorded.as_ref() != stored.project() {
                return Err(SessionError::conflict("assistant project binding changed"));
            }
            session.verify_workspace()?;
            if last.open && !session.end_chapter(client, limit)? {
                return Ok(session);
            }
            (
                last.chapter
                    .checked_add(1)
                    .ok_or_else(|| SessionError::conflict("assistant chapter number exhausted"))?,
                Some(last.id),
                settings,
            )
        } else {
            (1, None, settings()?)
        };
        let stable = format!("ev-named-assistant-v1\0{server}\0{id}\0{chapter}");
        let session_id = &format!("{:x}", Sha256::digest(stable.as_bytes()))[..32];
        let mut header = json!({"owner":id,"chapter":chapter,"title":stored.config.name});
        if let Some(previous) = previous {
            header["previous"] = json!(previous);
        }
        let description =
            json!({"id":session_id,"settings":settings,"general":true,"assistant":header});
        let session =
            self.create_with_admission(session_id, description, environment, |description| {
                if let Some(project) = stored.project() {
                    project.verify()?;
                    description["cwd"] = json!(project.path);
                    description["assistant_project"] = json!(project);
                } else {
                    let cwd = self.allocate_general_directory(&format!("assistant-{id}"))?;
                    description["cwd"] = json!(cwd);
                }
                self.discover_named(description, &stored)?;
                self.check_new(description)?;
                Ok(())
            })?;
        session.check_chapter(&identity, chapter)?;
        session.verify_workspace()?;
        Ok(session)
    }

    fn discover_named(&self, description: &mut Value, stored: &Stored) -> Result<()> {
        if stored.project().is_some() {
            self.discover(description)?;
        } else {
            self.discover_general(description)?;
        }
        let mut discovery = ev_store::instructions::Discovery {
            instructions: text(description, "instructions").into(),
            instruction_sources: serde_json::from_value(
                description["instruction_sources"].clone(),
            )?,
        };
        self.append_named_instructions(&mut discovery, stored);
        description["instructions"] = json!(discovery.instructions);
        description["instruction_sources"] = json!(discovery.instruction_sources);
        Ok(())
    }

    fn append_named_instructions(
        &self,
        discovery: &mut ev_store::instructions::Discovery,
        stored: &Stored,
    ) {
        use std::fmt::Write as _;
        let path = self
            .named_instruction_path(&stored.config.id)
            .to_string_lossy()
            .into_owned();
        if !stored.config.instructions.trim().is_empty() {
            let _ = write!(
                discovery.instructions,
                "\n\nNamed assistant instructions from {path}:\n{}",
                stored.config.instructions.trim()
            );
        }
        discovery
            .instruction_sources
            .push(ev_store::instructions::Source {
                path,
                text: stored.config.instructions.clone(),
            });
    }

    /// Reads the instructions and skills again when the assistant loads. A
    /// task session keeps what it started with; this one outlives that.
    pub(crate) fn refresh_assistant(&self, description: &mut Value) {
        if !is_standing(description) {
            return;
        }
        let mut fresh = description.clone();
        // what it already has is better than none.
        if self.discover_general(&mut fresh).is_ok() {
            *description = fresh;
        }
    }
}

fn project_binding(description: &Value) -> Result<Option<Project>> {
    description
        .get("assistant_project")
        .map(|value| serde_json::from_value(value.clone()).map_err(Into::into))
        .transpose()
}

pub(crate) struct TurnSources {
    pub(crate) instructions: String,
    pub(crate) sources: Vec<ev_protocol::InstructionSource>,
}

impl Session {
    /// Capture only as execution begins, without holding the session lock
    /// across catalog or project I/O. Repair and hosted retries reuse it.
    pub(crate) fn freeze_named_sources(&self) -> Result<()> {
        let (turn, id, cwd, project) = {
            let inner = lock(&self.inner);
            let description = &inner.state.session;
            let Some(AssistantId::Named(id)) = owner(description) else {
                return Ok(());
            };
            if inner.named_turn_sources.is_some() {
                return Ok(());
            }
            let turn = inner.state.turn.clone().ok_or_else(|| {
                SessionError::conflict("no active turn to capture assistant instructions")
            })?;
            (
                turn,
                id,
                std::path::PathBuf::from(text(description, "cwd")),
                project_binding(description)?,
            )
        };
        let manager = self.manager()?;
        let stored = {
            let _catalog = lock(&manager.assistant_catalog);
            manager.named_config(&id)?
        };
        if stored.project() != project.as_ref() {
            return Err(SessionError::conflict("assistant project binding changed"));
        }
        let config = &manager.config;
        let mut discovery = if project.is_some() {
            ev_store::instructions::discover(&cwd, &config.user_home, &config.config_directory)
        } else {
            ev_store::instructions::discover_managed(&cwd, &config.config_directory)
        }
        .map_err(crate::error::dirty_as_conflict)?;
        manager.append_named_instructions(&mut discovery, &stored);
        let sources = discovery
            .instruction_sources
            .into_iter()
            .map(|source| ev_protocol::InstructionSource {
                path: source.path,
                text: source.text,
            })
            .collect();
        let mut inner = lock(&self.inner);
        if inner.state.turn.as_ref() != Some(&turn) {
            return Err(SessionError::conflict(
                "turn changed while capturing assistant instructions",
            ));
        }
        inner.named_turn_sources = Some(TurnSources {
            instructions: discovery.instructions,
            sources,
        });
        Ok(())
    }

    pub(crate) fn verify_named_project(&self) -> Result<()> {
        let (cwd, project) = {
            let inner = lock(&self.inner);
            let description = &inner.state.session;
            if !matches!(owner(description), Some(AssistantId::Named(_))) {
                return Ok(());
            }
            (
                text(description, "cwd").to_owned(),
                project_binding(description)?,
            )
        };
        if let Some(project) = project {
            if cwd != project.path {
                return Err(SessionError::conflict(
                    "assistant chapter does not match its project",
                ));
            }
            project.verify()?;
        }
        Ok(())
    }

    fn check_chapter(&self, id: &AssistantId, chapter: u64) -> Result<()> {
        let description = &lock(&self.inner).state.session;
        if owner(description).as_ref() != Some(id)
            || description["assistant"]["chapter"].as_u64() != Some(chapter)
        {
            return Err(SessionError::conflict(
                "session ID belongs to a different chapter",
            ));
        }
        Ok(())
    }

    /// only loaded chapters can still own a process. borrow their handles
    /// without loading history or carrying the previous toolsets forward.
    pub(super) fn inherit_shells(
        &self,
        tools: &mut ev_tools::ToolSet,
        identity: &AssistantId,
        chapter: u64,
    ) {
        if chapter == 1 {
            return;
        }
        let Ok(manager) = self.manager() else {
            return;
        };
        let earlier: Vec<_> = lock(&manager.sessions)
            .values()
            .filter_map(|session| {
                let (other, number) = session.shell_chapter.get()?;
                (other == identity && *number < chapter).then(|| {
                    (
                        *number,
                        session.tools.get().expect("draining shells").clone(),
                    )
                })
            })
            .collect();
        for (number, previous) in earlier {
            tools.inherit_shells(number, &previous);
        }
    }

    /// Closes this chapter when it is over `limit` and nothing in it is
    /// running or waiting, but for a question that waited too long. Answers
    /// whether it is closed.
    fn end_chapter(&self, client: &str, limit: u64) -> Result<bool> {
        let _lifecycle = lock(&self.lifecycle);
        let stays = |owner: &crate::Inner| {
            let state = &owner.state;
            let asks = state.view.outstanding_questions().next().is_some();
            owner.journal.size < limit + if asks { CARD_BYTES } else { 0 }
                || state.turn.is_some()
                || !state.queue().is_empty()
                || state
                    .view
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == "working")
        };
        {
            let owner = lock(&self.inner);
            if owner.state.closed {
                return Ok(true);
            }
            if stays(&owner) {
                return Ok(false);
            }
        }
        // a child still at work belongs to this chapter: end it later.
        if self.preflight_subagent_close().is_err() {
            return Ok(false);
        }
        #[cfg(test)]
        tests::before_the_close(self);
        // a message can arrive while the children are checked. From here to
        // the close no other can, since they take the same lock.
        let mut owner = lock(&self.inner);
        if stays(&owner) {
            return Ok(false);
        }
        self.claim_locked(&mut owner, client);
        let owner = self.settle_close(owner, client, None)?;
        if self.running_shells() == 0 {
            self.release_closed(owner)?;
        } else {
            let chapter = owner
                .state
                .view
                .session
                .assistant
                .as_ref()
                .expect("checked chapter");
            let _ = self
                .shell_chapter
                .set((chapter.owner.clone(), chapter.chapter));
            self.end_subscriptions(&owner);
            self.drain_chapter_shells(owner)?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
