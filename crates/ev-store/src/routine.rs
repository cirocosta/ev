//! Durable results for background observations.

use crate::{Error, Result, fs, invalid};
use ev_protocol::Time;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunResult {
    pub routine: String,
    pub target: String,
    pub marker: String,
    pub time: Time,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}
/// How many of one routine's latest written targets `changes` recalls.
const RECALLED: usize = 256;
struct Results {
    cache: HashMap<(String, String), Option<RunResult>>,
    /// By routine: how many results were written, and the latest targets.
    writes: HashMap<String, (u64, VecDeque<String>)>,
}
pub struct Store {
    directory: PathBuf,
    inner: Mutex<Results>,
}
impl Store {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            inner: Mutex::new(Results {
                cache: HashMap::new(),
                writes: HashMap::new(),
            }),
        }
    }
    fn lock(&self) -> Result<MutexGuard<'_, Results>> {
        self.inner
            .lock()
            .map_err(|_| invalid("routine store owner failed"))
    }
    fn path(&self, routine: &str, target: &str) -> Result<PathBuf> {
        if !component(routine) || !component(target) {
            return Err(invalid("invalid routine result path"));
        }
        Ok(self.directory.join(routine).join(format!("{target}.json")))
    }
    /// Note the `targets` with no result of `routine` from one listing of
    /// its directory, rather than an open of each in `get`: most sessions
    /// have none. Results present are still read by `get`.
    pub fn prime<'a>(
        &self,
        routine: &str,
        targets: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        if !component(routine) {
            return Err(invalid("invalid routine result path"));
        }
        // under the lock: `put` writes under it, so none lands unseen.
        let mut inner = self.lock()?;
        let present: HashSet<OsString> = match std::fs::read_dir(self.directory.join(routine)) {
            Ok(entries) => entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<_>>()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashSet::new(),
            Err(error) => return Err(error.into()),
        };
        for target in targets {
            if component(target) && !present.contains(&OsString::from(format!("{target}.json"))) {
                inner
                    .cache
                    .entry((routine.to_owned(), target.to_owned()))
                    .or_insert(None);
            }
        }
        Ok(())
    }
    pub fn get(&self, routine: &str, target: &str) -> Result<Option<RunResult>> {
        let path = self.path(routine, target)?;
        let mut inner = self.lock()?;
        let key = (routine.to_owned(), target.to_owned());
        if let Some(result) = inner.cache.get(&key) {
            return Ok(result.clone());
        }
        let result = match fs::read(&path, 4 << 20) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes)?),
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        inner.cache.insert(key, result.clone());
        Ok(result)
    }
    pub fn put(&self, result: RunResult) -> Result<()> {
        let path = self.path(&result.routine, &result.target)?;
        let bytes = serde_json::to_vec(&result)?;
        if bytes.len() > 4 << 20 {
            return Err(invalid("routine result exceeds 4 MiB"));
        }
        fs::private_dir(&self.directory)?;
        fs::private_dir(
            path.parent()
                .ok_or_else(|| invalid("routine result has no parent"))?,
        )?;
        let mut inner = self.lock()?;
        fs::replace(&path, &bytes)?;
        let (count, latest) = inner.writes.entry(result.routine.clone()).or_default();
        *count += 1;
        if latest.len() == RECALLED {
            latest.pop_front();
        }
        latest.push_back(result.target.clone());
        inner.cache.insert(
            (result.routine.clone(), result.target.clone()),
            Some(result),
        );
        Ok(())
    }
    /// How many results of `routine` were written, and the targets of
    /// those written after `since` such a count. `None` when there is no
    /// count to compare, or its targets are no longer recalled: whatever
    /// was derived from the results then must be derived again.
    pub fn changes(
        &self,
        routine: &str,
        since: Option<u64>,
    ) -> Result<(u64, Option<HashSet<String>>)> {
        let inner = self.lock()?;
        let none = VecDeque::new();
        let (count, latest) = inner
            .writes
            .get(routine)
            .map_or((0, &none), |(count, latest)| (*count, latest));
        let changed = since.and_then(|since| {
            let after = usize::try_from(count.checked_sub(since)?).ok()?;
            (after <= latest.len()).then(|| latest.iter().rev().take(after).cloned().collect())
        });
        Ok((count, changed))
    }
}
fn component(component: &str) -> bool {
    !component.is_empty()
        && component != "."
        && component != ".."
        && component
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
