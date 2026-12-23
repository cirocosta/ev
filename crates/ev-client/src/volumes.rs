//! Volumes: sessions created from inputs, the volumes they keep as outputs,
//! and copies of volumes between servers.
use std::io::BufRead;
use std::ops::ControlFlow;
use std::time::Duration;

use ev_protocol::{ComputePool, VolumeInfo, VolumeInput};
use serde::{Deserialize, Serialize};

use crate::prepared::read_stream;
use crate::{Client, Error, HEAD_TIMEOUT, SILENCE, SessionInfo, answer, encode, escape, http};

/// A volume session request. New inputs occupy named subdirectories, never
/// the workspace root. Its identity includes `id`, `inputs`, and `labels`: resending them
/// resumes the recorded session, including historical root layouts, whatever
/// `settings` say then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeSessionCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<ev_protocol::session_labels::Label>>,
    pub id: String,
    pub inputs: Vec<VolumeInput>,
    pub settings: ev_protocol::Settings,
    /// Run the session's tools in a pod of this kubeconfig context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod: Option<PodRequest>,
}

pub use ev_protocol::PodRequest;

const VOLUME_SESSIONS: &str = "/v1/volume-sessions";
const PULL: &str = "/v1/volumes/pull";
/// How long a pool listing may take: well past the server's deadline.
const LISTING: Duration = Duration::from_mins(1);
/// How long pulling inputs and composing a volume may take; a pod's first
/// image pull counts too. The server allows the same.
const ATTEMPT: Duration = Duration::from_mins(20);
/// How long a server may take to copy a volume from another.
const COPY: Duration = Duration::from_hours(1);

impl Client {
    pub fn volumes(&self) -> Result<Vec<VolumeInfo>, Error> {
        #[derive(Deserialize)]
        struct Listing {
            volumes: Vec<VolumeInfo>,
        }
        Ok(self.get_json::<Listing>("/v1/volumes")?.volumes)
    }

    pub fn volume(&self, handle: &str) -> Result<VolumeInfo, Error> {
        self.get_json(&format!("/v1/volumes/{}", escape(handle)))
    }

    /// Removes a volume that no session owns or works in.
    pub fn remove_volume(&self, handle: &str) -> Result<(), Error> {
        let path = format!("/v1/volumes/{}", escape(handle));
        let response = http::request(
            &self.endpoint,
            "DELETE",
            &path,
            &self.id,
            None,
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        answer(response, &path).map(drop)
    }

    /// Creates volume `handle` from a tar `archive`, as a client sends a
    /// checkout to a server that cannot see it; `progress` gets the bytes
    /// sent so far. Uploading a handle again returns the volume it made.
    pub fn upload_volume(
        &self,
        handle: &str,
        archive: &std::fs::File,
        length: u64,
        progress: &mut dyn FnMut(usize),
    ) -> Result<VolumeInfo, Error> {
        let path = format!("/v1/volumes/{}", escape(handle));
        let body = http::Body {
            content_type: "application/x-tar",
            source: http::Source::File(archive, length),
            progress,
        };
        let response = http::request(
            &self.endpoint,
            "PUT",
            &path,
            &self.id,
            Some(body),
            (COPY, COPY),
        )?;
        let bytes = answer(response, &path)?;
        crate::decode(&path, &bytes)
    }

    /// The volume as a tar stream.
    pub fn export_volume(&self, handle: &str) -> Result<Box<dyn BufRead + Send>, Error> {
        let path = format!("/v1/volumes/{}/archive", escape(handle));
        let response = http::get(&self.endpoint, &path, &self.id, HEAD_TIMEOUT, SILENCE)?;
        if response.status != 200 {
            answer(response, &path)?;
            return Err(Error::Decode(format!("{path}: missing archive")));
        }
        Ok(response.body)
    }

    /// Asks this server to copy `handle` from `machine`, streaming it
    /// between the two servers. The copy keeps the handle, so repeating a
    /// pull whose answer was lost returns the same volume.
    pub fn pull_volume(
        &self,
        machine: &str,
        handle: &str,
        mut progress: impl FnMut(Option<&str>) -> ControlFlow<()>,
    ) -> Result<VolumeInfo, Error> {
        #[derive(Serialize)]
        struct Pull<'a> {
            machine: &'a str,
            volume: &'a str,
        }
        let request = encode(&Pull {
            machine,
            volume: handle,
        })?;
        let body = self.post_stream(PULL, &request, COPY)?;
        read_stream(
            body,
            handle,
            &mut progress,
            |volume: Option<VolumeInfo>, handle| {
                volume
                    .filter(|volume| volume.handle == handle)
                    .ok_or_else(|| Error::Decode("invalid pulled volume".into()))
            },
        )
    }

    /// The pools the server can run pods in, sorted by name, with whether
    /// each can start one now; `refresh` checks again rather than take a
    /// listing a few seconds old. Only the server's own machine may ask.
    pub fn compute(&self, refresh: bool) -> Result<Vec<ComputePool>, Error> {
        #[derive(Deserialize)]
        struct Listed {
            pools: Vec<ComputePool>,
        }
        let path = if refresh {
            "/v1/compute-pools?refresh=true"
        } else {
            "/v1/compute-pools"
        };
        // the server answers within its listing's deadline, 12 seconds.
        let listed: Listed = self.get_json_with_timeout(path, LISTING)?;
        Ok(listed.pools)
    }

    /// The request for a session with `inputs` and the server's defaults.
    pub fn volume_session_request(
        &self,
        inputs: Vec<VolumeInput>,
    ) -> Result<VolumeSessionCreate, Error> {
        let info = self.info()?;
        Ok(VolumeSessionCreate {
            project_id: None,
            labels: None,
            id: crate::new_input_id(),
            inputs,
            settings: info.defaults,
            pod: None,
        })
    }

    /// One attempt. A lost answer does not prove failure: resend the same
    /// request, which resumes the recorded session.
    pub fn create_volume_session(
        &self,
        request: &VolumeSessionCreate,
        progress: impl FnMut(Option<&str>) -> ControlFlow<()>,
    ) -> Result<SessionInfo, Error> {
        self.start_volume_session(VOLUME_SESSIONS, request, progress, ready)
    }

    /// As [`Client::create_volume_session`], but answers with the session as
    /// soon as the server recorded it. It queues input while its sources are
    /// prepared, and its journal says how that goes. A server that records
    /// it last answers when it is ready.
    pub fn create_volume_session_early(
        &self,
        request: &VolumeSessionCreate,
        progress: impl FnMut(Option<&str>) -> ControlFlow<()>,
    ) -> Result<SessionInfo, Error> {
        self.start_volume_session(
            &format!("{VOLUME_SESSIONS}?early=true"),
            request,
            progress,
            recorded,
        )
    }

    /// Prepares the workspace of `session` again after it failed.
    pub fn retry_workspace(&self, session: &str) -> Result<(), Error> {
        self.post_again(&format!("/v1/sessions/{}/workspace", escape(session)), b"")
    }

    fn start_volume_session(
        &self,
        path: &str,
        request: &VolumeSessionCreate,
        mut progress: impl FnMut(Option<&str>) -> ControlFlow<()>,
        ready: fn(Option<Box<SessionInfo>>, &str) -> Result<SessionInfo, Error>,
    ) -> Result<SessionInfo, Error> {
        let request_bytes = encode(request)?;
        let info = self.post_stream(path, &request_bytes, ATTEMPT)
            .and_then(|body| read_stream(body, &request.id, &mut progress, ready)).map_err(|mut error| {
            if let Error::Refused { text, .. } = &mut error {
                if text.contains("unknown field `jira`")
                    && request.inputs.iter().any(|input| !input.jira.is_empty())
                {
                    *text = "this ev server does not support Jira session inputs; upgrade the server or remove the Jira input".into();
                } else if text.contains("unknown field `github_issue`")
                    && request.inputs.iter().any(|input| !input.github_issue.is_empty())
                {
                    *text = "this ev server does not support GitHub issue session inputs; upgrade the server or remove the GitHub issue input".into();
                }
            }
            error
        })?;
        // the server validates immutable creation intent; the summary may report
        // a later organizational move when retrying that exact creation request.
        Ok(info)
    }
}

fn recorded(info: Option<Box<SessionInfo>>, id: &str) -> Result<SessionInfo, Error> {
    info.filter(|info| info.id == id && info.volume.is_some())
        .map(|info| *info)
        .ok_or_else(|| Error::Decode("invalid volume session result".into()))
}

fn ready(info: Option<Box<SessionInfo>>, id: &str) -> Result<SessionInfo, Error> {
    recorded(info, id).and_then(|info| {
        if info.provisioning.as_ref().is_some_and(|p| p.ready) {
            Ok(info)
        } else {
            Err(Error::Decode("invalid volume session result".into()))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_parse_explicit_git_and_volume_paths() {
        let commit = "a".repeat(40);
        for repository in [
            "https://example.com/app.git",
            "git@example.com:app.git",
            "ssh://git@example.com/app.git",
            "/srv/app",
        ] {
            let input =
                VolumeInput::parse(&format!("api=git:{repository}#feature/work#{commit}")).unwrap();
            assert_eq!(input.repository, repository);
            assert_eq!(input.branch, "feature/work");
            assert_eq!(input.commit, commit);
        }
        let input = VolumeInput::parse(".=git:git@example.com:app.git#main").unwrap();
        assert_eq!((input.name.as_str(), input.commit.as_str()), (".", ""));
        assert_eq!(input.repository, "git@example.com:app.git");
        let input = VolumeInput::parse("docs=volume:ab12/site/docs/").unwrap();
        assert_eq!(
            (input.volume.as_str(), input.path.as_str()),
            ("ab12", "site/docs")
        );
        let input = VolumeInput::parse(".=dir:src").unwrap();
        assert_eq!(input.directory, "src");
        for bad in [
            "api",
            "=app",
            "api=",
            "api=app",
            "api=app@abc",
            "api=volume:",
            "api=dir:",
            "api=git:",
            "api=git:/repo",
            "api=git:/repo#",
            "api=git:#main",
            "api=git:/repo#main#",
            "api=git:/repo#main#short",
        ] {
            assert!(VolumeInput::parse(bad).is_err(), "{bad}");
        }
        assert!(VolumeInput::parse(&format!("api=git:/repo#main#{commit}#extra")).is_err());
    }

    #[test]
    fn a_volume_session_result_must_be_the_ready_session() {
        let frame = |id: &str, ready: bool| {
            format!(
                "{{\"type\":\"result\",\"result\":{{\"id\":\"{id}\",\"cwd\":\"/v\",\"status\":\"idle\",\"updated\":\"2026-10-24T00:00:00Z\",\"volume\":{{\"handle\":\"h\"}},\"provisioning\":{{\"ready\":{ready}}}}}}}\n"
            )
        };
        let run = |raw: String, id: &str| {
            read_stream(
                raw.as_bytes(),
                id,
                &mut |_| ControlFlow::Continue(()),
                ready,
            )
        };
        assert!(run(frame("a", true), "a").is_ok());
        assert!(run(frame("a", false), "a").is_err());
        assert!(run(frame("a", true), "b").is_err());
        // joined to an early start, which says first that it recorded it
        let early = frame("a", false)
            .replacen("\"result\"", "\"progress\"", 1)
            .replacen("\"result\"", "\"message\":\"\",\"session\"", 1);
        assert!(run(early.clone() + &frame("a", true), "a").is_ok());
        let first = read_stream(
            early.as_bytes(),
            "a",
            &mut |_| ControlFlow::Continue(()),
            recorded,
        );
        assert!(first.is_ok());
    }

    #[test]
    fn volume_creation_retry_accepts_effective_project_after_move() {
        let mut request = chosen_by_labels();
        request.project_id = Some("b".repeat(32));
        let original = serde_json::json!({"id":request.id,"cwd":"/v","status":"idle",
            "updated":"2026-10-25T00:00:00Z","project_id":request.project_id,
            "volume":{"handle":"h"},"provisioning":{"ready":true}});
        let change = ev_protocol::ProjectAssociation {
            request_id: "d".repeat(32),
            expected_revision: 0,
            project_id: "c".repeat(32),
        };
        let ack = serde_json::json!({"seq":2,"project":{"request":change,"revision":1,"current_revision":1,"current_project_id":change.project_id}});
        let mut moved = original.clone();
        moved["project_id"] = change.project_id.clone().into();
        moved["project_revision"] = 1.into();
        let frame = |result| format!("{}\n", serde_json::json!({"type":"result","result":result}));
        let (client, task) =
            crate::tests::server(vec![frame(original), ack.to_string(), frame(moved)]);
        client
            .create_volume_session(&request, |_| ControlFlow::Continue(()))
            .unwrap();
        client.associate_project(&request.id, &change).unwrap();
        let retried = client.create_volume_session(&request, |_| ControlFlow::Continue(()));
        let requests = task.join().unwrap();
        assert_eq!(requests[0].1, requests[2].1);
        assert_eq!(retried.unwrap().project_id, Some(change.project_id));
    }

    #[test]
    fn older_servers_give_an_actionable_jira_input_refusal() {
        let mut request = chosen_by_labels();
        request.inputs.push(
            VolumeInput::parse("ticket=jira:https://acme.atlassian.net/browse/PAY-1").unwrap(),
        );
        let frame = serde_json::json!({"type":"error","message":"unknown field `jira`, expected `name`","code":"invalid","status":400});
        let (client, task) = crate::tests::server(vec![format!("{frame}\n")]);
        let error = client
            .create_volume_session(&request, |_| ControlFlow::Continue(()))
            .unwrap_err();
        assert!(error.to_string().contains("upgrade the server"), "{error}");
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].1["inputs"][0],
            serde_json::json!({"name":"ticket","jira":"https://acme.atlassian.net/browse/PAY-1"})
        );
    }

    #[test]
    fn github_issue_inputs_keep_their_type_on_an_older_server() {
        let mut request = chosen_by_labels();
        let url = "https://github.com/owner/repo/issues/42";
        request
            .inputs
            .push(VolumeInput::parse(&format!("issue=github-issue:{url}")).unwrap());
        let frame = serde_json::json!({"type":"error","message":"unknown field `github_issue`, expected `name`","code":"invalid","status":400});
        let (client, task) = crate::tests::server(vec![format!("{frame}\n")]);
        let error = client
            .create_volume_session(&request, |_| ControlFlow::Continue(()))
            .unwrap_err();
        assert!(error.to_string().contains("upgrade the server"), "{error}");
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].1["inputs"][0],
            serde_json::json!({"name":"issue","github_issue":url})
        );
    }

    fn chosen_by_labels() -> VolumeSessionCreate {
        VolumeSessionCreate {
            project_id: None,
            labels: None,
            id: "a".repeat(32),
            inputs: Vec::new(),
            settings: ev_protocol::Settings::default(),
            pod: Some(PodRequest {
                on: [("gpu".to_owned(), "l4".to_owned())].into(),
                ..PodRequest::default()
            }),
        }
    }

    #[test]
    fn labels_go_with_the_pod_request() {
        let id = "a".repeat(32);
        let result = format!(
            "{{\"type\":\"result\",\"result\":{{\"id\":\"{id}\",\"cwd\":\"/v\",\"status\":\"idle\",\"updated\":\"2026-10-24T00:00:00Z\",\"volume\":{{\"handle\":\"h\"}},\"provisioning\":{{\"ready\":true}}}}}}\n"
        );
        let (client, task) = crate::tests::server(vec![result]);
        client
            .create_volume_session(&chosen_by_labels(), |_| ControlFlow::Continue(()))
            .unwrap();
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].0.starts_with("POST /v1/volume-sessions "));
        assert_eq!(
            requests[0].1["pod"],
            serde_json::json!({"context":"","on":{"gpu":"l4"}})
        );
    }

    #[test]
    fn organizational_labels_go_on_volume_create() {
        let mut request = chosen_by_labels();
        // The new field is absent on unlabeled requests to older servers.
        assert!(
            serde_json::to_value(&request)
                .unwrap()
                .get("labels")
                .is_none()
        );
        request.labels = Some(vec![ev_protocol::session_labels::Label {
            id: "b".repeat(32),
            name: "release".into(),
        }]);
        let result = serde_json::json!({"type":"result", "result": {
            "id": request.id, "cwd":"/v", "status":"idle", "updated":"2026-10-24T00:00:00Z",
            "volume":{"handle":"h"}, "provisioning":{"ready":true}
        }});
        let (client, task) = crate::tests::server(vec![format!("{result}\n")]);
        client
            .create_volume_session_early(&request, |_| ControlFlow::Continue(()))
            .unwrap();
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .0
                .starts_with("POST /v1/volume-sessions?early=true ")
        );
        assert_eq!(requests[0].1["labels"], serde_json::json!(request.labels));
        assert_eq!(requests[0].1["inputs"], serde_json::json!(request.inputs));
    }

    #[test]
    fn volume_session_reads_defaults_in_one_request() {
        let info = serde_json::json!({"api":ev_protocol::API,"build":"","name":"",
            "defaults":{"provider":"test"},"capabilities":[]});
        let (client, task) = crate::tests::server(vec![info.to_string()]);
        let request = client.volume_session_request(Vec::new()).unwrap();
        assert_eq!(request.settings.provider, "test");
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].0.starts_with("GET /v1/info "));
    }

    #[test]
    fn pools_are_listed_fresh_on_request() {
        let (client, task) = crate::tests::server(vec![
            r#"{"pools":[{"name":"gpu","status":"ok","sessions":2}]}"#.into(),
        ]);
        let pools = client.compute(true).unwrap();
        assert_eq!((pools[0].name.as_str(), pools[0].sessions), ("gpu", 2));
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .0
                .starts_with("GET /v1/compute-pools?refresh=true ")
        );
    }
}
