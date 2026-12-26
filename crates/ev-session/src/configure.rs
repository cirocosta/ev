//! Admit and journal changes to a session's model settings.

use crate::{AppendClass, Change, Result, Session, Settings, input, lock};

impl Session {
    pub fn configure(&self, client: &str, change: Change) -> Result<()> {
        self.configure_checked(client, None, |_| Ok(change))
    }
    /// Resolves the change against the current settings under the journal lock.
    /// The resolver must not do I/O or call back into the session.
    pub fn configure_checked(
        &self,
        client: &str,
        expected: Option<&str>,
        resolve: impl FnOnce(&Settings) -> Result<Change>,
    ) -> Result<()> {
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        self.action(&owner, client)?;
        let change = resolve(&owner.state.view.session.settings)?;
        self.append(
            &mut owner,
            "settings",
            "settings",
            serde_json::to_value(change)?,
            AppendClass::Normal,
        )
    }
}
