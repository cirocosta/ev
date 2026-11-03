//! The root journal serializes admission for all descendants of one task tree.
use crate::peer::PeerAddress;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_MAX_ACTIVE_SUBAGENTS: u32 = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentReservation {
    pub parent: PeerAddress,
    pub child: PeerAddress,
    pub call: String,
    pub max_active_subagents: Option<u32>,
    /// admitted, imported, refused, or released; refusals retain retry decisions too.
    pub decision: String,
}

impl SubagentReservation {
    pub const ADMITTED: &'static str = "admitted";
    pub const IMPORTED: &'static str = "imported";
    pub const REFUSED: &'static str = "refused";
    pub const RELEASED: &'static str = "released";

    /// Whether this reservation counts against the tree's active limit.
    #[must_use]
    pub fn holds_slot(&self) -> bool {
        matches!(self.decision.as_str(), Self::ADMITTED | Self::IMPORTED)
    }
    #[must_use]
    pub fn is_imported(&self) -> bool {
        self.decision == Self::IMPORTED
    }
    #[must_use]
    pub fn is_refused(&self) -> bool {
        self.decision == Self::REFUSED
    }
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.decision == Self::RELEASED
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentBudget {
    pub limit: u32,
    pub reservations: BTreeMap<String, SubagentReservation>,
}
impl Default for SubagentBudget {
    fn default() -> Self {
        Self {
            limit: DEFAULT_MAX_ACTIVE_SUBAGENTS,
            reservations: BTreeMap::new(),
        }
    }
}
impl SubagentBudget {
    pub fn active(&self) -> usize {
        self.reservations
            .values()
            .filter(|slot| slot.holds_slot())
            .count()
    }

    pub fn check(&self, change: &SubagentReservation) -> Result<(), String> {
        if !crate::peer::valid_session(&change.parent.session)
            || !crate::peer::valid_session(&change.child.session)
            || !crate::peer::valid_machine(&change.parent.machine)
            || !crate::peer::valid_machine(&change.child.machine)
            || change.call.is_empty()
            || crate::child_id(&change.parent.session, &change.call) != change.child.session
            || change.max_active_subagents == Some(0)
        {
            return Err("invalid subagent tree reservation".into());
        }
        if change.is_released() {
            let old = self
                .reservations
                .get(&change.child.session)
                .ok_or("unknown subagent reservation")?;
            let mut expected = old.clone();
            expected.decision = SubagentReservation::RELEASED.into();
            if !old.holds_slot() || expected != *change {
                return Err("invalid subagent reservation release".into());
            }
            return Ok(());
        }
        if self.reservations.contains_key(&change.child.session) {
            return Err("subagent admission identity already decided".into());
        }
        // the owning State separately verifies the complete historical root binding.
        // imports count existing work even above the limit, but never change it.
        if change.is_imported() {
            return if change.max_active_subagents.is_none() {
                Ok(())
            } else {
                Err("historical import cannot change the limit".into())
            };
        }
        let limit = change.max_active_subagents.unwrap_or(self.limit);
        let expected = if self.active() < limit as usize {
            SubagentReservation::ADMITTED
        } else {
            SubagentReservation::REFUSED
        };
        if change.decision != expected {
            return Err(
                "subagent admission exceeds the shared tree budget or refuses a free slot".into(),
            );
        }
        Ok(())
    }

    pub fn apply(&mut self, change: &SubagentReservation) -> Result<(), String> {
        self.check(change)?;
        if !change.is_released()
            && let Some(limit) = change.max_active_subagents
        {
            self.limit = limit;
        }
        self.reservations
            .insert(change.child.session.clone(), change.clone());
        Ok(())
    }
}

#[cfg(test)]
#[path = "subagent_budget/tests.rs"]
mod replay_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn slot(call: &str, limit: Option<u32>, decision: &str) -> SubagentReservation {
        SubagentReservation {
            parent: PeerAddress {
                session: "a".repeat(32),
                ..Default::default()
            },
            child: PeerAddress {
                session: crate::child_id(&"a".repeat(32), call),
                ..Default::default()
            },
            call: call.into(),
            max_active_subagents: limit,
            decision: decision.into(),
        }
    }
    #[test]
    fn invalid_parent_ids_and_routes_do_not_mutate_the_ledger() {
        let mut tree = SubagentBudget::default();
        let mut invalid = Vec::new();
        for parent in ["short".to_owned(), "A".repeat(32), "g".repeat(32)] {
            let mut change = slot("bad-parent", Some(1), "admitted");
            change.parent.session = parent;
            change.child.session = crate::child_id(&change.parent.session, &change.call);
            invalid.push(change);
        }
        for route in [
            "bad/route".to_owned(),
            "x".repeat(256),
            "bad\nroute".to_owned(),
        ] {
            let mut parent = slot("bad-route", Some(1), "admitted");
            parent.parent.machine = route.clone();
            invalid.push(parent);
            let mut child = slot("bad-route", Some(1), "admitted");
            child.child.machine = route;
            invalid.push(child);
        }
        for change in invalid {
            let before = tree.clone();
            assert!(tree.apply(&change).is_err(), "accepted {change:?}");
            assert_eq!(tree, before);
        }
    }
    #[test]
    fn shared_default_is_fifty_and_models_can_raise_it() {
        let mut tree = SubagentBudget::default();
        for i in 0..50 {
            tree.apply(&slot(&i.to_string(), None, "admitted")).unwrap();
        }
        assert_eq!(tree.active(), 50);
        tree.apply(&slot("full", None, "refused")).unwrap();
        tree.apply(&slot("larger", Some(75), "admitted")).unwrap();
        assert_eq!(tree.limit, 75);
        assert_eq!(tree.active(), 51);
    }
    #[test]
    fn lowering_never_cancels_work_and_refusal_is_an_immutable_decision() {
        let mut tree = SubagentBudget::default();
        let original = slot("one", None, "admitted");
        tree.apply(&original).unwrap();
        let refusal = slot("lower", Some(1), "refused");
        tree.apply(&refusal).unwrap();
        tree.apply(&slot("raise", Some(80), "admitted")).unwrap();
        assert!(tree.apply(&refusal).is_err());
        assert_eq!(tree.limit, 80);
        let mut release = original;
        release.decision = "released".into();
        tree.apply(&release).unwrap();
        assert_eq!(tree.active(), 1);
        assert!(tree.apply(&release).is_err());
    }
}
