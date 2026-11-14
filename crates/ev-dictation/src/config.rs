//! ev's dictation policy and credentials: `~/.ev` config, `~/.codex` login.
use ev_voice::dictate::{Config, Engine};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

/// Codex subscription credentials, behind ev's dictation policy.
struct CodexTokens(ev_provider::dictation::Subscription);

impl ev_voice::realtime::TokenSource for CodexTokens {
    fn credentials(&self, force: bool) -> Result<ev_voice::realtime::Credentials, ev_voice::Error> {
        self.credentials_cancellable(force, &AtomicBool::new(false))
    }

    fn credentials_cancellable(
        &self,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<ev_voice::realtime::Credentials, ev_voice::Error> {
        let credentials = self.0.credentials(force, cancel)?;
        Ok(ev_voice::realtime::Credentials {
            token: credentials.token,
            account_id: credentials.account,
        })
    }
}

/// The configuration a session worker opens its capture and stream with.
pub fn configure() -> Result<Config, ev_voice::Error> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("cannot locate home directory")?;
    let dir_from_env = |key: &str, default: PathBuf| {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map_or(default, PathBuf::from)
    };
    let config = configure_at(
        absolute(dir_from_env("EV_HOME", home.join(".ev")))?,
        absolute(dir_from_env("CODEX_HOME", home.join(".codex")))?,
        // std::env::vars() panics on a non-UTF-8 variable; skip those.
        std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect(),
    )?;
    Ok(Config {
        // a PCM16 mono 24 kHz WAV in place of the microphone, for tests.
        input: std::env::var_os("EV_DICTATION_INPUT").map(PathBuf::from),
        ..config
    })
}

/// A relative `EV_HOME` must not be resolved against a process cwd.
fn absolute(path: PathBuf) -> Result<PathBuf, std::io::Error> {
    std::path::absolute(path)
}

fn configure_at(
    home: PathBuf,
    codex: PathBuf,
    environment: std::collections::BTreeMap<String, String>,
) -> Result<Config, ev_voice::Error> {
    let policy = ev_provider::dictation::Policy::new(home, codex, environment)?;
    let engine = match policy.engine() {
        ev_provider::dictation::Engine::Codex => Engine::Codex {
            auth: Arc::new(CodexTokens(ev_provider::dictation::Subscription::new(
                policy,
            ))),
            endpoint: None,
        },
        ev_provider::dictation::Engine::Apple => {
            // the role is checked again once macOS has answered for speech.
            Engine::Apple(ev_voice::dictate::Apple::system(move || {
                Ok(policy.check(&AtomicBool::new(false))?)
            }))
        }
    };
    Ok(Config {
        input: None,
        engine,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn policy_is_checked_without_opening_credentials_or_capture() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent-codex");
        let store =
            ev_provider::config::Store::new(home.clone(), codex.clone(), BTreeMap::default());
        let (mut config, revision) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store.save(&revision, config).unwrap();
        assert!(
            configure_at(home, codex.clone(), BTreeMap::default())
                .err()
                .unwrap()
                .to_string()
                .contains("disabled")
        );
        assert!(!codex.exists());
    }

    #[test]
    fn default_settings_select_the_codex_engine() {
        let root = tempfile::tempdir().unwrap();
        let codex = root.path().join("absent-codex");
        let config =
            configure_at(root.path().join("home"), codex.clone(), BTreeMap::default()).unwrap();
        assert!(matches!(
            config.engine,
            Engine::Codex { endpoint: None, .. }
        ));
        assert!(!codex.exists());
    }

    #[test]
    fn the_apple_role_selects_the_apple_engine_without_credentials() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent-codex");
        let store =
            ev_provider::config::Store::new(home.clone(), codex.clone(), BTreeMap::default());
        let (mut config, revision) = store.config().unwrap();
        config.connections.push(ev_provider::config::Connection {
            id: "apple".into(),
            name: "Apple Speech".into(),
            adapter: "apple".into(),
            ..Default::default()
        });
        config.defaults.dictation.connection = "apple".into();
        store.save(&revision, config).unwrap();
        let config = configure_at(home, codex.clone(), BTreeMap::default()).unwrap();
        assert!(matches!(config.engine, Engine::Apple(_)));
        assert!(!codex.exists());
    }

    #[test]
    fn a_relative_home_is_made_absolute() {
        let path = absolute(PathBuf::from(".ev")).unwrap();
        assert!(path.is_absolute(), "{path:?}");
    }
}
