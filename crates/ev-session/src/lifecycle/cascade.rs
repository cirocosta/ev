//! Fence new parent work while interrupt or archive stops owned children.

use ev_protocol::ArchiveRequest;

use crate::control::check_controller;
use crate::{Arc, Duration, Inner, Ordering, Result, Session, SessionError, lock, text};

pub(super) struct CascadeFence<'a> {
    session: &'a Arc<Session>,
}

impl Drop for CascadeFence<'_> {
    fn drop(&mut self) {
        lock(&self.session.inner).cascading = false;
        self.session.start_turn();
    }
}

impl CascadeFence<'_> {
    pub(super) fn stop_children(&self) -> Result<()> {
        let session = self.session;
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let cancel = session.observer_cancel.flag();
        let mut requested = std::collections::HashSet::new();
        loop {
            let mut children = Session::child_blockers(&lock(&session.inner));
            if children.is_empty() {
                return Ok(());
            }
            if std::time::Instant::now() >= until || cancel.load(Ordering::Acquire) {
                for child in &mut children {
                    child.unverified = true;
                }
                return Err(SessionError::child_blockers(
                    "owned subagents have no confirmed terminal outcome; refresh or reconnect before retrying",
                    children,
                ));
            }
            children.retain(|child| !requested.contains(&child.id));
            let count = children.len();
            for (index, child) in children.into_iter().enumerate() {
                let now = std::time::Instant::now();
                if now >= until {
                    break;
                }
                // give each remaining child a chance even if a peer is slow.
                let left = u32::try_from(count - index).unwrap_or(u32::MAX);
                let deadline = now + ((until - now) / left).min(Duration::from_secs(1));
                // a launch in flight may not have submitted its task yet.
                if session
                    .stop_child_before(
                        &child.id,
                        true,
                        cancel,
                        &std::time::Instant::now,
                        Some(deadline),
                    )
                    .is_ok()
                    && !child.unverified
                {
                    requested.insert(child.id);
                }
            }
            let owner = lock(&session.inner);
            if Session::child_blockers(&owner).is_empty() {
                return Ok(());
            }
            drop(
                session
                    .changed
                    .wait_timeout(owner, crate::RECHECK)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }
}

impl Session {
    pub fn interrupt_with_children(
        self: &Arc<Self>,
        client: &str,
        expected_turn: Option<&str>,
        confirmation: &ev_protocol::StopChildren,
    ) -> Result<()> {
        let _lifecycle = lock(&self.lifecycle);
        let fence = self
            .admit_cascade(client, expected_turn, confirmation, None)?
            .ok_or_else(SessionError::closed)?;
        self.cancel_work(&lock(&self.inner));
        fence.stop_children()
    }

    pub(super) fn admit_cascade<'a>(
        self: &'a Arc<Self>,
        client: &str,
        expected_turn: Option<&str>,
        confirmation: &ev_protocol::StopChildren,
        mut archive: Option<&mut ArchiveRequest>,
    ) -> Result<Option<CascadeFence<'a>>> {
        let mut owner = lock(&self.inner);
        if archive.is_none() {
            crate::check_loaded(&owner)?;
        }
        check_controller(&owner, client)?;
        if archive
            .as_ref()
            .map_or(expected_turn, |archive| archive.expected_turn.as_deref())
            .is_none()
        {
            return Err(SessionError::invalid(
                "stop_children requires a turn precondition",
            ));
        }
        let incarnation = text(&owner.state.session, "incarnation");
        if incarnation.is_empty() {
            return Err(SessionError::conflict(
                "this older session has no incarnation and cannot stop children in a batch; stop each child through its immediate parent, then retry archive without stop_children",
            ));
        }
        if confirmation.incarnation != incarnation {
            return Err(SessionError::conflict(
                "the session incarnation changed; refresh before stopping children",
            ));
        }
        if let Some(archive) = archive.as_deref_mut() {
            Self::check_cascade_children(&owner, confirmation)?;
            self.repair_archive(&mut owner, client, archive)?;
        }
        self.confirm_cascade_action(&owner, client, expected_turn, archive.as_deref())?;
        if owner.state.closed {
            return Ok(None);
        }
        if archive.is_some() && owner.closing {
            // the first attempt settled its children before fencing close.
            // do not start another cascade or bypass the refreshed turn check.
            Self::check_owned_subagents(&owner)?;
            return Ok(None);
        }
        Self::check_cascade_children(&owner, confirmation)?;
        owner.cascading = true;
        Ok(Some(CascadeFence { session: self }))
    }

    fn check_cascade_children(
        owner: &Inner,
        confirmation: &ev_protocol::StopChildren,
    ) -> Result<()> {
        if owner.state.closed {
            return Ok(());
        }
        let children = Self::child_blockers(owner);
        if children
            .iter()
            .any(|child| !confirmation.children.contains(&child.id))
        {
            return Err(SessionError::child_blockers(
                "the owned subagents changed; refresh before stopping them",
                children,
            ));
        }
        Ok(())
    }

    fn confirm_cascade_action(
        &self,
        owner: &Inner,
        client: &str,
        expected: Option<&str>,
        archive: Option<&ArchiveRequest>,
    ) -> Result<()> {
        if let Some(archive) = archive {
            Self::admit_archive(owner, client, archive)?;
            if archive.keep_workspace && owner.state.has_pod() {
                return Err(SessionError::invalid(
                    "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
                ));
            }
            if owner.state.closed || owner.closing {
                return Ok(());
            }
        } else if Some(owner.state.turn.as_deref().unwrap_or_default()) != expected {
            return Err(SessionError::conflict(
                "the turn changed; reload before interrupting",
            ));
        }
        self.action(owner, client)
    }
}
