//! Timers, which run once, and tickers, which run at an interval. All
//! timestamps are UTC epoch seconds.

use crate::{Error, Result, fs, invalid};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
    /// Seconds between ticks; zero for a timer.
    #[serde(rename = "interval")]
    period: i64,
    next_due: Option<i64>,
    pending: Option<Occurrence>,
    revision: u64,
    paused: bool,
}

impl Interval {
    /// `first_due` is the first anchored tick. An `interval` of zero makes a
    /// timer, whose first tick is the only one.
    pub fn new(first_due: i64, interval: i64, revision: u64) -> Option<Self> {
        (interval >= 0).then_some(Self {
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

    pub fn is_timer(&self) -> bool {
        self.period == 0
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

    /// Advance to `now`, coalescing elapsed ticks into the latest occurrence.
    /// A tick expires at the next anchored tick. Paused ticks are skipped.
    /// A timer's only tick waits until its schedule expires.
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
        if self.is_timer() {
            self.next_due = None;
            self.pending = Some(Occurrence { due, expires: None });
            return;
        }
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

/// Consent to run an instruction in one incarnation of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub revision: u64,
    pub instruction: String,
    pub session: String,
    pub incarnation: String,
    pub expires: i64,
}

/// The request that made a schedule, kept to tell its retry from another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Creation {
    pub first_due: i64,
    /// Seconds between runs; 0 for a timer, which runs once.
    pub interval: i64,
    pub grant: Grant,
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
/// The terminal marker has a permanent version independent of later record
/// revisions. Match the exact bytes before decoding the more expensive record.
const DELETED_MARKER: &[u8] = br#"{"version":1,"deleted":true}"#;
const MAX_HISTORY: usize = 32;
/// Each new schedule grants at most this many admitted turns before expiry.
pub const RUN_LIMIT: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBudget {
    pub limit: u32,
    pub admitted: u32,
}

impl RunBudget {
    fn of(interval: &Interval) -> Self {
        Self {
            limit: if interval.is_timer() { 1 } else { RUN_LIMIT },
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
    /// Why the server withdrew it, when no person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<String>,
    /// The most recent admitted runs, oldest first. The journal owns outcomes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Run>,
    pub budget: RunBudget,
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
            if !self.has_run_capacity() {
                return Err(Error::Conflict("schedule run limit reached".into()));
            }
            self.budget.admitted += 1;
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
        self.budget.admitted < self.budget.limit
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
            Some(_) if self.interval.is_timer() && !self.has_run_capacity() => "done",
            None if self.revoked.is_some() => "cancelled",
            None => "ungranted",
            Some(grant) if now >= grant.expires => "expired",
            Some(_) if !self.has_run_capacity() => "exhausted",
            Some(_) if self.interval.paused => "paused",
            Some(_) => "active",
        }
    }

    /// Why this schedule ended before its time, if no person ended it.
    pub fn ended(&self) -> Option<&str> {
        self.ended.as_deref()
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

/// Deletion ends an identity without retaining its grant or history.
/// A live read already returns the whole record inline; boxing would add
/// a heap allocation to every normal schedule read.
#[expect(clippy::large_enum_variant, reason = "keep live records inline")]
enum StoredRecord {
    Missing,
    Deleted,
    Present(Record),
}

fn persist(path: &Path, record: &Record) -> Result<()> {
    fs::replace(path, &serde_json::to_vec_pretty(record)?)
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
        persist(&self.path, &self.record)
    }

    /// Give the occurrence back. The caller holds the owner lock and has
    /// proved, under it, that the journal cannot hold this input.
    pub fn release(mut self, binding: &Binding, now: i64) -> Result<()> {
        self.record.release(binding, now)?;
        persist(&self.path, &self.record)
    }
}

impl Grant {
    fn check(&self, now: i64) -> Result<()> {
        if self.instruction.trim().is_empty()
            || self.instruction.len() > 64 * 1024
            // The record keeps creation, current consent, edit and binding.
            || serde_json::to_vec(&self.instruction)?.len() > 128 * 1024
            || self.expires <= now
            || !ev_protocol::peer::valid_session(&self.session)
            || !ev_protocol::peer::valid_session(&self.incarnation)
        {
            return Err(invalid("invalid schedule grant"));
        }
        Ok(())
    }
}

fn changed() -> Error {
    Error::Conflict("schedule changed; reload and retry".into())
}

fn deleted() -> Error {
    Error::Conflict("schedule ID was deleted and cannot be reused".into())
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

    fn parent(&self) -> Result<&Path> {
        self.path
            .parent()
            .ok_or_else(|| invalid("schedule needs parent"))
    }

    /// Take the writer lock. Its file outlives the record.
    fn lock(&self) -> Result<std::fs::File> {
        fs::check_private_dir(self.parent()?)?;
        let lock = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        Ok(lock)
    }

    /// Deleted identities are absent to readers, but not available to writers.
    pub fn read(&self) -> Result<Option<Record>> {
        match self.read_stored()? {
            StoredRecord::Missing | StoredRecord::Deleted => Ok(None),
            StoredRecord::Present(record) => Ok(Some(record)),
        }
    }

    fn read_stored(&self) -> Result<StoredRecord> {
        let bytes = match fs::read(&self.path, 1 << 20) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoredRecord::Missing);
            }
            Err(error) => return Err(error),
        };
        if bytes == DELETED_MARKER {
            return Ok(StoredRecord::Deleted);
        }
        let value = fs::unique_json(&bytes)?;
        // checked first: a later format may hold fields this one refuses.
        if value["version"] != FORMAT {
            return Err(invalid("unknown schedule format version"));
        }
        let record: Record = serde_json::from_value(value)?;
        if record.interval.period < 0 {
            return Err(invalid("invalid interval"));
        }
        if record.history.len() > MAX_HISTORY {
            return Err(invalid("schedule history exceeds its bound"));
        }
        let RunBudget { limit, admitted } = record.budget;
        if limit == 0
            || limit > RUN_LIMIT
            || admitted > limit
            || usize::try_from(admitted).unwrap_or(0) < record.history.len()
        {
            return Err(invalid("invalid schedule run budget"));
        }
        if let Some(binding) = &record.bound {
            binding.validate()?;
        }
        Ok(StoredRecord::Present(record))
    }

    /// Verify a binding under the writer lock and hold it through admission.
    pub fn dispatch_guard(
        &self,
        binding: &Binding,
        revision: u64,
        now: i64,
    ) -> Result<DispatchGuard> {
        let guard = self.binding_guard(binding)?;
        let record = &guard.record;
        if !record.has_run_capacity()
            || record.interval.paused
            || record.interval.revision != revision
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
        Ok(guard)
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
        let lock = self.lock()?;
        let record = self.read()?.ok_or_else(changed)?;
        if record.bound.as_ref() != Some(binding) {
            return Err(Error::Conflict("schedule binding changed".into()));
        }
        Ok(DispatchGuard {
            _lock: lock,
            path: self.path.clone(),
            record,
        })
    }

    /// Construct an ungranted historical schedule fixture for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create(&self, first_due: i64, interval: i64, revision: u64) -> Result<()> {
        let interval = Interval::new(first_due, interval, revision)
            .ok_or_else(|| invalid("invalid interval"))?;
        let budget = RunBudget::of(&interval);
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
                ended: None,
                history: Vec::new(),
                budget,
            });
            Ok(())
        })
    }

    /// Check a previously published creation without consulting mutable schedule state.
    pub fn creation_replay(&self, creation: &Creation) -> Result<bool> {
        let _lock = self.lock()?;
        let record = match self.read_stored()? {
            StoredRecord::Missing => return Ok(false),
            StoredRecord::Deleted => return Err(deleted()),
            StoredRecord::Present(record) => record,
        };
        if record.creation.as_ref() == Some(creation) {
            fs::sync(self.parent()?)?;
            Ok(true)
        } else {
            Err(changed())
        }
    }

    /// Atomically create a schedule and its consent after caller authorization.
    ///
    /// Validation runs under the schedule lock. Its guard remains held until
    /// publication completes, preserving the schedule-then-owner lock order.
    pub fn create_granted<G>(
        &self,
        creation: Creation,
        now: i64,
        validate_owner: impl FnOnce() -> Result<G>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        match self.read_stored()? {
            StoredRecord::Deleted => return Err(deleted()),
            StoredRecord::Present(record) => {
                return if record.creation.as_ref() == Some(&creation) {
                    fs::sync(self.parent()?)
                } else {
                    Err(changed())
                };
            }
            StoredRecord::Missing => {}
        }
        let grant = creation.grant.clone();
        if creation.first_due >= grant.expires {
            return Err(invalid("first due must be before expiry"));
        }
        let interval = Interval::new(creation.first_due, creation.interval, grant.revision)
            .ok_or_else(|| invalid("invalid interval"))?;
        grant.check(now)?;
        let budget = RunBudget::of(&interval);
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
            ended: None,
            history: Vec::new(),
            budget,
        };
        let result = persist(&self.path, &record);
        drop(guard);
        result
    }

    /// Change the record under the writer lock if it still is `previous`.
    fn update(
        &self,
        previous: Option<&Record>,
        transition: impl FnOnce(&mut Option<Record>) -> Result<()>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut current = match self.read_stored()? {
            StoredRecord::Missing => None,
            StoredRecord::Deleted => return Err(deleted()),
            StoredRecord::Present(record) => Some(record),
        };
        if current.as_ref() != previous {
            return Err(changed());
        }
        transition(&mut current)?;
        let record = current.ok_or_else(|| invalid("missing schedule"))?;
        persist(&self.path, &record)
    }

    /// Populate consent separately in historical schedule fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn grant(
        &self,
        previous: &Record,
        instruction: String,
        session: String,
        incarnation: String,
        expires: i64,
        now: i64,
    ) -> Result<()> {
        let grant = Grant {
            revision: previous.interval.revision,
            instruction,
            session,
            incarnation,
            expires,
        };
        grant.check(now)?;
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
        let _lock = self.lock()?;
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
            fs::sync(self.parent()?)?;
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
            return Err(Error::Conflict("schedule run limit reached".into()));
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
        if interval.is_timer() != record.interval.is_timer() {
            return Err(invalid(
                "a timer cannot become a ticker, nor a ticker a timer; create another",
            ));
        }
        interval.paused = record.interval.paused;
        let grant = Grant {
            revision,
            instruction: edit.instruction.clone(),
            session: previous.session.clone(),
            incarnation: previous.incarnation.clone(),
            expires: edit.expires,
        };
        grant.check(now)?;
        record.grant = Some(grant);
        record.interval = interval;
        record.last_edit = Some(edit);
        persist(&self.path, &record)?;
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

    /// End a schedule whose session can take no more runs. The caller has
    /// settled any binding that session's journal can answer for.
    pub fn end(&self, previous: &Record, reason: &str) -> Result<()> {
        self.update(Some(previous), |current| {
            let record = current.as_mut().unwrap();
            if let Some(grant) = record.grant.take() {
                record.revoked = Some(grant);
                record.ended = Some(reason.into());
            }
            record.bound = None;
            record.bound_revision = None;
            Ok(())
        })
    }

    /// Remove a schedule that can no longer run, retaining only a terminal
    /// identity marker. False if there is none. The marker prevents a delayed
    /// create from granting consent again; the writer lock inode stays.
    pub fn delete(&self, now: i64) -> Result<bool> {
        let _lock = self.lock()?;
        let Some(record) = self.read()? else {
            return Ok(false);
        };
        if matches!(record.state(now), "active" | "paused") {
            return Err(Error::Conflict(
                "cancel the schedule before deleting it".into(),
            ));
        }
        // Replace the private payload and fence the ID in one publication.
        fs::replace(&self.path, DELETED_MARKER)?;
        Ok(true)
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
            if record.interval.is_timer() {
                return Err(Error::Conflict(
                    "a timer cannot be paused; cancel it instead".into(),
                ));
            }
            if record.active_target(now).is_none() {
                return Err(Error::Conflict("schedule grant is not active".into()));
            }
            if !record.interval.set_paused(expected_revision, paused, now) {
                return Err(Error::Conflict("schedule revision changed".into()));
            }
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
                return Err(Error::Conflict("schedule run limit reached".into()));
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
}

#[cfg(test)]
mod tests;
