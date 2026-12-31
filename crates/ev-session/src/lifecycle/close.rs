//! Settle close under the owner guard before releasing resources.

use ev_protocol::ArchiveRequest;

use crate::control::check_controller;
use crate::journal::AppendClass;
use crate::{Inner, MutexGuard, ResourceCleanup, Result, Session, SessionError, Value, json, lock};

impl Session {
    pub fn close(&self, client: &str) -> Result<()> {
        crate::assistant::refuse_close(&lock(&self.inner).state.session)?;
        let _lifecycle = lock(&self.lifecycle);
        self.preflight_subagent_close()?;
        self.close_preflighted(client, None)
    }

    pub(crate) fn preflight_subagent_close(&self) -> Result<()> {
        let (id, root, has_work) = {
            let owner = lock(&self.inner);
            // legacy closed parents may have stale direct observations. Their
            // root ledger still needs actual task proof before archive cleanup.
            if !owner.state.closed {
                Self::check_owned_subagents(&owner)?;
            }
            (
                owner.state.view.session.id.clone(),
                owner.state.view.session.parent.is_none(),
                !owner.state.view.delegations().is_empty()
                    || !owner.state.view.subagent_budget.reservations.is_empty(),
            )
        };
        if !has_work {
            return Ok(());
        }
        let cancel = crate::AtomicBool::new(false);
        if root {
            self.assert_subagent_tree_settled(&cancel)?;
        } else {
            let status = self.reconciled_subagent_budget(&cancel).map_err(|error|
                SessionError::conflict(format!("owned tree reservations cannot be verified; reconnect before closing or archiving: {error}")))?;
            if status.reservations.iter().any(|slot| {
                slot.parent.session == id && slot.parent.machine.is_empty() && slot.holds_slot()
            }) {
                return Err(SessionError::conflict(
                    "owned tree reservations remain unresolved; wait, stop owned work, or reconnect before closing or archiving",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn check_owned_subagents(owner: &Inner) -> Result<()> {
        let children = Self::child_blockers(owner);
        if children.is_empty() {
            return Ok(());
        }
        Err(SessionError::child_blockers(
            "owned subagents are not settled; stop them, wait, or reconnect before archiving",
            children,
        ))
    }

    pub(super) fn child_blockers(owner: &Inner) -> Vec<ev_protocol::ChildBlocker> {
        owner
            .state
            .view
            .delegations()
            .iter()
            .filter(|child| !child.terminal())
            .map(|child| ev_protocol::ChildBlocker {
                id: child.child.clone(),
                machine: child.machine.clone(),
                status: child.status.clone(),
                unverified: child.status != "running",
            })
            .collect()
    }

    fn close_preflighted(&self, client: &str, archive: Option<ArchiveRequest>) -> Result<()> {
        let owner = self.settle_close(lock(&self.inner), client, archive)?;
        self.release_closed(owner)
    }

    pub(crate) fn release_closed(&self, owner: MutexGuard<'_, Inner>) -> Result<()> {
        self.end_subscriptions(&owner);
        self.close_resources(owner)
    }

    pub(crate) fn settle_close<'a>(
        &'a self,
        mut owner: MutexGuard<'a, Inner>,
        client: &str,
        archive: Option<ArchiveRequest>,
    ) -> Result<MutexGuard<'a, Inner>> {
        let mut close = Value::Null;
        let archiving = archive.is_some();
        if let Some(archive) = archive {
            if archive.discard_owned_volume {
                let turn = archive
                    .expected_turn
                    .as_deref()
                    .or(owner.state.turn.as_deref())
                    .unwrap_or_default();
                close = json!({"archive":{"expected_turn":turn,"keep_workspace":false,"discard_owned_volume":true}});
            } else if let Some(turn) = &archive.expected_turn {
                close = json!({"archive":{"expected_turn":turn,"keep_workspace":archive.keep_workspace}});
            }
            Self::admit_archive(&owner, client, &archive)?;
            self.append_archive_review(&mut owner, client, archive.review)?;
        }
        if owner.state.closed {
            return Ok(owner);
        }
        if owner.closing {
            if client.is_empty() {
                return Err(SessionError::invalid("a client identity is required"));
            }
            check_controller(&owner, client)?;
        } else if !owner.cascading {
            self.action(&owner, client)?;
        }
        Self::check_owned_subagents(&owner)?;
        if owner.state.view.session.parent.is_none()
            && owner.state.view.subagent_budget.active() != 0
        {
            return Err(SessionError::conflict(
                "shared tree reservations remain; wait, stop owned work, or reconnect before closing or archiving",
            ));
        }
        // this check and the closing fence share the admission owner lock.
        owner.closing = true;
        owner.stopping = true;
        self.observer_cancel.set();
        owner.cancel_preparation();
        self.cancel_work(&owner);
        owner = self.wait_work_settled(owner);
        if archiving {
            // a new failure while draining needs a fresh archive admission.
            crate::check_loaded(&owner)?;
            if owner.state.turn.is_some() {
                // archive-only replay may have repaired worker output without
                // ending the workerless turn. Admission now permits that end.
                let usage = owner.recovery_usage;
                self.end_turn(&mut owner, usage, Some("the session closed"), true)?;
                owner.recovery_usage = ev_protocol::model::Usage::default();
                owner.opening_refusal = None;
            }
        } else if owner.needs_storage_repair() {
            self.repair_storage(&mut owner)?;
        }
        self.discard_pending(&mut owner, "the session closed")?;
        if !owner.state.closed {
            self.append(
                &mut owner,
                "close",
                if close.is_null() { "" } else { "close" },
                close,
                AppendClass::Finalization,
            )?;
        }
        Ok(owner)
    }

    pub(crate) fn close_resources(&self, owner: MutexGuard<'_, Inner>) -> Result<()> {
        self.clean_up(owner, ResourceCleanup::Complete)
    }

    pub(crate) fn drain_chapter_shells(&self, owner: MutexGuard<'_, Inner>) -> Result<()> {
        self.clean_up(owner, ResourceCleanup::DrainingShells)
    }

    fn clean_up(&self, mut owner: MutexGuard<'_, Inner>, target: ResourceCleanup) -> Result<()> {
        while owner.resource_cleanup == ResourceCleanup::Running {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if owner.resource_cleanup == ResourceCleanup::Complete {
            return Ok(());
        }
        let draining = owner.resource_cleanup == ResourceCleanup::DrainingShells;
        owner.resource_cleanup = ResourceCleanup::Running;
        drop(owner);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(tools) = self.tools.get() {
                if draining {
                    tools.close_shells();
                } else if target == ResourceCleanup::DrainingShells {
                    tools.close_extensions();
                } else {
                    tools.close();
                }
            }
        }));
        let mut owner = lock(&self.inner);
        owner.resource_cleanup = if result.is_ok() {
            target
        } else {
            ResourceCleanup::Pending
        };
        self.changed.notify_all();
        result.map_err(|_| {
            SessionError::unavailable("session resource cleanup failed; retry closing")
        })
    }
}
