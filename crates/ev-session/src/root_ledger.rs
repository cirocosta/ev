//! Private root-ledger mutations; validated coordination is in `coordination`.
//!
//! Callers must verify ancestry and the parent's durable launch binding before
//! admission, and obtain durable terminal/no-launch proof before release. Resolve
//! routes, load other owners and inspect remote evidence outside this owner lock.

use crate::{AppendClass, Inner, Result, Session, SessionError, lock};
#[cfg(test)]
use crate::{Parent, Value};
use ev_protocol::{SubagentBudget, SubagentReservation, peer::PeerAddress};

pub(crate) use ev_protocol::coordination::{
    DelegationBinding, SubagentAdmission as AdmissionRequest,
};

pub(crate) enum AdmissionProbe {
    Open,
    Closed,
    Reservation(SubagentReservation),
}

fn reservation(request: &AdmissionRequest, decision: &str) -> SubagentReservation {
    SubagentReservation {
        parent: request.parent.clone(),
        child: request.child.clone(),
        call: request.call.clone(),
        max_active_subagents: request.max_active_subagents,
        decision: decision.into(),
    }
}

fn check_owner(owner: &Inner) -> Result<()> {
    if owner.state.view.session.parent.is_some()
        || owner.state.view.session.companion.is_some()
        || !ev_protocol::peer::valid_session(&owner.state.view.session.id)
    {
        return Err(SessionError::invalid(
            "a subagent budget belongs to a root session",
        ));
    }
    crate::check_loaded(owner)
}

/// This identity's earlier reservation, refusing one for different content.
fn prior_reservation(
    owner: &Inner,
    request: &AdmissionRequest,
) -> Result<Option<SubagentReservation>> {
    let budget = &owner.state.view.subagent_budget;
    let Some(previous) = budget.reservations.get(&request.child.session) else {
        return Ok(None);
    };
    if reservation(request, &previous.decision) != *previous {
        return Err(SessionError::conflict(
            "subagent admission identity belongs to different content",
        ));
    }
    Ok(Some(previous.clone()))
}

impl Session {
    /// Probe immutable decisions and durable closure without admitting new work.
    pub(crate) fn settled_subagent(&self, request: &AdmissionRequest) -> Result<AdmissionProbe> {
        let owner = lock(&self.inner);
        check_owner(&owner)?;
        if let Some(previous) = prior_reservation(&owner, request)? {
            return Ok(AdmissionProbe::Reservation(previous));
        }
        if owner.state.closed {
            return Ok(AdmissionProbe::Closed);
        }
        Ok(AdmissionProbe::Open)
    }

    /// Caller must first verify the requesting parent's ancestry and immutable
    /// launch intent. This does not grant access and must not back a public route
    /// until that validation exists. No network or other owner load occurs here.
    /// `None` proves a durably closed authority has no prior reservation for
    /// this identity. Transient shutdown/closing errors remain uncertain.
    pub(crate) fn admit_subagent(
        &self,
        request: &AdmissionRequest,
    ) -> Result<Option<SubagentReservation>> {
        let mut owner = lock(&self.inner);
        check_owner(&owner)?;
        // retries of all decisions, including released/refused, do not
        // append and cannot reapply an obsolete budget update.
        if let Some(previous) = prior_reservation(&owner, request)? {
            return Ok(Some(previous));
        }
        if owner.state.closed {
            return Ok(None);
        }
        if owner.closing || owner.stopping {
            return Err(SessionError::closed());
        }
        // validation occurs before taking this lock. Stop may have ended a root-owned
        // launch in between, before it acquired any right to change the budget.
        if request.parent.machine.is_empty()
            && request.parent.session == owner.state.view.session.id
            && owner.state.view.delegations().iter().any(|child| {
                child.child == request.child.session
                    && child.call == request.call
                    && child.remote_reservation_ready
                    && child.terminal()
            })
        {
            return Err(SessionError::conflict(
                "remote delegation ended before dispatch",
            ));
        }
        let ledger = &owner.state.view.subagent_budget;
        let limit = request.max_active_subagents.unwrap_or(ledger.limit);
        let decision = if ledger.active() < limit as usize {
            SubagentReservation::ADMITTED
        } else {
            SubagentReservation::REFUSED
        };
        let reservation = reservation(request, decision);
        self.append(
            &mut owner,
            "delegation.budget",
            "delegation_budget",
            serde_json::to_value(&reservation)?,
            AppendClass::Normal,
        )?;
        Ok(Some(reservation))
    }

    /// Apply already verified durable terminal task or proven no-launch evidence.
    /// The coordinator must acquire that evidence outside the root lock. A stop
    /// request, parent completion, timeout, or missing/unreachable child alone is
    /// NOT proof. This helper deliberately performs no discovery/reconciliation.
    pub(crate) fn release_verified_subagent(
        &self,
        admitted: &SubagentReservation,
    ) -> Result<SubagentReservation> {
        if !admitted.holds_slot() {
            return Err(SessionError::invalid(
                "release needs an admitted reservation",
            ));
        }
        let mut owner = lock(&self.inner);
        check_owner(&owner)?;
        let previous = owner
            .state
            .view
            .subagent_budget
            .reservations
            .get(&admitted.child.session)
            .ok_or_else(|| SessionError::invalid("unknown subagent reservation"))?;
        let mut released = admitted.clone();
        released.decision = SubagentReservation::RELEASED.into();
        if previous == &released {
            return Ok(released);
        }
        if previous != admitted {
            return Err(SessionError::conflict(
                "release does not match the admitted reservation",
            ));
        }
        self.append(
            &mut owner,
            "delegation.budget",
            "delegation_budget",
            serde_json::to_value(&released)?,
            AppendClass::Finalization,
        )?;
        Ok(released)
    }

    /// Count old direct intents without changing the current shared limit.
    /// The protocol fold verifies each import against its complete direct binding.
    pub(crate) fn import_historical_direct_subagents(
        &self,
        cancel: &crate::AtomicBool,
        deadline: std::time::Instant,
    ) -> Result<()> {
        let mut owner = lock(&self.inner);
        check_owner(&owner)?;
        let pending: Vec<_> = owner
            .state
            .view
            .delegations()
            .iter()
            .filter(|binding| {
                !binding.tree_budget
                    && !owner
                        .state
                        .view
                        .subagent_budget
                        .reservations
                        .contains_key(&binding.child)
            })
            .cloned()
            .collect();
        for binding in pending {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || std::time::Instant::now() >= deadline
            {
                return Err(SessionError::unavailable(
                    "historical import cancelled or deadline exceeded",
                ));
            }
            let imported = SubagentReservation {
                parent: PeerAddress {
                    session: owner.state.view.session.id.clone(),
                    machine: String::new(),
                },
                child: PeerAddress {
                    session: binding.child,
                    machine: binding.machine,
                },
                call: binding.call,
                max_active_subagents: None,
                decision: SubagentReservation::IMPORTED.into(),
            };
            self.append(
                &mut owner,
                "delegation.budget",
                "delegation_budget",
                serde_json::to_value(imported)?,
                AppendClass::Finalization,
            )?;
        }
        Ok(())
    }

    /// A copy of the journal fold, not an independent quota authority.
    pub(crate) fn subagent_budget_snapshot(&self) -> Result<SubagentBudget> {
        let owner = lock(&self.inner);
        check_owner(&owner)?;
        Ok(owner.state.view.subagent_budget.clone())
    }

    pub(crate) fn held_subagents(&self) -> Result<Vec<SubagentReservation>> {
        let owner = lock(&self.inner);
        check_owner(&owner)?;
        let reservations = owner.state.view.subagent_budget.reservations.values();
        Ok(reservations
            .filter(|slot| slot.holds_slot())
            .cloned()
            .collect())
    }

    pub(crate) fn subagent_reservation(&self, child: &str) -> Result<Option<SubagentReservation>> {
        let owner = lock(&self.inner);
        check_owner(&owner)?;
        let reservations = &owner.state.view.subagent_budget.reservations;
        Ok(reservations.get(child).cloned())
    }

    /// Exact direct lookup only; this neither verifies ancestry nor grants peer
    /// access. The requested child route is relative to this parent server.
    /// Complete in-memory journal lines are read here, never another owner/I/O.
    pub(crate) fn direct_delegation_binding(
        &self,
        child: &PeerAddress,
        call: &str,
    ) -> Result<Option<DelegationBinding>> {
        if !ev_protocol::peer::valid_session(&child.session)
            || !ev_protocol::peer::valid_machine(&child.machine)
            || call.is_empty()
        {
            return Err(SessionError::invalid(
                "binding lookup needs a full child ID, route and call",
            ));
        }
        let machine = crate::peers::machine_name(&self.config);
        let owner = lock(&self.inner);
        crate::check_loaded(&owner)?;
        binding_from_journal(
            &owner.state.view,
            owner.journal.lines(),
            &machine,
            child,
            call,
        )
    }
}

/// Shared exact lookup over committed state and journal lines; no owner loading.
pub(crate) fn binding_from_journal(
    state: &ev_protocol::State,
    lines: &[bytes::Bytes],
    machine: &str,
    child: &PeerAddress,
    call: &str,
) -> Result<Option<DelegationBinding>> {
    if !ev_protocol::peer::valid_session(&child.session)
        || !ev_protocol::peer::valid_machine(&child.machine)
        || call.is_empty()
    {
        return Err(SessionError::invalid(
            "binding lookup needs a full child ID, route and call",
        ));
    }
    let Some(binding) = state.delegations().iter().find(|binding| {
        binding.child == child.session
            && binding.call == call
            && crate::coordination::normalize_machine(&binding.machine, machine)
                == crate::coordination::normalize_machine(&child.machine, machine)
    }) else {
        return Ok(None);
    };
    let mut intent = None;
    let mut had_unreachable = false;
    // a record of this child names it: the others are not decoded.
    let names_child = memchr::memmem::Finder::new(child.session.as_bytes());
    for line in lines {
        if names_child.find(line).is_none() {
            continue;
        }
        let event = crate::journal::decode(line);
        if crate::text(&event, "type") != "delegation" {
            continue;
        }
        let change = &event["delegation"];
        if crate::text(change, "child") != child.session {
            continue;
        }
        had_unreachable |= crate::text(change, "status") == ev_protocol::DELEGATION_UNREACHABLE;
        if crate::text(change, "action") == "start" {
            intent = Some(change.clone());
        }
    }
    let intent =
        intent.ok_or_else(|| SessionError::invalid("delegation has no original journal intent"))?;
    let start: ev_protocol::DelegationChange = serde_json::from_value(intent.clone())?;
    if start.child != binding.child
        || start.call != binding.call
        || start.machine != binding.machine
        || start.task != binding.task
        || start.cwd != binding.cwd
        || start.tree_budget != binding.tree_budget
        || start.max_active_subagents != binding.max_active_subagents
        || ev_protocol::child_id(&state.session.id, call) != child.session
    {
        return Err(SessionError::conflict(
            "delegation fold does not match its original journal intent",
        ));
    }
    Ok(Some(DelegationBinding {
        address: PeerAddress {
            session: state.session.id.clone(),
            machine: String::new(),
        },
        parent: state.session.parent.clone(),
        child: binding.clone(),
        intent,
        had_unreachable,
    }))
}

#[cfg(test)]
mod tests;
