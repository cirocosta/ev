//! Coordinate fork admission, staging, publication, and retry receipts.
//!
//! History construction and disk staging do not acquire the fences owned here.

use crate::journal::AppendClass;
use crate::{
    Arc, AuthoritativeState, ErrorCode, Manager, Ordering, Path, Result, Session, SessionError,
    Value, json, lock, now, text, valid_id,
};

use super::fork_history::{branch_blob_references, branch_event, fork_events, fork_origin};
use super::validate_history;
#[cfg(test)]
use super::{BEFORE_FORK_STAGING, FORK_CAPTURES};

impl Manager {
    pub fn fork(&self, source: &str, target: &str, seq: u64) -> Result<Arc<Session>> {
        self.fork_with_labels(source, target, seq, None, None)
    }

    /// Require the source incarnation if supplied, including on a target retry.
    pub fn fork_with_labels(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        expected: Option<&str>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        if expected.is_some_and(|value| value.trim().is_empty()) {
            return Err(SessionError::invalid(
                "expected incarnation must be nonempty",
            ));
        }
        if !valid_id(source) || !valid_id(target) || source == target || seq == 0 {
            return Err(SessionError::invalid(
                "invalid fork source, target or sequence",
            ));
        }
        {
            let _operation = self.operation();
            if let Some(existing) = self.existing_fork(source, target, seq, expected, labels)? {
                return Ok(existing);
            }
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_FORK_STAGING.take() {
            hook();
        }
        // Admit one fresh fork before decoding history. Keep the slot through
        // publication and stage cleanup, and never wait for it under the fence.
        let _staging = lock(&self.fork_staging);
        let mut operation = self.operation();
        if let Some(existing) = self.existing_fork(source, target, seq, expected, labels)? {
            return Ok(existing);
        }
        #[cfg(test)]
        FORK_CAPTURES.set(FORK_CAPTURES.get() + 1);
        let source_events = self.capture_lifecycle(source)?;
        let header = &source_events.first().ok_or_else(SessionError::not_found)?["session"];
        let incarnation = header["incarnation"].as_str();
        crate::input::check_expected_incarnation(
            incarnation,
            expected,
            "session_incarnation_mismatch",
        )?;
        let mut source_state = validate_history(&source_events)?;
        self.verify_fork_source(header, &source_state)?;
        let (mut events, original) = fork_events(&source_events, target, seq)?;
        let references = branch_blob_references(&events);

        // Without an incarnation, the in-fence path retains the existing
        // legacy journal semantics. Only identity-fenced sources can stage.
        let staged = if let Some(incarnation) = incarnation.filter(|value| !value.is_empty())
            && !references.is_empty()
        {
            // Check for an existing volume reader before starting the copy.
            drop(self.hold_volume(header)?);
            drop(operation);
            let staged = self.stage_branch_blobs(source, &references);
            operation = self.operation();
            // A durable matching target wins even if the private copy failed.
            if let Some(existing) =
                self.existing_fork(source, target, seq, Some(incarnation), labels)?
            {
                return Ok(existing);
            }
            source_state =
                self.revalidate_fork_source(source, seq, &source_events, source_state)?;
            Some(staged?)
        } else {
            None
        };
        // Keep the source volume stable through publication, under the fence.
        let volume_hold = self.hold_volume(header)?;
        let stage = match staged {
            Some(stage) => stage,
            None if references.is_empty() => self.branch_stage()?,
            None => self.stage_branch_blobs(source, &references)?,
        };
        Self::organize_fork(&mut events[0]["session"], &original, labels);
        let origin = fork_origin(&source_state, source, seq);
        let mut branch = validate_history(&events)?;
        let time = json!(now());
        branch_event(
            &mut events,
            &mut branch,
            &time,
            "meta",
            "meta",
            json!({"title":origin.fork_title,"client":"ev"}),
        )?;
        branch_event(
            &mut events,
            &mut branch,
            &time,
            ev_protocol::TYPE_FORK_ORIGIN,
            "fork_origin",
            json!(origin),
        )?;
        self.publish_branch(&stage, target, &events)?;
        drop(stage);
        // publishing removed its stage from the sessions directory.
        let fork = self.load_locked(target)?;
        self.record_fork_created(source, target, &fork, true)?;
        drop(volume_hold);
        drop(operation);
        Ok(fork)
    }

    /// Give a fork's header the labels asked for, or those of the source at
    /// the selected message. a source without labels of its own keeps the
    /// project it was recorded with, which its labels derive from.
    fn organize_fork(
        header: &mut Value,
        original: &AuthoritativeState,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) {
        if let Some(labels) = labels {
            header["labels"] = json!(labels);
            header["fork_labels_override"] = json!(labels);
        }
        if let Some(id) = original.view.effective_project_id() {
            header["project_id"] = json!(id);
        } else if let Some(header) = header.as_object_mut() {
            header.remove("project_id");
        }
    }

    fn existing_fork(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        expected: Option<&str>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Option<Arc<Session>>> {
        let Some(existing) = self.load_existing_under_fence(target)? else {
            return Ok(None);
        };
        {
            let owner = lock(&existing.inner);
            let header = &owner.state.session;
            if header["fork"] != json!({"session":source,"seq":seq})
                || header.get("fork_labels_override") != labels.map(|labels| json!(labels)).as_ref()
            {
                return Err(SessionError::conflict(
                    "target belongs to a different request",
                ));
            }
            crate::input::check_expected_incarnation(
                header["fork_source_incarnation"].as_str(),
                expected,
                "session_incarnation_mismatch",
            )?;
        }
        self.record_fork_created(source, target, &existing, false)?;
        Ok(Some(existing))
    }

    fn revalidate_fork_source(
        &self,
        source: &str,
        seq: u64,
        snapshot: &[Value],
        mut state: AuthoritativeState,
    ) -> Result<AuthoritativeState> {
        let current = self.capture_lifecycle(source)?;
        let changed = || SessionError::conflict("fork source changed during attachment staging");
        // Exact prefix equality covers the incarnation and all inputs to
        // branch construction, including its attachment references.
        let boundary =
            usize::try_from(seq).map_err(|_| SessionError::invalid("fork boundary too large"))?;
        if !current.starts_with(&snapshot[..boundary]) {
            return Err(changed());
        }
        if current.starts_with(snapshot) {
            for event in &current[snapshot.len()..] {
                state.apply(event)?;
            }
        } else {
            // A repaired tail may differ beyond the immutable fork boundary.
            state = validate_history(&current)?;
        }
        self.verify_fork_source(&snapshot[0]["session"], &state)?;
        Ok(state)
    }

    fn verify_fork_source(&self, header: &Value, state: &AuthoritativeState) -> Result<()> {
        if state.delete.is_some() {
            return Err(SessionError::closed());
        }
        if !Path::new(text(header, "cwd")).is_dir() {
            return Err(SessionError::invalid(
                "fork workspace is unavailable; retain the archived history instead",
            ));
        }
        crate::pods::refuse_open_fork(header, state)?;
        self.verify_lifecycle_binding(&state.session, state.workspace.as_ref())?;
        Ok(())
    }

    fn record_fork_created(
        &self,
        source: &str,
        target: &str,
        fork: &Session,
        fresh: bool,
    ) -> Result<()> {
        let fork_owner = lock(&fork.inner);
        let origin = fork_owner
            .state
            .view
            .fork_origin
            .clone()
            .ok_or_else(|| SessionError::conflict("fork target has no recorded origin"))?;
        let incarnation = text(&fork_owner.state.session, "fork_source_incarnation").to_owned();
        drop(fork_owner);
        let session = match self.load_existing_under_fence(source) {
            Ok(session) => session,
            Err(error)
                if error.code == ErrorCode::Closed && !self.stopped.load(Ordering::Acquire) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let Some(session) = session else {
            return Ok(());
        };
        let receipt = ev_protocol::ForkCreated {
            session: target.into(),
            seq: origin.seq,
            title: origin.fork_title,
        };
        let mut owner = lock(&session.inner);
        if (incarnation.is_empty() && !fresh)
            || (!incarnation.is_empty() && text(&owner.state.session, "incarnation") != incarnation)
        {
            return Ok(());
        }
        if owner.broken.is_some() {
            session.repair_storage(&mut owner)?;
        }
        if let Some(previous) = owner.state.view.fork_created.get(target) {
            return if previous == &receipt {
                Ok(())
            } else {
                Err(SessionError::conflict(
                    "fork receipt belongs to a different request",
                ))
            };
        }
        session.append(
            &mut owner,
            ev_protocol::TYPE_FORK_CREATED,
            "fork_created",
            json!(receipt),
            AppendClass::Normal,
        )
    }
}
