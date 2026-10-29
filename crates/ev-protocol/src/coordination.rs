//! Account-trusted coordination primitives, not model tools or sender authentication.
use crate::{DelegationState, Parent, SubagentReservation, peer::PeerAddress};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubagentAdmission {
    /// Routes are relative to the root owner.
    pub parent: PeerAddress,
    pub child: PeerAddress,
    pub call: String,
    pub max_active_subagents: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinationIdentity {
    pub address: PeerAddress,
    pub machine: String,
    pub parent: Option<Parent>,
    pub companion: bool,
    /// Durable close in the same committed snapshot as accepted-task evidence.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationBinding {
    pub address: PeerAddress,
    pub parent: Option<Parent>,
    pub child: DelegationState,
    pub intent: Value,
    pub had_unreachable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedTask {
    pub identity: CoordinationIdentity,
    pub input: String,
    pub accepted: bool,
    /// The first outcome of this accepted input, not later human work.
    pub outcome: Option<TaskOutcome>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOutcome {
    pub status: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeBudgetStatus {
    pub root: PeerAddress,
    pub limit: u32,
    pub active: usize,
    pub reservations: Vec<SubagentReservation>,
    pub members: Vec<PeerAddress>,
    pub available: bool,
    pub notes: Vec<String>,
}

/// Retained root ledger members and legacy direct intents. This is passive
/// discovery, not proof that every child is reachable or has accepted a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeMembership {
    pub root: PeerAddress,
    pub members: Vec<PeerAddress>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CoordinationRequest {
    Identity {},
    Members {},
    Binding {
        child: PeerAddress,
        call: String,
    },
    /// Explicit mutating reconciliation: may load this exact parent and resume followers.
    ResumeBinding {
        child: PeerAddress,
        call: String,
    },
    Task {
        task: String,
    },
    Reserve {
        request: SubagentAdmission,
    },
    Status {
        member: PeerAddress,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CoordinationResponse {
    Identity(CoordinationIdentity),
    Binding(Option<DelegationBinding>),
    Task(AcceptedTask),
    /// Returned only for a proven absent journal, never an ambiguous not-found error.
    TaskAbsent(PeerAddress),
    Reservation(SubagentReservation),
    /// The root owner durably closed with no prior reservation for this exact
    /// request. Unlike a transport/owner `Closed` error, this proves no admission.
    AdmissionClosed(SubagentAdmission),
    Status(TreeBudgetStatus),
    Members(TreeMembership),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn older_identity_does_not_prove_durable_close() {
        let identity: CoordinationIdentity = serde_json::from_value(json!({
            "address":{"session":"a".repeat(32),"machine":""},
            "machine":"near", "parent":null, "companion":false
        }))
        .unwrap();
        assert!(!identity.closed);
    }

    #[test]
    fn no_admission_response_retains_exact_rejected_request_on_wire() {
        let request = SubagentAdmission {
            parent: PeerAddress {
                session: "a".repeat(32),
                machine: "far".into(),
            },
            child: PeerAddress {
                session: "b".repeat(32),
                machine: String::new(),
            },
            call: "later".into(),
            max_active_subagents: Some(90),
        };
        let response = CoordinationResponse::AdmissionClosed(request.clone());
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["kind"], "admission_closed");
        assert_eq!(value["value"], serde_json::to_value(request).unwrap());
        assert_eq!(
            serde_json::from_value::<CoordinationResponse>(value).unwrap(),
            response
        );
    }
}
