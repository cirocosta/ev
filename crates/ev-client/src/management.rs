//! Host management operations shared by terminal and desktop clients.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Client, Error, HEAD_TIMEOUT, answer, decode, encode, escape, http};

/// A profile configuration change or an exact-fingerprint trust decision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MCPMutation {
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
}

impl Client {
    /// Records a voice lifecycle event on the session's executing server.
    pub fn record_voice(&self, session: &str, event: &ev_protocol::Voice) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{}/voice", escape(session)), event)
    }

    /// Opens lossless NDJSON replay followed by live frames. The consumer owns
    /// sequence validation and reconnects from its last delivered durable event.
    pub fn event_stream(
        &self,
        session: &str,
        after: u64,
    ) -> Result<Box<dyn std::io::BufRead + Send>, Error> {
        if session.is_empty() || !session.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Error::Invalid("invalid session ID".into()));
        }
        self.stream(&format!("/v1/sessions/{session}/events?after={after}"))
    }

    /// Stops a server reached through its trusted local socket.
    pub fn shutdown(&self) -> Result<(), Error> {
        self.post("/v1/shutdown", &serde_json::json!({}))
    }

    /// Lists redacted MCP configuration and, only when requested, probes it.
    pub fn mcp_list(&self, cwd: &str, connect: bool) -> Result<Value, Error> {
        self.get_json(&format!(
            "/v1/mcp?cwd={}&connect={}",
            escape(cwd),
            if connect { "1" } else { "" }
        ))
    }

    /// Retrieves literal MCP configuration; the server enforces local trust.
    pub fn mcp_show(&self, cwd: &str, name: &str) -> Result<Value, Error> {
        self.get_json(&format!("/v1/mcp/{}?cwd={}", escape(name), escape(cwd)))
    }

    /// Performs one MCP change without retrying an uncertain response.
    pub fn mcp_mutate(&self, cwd: &str, mutation: &MCPMutation) -> Result<(), Error> {
        self.post(&format!("/v1/mcp?cwd={}", escape(cwd)), mutation)
    }

    /// Sends a bounded API extension request with the client's authentication.
    /// Mutations are sent once; callers must not infer failure from a lost reply.
    pub fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Error> {
        if !matches!(method, "GET" | "POST" | "PUT" | "DELETE")
            || !path.starts_with("/v1/")
            || path.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
        {
            return Err(Error::Invalid("invalid API request method or path".into()));
        }
        let bytes = body.map(encode).transpose()?;
        let mut progress = |_| {};
        let request_body = bytes.as_ref().map(|bytes| http::Body {
            content_type: "application/json",
            bytes,
            progress: &mut progress as &mut dyn FnMut(usize),
        });
        let response = http::request(
            self.endpoint(),
            method,
            path,
            self.id(),
            request_body,
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        decode(path, &answer(response, path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    #[test]
    fn saved_remote_sends_bearer_and_client_without_debugging_secret() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let length = request
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap_or(0);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            assert!(request.starts_with("POST /v1/shutdown HTTP/1.1\r\n"));
            let lower = request.to_ascii_lowercase();
            assert!(lower.contains("authorization: bearer private-token\r\n"));
            assert!(lower.contains("x-ev-client: terminal-id\r\n"));
            assert_eq!(body, b"{}");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap();
        });
        let client = Client::remote(&url, "private-token", "terminal-id").unwrap();
        assert!(!format!("{client:?}").contains("private-token"));
        client.shutdown().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn remote_origins_reject_credential_and_header_injection() {
        for url in [
            "https://user:secret@example.com",
            "https://example.com/path",
            "http://example.com/?token=secret",
            "file:///tmp/socket",
        ] {
            let error = Client::remote(url, "", "terminal").unwrap_err().to_string();
            assert!(!error.contains("secret"));
        }
        assert!(
            Client::remote("https://example.com", "secret\r\nInjected: yes", "terminal").is_err()
        );
    }

    #[test]
    fn mcp_mutation_keeps_exact_trust_fingerprint() {
        let mutation = MCPMutation {
            action: "approve".into(),
            name: "tools".into(),
            fingerprint: "sha256:literal".into(),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(mutation).unwrap(),
            serde_json::json!({"action":"approve", "name":"tools", "fingerprint":"sha256:literal"})
        );
    }
}
