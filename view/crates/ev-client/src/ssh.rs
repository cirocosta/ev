//! Local-daemon SSH onboarding. Mutations are single attempts, never retried.
use crate::{Client, Error, HEAD_TIMEOUT, answer, answer_status, decode, encode, http};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SSHAliases {
    #[serde(default)]
    pub aliases: Vec<SSHAlias>,
    #[serde(default)]
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct SSHAlias {
    pub host: String,
    pub source: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct SSHRequest {
    pub id: String,
    pub host: String,
    pub config: String,
    pub socket: String,
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub previous: String,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SSHOperation {
    pub id: String,
    pub state: String,
    pub phase: String,
    pub message: String,
    pub socket: String,
    pub host: String,
    pub config: String,
    pub os: String,
    pub arch: String,
}
fn operation_path(id: &str) -> Result<String, Error> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::Invalid("Invalid SSH operation ID".into()));
    }
    Ok(format!("/v1/ssh/operations/{id}"))
}
impl Client {
    pub fn ssh_aliases(&self) -> Result<SSHAliases, Error> {
        self.get_json("/v1/ssh/aliases")
    }
    /// One attempt only; poll the supplied ID after an ambiguous response.
    pub fn ssh_begin(&self, request: &SSHRequest) -> Result<SSHOperation, Error> {
        operation_path(&request.id)?;
        let path = "/v1/ssh/operations";
        let response = http::post(
            &self.endpoint,
            path,
            &self.id,
            &encode(request)?,
            HEAD_TIMEOUT,
        )?;
        decode(path, &answer_status(response, path, 202)?)
    }
    pub fn ssh_operation(&self, id: &str) -> Result<SSHOperation, Error> {
        self.get_json(&operation_path(id)?)
    }
    pub fn ssh_cancel(&self, id: &str) -> Result<(), Error> {
        let path = operation_path(id)?;
        let response = http::request(
            &self.endpoint,
            "DELETE",
            &path,
            &self.id,
            None,
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        if response.status == 204 {
            return Ok(());
        }
        answer(response, &path).map(drop)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operation_ids_cannot_change_route() {
        for id in ["", "../aliases", "a?x=y", "a/b", "a\n"] {
            assert!(operation_path(id).is_err());
        }
        assert_eq!(
            operation_path("input-123_abc").unwrap(),
            "/v1/ssh/operations/input-123_abc"
        );
    }
    #[test]
    fn accepted_operation_is_not_a_refusal() {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /v1/ssh/operations "));
            let mut length = 0;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = r#"{"id":"check-1","state":"running","phase":"connecting"}"#;
            write!(
                stream,
                "HTTP/1.1 202 Accepted\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let result = client.ssh_begin(&SSHRequest {
            id: "check-1".into(),
            host: "worker".into(),
            config: String::new(),
            socket: String::new(),
            action: "check".into(),
            previous: String::new(),
        });
        server.join().unwrap();
        let operation =
            result.expect("202 Accepted must begin status polling, not show raw JSON as an error");
        assert_eq!(operation.state, "running");
    }
    #[test]
    fn decodes_setup_target() {
        let op: SSHOperation = serde_json::from_str(
            r#"{"id":"a","state":"needs_install","os":"linux","arch":"arm64"}"#,
        )
        .unwrap();
        assert_eq!(op.state, "needs_install");
        assert_eq!(op.arch, "arm64");
    }
}
