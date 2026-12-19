//! Host management operations shared by terminal and desktop clients.
use serde_json::Value;

use ev_protocol::command::{self, Command};

use crate::{Client, Error, HEAD_TIMEOUT, answer, commands, decode, encode, escape, http};

impl Client {
    /// Records one voice event with a total deadline. An uncertain response is
    /// returned to the owner; the mutation is never replayed here.
    pub fn record_voice_with_timeout(
        &self,
        session: &str,
        event: &command::VoiceEvent,
        timeout: std::time::Duration,
    ) -> Result<(), Error> {
        self.command_within(session, &Command::Voice(event.clone()), timeout)
    }

    /// Submits one stable input identity with a total deadline and no automatic
    /// retry. The caller must settle uncertainty before advancing its own log.
    pub fn submit_with_timeout(
        &self,
        session: &str,
        input: &ev_protocol::Input,
        timeout: std::time::Duration,
    ) -> Result<(), Error> {
        self.command_within(session, &Command::Input(input.into()), timeout)
    }

    /// Admit voice input with at most one write. If the response was lost,
    /// check for that input on the same owner without replaying the POST.
    pub fn submit_voice_with_receipt(
        &self,
        session: &str,
        input: &ev_protocol::Input,
        incarnation: Option<&str>,
        timeout: std::time::Duration,
    ) -> Result<(), crate::SubmitError> {
        let error = match self.submit_once_with_timeout(session, input, incarnation, timeout) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let uncertain = error.write_may_have_succeeded();
        // A missing receipt isn't a refusal: the original POST may still finish.
        if uncertain
            && self
                .input_status_with_timeout(session, &input.id, std::time::Duration::from_secs(1))
                .is_ok_and(|status| status.incarnation.as_deref() == incarnation)
        {
            return Ok(());
        }
        Err(crate::SubmitError { error, uncertain })
    }

    /// Sends one guarded input and validates its receipt. The caller must
    /// reconcile uncertain writes; this method never replays the mutation.
    fn submit_once_with_timeout(
        &self,
        session: &str,
        input: &ev_protocol::Input,
        incarnation: Option<&str>,
        timeout: std::time::Duration,
    ) -> Result<(), Error> {
        crate::inputs::path(session, &input.id)?;
        let command =
            crate::inputs::submit(input, incarnation.into()).map_err(|failure| failure.error)?;
        let body =
            serde_json::to_value(&command).map_err(|error| Error::Invalid(error.to_string()))?;
        let answer =
            self.request_json_with_timeout("POST", &commands(session), Some(&body), timeout)?;
        let bytes =
            serde_json::to_vec(&answer).map_err(|error| Error::Decode(error.to_string()))?;
        crate::inputs::accepted(&bytes, &command, false).map(drop)
    }

    /// Reads an input receipt without allowing an unresponsive owner to block
    /// the caller beyond the total deadline.
    fn input_status_with_timeout(
        &self,
        session: &str,
        input: &str,
        timeout: std::time::Duration,
    ) -> Result<command::InputStatus, Error> {
        let path = crate::inputs::path(session, input)?;
        let answer = self.request_json_with_timeout("GET", &path, None, timeout)?;
        let status =
            serde_json::from_value(answer).map_err(|error| Error::Decode(error.to_string()))?;
        crate::inputs::status(status, input)
    }

    /// Sends `command` to `session` once, within `timeout`. A malformed
    /// session id fails here, before any request is made.
    pub(crate) fn command_within(
        &self,
        session: &str,
        command: &Command,
        timeout: std::time::Duration,
    ) -> Result<(), Error> {
        if !ev_protocol::peer::valid_session(session) {
            return Err(Error::Invalid(
                "a session id is 32 lowercase hexadecimal characters".into(),
            ));
        }
        let body =
            serde_json::to_value(command).map_err(|error| Error::Invalid(error.to_string()))?;
        self.request_json_with_timeout("POST", &commands(session), Some(&body), timeout)
            .map(drop)
    }
    /// Stops a server reached through its trusted local socket.
    pub fn shutdown(&self) -> Result<(), Error> {
        self.post("/v1/shutdown", &serde_json::json!({}))
    }

    /// Lists redacted MCP configuration and, only when `connect`, probes
    /// each server, which only the local socket may ask.
    pub fn mcp_list(&self, cwd: &str, connect: bool) -> Result<Value, Error> {
        if connect {
            let path = format!("/v1/mcp-servers/probe?cwd={}", escape(cwd));
            return decode(&path, &self.post_bytes(&path, b"")?);
        }
        self.get_json(&format!("/v1/mcp-servers?cwd={}", escape(cwd)))
    }

    /// Retrieves literal MCP configuration; the server enforces local trust.
    pub fn mcp_show(&self, cwd: &str, name: &str) -> Result<Value, Error> {
        self.get_json(&mcp_path(cwd, name, ""))
    }

    /// Adds or replaces a profile server from a definition file, relative
    /// to `cwd`.
    pub fn mcp_add(&self, cwd: &str, name: &str, file: &str) -> Result<(), Error> {
        self.exchange(
            "PUT",
            &mcp_path(cwd, name, ""),
            &serde_json::json!({"file": file}),
        )
        .map(drop)
    }

    pub fn mcp_remove(&self, cwd: &str, name: &str) -> Result<(), Error> {
        self.delete(&mcp_path(cwd, name, ""))
    }

    pub fn mcp_enable(&self, cwd: &str, name: &str, enabled: bool) -> Result<(), Error> {
        self.exchange(
            "PATCH",
            &mcp_path(cwd, name, ""),
            &serde_json::json!({"enabled": enabled}),
        )
        .map(drop)
    }

    /// Approves or rejects a project server's exact definition.
    pub fn mcp_trust(
        &self,
        cwd: &str,
        name: &str,
        fingerprint: &str,
        approved: bool,
    ) -> Result<(), Error> {
        self.exchange(
            "PUT",
            &mcp_path(cwd, name, "/trust"),
            &serde_json::json!({"fingerprint": fingerprint, "approved": approved}),
        )
        .map(drop)
    }

    /// Sends a bounded API extension request with the client's authentication.
    /// Mutations are sent once; callers must not infer failure from a lost reply.
    pub fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Error> {
        self.request_json_with_timeout(method, path, body, HEAD_TIMEOUT)
    }

    /// Sends one API operation, bounding the complete exchange including its
    /// body. This method never retries a request after an uncertain response.
    pub fn request_json_with_timeout(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: std::time::Duration,
    ) -> Result<Value, Error> {
        if timeout.is_zero() {
            return Err(Error::Invalid("request timeout must be positive".into()));
        }
        if !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE")
            || !path.starts_with("/v1/")
            || path.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
        {
            return Err(Error::Invalid("invalid API request method or path".into()));
        }
        let bytes = body.map(encode).transpose()?;
        let mut progress = |_| {};
        let request_body = bytes.as_ref().map(|bytes| http::Body {
            content_type: "application/json",
            source: http::Source::Bytes(bytes),
            progress: &mut progress as &mut dyn FnMut(usize),
        });
        let response = http::request_with_deadline(
            self.endpoint(),
            method,
            path,
            self.id(),
            request_body,
            (timeout, timeout),
            Some(timeout),
        )?;
        decode(path, &answer(response, path)?)
    }
}

fn mcp_path(cwd: &str, name: &str, suffix: &str) -> String {
    format!(
        "/v1/mcp-servers/{}{suffix}?cwd={}",
        escape(name),
        escape(cwd)
    )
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
    fn mcp_changes_name_the_server_and_keep_the_exact_fingerprint() {
        let (client, task) = crate::tests::server(vec!["{}".into(); 5]);
        client.mcp_add("/w s", "tools", "tools.json").unwrap();
        client.mcp_enable("/w s", "tools", false).unwrap();
        client
            .mcp_trust("/w s", "tools", "sha256:literal", true)
            .unwrap();
        client.mcp_remove("/w s", "tools").unwrap();
        client.mcp_list("/w s", true).unwrap();
        let requests = task.join().unwrap();
        let heads: Vec<_> = requests
            .iter()
            .map(|(head, _)| head.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            heads,
            [
                "PUT /v1/mcp-servers/tools?cwd=%2Fw%20s",
                "PATCH /v1/mcp-servers/tools?cwd=%2Fw%20s",
                "PUT /v1/mcp-servers/tools/trust?cwd=%2Fw%20s",
                "DELETE /v1/mcp-servers/tools?cwd=%2Fw%20s",
                "POST /v1/mcp-servers/probe?cwd=%2Fw%20s",
            ]
        );
        assert_eq!(requests[0].1, serde_json::json!({"file":"tools.json"}));
        assert_eq!(requests[1].1, serde_json::json!({"enabled":false}));
        assert_eq!(
            requests[2].1,
            serde_json::json!({"fingerprint":"sha256:literal","approved":true})
        );
    }
}
