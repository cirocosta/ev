use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Client, Error, HEAD_TIMEOUT, SessionInfo, answer, encode, http, is_404};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConfiguredProject {
    pub alias: String,
    pub repository: String,
    pub base_branch: String,
    pub repository_key: String,
    pub endpoint_hash: String,
}

/// Retain this entire request and its client for an explicit same-id retry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProjectCreate {
    pub id: String,
    pub alias: String,
    pub repository: String,
    pub endpoint_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
    pub settings: ev_protocol::Settings,
}

/// One line of a project stream.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame {
    Progress {
        #[serde(default)]
        message: String,
    },
    Heartbeat,
    Error {
        #[serde(default)]
        message: String,
    },
    Result {
        result: Option<Box<SessionInfo>>,
    },
}

const PROJECT_SESSIONS: &str = "/v1/project-sessions";
/// How long one project attempt may take, Git included.
const ATTEMPT: Duration = Duration::from_secs(600);
const MAX_FRAME: usize = 256 << 10;
const UNSUPPORTED: &str = "upgrade executing server for projects (no cwd fallback)";

impl Client {
    pub fn projects(&self) -> Result<Vec<ConfiguredProject>, Error> {
        self.get_json("/v1/projects").map_err(unsupported)
    }

    /// The request that creates a session of `target`, with the server's
    /// defaults resolved once, so a retry sends the same settings.
    pub fn project_request(&self, target: &ConfiguredProject) -> Result<ProjectCreate, Error> {
        let info = self.info()?;
        if !info.capabilities.iter().any(|c| c == "projects") {
            return Err(Error::Invalid(UNSUPPORTED.into()));
        }
        Ok(ProjectCreate {
            id: crate::new_input_id(),
            alias: target.alias.clone(),
            repository: target.repository_key.clone(),
            endpoint_hash: target.endpoint_hash.clone(),
            base: Some(target.base_branch.clone()),
            empty: false,
            settings: info.defaults,
        })
    }

    /// Pin defaults for an empty managed volume, never a server cwd.
    pub fn empty_request(&self) -> Result<ProjectCreate, Error> {
        let info = self.info()?;
        if !info.capabilities.iter().any(|c| c == "empty-workspaces") {
            return Err(Error::Invalid(
                "upgrade executing server for empty workspaces (no cwd fallback)".into(),
            ));
        }
        Ok(ProjectCreate {
            id: crate::new_input_id(),
            empty: true,
            settings: info.defaults,
            ..ProjectCreate::default()
        })
    }

    /// One attempt only. Dropping the body cancels the server attempt.
    /// `progress` sees each progress message and, as `None`, each
    /// heartbeat, so cancellation is checked while Git runs.
    pub fn create_project(
        &self,
        request: &ProjectCreate,
        mut progress: impl FnMut(Option<&str>) -> ControlFlow<()>,
    ) -> Result<SessionInfo, Error> {
        let bytes = encode(request)?;
        let response = http::request_with_deadline(
            &self.endpoint,
            "POST",
            PROJECT_SESSIONS,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                bytes: &bytes,
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, Duration::from_secs(20)),
            Some(ATTEMPT),
        )?;
        if response.status != 200 {
            answer(response, PROJECT_SESSIONS).map_err(unsupported)?;
            return Err(Error::Decode("missing project response".into()));
        }
        let info = read_stream(response.body, &request.id, &mut progress)?;
        if !info.workspace.as_ref().is_some_and(|w| {
            w.repository == request.repository
                && w.endpoint_hash == request.endpoint_hash
                && (w.materialization == "empty-v1") == request.empty
        }) {
            return Err(Error::Decode(
                "project result does not match pinned target".into(),
            ));
        }
        Ok(info)
    }
}

/// The error of a server without projects, which answers 404, says to
/// upgrade it.
fn unsupported(err: Error) -> Error {
    if is_404(&err) {
        Error::Invalid(UNSUPPORTED.into())
    } else {
        err
    }
}

/// Reads frames until the result. The request's deadline bounds the
/// whole stream.
fn read_stream(
    mut body: impl BufRead,
    id: &str,
    progress: &mut impl FnMut(Option<&str>) -> ControlFlow<()>,
) -> Result<SessionInfo, Error> {
    let mut line = Vec::new();
    loop {
        line.clear();
        body.by_ref()
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line.len() > MAX_FRAME || !line.ends_with(b"\n") {
            return Err(Error::Decode(format!(
                "ambiguous project result for {id}; retry same ID"
            )));
        }
        let frame = serde_json::from_slice(&line).map_err(|e| Error::Decode(e.to_string()))?;
        let message = match frame {
            Frame::Progress { message } => Some(message),
            Frame::Heartbeat => None,
            Frame::Error { message } => return Err(Error::Invalid(message)),
            Frame::Result { result } => return ready(result, id),
        };
        if progress(message.as_deref()).is_break() {
            return Err(Error::Invalid(format!(
                "project attempt cancelled; retry same ID {id}"
            )));
        }
    }
}

/// The result when it names session `id` in a provisioned workspace.
fn ready(info: Option<Box<SessionInfo>>, id: &str) -> Result<SessionInfo, Error> {
    info.filter(|info| {
        let bound = info.workspace.as_ref().is_some_and(|w| {
            w.id == id
                && w.path == info.cwd
                && info.provisioning.as_ref().is_some_and(|p| {
                    p.ready
                        && if w.materialization == "empty-v1" {
                            w.branch.is_empty()
                                && p.commit.is_empty()
                                && w.repository.is_empty()
                                && w.endpoint.is_empty()
                                && w.endpoint_hash.is_empty()
                                && w.alias.is_empty()
                                && w.base_ref.is_empty()
                        } else {
                            !w.branch.is_empty() && !p.commit.is_empty()
                        }
                })
        });
        info.id == id && !info.cwd.is_empty() && bound
    })
    .map(|info| *info)
    .ok_or_else(|| Error::Decode("invalid project ready binding".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn stream_accepts_empty_ready_without_a_git_base() {
        let raw = concat!(
            "{\"type\":\"result\",\"result\":{\"id\":\"id\",\"cwd\":\"/w\",\"status\":\"idle\",\"updated\":\"2026-10-19T00:00:00Z\",",
            "\"workspace\":{\"materialization\":\"empty-v1\",\"id\":\"id\",\"path\":\"/w\"},\"provisioning\":{\"ready\":true}}}\n"
        );
        assert!(read_stream(raw.as_bytes(), "id", &mut |_| ControlFlow::Continue(())).is_ok());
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

    /// A server that answers each request in turn with a status and a
    /// body, and reports each request line and JSON body.
    fn server(
        responses: Vec<(u16, &'static str)>,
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
            for (status, response) in responses {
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
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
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
        let failure = "{\"type\":\"error\",\"message\":\"try again\"}\n";
        let (client, task) = server(vec![(200, info), (200, ""), (200, failure)]);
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
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].0, "POST /v1/project-sessions HTTP/1.1");
        assert_eq!(requests[1], requests[2]);
        assert_eq!(requests[1].1["id"], request.id);
        assert_eq!(requests[1].1["endpoint_hash"], "pin");
        assert_eq!(requests[1].1["base"], "main");
        assert!(requests[1].1.get("empty").is_none());
        assert_eq!(requests[1].1["repository"], "host/repo");
        assert_eq!(requests[1].1["settings"]["model"], "first");
        assert!(
            requests
                .iter()
                .all(|(path, _)| !path.starts_with("POST /v1/sessions "))
        );
    }

    #[test]
    fn empty_retry_keeps_the_id_and_never_uses_a_cwd_fallback() {
        let info = r#"{"api":6,"capabilities":["empty-workspaces"],"defaults":{"model":"first"}}"#;
        let (client, task) = server(vec![(200, info), (200, ""), (200, "")]);
        let request = client.empty_request().unwrap();
        for _ in 0..2 {
            assert!(
                client
                    .create_project(&request, |_| ControlFlow::Continue(()))
                    .is_err()
            );
        }
        let requests = task.join().unwrap();
        assert_eq!(requests[1], requests[2]);
        assert_eq!(requests[1].0, "POST /v1/project-sessions HTTP/1.1");
        assert_eq!(requests[1].1["empty"], true);
        assert_eq!(requests[1].1["id"], request.id);
        assert_eq!(requests[1].1["settings"]["model"], "first");
        assert!(requests[1].1.get("base").is_none());
        let (client, task) = server(vec![(200, r#"{"api":6,"capabilities":["projects"]}"#)]);
        assert!(
            client
                .empty_request()
                .unwrap_err()
                .to_string()
                .contains("empty workspaces")
        );
        assert_eq!(task.join().unwrap().len(), 1);
    }

    #[test]
    fn ready_from_a_different_target_is_rejected() {
        let result = concat!(
            "{\"type\":\"result\",\"result\":{\"id\":\"id\",\"cwd\":\"/w\",\"status\":\"idle\",\"updated\":\"2026-10-19T00:00:00Z\",",
            "\"workspace\":{\"id\":\"id\",\"path\":\"/w\",\"branch\":\"ev/id\",\"repository\":\"host/other\",\"endpoint_hash\":\"other\"},",
            "\"provisioning\":{\"ready\":true,\"commit\":\"abc\"}}}\n"
        );
        let (client, task) = server(vec![(200, result)]);
        let request = ProjectCreate {
            id: "id".into(),
            alias: "a".into(),
            repository: "host/repo".into(),
            endpoint_hash: "pin".into(),
            settings: ev_protocol::Settings::default(),
            ..ProjectCreate::default()
        };
        assert!(
            client
                .create_project(&request, |_| ControlFlow::Continue(()))
                .unwrap_err()
                .to_string()
                .contains("pinned target")
        );
        assert_eq!(task.join().unwrap().len(), 1);
    }

    #[test]
    fn unsupported_server_never_posts_a_cwd_fallback() {
        let (client, task) = server(vec![
            (200, r#"{"api":4,"machine":"old"}"#),
            (404, "404 page not found\n"),
            (404, "404 page not found\n"),
        ]);
        let target = ConfiguredProject {
            alias: "a".into(),
            repository: "ssh://host/repo".into(),
            base_branch: "main".into(),
            repository_key: "host/repo".into(),
            endpoint_hash: "pin".into(),
        };
        let request = ProjectCreate {
            id: "id".into(),
            alias: "a".into(),
            repository: "host/repo".into(),
            endpoint_hash: "pin".into(),
            settings: ev_protocol::Settings::default(),
            ..ProjectCreate::default()
        };
        let errors = [
            client.project_request(&target).unwrap_err(),
            client
                .create_project(&request, |_| ControlFlow::Continue(()))
                .unwrap_err(),
            client.projects().unwrap_err(),
        ];
        for error in errors {
            assert!(error.to_string().contains("upgrade executing server"));
        }
        let requests = task.join().unwrap();
        assert!(
            requests
                .iter()
                .all(|(path, _)| !path.starts_with("POST /v1/sessions "))
        );
    }
}
