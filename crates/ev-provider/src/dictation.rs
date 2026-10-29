//! Subscription policy shared by dictation frontends, without audio dependencies.
use crate::{
    Error,
    auth::{CodexAuth, Credentials},
    config::Store,
};
use ev_protocol::providers::Connection;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

pub struct Subscription {
    providers: Store,
    connection: Connection,
    codex: CodexAuth,
}
impl Subscription {
    /// Resolves policy only. Does not open credentials, network, or hardware.
    pub fn new(
        home: PathBuf,
        codex_home: PathBuf,
        environment: BTreeMap<String, String>,
    ) -> Result<Self, Error> {
        let providers = Store::new(home, codex_home.clone(), environment);
        let (connection, _) = providers.resolve("dictation")?;
        if connection.adapter != "codex" {
            return Err(Error::Protocol(
                "dictation requires the configured Codex subscription".into(),
            ));
        }
        providers.session_enabled(&connection)?;
        Ok(Self {
            providers,
            connection,
            codex: CodexAuth { codex_home },
        })
    }
    pub fn credentials(&self, force: bool, cancel: &AtomicBool) -> Result<Credentials, Error> {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Protocol("dictation cancelled".into()));
        }
        let (current, _) = self.providers.resolve("dictation")?;
        if current != self.connection {
            return Err(Error::Protocol(
                "dictation provider changed; restart dictation to use its new settings".into(),
            ));
        }
        self.providers.session_enabled(&self.connection)?;
        self.codex.credentials(force, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_policy_is_rejected_without_login_files() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent");
        let store = Store::new(home.clone(), codex.clone(), BTreeMap::new());
        let (mut config, revision) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store.save(&revision, config).unwrap();
        assert!(
            Subscription::new(home, codex.clone(), BTreeMap::new())
                .err()
                .unwrap()
                .to_string()
                .contains("disabled")
        );
        assert!(!codex.exists());
    }
    #[test]
    fn changed_policy_and_cancel_are_checked_before_credentials() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent");
        let subscription = Subscription::new(home.clone(), codex.clone(), BTreeMap::new()).unwrap();
        assert_eq!(
            subscription
                .credentials(true, &AtomicBool::new(true))
                .unwrap_err()
                .to_string(),
            "dictation cancelled"
        );
        let store = Store::new(home, codex.clone(), BTreeMap::new());
        let (mut config, revision) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store.save(&revision, config).unwrap();
        assert!(
            subscription
                .credentials(false, &AtomicBool::new(false))
                .unwrap_err()
                .to_string()
                .contains("disabled")
        );
        assert!(!codex.exists());
    }
}
