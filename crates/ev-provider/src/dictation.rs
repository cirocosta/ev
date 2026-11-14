//! Dictation policy shared by frontends, without audio dependencies.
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

/// The transcription engine the dictation role selects. The role's
/// connection adapter names it; which credentials exist never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// Codex subscription transcription, signed in with the Codex CLI login.
    Codex,
    /// On-device Apple speech recognition on macOS; no credentials.
    Apple,
}
impl Engine {
    fn of(adapter: &str) -> Option<Self> {
        match adapter {
            "codex" => Some(Self::Codex),
            "apple" => Some(Self::Apple),
            _ => None,
        }
    }
}

/// The dictation role's connection and engine, rechecked before an engine
/// reads credentials so a disabled or changed role stops a dictation.
pub struct Policy {
    providers: Store,
    connection: Connection,
    engine: Engine,
}
impl Policy {
    /// Resolves policy only. Does not open credentials, network, or hardware.
    pub fn new(
        home: PathBuf,
        codex_home: PathBuf,
        environment: BTreeMap<String, String>,
    ) -> Result<Self, Error> {
        let providers = Store::new(home, codex_home, environment);
        let (connection, _) = providers.resolve("dictation")?;
        let engine = Engine::of(&connection.adapter).ok_or_else(|| {
            Error::Protocol("dictation requires a codex or apple connection".into())
        })?;
        providers.session_enabled(&connection)?;
        Ok(Self {
            providers,
            connection,
            engine,
        })
    }
    pub fn engine(&self) -> Engine {
        self.engine
    }
    /// Fails when cancelled, or when the role is disabled or now names
    /// another connection than the one this policy resolved.
    pub fn check(&self, cancel: &AtomicBool) -> Result<(), Error> {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Protocol("dictation cancelled".into()));
        }
        let (current, _) = self.providers.resolve("dictation")?;
        if current != self.connection {
            return Err(Error::Protocol(
                "dictation provider changed; restart dictation to use its new settings".into(),
            ));
        }
        self.providers.session_enabled(&self.connection)
    }
}

/// The Codex engine's login, read only behind a passing policy check.
pub struct Subscription {
    policy: Policy,
    codex: CodexAuth,
}
impl Subscription {
    pub fn new(policy: Policy) -> Self {
        let codex_home = policy.providers.codex_home().to_owned();
        Self {
            policy,
            codex: CodexAuth { codex_home },
        }
    }
    pub fn credentials(&self, force: bool, cancel: &AtomicBool) -> Result<Credentials, Error> {
        self.policy.check(cancel)?;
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
            Policy::new(home, codex.clone(), BTreeMap::new())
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
        let policy = Policy::new(home.clone(), codex.clone(), BTreeMap::new()).unwrap();
        let subscription = Subscription::new(policy);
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
    #[test]
    fn old_settings_select_the_codex_engine() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent");
        // absent settings use the built-in role.
        let policy = Policy::new(home.clone(), codex.clone(), BTreeMap::new()).unwrap();
        assert_eq!(policy.engine(), Engine::Codex);
        // a file written before the engine existed names only the connection.
        std::fs::create_dir_all(&home).unwrap();
        crate::auth::replace(
            &home.join("providers.json"),
            br#"{"connections":[{"id":"codex","name":"Codex","adapter":"codex"}],
"defaults":{"work":{"connection":"codex","model":"gpt-6.1-terra","effort":"low","enabled":true,"budget":0,"voice":""},
"dictation":{"connection":"codex","model":"","effort":"","enabled":true,"budget":0,"voice":""}}}"#,
        )
        .unwrap();
        let policy = Policy::new(home, codex.clone(), BTreeMap::new()).unwrap();
        assert_eq!(policy.engine(), Engine::Codex);
        assert!(!codex.exists());
    }
    #[test]
    fn the_apple_connection_selects_the_apple_engine_without_login_files() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent");
        let store = Store::new(home.clone(), codex.clone(), BTreeMap::new());
        let (mut config, revision) = store.config().unwrap();
        config.connections.push(Connection {
            id: "apple".into(),
            name: "Apple Speech".into(),
            adapter: "apple".into(),
            ..Connection::default()
        });
        config.defaults.dictation.connection = "apple".into();
        let snapshot = store.save(&revision, config).unwrap();
        let policy = Policy::new(home.clone(), codex.clone(), BTreeMap::new()).unwrap();
        assert_eq!(policy.engine(), Engine::Apple);
        policy.check(&AtomicBool::new(false)).unwrap();
        // the role's checks still apply to an engine without credentials.
        let (mut config, _) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store
            .save(snapshot["revision"].as_str().unwrap(), config)
            .unwrap();
        assert!(
            policy
                .check(&AtomicBool::new(false))
                .unwrap_err()
                .to_string()
                .contains("disabled")
        );
        assert!(
            Policy::new(home, codex.clone(), BTreeMap::new())
                .err()
                .unwrap()
                .to_string()
                .contains("disabled")
        );
        assert!(!codex.exists());
    }
    #[test]
    fn codex_engine_without_a_login_fails_as_before() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent");
        let policy = Policy::new(home, codex, BTreeMap::new()).unwrap();
        assert_eq!(policy.engine(), Engine::Codex);
        assert_eq!(
            Subscription::new(policy)
                .credentials(false, &AtomicBool::new(false))
                .unwrap_err()
                .to_string(),
            "read Codex CLI login; run codex login"
        );
    }
}
