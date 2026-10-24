//! Configured Git transport. Called only from the blocking route dispatcher.
use axum::response::Response;
use ev_protocol::{AttachRequest, GitSource, SourceMutation};
use serde::Deserialize;
use serde_json::json;

use crate::{
    App, ServerError,
    api::{decode, json_response, require_trusted},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    expected_revision: u64,
}

pub(crate) fn sources(
    app: &App,
    method: &str,
    id: Option<&str>,
    body: &[u8],
) -> Result<Response, ServerError> {
    let decoded_id = id.map(segment);
    let id = decoded_id.as_deref();
    let catalog = app.sessions.git_sources()?;
    match (method, id) {
        ("GET", None) => Ok(json_response(json!(catalog.list()?))),
        ("GET", Some(id)) => Ok(json_response(json!(catalog.inspect(id)?))),
        ("POST", None) => {
            require_trusted(app)?;
            let source: GitSource = decode(
                body,
                &["id", "revision", "alias", "endpoint", "default_branch"],
            )?;
            Ok(json_response(json!(
                catalog.mutate(SourceMutation::Create { source }, true)?
            )))
        }
        ("PUT", Some(id)) => {
            require_trusted(app)?;
            let mutation: SourceMutation =
                serde_json::from_slice(body).map_err(|e| ServerError::invalid(e.to_string()))?;
            if !matches!(&mutation, SourceMutation::Update { source, .. } if source.id == id) {
                return Err(ServerError::invalid(
                    "expected update of the route's source identity",
                ));
            }
            Ok(json_response(json!(catalog.mutate(mutation, true)?)))
        }
        ("DELETE", Some(id)) => {
            require_trusted(app)?;
            let revision: Revision = decode(body, &["expected_revision"])?;
            Ok(json_response(json!(catalog.mutate(
                SourceMutation::Remove {
                    id: id.into(),
                    expected_revision: revision.expected_revision
                },
                true
            )?)))
        }
        _ => Err(ServerError::not_found("unknown Git source operation")),
    }
}

pub(crate) fn workspace(
    app: &App,
    method: &str,
    id: &str,
    tail: &[&str],
    client: &str,
    body: &[u8],
) -> Result<Response, ServerError> {
    let decoded: Vec<_> = tail.iter().map(|part| segment(part)).collect();
    let tail: Vec<_> = decoded.iter().map(String::as_str).collect();
    let tail = tail.as_slice();
    match (method, tail) {
        ("GET", []) => return Ok(json_response(json!(app.sessions.attachment_inspect(id)?))),
        ("GET", ["operations", operation]) => {
            let inspection = app.sessions.attachment_inspect(id)?;
            let op = inspection
                .operation
                .filter(|op| op.request.operation == *operation)
                .ok_or_else(|| ServerError::not_found("attachment operation not found"))?;
            return Ok(json_response(json!(op)));
        }
        _ => {}
    }
    let session = app.sessions.get(id)?;
    match (method, tail) {
        ("POST", ["attachments"]) => {
            let mut request: AttachRequest = decode(
                body,
                &["operation", "source", "server", "branch", "destination"],
            )?;
            // transport supplies the executing host, never the caller's assertion.
            app.targets.origin_name().clone_into(&mut request.server);
            Ok(json_response(json!(
                session.attachment_attach(client, request)?
            )))
        }
        ("POST", ["operations", operation, action @ ("retry" | "cancel")]) => {
            let inspection = session.attachment_inspect()?;
            let operation = inspection
                .operation
                .filter(|op| op.request.operation == *operation)
                .ok_or_else(|| ServerError::not_found("attachment operation not found"))?;
            if *action == "cancel" {
                return Ok(json_response(json!(session.attachment_cancel(client)?)));
            }
            let operation = if matches!(
                operation.phase,
                ev_protocol::AttachmentPhase::Accepted | ev_protocol::AttachmentPhase::Provisioning
            ) {
                operation
            } else {
                session.attachment_retry(client)?
            };
            let scheduling_error = session.attachment_start(client).err().map(|e| e.message);
            Ok(json_response(
                json!({"operation": operation, "scheduling_error": scheduling_error}),
            ))
        }
        _ => Err(ServerError::not_found("unknown workspace operation")),
    }
}

fn segment(value: &str) -> String {
    // path segments do not treat a literal plus as a form-encoded space.
    let encoded = format!("value={}", value.replace('+', "%2B"));
    url::form_urlencoded::parse(encoded.as_bytes())
        .next()
        .map_or_else(String::new, |(_, value)| value.into_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn route_identity_decoding_preserves_literal_plus_and_encoded_slash() {
        assert_eq!(super::segment("team%2Frepo%2Bname"), "team/repo+name");
        assert_eq!(super::segment("a+b"), "a+b");
    }
}
