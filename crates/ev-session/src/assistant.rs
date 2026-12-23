//! The assistant: one conversation on each server that never ends.
//!
//! A journal has a size limit, so the conversation is kept as chapters. Each
//! is an ordinary general session whose header says which chapter it is. The
//! assistant is the chapter that is open; the ones before it are closed and
//! stay readable. No other record says which one that is.
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::Arc;

use crate::{Manager, Result, Session, SessionError, lock, text};
use ev_protocol::Settings;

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
    description["assistant"].is_object()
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
        let Some(last) = self.last_chapter()?.filter(|last| last.open) else {
            return Ok(None);
        };
        let session = self.get(&last.id)?;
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
        let Some(last) = self.last_chapter()? else {
            let first = json!({"chapter":1});
            return self.write_chapter(server, first, environment, settings()?);
        };
        let session = self.get(&last.id)?;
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

    fn last_chapter(&self) -> Result<Option<Last>> {
        Ok(self
            .list_shared()?
            .iter()
            .filter(|row| is_assistant(row))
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
        self.create_general_described(
            &chapter_id(server, chapter),
            environment,
            settings,
            None,
            Some(assistant),
            None,
        )
    }

    /// Reads the instructions and skills again when the assistant loads. A
    /// task session keeps what it started with; this one outlives that.
    pub(crate) fn refresh_assistant(&self, description: &mut Value) {
        if !is_assistant(description) {
            return;
        }
        let mut fresh = description.clone();
        // what it already has is better than none.
        if self.discover_general(&mut fresh).is_ok() {
            *description = fresh;
        }
    }
}

impl Session {
    /// Create a granted schedule for this exact open assistant chapter.
    /// The caller must separately authorize the grant and resolve the current
    /// chapter. Rollover cannot close this chapter until publication finishes.
    #[allow(clippy::too_many_arguments)]
    pub fn create_granted_interval(
        &self,
        store: &ev_store::interval::Store,
        incarnation: &str,
        first_due: i64,
        interval: i64,
        revision: u64,
        instruction: String,
        expires: i64,
        now: i64,
    ) -> ev_store::Result<()> {
        store.create_granted(
            first_due,
            interval,
            revision,
            instruction,
            self.id(),
            incarnation.to_owned(),
            expires,
            now,
            || {
                let owner = lock(&self.inner);
                if crate::check_loaded(&owner).is_err()
                    || owner.ending()
                    || owner.state.closed
                    || owner.state.view.session.assistant.is_none()
                    || owner.state.view.session.incarnation.as_deref() != Some(incarnation)
                {
                    return Err(ev_store::Error::Conflict(
                        "assistant chapter is not the expected open incarnation".into(),
                    ));
                }
                Ok(owner)
            },
        )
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
                || self.running_shells() > 0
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
        self.release_closed(owner)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
