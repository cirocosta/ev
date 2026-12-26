//! Verify owned volumes and bridge synchronous Git source acquisition.

use ev_store::project::Provisioner;

use crate::error::dirty_as_conflict;
use crate::{
    Duration, Manager, Path, PathBuf, Result, Session, SessionError, Value, json, lock, text,
};

/// Run a managed-store future from a synchronous caller outside a Tokio runtime.
pub(crate) fn run_project<T>(
    future: impl std::future::Future<Output = ev_store::Result<T>>,
) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(600), future)
            .await
            .map_err(|_| SessionError::unavailable("Git source operation timed out"))?
            .map_err(dirty_as_conflict)
    })
}

impl Manager {
    pub(crate) fn verify_lifecycle_binding(
        &self,
        description: &Value,
        workspace: Option<&Value>,
    ) -> Result<Option<PathBuf>> {
        if description["volume"].is_object() {
            if workspace.is_none_or(|workspace| workspace["ready"].as_bool() != Some(true)) {
                return Err(SessionError::unavailable("the session volume is not ready"));
            }
            self.verify_volume(description)?;
            // verify_volume compares cwd with the volume store's canonical location.
            return Ok(Some(PathBuf::from(text(description, "cwd"))));
        }
        Ok(None)
    }

    pub(crate) fn provisioner(&self) -> Result<Provisioner> {
        Provisioner::new(self.state_directory()?.join("managed")).map_err(dirty_as_conflict)
    }

    pub(crate) fn state_directory(&self) -> Result<&Path> {
        self.config
            .directory
            .parent()
            .ok_or_else(|| SessionError::invalid("sessions directory has no state parent"))
    }
}

impl Session {
    pub fn verify_workspace(&self) -> Result<()> {
        self.verify_named_project()?;
        self.verify_workspace_path().map(|_| ())
    }

    /// Return the verified canonical volume directory, if owned by the session.
    pub(crate) fn verify_workspace_path(&self) -> Result<Option<PathBuf>> {
        let (description, workspace) = {
            let owner = lock(&self.inner);
            if owner.state.archive_volume_cleanup().is_some() {
                return Err(SessionError::conflict(
                    "archived workspace is no longer available",
                ));
            }
            (
                json!({"volume":owner.state.session["volume"],"cwd":owner.state.session["cwd"]}),
                owner.state.workspace.clone(),
            )
        };
        if !description["volume"].is_object() {
            return Ok(None);
        }
        self.manager()?
            .verify_lifecycle_binding(&description, workspace.as_ref())
    }
}
