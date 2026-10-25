//! The static `ev` that guests run: placed in each pod or container, where it
//! serves the session's core tools.
use crate::Error;
use std::path::{Path, PathBuf};

/// Where the worker serves the tools inside a guest.
pub(crate) const SOCKET: &str = "/ev/sock";

/// A guest's workspace path as a command argument.
pub(crate) fn workspace_arg(path: &Path) -> Result<&str, Error> {
    path.to_str()
        .ok_or_else(|| Error("the workspace path is not UTF-8".into()))
}

/// The static `ev` placed in guests, per Linux architecture.
#[derive(Debug, Clone, Default)]
pub struct Worker {
    /// An explicit worker for every architecture, as for development.
    pub path: Option<PathBuf>,
    /// The installed worker bundle.
    pub bundle: String,
}

pub struct Binary {
    pub path: PathBuf,
    pub sha256: String,
}

impl Worker {
    /// `EV_POD_WORKER` names a static Linux `ev` to use instead of the
    /// installed worker bundle.
    pub fn installed() -> Self {
        Self {
            path: std::env::var_os("EV_POD_WORKER").map(PathBuf::from),
            bundle: option_env!("EV_WORKER_BUNDLE_ID").unwrap_or("").into(),
        }
    }

    /// Whether a worker is installed at all, before a guest is created.
    pub fn check(&self) -> Result<(), Error> {
        if self.path.is_some() {
            return Ok(());
        }
        ["amd64", "arm64"]
            .iter()
            .find_map(|arch| crate::bundle::open(&self.bundle, "linux", arch).ok())
            .map(drop)
            .ok_or_else(|| {
                Error(
                    "pods and containers need the static workers: run make install INSTALL_WORKERS=1, or set EV_POD_WORKER for the server"
                        .into(),
                )
            })
    }

    /// The worker for a guest whose `uname -m` is `machine`.
    pub fn binary(&self, machine: &str) -> Result<Binary, Error> {
        if let Some(path) = &self.path {
            return Ok(Binary {
                sha256: crate::bundle::hash(path)?,
                path: path.clone(),
            });
        }
        let arch = match machine {
            "x86_64" | "amd64" => "amd64",
            "aarch64" | "arm64" => "arm64",
            other => return Err(Error(format!("guests on {other} machines are unsupported"))),
        };
        let artifact =
            crate::bundle::open(&self.bundle, "linux", arch).map_err(|e| Error(e.to_string()))?;
        Ok(Binary {
            path: artifact.path,
            sha256: artifact.sha256,
        })
    }
}
