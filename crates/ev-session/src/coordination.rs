//! Validated, lazy coordination for shared-tree admission and passive ancestry.
#[cfg(test)]
use crate::lock;
use crate::{AtomicBool, ErrorCode, Result, Session, SessionError, text};
use ev_protocol::coordination::{
    AcceptedTask, CoordinationIdentity, CoordinationRequest as Request,
    CoordinationResponse as Response, DelegationBinding, SubagentAdmission, TaskOutcome,
    TreeBudgetStatus, TreeMembership,
};
use ev_protocol::{SubagentReservation, peer::PeerAddress};
use std::{
    collections::HashSet,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const HOP_TIMEOUT: Duration = Duration::from_secs(3);
const RESERVE_REFRESH_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_ANCESTRY: usize = 128;

fn is_local(machine: &str, owner: &str) -> bool {
    let machine = machine.trim();
    machine.is_empty()
        || machine.eq_ignore_ascii_case("local")
        || (!owner.is_empty() && machine.eq_ignore_ascii_case(owner))
}

pub(crate) fn normalize_machine(machine: &str, owner: &str) -> String {
    if is_local(machine, owner) {
        String::new()
    } else {
        machine.trim().to_ascii_lowercase()
    }
}

struct Coordinator<'a> {
    session: &'a Session,
    cancel: &'a AtomicBool,
    deadline: Instant,
    machine: String,
}
impl<'a> Coordinator<'a> {
    fn new(session: &'a Session, cancel: &'a AtomicBool) -> Self {
        Self {
            session,
            cancel,
            deadline: Instant::now() + REQUEST_TIMEOUT,
            machine: crate::peers::machine_name(&session.config).to_ascii_lowercase(),
        }
    }
    fn check(&self) -> Result<Duration> {
        if self.cancel.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            return Err(SessionError::unavailable(
                "tree coordination cancelled or deadline exceeded",
            ));
        }
        Ok(self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(HOP_TIMEOUT))
    }
    fn normalize(&self, mut address: PeerAddress) -> Result<PeerAddress> {
        if !ev_protocol::peer::valid_session(&address.session)
            || !ev_protocol::peer::valid_machine(&address.machine)
        {
            return Err(SessionError::invalid(
                "coordination needs an exact session and valid route",
            ));
        }
        address.machine = normalize_machine(&address.machine, &self.machine);
        Ok(address)
    }
    fn own_address(&self) -> PeerAddress {
        PeerAddress {
            session: self.session.id(),
            machine: String::new(),
        }
    }
    /// Translate one owner-relative route into this coordinator's routes.
    fn rebase_from_owner(&self, address: PeerAddress, owner: &PeerAddress) -> Result<PeerAddress> {
        let mut address = address;
        address.machine = normalize_machine(
            &address.machine,
            if owner.machine.is_empty() {
                &self.machine
            } else {
                &owner.machine
            },
        );
        if address.machine.is_empty() {
            address.machine.clone_from(&owner.machine);
        }
        self.normalize(address)
    }
    /// Translate our route into the addressed owner's routes.
    fn to_owner(&self, address: &PeerAddress, owner: &PeerAddress) -> Result<PeerAddress> {
        let mut address = self.normalize(address.clone())?;
        if address.machine == owner.machine {
            address.machine.clear();
        } else if address.machine.is_empty() {
            if self.machine.is_empty() {
                return Err(SessionError::unavailable(
                    "cross-machine coordination needs this server's canonical machine route",
                ));
            }
            address.machine.clone_from(&self.machine);
        }
        Ok(address)
    }
    fn request(&self, address: &PeerAddress, request: Request) -> Result<Response> {
        let timeout = self.check()?;
        let address = self.normalize(address.clone())?;
        let response = if address.machine.is_empty() {
            self.session
                .manager()?
                .coordinate(&address.session, request, self.cancel)?
        } else {
            self.session
                .config
                .remote_children
                .as_ref()
                .ok_or_else(|| {
                    SessionError::unavailable("remote tree coordination is unavailable")
                })?
                .coordinate(
                    &address.machine,
                    &address.session,
                    &request,
                    timeout,
                    self.cancel,
                )?
        };
        self.check()?;
        Ok(response)
    }
    fn identity(&self, address: &PeerAddress) -> Result<CoordinationIdentity> {
        let Response::Identity(identity) = self.request(address, Request::Identity {})? else {
            return Err(SessionError::invalid(
                "invalid coordination identity response",
            ));
        };
        if identity.address.session != address.session
            || !identity.address.machine.is_empty()
            || !normalize_machine(&identity.machine, &address.machine).is_empty()
                && !address.machine.is_empty()
        {
            return Err(SessionError::conflict(
                "coordination answered for a different owner",
            ));
        }
        if identity.companion {
            return Err(SessionError::invalid(
                "a companion is not a delegation tree member",
            ));
        }
        Ok(identity)
    }
    fn binding(
        &self,
        parent: &PeerAddress,
        child: &PeerAddress,
        call: &str,
        resume: bool,
    ) -> Result<DelegationBinding> {
        let child_address = self.to_owner(child, parent)?;
        let request = if resume {
            Request::ResumeBinding {
                child: child_address,
                call: call.into(),
            }
        } else {
            Request::Binding {
                child: child_address,
                call: call.into(),
            }
        };
        let Response::Binding(Some(binding)) = self.request(parent, request)? else {
            return Err(SessionError::conflict(
                "parent has no exact durable delegation binding",
            ));
        };
        if binding.address.session != parent.session
            || !binding.address.machine.is_empty()
            || binding.child.child != child.session
            || binding.child.call != call
            || self.rebase_from_owner(
                PeerAddress {
                    session: binding.child.child.clone(),
                    machine: binding.child.machine.clone(),
                },
                parent,
            )? != *child
            || ev_protocol::child_id(&parent.session, call) != child.session
        {
            return Err(SessionError::conflict(
                "parent delegation binding does not match child identity",
            ));
        }
        Ok(binding)
    }
    /// Exact bidirectional links; no paginated summaries participate in authority.
    fn ancestry(&self, member: &PeerAddress) -> Result<Vec<PeerAddress>> {
        let mut current = self.normalize(member.clone())?;
        let mut visited = HashSet::new();
        let mut chain = Vec::new();
        for _ in 0..MAX_ANCESTRY {
            self.check()?;
            if !visited.insert((current.machine.clone(), current.session.clone())) {
                return Err(SessionError::conflict("cyclic delegation ancestry"));
            }
            let identity = self.identity(&current)?;
            chain.push(current.clone());
            let Some(parent) = identity.parent else {
                return Ok(chain);
            };
            if parent.call.is_empty() {
                return Err(SessionError::invalid("ancestor has no call identity"));
            }
            let address = self.rebase_from_owner(
                PeerAddress {
                    session: parent.session,
                    machine: parent.machine,
                },
                &current,
            )?;
            self.binding(&address, &current, &parent.call, false)?;
            current = address;
        }
        Err(SessionError::invalid(
            "delegation ancestry exceeds coordination bound",
        ))
    }
    fn validate_intent(
        &self,
        request: &SubagentAdmission,
        resume: bool,
    ) -> Result<DelegationBinding> {
        let binding = self.binding(&request.parent, &request.child, &request.call, resume)?;
        if binding.child.remote_launch == Some(ev_protocol::RemoteLaunch::Pending)
            && !(binding.child.remote_reservation_ready && request.parent == self.own_address())
        {
            return Err(SessionError::conflict(
                "remote delegation has not reached admission",
            ));
        }
        let limit = match binding.intent.get("max_active_subagents") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| SessionError::invalid("invalid durable max_active_subagents"))?,
            ),
        };
        if limit != request.max_active_subagents {
            return Err(SessionError::conflict(
                "reservation differs from original durable budget intent",
            ));
        }
        Ok(binding)
    }
    fn require_root(&self, member: &PeerAddress) -> Result<()> {
        if self.ancestry(member)?.last() != Some(&self.own_address()) {
            return Err(SessionError::conflict(
                "requesting parent does not belong to this root",
            ));
        }
        Ok(())
    }
    fn task_finished(
        &self,
        slot: &SubagentReservation,
        binding: &DelegationBinding,
    ) -> Result<bool> {
        let child = self.normalize(slot.child.clone())?;
        let result = self.request(
            &child,
            Request::Task {
                task: binding.child.task.clone(),
            },
        );
        let evidence = match result? {
            Response::TaskAbsent(address)
                if address.session == child.session && address.machine.is_empty() =>
            {
                return if binding.child.terminal() && !binding.had_unreachable {
                    Ok(true)
                } else {
                    Err(SessionError::unavailable(
                        "child journal absent without proven no-launch evidence",
                    ))
                };
            }
            Response::Task(evidence) => evidence,
            _ => return Err(SessionError::invalid("invalid coordination task response")),
        };
        if evidence.identity.address.session != child.session
            || evidence.identity.companion
            || !evidence.identity.address.machine.is_empty()
            || evidence.input != crate::delegation::derive(&format!("{}/task", child.session))
        {
            return Err(SessionError::conflict(
                "task evidence belongs to another child",
            ));
        }
        let parent = evidence
            .identity
            .parent
            .ok_or_else(|| SessionError::conflict("task has no delegation parent"))?;
        if parent.call != slot.call
            || self.rebase_from_owner(
                PeerAddress {
                    session: parent.session,
                    machine: parent.machine,
                },
                &child,
            )? != self.normalize(slot.parent.clone())?
        {
            return Err(SessionError::conflict(
                "task evidence belongs to another parent",
            ));
        }
        if !evidence.accepted {
            // a durable close permanently prevents this input from being accepted.
            // both facts come from one passive committed-journal snapshot.
            if evidence.identity.closed {
                return Ok(true);
            }
            return Err(SessionError::unavailable(
                "delegated task acceptance is uncertain",
            ));
        }
        match evidence.outcome {
            None => Ok(false),
            Some(outcome)
                if matches!(
                    outcome.status.as_str(),
                    ev_protocol::TURN_DONE
                        | ev_protocol::TURN_FAILED
                        | ev_protocol::TURN_INTERRUPTED
                ) =>
            {
                Ok(true)
            }
            Some(_) => Err(SessionError::invalid("unrecognized delegated task outcome")),
        }
    }
    /// Release the slots of finished tasks; the notes say which stay held
    /// because their task could not be read.
    fn reconcile(&self) -> Result<Vec<String>> {
        self.check()?;
        self.session
            .import_historical_direct_subagents(self.cancel, self.deadline)?;
        let root = self.own_address();
        let mut notes = Vec::new();
        let mut held = self.session.held_subagents()?;
        // one unreachable machine can use up the deadline: settle the slots
        // this server can prove alone before asking another.
        held.sort_by_key(|slot| {
            !is_local(&slot.parent.machine, &self.machine)
                || !is_local(&slot.child.machine, &self.machine)
        });
        for slot in &held {
            if self.check().is_err() {
                notes.push("reconciliation deadline exceeded; remaining capacity retained".into());
                break;
            }
            let result: Result<()> = (|| {
                self.check()?;
                // imported routes retain the original direct binding for strict replay validation.
                let request = SubagentAdmission {
                    parent: self.normalize(slot.parent.clone())?,
                    child: self.normalize(slot.child.clone())?,
                    call: slot.call.clone(),
                    max_active_subagents: slot.max_active_subagents,
                };
                let binding = if slot.is_imported() {
                    self.binding(&request.parent, &request.child, &request.call, true)?
                } else {
                    self.validate_intent(&request, true)?
                };
                // a retained slot is already root-authorized; no intermediate model turn is needed.
                // only this journal's terminal launch can share the root's admission fence.
                let cancelled_here = binding.child.remote_reservation_ready
                    && binding.child.terminal()
                    && request.parent == root;
                if cancelled_here || self.task_finished(slot, &binding)? {
                    self.session.release_verified_subagent(slot)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                notes.push(format!(
                    "{}: {}; capacity retained",
                    slot.child.session, error
                ));
            }
        }
        Ok(notes)
    }
    fn status(&self) -> Result<TreeBudgetStatus> {
        let notes = self.reconcile()?;
        let snapshot = self.session.subagent_budget_snapshot()?;
        let mut members = Members::new(self.own_address());
        for slot in snapshot
            .reservations
            .values()
            .filter(|slot| !slot.is_refused())
        {
            for address in [&slot.parent, &slot.child] {
                members.add(self.normalize(address.clone())?);
            }
        }
        let active = snapshot.active();
        let mut reservations: Vec<_> = snapshot.reservations.into_values().collect();
        for slot in &mut reservations {
            slot.parent = self.normalize(slot.parent.clone())?;
            slot.child = self.normalize(slot.child.clone())?;
        }
        Ok(TreeBudgetStatus {
            root: self.own_address(),
            limit: snapshot.limit,
            active,
            reservations,
            members: members.list,
            available: notes.is_empty(),
            notes,
        })
    }
}

impl crate::Manager {
    /// One account-trusted coordination route. Identity, binding and task reads
    /// inspect committed journals without loading, recovering, or waking owners.
    /// Reserve/status and explicit resume-binding are mutating coordination.
    pub fn coordinate(&self, id: &str, request: Request, cancel: &AtomicBool) -> Result<Response> {
        crate::validate_id(id)?;
        if cancel.load(Ordering::Acquire) {
            return Err(SessionError::unavailable("tree coordination cancelled"));
        }
        let machine = crate::peers::machine_name(&self.config);
        if matches!(&request, Request::Identity {}) {
            return self.passive_with_identity(id, |_, identity, _| {
                let mut identity = identity.clone();
                identity.machine = machine;
                Response::Identity(identity)
            });
        }
        if matches!(&request, Request::Members {})
            && let Some(session) = self.loaded(id)
        {
            let owner = crate::lock(&session.inner);
            if owner.state.delete.is_some() {
                return Err(SessionError::not_found());
            }
            return Ok(Response::Members(retained_members(
                &owner.state.view,
                &machine,
            )?));
        }
        if matches!(
            &request,
            Request::Members {} | Request::Binding { .. } | Request::Task { .. }
        ) {
            return self.coordination_from_history(id, request, cancel, &machine);
        }
        if let Request::ResumeBinding { child, call } = &request {
            let passive = self.coordinate(
                id,
                Request::Binding {
                    child: child.clone(),
                    call: call.clone(),
                },
                cancel,
            )?;
            if !matches!(passive, Response::Binding(Some(_))) {
                return Ok(passive);
            }
        }
        self.get(id)?.coordinate(request, cancel)
    }

    fn coordination_from_history(
        &self,
        id: &str,
        request: Request,
        cancel: &AtomicBool,
        machine: &str,
    ) -> Result<Response> {
        // a loaded session's state is the fold of its committed lines:
        // folding them again cost a launch the whole journal of its parent.
        // one deleted, broken, or mid-write answers from its lines below.
        // a cancelled request answers as the fold below does.
        if !matches!(&request, Request::Members {})
            && !cancel.load(Ordering::Acquire)
            && let Some(session) = self.loaded(id)
        {
            let owner = crate::lock(&session.inner);
            if owner.state.delete.is_none() && owner.broken.is_none() && !owner.journal.pending() {
                return match request {
                    Request::Binding { child, call } => {
                        Ok(Response::Binding(crate::root_ledger::binding_from_journal(
                            &owner.state.view,
                            owner.journal.lines(),
                            machine,
                            &child,
                            &call,
                        )?))
                    }
                    Request::Task { task } => {
                        let mut identity = crate::peers::coordination_identity(&owner.state);
                        machine.clone_into(&mut identity.machine);
                        let lines = owner.journal.lines().to_vec();
                        drop(owner);
                        Ok(Response::Task(accepted_delegated_task(
                            identity, &lines, &task,
                        )?))
                    }
                    _ => unreachable!("passive request classification"),
                };
            }
        }
        let lines = match self.passive(id, |_, lines| lines.to_vec()) {
            Ok(lines) => lines,
            Err(error)
                if error.code == ErrorCode::NotFound
                    && matches!(&request, Request::Task { .. }) =>
            {
                // not_found alone can also hide a companion or invalid path.
                // only an actual missing journal is no-launch evidence.
                return match std::fs::symlink_metadata(self.path(id)) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        Ok(Response::TaskAbsent(PeerAddress {
                            session: id.into(),
                            machine: String::new(),
                        }))
                    }
                    _ => Err(SessionError::unavailable(
                        "child journal absence could not be proven",
                    )),
                };
            }
            Err(error) => return Err(error),
        };
        let state = fold_until(&lines, cancel, Instant::now() + REQUEST_TIMEOUT)?;
        let identity = CoordinationIdentity {
            address: PeerAddress {
                session: state.view.session.id.clone(),
                machine: String::new(),
            },
            machine: machine.to_owned(),
            parent: state.view.session.parent.clone(),
            companion: state.view.session.companion.is_some(),
            closed: state.closed,
        };
        if identity.address.session != id {
            return Err(SessionError::invalid(
                "coordination journal identity mismatch",
            ));
        }
        match request {
            Request::Members {} => Ok(Response::Members(retained_members(&state.view, machine)?)),
            Request::Binding { child, call } => {
                Ok(Response::Binding(crate::root_ledger::binding_from_journal(
                    &state.view,
                    &lines,
                    machine,
                    &child,
                    &call,
                )?))
            }
            Request::Task { task } => Ok(Response::Task(accepted_delegated_task(
                identity, &lines, &task,
            )?)),
            _ => unreachable!("passive request classification"),
        }
    }
}

/// The state that the lines of a journal add up to, unless `cancel` is set
/// or `deadline` passes first.
fn fold_until(
    lines: &[bytes::Bytes],
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<ev_protocol::AuthoritativeState> {
    let mut state = ev_protocol::AuthoritativeState::default();
    for line in lines {
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(SessionError::unavailable(
                "tree coordination cancelled or deadline exceeded",
            ));
        }
        state.apply_text(
            std::str::from_utf8(line).map_err(|error| SessionError::invalid(error.to_string()))?,
            line,
        )?;
    }
    Ok(state)
}

impl Session {
    #[cfg(test)]
    fn coordination_identity(&self) -> Result<CoordinationIdentity> {
        let machine = crate::peers::machine_name(&self.config);
        let owner = lock(&self.inner);
        crate::check_loaded(&owner)?;
        Ok(CoordinationIdentity {
            address: PeerAddress {
                session: owner.state.view.session.id.clone(),
                machine: String::new(),
            },
            machine,
            parent: owner.state.view.session.parent.clone(),
            companion: owner.state.view.session.companion.is_some(),
            closed: owner.state.closed,
        })
    }
    /// Account-trusted server RPC. This may load owners and resume existing followers.
    /// It never accepts unchecked ledger mutations or starts a model turn itself.
    pub fn coordinate(&self, request: Request, cancel: &AtomicBool) -> Result<Response> {
        let coordinator = Coordinator::new(self, cancel);
        coordinator.check()?;
        match request {
            request @ (Request::Identity {}
            | Request::Members {}
            | Request::Binding { .. }
            | Request::Task { .. }) => {
                self.manager()?
                    .coordinate(&coordinator.own_address().session, request, cancel)
            }
            Request::ResumeBinding { child, call } => Ok(Response::Binding(
                self.direct_delegation_binding(&child, &call)?,
            )),
            Request::Reserve { mut request } => {
                request.parent = coordinator.normalize(request.parent)?;
                request.child = coordinator.normalize(request.child)?;
                coordinator.require_root(&request.parent)?;
                coordinator.validate_intent(&request, false)?;
                self.import_historical_direct_subagents(cancel, coordinator.deadline)?;
                coordinator.check()?;
                // historical imports retain raw direct routes for strict replay.
                // compare normalized identities, then retry the exact stored ledger key.
                let mut stored = request.clone();
                if let Some(previous) = self.subagent_reservation(&request.child.session)?
                    && coordinator.normalize(previous.parent.clone())? == request.parent
                    && coordinator.normalize(previous.child.clone())? == request.child
                    && previous.call == request.call
                    && previous.max_active_subagents == request.max_active_subagents
                {
                    stored.parent = previous.parent;
                    stored.child = previous.child;
                }
                let result = match self.settled_subagent(&stored)? {
                    crate::root_ledger::AdmissionProbe::Reservation(reservation) => {
                        Some(reservation)
                    }
                    crate::root_ledger::AdmissionProbe::Closed => None,
                    crate::root_ledger::AdmissionProbe::Open => {
                        // refresh is opportunistic: unreachable slots retain capacity, but
                        // must not consume the caller's entire remote hop budget.
                        let refresh = Coordinator {
                            session: self,
                            cancel,
                            deadline: coordinator
                                .deadline
                                .min(Instant::now() + RESERVE_REFRESH_TIMEOUT),
                            machine: coordinator.machine.clone(),
                        };
                        if let Err(error) = refresh.reconcile() {
                            coordinator.check()?;
                            if Instant::now() < refresh.deadline {
                                return Err(error);
                            }
                        }
                        coordinator.check()?;
                        self.admit_subagent(&stored)?
                    }
                };
                let Some(mut reservation) = result else {
                    return Ok(Response::AdmissionClosed(request));
                };
                reservation.parent = coordinator.normalize(reservation.parent)?;
                reservation.child = coordinator.normalize(reservation.child)?;
                Ok(Response::Reservation(reservation))
            }
            Request::Status { member } => {
                coordinator.require_root(&coordinator.normalize(member)?)?;
                Ok(Response::Status(coordinator.status()?))
            }
        }
    }
    /// Exact verified ancestry, member first and root last; routes relative to us.
    pub(crate) fn verified_subagent_ancestry(
        &self,
        member: &PeerAddress,
        cancel: &AtomicBool,
    ) -> Result<Vec<PeerAddress>> {
        Coordinator::new(self, cancel).ancestry(member)
    }
    /// Reserve only this parent's original durable launch intent, at its verified root.
    /// `None` is an exact no-admission response from a durably closed root owner.
    pub(crate) fn reserve_subagent_intent(
        &self,
        child: PeerAddress,
        call: &str,
        cancel: &AtomicBool,
    ) -> Result<Option<SubagentReservation>> {
        let coordinator = Coordinator::new(self, cancel);
        let parent = coordinator.own_address();
        let child = coordinator.normalize(child)?;
        let binding = coordinator.binding(&parent, &child, call, false)?;
        let chain = coordinator.ancestry(&parent)?;
        let root = chain.last().expect("ancestry includes member");
        let limit = binding
            .intent
            .get("max_active_subagents")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let request = SubagentAdmission {
            parent: coordinator.to_owner(&parent, root)?,
            child: coordinator.to_owner(&child, root)?,
            call: call.into(),
            max_active_subagents: serde_json::from_value(limit)?,
        };
        match coordinator.request(
            root,
            Request::Reserve {
                request: request.clone(),
            },
        )? {
            Response::Reservation(reservation) => Ok(Some(reservation)),
            Response::AdmissionClosed(rejected) if rejected == request => Ok(None),
            _ => Err(SessionError::invalid(
                "invalid coordination reservation response",
            )),
        }
    }
    /// Passive complete retained membership discovery, with routes relative to us.
    /// Verify each target's exact ancestry before granting peer access; candidates
    /// may still be starting, missing, or unreachable. No owner is loaded here.
    pub(crate) fn passive_subagent_members(&self, cancel: &AtomicBool) -> Result<TreeMembership> {
        let coordinator = Coordinator::new(self, cancel);
        let chain = coordinator.ancestry(&coordinator.own_address())?;
        let root = chain.last().expect("ancestry includes member");
        let Response::Members(mut membership) = coordinator.request(root, Request::Members {})?
        else {
            return Err(SessionError::invalid(
                "invalid coordination membership response",
            ));
        };
        membership.root = coordinator.rebase_from_owner(membership.root, root)?;
        if membership.root != *root {
            return Err(SessionError::conflict("membership belongs to another root"));
        }
        membership.members = membership
            .members
            .into_iter()
            .map(|address| coordinator.rebase_from_owner(address, root))
            .collect::<Result<_>>()?;
        Ok(membership)
    }
    /// Reconciled shared budget and retained members, with routes relative to us.
    pub(crate) fn reconciled_subagent_budget(
        &self,
        cancel: &AtomicBool,
    ) -> Result<TreeBudgetStatus> {
        let coordinator = Coordinator::new(self, cancel);
        let member = coordinator.own_address();
        let chain = coordinator.ancestry(&member)?;
        let root = chain.last().expect("ancestry includes member");
        let Response::Status(mut status) = coordinator.request(
            root,
            Request::Status {
                member: coordinator.to_owner(&member, root)?,
            },
        )?
        else {
            return Err(SessionError::invalid(
                "invalid coordination status response",
            ));
        };
        status.root = coordinator.rebase_from_owner(status.root, root)?;
        status.members = status
            .members
            .into_iter()
            .map(|address| coordinator.rebase_from_owner(address, root))
            .collect::<Result<_>>()?;
        for slot in &mut status.reservations {
            slot.parent = coordinator.rebase_from_owner(slot.parent.clone(), root)?;
            slot.child = coordinator.rebase_from_owner(slot.child.clone(), root)?;
        }
        Ok(status)
    }
    /// Keep closed ancestry owners until every direct remote journal is absent.
    /// Released tasks still need their parent for ancestry and deletion acknowledgement.
    /// Call before acquiring the manager's deletion fence, after release acknowledgement.
    pub(crate) fn assert_remote_subagent_journals_absent(
        &self,
        status: &TreeBudgetStatus,
    ) -> Result<()> {
        let bindings = {
            let owner = crate::lock(&self.inner);
            if !owner.state.closed {
                return Err(SessionError::conflict(
                    "close the parent before deleting it",
                ));
            }
            owner.state.view.delegations().to_vec()
        };
        let cancel = AtomicBool::new(false);
        let coordinator = Coordinator::new(self, &cancel);
        let parent = coordinator.own_address();
        for binding in bindings {
            let child = coordinator.normalize(PeerAddress {
                session: binding.child,
                machine: binding.machine,
            })?;
            if child.machine.is_empty()
                || status.reservations.iter().any(|slot| {
                    slot.parent == parent
                        && slot.child == child
                        && slot.call == binding.call
                        && slot.is_refused()
                })
            {
                continue;
            }
            match coordinator.request(&child, Request::Task { task: binding.task }) {
                Ok(Response::TaskAbsent(address))
                    if address.session == child.session && address.machine.is_empty() => {}
                Ok(_) => {
                    return Err(SessionError::conflict(format!(
                        "delete remote dependent session {} on {} before deleting its parent",
                        child.session, child.machine
                    )));
                }
                Err(error) => {
                    return Err(SessionError::conflict(format!(
                        "remote dependent journal absence cannot be proven for {} on {}; reconnect before deleting its parent: {error}",
                        child.session, child.machine
                    )));
                }
            }
        }
        Ok(())
    }

    /// Reconcile before lifecycle removal; unavailable evidence keeps the fence closed.
    pub(crate) fn assert_subagent_tree_settled(&self, cancel: &AtomicBool) -> Result<()> {
        let status = self.reconciled_subagent_budget(cancel)?;
        if status.active != 0 || !status.available {
            return Err(SessionError::conflict(format!(
                "subagent tree is not settled: {} active; {}; wait for tasks, stop work through its immediate parent, or reconnect before retrying",
                status.active,
                status.notes.join("; ")
            )));
        }
        Ok(())
    }
}

/// The sessions of a tree, each once, in the order they were found.
struct Members {
    list: Vec<PeerAddress>,
    seen: HashSet<PeerAddress>,
}
impl Members {
    fn new(root: PeerAddress) -> Self {
        Self {
            seen: HashSet::from([root.clone()]),
            list: vec![root],
        }
    }
    fn add(&mut self, address: PeerAddress) {
        if !self.seen.contains(&address) {
            self.seen.insert(address.clone());
            self.list.push(address);
        }
    }
}

fn retained_members(state: &ev_protocol::State, machine: &str) -> Result<TreeMembership> {
    if !ev_protocol::peer::valid_session(&state.session.id)
        || state.session.parent.is_some()
        || state.session.companion.is_some()
    {
        return Err(SessionError::invalid(
            "retained membership belongs to a root",
        ));
    }
    let root = PeerAddress {
        session: state.session.id.clone(),
        machine: String::new(),
    };
    let mut members = Members::new(root.clone());
    let mut candidates: Vec<_> = state
        .subagent_budget
        .reservations
        .values()
        .filter(|slot| !slot.is_refused())
        .flat_map(|slot| [slot.parent.clone(), slot.child.clone()])
        .collect();
    candidates.extend(
        state
            .delegations()
            .iter()
            .filter(|binding| !binding.tree_budget)
            .map(|binding| PeerAddress {
                session: binding.child.clone(),
                machine: binding.machine.clone(),
            }),
    );
    for mut address in candidates {
        if !ev_protocol::peer::valid_session(&address.session)
            || !ev_protocol::peer::valid_machine(&address.machine)
        {
            return Err(SessionError::invalid("invalid retained member identity"));
        }
        address.machine = normalize_machine(&address.machine, machine);
        members.add(address);
    }
    Ok(TreeMembership {
        root,
        members: members.list,
    })
}

fn accepted_delegated_task(
    identity: CoordinationIdentity,
    lines: &[bytes::Bytes],
    expected: &str,
) -> Result<AcceptedTask> {
    if identity.parent.is_none() || identity.companion {
        return Err(SessionError::invalid(
            "task evidence needs a delegated child",
        ));
    }
    let input = crate::delegation::derive(&format!("{}/task", identity.address.session));
    // the input's record names its id: the others are not decoded.
    let names_input = memchr::memmem::Finder::new(input.as_bytes());
    let accepted = lines
        .iter()
        .filter(|line| names_input.find(line).is_some())
        .map(|line| crate::journal::decode(line))
        .find(|event| text(event, "type") == "input" && text(&event["input"], "id") == input);
    if accepted.as_ref().is_some_and(|event| {
        text(&event["input"], "text") != expected || text(&event["input"], "mode") != "queue"
    }) {
        return Err(SessionError::conflict(
            "accepted delegated input differs from immutable task intent",
        ));
    }
    let accepted = accepted.is_some();
    let mut task = crate::delegation::task::Task::new(input.clone());
    task.follow(lines.len(), lines);
    Ok(AcceptedTask {
        identity,
        input,
        accepted,
        outcome: if accepted {
            task.outcome.map(|outcome| TaskOutcome {
                status: outcome.status,
                text: outcome.text,
            })
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests;
