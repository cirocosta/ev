//! What each machine's server starts a session with when the request
//! names nothing: the `defaults` of its `/v1/info`, as one shared
//! snapshot.
//!
//! Contract: [`Hub::ask_server_defaults`](crate::Hub::ask_server_defaults)
//! asks a machine's server and folds the answer into [`ServerDefaults`],
//! which [`Hub::server_defaults`](crate::Hub::server_defaults) publishes.
//! A machine that fails keeps what it last answered with, and the
//! failure is kept beside it until the next answer. Nothing is asked
//! until a reader asks, so a hub nobody asks costs nothing.

use std::sync::Arc;

use ev_protocol::Settings;

/// The defaults of the machines that answered, by name.
#[derive(Debug, Clone, Default)]
pub struct ServerDefaults {
    known: Arc<[(Arc<str>, Settings)]>,
    failed: Arc<[(Arc<str>, Arc<str>)]>,
}

impl ServerDefaults {
    /// What `machine`'s server starts a session with, once it answered.
    pub fn of(&self, machine: &str) -> Option<&Settings> {
        self.known
            .iter()
            .find(|(m, _)| **m == *machine)
            .map(|(_, s)| s)
    }

    /// Why the last ask of `machine` failed, when it did.
    pub fn failure(&self, machine: &str) -> Option<&str> {
        self.failed
            .iter()
            .find(|(m, _)| **m == *machine)
            .map(|(_, why)| &**why)
    }

    /// The snapshot with `machine`'s answer folded in.
    pub(crate) fn with(&self, machine: &Arc<str>, answer: Result<Settings, Arc<str>>) -> Self {
        let mut known: Vec<_> = self.known.to_vec();
        let mut failed: Vec<_> = self
            .failed
            .iter()
            .filter(|(m, _)| m != machine)
            .cloned()
            .collect();
        match answer {
            Ok(settings) => {
                known.retain(|(m, _)| m != machine);
                known.push((Arc::clone(machine), settings));
            }
            Err(why) => failed.push((Arc::clone(machine), why)),
        }
        Self {
            known: known.into(),
            failed: failed.into(),
        }
    }
}
