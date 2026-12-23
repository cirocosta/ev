//! Interval occurrence state. All timestamps are UTC epoch seconds.

use crate::{Error, Result, fs, invalid};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// An occurrence remains valid until its exclusive expiry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Occurrence {
    pub due: i64,
    pub expires: Option<i64>,
}

/// A cursor anchored to the original schedule, with at most one pending item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interval {
    #[serde(rename = "interval")]
    period: i64,
    next_due: Option<i64>,
    pending: Option<Occurrence>,
    revision: u64,
    paused: bool,
}

impl Interval {
    /// `first_due` is the first anchored tick; `interval` must be positive.
    pub fn new(first_due: i64, interval: i64, revision: u64) -> Option<Self> {
        (interval > 0).then_some(Self {
            period: interval,
            next_due: Some(first_due),
            pending: None,
            revision,
            paused: false,
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn next_due(&self) -> Option<i64> {
        self.next_due
    }

    pub fn pending(&self) -> Option<Occurrence> {
        self.pending
    }

    /// Change pause state only if the caller observed the current revision.
    pub fn set_paused(&mut self, expected_revision: u64, paused: bool, now: i64) -> bool {
        if self.revision != expected_revision {
            return false;
        }
        if self.paused && !paused {
            self.advance(now);
        }
        self.paused = paused;
        if paused {
            self.pending = None;
        }
        true
    }

    /// Replace the revision and invalidate an outstanding pause decision.
    pub fn set_revision(&mut self, revision: u64, now: i64) {
        if revision > self.revision {
            if self.paused {
                self.advance(now);
            }
            self.revision = revision;
            self.paused = false;
            self.pending = None;
        }
    }

    /// Advance to `now`, coalescing elapsed ticks into the latest occurrence.
    /// A tick expires at the next anchored tick. Paused ticks are skipped.
    pub fn advance(&mut self, now: i64) {
        if self
            .pending
            .is_some_and(|item| item.expires.is_some_and(|expiry| now >= expiry))
        {
            self.pending = None;
        }
        let Some(due) = self.next_due.filter(|due| *due <= now) else {
            return;
        };
        // Wider arithmetic handles the entire i64 timestamp range without overflow.
        let interval = i128::from(self.period);
        let latest = i128::from(due) + (i128::from(now) - i128::from(due)) / interval * interval;
        let next = latest + interval;
        self.next_due = i64::try_from(next).ok();
        if !self.paused {
            // No representable exclusive expiry means there is no representable
            // instant at which this final occurrence can be observed as expired.
            self.pending = Some(Occurrence {
                due: i64::try_from(latest).expect("latest is between the prior due time and now"),
                expires: self.next_due,
            });
        }
    }

    /// Consume the pending item after advancing to the caller's clock time.
    pub fn take(&mut self, now: i64) -> Option<Occurrence> {
        self.advance(now);
        if self.paused {
            None
        } else {
            self.pending.take()
        }
    }
}

/// The immutable delivery identity and payload of a bound occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// The schedule this run belongs to, for the model to name.
    pub schedule: String,
    pub occurrence: Occurrence,
    pub input_id: String,
    pub session: String,
    pub incarnation: String,
    pub instruction: String,
}

impl Binding {
    fn validate(&self) -> Result<()> {
        if !ev_protocol::peer::valid_session(&self.input_id)
            || !ev_protocol::peer::valid_session(&self.session)
            || !ev_protocol::peer::valid_session(&self.incarnation)
            || self.instruction.is_empty()
            || self.instruction.len() > 64 * 1024
        {
            return Err(invalid("invalid schedule binding"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    revision: u64,
    instruction: String,
    session: String,
    incarnation: String,
    expires: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Creation {
    first_due: i64,
    interval: i64,
    grant: Grant,
}

/// An explicitly authorized replacement of the future schedule configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub revision: u64,
    pub first_due: i64,
    pub interval: i64,
    pub expires: i64,
    pub instruction: String,
}

const FORMAT: u32 = 1;
const MAX_HISTORY: usize = 32;
/// Each new schedule grants at most this many admitted turns before expiry.
pub const RUN_LIMIT: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBudget {
    pub limit: u32,
    pub admitted: u32,
}

impl Default for RunBudget {
    fn default() -> Self {
        Self {
            limit: RUN_LIMIT,
            admitted: 0,
        }
    }
}

/// The owner journal's receipt, not a claim that the input was delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionReceipt {
    pub seq: u64,
    /// Live ownership fence, absent when recovered from a closed on-disk journal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub occurrence: Occurrence,
    pub revision: u64,
    pub input_id: String,
    pub session: String,
    pub incarnation: String,
    pub admission: AdmissionReceipt,
}

/// Durable state for one schedule, including any occurrence already bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The stored shape. A reader refuses one it does not know.
    version: u32,
    pub interval: Interval,
    #[serde(default)]
    creation: Option<Creation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_edit: Option<Revision>,
    pub bound: Option<Binding>,
    #[serde(default)]
    bound_revision: Option<u64>,
    #[serde(default)]
    grant: Option<Grant>,
    /// The consent a cancel withdrew, kept so it can still be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked: Option<Grant>,
    /// The most recent admitted runs, oldest first. The journal owns outcomes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Run>,
    /// Older records without a known lifetime count can be read, but not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<RunBudget>,
}

impl Record {
    fn complete_binding(
        &mut self,
        binding: &Binding,
        admission: Option<AdmissionReceipt>,
    ) -> Result<()> {
        if self.bound.as_ref() != Some(binding) {
            return Err(Error::Conflict("schedule binding changed".into()));
        }
        if let Some(admission) = admission {
            if admission.seq == 0
                || admission
                    .lineage
                    .as_deref()
                    .is_some_and(|lineage| !ev_protocol::peer::valid_session(lineage))
            {
                return Err(invalid("invalid journal admission receipt"));
            }
            let revision = self
                .bound_revision
                .ok_or_else(|| invalid("schedule binding lacks a revision"))?;
            if let Some(budget) = &mut self.budget {
                if budget.admitted >= budget.limit {
                    return Err(Error::Conflict("schedule run limit reached".into()));
                }
                budget.admitted += 1;
            }
            if self.history.len() == MAX_HISTORY {
                self.history.remove(0);
            }
            self.history.push(Run {
                occurrence: binding.occurrence,
                revision,
                input_id: binding.input_id.clone(),
                session: binding.session.clone(),
                incarnation: binding.incarnation.clone(),
                admission,
            });
        }
        self.bound = None;
        self.bound_revision = None;
        Ok(())
    }

    /// Clear a binding its owner proved was never admitted and will not be
    /// under this input id. The occurrence waits again while it is current.
    fn release(&mut self, binding: &Binding, now: i64) -> Result<()> {
        if !self.interval.paused
            && self.bound_revision == Some(self.interval.revision)
            && binding.occurrence.expires.is_none_or(|expiry| now < expiry)
            && self
                .interval
                .pending
                .is_none_or(|pending| pending.due <= binding.occurrence.due)
        {
            self.interval.pending = Some(binding.occurrence);
        }
        self.complete_binding(binding, None)
    }

    fn has_run_capacity(&self) -> bool {
        self.budget
            .is_some_and(|budget| budget.admitted < budget.limit)
    }

    /// Next eligible anchored tick, not a promise of admission. Read-only.
    pub fn next_run(&self, now: i64) -> Option<i64> {
        self.active_target(now)?;
        if self.interval.paused {
            return None;
        }
        let expires = self.grant.as_ref()?.expires;
        let next = if let Some(binding) = self.bound.as_ref().filter(|binding| {
            self.bound_revision == Some(self.interval.revision)
                && binding.occurrence.expires.is_none_or(|expiry| now < expiry)
        }) {
            Some(binding.occurrence.due)
        } else {
            let mut cursor = self.interval.clone();
            cursor.advance(now);
            cursor
                .pending
                .map(|pending| pending.due)
                .or(cursor.next_due)
        };
        next.filter(|due| *due < expires)
    }

    /// The instruction, target session and expiry last consented to, whether
    /// or not the consent still holds.
    pub fn terms(&self) -> Option<(&str, &str, i64)> {
        let grant = self.grant.as_ref().or(self.revoked.as_ref())?;
        Some((&grant.instruction, &grant.session, grant.expires))
    }

    /// Where the schedule stands, in one word.
    pub fn state(&self, now: i64) -> &'static str {
        match &self.grant {
            None if self.revoked.is_some() => "cancelled",
            None => "ungranted",
            Some(grant) if now >= grant.expires => "expired",
            Some(_) if !self.has_run_capacity() => "exhausted",
            Some(_) if self.interval.paused => "paused",
            Some(_) => "active",
        }
    }

    /// Return the target of a currently authorized revision.
    pub fn active_target(&self, now: i64) -> Option<(&str, &str, u64)> {
        if !self.has_run_capacity() {
            return None;
        }
        let grant = self.grant.as_ref()?;
        (grant.revision == self.interval.revision && now < grant.expires).then_some((
            &grant.session,
            &grant.incarnation,
            grant.revision,
        ))
    }
}

/// A single schedule record. All writers must use the same path.
///
/// The caller must provide an existing owned private parent directory and ensure
/// its creation and those of its ancestors are durable before writing. This
/// store does not create or sync those directory entries.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
}

/// Holds the schedule lock until the caller finishes admission.
#[must_use]
pub struct DispatchGuard {
    _lock: std::fs::File,
    path: PathBuf,
    record: Record,
}

impl DispatchGuard {
    /// Commit admission history and clear the binding under the same writer lock.
    /// No receipt is only for an expired occurrence proved unadmitted by its owner.
    pub fn complete(
        mut self,
        binding: &Binding,
        admission: Option<AdmissionReceipt>,
    ) -> Result<()> {
        self.record.complete_binding(binding, admission)?;
        let bytes = serde_json::to_vec_pretty(&self.record)?;
        fs::replace(&self.path, &bytes)
    }

    /// Give the occurrence back. The caller holds the owner lock and has
    /// proved, under it, that the journal cannot hold this input.
    pub fn release(mut self, binding: &Binding, now: i64) -> Result<()> {
        self.record.release(binding, now)?;
        fs::replace(&self.path, &serde_json::to_vec_pretty(&self.record)?)
    }
}

impl Grant {
    fn new(
        revision: u64,
        instruction: String,
        session: String,
        incarnation: String,
        expires: i64,
        now: i64,
    ) -> Result<Self> {
        if instruction.trim().is_empty()
            || instruction.len() > 64 * 1024
            // The record keeps creation, current consent, edit and binding.
            || serde_json::to_vec(&instruction)?.len() > 128 * 1024
            || expires <= now
            || !ev_protocol::peer::valid_session(&session)
            || !ev_protocol::peer::valid_session(&incarnation)
        {
            return Err(invalid("invalid schedule grant"));
        }
        Ok(Self {
            revision,
            instruction,
            session,
            incarnation,
            expires,
        })
    }
}

impl Store {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The record's file name, which the server makes the schedule id.
    fn id(&self) -> String {
        self.path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub fn read(&self) -> Result<Option<Record>> {
        let bytes = match fs::read(&self.path, 1 << 20) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let value = fs::unique_json(&bytes)?;
        // checked first: a later format may hold fields this one refuses.
        if value["version"] != FORMAT {
            return Err(invalid("unknown schedule format version"));
        }
        let record: Record = serde_json::from_value(value)?;
        if record.interval.period <= 0 {
            return Err(invalid("invalid interval"));
        }
        if record.history.len() > MAX_HISTORY {
            return Err(invalid("schedule history exceeds its bound"));
        }
        if record.budget.is_some_and(|budget| {
            budget.limit == 0
                || budget.limit > RUN_LIMIT
                || budget.admitted > budget.limit
                || usize::try_from(budget.admitted).unwrap_or(0) < record.history.len()
        }) {
            return Err(invalid("invalid schedule run budget"));
        }
        if let Some(binding) = &record.bound {
            binding.validate()?;
        }
        Ok(Some(record))
    }

    /// Verify a binding under the writer lock and hold it through admission.
    pub fn dispatch_guard(
        &self,
        binding: &Binding,
        revision: u64,
        now: i64,
    ) -> Result<DispatchGuard> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let record = self
            .read()?
            .ok_or_else(|| Error::Conflict("schedule changed; reload and retry".into()))?;
        if !record.has_run_capacity()
            || record.interval.paused
            || record.interval.revision != revision
            || record.bound.as_ref() != Some(binding)
            || record.bound_revision != Some(revision)
            || binding
                .occurrence
                .expires
                .is_some_and(|expiry| now >= expiry)
            || !record.grant.as_ref().is_some_and(|grant| {
                grant.revision == revision
                    && grant.instruction == binding.instruction
                    && grant.session == binding.session
                    && grant.incarnation == binding.incarnation
                    && now < grant.expires
            })
        {
            return Err(Error::Conflict("schedule binding is not eligible".into()));
        }
        Ok(DispatchGuard {
            _lock: lock,
            path: self.path.clone(),
            record,
        })
    }

    /// Lock and verify the exact expired binding before reconciling admission.
    ///
    /// The caller must hold this guard while locking the matching loaded session
    /// owner and checking its durable receipt and any journal or storage
    /// uncertainty. Expiry or a missing receipt alone does not justify clearing.
    pub fn expired_binding_guard(&self, binding: &Binding, now: i64) -> Result<DispatchGuard> {
        if binding.occurrence.expires.is_none_or(|expiry| now < expiry) {
            return Err(Error::Conflict("schedule binding is not expired".into()));
        }
        self.binding_guard(binding)
    }

    /// Lock the schedule while it still holds exactly `binding`. No dispatch
    /// of it is in flight while the guard lives.
    pub fn binding_guard(&self, binding: &Binding) -> Result<DispatchGuard> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let record = self
            .read()?
            .ok_or_else(|| Error::Conflict("schedule changed; reload and retry".into()))?;
        if record.bound.as_ref() != Some(binding) {
            return Err(Error::Conflict("schedule binding changed".into()));
        }
        Ok(DispatchGuard {
            _lock: lock,
            path: self.path.clone(),
            record,
        })
    }

    /// Create a schedule only when no record exists.
    pub fn create(&self, first_due: i64, interval: i64, revision: u64) -> Result<()> {
        let interval = Interval::new(first_due, interval, revision)
            .ok_or_else(|| invalid("invalid interval"))?;
        self.update(None, |current| {
            *current = Some(Record {
                version: FORMAT,
                interval,
                creation: None,
                last_edit: None,
                bound: None,
                bound_revision: None,
                grant: None,
                revoked: None,
                history: Vec::new(),
                budget: Some(RunBudget::default()),
            });
            Ok(())
        })
    }

    /// Check a previously published creation without consulting mutable schedule state.
    #[allow(clippy::too_many_arguments)]
    pub fn creation_replay(
        &self,
        first_due: i64,
        interval: i64,
        revision: u64,
        instruction: &str,
        session: &str,
        incarnation: &str,
        expires: i64,
    ) -> Result<bool> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let Some(record) = self.read()? else {
            return Ok(false);
        };
        let creation = Creation {
            first_due,
            interval,
            grant: Grant {
                revision,
                instruction: instruction.into(),
                session: session.into(),
                incarnation: incarnation.into(),
                expires,
            },
        };
        if record.creation.as_ref() == Some(&creation) {
            fs::sync(parent)?;
            Ok(true)
        } else {
            Err(Error::Conflict("schedule changed; reload and retry".into()))
        }
    }

    /// Atomically create a schedule and its consent after caller authorization.
    ///
    /// Validation runs under the schedule lock. Its guard remains held until
    /// publication completes, preserving the schedule-then-owner lock order.
    #[allow(clippy::too_many_arguments)]
    pub fn create_granted<G>(
        &self,
        first_due: i64,
        interval: i64,
        revision: u64,
        instruction: String,
        session: String,
        incarnation: String,
        expires: i64,
        now: i64,
        validate_owner: impl FnOnce() -> Result<G>,
    ) -> Result<()> {
        let creation = Creation {
            first_due,
            interval,
            grant: Grant {
                revision,
                instruction,
                session,
                incarnation,
                expires,
            },
        };
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        if let Some(record) = self.read()? {
            return if record.creation.as_ref() == Some(&creation) {
                fs::sync(parent)
            } else {
                Err(Error::Conflict("schedule changed; reload and retry".into()))
            };
        }
        let interval = Interval::new(first_due, interval, revision)
            .ok_or_else(|| invalid("invalid interval"))?;
        let grant = Grant::new(
            revision,
            creation.grant.instruction.clone(),
            creation.grant.session.clone(),
            creation.grant.incarnation.clone(),
            expires,
            now,
        )?;
        let guard = validate_owner()?;
        let record = Record {
            version: FORMAT,
            interval,
            creation: Some(creation),
            last_edit: None,
            bound: None,
            bound_revision: None,
            grant: Some(grant),
            revoked: None,
            history: Vec::new(),
            budget: Some(RunBudget::default()),
        };
        let result = fs::replace(&self.path, &serde_json::to_vec_pretty(&record)?);
        drop(guard);
        result
    }

    fn update(
        &self,
        previous: Option<&Record>,
        transition: impl FnOnce(&mut Option<Record>) -> Result<()>,
    ) -> Result<()> {
        self.update_guarded(previous, transition)
    }

    fn update_guarded<G>(
        &self,
        previous: Option<&Record>,
        transition: impl FnOnce(&mut Option<Record>) -> Result<G>,
    ) -> Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let mut current = self.read()?;
        if current.as_ref() != previous {
            return Err(Error::Conflict("schedule changed; reload and retry".into()));
        }
        let guard = transition(&mut current)?;
        let bytes =
            serde_json::to_vec_pretty(&current.ok_or_else(|| invalid("missing schedule"))?)?;
        let result = fs::replace(&self.path, &bytes);
        drop(guard);
        result
    }

    /// Store consent after the caller has authenticated and authorized the user.
    pub fn grant(
        &self,
        previous: &Record,
        instruction: String,
        session: String,
        incarnation: String,
        expires: i64,
        now: i64,
    ) -> Result<()> {
        let grant = Grant::new(
            previous.interval.revision,
            instruction,
            session,
            incarnation,
            expires,
            now,
        )?;
        self.update(Some(previous), |current| {
            let record = current.as_mut().unwrap();
            record.grant = Some(grant);
            record.revoked = None;
            Ok(())
        })
    }

    /// Replace only future consent. A bound occurrence might already have
    /// reached the journal, so refuse new edits until it is reconciled.
    pub fn revise(&self, edit: Revision, now: i64) -> Result<u64> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let mut record = self
            .read()?
            .ok_or_else(|| Error::Conflict("schedule not found".into()))?;
        let revision = edit
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("schedule revision overflow"))?;
        if record.last_edit.as_ref() == Some(&edit) {
            // Recover the exact receipt even if the revision has since bound a
            // run, paused, expired or been revoked. Do not write new consent.
            fs::sync(parent)?;
            return Ok(revision);
        }
        if record.interval.revision != edit.revision {
            return Err(Error::Conflict("schedule revision changed".into()));
        }
        if record.bound.is_some() {
            return Err(Error::Conflict(
                "reconcile the bound schedule occurrence before editing".into(),
            ));
        }
        if !record.has_run_capacity() {
            return Err(Error::Conflict(
                "schedule run limit reached or unknown".into(),
            ));
        }
        let previous = record
            .grant
            .as_ref()
            .filter(|grant| grant.revision == edit.revision && now < grant.expires)
            .ok_or_else(|| Error::Conflict("schedule has no active editable grant".into()))?;
        if edit.first_due < now || edit.first_due >= edit.expires {
            return Err(invalid(
                "first due must be current or future and before expiry",
            ));
        }
        let mut interval = Interval::new(edit.first_due, edit.interval, revision)
            .ok_or_else(|| invalid("invalid interval"))?;
        interval.paused = record.interval.paused;
        record.grant = Some(Grant::new(
            revision,
            edit.instruction.clone(),
            previous.session.clone(),
            previous.incarnation.clone(),
            edit.expires,
            now,
        )?);
        record.interval = interval;
        record.last_edit = Some(edit);
        fs::replace(&self.path, &serde_json::to_vec_pretty(&record)?)?;
        Ok(revision)
    }

    pub fn revoke(&self, previous: &Record) -> Result<()> {
        self.update(Some(previous), |current| {
            let record = current.as_mut().unwrap();
            if let Some(grant) = record.grant.take() {
                record.revoked = Some(grant);
            }
            Ok(())
        })
    }

    /// Remove a schedule that can no longer run. False if there is none. The
    /// lock file stays, so every writer still serializes on one inode.
    pub fn delete(&self, now: i64) -> Result<bool> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let Some(record) = self.read()? else {
            return Ok(false);
        };
        if matches!(record.state(now), "active" | "paused") {
            return Err(Error::Conflict(
                "cancel the schedule before deleting it".into(),
            ));
        }
        std::fs::remove_file(&self.path)?;
        fs::sync(parent)?;
        Ok(true)
    }

    pub fn advance(&self, previous: &Record, now: i64) -> Result<()> {
        self.update(Some(previous), |current| {
            current.as_mut().unwrap().interval.advance(now);
            Ok(())
        })
    }

    pub fn set_paused(
        &self,
        previous: &Record,
        expected_revision: u64,
        paused: bool,
        now: i64,
    ) -> Result<()> {
        self.update(Some(previous), |current| {
            let record = current.as_mut().unwrap();
            if !paused && record.active_target(now).is_none() {
                return Err(Error::Conflict("schedule grant is not active".into()));
            }
            if !record.interval.set_paused(expected_revision, paused, now) {
                return Err(Error::Conflict("schedule revision changed".into()));
            }
            Ok(())
        })
    }

    pub fn set_revision(&self, previous: &Record, revision: u64, now: i64) -> Result<()> {
        self.update(Some(previous), |current| {
            let interval = &mut current.as_mut().unwrap().interval;
            if revision <= interval.revision {
                return Err(Error::Conflict("schedule revision must advance".into()));
            }
            interval.set_revision(revision, now);
            Ok(())
        })
    }

    /// Move existing consent to a verified successor under the admission lock.
    /// The owner proof must fence the old chapter and return the exact receipt,
    /// or prove the bound input cannot be admitted there.
    pub fn roll_target(
        &self,
        previous: &Record,
        next: (&str, &str),
        now: i64,
        prove: impl FnOnce(&str, &str, Option<&Binding>) -> Result<Option<AdmissionReceipt>>,
    ) -> Result<()> {
        let (session, incarnation) = next;
        if !ev_protocol::peer::valid_session(session)
            || !ev_protocol::peer::valid_session(incarnation)
        {
            return Err(invalid("invalid successor chapter"));
        }
        self.update(Some(previous), |current| {
            let record = current.as_mut().unwrap();
            let (old, old_incarnation, _) = record
                .active_target(now)
                .ok_or_else(|| Error::Conflict("schedule grant is not active".into()))?;
            if old == session || record.interval.paused {
                return Err(Error::Conflict(
                    "schedule cannot transfer to this chapter now".into(),
                ));
            }
            if record.bound.as_ref().is_some_and(|binding| {
                binding.session != old || binding.incarnation != old_incarnation
            }) {
                return Err(Error::Conflict(
                    "binding does not match the old grant target".into(),
                ));
            }
            let receipt = prove(old, old_incarnation, record.bound.as_ref())?;
            if let Some(binding) = record.bound.clone() {
                if receipt.is_none() {
                    record.release(&binding, now)?;
                } else {
                    record.complete_binding(&binding, receipt)?;
                }
            } else if receipt.is_some() {
                return Err(invalid("receipt without a bound occurrence"));
            }
            record.interval.advance(now);
            let grant = record.grant.as_mut().unwrap();
            session.clone_into(&mut grant.session);
            incarnation.clone_into(&mut grant.incarnation);
            Ok(())
        })
    }

    /// Reconcile exactly the binding observed by the caller from its journal receipt.
    pub fn complete(
        &self,
        previous: &Record,
        binding: &Binding,
        admission: AdmissionReceipt,
    ) -> Result<()> {
        self.update(Some(previous), |current| {
            current
                .as_mut()
                .unwrap()
                .complete_binding(binding, Some(admission))
        })
    }

    /// Bind using the current consent, without accepting a caller-supplied payload.
    /// The returned revision must be passed to `dispatch_guard`.
    pub fn bind_granted(
        &self,
        previous: &Record,
        now: i64,
        input_id: String,
        session: String,
        incarnation: String,
    ) -> Result<(Binding, u64)> {
        let mut result = None;
        self.update(Some(previous), |current| {
            let record = current.as_mut().unwrap();
            if record.bound.is_some() {
                return Err(Error::Conflict("schedule occurrence already bound".into()));
            }
            let revision = record.interval.revision;
            if !record.has_run_capacity() {
                return Err(Error::Conflict(
                    "schedule run limit reached or unknown".into(),
                ));
            }
            let grant = record
                .grant
                .as_ref()
                .filter(|grant| {
                    grant.revision == revision
                        && now < grant.expires
                        && grant.session == session
                        && grant.incarnation == incarnation
                })
                .ok_or_else(|| Error::Conflict("schedule grant is not active".into()))?;
            let instruction = grant.instruction.clone();
            let occurrence = record
                .interval
                .take(now)
                .ok_or_else(|| Error::Conflict("no eligible schedule occurrence".into()))?;
            let binding = Binding {
                schedule: self.id(),
                occurrence,
                input_id,
                session,
                incarnation,
                instruction,
            };
            binding.validate()?;
            record.bound = Some(binding.clone());
            record.bound_revision = Some(revision);
            result = Some((binding, revision));
            Ok(())
        })?;
        Ok(result.expect("successful transition produces a binding"))
    }

    /// Bind the eligible occurrence atomically, consuming it from the cursor.
    #[cfg(test)]
    fn bind(
        &self,
        previous: &Record,
        now: i64,
        input_id: String,
        session: String,
        incarnation: String,
        instruction: String,
    ) -> Result<Binding> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))?;
        fs::check_private_dir(parent)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        let mut current = self
            .read()?
            .ok_or_else(|| Error::Conflict("schedule changed; reload and retry".into()))?;
        if &current != previous {
            return Err(Error::Conflict("schedule changed; reload and retry".into()));
        }
        if current.bound.is_some() {
            return Err(Error::Conflict("schedule occurrence already bound".into()));
        }
        let occurrence = current
            .interval
            .take(now)
            .ok_or_else(|| Error::Conflict("no eligible schedule occurrence".into()))?;
        let binding = Binding {
            schedule: self.id(),
            occurrence,
            input_id,
            session,
            incarnation,
            instruction,
        };
        binding.validate()?;
        current.bound = Some(binding.clone());
        current.bound_revision = Some(current.interval.revision);
        let bytes = serde_json::to_vec_pretty(&current)?;
        fs::replace(&self.path, &bytes)?;
        Ok(binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_holds_owner_guard_through_publication() {
        struct OwnerGuard<'a>(&'a Store, &'a std::sync::atomic::AtomicBool);
        impl Drop for OwnerGuard<'_> {
            fn drop(&mut self) {
                assert!(self.0.read().unwrap().is_some());
                self.1.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        let dropped = std::sync::atomic::AtomicBool::new(false);
        store
            .create_granted(
                0,
                10,
                1,
                "ok".into(),
                "b".repeat(32),
                "c".repeat(32),
                10,
                0,
                || {
                    let lock = fs::open_file(
                        &store.path.with_extension("lock"),
                        fs::OpenMode::ReadWriteCreate,
                    )?;
                    assert!(
                        lock.try_lock().is_err(),
                        "validation must hold the schedule lock"
                    );
                    Ok(OwnerGuard(&store, &dropped))
                },
            )
            .unwrap();
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn declined_owner_validation_leaves_no_record() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        let result = store.create_granted(
            0,
            10,
            1,
            "ok".into(),
            "b".repeat(32),
            "c".repeat(32),
            10,
            0,
            || -> Result<()> { Err(Error::Conflict("owner declined".into())) },
        );
        assert!(matches!(result, Err(Error::Conflict(_))));
        assert_eq!(store.read().unwrap(), None);
    }

    #[test]
    fn create_granted_reopens_with_authorized_delivery() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let path = parent.join("state.json");
        Store::open(&path)
            .create_granted(
                5,
                10,
                7,
                "authorized".into(),
                "b".repeat(32),
                "c".repeat(32),
                20,
                0,
                || Ok(()),
            )
            .unwrap();
        let store = Store::open(&path);
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.interval.next_due(), Some(5));
        let (binding, revision) = store
            .bind_granted(&record, 5, "a".repeat(32), "b".repeat(32), "c".repeat(32))
            .unwrap();
        assert_eq!(binding.instruction, "authorized");
        assert_eq!(revision, 7);
        let _guard = store.dispatch_guard(&binding, revision, 5).unwrap();
    }

    #[test]
    fn concurrent_granted_creation_keeps_only_the_winning_grant() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        let start = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let launch = |instruction: &'static str| {
                let store = &store;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    let result = store.create_granted(
                        5,
                        10,
                        1,
                        instruction.into(),
                        "b".repeat(32),
                        "c".repeat(32),
                        20,
                        0,
                        || Ok(()),
                    );
                    (instruction, result)
                })
            };
            let first = launch("first");
            let second = launch("second");
            [first.join().unwrap(), second.join().unwrap()]
        });
        let [(winner, Ok(())), (_, Err(Error::Conflict(_)))] = (if results[0].1.is_ok() {
            results
        } else {
            let [first, second] = results;
            [second, first]
        }) else {
            panic!("exactly one creation must succeed");
        };
        let record = store.read().unwrap().unwrap();
        let (binding, _) = store
            .bind_granted(&record, 5, "a".repeat(32), "b".repeat(32), "c".repeat(32))
            .unwrap();
        assert_eq!(binding.instruction, winner);
    }

    #[test]
    fn create_granted_rejects_invalid_and_existing_records() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        for (interval, instruction, session, incarnation, expires) in [
            (0, "ok".to_string(), "b".repeat(32), "c".repeat(32), 10),
            (10, " ".to_string(), "b".repeat(32), "c".repeat(32), 10),
            (10, "x".repeat(65537), "b".repeat(32), "c".repeat(32), 10),
            (10, "ok".to_string(), String::new(), "c".repeat(32), 10),
            (10, "ok".to_string(), "b".repeat(32), String::new(), 10),
            (10, "ok".to_string(), "b".repeat(32), "c".repeat(32), 0),
        ] {
            assert!(
                store
                    .create_granted(
                        0,
                        interval,
                        1,
                        instruction,
                        session,
                        incarnation,
                        expires,
                        0,
                        || Ok(())
                    )
                    .is_err()
            );
            assert_eq!(store.read().unwrap(), None);
        }
        store
            .create_granted(
                0,
                10,
                1,
                "ok".into(),
                "b".repeat(32),
                "c".repeat(32),
                10,
                0,
                || Ok(()),
            )
            .unwrap();
        let original = store.read().unwrap();
        store
            .create_granted(
                0,
                10,
                1,
                "ok".into(),
                "b".repeat(32),
                "c".repeat(32),
                10,
                100,
                || -> Result<()> { panic!("replay must not reauthorize") },
            )
            .unwrap();
        assert_eq!(store.read().unwrap(), original);
        assert!(
            store
                .create_granted(
                    1,
                    20,
                    2,
                    "other".into(),
                    "b".repeat(32),
                    "c".repeat(32),
                    20,
                    0,
                    || Ok(())
                )
                .is_err()
        );
        assert_eq!(store.read().unwrap(), original);
    }

    #[test]
    fn expired_guard_requires_exact_expired_binding() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        let binding = store
            .bind(
                &initial,
                0,
                "a".repeat(32),
                "b".repeat(32),
                "c".repeat(32),
                "deliver".into(),
            )
            .unwrap();
        let mut other = binding.clone();
        other.input_id = "d".repeat(32);
        assert!(store.expired_binding_guard(&binding, 9).is_err());
        assert!(store.expired_binding_guard(&other, 10).is_err());
        let guard = store.expired_binding_guard(&binding, 10).unwrap();
        guard.complete(&binding, None).unwrap();
        assert!(store.expired_binding_guard(&binding, 10).is_err());
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.history.len(), 0);
        let next = store
            .bind(
                &record,
                10,
                "d".repeat(32),
                "b".repeat(32),
                "c".repeat(32),
                "deliver".into(),
            )
            .unwrap();
        assert_eq!(next.occurrence.due, 10);
    }

    #[test]
    fn binding_requires_current_grant_and_uses_its_instruction() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        let bind = |record: &Record, now| {
            store.bind_granted(record, now, "a".repeat(32), "b".repeat(32), "c".repeat(32))
        };
        assert!(bind(&initial, 0).is_err());
        assert_eq!(store.read().unwrap(), Some(initial.clone()));
        store
            .grant(
                &initial,
                "authorized".into(),
                "b".repeat(32),
                "c".repeat(32),
                10,
                0,
            )
            .unwrap();
        let granted = store.read().unwrap().unwrap();
        assert!(bind(&granted, 10).is_err());
        assert!(
            store
                .bind_granted(&granted, 0, "a".repeat(32), "d".repeat(32), "c".repeat(32))
                .is_err()
        );
        assert!(
            store
                .bind_granted(&granted, 0, "a".repeat(32), "b".repeat(32), "d".repeat(32))
                .is_err()
        );
        assert_eq!(store.read().unwrap(), Some(granted.clone()));
        let (binding, revision) = bind(&granted, 0).unwrap();
        assert_eq!(binding.instruction, "authorized");
        assert_eq!(revision, 1);
        drop(store.dispatch_guard(&binding, revision, 0).unwrap());
    }

    #[test]
    fn revise_preserves_admissions_and_replays_before_checking_a_binding() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let path = parent.join("state.json");
        let store = Store::open(&path);
        let session = "b".repeat(32);
        let incarnation = "c".repeat(32);
        store
            .create_granted(
                0,
                10,
                1,
                "old".into(),
                session.clone(),
                incarnation.clone(),
                200,
                -1,
                || Ok(()),
            )
            .unwrap();
        let initial = store.read().unwrap().unwrap();
        let (old, revision) = store
            .bind_granted(
                &initial,
                0,
                "a".repeat(32),
                session.clone(),
                incarnation.clone(),
            )
            .unwrap();
        let edit = Revision {
            revision,
            first_due: 20,
            interval: 10,
            expires: 220,
            instruction: "new".into(),
        };
        let bound = store.read().unwrap().unwrap();
        assert!(store.revise(edit.clone(), 0).is_err());
        assert_eq!(store.read().unwrap(), Some(bound));
        store
            .dispatch_guard(&old, 1, 0)
            .unwrap()
            .complete(
                &old,
                Some(AdmissionReceipt {
                    seq: 3,
                    lineage: None,
                }),
            )
            .unwrap();
        assert_eq!(store.revise(edit.clone(), 1).unwrap(), 2);
        let reopened = Store::open(&path);
        let updated = reopened.read().unwrap().unwrap();
        assert_eq!(updated.history[0].input_id, old.input_id);
        assert_eq!(updated.history[0].revision, 1);
        assert_eq!(updated.budget.unwrap().admitted, 1);
        assert_eq!(updated.interval.next_due(), Some(20));
        let (next, revision) = reopened
            .bind_granted(&updated, 20, "d".repeat(32), session, incarnation)
            .unwrap();
        assert_eq!((next.instruction.as_str(), revision), ("new", 2));
        let before = reopened.read().unwrap().unwrap();
        assert_eq!(reopened.revise(edit.clone(), 21).unwrap(), 2);
        let different = Revision {
            revision: 2,
            first_due: 22,
            ..edit.clone()
        };
        assert!(reopened.revise(different.clone(), 21).is_err());
        assert_eq!(reopened.read().unwrap(), Some(before.clone()));
        reopened.revoke(&before).unwrap();
        let revoked = reopened.read().unwrap().unwrap();
        assert_eq!(reopened.revise(edit, 230).unwrap(), 2);
        assert!(reopened.revise(different, 22).is_err());
        assert_eq!(reopened.read().unwrap(), Some(revoked));
    }

    #[test]
    fn recovered_admission_counts_once_and_exhausts_budget_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let path = parent.join("state.json");
        let store = Store::open(&path);
        store.create(0, 10, 1).unwrap();
        let session = "b".repeat(32);
        let incarnation = "c".repeat(32);
        let initial = store.read().unwrap().unwrap();
        store
            .grant(
                &initial,
                "authorized".into(),
                session.clone(),
                incarnation.clone(),
                100,
                0,
            )
            .unwrap();
        let granted = store.read().unwrap().unwrap();
        store
            .update(Some(&granted), |record| {
                record.as_mut().unwrap().budget.as_mut().unwrap().limit = 1;
                Ok(())
            })
            .unwrap();
        let one = store.read().unwrap().unwrap();
        let (binding, _) = store
            .bind_granted(
                &one,
                0,
                "a".repeat(32),
                session.clone(),
                incarnation.clone(),
            )
            .unwrap();
        // The journal admitted that input, but publication of schedule state did not happen.
        let receipt = AdmissionReceipt {
            seq: 4,
            lineage: Some("d".repeat(32)),
        };
        let reopened = Store::open(&path);
        let bound = reopened.read().unwrap().unwrap();
        assert!(
            reopened
                .bind_granted(
                    &bound,
                    10,
                    "e".repeat(32),
                    session.clone(),
                    incarnation.clone()
                )
                .is_err()
        );
        reopened
            .complete(&bound, &binding, receipt.clone())
            .unwrap();
        assert!(reopened.complete(&bound, &binding, receipt).is_err());
        let reopened = Store::open(&path);
        let exhausted = reopened.read().unwrap().unwrap();
        assert_eq!(
            exhausted.budget,
            Some(RunBudget {
                limit: 1,
                admitted: 1
            })
        );
        assert_eq!(exhausted.history.len(), 1);
        assert!(exhausted.active_target(10).is_none());
        assert!(
            reopened
                .bind_granted(&exhausted, 10, "e".repeat(32), session, incarnation)
                .is_err()
        );
    }

    #[test]
    fn dispatch_completion_preserves_intervening_schedule_changes() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        store
            .grant(
                &initial,
                "authorized".into(),
                "b".repeat(32),
                "c".repeat(32),
                100,
                0,
            )
            .unwrap();
        let granted = store.read().unwrap().unwrap();
        let (binding, revision) = store
            .bind_granted(&granted, 0, "a".repeat(32), "b".repeat(32), "c".repeat(32))
            .unwrap();
        let stale = store.read().unwrap().unwrap();
        store.advance(&stale, 10).unwrap();
        let changed = store.read().unwrap().unwrap();
        let admission = AdmissionReceipt {
            seq: 4,
            lineage: Some("e".repeat(32)),
        };
        assert!(store.complete(&stale, &binding, admission.clone()).is_err());
        store
            .dispatch_guard(&binding, revision, 0)
            .unwrap()
            .complete(&binding, Some(admission.clone()))
            .unwrap();
        let completed = store.read().unwrap().unwrap();
        assert_eq!(completed.interval, changed.interval);
        assert!(completed.bound.is_none());
        assert_eq!(completed.history.len(), 1);
        assert_eq!(completed.history[0].admission, admission);
        assert_eq!(completed.history[0].input_id, binding.input_id);
        assert_eq!(completed.history[0].revision, revision);
    }

    #[test]
    fn a_record_names_its_format_version() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store.create(0, 60, 1).unwrap();
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&store.path).unwrap()).unwrap();
        assert_eq!(value["version"], 1);
        value["version"] = 2.into();
        value["field_from_the_future"] = true.into();
        fs::replace(&store.path, &serde_json::to_vec(&value).unwrap()).unwrap();
        let error = store.read().unwrap_err().to_string();
        assert!(error.contains("format version"), "{error}");
    }

    #[test]
    fn a_clock_that_goes_backward_does_not_run_a_tick_twice() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store
            .create_granted(
                10,
                60,
                1,
                "ok".into(),
                "b".repeat(32),
                "c".repeat(32),
                600,
                0,
                || Ok(()),
            )
            .unwrap();
        let bind = |now| {
            let record = store.read().unwrap().unwrap();
            store.bind_granted(&record, now, "a".repeat(32), "b".repeat(32), "c".repeat(32))
        };
        let (binding, _) = bind(70).unwrap();
        let record = store.read().unwrap().unwrap();
        let receipt = AdmissionReceipt {
            seq: 1,
            lineage: None,
        };
        store.complete(&record, &binding, receipt).unwrap();
        // neither the tick that ran nor an earlier one is offered again.
        for now in [10, 69, 70, 129] {
            assert!(bind(now).is_err(), "{now}");
        }
        assert_eq!(bind(130).unwrap().0.occurrence.due, 130);
    }

    #[test]
    fn creation_requires_existing_private_parent() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        let store = Store::open(parent.join("state.json"));
        assert!(store.create(0, 10, 1).is_err());
        assert!(!parent.exists());
        fs::private_dir(&parent).unwrap();
        store.create(0, 10, 1).unwrap();
    }

    #[test]
    fn bound_tick_cannot_be_recreated_and_completion_is_exact() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let path = parent.join("state.json");
        let store = Store::open(&path);
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        let args = || {
            (
                "a".repeat(32),
                "b".repeat(32),
                "c".repeat(32),
                "deliver".to_owned(),
            )
        };
        let (id, session, incarnation, instruction) = args();
        let first = store
            .bind(&initial, 0, id, session, incarnation, instruction)
            .unwrap();
        let reopened = Store::open(&path);
        let bound = reopened.read().unwrap().unwrap();
        assert_eq!(bound.bound.as_ref(), Some(&first));
        let mut wrong = first.clone();
        wrong.instruction.push('!');
        let receipt = AdmissionReceipt {
            seq: 3,
            lineage: Some("d".repeat(32)),
        };
        assert!(reopened.complete(&bound, &wrong, receipt.clone()).is_err());
        let (id, session, incarnation, instruction) = args();
        assert!(
            reopened
                .bind(&bound, 0, id, session, incarnation, instruction)
                .is_err()
        );
        reopened.complete(&bound, &first, receipt.clone()).unwrap();
        let completed = reopened.read().unwrap().unwrap();
        assert_eq!(completed.history.len(), 1);
        assert_eq!(completed.history[0].admission, receipt);
        let (id, session, incarnation, instruction) = args();
        assert!(
            reopened
                .bind(&completed, 0, id, session, incarnation, instruction)
                .is_err()
        );
        assert!(reopened.complete(&bound, &first, receipt.clone()).is_err());
        let (id, session, incarnation, instruction) = args();
        let second = reopened
            .bind(&completed, 10, id, session, incarnation, instruction)
            .unwrap();
        assert_eq!(second.occurrence.due, 10);
        let second_bound = reopened.read().unwrap().unwrap();
        assert!(reopened.complete(&second_bound, &first, receipt).is_err());
        assert_eq!(reopened.read().unwrap(), Some(second_bound));
    }

    #[test]
    fn dispatch_guard_rejects_paused_and_revised_binding() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        let binding = store
            .bind(
                &initial,
                0,
                "a".repeat(32),
                "b".repeat(32),
                "c".repeat(32),
                "deliver".into(),
            )
            .unwrap();
        assert!(store.dispatch_guard(&binding, 1, 0).is_err());
        let record = store.read().unwrap().unwrap();
        store
            .grant(
                &record,
                "deliver".into(),
                "b".repeat(32),
                "c".repeat(32),
                100,
                0,
            )
            .unwrap();
        drop(store.dispatch_guard(&binding, 1, 0).unwrap());
        let record = store.read().unwrap().unwrap();
        store
            .grant(
                &record,
                "deliver".into(),
                "d".repeat(32),
                "c".repeat(32),
                100,
                0,
            )
            .unwrap();
        assert!(store.dispatch_guard(&binding, 1, 0).is_err());
        let record = store.read().unwrap().unwrap();
        store
            .grant(
                &record,
                "deliver".into(),
                "b".repeat(32),
                "d".repeat(32),
                100,
                0,
            )
            .unwrap();
        assert!(store.dispatch_guard(&binding, 1, 0).is_err());
        let record = store.read().unwrap().unwrap();
        store
            .grant(
                &record,
                "deliver".into(),
                "b".repeat(32),
                "c".repeat(32),
                100,
                0,
            )
            .unwrap();
        assert!(store.dispatch_guard(&binding, 1, 10).is_err());
        let mut wrong = binding.clone();
        wrong.instruction.push('!');
        assert!(store.dispatch_guard(&wrong, 1, 0).is_err());
        let bound = store.read().unwrap().unwrap();
        store.set_paused(&bound, 1, true, 0).unwrap();
        assert!(store.dispatch_guard(&binding, 1, 0).is_err());
        let paused = store.read().unwrap().unwrap();
        store.set_revision(&paused, 2, 0).unwrap();
        assert!(store.dispatch_guard(&binding, 1, 0).is_err());
        assert!(store.dispatch_guard(&binding, 2, 0).is_err());
        let revised = store.read().unwrap().unwrap();
        store
            .grant(
                &revised,
                "deliver".into(),
                "b".repeat(32),
                "c".repeat(32),
                10,
                0,
            )
            .unwrap();
        assert!(store.dispatch_guard(&binding, 2, 0).is_err());
        let granted = store.read().unwrap().unwrap();
        store.revoke(&granted).unwrap();
        assert!(store.dispatch_guard(&binding, 2, 0).is_err());
    }

    #[test]
    fn invalid_binding_does_not_consume_occurrence() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        assert!(
            store
                .bind(
                    &initial,
                    0,
                    "bad".into(),
                    "b".repeat(32),
                    "c".repeat(32),
                    "text".into()
                )
                .is_err()
        );
        assert!(
            store
                .bind(
                    &initial,
                    0,
                    "a".repeat(32),
                    "b".repeat(32),
                    "c".repeat(32),
                    "x".repeat(64 * 1024 + 1)
                )
                .is_err()
        );
        assert_eq!(store.read().unwrap(), Some(initial));
    }

    #[test]
    fn anchored_ticks_coalesce_and_expire() {
        let mut state = Interval::new(10, 5, 1).unwrap();
        assert_eq!(state.take(9), None);
        assert_eq!(
            state.take(22),
            Some(Occurrence {
                due: 20,
                expires: Some(25)
            })
        );
        assert_eq!(state.next_due(), Some(25));
        assert_eq!(state.take(22), None);
        assert_eq!(
            state.take(25),
            Some(Occurrence {
                due: 25,
                expires: Some(30)
            })
        );
    }

    #[test]
    fn pause_is_revision_aware_and_skips_ticks() {
        let mut state = Interval::new(0, 10, 1).unwrap();
        assert!(!state.set_paused(0, true, 0));
        assert!(state.set_paused(1, true, 0));
        assert_eq!(state.take(25), None);
        state.set_revision(2, 25);
        assert!(!state.set_paused(1, true, 0));
        assert_eq!(state.take(29), None);
        assert_eq!(
            state.take(30),
            Some(Occurrence {
                due: 30,
                expires: Some(40)
            })
        );
    }

    #[test]
    fn resume_skips_ticks_without_an_intervening_advance() {
        let mut state = Interval::new(0, 10, 1).unwrap();
        assert!(state.set_paused(1, true, 0));
        assert!(state.set_paused(1, false, 25));
        assert_eq!(state.take(25), None);
        assert_eq!(state.take(30).unwrap().due, 30);
    }

    #[test]
    fn revision_resume_skips_ticks_without_an_intervening_advance() {
        let mut state = Interval::new(0, 10, 1).unwrap();
        assert!(state.set_paused(1, true, 0));
        state.set_revision(2, 25);
        assert_eq!(state.take(25), None);
        assert_eq!(state.take(30).unwrap().due, 30);
    }

    #[test]
    fn final_tick_at_max_remains_pending() {
        let mut state = Interval::new(i64::MAX, 1, 1).unwrap();
        state.advance(i64::MAX);
        assert!(state.pending().is_some());
        assert!(state.take(i64::MAX).is_some());
    }

    #[test]
    fn pause_discards_pending() {
        let mut state = Interval::new(0, 10, 1).unwrap();
        state.advance(0);
        assert!(state.set_paused(1, true, 0));
        assert!(state.set_paused(1, false, 0));
        assert_eq!(state.take(1), None);
    }

    #[test]
    fn revisions_only_move_forward_and_discard_pending() {
        let mut state = Interval::new(0, 10, 2).unwrap();
        state.advance(0);
        state.set_revision(3, 25);
        assert_eq!(state.pending(), None);
        assert!(state.set_paused(3, true, 0));
        state.set_revision(2, 25);
        state.set_revision(3, 25);
        assert!(!state.set_paused(2, false, 0));
        assert_eq!(state.take(10), None);
    }

    #[test]
    fn validates_and_handles_extreme_clock_values() {
        assert!(Interval::new(0, 0, 0).is_none());
        assert!(Interval::new(0, -1, 0).is_none());
        let mut state = Interval::new(i64::MIN, 2, 0).unwrap();
        state.advance(i64::MAX);
        assert_eq!(state.next_due(), None);
        assert_eq!(
            state.pending(),
            Some(Occurrence {
                due: i64::MAX - 1,
                expires: None
            })
        );
    }
}
