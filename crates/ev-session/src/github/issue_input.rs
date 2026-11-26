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
        let mut detail = self.issue_detail(&access, number).await?;
        let mut item = detail["item"]
            .as_object_mut()
            .filter(|item| item.get("number").and_then(Value::as_u64) == Some(number))
            .map(std::mem::take)
            .ok_or_else(|| SessionError::unavailable("GitHub returned a different issue"))?;
        item.remove("actions");
        item.insert("html_url".into(), json!(url));
        let capture = json!({
            "source": "github_issue",
            "url": url,
            "repository": access.repository(),
            "issue": item,
            "comments": detail["comments"].take(),
            "complete": detail["complete"].take(),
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
