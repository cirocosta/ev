//! The link two people share: where to meet, whom to reach, and the secret.
use std::fmt;

use data_encoding::{BASE32_NOPAD, HEXLOWER};
use sha2::{Digest, Sha256};

use crate::tls::PIN;

const PREFIX: &str = "ev1:";

/// Splits `https://HOST:PORT#PIN` into `HOST:PORT` and the pin.
pub fn parse_relay(url: &str) -> Result<(String, [u8; PIN]), &'static str> {
    let rest = url
        .strip_prefix("https://")
        .ok_or("relay must be https://HOST:PORT#PIN")?;
    let (host, pin) = rest
        .split_once('#')
        .ok_or("relay needs its pin: https://HOST:PORT#PIN")?;
    let pin = HEXLOWER
        .decode(pin.as_bytes())
        .ok()
        .and_then(|pin| <[u8; PIN]>::try_from(pin).ok())
        .ok_or("relay pin is not 16 lowercase hex characters")?;
    check_host(host)?;
    Ok((host.to_owned(), pin))
}

/// The `https://HOST:PORT#PIN` that `parse_relay` reads.
#[must_use]
pub fn relay_url(host: &str, pin: &[u8; PIN]) -> String {
    format!("https://{host}#{}", HEXLOWER.encode(pin))
}

fn check_host(host: &str) -> Result<(), &'static str> {
    let (name, port) = host.rsplit_once(':').ok_or("relay needs a port")?;
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
    if name.is_empty() || !name.chars().all(plain) || port.parse::<u16>().is_err() {
        return Err("relay must be https://HOST:PORT#PIN, with no path or query");
    }
    Ok(())
}

fn session_bytes(session: &str) -> Option<[u8; 16]> {
    HEXLOWER
        .decode(session.as_bytes())
        .ok()
        .and_then(|b| b.try_into().ok())
}

/// Everything the other machine needs to join. Whoever holds the link can
/// join, so it is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    /// `HOST:PORT`; the relay always speaks https.
    pub relay: String,
    pub pin: [u8; PIN],
    /// The server's endpoint id: its public key.
    pub id: [u8; 32],
    pub secret: [u8; 16],
    /// 32 lowercase hex characters.
    pub session: Option<String>,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("relay", &self.relay)
            .field("pin", &HEXLOWER.encode(&self.pin))
            .field("id", &HEXLOWER.encode(&self.id))
            .field("secret", &"<redacted>")
            .field("session", &self.session)
            .finish()
    }
}

impl Link {
    /// A link with a fresh secret, to the server `id` behind `relay`, a
    /// `https://HOST:PORT#PIN` url.
    pub fn new(relay: &str, id: [u8; 32], session: Option<&str>) -> Result<Self, &'static str> {
        let (relay, pin) = parse_relay(relay)?;
        let mut secret = [0; 16];
        getrandom::fill(&mut secret).expect("the system has randomness");
        let link = Self {
            relay,
            pin,
            id,
            secret,
            session: session.map(str::to_owned),
        };
        link.check()?;
        Ok(link)
    }

    /// Whether the fields are ones `new` would accept.
    pub fn check(&self) -> Result<(), &'static str> {
        check_host(&self.relay)?;
        match &self.session {
            Some(s) if session_bytes(s).is_none() => Err("session is not 32 hex characters"),
            _ => Ok(()),
        }
    }

    /// The relay as `parse_relay` reads it.
    #[must_use]
    pub fn relay_url(&self) -> String {
        relay_url(&self.relay, &self.pin)
    }

    /// The bearer token the client presents to the server.
    #[must_use]
    pub fn token(&self) -> String {
        HEXLOWER.encode(
            &Sha256::new()
                .chain_update("ev relay token")
                .chain_update(self.secret)
                .finalize(),
        )
    }

    pub fn parse(link: &str) -> Result<Self, &'static str> {
        let body = link.trim().strip_prefix(PREFIX).ok_or("not an ev link")?;
        let bytes = BASE32_NOPAD
            .decode(body.to_ascii_uppercase().as_bytes())
            .map_err(|_| "link is damaged")?;
        // version, secret, id, pin, session length, session, relay.
        let [1, rest @ ..] = &bytes[..] else {
            return Err("link is from another version");
        };
        let damaged = "link is damaged";
        let (secret, rest) = rest.split_first_chunk::<16>().ok_or(damaged)?;
        let (id, rest) = rest.split_first_chunk::<32>().ok_or(damaged)?;
        let (pin, rest) = rest.split_first_chunk::<PIN>().ok_or(damaged)?;
        let (&n, rest) = rest.split_first().ok_or(damaged)?;
        if n != 0 && n != 16 || rest.len() < n.into() {
            return Err(damaged);
        }
        let (session, relay) = rest.split_at(n.into());
        let link = Self {
            relay: String::from_utf8(relay.to_vec()).map_err(|_| damaged)?,
            pin: *pin,
            id: *id,
            secret: *secret,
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
        self.check().map_err(|_| fmt::Error)?;
        let mut bytes = vec![1];
        bytes.extend(self.secret);
        bytes.extend(self.id);
        bytes.extend(self.pin);
        match self.session.as_deref().and_then(session_bytes) {
            Some(session) => {
                bytes.push(16);
                bytes.extend(session);
            }
            None => bytes.push(0),
        }
        bytes.extend(self.relay.as_bytes());
        write!(
            f,
            "{PREFIX}{}",
            BASE32_NOPAD.encode(&bytes).to_ascii_lowercase()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://203.0.113.5:7460#0123456789abcdef";

    #[test]
    fn links_round_trip() {
        for session in [None, Some("0123456789abcdef0123456789abcdef")] {
            let link = Link::new(URL, [7; 32], session).unwrap();
            let text = link.to_string();
            assert!(text.starts_with("ev1:"));
            assert_eq!(Link::parse(&text).unwrap(), link);
            assert_eq!(link.relay_url(), URL);
            assert_eq!(link.token().len(), 64);
            let debug = format!("{link:?}");
            assert!(!debug.contains(&text[4..]) && debug.contains("<redacted>"));
            eprintln!("link, session {}: {} chars", session.is_some(), text.len());
        }
    }

    #[test]
    fn damaged_links_are_rejected() {
        let text = Link::new("https://r:1#0123456789abcdef", [7; 32], None)
            .unwrap()
            .to_string();
        for cut in 4..text.len() - 1 {
            // a shorter link is either damaged or a link with a shorter relay.
            if let Ok(link) = Link::parse(&text[..cut]) {
                assert!(link.relay.len() < "r:1".len());
            }
        }
        assert!(Link::parse("ev1:").is_err());
        assert!(Link::parse(&text.replace("ev1", "evx")).is_err());
        assert!(Link::parse(&format!("{text}!")).is_err());
    }

    #[test]
    fn relay_urls_name_https_a_port_and_a_pin() {
        assert_eq!(parse_relay(URL).unwrap().0, "203.0.113.5:7460");
        assert!(parse_relay("https://[::1]:7460#0123456789abcdef").is_ok());
        for bad in [
            "http://203.0.113.5:7460#0123456789abcdef",
            "https://203.0.113.5:7460",
            "https://203.0.113.5:7460#",
            "https://203.0.113.5:7460#0123456789abcde",
            "https://203.0.113.5:7460#0123456789ABCDEF",
            "https://203.0.113.5#0123456789abcdef",
            "https://203.0.113.5:7460/x#0123456789abcdef",
            "https://203.0.113.5:7460?x#0123456789abcdef",
            "https://:7460#0123456789abcdef",
            "203.0.113.5:7460#0123456789abcdef",
        ] {
            assert!(parse_relay(bad).is_err(), "{bad}");
        }
    }
}
