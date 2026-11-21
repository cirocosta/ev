//! Real Manager, one approved fixture, and a separately authorized guest path.
pub use ev_session::{Attached, Manager};
#[path = "support/guest_share/mod.rs"]
mod guest_share;
mod tests {
    use ev_protocol::model::Message;
    use ev_session::{Config, Input, Manager, RuntimeFactory, Session, Settings, new_id};
    use serde_json::Value;
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, Mutex, atomic::AtomicBool},
        time::{Duration, Instant},
    };

    #[derive(Clone)]
    struct Script(Arc<Mutex<std::collections::VecDeque<Message>>>);
    impl Script {
        fn new(messages: Vec<Message>) -> Self {
            Self(Arc::new(Mutex::new(messages.into())))
        }
    }
    impl ev_provider::Provider for Script {
        fn model(&self) -> &'static str {
            "test-model"
        }
        fn complete(
            &self,
            _: &ev_provider::Request,
            _: &AtomicBool,
            _: &mut dyn FnMut(ev_provider::Progress),
        ) -> Result<ev_provider::Response, ev_provider::Error> {
            Ok(ev_provider::Response {
                message: self
                    .0
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| Message {
                        role: "assistant".into(),
                        text: "private fixture reply".into(),
                        ..Default::default()
                    }),
                usage: Default::default(),
                stats: Default::default(),
            })
        }
    }
    impl RuntimeFactory for Script {
        fn provider(
            &self,
            _: &Settings,
        ) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
            Ok(Box::new(self.clone()))
        }
    }
    fn fixture(script: &Script) -> (PathBuf, Manager, Arc<Session>) {
        let root = std::env::temp_dir().join(format!("ev-share-capture-test-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    model: "test-model".into(),
                    permissions: "ask".into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        (root, manager, session)
    }
    fn private_config(directory: PathBuf) -> Config {
        let root = directory.parent().unwrap().to_path_buf();
        let mut config = Config::new(directory);
        config.config_directory = root.join("home");
        config.user_home = root;
        config
    }
    fn wait(mut ready: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(
                Instant::now() < until,
                "session didn't reach expected state"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn input(text: &str) -> Input {
        Input {
            id: new_id(),
            text: text.into(),
            mode: "steer".into(),
            ..Default::default()
        }
    }
    fn done(session: &Session) {
        let until = Instant::now() + Duration::from_secs(5);
        while !(session.info()["status"] == "idle"
            && session.events().iter().any(|e| e["type"] == "turn.end"))
        {
            assert!(Instant::now() < until, "turn never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    mod combined {
        include!("support/combined.rs");
    }

    mod guest_share {
        include!("support/owner_cut.rs");
    }
}
