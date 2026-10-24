//! Passive session projections and peer mail on another server. These calls
//! never load, claim, or wake the target session.
use crate::{Client, Error};
use ev_protocol::peer::{Mail, MailReceipt, PeerList, PeerPage, valid_session};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;

/// The capability a server advertises for these routes.
pub const PEERS_CAPABILITY: &str = "session-peers";

impl Client {
    /// Session summaries in stable ID order, starting at listing offset `after`.
    pub fn peers(&self, after: u64, limit: usize, timeout: Duration) -> Result<PeerList, Error> {
        let path = format!("/v1/peers?after={after}&limit={limit}");
        typed(&path, self.child_json("GET", &path, None, timeout)?)
    }
    /// One session's summary and public records after `after`; `limit` 0
    /// returns the summary with its delegation edges only.
    pub fn peer(
        &self,
        session: &str,
        after: u64,
        limit: usize,
        timeout: Duration,
    ) -> Result<PeerPage, Error> {
        let path = peer_path(session, &format!("?after={after}&limit={limit}"))?;
        typed(&path, self.child_json("GET", &path, None, timeout)?)
    }
    /// Delivers one recipient's mail. A lost response does not prove failure;
    /// retrying the same envelope returns the original receipt.
    pub fn send_mail(&self, mail: &Mail, timeout: Duration) -> Result<MailReceipt, Error> {
        let path = peer_path(&mail.to.session, "/mail")?;
        let body = serde_json::to_value(mail).map_err(|e| Error::Decode(e.to_string()))?;
        typed(&path, self.child_json("POST", &path, Some(&body), timeout)?)
    }
}

fn peer_path(session: &str, suffix: &str) -> Result<String, Error> {
    if !valid_session(session) {
        return Err(Error::Invalid(
            "peer session needs 32 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(format!("/v1/peers/{session}{suffix}"))
}

fn typed<T: DeserializeOwned>(path: &str, value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|e| Error::Decode(format!("{path}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn mail_posts_the_envelope_and_decodes_a_receipt_from_a_newer_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let head = String::from_utf8(request).unwrap();
            let length: usize = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|n| n.trim().parse().unwrap())
                })
                .unwrap();
            let mut body = vec![0; length];
            socket.read_exact(&mut body).unwrap();
            let sent: Mail = serde_json::from_slice(&body).unwrap();
            assert_eq!(sent.to.session, "a".repeat(32));
            let body = br#"{"id":"m","duplicate":true,"future":1}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            socket.write_all(body).unwrap();
            head
        });
        let client = Client::from_url(&address, "sender").unwrap();
        let mail = Mail {
            to: ev_protocol::peer::PeerAddress {
                machine: String::new(),
                session: "a".repeat(32),
            },
            ..Mail::default()
        };
        let receipt = client.send_mail(&mail, Duration::from_secs(2)).unwrap();
        assert_eq!(receipt.id, "m");
        assert!(receipt.duplicate);
        let head = server.join().unwrap();
        assert!(head.starts_with(&format!("POST /v1/peers/{}/mail ", "a".repeat(32))));
        assert!(client.peer("nope", 0, 1, Duration::from_secs(1)).is_err());
    }
}
