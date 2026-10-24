// stubs deliberately preserve the supported runtime's async method signatures.
#![allow(
    clippy::unused_self,
    clippy::unused_async,
    clippy::unused_async_trait_impl
)]

use super::{Config, Error, Exit};
use ev_protocol::machine::{FileIdentity, ProcessIdentity};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub struct Runtime {
    _private: (),
}
#[derive(Clone, Debug)]
pub struct RuntimeEvidence {
    pub id: String,
    pub directory: PathBuf,
    pub root: FileIdentity,
    pub data: FileIdentity,
}
impl Runtime {
    pub async fn start(_config: Config, _lifetime: CancellationToken) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }
    pub fn pid(&self) -> u32 {
        unreachable!("unsupported runtime cannot be constructed")
    }
    pub fn directory(&self) -> &Path {
        unreachable!("unsupported runtime cannot be constructed")
    }
    pub fn has_exited(&self) -> bool {
        true
    }
    pub async fn wait(&self) -> Result<Exit, Error> {
        Err(Error::Unsupported)
    }
    #[cfg(unix)]
    pub async fn dial(
        &self,
        _port: u32,
        _cancel: &CancellationToken,
    ) -> Result<tokio::net::UnixStream, Error> {
        Err(Error::Unsupported)
    }
    pub async fn close(&self) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
}
pub fn observe_process(_pid: u32) -> Result<ProcessIdentity, Error> {
    Err(Error::Unsupported)
}
pub async fn terminate_orphan(
    _expected: &ProcessIdentity,
    _evidence: &RuntimeEvidence,
    _cancel: &CancellationToken,
) -> Result<(), Error> {
    Err(Error::Unsupported)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dial_returns_unsupported() {
        let runtime = Runtime { _private: () };
        assert!(matches!(
            runtime.dial(52, &CancellationToken::new()).await,
            Err(Error::Unsupported)
        ));
    }
}
