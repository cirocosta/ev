use super::Service;
use crate::{Result, SessionError};
use serde_json::{Value, json};

impl Service {
    /// Capture an issue from the configured web origin through the ev
    /// server's API credential. Keep issue content and comments, without
    /// the viewer's permission or available write actions.
    pub(crate) async fn capture_issue(&self, raw: &str) -> Result<(String, Vec<u8>)> {
        let (url, owner, name, number) = ev_protocol::github_issue_url(raw).ok_or_else(|| {
            SessionError::invalid(
                "expected a GitHub issue URL without credentials, query or fragment",
            )
        })?;
        let settings = self.settings()?;
        let web = reqwest::Url::parse(&settings.web_url)
            .map_err(|_| SessionError::invalid("the GitHub web origin is invalid"))?;
        if url.origin() != web.origin() {
            return Err(SessionError::invalid(
                "the GitHub issue input must use the server's configured GitHub web origin",
            ));
        }
        let access = self.access_configured(&owner, &name, settings).await?;
        let url = url.to_string();
        let (mut item, comments, complete) = self.issue_content(&access, number, false).await?;
        if item["number"].as_u64() != Some(number) {
            return Err(SessionError::unavailable(
                "GitHub returned a different issue",
            ));
        }
        item["html_url"] = json!(url);
        let capture = json!({
            "source": "github_issue",
            "url": url,
            "repository": access.repository(),
            "issue": item,
            "comments": comments,
            "complete": complete,
        });
        // Guard the stored data as well as the input URL. An upstream
        // response may have echoed the credential in arbitrary text.
        let token = access.settings.token.trim();
        if !token.is_empty() && matches_secret(&capture, token) {
            return Err(SessionError::unavailable(
                "GitHub returned an issue containing credentials",
            ));
        }
        Ok((url, serde_json::to_vec_pretty(&capture)?))
    }
}

fn matches_secret(value: &Value, secret: &str) -> bool {
    match value {
        Value::String(value) => value.contains(secret),
        Value::Array(items) => items.iter().any(|item| matches_secret(item, secret)),
        Value::Object(fields) => fields.values().any(|value| matches_secret(value, secret)),
        _ => false,
    }
}
