//! Requests to GitHub, and its answers read within their size limit.
use super::{
    Access, Service, Settings, WatchCache, check, graphql_path, rate_limited, transport_error, warm,
};
use crate::{Result, SessionError};
use reqwest::{
    Method, StatusCode,
    header::{ETAG, HeaderMap, IF_NONE_MATCH, LINK},
};
use serde_json::Value;
use std::sync::Mutex;

/// An answer from GitHub whose body is not yet decoded.
pub(super) struct RawAnswer {
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) bytes: Vec<u8>,
}

impl RawAnswer {
    /// The body as JSON, or null if it is not.
    pub(super) fn decode(self) -> Answer {
        Answer {
            status: self.status,
            headers: self.headers,
            body: serde_json::from_slice(&self.bytes).unwrap_or(Value::Null),
        }
    }
}

/// An answer from GitHub.
#[derive(Clone)]
pub(crate) struct Answer {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Value,
}

impl Answer {
    /// The next page, from the `Link` header.
    pub(super) fn next_page(&self) -> Option<u32> {
        next_page(&self.headers)
    }

    pub(super) fn last_page(&self) -> Option<u32> {
        linked_page(&self.headers, "last")
    }
}

pub(super) fn next_page(headers: &HeaderMap) -> Option<u32> {
    linked_page(headers, "next")
}

fn linked_page(headers: &HeaderMap, rel: &str) -> Option<u32> {
    let link = headers.get("link")?.to_str().ok()?;
    let relation = format!("rel=\"{rel}\"");
    link.split(',').find_map(|part| {
        let (target, metadata) = part.split_once(';')?;
        if !metadata.contains(&relation) {
            return None;
        }
        let target = target.trim().trim_start_matches('<').trim_end_matches('>');
        let query = target.split_once('?')?.1;
        query.split('&').find_map(|pair| {
            pair.strip_prefix("page=")
                .and_then(|page| page.parse::<u32>().ok())
        })
    })
}

/// Why a request to GitHub has no answer.
#[derive(Debug)]
pub(crate) enum Transport {
    /// No connection was made, so nothing was sent.
    NotSent,
    /// The request may have reached GitHub; its outcome is unknown.
    Lost(String),
}

impl Service {
    /// REST reads can retry a dropped connection; writes are sent once.
    pub(super) async fn request(
        &self,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> std::result::Result<Answer, Transport> {
        self.request_bytes(settings, method, path, query, body)
            .await
            .map(RawAnswer::decode)
    }

    pub(super) async fn request_bytes(
        &self,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> std::result::Result<RawAnswer, Transport> {
        let read = method == Method::GET;
        Self::send_github(
            self.github_request(settings, method, path, query),
            body,
            read,
        )
        .await
    }

    pub(super) async fn graphql_read(
        &self,
        settings: &Settings,
        body: &Value,
    ) -> std::result::Result<Answer, Transport> {
        self.graphql(true, settings, body).await
    }

    pub(super) async fn graphql_mutation(
        &self,
        settings: &Settings,
        body: &Value,
    ) -> std::result::Result<Answer, Transport> {
        self.graphql(false, settings, body).await
    }

    async fn graphql(
        &self,
        read: bool,
        settings: &Settings,
        body: &Value,
    ) -> std::result::Result<Answer, Transport> {
        let client = if read { &self.client } else { &self.mutations };
        let request =
            Self::build_github_request(client, settings, Method::POST, graphql_path(settings), &[]);
        Self::send_github(request, Some(body), read)
            .await
            .map(RawAnswer::decode)
    }

    pub(super) async fn send_github(
        mut request: reqwest::RequestBuilder,
        body: Option<&Value>,
        read: bool,
    ) -> std::result::Result<RawAnswer, Transport> {
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(serde_json::to_vec(body).unwrap_or_default());
        }
        let response = if read {
            send_read(request).await
        } else {
            request.send().await
        };
        let response = response.map_err(|error| {
            if error.is_connect() {
                Transport::NotSent
            } else {
                Transport::Lost(error.without_url().to_string())
            }
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = read_bounded(response, 16 << 20)
            .await
            .map_err(Transport::Lost)?;
        Ok(RawAnswer {
            status,
            headers,
            bytes,
        })
    }

    pub(super) fn github_request(
        &self,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
    ) -> reqwest::RequestBuilder {
        let client = if method == Method::GET {
            &self.client
        } else {
            &self.mutations
        };
        Self::build_github_request(client, settings, method, path, query)
    }

    fn build_github_request(
        client: &reqwest::Client,
        settings: &Settings,
        method: Method,
        path: &str,
        query: &[(&str, String)],
    ) -> reqwest::RequestBuilder {
        let url = format!("{}{path}", settings.api_url.trim_end_matches('/'));
        client
            .request(method, &url)
            .query(query)
            .bearer_auth(settings.token.trim())
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
    }

    pub(super) async fn read_json(
        &self,
        settings: &Settings,
        credential: &str,
        path: &str,
        query: &[(&str, String)],
        watch: Option<&Mutex<WatchCache>>,
    ) -> Result<Answer> {
        let Some(watch) = watch else {
            return self
                .request(settings, Method::GET, path, query, None)
                .await
                .map_err(transport_error);
        };
        if let Some(error) = crate::lock(watch).wait_error() {
            return Err(error);
        }
        let key = (
            credential.to_owned(),
            path.to_owned(),
            query
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        );
        let etag = crate::lock(watch)
            .answers
            .get(&key)
            .map(|(answer, _)| answer)
            .filter(|answer| {
                // A new discussion page changes Link but not the full page's body or ETag.
                !(answer.next_page().is_none()
                    && answer.body.as_array().is_some_and(|rows| {
                        query.iter().any(|(name, value)| {
                            *name == "per_page" && value.parse::<usize>().ok() == Some(rows.len())
                        })
                    }))
            })
            .and_then(|answer| answer.headers.get(ETAG).cloned());
        let mut request = self.github_request(settings, Method::GET, path, query);
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = send_read(request).await.map_err(|error| {
            if error.is_connect() {
                transport_error(Transport::NotSent)
            } else {
                transport_error(Transport::Lost(error.without_url().to_string()))
            }
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        // Even a dropped body can carry an authoritative backoff in the headers.
        let bytes = read_bounded(response, 16 << 20).await;
        let answer = Answer {
            status,
            headers,
            body: bytes
                .as_ref()
                .ok()
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or(Value::Null),
        };
        if let (_, Some(until)) = warm::Rate::feedback(&answer) {
            let mut cache = crate::lock(watch);
            cache.blocked_until = cache.blocked_until.max(Some(until));
        }
        bytes.map_err(|error| transport_error(Transport::Lost(error)))?;
        if status == StatusCode::NOT_MODIFIED
            && let Some((previous, used)) = crate::lock(watch).answers.get_mut(&key)
        {
            // Keep pagination metadata when a 304 doesn't repeat it.
            for name in [ETAG, LINK] {
                if let Some(value) = answer.headers.get(&name) {
                    previous.headers.insert(name, value.clone());
                }
            }
            *used = true;
            return Ok(previous.clone());
        }
        if answer.status.is_success() && !answer.body.is_null() && answer.headers.contains_key(ETAG)
        {
            crate::lock(watch)
                .answers
                .insert(key, (answer.clone(), true));
        } else if answer.status.is_success()
            || (matches!(answer.status.as_u16(), 401 | 403 | 404 | 410) && !rate_limited(&answer))
        {
            crate::lock(watch).answers.remove(&key);
        }
        Ok(answer)
    }

    /// A read of the repository: transport failures and refusals are errors.
    pub(crate) async fn get(
        &self,
        access: &Access,
        rest: &str,
        query: &[(&str, String)],
        what: &str,
    ) -> Result<Answer> {
        let answer = self
            .read_json(
                &access.settings,
                &access.credential,
                &access.repo_path(rest),
                query,
                access.watch.as_deref(),
            )
            .await?;
        if rest == "/pulls" {
            self.note_pull_list_denial(access, &answer);
        }
        let answer = check(answer, what)?;
        // `request` reads a corrupt body as null, which no read answers:
        // taken as data, it would pass for an empty item.
        if answer.body.is_null() {
            return Err(SessionError::unavailable(format!(
                "GitHub returned an unreadable answer for {what}"
            )));
        }
        Ok(answer)
    }

    /// Every page of a list, up to `pages`. The flag says whether the list
    /// ended within them.
    pub(super) async fn all_pages(
        &self,
        access: &Access,
        rest: &str,
        query: &[(&str, String)],
        what: &str,
        pages: u32,
    ) -> Result<(Vec<Value>, bool)> {
        let mut items = Vec::new();
        let mut page = 1;
        for _ in 0..pages {
            let mut query = query.to_vec();
            query.push(("per_page", "100".into()));
            query.push(("page", page.to_string()));
            let answer = self.get(access, rest, &query, what).await?;
            let rows = answer.body.as_array().ok_or_else(|| {
                SessionError::unavailable(format!("GitHub returned unreadable {what}"))
            })?;
            items.extend(rows.iter().cloned());
            match answer.next_page() {
                Some(next) if next > page => page = next,
                _ => return Ok((items, true)),
            }
        }
        Ok((items, false))
    }
}

pub(super) enum BoundedReadError {
    Transport(reqwest::Error),
    TooLarge,
}

impl BoundedReadError {
    fn message(self) -> String {
        match self {
            Self::Transport(error) => error.without_url().to_string(),
            Self::TooLarge => "GitHub's answer exceeds its size limit".into(),
        }
    }
}

// A peer can close a pooled connection before the response headers. Only
// replay a read, not an HTTP refusal, a failed connect, or a timeout.
pub(super) async fn send_read(
    request: reqwest::RequestBuilder,
) -> reqwest::Result<reqwest::Response> {
    let Some(attempt) = request.try_clone() else {
        return request.send().await;
    };
    match attempt.send().await {
        Err(error) if error.is_request() && !error.is_connect() && !error.is_timeout() => {
            request.send().await
        }
        result => result,
    }
}

pub(super) async fn read_bounded(
    response: reqwest::Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, String> {
    read_bounded_classified(response, limit)
        .await
        .map_err(BoundedReadError::message)
}

pub(super) async fn read_bounded_classified(
    mut response: reqwest::Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, BoundedReadError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(BoundedReadError::Transport)?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(BoundedReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
