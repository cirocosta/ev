//! Interval schedules: where they are stored, their workers and their routes.

use crate::error::ServerError;
use ev_session::{
    Manager,
    interval_runner::{IntervalRunner, PutOff},
};
use ev_store::interval::{Record, Store};
use std::path::Path;
use std::sync::Arc;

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
    if interval < MIN_INTERVAL {
        return Err(ev_store::Error::Invalid(format!(
            "a schedule runs at most once every {MIN_INTERVAL} seconds; raise the interval to at least {MIN_INTERVAL} seconds"
        )));
    }
    if expires.saturating_sub(now) > MAX_LIFETIME_DAYS * 86_400 {
        return Err(ev_store::Error::Invalid(format!(
            "a schedule lasts at most {MAX_LIFETIME_DAYS} days; choose an earlier expiry"
        )));
    }
    Ok(())
}

/// Records that can still run. An unreadable one cannot.
fn active(state_dir: &Path, now: i64) -> ev_store::Result<usize> {
    let Some(directory) = passive_directory(state_dir)? else {
        return Ok(0);
    };
    let mut count = 0;
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && let Ok(Some(record)) = Store::open(path).read()
            && record.active_target(now).is_some()
        {
            count += 1;
        }
    }
    Ok(count)
}

pub(crate) struct Runners {
    state: std::sync::Mutex<Option<std::collections::HashMap<String, IntervalRunner>>>,
    /// Held from counting the active schedules until a new one is stored.
    creating: std::sync::Mutex<()>,
}

impl Default for Runners {
    fn default() -> Self {
        Self {
            state: std::sync::Mutex::new(Some(std::collections::HashMap::new())),
            creating: std::sync::Mutex::new(()),
        }
    }
}

impl Runners {
    pub(crate) fn discover(
        &self,
        state_dir: &Path,
        manager: &Arc<Manager>,
        now: i64,
    ) -> ev_store::Result<()> {
        let directory = state_dir.join("schedules");
        if !directory.exists() {
            return Ok(());
        }
        ev_store::fs::check_private_dir(&directory)?;
        // The allocating helper previously checked this for every ID. Keep
        // the same refusal to recover grants from an invalid state directory.
        if let Err(error) = ev_store::fs::check_private_dir(state_dir) {
            eprintln!("ev: could not resume schedules: {error}");
            return Ok(());
        }
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            if !ev_protocol::peer::valid_session(id) {
                continue;
            }
            // The directory already exists. Discovery must not allocate or
            // sync it again for every retained record.
            if let Err(error) = self.start(id, manager, Store::open(entry.path()), now) {
                eprintln!("ev: could not resume schedule {id}: {error}");
            }
        }
        Ok(())
    }

    fn start(
        &self,
        id: &str,
        manager: &Arc<Manager>,
        store: Store,
        now: i64,
    ) -> ev_store::Result<bool> {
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
        runners: &mut std::collections::HashMap<String, IntervalRunner>,
        id: &str,
        manager: &Arc<Manager>,
        store: Store,
    ) -> Option<IntervalRunner> {
        if runners.get(id).is_some_and(IntervalRunner::wake) {
            return None;
        }
        let runner = IntervalRunner::start_assistant(Arc::downgrade(manager), store);
        // Drop the retired worker outside the registry lock, since Drop joins.
        runners.insert(id.to_owned(), runner)
    }

    fn revise(
        &self,
        id: &str,
        manager: &Arc<Manager>,
        store: Store,
        edit: ev_store::interval::Revision,
        now: i64,
    ) -> Result<u64, ServerError> {
        let mut state = self.state.lock().unwrap();
        let runners = state
            .as_mut()
            .ok_or_else(|| ServerError::conflict("schedule runner is unavailable"))?;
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
        self.state
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, std::collections::HashMap::len)
    }

    pub(crate) fn shutdown(&self) {
        let runners = self.state.lock().unwrap().take();
        drop(runners);
    }
}

fn passive_directory(state: &Path) -> ev_store::Result<Option<std::path::PathBuf>> {
    ev_store::fs::check_private_dir(state)?;
    let directory = state.join("schedules");
    match ev_store::fs::check_private_dir(&directory) {
        Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        result => result.map(|()| Some(directory)),
    }
}

fn not_found() -> ServerError {
    ServerError::not_found("schedule not found")
}

/// Open a stored schedule without creating storage for an unknown one.
fn existing(state_dir: &Path, id: &str) -> Result<(Store, Record), ServerError> {
    if !ev_protocol::peer::valid_session(id) {
        return Err(ev_store::Error::Invalid("invalid schedule id".into()).into());
    }
    let directory = passive_directory(state_dir)?.ok_or_else(not_found)?;
    let store = Store::open(directory.join(format!("{id}.json")));
    let record = store.read()?.ok_or_else(not_found)?;
    Ok((store, record))
}

fn current_time() -> Result<i64, ServerError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .ok_or_else(|| ServerError::internal("system clock out of range"))
}

fn status_row(id: &str, record: &Record, now: i64, put_off: Option<&PutOff>) -> serde_json::Value {
    let terms = record.terms();
    let state = record.state(now);
    serde_json::json!({
        "id": id,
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
    })
}

pub(crate) fn list(call: &crate::routes::Call) -> crate::routes::Reply {
    const PAGE: usize = 64;
    let after = call.query("after");
    if !after.is_empty() && !ev_protocol::peer::valid_session(after) {
        return Err(ev_store::Error::Invalid("invalid schedule cursor".into()).into());
    }
    let now = current_time()?;
    let mut rows = Vec::new();
    let mut next_after = None;
    if let Some(directory) = passive_directory(&call.app.config.state_dir)? {
        let mut ids = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&directory).map_err(ev_store::Error::from)? {
            let entry = entry.map_err(ev_store::Error::from)?;
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json"))
                && id > after
                && ev_protocol::peer::valid_session(id)
                // Do not stat or inspect records which cannot enter this page.
                && (ids.len() <= PAGE || ids.last().is_some_and(|last: &String| id < last.as_str()))
                && !Store::open(entry.path()).has_deleted_marker()
            {
                ids.insert(id.to_owned());
                if ids.len() > PAGE + 1 {
                    ids.pop_last();
                }
            }
        }
        if ids.len() > PAGE {
            ids.pop_last();
            next_after = ids.last().cloned();
        }
        for id in ids {
            match Store::open(directory.join(format!("{id}.json"))).read() {
                Ok(Some(record)) => {
                    let put_off = call.app.schedule_runners.put_off(&id);
                    rows.push(status_row(&id, &record, now, put_off.as_ref()));
                }
                Ok(None) => {}
                // one bad record must not hide the others.
                Err(error) => rows.push(serde_json::json!({
                    "id": id,
                    "state": "unreadable",
                    "error": format!("this schedule cannot be read: {error}"),
                })),
            }
        }
    }
    Ok(crate::routes::json_response(
        serde_json::json!({"schedules":rows,"next_after":next_after}),
    ))
}

pub(crate) fn status(call: &crate::routes::Call) -> crate::routes::Reply {
    let id = call.param(0);
    let (_, record) = existing(&call.app.config.state_dir, id)?;
    let observations = call.app.sessions.interval_history(&record.history);
    let history: Vec<_> = record
        .history
        .iter()
        .zip(observations)
        .map(|(run, observation)| serde_json::json!({"run": run, "observation": observation}))
        .collect();
    let put_off = call.app.schedule_runners.put_off(id);
    let mut status = status_row(id, &record, current_time()?, put_off.as_ref());
    status["history"] = serde_json::json!(history);
    Ok(crate::routes::json_response(status))
}

pub(crate) fn delete(call: &crate::routes::Call) -> crate::routes::Reply {
    let id = call.param(0);
    let (store, _) = existing(&call.app.config.state_dir, id)?;
    if !store.delete(current_time()?)? {
        return Err(not_found());
    }
    Ok(crate::routes::json_response(serde_json::json!({"id": id})))
}

/// The revision a caller last read, so a change it has not seen is not undone.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservedRevision {
    revision: u64,
}

pub(crate) fn cancel(call: &crate::routes::Call) -> crate::routes::Reply {
    let request: ObservedRevision = call.json()?;
    let id = call.param(0);
    let (store, record) = existing(&call.app.config.state_dir, id)?;
    if record.interval.revision() != request.revision {
        return Err(ServerError::conflict("schedule revision changed"));
    }
    store.revoke(&record)?;
    Ok(crate::routes::json_response(serde_json::json!({"id": id})))
}

pub(crate) fn pause(call: &crate::routes::Call) -> crate::routes::Reply {
    let request: ObservedRevision = call.json()?;
    let id = call.param(0);
    let (store, record) = existing(&call.app.config.state_dir, id)?;
    // The clock is only used when resuming; pausing does not advance the cursor.
    store.set_paused(&record, request.revision, true, 0)?;
    Ok(crate::routes::json_response(serde_json::json!({"id": id})))
}

pub(crate) fn resume(call: &crate::routes::Call) -> crate::routes::Reply {
    let request: ObservedRevision = call.json()?;
    let id = call.param(0);
    let (store, record) = existing(&call.app.config.state_dir, id)?;
    let now = current_time()?;
    if record
        .active_target(now)
        .is_none_or(|(_, _, revision)| revision != request.revision)
    {
        return Err(ServerError::conflict("schedule target or grant changed"));
    }
    if !call
        .app
        .schedule_runners
        .start(id, &call.app.sessions, store.clone(), now)?
    {
        return Err(ServerError::conflict("schedule runner is unavailable"));
    }
    store.set_paused(&record, request.revision, false, now)?;
    Ok(crate::routes::json_response(serde_json::json!({"id": id})))
}

pub(crate) fn revise(call: &crate::routes::Call) -> crate::routes::Reply {
    let request: ev_store::interval::Revision = call.json()?;
    let id = call.param(0);
    let (store, _) = existing(&call.app.config.state_dir, id)?;
    let now = current_time()?;
    check_terms(request.interval, request.expires, now)?;
    let revision = call
        .app
        .schedule_runners
        .revise(id, &call.app.sessions, store, request, now)?;
    Ok(crate::routes::json_response(
        serde_json::json!({"id":id,"revision":revision}),
    ))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    id: String,
    session: String,
    incarnation: String,
    first_due: i64,
    interval: i64,
    revision: u64,
    instruction: String,
    expires: i64,
}

pub(crate) fn create(call: &crate::routes::Call) -> crate::routes::Reply {
    let request: Create = call.json()?;
    let store = store(&call.app.config.state_dir, &request.id)?;
    if store.creation_replay(
        request.first_due,
        request.interval,
        request.revision,
        &request.instruction,
        &request.session,
        &request.incarnation,
        request.expires,
    )? {
        call.app
            .schedule_runners
            .start(&request.id, &call.app.sessions, store, current_time()?)?;
        return Ok(crate::routes::json_response(
            serde_json::json!({"id": request.id}),
        ));
    }
    let chapter = call
        .app
        .sessions
        .current_assistant_chapter()?
        .ok_or_else(|| ServerError::conflict("no open assistant chapter"))?;
    if chapter.info()["id"].as_str() != Some(request.session.as_str()) {
        return Err(ServerError::conflict("assistant chapter changed"));
    }
    let now = current_time()?;
    check_terms(request.interval, request.expires, now)?;
    let creating = call.app.schedule_runners.creating.lock().unwrap();
    if active(&call.app.config.state_dir, now)? >= MAX_ACTIVE {
        return Err(ServerError::conflict(format!(
            "there are already {MAX_ACTIVE} active schedules; cancel one first"
        )));
    }
    chapter.create_granted_interval(
        &store,
        &request.incarnation,
        request.first_due,
        request.interval,
        request.revision,
        request.instruction,
        request.expires,
        now,
    )?;
    drop(creating);
    call.app
        .schedule_runners
        .start(&request.id, &call.app.sessions, store, now)?;
    Ok(crate::routes::json_response(
        serde_json::json!({"id": request.id}),
    ))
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
