//! Bounded outbound operations for a server supervising child sessions.
use crate::{Client, Error, answer, decode, encode, http, refusal};
use ev_protocol::{Decision, Input};
use serde_json::Value;
use std::{
    io::{BufRead, Read},
    time::{Duration, Instant},
};

const REPLAY_LIMIT: usize = 64 << 20;
const EVENT_LIMIT: u64 = 8 << 20;
impl Client {
    pub fn child_models(&self, timeout: Duration) -> Result<Value, Error> {
        self.child_json("GET", "/v1/models", None, timeout)
    }
    pub fn create_child(&self, description: &Value, timeout: Duration) -> Result<Value, Error> {
        self.child_json("POST", "/v1/sessions", Some(description), timeout)
    }
    pub fn child_claim(&self, session: &str, timeout: Duration) -> Result<(), Error> {
        self.child_json(
            "POST",
            &child_path(session, "claim")?,
            Some(&serde_json::json!({})),
            timeout,
        )
        .map(drop)
    }
    pub fn child_submit(
        &self,
        session: &str,
        input: &Input,
        timeout: Duration,
    ) -> Result<(), Error> {
        let body = serde_json::to_value(input).map_err(|e| Error::Decode(e.to_string()))?;
        self.child_json("POST", &child_path(session, "input")?, Some(&body), timeout)
            .map(drop)
    }
    pub fn child_decide(
        &self,
        session: &str,
        decision: &Decision,
        timeout: Duration,
    ) -> Result<(), Error> {
        let body = serde_json::to_value(decision).map_err(|e| Error::Decode(e.to_string()))?;
        self.child_json(
            "POST",
            &child_path(session, "decide")?,
            Some(&body),
            timeout,
        )
        .map(drop)
    }
    pub fn child_interrupt(
        &self,
        session: &str,
        turn: &str,
        timeout: Duration,
    ) -> Result<(), Error> {
        self.child_json(
            "POST",
            &child_path(session, "interrupt")?,
            Some(&serde_json::json!({"turn":turn})),
            timeout,
        )
        .map(drop)
    }
    /// Reads exactly the missed durable events and the replay-ending live frame.
    /// Dropping this response does not stop the remote session.
    pub fn child_events(
        &self,
        session: &str,
        after: u64,
        timeout: Duration,
    ) -> Result<Vec<Value>, Error> {
        let started = Instant::now();
        let mut cursor = after;
        let mut collected = Vec::new();
        let mut bytes = 0;
        loop {
            let remaining = timeout
                .checked_sub(started.elapsed())
                .ok_or_else(|| Error::Decode("child replay has not reached live state".into()))?;
            let (events, complete) = self.child_event_batch(session, cursor, remaining)?;
            for event in events {
                cursor = cursor.max(event["seq"].as_u64().unwrap_or_default());
                bytes += event.to_string().len();
                if bytes > REPLAY_LIMIT {
                    return Err(Error::Decode("child replay exceeds its byte limit".into()));
                }
                collected.push(event);
            }
            if complete {
                return Ok(collected);
            }
        }
    }
    /// Returns complete durable frames even when a deadline interrupts replay.
    /// A caller must reach the live boundary before acting on transient state.
    pub fn child_event_batch(
        &self,
        session: &str,
        after: u64,
        timeout: Duration,
    ) -> Result<(Vec<Value>, bool), Error> {
        let path = format!("{}?after={after}", child_path(session, "events")?);
        let response = http::request_with_deadline(
            &self.endpoint,
            "GET",
            &path,
            &self.id,
            None,
            (timeout, timeout),
            Some(timeout),
        )?;
        if response.status != 200 {
            let mut bytes = Vec::new();
            response.body.take(64 << 10).read_to_end(&mut bytes)?;
            return Err(refusal(response.status, &bytes));
        }
        let mut reader = response.body;
        let mut events = Vec::new();
        let mut bytes = 0;
        loop {
            let mut line = Vec::new();
            let count = match reader
                .by_ref()
                .take(EVENT_LIMIT + 1)
                .read_until(b'\n', &mut line)
            {
                Ok(count) => count,
                Err(_) if !events.is_empty() => return Ok((events, false)),
                Err(error) => return Err(error.into()),
            };
            bytes += count;
            if count == 0 {
                if !events.is_empty() {
                    return Ok((events, false));
                }
                return Err(Error::Decode(
                    "child event stream ended before live state".into(),
                ));
            }
            if count as u64 > EVENT_LIMIT || bytes > REPLAY_LIMIT {
                return Err(Error::Decode("child replay exceeds its byte limit".into()));
            }
            if !line.ends_with(b"\n") {
                return if events.is_empty() {
                    Err(Error::Decode("child replay ended inside a frame".into()))
                } else {
                    Ok((events, false))
                };
            }
            if line.trim_ascii().is_empty() {
                continue;
            }
            let event: Value = serde_json::from_slice(&line)
                .map_err(|e| Error::Decode(format!("invalid child event: {e}")))?;
            let done = event["type"] == "live";
            events.push(event);
            if done {
                return Ok((events, true));
            }
            if events.len() >= 256 || bytes >= REPLAY_LIMIT / 2 {
                return Ok((events, false));
            }
        }
    }
    pub(crate) fn child_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let bytes = body.map(encode).transpose()?;
        let mut progress = |_| {};
        let body = bytes.as_deref().map(|bytes| http::Body {
            content_type: "application/json",
            source: http::Source::Bytes(bytes),
            progress: &mut progress as &mut dyn FnMut(usize),
        });
        let response = http::request_with_deadline(
            &self.endpoint,
            method,
            path,
            &self.id,
            body,
            (timeout, timeout),
            Some(timeout),
        )?;
        decode(path, &answer(response, path)?)
    }
}
fn child_path(session: &str, action: &str) -> Result<String, Error> {
    if session.len() != 32
        || !session
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::Invalid(
            "child session needs 32 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(format!("/v1/sessions/{session}/{action}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener};
    #[test]
    fn child_replay_stops_at_live_without_waiting_for_remote_disconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let id = "a".repeat(32);
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut byte = [0];
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            let frames=b"{\"seq\":1,\"type\":\"session\",\"session\":{}}\n{\"type\":\"live\",\"live\":{}}\n";
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                frames.len() + 1
            )
            .unwrap();
            socket.write_all(frames).unwrap();
            let mut byte = [0];
            socket
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            assert_eq!(socket.read(&mut byte).unwrap(), 0);
        });
        let client = Client::from_url(&address, "parent").unwrap();
        let frames = client.child_events(&id, 0, Duration::from_secs(1)).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1]["type"], "live");
        server.join().unwrap();
    }
    #[test]
    fn child_replay_requires_live_within_total_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let id = "b".repeat(32);
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut byte = [0];
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n")
                .unwrap();
            std::thread::sleep(Duration::from_millis(150));
        });
        let client = Client::from_url(&address, "parent").unwrap();
        let started = std::time::Instant::now();
        assert!(
            client
                .child_events(&id, 0, Duration::from_millis(30))
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_millis(120));
        server.join().unwrap();
    }
    #[test]
    fn replay_deadline_preserves_only_complete_durable_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut header = Vec::new();
            let mut byte = [0];
            while !header.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{\"seq\":1,\"type\":\"session\",\"session\":{}}\n{\"seq\":2").unwrap();
            std::thread::sleep(Duration::from_millis(100));
        });
        let client = Client::from_url(&address, "parent").unwrap();
        let (events, complete) = client
            .child_event_batch(&"a".repeat(32), 0, Duration::from_millis(30))
            .unwrap();
        assert!(!complete);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["seq"], 1);
        server.join().unwrap();
    }
}
