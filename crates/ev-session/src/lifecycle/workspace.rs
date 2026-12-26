//! Verify workspace bindings and bridge synchronous managed-store operations.

use ev_store::project::{Provisioner, WorkspaceIntent};

use crate::error::dirty_as_conflict;
use crate::{
    Duration, Manager, Path, PathBuf, Result, Session, SessionError, Value, fs, json, lock, text,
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
            .map_err(|_| SessionError::unavailable("managed workspace operation timed out"))?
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
        if description["workspace"].is_object() {
            let intent: WorkspaceIntent = serde_json::from_value(description["workspace"].clone())?;
            let workspace = workspace
                .filter(|workspace| workspace["ready"].as_bool() == Some(true))
                .ok_or_else(|| SessionError::unavailable("managed workspace is not ready"))?;
            self.verifier()?
                .verify(&intent, text(workspace, "recipe_key"))
                .map_err(dirty_as_conflict)?;
            return Ok(Some(PathBuf::from(intent.path)));
        }
        if description["discovery"].is_object() {
            let discovery = &description["discovery"];
            let owner = self.capture_lifecycle_state(text(discovery, "owner"))?;
            let intent: WorkspaceIntent =
                serde_json::from_value(owner.session["workspace"].clone())?;
            let root = text(discovery, "root");
            if intent.path != root
                || intent.repository != text(discovery, "repository")
                || !owner.workspace_ready()
            {
                return Err(SessionError::invalid(
                    "managed discovery does not match its recorded owner",
                ));
            }
            self.verifier()?
                .verify(&intent, owner.recipe_key())
                .map_err(dirty_as_conflict)?;
            let cwd = fs::canonicalize(text(description, "cwd"))?;
            // the verifier checked the recorded root against its own canonical
            // store path; resolving it again could bless a substituted symlink.
            if !cwd.starts_with(root) {
                return Err(SessionError::invalid(
                    "session directory escapes its managed workspace",
                ));
            }
            return Ok(Some(cwd));
        }
        Ok(None)
    }

    pub(crate) fn provisioner(&self) -> Result<Provisioner> {
        Provisioner::new(self.state_directory()?.join("managed")).map_err(dirty_as_conflict)
    }

    /// The managed root for verification; unlike [`Self::provisioner`] it
    /// creates and syncs nothing, so each tool call can afford it.
    fn verifier(&self) -> Result<Provisioner> {
        Provisioner::existing(self.state_directory()?.join("managed")).map_err(dirty_as_conflict)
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

    /// Return the canonical path admitted by lifecycle verification, if managed.
    pub(crate) fn verify_workspace_path(&self) -> Result<Option<PathBuf>> {
        let (description, workspace) = {
            let owner = lock(&self.inner);
            (
                json!({"workspace":owner.state.session["workspace"],"volume":owner.state.session["volume"],"discovery":owner.state.session["discovery"],"cwd":owner.state.session["cwd"]}),
                owner.state.workspace.clone(),
            )
        };
        if !description["workspace"].is_object()
            && !description["volume"].is_object()
            && !description["discovery"].is_object()
        {
            return Ok(None);
        }
        self.manager()?
            .verify_lifecycle_binding(&description, workspace.as_ref())
    }
}
