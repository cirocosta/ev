use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{Client, Error, HEAD_TIMEOUT, SessionInfo, answer, encode};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConfiguredProject {
    pub alias: String,
    pub repository: String,
    pub base_branch: String,
    pub repository_key: String,
    pub endpoint_hash: String,
}

/// Retain this entire request and its client for an explicit same-id retry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectCreate {
    pub id: String,
    pub alias: String,
    pub repository: String,
    pub endpoint_hash: String,
    pub settings: ev_protocol::Settings,
}

#[derive(Debug, Deserialize)]
pub struct ProjectFrame {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub message: String,
    pub result: Option<SessionInfo>,
}

impl Client {
    pub fn projects(&self) -> Result<Vec<ConfiguredProject>, Error> {
        self.project_support()?;
        self.get_json("/v1/projects")
    }

    fn project_support(&self) -> Result<crate::Info, Error> {
        let info = self.info()?;
        if !info.capabilities.iter().any(|c| c == "projects") {
            return Err(Error::Invalid(
                "upgrade executing server for projects (no cwd fallback)".into(),
            ));
        }
        Ok(info)
    }

    pub fn project_request(&self, target: &ConfiguredProject) -> Result<ProjectCreate, Error> {
        Ok(ProjectCreate {
            id: crate::new_input_id(),
            alias: target.alias.clone(),
            repository: target.repository_key.clone(),
            endpoint_hash: target.endpoint_hash.clone(),
            settings: self.project_support()?.defaults,
        })
    }

    /// One attempt only. Dropping the body cancels the server attempt.
    /// The callback sees heartbeats too, so cancellation is checked while Git runs.
    pub fn create_project(
        &self,
        request: &ProjectCreate,
        mut progress: impl FnMut(&ProjectFrame) -> ControlFlow<()>,
    ) -> Result<SessionInfo, Error> {
        self.project_support()?;
        let bytes = encode(request)?;
        let response = crate::http::request_with_deadline(
            &self.endpoint,
            "POST",
            "/v1/project-sessions",
            &self.id,
            Some(crate::http::Body {
                content_type: "application/json",
                bytes: &bytes,
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, Duration::from_secs(20)),
            Some(Duration::from_secs(600)),
        )?;
        if response.status != 200 {
            answer(response, "/v1/project-sessions")?;
            return Err(Error::Decode("missing project response".into()));
        }
        let info = read_stream(response.body, &request.id, &mut progress)?;
        if !info.workspace.as_ref().is_some_and(|w| {
            w["repository"] == request.repository && w["endpoint_hash"] == request.endpoint_hash
        }) {
            return Err(Error::Decode(
                "project result does not match pinned target".into(),
            ));
        }
        Ok(info)
    }
}

struct Deadline<R> {
    inner: R,
    until: Instant,
}

impl<R: Read> Read for Deadline<R> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() >= self.until {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "project stream deadline; retry same ID",
            ));
        }
        self.inner.read(bytes)
    }
}

fn read_stream(
    body: impl BufRead,
    id: &str,
    progress: &mut impl FnMut(&ProjectFrame) -> ControlFlow<()>,
) -> Result<SessionInfo, Error> {
    let start = Instant::now();
    let mut body = std::io::BufReader::new(Deadline {
        inner: body,
        until: start + Duration::from_secs(600),
    });
    loop {
        let mut line = Vec::new();
        body.by_ref()
            .take((256 << 10) + 1)
            .read_until(b'\n', &mut line)?;
        if line.len() > 256 << 10 || !line.ends_with(b"\n") {
            return Err(Error::Decode(format!(
                "ambiguous project result for {id}; retry same ID"
            )));
        }
        let frame: ProjectFrame =
            serde_json::from_slice(&line).map_err(|e| Error::Decode(e.to_string()))?;
        if start.elapsed() > Duration::from_secs(600) || progress(&frame).is_break() {
            return Err(Error::Invalid(format!(
                "project attempt cancelled; retry same ID {id}"
            )));
        }
        match frame.kind.as_str() {
            "progress" | "heartbeat" => {}
            "error" => return Err(Error::Invalid(frame.message)),
            "result" => return ready(frame.result, id),
            _ => return Err(Error::Decode("unknown project frame".into())),
        }
    }
}

fn ready(info: Option<SessionInfo>, id: &str) -> Result<SessionInfo, Error> {
    if let Some(info) = info {
        let valid = info.id == id
            && !info.cwd.is_empty()
            && info.workspace.as_ref().is_some_and(|w| {
                w["id"] == id
                    && w["path"] == info.cwd
                    && w["branch"].as_str().is_some_and(|s| !s.is_empty())
            })
            && info.provisioning.as_ref().is_some_and(|p| {
                p["ready"] == true && p["commit"].as_str().is_some_and(|s| !s.is_empty())
            });
        if valid {
            return Ok(info);
        }
    }
    Err(Error::Decode("invalid project ready binding".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_deadline_also_bounds_partial_frames() {
        let mut reader = Deadline {
            inner: b"partial".as_slice(),
            until: Instant::now(),
        };
        assert_eq!(
            reader.read(&mut [0; 8]).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn stream_requires_bounded_complete_terminal_binding() {
        for bytes in [
            b"".to_vec(),
            b"{\"type\":\"heartbeat\"}".to_vec(),
            vec![b'x'; (256 << 10) + 1],
            b"{\"type\":\"result\"}\n".to_vec(),
            b"{\"type\":\"unknown\"}\n".to_vec(),
        ] {
            assert!(
                read_stream(bytes.as_slice(), "id", &mut |_| ControlFlow::Continue(())).is_err()
            );
        }
    }

    #[test]
    fn stream_progress_cancel_and_ready() {
        let raw = concat!(
            "{\"type\":\"heartbeat\"}\n",
            "{\"type\":\"result\",\"result\":{\"id\":\"id\",\"cwd\":\"/w\",\"status\":\"idle\",\"updated\":\"2026-10-19T00:00:00Z\",\"workspace\":{\"id\":\"id\",\"path\":\"/w\",\"branch\":\"ev/id\"},\"provisioning\":{\"ready\":true,\"commit\":\"abc\"}}}\n"
        );
        assert!(read_stream(raw.as_bytes(), "id", &mut |_| ControlFlow::Continue(())).is_ok());
        assert!(read_stream(raw.as_bytes(), "id", &mut |_| ControlFlow::Break(())).is_err());
        assert!(read_stream(raw.as_bytes(), "other", &mut |_| ControlFlow::Continue(())).is_err());
    }
    fn server(
        responses: Vec<&'static str>,
    ) -> (
        Client,
        std::thread::JoinHandle<Vec<(String, serde_json::Value)>>,
    ) {
        use std::io::{BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut input = BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                let path = line.trim().to_string();
                let mut length = 0;
                loop {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                input.read_exact(&mut body).unwrap();
                requests.push((path, serde_json::from_slice(&body).unwrap_or_default()));
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
            }
            requests
        });
        (client, task)
    }

    #[test]
    fn response_loss_retry_retains_id_target_and_defaults_without_legacy_post() {
        let info = r#"{"api":4,"machine":"host","capabilities":["projects"],"defaults":{"model":"first","effort":"high","permissions":"allow"}}"#;
        let changed = r#"{"api":4,"machine":"host","capabilities":["projects"],"defaults":{"model":"changed"}}"#;
        let failure = "{\"type\":\"error\",\"message\":\"try again\"}\n";
        let (client, task) = server(vec![info, changed, "", changed, failure]);
        let target = ConfiguredProject {
            alias: "alias".into(),
            repository: "ssh://host/repo".into(),
            base_branch: "main".into(),
            repository_key: "host/repo".into(),
            endpoint_hash: "pin".into(),
        };
        let request = client.project_request(&target).unwrap();
        for _ in 0..2 {
            assert!(
                client
                    .create_project(&request, |_| ControlFlow::Continue(()))
                    .is_err()
            );
        }
        let requests = task.join().unwrap();
        assert_eq!(requests[2].0, "POST /v1/project-sessions HTTP/1.1");
        assert_eq!(requests[2], requests[4]);
        assert_eq!(requests[2].1["id"], request.id);
        assert_eq!(requests[2].1["endpoint_hash"], "pin");
        assert_eq!(requests[2].1["repository"], "host/repo");
        assert_eq!(requests[2].1["settings"]["model"], "first");
        assert!(
            requests
                .iter()
                .all(|(path, _)| !path.starts_with("POST /v1/sessions "))
        );
    }

    #[test]
    fn ready_from_a_different_target_is_rejected() {
        let info = r#"{"api":4,"capabilities":["projects"]}"#;
        let result = concat!(
            "{\"type\":\"result\",\"result\":{\"id\":\"id\",\"cwd\":\"/w\",\"status\":\"idle\",\"updated\":\"2026-10-19T00:00:00Z\",",
            "\"workspace\":{\"id\":\"id\",\"path\":\"/w\",\"branch\":\"ev/id\",\"repository\":\"host/other\",\"endpoint_hash\":\"other\"},",
            "\"provisioning\":{\"ready\":true,\"commit\":\"abc\"}}}\n"
        );
        let (client, task) = server(vec![info, result]);
        let request = ProjectCreate {
            id: "id".into(),
            alias: "a".into(),
            repository: "host/repo".into(),
            endpoint_hash: "pin".into(),
            settings: ev_protocol::Settings::default(),
        };
        assert!(
            client
                .create_project(&request, |_| ControlFlow::Continue(()))
                .unwrap_err()
                .to_string()
                .contains("pinned target")
        );
        assert_eq!(task.join().unwrap().len(), 2);
    }

    #[test]
    fn unsupported_server_never_posts_a_cwd_fallback() {
        let (client, task) = server(vec![r#"{"api":4,"machine":"old"}"#]);
        let request = ProjectCreate {
            id: "id".into(),
            alias: "a".into(),
            repository: "host/repo".into(),
            endpoint_hash: "pin".into(),
            settings: ev_protocol::Settings::default(),
        };
        let error = client
            .create_project(&request, |_| ControlFlow::Continue(()))
            .unwrap_err();
        assert!(error.to_string().contains("upgrade executing server"));
        assert_eq!(task.join().unwrap().len(), 1);
    }
}
