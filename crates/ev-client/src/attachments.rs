//! Configured Git attachment transport. Observation never starts acquisition.
use crate::{Client, Error, HEAD_TIMEOUT, answer, decode, encode, escape, http};
use ev_protocol::{AttachRequest, AttachmentOperation, GitSource, SourceMutation};
pub use ev_protocol::{AttachmentSubmission, GitSourceRecord, WorkspaceInspection};

impl Client {
    pub fn require_git_attachments(&self) -> Result<(), Error> {
        if self
            .info()?
            .capabilities
            .iter()
            .any(|c| c == ev_protocol::GIT_ATTACHMENTS)
        {
            Ok(())
        } else {
            Err(Error::Invalid("upgrade the executing server for configured-git-attachments-v1; no legacy fallback".into()))
        }
    }

    pub fn git_sources(&self) -> Result<Vec<GitSource>, Error> {
        self.require_git_attachments()?;
        self.get_json("/v1/git-sources")
    }
    pub fn git_source(&self, id: &str) -> Result<GitSourceRecord, Error> {
        self.require_git_attachments()?;
        self.get_json(&format!("/v1/git-sources/{}", escape(id)))
    }
    pub fn mutate_git_source(&self, mutation: &SourceMutation) -> Result<GitSourceRecord, Error> {
        self.require_git_attachments()?;
        let (method, path, body) = match mutation {
            SourceMutation::Create { source } => {
                ("POST", "/v1/git-sources".into(), encode(source)?)
            }
            SourceMutation::Update { source, .. } => (
                "PUT",
                format!("/v1/git-sources/{}", escape(&source.id)),
                encode(mutation)?,
            ),
            SourceMutation::Remove {
                id,
                expected_revision,
            } => (
                "DELETE",
                format!("/v1/git-sources/{}", escape(id)),
                encode(&serde_json::json!({"expected_revision":expected_revision}))?,
            ),
        };
        let response = http::request(
            &self.endpoint,
            method,
            &path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                bytes: &body,
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        decode(&path, &answer(response, &path)?)
    }
    pub fn workspace_inspect(&self, session: &str) -> Result<WorkspaceInspection, Error> {
        self.require_git_attachments()?;
        self.get_json(&format!("/v1/sessions/{}/workspace", escape(session)))
    }
    /// Keep this complete request after any lost response. Resend the identical
    /// operation and payload, never a fresh operation identity.
    pub fn workspace_attach(
        &self,
        session: &str,
        request: &AttachRequest,
    ) -> Result<AttachmentSubmission, Error> {
        request.validate().map_err(Error::Invalid)?;
        self.require_git_attachments()?;
        self.send(
            &format!("/v1/sessions/{}/workspace/attachments", escape(session)),
            request,
        )
    }
    pub fn volume_operation_get(
        &self,
        session: &str,
        operation: &str,
    ) -> Result<AttachmentOperation, Error> {
        self.require_git_attachments()?;
        self.get_json(&operation_path(session, operation))
    }
    pub fn volume_operation_cancel(
        &self,
        session: &str,
        operation: &str,
    ) -> Result<AttachmentOperation, Error> {
        self.require_git_attachments()?;
        self.send(
            &format!("{}/cancel", operation_path(session, operation)),
            &serde_json::json!({}),
        )
    }
    pub fn volume_operation_retry(
        &self,
        session: &str,
        operation: &str,
    ) -> Result<AttachmentSubmission, Error> {
        self.require_git_attachments()?;
        self.send(
            &format!("{}/retry", operation_path(session, operation)),
            &serde_json::json!({}),
        )
    }
}
fn operation_path(session: &str, operation: &str) -> String {
    format!(
        "/v1/sessions/{}/workspace/operations/{}",
        escape(session),
        escape(operation)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::general_tests::server;
    #[test]
    fn unsupported_server_never_falls_back() {
        let (client, task) = server(vec![r#"{"api":7,"capabilities":[]}"#.into()]);
        assert!(
            client
                .git_sources()
                .unwrap_err()
                .to_string()
                .contains("no legacy fallback")
        );
        assert_eq!(task.join().unwrap().len(), 1);
    }
    #[test]
    fn revisioned_source_update_keeps_expected_revision_and_route() {
        let source = GitSource {
            id: "source".into(),
            revision: 2,
            alias: "renamed".into(),
            endpoint: "https://example.invalid/repo".into(),
            default_branch: "main".into(),
        };
        let mutation = SourceMutation::Update {
            source: source.clone(),
            expected_revision: 1,
        };
        let (client, task) = server(vec![
            r#"{"api":7,"capabilities":["configured-git-attachments-v1"]}"#.into(),
            serde_json::json!({"source":source,"removed":false}).to_string(),
        ]);
        let result = client.mutate_git_source(&mutation).unwrap();
        assert_eq!(result.source, source);
        let requests = task.join().unwrap();
        assert!(requests[1].0.starts_with("PUT /v1/git-sources/source "));
        assert_eq!(requests[1].1, serde_json::to_value(mutation).unwrap());
    }
    #[test]
    fn attach_response_loss_retains_payload_and_observation_is_read_only() {
        let request = AttachRequest {
            operation: "stable+op".into(),
            source: GitSource {
                id: "source".into(),
                revision: 1,
                alias: "api".into(),
                endpoint: "https://example.invalid/api".into(),
                default_branch: "main".into(),
            },
            server: "selected".into(),
            branch: "main".into(),
            destination: "api".into(),
        };
        let mut nested = request.clone();
        nested.destination = "services/api".into();
        let offline = Client::new(crate::Endpoint::Socket("/nonexistent".into()), "test");
        assert!(matches!(
            offline.workspace_attach("session", &nested),
            Err(Error::Invalid(_))
        ));
        let operation = AttachmentOperation {
            request: request.clone(),
            binding: None,
            phase: ev_protocol::AttachmentPhase::Accepted,
            commit: None,
            instance: None,
            error: None,
            retryable: false,
            reconciliation_required: false,
        };
        let info = r#"{"api":7,"capabilities":["configured-git-attachments-v1"]}"#.to_owned();
        let accepted =
            serde_json::json!({"operation":operation,"scheduling_error":"capacity unavailable"})
                .to_string();
        let (client, task) = server(vec![
            info.clone(),
            String::new(),
            info.clone(),
            accepted,
            info,
            serde_json::to_string(&operation).unwrap(),
        ]);
        assert!(client.workspace_attach("session", &request).is_err());
        let submission = client.workspace_attach("session", &request).unwrap();
        assert!(submission.scheduling_error.is_some());
        assert_eq!(
            submission.operation.phase,
            ev_protocol::AttachmentPhase::Accepted
        );
        assert_eq!(
            client.volume_operation_get("session", "stable+op").unwrap(),
            operation
        );
        let requests = task.join().unwrap();
        assert_eq!(requests[1].1, requests[3].1);
        assert!(
            requests[1]
                .0
                .starts_with("POST /v1/sessions/session/workspace/attachments ")
        );
        assert!(
            requests[5]
                .0
                .starts_with("GET /v1/sessions/session/workspace/operations/stable%2Bop ")
        );
    }
}
