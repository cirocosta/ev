//! A machine's provider configuration: the connections to model
//! providers, which one each role uses by default, and the login of a
//! connection.
//!
//! The server owns it; a viewer reads it and writes it back with the
//! revision it read, and the server refuses a write over a newer one
//! (`conflict`). Credentials are write-only: no answer carries a key.
//! The calls are [`Hub::provider_settings`](crate::Hub::provider_settings),
//! `put_provider_settings`, `put_provider_defaults` and
//! `set_provider_auth`; this module has their types.

use std::fmt;
use std::sync::Arc;

pub use ev_client::provider_settings::{AuthSource, Config, Defaults, Snapshot};

/// One question or change for a machine's provider configuration.
#[derive(Clone)]
pub enum ProviderRequest {
    /// Read it.
    Read,
    /// Replace the connections and the defaults (a local server's owner).
    Settings {
        /// The revision the caller read.
        revision: String,
        /// The whole configuration.
        config: Config,
    },
    /// Replace only the defaults (any machine).
    Defaults {
        /// The revision the caller read.
        revision: String,
        /// The defaults.
        defaults: Defaults,
    },
    /// Set the login of connection `id`.
    Auth {
        /// The revision the caller read.
        revision: String,
        /// The connection.
        id: String,
        /// How it logs in.
        source: AuthSource,
        /// The key, for [`AuthSource::Key`]; never shown, never kept.
        key: String,
    },
}

// the key must not reach a log
impl fmt::Debug for ProviderRequest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read => out.write_str("Read"),
            Self::Settings { revision, .. } => write!(out, "Settings({revision})"),
            Self::Defaults { revision, .. } => write!(out, "Defaults({revision})"),
            Self::Auth {
                revision,
                id,
                source,
                ..
            } => write!(out, "Auth({revision}, {id}, {source:?}, <key>)"),
        }
    }
}

/// What a machine's server says of its providers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Providers {
    /// The configuration, what is in force and the catalog.
    pub snapshot: Snapshot,
    /// The machine is the one this viewer's server runs on: its
    /// connections and logins can be managed from here.
    pub local: bool,
}

/// Why a call for the providers failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderError {
    /// The server's words or ours.
    pub message: Arc<str>,
    /// The server refused because the configuration changed since the
    /// revision the caller read (`conflict`): the edit is kept and the
    /// reader reloads to try again.
    pub conflict: bool,
    /// The call changes the configuration and failed in a way that can
    /// follow the server's act: the connection broke after the request
    /// left, or the answer could not be read. The change may have been
    /// made; nothing says it was not. The reader reloads to see.
    pub uncertain: bool,
    /// The server's error code (`conflict`, ...), empty when the failure
    /// carries none. A caller that must not show the server's free text
    /// (it could echo a secret) shows this instead.
    pub code: Arc<str>,
}

impl ProviderError {
    /// A failure that is not a conflict and that no write can hide
    /// behind.
    pub fn new(message: &str) -> Self {
        Self {
            message: message.into(),
            conflict: false,
            uncertain: false,
            code: "".into(),
        }
    }

    /// A refusal that carries the server's `code`.
    pub fn coded(message: &str, code: &str) -> Self {
        Self {
            code: code.into(),
            ..Self::new(message)
        }
    }

    /// A failure of a write that may have happened.
    pub fn uncertain(message: &str) -> Self {
        Self {
            message: message.into(),
            conflict: false,
            uncertain: true,
            code: "".into(),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_never_reaches_a_debug_line() {
        let request = ProviderRequest::Auth {
            revision: "r1".into(),
            id: "router".into(),
            source: AuthSource::Key,
            key: "fake-secret-value".into(),
        };
        let line = format!("{request:?} {:?}", request.clone());
        assert!(!line.contains("fake-secret"), "{line}");
        assert!(line.contains("<key>"));
    }
}
