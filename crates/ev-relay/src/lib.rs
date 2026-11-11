//! Peer-to-peer transport for sharing an ev server: a self-hosted relay as
//! the meeting point and fallback, and a link that names the relay, the
//! server's key and a secret.
mod forward;
mod link;
mod peer;
mod tls;

pub use forward::forward;
pub use link::{Link, parse_relay, relay_url};
pub use peer::{Peer, PeerConnection, PeerStream, RelayHandle, key_id, new_key, serve_relay};
pub use tls::{Identity, PIN};

pub const DEFAULT_LISTEN: &str = "0.0.0.0:7460";

#[cfg(test)]
mod forward_tests;
#[cfg(test)]
mod peer_tests;
