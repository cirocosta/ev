//! Register, look up, and count the manager's loaded session owners.

use crate::{
    Environment, Loaded, Manager, Result, Session, SessionError, lock, managed, save_attachment,
    text, validate_id,
};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

impl Manager {
    pub fn loaded_infos(&self) -> Vec<Value> {
        let loaded: Vec<_> = lock(&self.sessions).values().cloned().collect();
        loaded.into_iter().map(|session| session.info()).collect()
    }
    pub fn loaded_shells(&self) -> BTreeMap<String, Vec<ev_tools::shell::Info>> {
        let loaded: Vec<_> = lock(&self.sessions)
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect();
        loaded
            .into_iter()
            .filter_map(|(id, session)| {
                let shells = session.shells();
                (!shells.is_empty()).then_some((id, shells))
            })
            .collect()
    }

    /// The loaded session `id`. The map's lock is released before this
    /// returns: looked up in an `if let`, the guard would live through the
    /// block, and every other lookup would wait for whatever the block
    /// waits for, such as that session's lock during a sync.
    pub(crate) fn loaded(&self, id: &str) -> Option<Arc<Session>> {
        lock(&self.sessions).get(id).cloned()
    }
    /// Read a durable event without loading a dormant session or folding its journal.
    pub fn loaded_event(&self, id: &str, seq: u64) -> Result<Option<Value>> {
        validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            return Ok(session.event(seq));
        }
        if self.path(id).try_exists()? {
            return Err(SessionError::unavailable("the session is not loaded"));
        }
        Err(SessionError::not_found())
    }
    /// The copy of `environment` that sessions with an equal one hold, or
    /// `environment` as the first of them.
    pub(super) fn share_environment(&self, environment: Environment) -> Arc<Environment> {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(&environment);
        let mut copies = lock(&self.environment_copies);
        if let Some(copy) = copies
            .get(&hash)
            .into_iter()
            .flatten()
            .filter_map(std::sync::Weak::upgrade)
            .find(|copy| **copy == environment)
        {
            return copy;
        }
        // a weak reference holds its allocation: those no session holds go.
        copies.retain(|_, held| {
            held.retain(|copy| copy.strong_count() > 0);
            !held.is_empty()
        });
        let environment = Arc::new(environment);
        copies
            .entry(hash)
            .or_default()
            .push(Arc::downgrade(&environment));
        environment
    }
    pub(super) fn insert_loaded(&self, id: &str, session: &Arc<Session>) {
        // pin plain local directories before the session can run a turn.
        // managed roots may not exist yet; pin those after workspace verification.
        let cwd = {
            let owner = lock(&session.inner);
            let description = &owner.state.session;
            (!managed(description)
                && !description["discovery"].is_object()
                && !description["pod"].is_object()
                && !owner.state.closed)
                .then(|| PathBuf::from(text(description, "cwd")))
        };
        if let Some(cwd) = cwd {
            let _ = save_attachment::WorkspaceRoot::pinned(&session.attachment_root, &cwd);
        }
        lock(&self.sessions).insert(id.to_owned(), session.clone());
        self.catalog_changed(id);
        self.release_parked(id);
    }

    /// Counts the loaded sessions by what they are doing, with the shells
    /// they run, without copying their summaries.
    pub fn loaded_counts(&self) -> Loaded {
        let loaded: Vec<_> = lock(&self.sessions).values().cloned().collect();
        let mut counts = Loaded::default();
        for session in loaded {
            let counted = session.with_summary(|summary| match text(summary, "status") {
                "running" => Some(&mut counts.running),
                "approval" | "question" => Some(&mut counts.waiting),
                "idle" => Some(&mut counts.idle),
                _ => None,
            });
            if let Some(count) = counted {
                *count += 1;
                counts.shells += session.running_shells() as u64;
            }
        }
        counts
    }
}
