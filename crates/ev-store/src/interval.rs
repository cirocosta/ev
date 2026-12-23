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

    /// True only for the exact, validated terminal marker. Lists can skip
    /// these IDs before choosing a page, without decoding ordinary records
    /// or suppressing unreadable ones. The final record read still decides
    /// visibility if a deletion races the listing.
    pub fn has_deleted_marker(&self) -> bool {
        std::fs::symlink_metadata(&self.path)
            .is_ok_and(|metadata| metadata.len() == DELETED_MARKER.len() as u64)
            && fs::read(&self.path, DELETED_MARKER.len() as u64)
                .is_ok_and(|bytes| bytes == DELETED_MARKER)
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

    /// Create a schedule only when no record exists.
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
        let _lock = self.lock()?;
        let record = match self.read_stored()? {
            StoredRecord::Missing => return Ok(false),
            StoredRecord::Deleted => return Err(deleted()),
            StoredRecord::Present(record) => record,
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
        if first_due >= expires {
            return Err(invalid("first due must be before expiry"));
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
        let result = fs::replace(&self.path, &serde_json::to_vec_pretty(&record)?);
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
        fs::replace(&self.path, &serde_json::to_vec_pretty(&record)?)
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
            if !paused && record.active_target(now).is_none() {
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
mod tests {
    use super::*;

    const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SESSION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const INCARNATION: &str = "cccccccccccccccccccccccccccccccc";
    const OTHER: &str = "dddddddddddddddddddddddddddddddd";

    fn empty() -> (tempfile::TempDir, Store) {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("schedule");
        fs::private_dir(&parent).unwrap();
        let store = Store::open(parent.join("state.json"));
        (root, store)
    }

    fn grant(store: &Store, session: &str, incarnation: &str, expires: i64) {
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "deliver".into(),
                session.into(),
                incarnation.into(),
                expires,
                0,
            )
            .unwrap();
    }

    /// A schedule due every 10 seconds from 0, with consent until 100.
    fn granted() -> (tempfile::TempDir, Store) {
        let (root, store) = empty();
        store.create(0, 10, 1).unwrap();
        grant(&store, SESSION, INCARNATION, 100);
        (root, store)
    }

    fn bind(store: &Store, now: i64, input_id: &str) -> Result<Binding> {
        let record = store.read()?.unwrap();
        store
            .bind_granted(
                &record,
                now,
                input_id.into(),
                SESSION.into(),
                INCARNATION.into(),
            )
            .map(|(binding, _)| binding)
    }

    #[test]
    fn creation_holds_owner_guard_through_publication() {
        struct OwnerGuard<'a>(&'a Store, &'a std::sync::atomic::AtomicBool);
        impl Drop for OwnerGuard<'_> {
            fn drop(&mut self) {
                assert!(self.0.read().unwrap().is_some());
                self.1.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let (_root, store) = empty();
        let dropped = std::sync::atomic::AtomicBool::new(false);
        store
            .create_granted(
                0,
                10,
                1,
                "ok".into(),
                SESSION.into(),
                INCARNATION.into(),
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
        let (_root, store) = empty();
        let result = store.create_granted(
            0,
            10,
            1,
            "ok".into(),
            SESSION.into(),
            INCARNATION.into(),
            10,
            0,
            || -> Result<()> { Err(Error::Conflict("owner declined".into())) },
        );
        assert!(matches!(result, Err(Error::Conflict(_))));
        assert_eq!(store.read().unwrap(), None);
    }

    #[test]
    fn deleted_schedule_cannot_recover_revoked_consent() {
        let (_root, store) = empty();
        let create = |store: &Store, instruction: &str| {
            store.create_granted(
                100,
                60,
                1,
                instruction.into(),
                SESSION.into(),
                INCARNATION.into(),
                1000,
                10,
                || Ok(()),
            )
        };
        let replay = |store: &Store, instruction: &str| {
            store.creation_replay(100, 60, 1, instruction, SESSION, INCARNATION, 1000)
        };
        create(&store, "private instruction").unwrap();
        store.revoke(&store.read().unwrap().unwrap()).unwrap();
        assert!(replay(&store, "private instruction").unwrap());
        assert_eq!(store.read().unwrap().unwrap().state(20), "cancelled");
        assert!(store.delete(20).unwrap());

        let store = Store::open(&store.path);
        assert_eq!(store.read().unwrap(), None);
        for instruction in ["private instruction", "different instruction"] {
            assert!(
                matches!(replay(&store, instruction), Err(Error::Conflict(_))),
                "deleted identity cannot admit a create retry"
            );
            assert!(
                matches!(create(&store, instruction), Err(Error::Conflict(_))),
                "the creation path must check again under the lock"
            );
        }
        assert!(matches!(store.create(100, 60, 1), Err(Error::Conflict(_))));
        assert!(!store.delete(20).unwrap());
        assert_eq!(store.read().unwrap(), None);
        let bytes = std::fs::read(&store.path).unwrap();
        assert_eq!(
            fs::unique_json(&bytes).unwrap(),
            serde_json::json!({"version":1,"deleted":true})
        );
        let fresh = Store::open(store.path.with_file_name("fresh.json"));
        create(&fresh, "another schedule").unwrap();
        assert_eq!(fresh.read().unwrap().unwrap().state(20), "active");
    }

    #[test]
    fn deletion_fences_creation_during_publish() {
        let (_root, store) = empty();
        store
            .create_granted(
                100,
                60,
                1,
                "test".into(),
                SESSION.into(),
                INCARNATION.into(),
                1000,
                10,
                || Ok(()),
            )
            .unwrap();
        store.revoke(&store.read().unwrap().unwrap()).unwrap();

        std::thread::scope(|scope| {
            let (published, publication) = std::sync::mpsc::channel();
            let (release, held) = std::sync::mpsc::channel();
            let deleting = scope.spawn(|| {
                fs::before_next_replace_sync(move || {
                    published.send(()).unwrap();
                    held.recv().unwrap();
                });
                store.delete(20)
            });
            publication
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            // The replacement is visible, but the durable directory sync is held.
            let marker_visible = store.read().unwrap().is_none();
            let (attempted, attempt) = std::sync::mpsc::channel();
            let replay_store = &store;
            let retry = scope.spawn(move || {
                let lock = fs::open_file(
                    &replay_store.path.with_extension("lock"),
                    fs::OpenMode::ReadWriteCreate,
                )
                .unwrap();
                // Probe the actual writer lock in the competing replay lane,
                // then announce that it has reached the publication fence.
                let blocked = matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock));
                drop(lock);
                attempted.send(blocked).unwrap();
                replay_store.creation_replay(100, 60, 1, "test", SESSION, INCARNATION, 1000)
            });
            let writer_fenced = attempt.recv_timeout(std::time::Duration::from_secs(5));
            release.send(()).unwrap();
            assert!(marker_visible && writer_fenced.unwrap());
            assert!(deleting.join().unwrap().unwrap());
            assert!(matches!(retry.join().unwrap(), Err(Error::Conflict(_))));
        });
        assert_eq!(Store::open(&store.path).read().unwrap(), None);
    }

    #[test]
    fn malformed_markers_fail_closed_without_hiding_unreadable_records() {
        let (_root, store) = empty();
        for bytes in [
            br#"{"version":1,"deleted":true,"instruction":"unexpected"}"#.as_slice(),
            br#"{"version":2,"deleted":true}"#,
            br#"{"version":1,"deleted":false}"#,
        ] {
            fs::replace(&store.path, bytes).unwrap();
            assert!(!store.has_deleted_marker());
            assert!(store.read().is_err());
            assert!(store.create(100, 60, 1).is_err());
            assert!(
                store
                    .creation_replay(100, 60, 1, "test", SESSION, INCARNATION, 1000)
                    .is_err()
            );
            assert_eq!(std::fs::read(&store.path).unwrap(), bytes);
        }
    }

    #[test]
    fn create_granted_reopens_with_authorized_delivery() {
        let (_root, created) = empty();
        created
            .create_granted(
                5,
                10,
                7,
                "authorized".into(),
                SESSION.into(),
                INCARNATION.into(),
                20,
                0,
                || Ok(()),
            )
            .unwrap();
        let store = Store::open(&created.path);
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.interval.next_due(), Some(5));
        let (binding, revision) = store
            .bind_granted(&record, 5, ID.into(), SESSION.into(), INCARNATION.into())
            .unwrap();
        assert_eq!(binding.instruction, "authorized");
        assert_eq!(revision, 7);
        let _guard = store.dispatch_guard(&binding, revision, 5).unwrap();
    }

    #[test]
    fn concurrent_granted_creation_keeps_only_the_winning_grant() {
        let (_root, store) = empty();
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
                        SESSION.into(),
                        INCARNATION.into(),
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
            .bind_granted(&record, 5, ID.into(), SESSION.into(), INCARNATION.into())
            .unwrap();
        assert_eq!(binding.instruction, winner);
    }

    #[test]
    fn create_granted_rejects_invalid_and_existing_records() {
        let (_root, store) = empty();
        for (interval, instruction, session, incarnation, expires) in [
            (-1, "ok".to_string(), SESSION.into(), INCARNATION.into(), 10),
            (10, " ".to_string(), SESSION.into(), INCARNATION.into(), 10),
            (
                10,
                "x".repeat(65537),
                SESSION.into(),
                INCARNATION.into(),
                10,
            ),
            (10, "ok".to_string(), String::new(), INCARNATION.into(), 10),
            (10, "ok".to_string(), SESSION.into(), String::new(), 10),
            (10, "ok".to_string(), SESSION.into(), INCARNATION.into(), 0),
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
                SESSION.into(),
                INCARNATION.into(),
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
                SESSION.into(),
                INCARNATION.into(),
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
                    SESSION.into(),
                    INCARNATION.into(),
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
        let (_root, store) = granted();
        let binding = bind(&store, 0, ID).unwrap();
        let mut other = binding.clone();
        other.input_id = OTHER.into();
        assert!(store.expired_binding_guard(&binding, 9).is_err());
        assert!(store.expired_binding_guard(&other, 10).is_err());
        let guard = store.expired_binding_guard(&binding, 10).unwrap();
        guard.complete(&binding, None).unwrap();
        assert!(store.expired_binding_guard(&binding, 10).is_err());
        assert_eq!(store.read().unwrap().unwrap().history.len(), 0);
        assert_eq!(bind(&store, 10, OTHER).unwrap().occurrence.due, 10);
    }

    #[test]
    fn binding_requires_current_grant_and_uses_its_instruction() {
        let (_root, store) = empty();
        store.create(0, 10, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        let bind = |record: &Record, now| {
            store.bind_granted(record, now, ID.into(), SESSION.into(), INCARNATION.into())
        };
        assert!(bind(&initial, 0).is_err());
        assert_eq!(store.read().unwrap(), Some(initial.clone()));
        store
            .grant(
                &initial,
                "authorized".into(),
                SESSION.into(),
                INCARNATION.into(),
                10,
                0,
            )
            .unwrap();
        let granted = store.read().unwrap().unwrap();
        assert!(bind(&granted, 10).is_err());
        assert!(
            store
                .bind_granted(&granted, 0, ID.into(), OTHER.into(), INCARNATION.into())
                .is_err()
        );
        assert!(
            store
                .bind_granted(&granted, 0, ID.into(), SESSION.into(), OTHER.into())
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
        let (_root, store) = empty();
        let session: String = SESSION.into();
        let incarnation: String = INCARNATION.into();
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
            .bind_granted(&initial, 0, ID.into(), session.clone(), incarnation.clone())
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
        let reopened = Store::open(&store.path);
        let updated = reopened.read().unwrap().unwrap();
        assert_eq!(updated.history[0].input_id, old.input_id);
        assert_eq!(updated.history[0].revision, 1);
        assert_eq!(updated.budget.admitted, 1);
        assert_eq!(updated.interval.next_due(), Some(20));
        let (next, revision) = reopened
            .bind_granted(&updated, 20, OTHER.into(), session, incarnation)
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
        let (_root, store) = empty();
        store.create(0, 10, 1).unwrap();
        let session: String = SESSION.into();
        let incarnation: String = INCARNATION.into();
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
                record.as_mut().unwrap().budget.limit = 1;
                Ok(())
            })
            .unwrap();
        let one = store.read().unwrap().unwrap();
        let (binding, _) = store
            .bind_granted(&one, 0, ID.into(), session.clone(), incarnation.clone())
            .unwrap();
        // The journal admitted that input, but publication of schedule state did not happen.
        let receipt = AdmissionReceipt {
            seq: 4,
            lineage: Some(OTHER.into()),
        };
        let reopened = Store::open(&store.path);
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
        let reopened = Store::open(&store.path);
        let exhausted = reopened.read().unwrap().unwrap();
        assert_eq!(
            exhausted.budget,
            RunBudget {
                limit: 1,
                admitted: 1
            }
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
        let (_root, store) = granted();
        let binding = bind(&store, 0, ID).unwrap();
        let stale = store.read().unwrap().unwrap();
        store.set_paused(&stale, 1, true, 0).unwrap();
        let paused = store.read().unwrap().unwrap();
        store.set_paused(&paused, 1, false, 10).unwrap();
        let changed = store.read().unwrap().unwrap();
        assert_ne!(changed.interval, stale.interval);
        let admission = AdmissionReceipt {
            seq: 4,
            lineage: Some("e".repeat(32)),
        };
        assert!(store.complete(&stale, &binding, admission.clone()).is_err());
        store
            .dispatch_guard(&binding, 1, 0)
            .unwrap()
            .complete(&binding, Some(admission.clone()))
            .unwrap();
        let completed = store.read().unwrap().unwrap();
        assert_eq!(completed.interval, changed.interval);
        assert!(completed.bound.is_none());
        assert_eq!(completed.history.len(), 1);
        assert_eq!(completed.history[0].admission, admission);
        assert_eq!(completed.history[0].input_id, binding.input_id);
        assert_eq!(completed.history[0].revision, 1);
    }

    #[test]
    fn a_record_names_its_format_version() {
        let (_root, store) = empty();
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
        let (_root, store) = empty();
        store
            .create_granted(
                10,
                60,
                1,
                "ok".into(),
                SESSION.into(),
                INCARNATION.into(),
                600,
                0,
                || Ok(()),
            )
            .unwrap();
        let bind = |now| {
            let record = store.read().unwrap().unwrap();
            store.bind_granted(&record, now, ID.into(), SESSION.into(), INCARNATION.into())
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
        let (_root, store) = granted();
        let first = bind(&store, 0, ID).unwrap();
        let reopened = Store::open(&store.path);
        let bound = reopened.read().unwrap().unwrap();
        assert_eq!(bound.bound.as_ref(), Some(&first));
        let mut wrong = first.clone();
        wrong.instruction.push('!');
        let receipt = AdmissionReceipt {
            seq: 3,
            lineage: Some(OTHER.into()),
        };
        assert!(reopened.complete(&bound, &wrong, receipt.clone()).is_err());
        assert!(bind(&reopened, 0, ID).is_err());
        reopened.complete(&bound, &first, receipt.clone()).unwrap();
        let completed = reopened.read().unwrap().unwrap();
        assert_eq!(completed.history.len(), 1);
        assert_eq!(completed.history[0].admission, receipt);
        assert!(bind(&reopened, 0, ID).is_err());
        assert!(reopened.complete(&bound, &first, receipt.clone()).is_err());
        assert_eq!(bind(&reopened, 10, ID).unwrap().occurrence.due, 10);
        let second_bound = reopened.read().unwrap().unwrap();
        assert!(reopened.complete(&second_bound, &first, receipt).is_err());
        assert_eq!(reopened.read().unwrap(), Some(second_bound));
    }

    #[test]
    fn dispatch_guard_needs_the_exact_binding_under_current_consent() {
        let (_root, store) = granted();
        let binding = bind(&store, 0, ID).unwrap();
        let refused = |revision, now| store.dispatch_guard(&binding, revision, now).is_err();
        drop(store.dispatch_guard(&binding, 1, 0).unwrap());
        assert!(refused(2, 0), "another revision");
        assert!(refused(1, 10), "an expired occurrence");
        let mut wrong = binding.clone();
        wrong.instruction.push('!');
        assert!(store.dispatch_guard(&wrong, 1, 0).is_err());
        for (session, incarnation) in [(OTHER, INCARNATION), (SESSION, OTHER)] {
            grant(&store, session, incarnation, 100);
            assert!(refused(1, 0), "consent for {session}/{incarnation}");
        }
        grant(&store, SESSION, INCARNATION, 5);
        assert!(refused(1, 5), "expired consent");
        grant(&store, SESSION, INCARNATION, 100);
        drop(store.dispatch_guard(&binding, 1, 0).unwrap());
        store
            .set_paused(&store.read().unwrap().unwrap(), 1, true, 0)
            .unwrap();
        assert!(refused(1, 0), "a paused schedule");
        store
            .set_paused(&store.read().unwrap().unwrap(), 1, false, 0)
            .unwrap();
        drop(store.dispatch_guard(&binding, 1, 0).unwrap());
        store.revoke(&store.read().unwrap().unwrap()).unwrap();
        assert!(refused(1, 0), "withdrawn consent");
    }

    #[test]
    fn invalid_binding_does_not_consume_occurrence() {
        let (_root, store) = granted();
        let before = store.read().unwrap();
        assert!(bind(&store, 0, "bad").is_err());
        assert_eq!(store.read().unwrap(), before);
    }

    fn receipt(seq: u64) -> AdmissionReceipt {
        AdmissionReceipt { seq, lineage: None }
    }

    fn timer(due: i64, expires: i64) -> (tempfile::TempDir, Store) {
        let (root, store) = empty();
        store
            .create_granted(
                due,
                0,
                1,
                "check the rollout".into(),
                SESSION.into(),
                INCARNATION.into(),
                expires,
                0,
                || Ok(()),
            )
            .unwrap();
        (root, store)
    }

    #[test]
    fn a_timer_waits_past_its_due_time_and_runs_once() {
        let (_root, store) = timer(100, 1000);
        let read = || store.read().unwrap().unwrap();
        assert!(read().interval.is_timer());
        assert_eq!(read().next_run(50), Some(100));
        // the server was down, or the session busy, long after it was due.
        assert_eq!(read().next_run(700), Some(100));
        let binding = bind(&store, 700, ID).unwrap();
        assert_eq!(binding.occurrence.due, 100);
        // given back while the session is busy, it still waits.
        store
            .binding_guard(&binding)
            .unwrap()
            .release(&binding, 800)
            .unwrap();
        let binding = bind(&store, 900, ID).unwrap();
        store
            .dispatch_guard(&binding, 1, 900)
            .unwrap()
            .complete(&binding, Some(receipt(3)))
            .unwrap();
        assert_eq!(read().state(900), "done");
        assert_eq!(read().state(5000), "done");
        assert_eq!(read().next_run(900), None);
        assert_eq!(read().active_target(900), None);
        assert!(store.delete(900).unwrap());
    }

    #[test]
    fn a_timer_that_never_ran_expires() {
        let (_root, store) = timer(100, 200);
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.state(200), "expired");
        assert_eq!(record.next_run(200), None);
        assert!(bind(&store, 200, ID).is_err());
    }

    #[test]
    fn a_timer_cannot_pause_or_become_a_ticker() {
        let (_root, store) = timer(100, 1000);
        let record = store.read().unwrap().unwrap();
        assert!(store.set_paused(&record, 1, true, 0).is_err());
        let edit = |interval, first_due| Revision {
            revision: 1,
            first_due,
            interval,
            expires: 900,
            instruction: "later".into(),
        };
        assert!(store.revise(edit(60, 300), 10).is_err());
        assert_eq!(store.read().unwrap().unwrap(), record);
        store.revise(edit(0, 300), 10).unwrap();
        assert_eq!(store.read().unwrap().unwrap().next_run(10), Some(300));
        let (_root, ticker) = granted();
        assert!(ticker.revise(edit(0, 300), 10).is_err());
    }

    #[test]
    fn an_ended_schedule_says_why_and_stays_ended() {
        let (_root, store) = timer(100, 1000);
        let record = store.read().unwrap().unwrap();
        store.end(&record, "its session was archived").unwrap();
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.state(10), "cancelled");
        assert_eq!(record.ended(), Some("its session was archived"));
        assert_eq!(record.terms().unwrap().0, "check the rollout");
        assert_eq!(record.active_target(10), None);
        assert!(bind(&store, 100, ID).is_err());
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
        assert!(state.set_paused(1, false, 25));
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
    fn validates_and_handles_extreme_clock_values() {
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
