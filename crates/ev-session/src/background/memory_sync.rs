//! Pull immutable project history from admitted same-user discovery peers.
use super::{
    AtomicBool, Background, ChronoDuration, Result, SessionError, Time, json, lock, store_error,
};
use ev_protocol::Version;
use ev_store::memory::{Digest, Store};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, sync::atomic::Ordering, time::Duration};

#[derive(Debug, Clone)]
pub struct MemoryPeer {
    pub name: String,
    pub url: String,
}
/// Only the host's authenticated discovery boundary may supply these peers.
/// Saved arbitrary remote profiles and SSH workers must not be included.
pub trait MemoryPeers: Send + Sync {
    fn peers(&self, cancel: &AtomicBool) -> Result<Vec<MemoryPeer>>;
}
impl<F: Fn(&AtomicBool) -> Result<Vec<MemoryPeer>> + Send + Sync> MemoryPeers for F {
    fn peers(&self, cancel: &AtomicBool) -> Result<Vec<MemoryPeer>> {
        self(cancel)
    }
}
pub(super) struct State {
    pub due: Time,
    fetched: BTreeMap<(String, String), Digest>,
}
impl State {
    pub fn new(due: Time) -> Self {
        Self {
            due,
            fetched: BTreeMap::new(),
        }
    }
}
#[derive(Deserialize)]
struct Digests {
    projects: BTreeMap<String, Digest>,
}
#[derive(Deserialize)]
struct Versions {
    versions: Vec<Version>,
}
impl Background {
    pub(super) fn tick_memory_sync(&self, cancel: &AtomicBool) -> Result<()> {
        let (Some(memory), Some(peers)) = (&self.manager.config.memory, &self.config.memory_peers)
        else {
            return Ok(());
        };
        let _permit = match self.memory_sync_slot.try_lock() {
            Ok(permit) => permit,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(()),
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        };
        {
            let mut state = lock(&self.memory_sync);
            if self.now() < state.due {
                return Ok(());
            }
            state.due = self.now()
                + ChronoDuration::from_std(self.config.memory_sync_every)
                    .unwrap_or(ChronoDuration::MAX);
        }
        let peers = peers.peers(cancel)?;
        self.check_cancel(cancel)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(self.config.memory_sync_timeout)
                .build()
                .map_err(|_| {
                    SessionError::new(
                        "unavailable",
                        "could not initialize project memory sync client",
                    )
                })?;
            for peer in peers {
                self.check_cancel(cancel)?;
                let target = format!("{:x}", Sha256::digest(peer.url.as_bytes()));
                let previous = self
                    .results
                    .get("memory-sync", &target)
                    .map_err(store_error)?;
                let result = self
                    .pull_memory(memory, &client, &peer, cancel)
                    .await
                    .map(|merged| json!({"peer":peer.name,"merged":merged}));
                if self.cancelled(cancel) {
                    return self.check_cancel(cancel);
                }
                self.save_result("memory-sync", &target, "pull", previous.as_ref(), result)?;
            }
            Ok(())
        })
    }
    async fn pull_memory(
        &self,
        memory: &Store,
        client: &reqwest::Client,
        peer: &MemoryPeer,
        cancel: &AtomicBool,
    ) -> Result<usize> {
        let mut base = reqwest::Url::parse(&peer.url)
            .map_err(|_| SessionError::invalid("invalid discovered memory peer URL"))?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || !matches!(base.path(), "" | "/")
        {
            return Err(SessionError::invalid(
                "memory peer must be a discovered HTTP or HTTPS origin",
            ));
        }
        base.set_path("/v1/memory/digest");
        let Some(theirs) = self
            .sync_get::<Digests>(client, base.clone(), cancel)
            .await?
        else {
            return Ok(0);
        };
        let ours = memory.digests().map_err(store_error)?;
        let mut merged = 0;
        for (project, digest) in theirs.projects {
            self.check_cancel(cancel)?;
            let key = (peer.url.clone(), project.clone());
            if ours.get(&project) == Some(&digest)
                || lock(&self.memory_sync).fetched.get(&key) == Some(&digest)
            {
                continue;
            }
            base.set_path("/v1/memory/versions");
            base.query_pairs_mut()
                .clear()
                .append_pair("project", &project);
            let Some(versions) = self
                .sync_get::<Versions>(client, base.clone(), cancel)
                .await?
            else {
                continue;
            };
            // even an admitted peer cannot inject machine/session facts or a
            // different project's history through this scoped response.
            let versions = versions
                .versions
                .into_iter()
                .filter(|version| version.fact.level == "project" && version.fact.scope == project)
                .collect();
            merged += memory.merge(versions).map_err(store_error)?;
            lock(&self.memory_sync).fetched.insert(key, digest);
        }
        Ok(merged)
    }
    async fn sync_get<T: DeserializeOwned>(
        &self,
        client: &reqwest::Client,
        url: reqwest::Url,
        cancel: &AtomicBool,
    ) -> Result<Option<T>> {
        let request = client
            .get(url)
            .header(
                "X-Ev-Client",
                format!(
                    "memory-sync/{}",
                    self.manager
                        .config
                        .memory
                        .as_ref()
                        .map_or("local", |memory| memory.machine.as_str())
                ),
            )
            .send();
        let mut response = tokio::select! {
            ()=sync_cancelled(cancel,&self.stopped)=>return Err(SessionError::new("unavailable","memory sync cancelled")),
            response=request=>response.map_err(|_|SessionError::new("unavailable","memory peer request failed"))?,
        };
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        if response.status().as_u16() != 200 {
            return Err(SessionError::new(
                "unavailable",
                format!("memory peer returned HTTP {}", response.status().as_u16()),
            ));
        }
        let mut bytes = Vec::new();
        loop {
            let chunk = tokio::select! {
                ()=sync_cancelled(cancel,&self.stopped)=>return Err(SessionError::new("unavailable","memory sync cancelled")),
                chunk=response.chunk()=>chunk.map_err(|_|SessionError::new("unavailable","memory peer body could not be read"))?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            if bytes.len() + chunk.len() > 16 << 20 {
                return Err(SessionError::invalid("memory peer response exceeds16 MiB"));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| SessionError::invalid("memory peer returned invalid JSON"))
    }
}
async fn sync_cancelled(cancel: &AtomicBool, stopped: &AtomicBool) {
    while !cancel.load(Ordering::Acquire) && !stopped.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests;
