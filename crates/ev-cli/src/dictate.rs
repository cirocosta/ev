//! Machine-owned provider policy is checked before opening the microphone.
use std::sync::{Arc, atomic::AtomicBool};

use ev_provider::{auth::CodexAuth, config::Store};
use ev_voice::realtime::{Credentials, TokenSource};

use crate::{Error, Result, app::no_words, args::Args, paths::Paths};

struct Auth {
    providers: Store,
    connection: ev_protocol::providers::Connection,
    codex: CodexAuth,
}

impl Auth {
    fn new(paths: &Paths) -> Result<Self> {
        let providers = Store::new(
            paths.config.clone(),
            paths.codex.clone(),
            std::env::vars().collect(),
        );
        let (connection, _) = providers
            .resolve("dictation")
            .map_err(|error| Error::Message(error.to_string()))?;
        if connection.adapter != "codex" {
            return Err(Error::Message(
                "dictation requires the configured Codex subscription".into(),
            ));
        }
        providers
            .session_enabled(&connection)
            .map_err(|error| Error::Message(error.to_string()))?;
        Ok(Self {
            providers,
            connection,
            codex: CodexAuth {
                codex_home: paths.codex.clone(),
            },
        })
    }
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
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("dictation cancelled".into());
        }
        let (current, _) = self.providers.resolve("dictation")?;
        if current != self.connection {
            return Err(
                "dictation provider changed; restart dictation to use its new settings".into(),
            );
        }
        self.providers.session_enabled(&self.connection)?;
        let credentials = self.codex.credentials(force, cancel)?;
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
        endpoint: None,
        auth: Arc::new(Auth::new(paths)?),
    };
    ev_voice::dictate::run_stdio(config).map_err(|error| Error::Message(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_dictation_role_is_rejected_before_opening_capture_or_credentials() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths {
            state: root.path().join("state"),
            config: root.path().join("home"),
            codex: root.path().join("codex"),
        };
        let store = Store::new(
            paths.config.clone(),
            paths.codex.clone(),
            std::collections::BTreeMap::default(),
        );
        let (mut config, revision) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store.save(&revision, config).unwrap();
        let error = Auth::new(&paths)
            .err()
            .expect("disabled role must be refused");
        assert!(error.to_string().contains("disabled"));
        assert!(!paths.codex.exists());
    }
    #[test]
    fn cancelled_credential_refresh_does_not_read_login_files() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex_home = root.path().join("absent-codex");
        let providers = Store::new(
            home.clone(),
            codex_home.clone(),
            std::collections::BTreeMap::default(),
        );
        let (connection, _) = providers.resolve("dictation").unwrap();
        let auth = Auth {
            providers,
            connection,
            codex: CodexAuth { codex_home },
        };
        let error = auth
            .credentials_cancellable(true, &AtomicBool::new(true))
            .err()
            .expect("cancelled credentials must fail");
        assert_eq!(error.to_string(), "dictation cancelled");
    }
}
