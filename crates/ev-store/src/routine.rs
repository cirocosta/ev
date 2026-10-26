//! Durable results for background observations.

use crate::{Error, Result, fs, invalid};
use ev_protocol::Time;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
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
struct Results {
    cache: HashMap<(String, String), Option<RunResult>>,
    version: u64,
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
                version: 0,
            }),
        }
    }
    fn lock(&self) -> Result<MutexGuard<'_, Results>> {
        self.inner
            .lock()
            .map_err(|_| invalid("routine store owner failed"))
    }
    fn path(&self, routine: &str, target: &str) -> Result<PathBuf> {
        for component in [routine, target] {
            if component.is_empty()
                || component == "."
                || component == ".."
                || !component
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(invalid("invalid routine result path"));
            }
        }
        Ok(self.directory.join(routine).join(format!("{target}.json")))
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
        inner.cache.insert(
            (result.routine.clone(), result.target.clone()),
            Some(result),
        );
        inner.version += 1;
        Ok(())
    }
    pub fn version(&self) -> Result<u64> {
        Ok(self.lock()?.version)
    }
}
