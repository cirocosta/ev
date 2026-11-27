pub(super) mod previews;
pub use previews::PreviewRequest;

use super::{Answer, Service, check, read_bounded};
use crate::{ErrorCode, Result, SessionError};
use bytes::Bytes;
use reqwest::{StatusCode, Url};
use serde_json::{Value, json};

pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

impl Service {
    async fn attachment_access(&self, owner: &str, name: &str) -> Result<super::Access> {
        if !super::valid_segment(owner) || !super::valid_segment(name) {
            return Err(SessionError::invalid("a repository is owner/name"));
        }
        let settings = self.settings()?;
        // Access resolution itself may send a bearer token to /user.
        if settings.api_url.trim_end_matches('/') != "https://api.github.com"
            || settings.web_url.trim_end_matches('/') != "https://github.com"
        {
            return Err(SessionError::invalid(
                "image attachments require a GitHub.com repository",
            ));
        }
        self.access_configured(owner, name, settings).await
    }

    /// Uploads an image to GitHub's repository-scoped asset host.
    pub async fn upload_image(&self, owner: &str, name: &str, bytes: Bytes) -> Result<Value> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(SessionError::invalid(
                "GitHub images must be 10 MiB or smaller",
            ));
        }
        let access = self.attachment_access(owner, name).await?;
        let settings = &access.settings;
        let image = crate::blobs::describe(&bytes)?;
        let mime = image["mime"].as_str().unwrap_or_default();
        let filename = match mime {
            "image/png" => "image.png",
            "image/jpeg" => "image.jpg",
            "image/gif" => "image.gif",
            _ => return Err(SessionError::invalid("unsupported image format")),
        };
        let repo = self.get(&access, "", &[], "the repository").await?.body;
        let permissions = &repo["permissions"];
        if !["admin", "maintain", "push"]
            .into_iter()
            .any(|level| permissions[level].as_bool() == Some(true))
        {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "attaching images requires repository write access",
            ));
        }
        let id = repo["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(|| SessionError::unavailable("GitHub did not return the repository ID"))?;
        let response = self
            .client
            .post("https://uploads.github.com/user-attachments/assets")
            .query(&[
                ("name", filename.to_owned()),
                ("content_type", mime.to_owned()),
                ("repository_id", id.to_string()),
            ])
            .bearer_auth(settings.token.trim())
            .header("content-type", "application/octet-stream")
            .header("accept", "application/vnd.github+json")
            .body(bytes)
            .send()
            .await
            .map_err(|_| {
                SessionError::unavailable("the connection to GitHub's image uploader failed")
            })?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = read_bounded(response, 64 * 1024)
            .await
            .map_err(SessionError::unavailable)?;
        let answer = Answer {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        };
        if answer.status == StatusCode::NOT_FOUND {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "GitHub refused image upload with the server's credential",
            ));
        }
        let body = check(answer, "the image upload")?.body;
        let url = asset_url(body["url"].as_str().unwrap_or_default())
            .ok_or_else(|| SessionError::unavailable("GitHub did not return an image URL"))?;
        Ok(json!({ "url": url.as_str() }))
    }
}

fn asset_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .path()
            .strip_prefix("/user-attachments/assets/")
            .is_some_and(|asset| !asset.is_empty()))
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::asset_url;

    #[test]
    fn accepts_only_a_github_asset_url() {
        assert!(asset_url("https://github.com/user-attachments/assets/123").is_some());
        assert!(asset_url("https://github.com/user-attachments/assets/").is_none());
        assert!(asset_url("https://github.com.example/user-attachments/assets/123").is_none());
        assert!(
            asset_url("https://github.com@other.example/user-attachments/assets/123").is_none()
        );
        assert!(asset_url("http://github.com/user-attachments/assets/123").is_none());
    }
}
