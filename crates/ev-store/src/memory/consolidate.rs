//! Compare-and-append changes made from a bounded consolidation snapshot.
use super::{Edit, Fact, FactSource, Inner, MAX_LINE, Store, Version, apply, reject_similar};
use crate::{Result, invalid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};
pub(super) const MAX_BATCH_LINE: usize = 1 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchRecord {
    consolidation: Vec<Version>,
}
#[derive(Deserialize)]
#[serde(untagged)]
#[allow(
    clippy::large_enum_variant,
    reason = "decoded records are consumed immediately, so boxing each ordinary fact only adds allocation"
)]
pub(super) enum StoredRecord {
    Batch(BatchRecord),
    Single(Version),
}

impl StoredRecord {
    pub(super) fn take_version(&mut self, member: usize) -> Option<Version> {
        match self {
            Self::Single(version) if member == 0 => Some(std::mem::take(version)),
            Self::Single(_) => None,
            Self::Batch(batch) => batch.consolidation.get_mut(member).map(std::mem::take),
        }
    }
}

impl Store {
    pub fn check_writable(&self) -> Result<()> {
        if self.lock()?.failed {
            return Err(invalid(
                "memory persistence failed; reopen the store before writing again",
            ));
        }
        Ok(())
    }

    /// Receives a session-owned move while checking the destination under the
    /// same owner that appends it. Retrying an admitted version is idempotent.
    pub fn receive_move(&self, mut version: Version) -> Result<Version> {
        self.path(&version.fact)?;
        if !super::valid_id(&version.fact.id)
            || version.fact.updated.is_none()
            || version.fact.forgotten
        {
            return Err(invalid(
                "a moved fact needs a valid id, timestamp, and live destination",
            ));
        }
        super::check_text(&version.fact.text)?;
        super::normalize_tags(&version.fact.tags)?;
        if version.reason.chars().count() > 300 || super::secret(&version.reason).is_some() {
            return Err(invalid("move reason is too long or contains a secret"));
        }
        if version.by.machine.is_empty() {
            version.by.machine.clone_from(&self.machine);
        }
        let mut inner = self.lock()?;
        let occupies_slot = {
            let versions = inner.versions();
            let existing = inner
                .latest
                .get(&version.fact.id)
                .map(|index| &versions[*index]);
            if let Some(existing) = existing
                && !super::newer(&version, existing)
            {
                return Ok(existing.clone());
            }
            existing.is_some_and(|existing| {
                !existing.fact.forgotten
                    && existing.fact.level == version.fact.level
                    && existing.fact.scope == version.fact.scope
            })
        };
        let facts = inner.facts(&version.fact.level, &version.fact.scope, false);
        if !occupies_slot && facts.len() >= super::MAX_FACTS {
            return Err(invalid(
                "that scope holds 200 facts; forget or merge some first",
            ));
        }
        reject_similar(&facts, &version.fact.text, &version.fact.id)?;
        self.write(&mut inner, version)
    }

    /// A person's edit, move, pin, or a newer peer version wins over model work.
    pub fn rewrite_if_current(&self, expected: &Fact, text: &str, reason: &str) -> Result<bool> {
        let mut inner = self.lock()?;
        if expected.pinned || !current(&inner, expected) {
            return Ok(false);
        }
        let by = FactSource {
            routine: "consolidate".into(),
            machine: self.machine.clone(),
            ..FactSource::default()
        };
        let version = apply(
            expected,
            Edit {
                text: Some(text.into()),
                reason: reason.into(),
                ..Edit::default()
            },
            by,
            inner.tick(),
        )?;
        if version.fact.text == expected.text {
            return Ok(false);
        }
        reject_similar(
            &inner.facts(&expected.level, &expected.scope, false),
            &version.fact.text,
            &expected.id,
        )?;
        self.write(&mut inner, version)?;
        Ok(true)
    }

    /// One scope uses one journal. A single bounded batch record keeps the
    /// survivor and tombstones together, including recovery of a torn append.
    pub fn merge_if_current(&self, expected: &[Fact], text: &str, reason: &str) -> Result<bool> {
        let mut inner = self.lock()?;
        let Some(expected) = merge_candidates(&inner, expected) else {
            return Ok(false);
        };
        let survivor = &expected[0];
        let by = FactSource {
            routine: "consolidate".into(),
            machine: self.machine.clone(),
            ..FactSource::default()
        };
        let mut versions = vec![apply(
            survivor,
            Edit {
                text: Some(text.into()),
                reason: reason.into(),
                ..Edit::default()
            },
            by.clone(),
            inner.tick(),
        )?];
        let ids = expected
            .iter()
            .map(|fact| fact.id.as_str())
            .collect::<BTreeSet<_>>();
        let others = inner
            .facts(&survivor.level, &survivor.scope, false)
            .into_iter()
            .filter(|fact| !ids.contains(fact.id.as_str()))
            .collect::<Vec<_>>();
        reject_similar(&others, &versions[0].fact.text, "")?;
        for fact in &expected[1..] {
            versions.push(apply(
                fact,
                Edit {
                    forgotten: Some(true),
                    reason: format!("merged into {}", survivor.id),
                    ..Edit::default()
                },
                by.clone(),
                inner.tick(),
            )?);
        }
        self.append_consolidation(&mut inner, versions)?;
        Ok(true)
    }

    fn append_consolidation(&self, inner: &mut Inner, versions: Vec<Version>) -> Result<()> {
        if inner.failed {
            return Err(invalid(
                "memory persistence failed; reopen the store before writing again",
            ));
        }
        let path = self.path(&versions[0].fact)?;
        for version in &versions {
            if self.path(&version.fact)? != path {
                return Err(invalid("consolidation must stay in one scope"));
            }
            if serde_json::to_vec(version)?.len() + 1 > MAX_LINE {
                return Err(invalid("memory version exceeds 64 KiB"));
            }
        }
        let mut bytes = serde_json::to_vec(&BatchRecord {
            consolidation: versions.clone(),
        })?;
        bytes.push(b'\n');
        if bytes.len() > MAX_BATCH_LINE {
            return Err(invalid("memory consolidation batch exceeds 1 MiB"));
        }
        let (journal, offset, len) = match super::replay::append(&path, &bytes) {
            Ok(location) => location,
            Err(error) => {
                inner.failed = true;
                return Err(error);
            }
        };
        for (member, version) in versions.into_iter().enumerate() {
            let location = super::Locator::new(&journal, offset, len, member, &version);
            inner.index(version, location);
        }
        Ok(())
    }
    pub(super) fn replay_consolidation(&self, path: &Path, line: &[u8]) -> Vec<Version> {
        let record = match serde_json::from_slice::<StoredRecord>(line) {
            Ok(StoredRecord::Batch(record)) => record,
            Ok(StoredRecord::Single(version)) if line.len() <= MAX_LINE => return vec![version],
            _ => return Vec::new(),
        };
        if !(2..=super::MAX_FACTS).contains(&record.consolidation.len()) {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        if record.consolidation.iter().any(|version| {
            !super::valid_id(&version.fact.id)
                || version.fact.updated.is_none()
                || self.path(&version.fact).as_deref().ok() != Some(path)
                || super::check_text(&version.fact.text).is_err()
                || super::normalize_tags(&version.fact.tags).is_err()
                || !seen.insert(&version.fact.id)
        }) {
            return Vec::new();
        }
        record.consolidation
    }
}
fn current(inner: &Inner, expected: &Fact) -> bool {
    !expected.forgotten
        && inner
            .latest
            .get(&expected.id)
            .is_some_and(|index| inner.versions()[*index].fact == *expected)
}
fn merge_candidates(inner: &Inner, expected: &[Fact]) -> Option<Vec<Fact>> {
    let first = expected.first()?;
    let mut seen = BTreeSet::new();
    let mut facts = Vec::new();
    for fact in expected {
        if fact.level != first.level || fact.scope != first.scope || !current(inner, fact) {
            return None;
        }
        if seen.insert(&fact.id) {
            facts.push(fact.clone());
        }
    }
    if facts.len() < 2 || facts.iter().filter(|fact| fact.pinned).count() > 1 {
        return None;
    }
    if let Some(pinned) = facts.iter().position(|fact| fact.pinned) {
        facts.swap(0, pinned);
    }
    Some(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Draft;
    fn facts(store: &Store) -> Vec<Fact> {
        [
            "Run the check target before committing.",
            "Checks must pass before each commit.",
            "Benchmarks require a quiet machine.",
        ]
        .into_iter()
        .map(|text| {
            store
                .add(
                    Draft {
                        level: "project".into(),
                        scope: "repo".into(),
                        text: text.into(),
                        ..Draft::default()
                    },
                    FactSource::default(),
                    true,
                )
                .unwrap()
                .fact
        })
        .collect()
    }
    #[test]
    fn merge_is_durable_reversible_and_tracks_the_survivor() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("memory"), "mac").unwrap();
        let facts = facts(&store);
        assert!(
            store
                .merge_if_current(
                    &facts[..2],
                    "Run the check target before every commit.",
                    "same rule"
                )
                .unwrap()
        );
        assert_eq!(store.facts("project", "repo", false).unwrap().len(), 2);
        let survivor = store.get(&facts[0].id).unwrap().unwrap();
        assert!(survivor.text.contains("every commit"));
        assert!(store.get(&facts[1].id).unwrap().unwrap().forgotten);
        let history = store.history(&facts[0].id).unwrap();
        assert_eq!(history.last().unwrap().by.routine, "consolidate");
        assert_eq!(
            store.replaced(&[facts[1].id.clone()]).unwrap()[&facts[1].id],
            facts[0].id
        );
        let changes = store.watch(3).unwrap().next_replay_page().unwrap();
        assert_eq!(changes.iter().map(|v| v.seq).collect::<Vec<_>>(), [4, 5]);
        assert_eq!(changes[0].fact.id, facts[0].id);
        assert_eq!(changes[1].fact.id, facts[1].id);
        drop(store);
        let restored = Store::open(root.path().join("memory"), "mac").unwrap();
        assert_eq!(
            restored
                .watch(4)
                .unwrap()
                .next_replay_page()
                .unwrap()
                .as_slice(),
            std::slice::from_ref(&changes[1])
        );
        assert_eq!(restored.facts("project", "repo", false).unwrap().len(), 2);
        restored
            .revert(
                &facts[0].id,
                facts[0].updated.unwrap(),
                FactSource::default(),
            )
            .unwrap();
        assert_eq!(
            restored.get(&facts[0].id).unwrap().unwrap().text,
            facts[0].text
        );
    }
    #[test]
    fn concurrent_human_edit_or_pin_rejects_the_entire_merge() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("memory"), "mac").unwrap();
        let facts = facts(&store);
        store
            .change(
                &facts[1].id,
                Edit {
                    pinned: Some(true),
                    ..Edit::default()
                },
                FactSource {
                    client: "human".into(),
                    ..FactSource::default()
                },
            )
            .unwrap();
        let seq = store.seq().unwrap();
        assert!(
            !store
                .merge_if_current(&facts[..2], "Combined rule.", "same rule")
                .unwrap()
        );
        assert_eq!(store.seq().unwrap(), seq);
        assert!(!store.get(&facts[0].id).unwrap().unwrap().forgotten);
        assert!(
            !store
                .rewrite_if_current(&facts[1], "Changed rule.", "old snapshot")
                .unwrap()
        );
    }
    #[test]
    fn malformed_or_secret_replacement_cannot_forget_any_source() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("memory"), "mac").unwrap();
        let facts = facts(&store);
        let seq = store.seq().unwrap();
        for text in ["", "password=secret123"] {
            assert!(
                store
                    .merge_if_current(&facts[..2], text, "untrusted model")
                    .is_err()
            );
        }
        assert_eq!(store.seq().unwrap(), seq);
        assert!(
            facts
                .iter()
                .all(|fact| !store.get(&fact.id).unwrap().unwrap().forgotten)
        );
    }
    #[test]
    fn pinned_survivor_is_kept_but_two_pinned_facts_require_a_person() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("memory"), "mac").unwrap();
        let mut facts = facts(&store);
        store
            .change(
                &facts[1].id,
                Edit {
                    pinned: Some(true),
                    ..Edit::default()
                },
                FactSource::default(),
            )
            .unwrap();
        facts[1] = store.get(&facts[1].id).unwrap().unwrap();
        assert!(
            store
                .merge_if_current(
                    &facts[..2],
                    "Run checks before each commit.",
                    "duplicate rules"
                )
                .unwrap()
        );
        assert!(!store.get(&facts[1].id).unwrap().unwrap().forgotten);
        assert!(store.get(&facts[0].id).unwrap().unwrap().forgotten);
        let pinned = store.get(&facts[1].id).unwrap().unwrap();
        assert!(
            !store
                .rewrite_if_current(&pinned, "Overwrite a pin.", "model")
                .unwrap()
        );
        store
            .change(
                &facts[2].id,
                Edit {
                    pinned: Some(true),
                    ..Edit::default()
                },
                FactSource::default(),
            )
            .unwrap();
        let another = store.get(&facts[2].id).unwrap().unwrap();
        assert!(
            !store
                .merge_if_current(&[pinned, another], "Combined pin.", "model")
                .unwrap()
        );
    }
    #[test]
    fn failed_batch_does_not_publish_half_a_merge_and_reopen_recovers_sources() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("memory");
        let store = Store::open(&path, "mac").unwrap();
        let facts = facts(&store);
        let journal = store.path(&facts[0]).unwrap();
        let saved = journal.with_extension("saved");
        std::fs::rename(&journal, &saved).unwrap();
        std::fs::create_dir(&journal).unwrap();
        let seq = store.seq().unwrap();
        assert!(
            store
                .merge_if_current(&facts[..2], "Run checks before each commit.", "same rule")
                .is_err()
        );
        assert_eq!(store.seq().unwrap(), seq);
        assert!(
            facts
                .iter()
                .all(|fact| store.get(&fact.id).unwrap().as_ref() == Some(fact))
        );
        drop(store);
        std::fs::remove_dir(&journal).unwrap();
        std::fs::rename(saved, journal).unwrap();
        let reopened = Store::open(path, "mac").unwrap();
        assert_eq!(reopened.facts("project", "repo", false).unwrap().len(), 3);
    }
}

#[cfg(test)]
mod move_tests {
    use super::*;
    use crate::memory::{Draft, new_fact};
    use std::sync::{Arc, Barrier};
    #[test]
    fn concurrent_moves_compete_atomically_for_the_last_destination_slot() {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(root.path().join("memory"), "mac").unwrap());
        for number in 0..(super::super::MAX_FACTS - 1) {
            store
                .add(
                    Draft {
                        level: "project".into(),
                        scope: "repo".into(),
                        text: format!("Component{number} keeps invariant{number}."),
                        ..Default::default()
                    },
                    FactSource::default(),
                    true,
                )
                .unwrap();
        }
        let barrier = Arc::new(Barrier::new(3));
        let mut workers = Vec::new();
        for text in [
            "The API rejects unsigned envelopes.",
            "The default branch is protected.",
        ] {
            let store = store.clone();
            let barrier = barrier.clone();
            let mut version = new_fact(
                Draft {
                    level: "project".into(),
                    scope: "repo".into(),
                    text: text.into(),
                    ..Default::default()
                },
                FactSource::default(),
                chrono::Utc::now().fixed_offset(),
            )
            .unwrap();
            version.change = "move".into();
            workers.push(std::thread::spawn(move || {
                barrier.wait();
                store.receive_move(version)
            }));
        }
        barrier.wait();
        let successes = workers
            .into_iter()
            .map(|worker| worker.join().unwrap().is_ok())
            .filter(|success| *success)
            .count();
        assert_eq!(successes, 1);
        assert_eq!(
            store.facts("project", "repo", false).unwrap().len(),
            super::super::MAX_FACTS
        );
    }
    #[test]
    fn retry_of_admitted_move_keeps_identity_timestamp_and_sequence() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("memory"), "mac").unwrap();
        let mut version = new_fact(
            Draft {
                level: "project".into(),
                scope: "repo".into(),
                text: "Shared compiler configuration.".into(),
                ..Default::default()
            },
            FactSource {
                client: "human".into(),
                ..Default::default()
            },
            chrono::Utc::now().fixed_offset(),
        )
        .unwrap();
        version.change = "move".into();
        let timestamp = version.fact.updated;
        let first = store.receive_move(version.clone()).unwrap();
        let seq = store.seq().unwrap();
        let again = store.receive_move(version).unwrap();
        assert_eq!(again, first);
        assert_eq!(again.fact.updated, timestamp);
        assert_eq!(again.by.client, "human");
        assert_eq!(again.by.machine, "mac");
        assert_eq!(store.seq().unwrap(), seq);
    }
}

#[cfg(test)]
mod crash_tests {
    use super::*;
    use crate::memory::Draft;
    #[test]
    fn every_torn_batch_prefix_replays_all_or_none_of_the_merge() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("memory");
        let store = Store::open(&directory, "mac").unwrap();
        let facts = [
            "Run the check target before committing.",
            "Checks must pass before each commit.",
        ]
        .map(|text| {
            store
                .add(
                    Draft {
                        level: "project".into(),
                        scope: "repo".into(),
                        text: text.into(),
                        ..Default::default()
                    },
                    FactSource::default(),
                    true,
                )
                .unwrap()
                .fact
        });
        let path = store.path(&facts[0]).unwrap();
        let before = std::fs::read(&path).unwrap();
        store
            .merge_if_current(&facts, "Run checks before every commit.", "same rule")
            .unwrap();
        let complete = std::fs::read(&path).unwrap();
        let batch = complete[before.len()..].to_vec();
        assert_eq!(batch.last(), Some(&b'\n'));
        assert!(!batch[..batch.len() - 1].contains(&b'\n'));
        drop(store);
        for cut in 0..=batch.len() {
            let mut bytes = before.clone();
            bytes.extend_from_slice(&batch[..cut]);
            std::fs::write(&path, bytes).unwrap();
            let replay = Store::open(&directory, "mac").unwrap();
            let active = replay.facts("project", "repo", false).unwrap();
            if cut == batch.len() {
                assert_eq!(active.len(), 1, "complete batch");
                assert!(replay.get(&facts[1].id).unwrap().unwrap().forgotten);
            } else {
                assert_eq!(active.len(), 2, "torn at byte{cut}");
                assert_eq!(
                    replay.get(&facts[0].id).unwrap().unwrap().text,
                    facts[0].text
                );
                assert!(!replay.get(&facts[1].id).unwrap().unwrap().forgotten);
            }
        }
    }
}
