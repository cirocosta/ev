//! Machine-owned provider policy is checked before opening the microphone.
use std::sync::{Arc, atomic::AtomicBool};

use ev_voice::realtime::{Credentials, TokenSource};

use crate::{Error, Result, app::no_words, args::Args, paths::Paths};

struct Auth(ev_provider::dictation::Subscription);

/// The engine the dictation role selects, with its credentials if it has any.
fn engine(paths: &Paths) -> Result<ev_voice::dictate::Engine> {
    let policy = ev_provider::dictation::Policy::new(
        paths.config.clone(),
        paths.codex.clone(),
        std::env::vars().collect(),
    )
    .map_err(|error| Error::Message(error.to_string()))?;
    Ok(match policy.engine() {
        ev_provider::dictation::Engine::Codex => ev_voice::dictate::Engine::Codex {
            auth: Arc::new(Auth(ev_provider::dictation::Subscription::new(policy))),
            endpoint: None,
        },
        ev_provider::dictation::Engine::Apple => {
            // the role is checked again once macOS has answered for speech.
            ev_voice::dictate::Engine::Apple(ev_voice::dictate::Apple::system(move || {
                Ok(policy.check(&AtomicBool::new(false))?)
            }))
        }
    })
}

impl TokenSource for Auth {
    fn credentials(&self, force: bool) -> std::result::Result<Credentials, ev_voice::Error> {
        self.credentials_cancellable(force, &AtomicBool::new(false))
    }

    fn credentials_cancellable(
        &self,
        force: bool,
        cancel: &AtomicBool,
    ) -> std::result::Result<Credentials, ev_voice::Error> {
        let credentials = self.0.credentials(force, cancel)?;
        Ok(Credentials {
            token: credentials.token,
            account_id: credentials.account,
        })
    }
}

pub fn run(input: &[String], paths: &Paths) -> Result<()> {
    // a usage mistake is reported before provider policy or audio work.
    let args = Args::plain(input, &["input"], &["stdio"])?;
    no_words(&args)?;
    let config = ev_voice::dictate::Config {
        input: args.has("input").then(|| args.get("input").into()),
        engine: engine(paths)?,
    };
    ev_voice::dictate::run_stdio(config).map_err(|error| Error::Message(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_provider::config::Store;
    #[test]
    fn disabled_dictation_role_is_rejected_before_opening_capture_or_credentials() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths {
            state: root.path().join("state"),
            config: root.path().join("home"),
            codex: root.path().join("codex"),
            path: None,
        };
        let store = Store::new(
            paths.config.clone(),
            paths.codex.clone(),
            std::collections::BTreeMap::default(),
        );
        let (mut config, revision) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store.save(&revision, config).unwrap();
        let error = engine(&paths).err().expect("disabled role must be refused");
        assert!(error.to_string().contains("disabled"));
        assert!(!paths.codex.exists());
    }
    #[test]
    fn the_apple_role_selects_the_apple_engine_without_login_files() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths {
            state: root.path().join("state"),
            config: root.path().join("home"),
            codex: root.path().join("codex"),
            path: None,
        };
        let store = Store::new(
            paths.config.clone(),
            paths.codex.clone(),
            std::collections::BTreeMap::default(),
        );
        let (mut config, revision) = store.config().unwrap();
        config.connections.push(ev_provider::config::Connection {
            id: "apple".into(),
            name: "Apple Speech".into(),
            adapter: "apple".into(),
            ..Default::default()
        });
        config.defaults.dictation.connection = "apple".into();
        store.save(&revision, config).unwrap();
        assert!(matches!(
            engine(&paths).unwrap(),
            ev_voice::dictate::Engine::Apple(_)
        ));
        assert!(!paths.codex.exists());
    }
    #[test]
    fn cancelled_credential_refresh_does_not_read_login_files() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex_home = root.path().join("absent-codex");
        let policy = ev_provider::dictation::Policy::new(
            home,
            codex_home,
            std::collections::BTreeMap::default(),
        )
        .unwrap();
        let auth = Auth(ev_provider::dictation::Subscription::new(policy));
        let error = auth
            .credentials_cancellable(true, &AtomicBool::new(true))
            .err()
            .expect("cancelled credentials must fail");
        assert_eq!(error.to_string(), "dictation cancelled");
    }
}
