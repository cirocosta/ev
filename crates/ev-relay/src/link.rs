//! The link two people share: where to meet, and what to trust.
use std::fmt;

use data_encoding::{BASE32_NOPAD, HEXLOWER};
use sha2::{Digest, Sha256};

const PREFIX: &str = "evr1:";
const PEER_PREFIX: &str = "evp1:";

/// Everything the other machine needs to join. Whoever holds the link can
/// join, so it is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    /// The server's public key for a peer link: the key authenticates the
    /// server, so `fingerprint` is empty and `relay` is the relay to meet at.
    pub peer: Option<[u8; 32]>,
    /// An `http://` or `https://` URL.
    pub relay: String,
    pub secret: [u8; 16],
    /// Lowercase hex of the first 16 bytes of the certificate's SHA-256.
    pub fingerprint: String,
    /// 32 lowercase hex characters.
    pub session: Option<String>,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("peer", &self.peer.map(|id| HEXLOWER.encode(&id)))
            .field("relay", &self.relay)
            .field("secret", &"<redacted>")
            .field("fingerprint", &self.fingerprint)
            .field("session", &self.session)
            .finish()
    }
}

fn hex_of(len: usize, s: &str) -> Option<Vec<u8>> {
    HEXLOWER
        .decode(s.as_bytes())
        .ok()
        .filter(|b| b.len() == len)
}

fn derive(label: &str, secret: &[u8; 16]) -> String {
    HEXLOWER.encode(
        &Sha256::new()
            .chain_update(label)
            .chain_update(secret)
            .finalize(),
    )
}

impl Link {
    /// A link with a fresh secret.
    pub fn new(
        relay: &str,
        fingerprint: &str,
        session: Option<&str>,
    ) -> Result<Self, &'static str> {
        let mut secret = [0; 16];
        getrandom::fill(&mut secret).expect("the system has randomness");
        let link = Self {
            peer: None,
            relay: relay.to_owned(),
            secret,
            fingerprint: fingerprint.to_owned(),
            session: session.map(str::to_owned),
        };
        link.check()?;
        Ok(link)
    }

    /// A link to the server under public key `peer`, with a fresh secret.
    pub fn new_peer(
        relay: &str,
        peer: [u8; 32],
        session: Option<&str>,
    ) -> Result<Self, &'static str> {
        let mut secret = [0; 16];
        getrandom::fill(&mut secret).expect("the system has randomness");
        let link = Self {
            peer: Some(peer),
            relay: relay.to_owned(),
            secret,
            fingerprint: String::new(),
            session: session.map(str::to_owned),
        };
        link.check()?;
        Ok(link)
    }

    /// Whether the fields are ones `new` would accept.
    pub fn check(&self) -> Result<(), &'static str> {
        let session = match &self.session {
            Some(s) if hex_of(16, s).is_none() => Err("session is not 32 hex characters"),
            _ => Ok(()),
        };
        if !(self.relay.starts_with("http://") || self.relay.starts_with("https://")) {
            return Err("relay is not an http or https url");
        }
        if self.peer.is_none() && hex_of(16, &self.fingerprint).is_none() {
            return Err("fingerprint is not 32 hex characters");
        }
        session
    }

    /// The relay rendezvous name. It is a hash, so the relay learns nothing
    /// of the secret.
    #[must_use]
    pub fn key(&self) -> String {
        derive("ev relay key", &self.secret)[..32].to_owned()
    }

    /// The bearer token the client presents inside the tunnel.
    #[must_use]
    pub fn token(&self) -> String {
        derive("ev relay token", &self.secret)
    }

    pub fn parse(link: &str) -> Result<Self, &'static str> {
        let link = link.trim();
        let (body, peer) = match link.strip_prefix(PEER_PREFIX) {
            Some(body) => (body, true),
            None => (link.strip_prefix(PREFIX).ok_or("not an ev link")?, false),
        };
        let bytes = BASE32_NOPAD
            .decode(body.to_ascii_uppercase().as_bytes())
            .map_err(|_| "link is damaged")?;
        // version, secret, fingerprint, session length, session, relay.
        let [1, rest @ ..] = &bytes[..] else {
            return Err("link is from another version");
        };
        let (secret, rest) = rest.split_first_chunk::<16>().ok_or("link is damaged")?;
        // a peer link has the server's 32-byte key in the fingerprint's place.
        let (fingerprint, rest) = if peer {
            let (id, rest) = rest.split_first_chunk::<32>().ok_or("link is damaged")?;
            (id.as_slice(), rest)
        } else {
            let (f, rest) = rest.split_first_chunk::<16>().ok_or("link is damaged")?;
            (f.as_slice(), rest)
        };
        let (&n, rest) = rest.split_first().ok_or("link is damaged")?;
        if n != 0 && n != 16 || rest.len() < n.into() {
            return Err("link is damaged");
        }
        let (session, relay) = rest.split_at(n.into());
        let relay = String::from_utf8(relay.to_vec()).map_err(|_| "link is damaged")?;
        let link = Self {
            peer: peer.then(|| fingerprint.try_into().expect("32 bytes")),
            relay,
            secret: *secret,
            fingerprint: if peer {
                String::new()
            } else {
                HEXLOWER.encode(fingerprint)
            },
            session: (n != 0).then(|| HEXLOWER.encode(session)),
        };
        link.check()?;
        Ok(link)
    }
}

impl fmt::Display for Link {
    /// The shareable text, secret included. A link whose fields `new` would
    /// refuse does not format.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fingerprint = match self.peer {
            Some(id) => id.to_vec(),
            None => hex_of(16, &self.fingerprint).ok_or(fmt::Error)?,
        };
        let session = match &self.session {
            Some(s) => hex_of(16, s).ok_or(fmt::Error)?,
            None => Vec::new(),
        };
        let mut bytes = vec![1];
        bytes.extend(self.secret);
        bytes.extend(fingerprint);
        bytes.push(if session.is_empty() { 0 } else { 16 });
        bytes.extend(session);
        bytes.extend(self.relay.as_bytes());
        write!(
            f,
            "{}{}",
            if self.peer.is_some() {
                PEER_PREFIX
            } else {
                PREFIX
            },
            BASE32_NOPAD.encode(&bytes).to_ascii_lowercase()
        )
    }
}
