use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Client, Error, HEAD_TIMEOUT, SessionInfo, answer, encode, http};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConfiguredProject {
    pub alias: String,
    pub repository: String,
    pub base_branch: String,
    pub repository_key: String,
    pub endpoint_hash: String,
}

/// Retain this entire request and its client for an explicit same-id retry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCreate {
    pub id: String,
    pub alias: String,
    pub repository: String,
    pub endpoint_hash: String,
    /// The catalog's base branch when the request was made, so an edit of
    /// the catalog does not move a retry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The organizational project the session belongs to; none leaves it
    /// ungrouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub settings: ev_protocol::Settings,
}

/// One line of a prepared-work stream: progress, then one result or error.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame<T> {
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
        result: Option<T>,
    },
}

const PROJECT_SESSIONS: &str = "/v1/project-sessions";
/// How long one project attempt may take, Git included.
const ATTEMPT: Duration = Duration::from_secs(600);
const MAX_FRAME: usize = 256 << 10;

impl Client {
    pub fn projects(&self) -> Result<Vec<ConfiguredProject>, Error> {
        self.get_json("/v1/projects")
    }

    /// The request that creates a session of `target`, with the server's
    /// defaults resolved once, so a retry sends the same settings.
    pub fn project_request(&self, target: &ConfiguredProject) -> Result<ProjectCreate, Error> {
        let info = self.info()?;
        Ok(ProjectCreate {
            id: crate::new_input_id(),
            alias: target.alias.clone(),
            repository: target.repository_key.clone(),
            endpoint_hash: target.endpoint_hash.clone(),
            base: Some(target.base_branch.clone()),
            project_id: None,
            settings: info.defaults,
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
        let body = self.post_stream(PROJECT_SESSIONS, &encode(request)?, ATTEMPT)?;
        let info = read_stream(body, &request.id, &mut progress, ready)?;
        if !info.workspace.as_ref().is_some_and(|w| {
            w.repository == request.repository && w.endpoint_hash == request.endpoint_hash
        }) {
            return Err(Error::Decode(
                "project result does not match pinned target".into(),
            ));
        }
        Ok(info)
    }
}

impl Client {
    /// Posts `body` to a route that streams progress frames before its
    /// result, bounding the whole attempt by `attempt`.
    pub(crate) fn post_stream(
        &self,
        path: &str,
        body: &[u8],
        attempt: Duration,
    ) -> Result<Box<dyn BufRead + Send>, Error> {
        let response = http::request_with_deadline(
            &self.endpoint,
            "POST",
            path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                source: http::Source::Bytes(body),
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, Duration::from_secs(20)),
            Some(attempt),
        )?;
        if response.status != 200 {
            answer(response, path)?;
            return Err(Error::Decode(format!("{path}: missing response")));
        }
        Ok(response.body)
    }
}

/// Reads frames until the result, which `ready` checks. `id` names the
/// attempt in errors so it can be retried.
pub(crate) fn read_stream<T: serde::de::DeserializeOwned, R>(
    mut body: impl BufRead,
    id: &str,
    progress: &mut impl FnMut(Option<&str>) -> ControlFlow<()>,
    ready: impl FnOnce(Option<T>, &str) -> Result<R, Error>,
) -> Result<R, Error> {
    let mut line = Vec::new();
    loop {
        line.clear();
        body.by_ref()
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line.len() > MAX_FRAME || !line.ends_with(b"\n") {
            return Err(Error::Decode(format!(
                "ambiguous result for {id}; retry the same request"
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
                "attempt cancelled; retry the same request for {id}"
            )));
        }
    }
}

/// The result when it names session `id` in a provisioned workspace.
fn ready(info: Option<Box<SessionInfo>>, id: &str) -> Result<SessionInfo, Error> {
    info.filter(|info| {
        let bound = info
            .workspace
            .as_ref()
            .is_some_and(|w| w.id == id && w.path == info.cwd && !w.branch.is_empty());
        let provisioned = info
            .provisioning
            .as_ref()
            .is_some_and(|p| p.ready && !p.commit.is_empty());
        info.id == id && !info.cwd.is_empty() && bound && provisioned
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
                read_stream(
                    bytes.as_slice(),
                    "id",
                    &mut |_| ControlFlow::Continue(()),
                    ready
                )
                .is_err()
            );
        }
    }

    #[test]
    fn stream_progress_cancel_and_ready() {
        let raw = concat!(
            "{\"type\":\"heartbeat\"}\n",
            "{\"type\":\"result\",\"result\":{\"id\":\"id\",\"cwd\":\"/w\",\"status\":\"idle\",\"updated\":\"2026-10-19T00:00:00Z\",\"workspace\":{\"id\":\"id\",\"path\":\"/w\",\"branch\":\"ev/id\"},\"provisioning\":{\"ready\":true,\"commit\":\"abc\"}}}\n"
        );
        assert!(
            read_stream(
                raw.as_bytes(),
                "id",
                &mut |_| ControlFlow::Continue(()),
                ready
            )
            .is_ok()
        );
        assert!(read_stream(raw.as_bytes(), "id", &mut |_| ControlFlow::Break(()), ready).is_err());
        assert!(
            read_stream(
                raw.as_bytes(),
                "other",
                &mut |_| ControlFlow::Continue(()),
                ready
            )
            .is_err()
        );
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
        let info = r#"{"api":7,"machine":"host","defaults":{"model":"first","effort":"high","permissions":"allow"}}"#;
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
        assert_eq!(requests[1].1["repository"], "host/repo");
        assert_eq!(requests[1].1["settings"]["model"], "first");
        assert!(
            requests
                .iter()
                .all(|(path, _)| !path.starts_with("POST /v1/sessions "))
        );
    }

    #[test]
    fn project_id_is_sent_only_when_known() {
        let mut request = ProjectCreate {
            id: "id".into(),
            alias: "a".into(),
            repository: "host/repo".into(),
            endpoint_hash: "pin".into(),
            base: None,
            project_id: None,
            settings: ev_protocol::Settings::default(),
        };
        let plain = serde_json::to_value(&request).unwrap();
        assert!(plain.get("project_id").is_none());
        request.project_id = Some("a".repeat(32));
        let grouped = serde_json::to_value(&request).unwrap();
        assert_eq!(grouped["project_id"], "a".repeat(32));
        // requests saved before the field existed still load.
        let saved: ProjectCreate = serde_json::from_value(plain).unwrap();
        assert_eq!(saved.project_id, None);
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
            base: None,
            project_id: None,
            settings: ev_protocol::Settings::default(),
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
    fn a_missing_route_never_posts_a_cwd_fallback() {
        let (client, task) = server(vec![
            (404, "404 page not found\n"),
            (404, "404 page not found\n"),
        ]);
        let request = ProjectCreate {
            id: "id".into(),
            alias: "a".into(),
            repository: "host/repo".into(),
            endpoint_hash: "pin".into(),
            base: None,
            project_id: None,
            settings: ev_protocol::Settings::default(),
        };
        let errors = [
            client
                .create_project(&request, |_| ControlFlow::Continue(()))
                .unwrap_err(),
            client.projects().unwrap_err(),
        ];
        for error in errors {
            assert!(
                matches!(error, Error::Refused { status: 404, .. }),
                "{error}"
            );
        }
        let requests = task.join().unwrap();
        assert!(
            requests
                .iter()
                .all(|(path, _)| !path.starts_with("POST /v1/sessions "))
        );
    }
}
