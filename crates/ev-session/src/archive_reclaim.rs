//! Cleanup-only writer for a fenced, settled archive. It never loads a session.
use crate::{
    AppendClass, AuthoritativeState, Journal, Manager, Result, Session, SessionError, lock, now,
    operations, text, unload,
};
use ev_store::volume::{
    CreationOwnership, Volumes,
    reclaim::{Reclaim, Removal, Retirement},
};
use serde_json::json;
use std::{
    collections::VecDeque,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
};

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Armed,
    DiscardConfirmed,
    Retired,
    Reclaimed,
    Retained,
    GoneUnconfirmed,
}

/// Keep the ordinary journal writer fence in place. The cleanup owner must
/// also hold the manager's reservation for this exact journal ID.
pub(crate) struct ReclaimLog {
    path: PathBuf,
    journal: Journal,
    state: AuthoritativeState,
}

impl ReclaimLog {
    pub(crate) fn open(path: &Path, id: &str, incarnation: &str) -> Result<Self> {
        let mut state = AuthoritativeState::default();
        let journal = Journal::open_checked(
            path,
            &mut state,
            |state, text, line| state.apply_text(text, line).map_err(Into::into),
            |state, file| {
                let m = file.metadata()?;
                check_identity(path, (m.dev(), m.ino()))?;
                if text(&state.session, "id") != id
                    || text(&state.session, "incarnation") != incarnation
                    || state.archive_reclaim.is_none()
                    || !state.closed
                    || state.archive_complete()
                    || !unload::settled(state)
                {
                    return Err(SessionError::conflict(
                        "archive is not eligible for cleanup recovery",
                    ));
                }
                Ok(())
            },
            || {},
        )?;
        Ok(Self {
            path: path.to_owned(),
            journal,
            state,
        })
    }

    /// Resume from the journal, never from the live path's existence alone.
    /// The caller must keep new consumers fenced through retirement.
    #[cfg(test)]
    pub(crate) fn drive(
        &mut self,
        volumes: &Volumes,
        mut checkpoint: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let mut cursor = self.begin_removal(volumes, |_, _| Ok(()))?;
        checkpoint("retired")?;
        loop {
            if self.remove_slice(&mut cursor)? {
                return Ok(());
            }
            checkpoint("yielded")?;
        }
    }

    fn begin_removal(
        &mut self,
        volumes: &Volumes,
        admit_inspection: impl FnOnce(&Path, &str) -> ev_store::Result<()>,
    ) -> Result<Removal> {
        let binding: CreationOwnership = serde_json::from_value(
            self.state
                .archive_reclaim
                .as_ref()
                .expect("admitted reclaim")
                .clone(),
        )
        .map_err(|e| SessionError::invalid(format!("invalid reclaim binding: {e}")))?;
        let reclaim = Reclaim::open(volumes, &binding).map_err(crate::error::dirty_as_conflict)?;
        if self.state.archive.is_none() {
            self.append(Phase::Armed)?;
        }
        if matches!(self.phase(), "armed" | "discard_confirmed") {
            check_identity(&self.path, self.journal.file)?;
            let clean_only = self.phase() == "armed"
                && self
                    .state
                    .archive_close
                    .as_ref()
                    .is_some_and(|close| close["reclaim_clean"] == true);
            let outcome = reclaim
                .retire_checked(|path| {
                    if clean_only {
                        admit_inspection(path, &binding.handle)?;
                        let inputs: Vec<ev_protocol::VolumeInput> =
                            serde_json::from_value(self.state.session["volume"]["inputs"].clone())
                                .map_err(|_| {
                                    ev_store::Error::Dirty(
                                        "the volume has no verified Git inputs".into(),
                                    )
                                })?;
                        crate::lifecycle::run_project(async {
                            ev_store::project::clean_git_volume(
                                path,
                                &inputs,
                                &tokio_util::sync::CancellationToken::new(),
                            )
                            .await
                        })
                        .map_err(|error| ev_store::Error::Dirty(format!("volume kept: {error}")))?;
                    }
                    Ok(())
                })
                .map_err(crate::error::dirty_as_conflict)?;
            match outcome {
                Retirement::Missing => {
                    self.append(Phase::GoneUnconfirmed)?;
                    return Err(SessionError::conflict(
                        "owned volume disappeared without verified retirement",
                    ));
                }
                Retirement::Unproven => {
                    self.append(Phase::Retained)?;
                    return Err(SessionError::conflict(
                        "ownership could not be proven; workspace retained",
                    ));
                }
                Retirement::Retired => self.append(Phase::Retired)?,
            }
        }
        debug_assert_eq!(self.phase(), "retired");
        Ok(reclaim.removal())
    }

    fn remove_slice(&mut self, cursor: &mut Removal) -> Result<bool> {
        check_identity(&self.path, self.journal.file)?;
        let progress = cursor
            .run_slice()
            .map_err(crate::error::dirty_as_conflict)?;
        if progress.complete {
            self.append(Phase::Reclaimed)?;
        }
        Ok(progress.complete)
    }

    fn phase(&self) -> &str {
        self.state
            .archive
            .as_ref()
            .map_or("", |archive| text(archive, "reclaim_phase"))
    }

    /// Advance only on evidence obtained by the cleanup owner. On a write or
    /// sync error, stop effects and reopen before trying to advance again.
    pub(crate) fn append(&mut self, phase: Phase) -> Result<()> {
        check_identity(&self.path, self.journal.file)?;
        let (phase, complete) = match phase {
            Phase::Armed => ("armed", false),
            Phase::DiscardConfirmed => ("discard_confirmed", false),
            Phase::Retired => ("retired", false),
            Phase::Reclaimed => ("reclaimed", true),
            Phase::Retained => ("retained", true),
            Phase::GoneUnconfirmed => ("gone_unconfirmed", true),
        };
        let event = Arc::new(json!({
            "seq": self.state.last_seq + 1,
            "time": now(),
            "type": "archive",
            "archive": {"reclaim_phase": phase, "complete": complete},
        }));
        let encoded = self
            .journal
            .encode_checked(&event, AppendClass::Finalization)?;
        let line = encoded.line().clone();
        let prepared = self.state.prepare_text(&event, &line)?;
        self.journal.append_encoded(encoded)?;
        self.state.apply_prepared(prepared)?;
        Ok(())
    }
}

/// Delete may open a completed fenced archive, but ordinary writers may not.
pub(crate) fn open_for_delete(path: &Path, id: &str) -> Result<(Journal, AuthoritativeState)> {
    let mut state = AuthoritativeState::default();
    let journal = Journal::open_checked(
        path,
        &mut state,
        |state, text, line| state.apply_text(text, line).map_err(Into::into),
        |state, file| {
            let m = file.metadata()?;
            check_identity(path, (m.dev(), m.ino()))?;
            if text(&state.session, "id") != id
                || state.archive_reclaim.is_none()
                || !state.closed
                || !state.archive_complete()
                || !unload::settled(state)
            {
                return Err(SessionError {
                    reason: Some("archive_reclaim_disabled"),
                    ..SessionError::conflict("archive reclamation has not finished")
                });
            }
            Ok(())
        },
        || {},
    )?;
    Ok((journal, state))
}

pub(crate) fn append_delete(
    path: &Path,
    journal: &mut Journal,
    state: &mut AuthoritativeState,
) -> Result<()> {
    check_identity(path, journal.file)?;
    let event =
        Arc::new(json!({"seq":state.last_seq + 1,"time":now(),"type":"delete","delete":{}}));
    let encoded = journal.encode_checked(&event, AppendClass::Finalization)?;
    let line = encoded.line().clone();
    let prepared = state.prepare_text(&event, &line)?;
    journal.append_encoded(encoded)?;
    state.apply_prepared(prepared)?;
    Ok(())
}

impl Manager {
    /// Retain the exact live generation before retirement starts.
    pub fn keep_volume_reclaim(&self, id: &str, incarnation: &str) -> Result<()> {
        if !crate::valid_id(id) || !crate::valid_id(incarnation) {
            return Err(SessionError::invalid(
                "volume keep requires the session incarnation",
            ));
        }
        let _operation = self.operation();
        if self.loaded(id).is_some() {
            return Err(SessionError::conflict(
                "archive resource teardown is not complete",
            ));
        }
        let mut log = ReclaimLog::open(&self.path(id), id, incarnation)?;
        if !matches!(log.phase(), "" | "armed" | "discard_confirmed") {
            return Err(SessionError::conflict(
                "workspace retirement has already started",
            ));
        }
        let binding: CreationOwnership = serde_json::from_value(
            log.state
                .archive_reclaim
                .as_ref()
                .expect("admitted reclaim")
                .clone(),
        )?;
        let reclaim = Reclaim::open(&self.volume_store()?, &binding)
            .map_err(crate::error::dirty_as_conflict)?;
        reclaim
            .verify_keep()
            .map_err(crate::error::dirty_as_conflict)?;
        log.append(Phase::Retained)?;
        self.mark(id);
        Ok(())
    }

    /// Resume a fenced archive without loading a normal session writer.
    pub fn retry_volume_reclaim(&self, id: &str, incarnation: &str) -> Result<()> {
        self.resume_volume_reclaim(id, incarnation, false)
    }

    pub fn resume_volume_reclaim(
        &self,
        id: &str,
        incarnation: &str,
        discard_confirmed: bool,
    ) -> Result<()> {
        if !crate::valid_id(id) || !crate::valid_id(incarnation) {
            return Err(SessionError::invalid(
                "volume reclaim retry requires the session incarnation",
            ));
        }
        let operation = self.operation();
        if self.loaded(id).is_some() {
            return Err(SessionError::conflict(
                "archive resource teardown is not complete",
            ));
        }
        let state = crate::lifecycle::validate_history(&self.capture_lifecycle(id)?)?;
        if text(&state.session, "incarnation") != incarnation {
            return Err(SessionError::new(
                crate::ErrorCode::ArchiveIncarnationMismatch,
                "the session incarnation does not match; refresh before retrying",
            ));
        }
        if state.archive_reclaim.is_none() {
            return Err(SessionError::conflict(
                "archive has no pending volume reclaim",
            ));
        }
        let phase = state
            .archive
            .as_ref()
            .map_or("", |archive| text(archive, "reclaim_phase"));
        if state.archive_complete() {
            return if phase == "reclaimed" {
                Ok(())
            } else {
                Err(SessionError::conflict(
                    "this archive did not reclaim its workspace",
                ))
            };
        }
        if phase != "retired" {
            self.check_dependents(id, &state.session, true)?;
        }
        if discard_confirmed && matches!(phase, "" | "armed") {
            let mut log = ReclaimLog::open(&self.path(id), id, incarnation)?;
            log.append(Phase::DiscardConfirmed)?;
            self.mark(id);
        }
        self.drive_reclaim(id, incarnation, operation)
    }

    // The lifecycle and operation guards bind the exact loaded object. Its
    // resource drain has already completed and the receipt fences new work.
    pub(crate) fn detach_reclaim_writer(&self, session: &Arc<Session>, id: &str) -> Result<()> {
        let mut sessions = lock(&self.sessions);
        if !sessions
            .get(id)
            .is_some_and(|loaded| Arc::ptr_eq(loaded, session))
        {
            return Err(SessionError::not_found());
        }
        let mut owner = lock(&session.inner);
        if owner.state.archive_reclaim.is_none() || !unload::settled(&owner.state) {
            return Err(SessionError::conflict("archive is not ready for cleanup"));
        }
        owner.unloaded = true;
        owner.journal.detach();
        sessions.remove(id);
        drop(owner);
        drop(sessions);
        self.mark(id);
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Recover only already-retired volumes. Never admit new retirement from
    /// a background listing, and never wait for physical deletion here.
    pub(crate) fn queue_retired_reclaim(
        &self,
        id: &str,
        incarnation: &str,
    ) -> Result<mpsc::Receiver<Result<()>>> {
        if !crate::valid_id(id) || !crate::valid_id(incarnation) {
            return Err(SessionError::invalid("invalid retired archive identity"));
        }
        let operation = self.operation();
        if self.loaded(id).is_some() {
            return Err(SessionError::conflict(
                "the archive still has a loaded owner",
            ));
        }
        let slot = RemovalSlot::acquire()?;
        let mut log = ReclaimLog::open(&self.path(id), id, incarnation)?;
        if log.phase() != "retired" {
            return Err(SessionError::conflict(
                "only retired volumes resume automatically",
            ));
        }
        let cursor = log.begin_removal(&self.volume_store()?, |_, _| Ok(()))?;
        drop(operation);
        submit_removal(slot, log, cursor, self.clone(), id.to_owned())
    }

    pub(crate) fn drive_reclaim(
        &self,
        id: &str,
        incarnation: &str,
        operation: operations::Operation<'_>,
    ) -> Result<()> {
        let path = self.path(id);
        let slot = RemovalSlot::acquire()?;
        let mut log = ReclaimLog::open(&path, id, incarnation)?;
        let mut operation = Some(operation);
        let mut gate = None;
        let cursor = log.begin_removal(&self.volume_store()?, |path, handle| {
            gate = Some(GateGuard::install(self, id, path, handle));
            drop(operation.take());
            #[cfg(test)]
            {
                let hook = lock(&self.reclaim_inspection_hook).clone();
                if let Some(hook) = hook {
                    hook();
                }
            }
            Ok(())
        })?;
        drop(operation);
        drop(gate);
        submit_removal(slot, log, cursor, self.clone(), id.to_owned())?
            .recv()
            .map_err(|_| {
                SessionError::unavailable("archive cleanup worker stopped; retry cleanup")
            })?
    }
}

#[derive(Clone)]
pub(crate) struct Gate {
    id: String,
    path: PathBuf,
    handle: String,
}

struct GateGuard<'a> {
    manager: &'a Manager,
    id: &'a str,
}
impl<'a> GateGuard<'a> {
    fn install(manager: &'a Manager, id: &'a str, path: &Path, handle: &str) -> Self {
        lock(&manager.reclaim_gates).push(Gate {
            id: id.into(),
            path: path.into(),
            handle: handle.into(),
        });
        Self { manager, id }
    }
}
impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        lock(&self.manager.reclaim_gates).retain(|gate| gate.id != self.id);
    }
}

impl Manager {
    pub(crate) fn check_live_reclaim_gate(&self, description: &serde_json::Value) -> Result<()> {
        let gates = lock(&self.reclaim_gates).clone();
        if gates.is_empty() {
            return Ok(());
        }
        let cwd = Path::new(text(description, "cwd"));
        let canonical = std::fs::canonicalize(cwd).ok();
        let handle = text(&description["volume"], "handle");
        if gates.iter().any(|gate| {
            gate.handle == handle
                || gate.id == text(&description["parent"], "session")
                || gate.id == text(&description["discovery"], "owner")
                || cwd.starts_with(&gate.path)
                || canonical
                    .as_ref()
                    .is_some_and(|p| p.starts_with(&gate.path))
        }) {
            return Err(SessionError::conflict(
                "the workspace is being inspected for archive; retry after cleanup",
            ));
        }
        Ok(())
    }
}

// Each admitted job can retain up to 768 directory descriptors, plus
// fixed anchors. Count preparing, queued and active jobs together.
const MAX_JOBS: usize = 4;
static JOBS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct RemovalSlot;

impl RemovalSlot {
    fn acquire() -> Result<Self> {
        use std::sync::atomic::Ordering::Relaxed;
        JOBS.try_update(Relaxed, Relaxed, |n| (n < MAX_JOBS).then_some(n + 1))
            .map(|_| Self)
            .map_err(|_| {
                SessionError::unavailable(
                    "archive cleanup is pending; retry when the worker is available",
                )
            })
    }
}

impl Drop for RemovalSlot {
    fn drop(&mut self) {
        JOBS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

struct RemovalJob {
    log: ReclaimLog,
    cursor: Removal,
    slot: RemovalSlot,
    manager: Manager,
    id: String,
    answered: mpsc::SyncSender<Result<()>>,
}

fn submit_removal(
    slot: RemovalSlot,
    log: ReclaimLog,
    cursor: Removal,
    manager: Manager,
    id: String,
) -> Result<mpsc::Receiver<Result<()>>> {
    static WORKER: OnceLock<std::result::Result<mpsc::SyncSender<RemovalJob>, String>> =
        OnceLock::new();
    let worker = WORKER
        .get_or_init(|| {
            let (send, queue) = mpsc::sync_channel(MAX_JOBS);
            std::thread::Builder::new()
                .name("archive-removal".into())
                .spawn(move || deletion_loop(&queue))
                .map_err(|e| e.to_string())?;
            Ok(send)
        })
        .as_ref()
        .map_err(|e| SessionError::unavailable(format!("archive removal unavailable: {e}")))?;
    let (answered, result) = mpsc::sync_channel(1);
    worker
        .try_send(RemovalJob {
            log,
            cursor,
            slot,
            manager,
            id,
            answered,
        })
        .map_err(|_| {
            SessionError::unavailable(
                "archive cleanup is pending; retry when the worker is available",
            )
        })?;
    Ok(result)
}

fn deletion_loop(queue: &mpsc::Receiver<RemovalJob>) {
    rotate_slices(queue, |mut job| {
        match job.log.remove_slice(&mut job.cursor) {
            Ok(false) => Some(job),
            done => {
                let RemovalJob {
                    log,
                    cursor,
                    slot,
                    manager,
                    id,
                    answered,
                } = job;
                drop(cursor);
                drop(log);
                drop(slot);
                manager.mark(&id);
                let _ = answered.send(done.map(drop));
                None
            }
        }
    });
}

fn rotate_slices<T>(queue: &mpsc::Receiver<T>, mut slice: impl FnMut(T) -> Option<T>) {
    let mut active = VecDeque::with_capacity(MAX_JOBS);
    loop {
        if active.is_empty() {
            let Ok(job) = queue.recv() else { return };
            active.push_back(job);
        }
        while active.len() < MAX_JOBS {
            let Ok(job) = queue.try_recv() else { break };
            active.push_back(job);
        }
        let job = active.pop_front().expect("active removal job");
        if let Some(job) = slice(job) {
            active.push_back(job);
        }
    }
}

#[cfg(test)]
#[test]
fn late_small_job_gets_a_slice_before_either_deep_job_finishes() {
    let (send, receive) = mpsc::sync_channel(MAX_JOBS);
    send.send(("deep-a", 200)).unwrap();
    send.send(("deep-b", 200)).unwrap();
    let mut send = Some(send);
    let mut slices = 0;
    let mut finished = Vec::new();
    rotate_slices(&receive, |(name, remaining)| {
        slices += 1;
        if slices == 8 {
            send.take().unwrap().send(("wide", 2)).unwrap();
        }
        if remaining == 1 {
            finished.push(name);
            None
        } else {
            Some((name, remaining - 1))
        }
    });
    assert_eq!(finished, ["wide", "deep-a", "deep-b"]);
    assert_eq!(slices, 402);
}

fn check_identity(path: &Path, expected: (u64, u64)) -> Result<()> {
    let m = Journal::open_reader(path)?.metadata()?;
    if (m.dev(), m.ino()) != expected {
        return Err(SessionError::conflict("archive journal was replaced"));
    }
    Ok(())
}
