//! Timers and tickers: where they are stored, their workers and their routes.

use crate::error::ServerError;
use crate::routes::{Call, Reply, json_response};
use ev_session::{
    Manager, SessionError,
    interval_runner::{IntervalRunner, PutOff},
    schedules::{ScheduleControl, ScheduleTerms, Schedules, store_error},
};
use ev_store::interval::{Record, Store};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Allocate the stable store location beneath an existing private state directory.
/// The state directory and its ancestors must already be durable.
pub fn store(state_dir: &Path, id: &str) -> ev_store::Result<Store> {
    if !ev_protocol::peer::valid_session(id) {
        return Err(ev_store::Error::Invalid("invalid schedule id".into()));
    }
    ev_store::fs::check_private_dir(state_dir)?;
    let directory = state_dir.join("schedules");
    ev_store::fs::private_dir(&directory)?;
    // Sync even when the directory already exists: another allocator may have
    // created it without yet making its directory entry durable.
    ev_store::fs::sync(state_dir)?;
    Ok(Store::open(directory.join(format!("{id}.json"))))
}

/// Every run is an unattended model turn, so how often, for how long and how
/// many at once are bounded.
const MIN_INTERVAL: i64 = 60;
const MAX_ACTIVE: usize = 32;
const MAX_LIFETIME_DAYS: i64 = 366;

fn check_terms(interval: i64, expires: i64, now: i64) -> ev_store::Result<()> {
    if interval != 0 && interval < MIN_INTERVAL {
        return Err(ev_store::Error::Invalid(format!(
            "a ticker runs at most once every {MIN_INTERVAL} seconds; raise the interval to at least {MIN_INTERVAL} seconds"
        )));
    }
    if expires.saturating_sub(now) > MAX_LIFETIME_DAYS * 86_400 {
        return Err(ev_store::Error::Invalid(format!(
            "a schedule lasts at most {MAX_LIFETIME_DAYS} days; choose an earlier expiry"
        )));
    }
    Ok(())
}

/// The schedules of this server and a worker for each that can still run.
pub(crate) struct Runners {
    state_dir: PathBuf,
    state: std::sync::Mutex<Option<HashMap<String, IntervalRunner>>>,
    /// Held from counting the active schedules until a new one is stored.
    creating: std::sync::Mutex<()>,
}

impl Runners {
    pub(crate) fn new(state_dir: &Path) -> Self {
        Self {
            state_dir: state_dir.into(),
            state: std::sync::Mutex::new(Some(HashMap::new())),
            creating: std::sync::Mutex::new(()),
        }
    }

    /// Start the workers of the schedules stored before a restart.
    pub(crate) fn discover(&self, manager: &Manager, now: i64) -> ev_store::Result<()> {
        // creating a schedule checks the state directory for every ID. Refuse
        // the same way to recover grants from one that is not private.
        let directory = match passive_directory(&self.state_dir) {
            Ok(None) => return Ok(()),
            Ok(Some(directory)) => directory,
            Err(error) => {
                if self.state_dir.join("schedules").exists() {
                    eprintln!("ev: could not resume schedules: {error}");
                }
                return Ok(());
            }
        };
        for id in schedule_ids(&directory)? {
            if let Err(error) = self.start(&id, manager, open(&directory, &id), now) {
                eprintln!("ev: could not resume schedule {id}: {error}");
            }
        }
        Ok(())
    }

    /// Store one schedule for `session`, as a person approved it.
    fn create(&self, manager: &Manager, request: Create, now: i64) -> Result<(), SessionError> {
        // a deleted target cannot accept a new grant, but an exact replay
        // can still recover the receipt stored before it was deleted
        match manager.check_schedule_target(&request.session) {
            Ok(()) => {}
            Err(error) if error.code == ev_session::ErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
        let store = store(&self.state_dir, &request.id).map_err(store_error)?;
        let replayed = store
            .creation_replay(
                request.first_due,
                request.interval,
                request.revision,
                &request.instruction,
                &request.session,
                &request.incarnation,
                request.expires,
            )
            .map_err(store_error)?;
        if !replayed {
            let session = manager.get(&request.session)?;
            check_terms(request.interval, request.expires, now).map_err(store_error)?;
            let _creating = self.creating.lock().unwrap();
            self.check_room(now).map_err(store_error)?;
            session
                .create_granted_interval(
                    &store,
                    &request.incarnation,
                    request.first_due,
                    request.interval,
                    request.revision,
                    request.instruction,
                    request.expires,
                    now,
                )
                .map_err(store_error)?;
        }
        self.start(&request.id, manager, store, now)
            .map_err(store_error)?;
        Ok(())
    }

    /// Refuse one more schedule than the server runs. An unreadable record
    /// cannot run.
    fn check_room(&self, now: i64) -> ev_store::Result<()> {
        let Some(directory) = passive_directory(&self.state_dir)? else {
            return Ok(());
        };
        let active = schedule_ids(&directory)?
            .iter()
            .filter(|id| {
                matches!(open(&directory, id).read(),
                    Ok(Some(record)) if matches!(record.state(now), "active" | "paused"))
            })
            .count();
        if active >= MAX_ACTIVE {
            return Err(ev_store::Error::Conflict(format!(
                "there are already {MAX_ACTIVE} active schedules; cancel one first"
            )));
        }
        Ok(())
    }

    /// Open a stored schedule without creating storage for an unknown one.
    fn existing(&self, id: &str) -> ev_store::Result<(Store, Record)> {
        if !ev_protocol::peer::valid_session(id) {
            return Err(ev_store::Error::Invalid("invalid schedule id".into()));
        }
        let missing = || ev_store::Error::NotFound("schedule not found".into());
        let directory = passive_directory(&self.state_dir)?.ok_or_else(missing)?;
        let store = open(&directory, id);
        let record = store.read()?.ok_or_else(missing)?;
        Ok((store, record))
    }

    fn resume(&self, manager: &Manager, id: &str, revision: u64, now: i64) -> ev_store::Result<()> {
        let (store, record) = self.existing(id)?;
        if record
            .active_target(now)
            .is_none_or(|(_, _, current)| current != revision)
        {
            return Err(ev_store::Error::Conflict(
                "schedule target or grant changed".into(),
            ));
        }
        if !self.start(id, manager, store.clone(), now)? {
            return Err(unavailable());
        }
        store.set_paused(&record, revision, false, now)
    }

    fn start(&self, id: &str, manager: &Manager, store: Store, now: i64) -> ev_store::Result<bool> {
        let mut state = self.state.lock().unwrap();
        let Some(runners) = state.as_mut() else {
            return Ok(false);
        };
        let Some(record) = store.read()? else {
            return Ok(false);
        };
        if record.active_target(now).is_none() && record.bound.is_none() {
            return Ok(false);
        }
        let retired = Self::ensure_worker(runners, id, manager, store);
        drop(state);
        drop(retired);
        Ok(true)
    }

    fn ensure_worker(
        runners: &mut HashMap<String, IntervalRunner>,
        id: &str,
        manager: &Manager,
        store: Store,
    ) -> Option<IntervalRunner> {
        if runners.get(id).is_some_and(IntervalRunner::wake) {
            return None;
        }
        let runner = IntervalRunner::start(manager, store);
        // Drop the retired worker outside the registry lock, since Drop joins.
        runners.insert(id.to_owned(), runner)
    }

    fn revise(
        &self,
        id: &str,
        manager: &Manager,
        store: Store,
        edit: ev_store::interval::Revision,
        now: i64,
    ) -> ev_store::Result<u64> {
        let mut state = self.state.lock().unwrap();
        let runners = state.as_mut().ok_or_else(unavailable)?;
        // Shutdown takes this registry before stopping its workers. A new
        // edit cannot commit after shutdown wins the fence.
        let revision = store.revise(edit, now)?;
        let needs_worker = store
            .read()?
            .is_some_and(|record| record.active_target(now).is_some() || record.bound.is_some());
        let retired = needs_worker
            .then(|| Self::ensure_worker(runners, id, manager, store))
            .flatten();
        drop(state);
        drop(retired);
        Ok(revision)
    }

    fn put_off(&self, id: &str) -> Option<PutOff> {
        self.state.lock().unwrap().as_ref()?.get(id)?.put_off()
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.state.lock().unwrap().as_ref().map_or(0, HashMap::len)
    }

    pub(crate) fn shutdown(&self) {
        let runners = self.state.lock().unwrap().take();
        drop(runners);
    }
}

/// What a session's own tool does with its schedules.
impl Schedules for Runners {
    fn check(&self, terms: &ScheduleTerms, now: i64) -> Result<(), SessionError> {
        check_terms(terms.interval, terms.expires, now)
            .and_then(|()| self.check_room(now))
            .map_err(store_error)
    }

    fn create(
        &self,
        manager: &Manager,
        session: &str,
        id: &str,
        terms: ScheduleTerms,
    ) -> Result<(), SessionError> {
        let incarnation = manager.get(session)?.info()["incarnation"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let request = Create {
            id: id.into(),
            session: session.into(),
            incarnation,
            first_due: terms.first_due,
            interval: terms.interval,
            revision: 1,
            instruction: terms.instruction,
            expires: terms.expires,
        };
        Runners::create(self, manager, request, epoch()?)
    }

    fn list(&self, manager: &Manager, session: &str) -> Result<Vec<Value>, SessionError> {
        Ok(self.page(manager, "", Some(session), epoch()?)?.0)
    }

    fn control(
        &self,
        manager: &Manager,
        session: &str,
        id: &str,
        control: ScheduleControl,
    ) -> Result<(), SessionError> {
        let (store, record) = self.existing(id).map_err(store_error)?;
        // another session's schedule looks like none at all.
        if !record
            .terms()
            .is_some_and(|(_, owner, _)| manager.shares_schedules(owner, session))
        {
            return Err(SessionError::new(
                ev_session::ErrorCode::NotFound,
                "this session has no such schedule",
            ));
        }
        let revision = record.interval.revision();
        match control {
            ScheduleControl::Cancel => store.revoke(&record),
            ScheduleControl::Pause => store.set_paused(&record, revision, true, epoch()?),
            ScheduleControl::Resume => self.resume(manager, id, revision, epoch()?),
        }
        .map_err(store_error)
    }
}

fn unavailable() -> ev_store::Error {
    ev_store::Error::Conflict("schedule runner is unavailable".into())
}

fn passive_directory(state: &Path) -> ev_store::Result<Option<PathBuf>> {
    ev_store::fs::check_private_dir(state)?;
    let directory = state.join("schedules");
    match ev_store::fs::check_private_dir(&directory) {
        Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        result => result.map(|()| Some(directory)),
    }
}

/// The stored schedules, in the order pages list them.
fn schedule_ids(directory: &Path) -> ev_store::Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for entry in std::fs::read_dir(directory)? {
        if let Some(id) = entry?
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            && ev_protocol::peer::valid_session(id)
        {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

fn open(directory: &Path, id: &str) -> Store {
    Store::open(directory.join(format!("{id}.json")))
}

fn epoch() -> Result<i64, SessionError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .ok_or_else(|| SessionError::unavailable("system clock out of range"))
}

fn status_row(id: &str, record: &Record, now: i64, put_off: Option<&PutOff>) -> Value {
    let terms = record.terms();
    let state = record.state(now);
    let timer = record.interval.is_timer();
    let mut row = json!({
        "id": id,
        "kind": if timer { "timer" } else { "ticker" },
        "state": state,
        "instruction": terms.map(|terms| terms.0),
        "session": terms.map(|terms| terms.1),
        "expires": terms.map(|terms| terms.2),
        "interval": record.interval,
        "bound": record.bound.is_some(),
        "budget": record.budget,
        "next_run": record.next_run(now),
        // a schedule that is paused or over is not waiting for the session.
        "put_off": put_off.filter(|_| state == "active"),
    });
    if let Some(reason) = record.ended() {
        row["error"] = json!(reason);
    }
    row
}

/// The recent runs with what the journals say came of them.
fn history(manager: &Manager, record: &Record) -> Value {
    record
        .history
        .iter()
        .zip(manager.interval_history(&record.history))
        .map(|(run, observation)| json!({"run": run, "observation": observation}))
        .collect()
}

impl Runners {
    /// One page of rows after `after` and the ID to go on from. Rows of one
    /// named session have their history.
    fn page(
        &self,
        manager: &Manager,
        after: &str,
        session: Option<&str>,
        now: i64,
    ) -> Result<(Vec<Value>, Option<String>), SessionError> {
        const PAGE: usize = 64;
        let mut rows: Vec<Value> = Vec::new();
        let Some(directory) = passive_directory(&self.state_dir).map_err(store_error)? else {
            return Ok((rows, None));
        };
        for id in schedule_ids(&directory).map_err(store_error)? {
            if id.as_str() <= after {
                continue;
            }
            let row = match open(&directory, &id).read() {
                Ok(Some(record)) => {
                    if let Some(session) = session
                        && !record
                            .terms()
                            .is_some_and(|(_, owner, _)| manager.shares_schedules(owner, session))
                    {
                        continue;
                    }
                    let mut row = status_row(&id, &record, now, self.put_off(&id).as_ref());
                    // reading them takes a journal for each session named.
                    if session.is_some() {
                        row["history"] = history(manager, &record);
                    }
                    row
                }
                Ok(None) => continue,
                // whose it was cannot be told.
                Err(_) if session.is_some() => continue,
                // one bad record must not hide the others.
                Err(error) => json!({
                    "id": id,
                    "state": "unreadable",
                    "error": format!("this schedule cannot be read: {error}"),
                }),
            };
            // one session's rows come together: its tool and its page have
            // no use for a part of them.
            if session.is_none() && rows.len() == PAGE {
                let last = rows[PAGE - 1]["id"].as_str().map(str::to_owned);
                return Ok((rows, last));
            }
            rows.push(row);
        }
        Ok((rows, None))
    }
}

pub(crate) fn list(call: &Call) -> Reply {
    let named = |key, what: &str| {
        let id = call.query(key);
        if id.is_empty() || ev_protocol::peer::valid_session(id) {
            Ok(id)
        } else {
            Err(ServerError::invalid(format!("invalid schedule {what}")))
        }
    };
    let after = named("after", "cursor")?;
    let session = Some(named("session", "session")?).filter(|id| !id.is_empty());
    let (rows, next_after) =
        call.app
            .schedule_runners
            .page(&call.app.sessions, after, session, epoch()?)?;
    Ok(json_response(
        json!({"schedules":rows,"next_after":next_after}),
    ))
}

pub(crate) fn status(call: &Call) -> Reply {
    let id = call.param(0);
    let (_, record) = call.app.schedule_runners.existing(id)?;
    let put_off = call.app.schedule_runners.put_off(id);
    let mut status = status_row(id, &record, epoch()?, put_off.as_ref());
    status["history"] = history(&call.app.sessions, &record);
    Ok(json_response(status))
}

pub(crate) fn delete(call: &Call) -> Reply {
    let id = call.param(0);
    let (store, _) = call.app.schedule_runners.existing(id)?;
    if !store.delete(epoch()?)? {
        return Err(ServerError::not_found("schedule not found"));
    }
    Ok(json_response(json!({"id": id})))
}

/// The revision a caller last read, so a change it has not seen is not undone.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservedRevision {
    revision: u64,
}

pub(crate) fn cancel(call: &Call) -> Reply {
    let request: ObservedRevision = call.json()?;
    let id = call.param(0);
    let (store, record) = call.app.schedule_runners.existing(id)?;
    if record.interval.revision() != request.revision {
        return Err(ServerError::conflict("schedule revision changed"));
    }
    store.revoke(&record)?;
    Ok(json_response(json!({"id": id})))
}

pub(crate) fn pause(call: &Call) -> Reply {
    let request: ObservedRevision = call.json()?;
    let id = call.param(0);
    let (store, record) = call.app.schedule_runners.existing(id)?;
    store.set_paused(&record, request.revision, true, epoch()?)?;
    Ok(json_response(json!({"id": id})))
}

pub(crate) fn resume(call: &Call) -> Reply {
    let request: ObservedRevision = call.json()?;
    let id = call.param(0);
    call.app
        .schedule_runners
        .resume(&call.app.sessions, id, request.revision, epoch()?)?;
    Ok(json_response(json!({"id": id})))
}

pub(crate) fn revise(call: &Call) -> Reply {
    let request: ev_store::interval::Revision = call.json()?;
    let id = call.param(0);
    let (store, _) = call.app.schedule_runners.existing(id)?;
    let now = epoch()?;
    check_terms(request.interval, request.expires, now)?;
    let revision = call
        .app
        .schedule_runners
        .revise(id, &call.app.sessions, store, request, now)?;
    Ok(json_response(json!({"id":id,"revision":revision})))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    id: String,
    session: String,
    incarnation: String,
    first_due: i64,
    /// Seconds between runs. A timer has none.
    #[serde(default)]
    interval: i64,
    revision: u64,
    instruction: String,
    expires: i64,
}

pub(crate) fn create(call: &Call) -> Reply {
    let request: Create = call.json()?;
    let id = request.id.clone();
    call.app
        .schedule_runners
        .create(&call.app.sessions, request, epoch()?)?;
    Ok(json_response(json!({"id": id})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn allocates_private_stable_schedule_location() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let first = store(root.path(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        assert!(first.read().unwrap().is_none());
        let directory = root.path().join("schedules");
        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(
            store(root.path(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .unwrap()
                .read()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn only_an_active_schedule_says_why_it_did_not_run() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let id = "a".repeat(32);
        let store = store(root.path(), &id).unwrap();
        store.create(10, 60, 1).unwrap();
        let read = || store.read().unwrap().unwrap();
        store
            .grant(&read(), "x".into(), id.clone(), id.clone(), 100, 0)
            .unwrap();
        let busy = PutOff {
            at: 10,
            reason: "the session is not idle".into(),
        };
        let said = || status_row(&id, &read(), 10, Some(&busy))["put_off"].clone();
        assert_eq!(said()["reason"], "the session is not idle");
        store.set_paused(&read(), 1, true, 10).unwrap();
        assert!(said().is_null(), "paused");
        store.revoke(&read()).unwrap();
        assert!(said().is_null(), "cancelled");
    }

    #[test]
    fn rejects_invalid_ids_before_creating_directory() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        for id in ["", "../escape", ".", "a/b"] {
            assert!(store(root.path(), id).is_err(), "{id:?}");
        }
        assert!(!root.path().join("schedules").exists());
    }

    #[test]
    fn rejects_symlinked_schedule_directory() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let target = tempfile::tempdir().unwrap();
        symlink(target.path(), root.path().join("schedules")).unwrap();
        assert!(store(root.path(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err());
    }
}
