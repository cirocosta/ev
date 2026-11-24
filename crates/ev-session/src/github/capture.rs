//! A pull request captured as a session input: its description, every page
//! of its discussion, and the pins of its base and head commits.
//!
//! Discussion may change between pages while the code stays put, so the
//! capture records when it was read and does not claim to be a snapshot of
//! one instant. The commits are pinned: the caller fetches the head and
//! reads the pins again, and a moved pull request is captured afresh.
use super::{Access, Service, comment, review, strip_marker, text, user};
use crate::{Result, SessionError};
use reqwest::Method;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Pages read from each kind of discussion; a longer one fails the capture
/// rather than record part of it.
const CAPTURE_PAGES: u32 = 50;

/// A pull request named by its web address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRef {
    pub owner: String,
    pub name: String,
    pub number: u64,
}

impl PullRef {
    /// `https://github.com/OWNER/NAME/pull/N`, on the configured host.
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url.trim().strip_prefix("https://")?;
        let mut parts = rest.split(['/', '?', '#']);
        let _host = parts.next()?;
        let owner = parts.next()?;
        let name = parts.next()?;
        if parts.next()? != "pull" {
            return None;
        }
        let number: u64 = parts.next()?.parse().ok().filter(|n| *n > 0)?;
        (super::valid_segment(owner) && super::valid_segment(name)).then(|| Self {
            owner: owner.into(),
            name: name.into(),
            number,
        })
    }
}

/// What a capture read, before its commits are fetched.
#[derive(Debug)]
pub struct Captured {
    pub repository: String,
    /// The base repository's credential-free clone address, which serves
    /// the pull request's head under `refs/pull/N/head`, forks included.
    pub endpoint: String,
    pub number: u64,
    pub base_ref: String,
    pub base_sha: String,
    pub head_sha: String,
    /// `pull-request.md`, `metadata.json`, `conversation.json` and
    /// `reviews.json`.
    pub files: Vec<(&'static str, Vec<u8>)>,
}

impl Service {
    /// Read a pull request and all of its discussion. The web address must
    /// be on the configured host and name an authorized repository.
    pub async fn capture(&self, url: &str) -> Result<Captured> {
        let pull = self.pull_ref(url)?;
        let access = self.access(&pull.owner, &pull.name).await?;
        let number = pull.number;
        let detail = self
            .get(
                &access,
                &format!("/pulls/{number}"),
                &[],
                "the pull request",
            )
            .await?
            .body;
        let base_sha = text(&detail["base"], "sha").to_owned();
        let head_sha = text(&detail["head"], "sha").to_owned();
        let base_ref = text(&detail["base"], "ref").to_owned();
        let endpoint = text(&detail["base"]["repo"], "clone_url").to_owned();
        if !ev_protocol::is_lower_hex(&base_sha, 40)
            || !ev_protocol::is_lower_hex(&head_sha, 40)
            || base_ref.is_empty()
            || endpoint.is_empty()
        {
            return Err(SessionError::unavailable(
                "GitHub returned a pull request without its commits",
            ));
        }
        let pages = |rest: String, what: &'static str| {
            let access = &access;
            async move {
                let (rows, complete) = self
                    .all_pages(access, &rest, &[], what, CAPTURE_PAGES)
                    .await?;
                if !complete {
                    return Err(SessionError::unavailable(format!(
                        "the pull request has more {what} than a capture reads"
                    )));
                }
                Ok(rows)
            }
        };
        let (comments, reviews, inline) = tokio::try_join!(
            pages(format!("/issues/{number}/comments"), "comments"),
            pages(format!("/pulls/{number}/reviews"), "reviews"),
            pages(format!("/pulls/{number}/comments"), "review comments"),
        )?;
        let resolution = self.resolution(&access, number).await;
        let captured_at = crate::now();
        let state = super::summary(&detail, super::Kind::Pull)["state"].clone();
        let metadata = json!({
            "url": detail["html_url"],
            "repository": access.repository(),
            "number": number,
            "title": text(&detail, "title"),
            "author": user(&detail["user"]),
            "state": state,
            "base": {"ref": base_ref, "sha": base_sha, "repository": detail["base"]["repo"]["full_name"]},
            "head": {"ref": detail["head"]["ref"], "sha": head_sha, "repository": detail["head"]["repo"]["full_name"]},
            "checkout": "checkout",
            "captured_at": captured_at,
            // pages were read one after another: discussion may be newer
            // than the pinned code, and one page newer than another.
            "discussion": "read page by page after the commits were pinned",
            "thread_resolution": if resolution.is_some() { "known" } else { "unavailable" },
        });
        let markdown = format!(
            "<!-- captured from {} at {captured_at}; written by the pull request's participants -->\n# {}\n\n{}\n",
            text(&detail, "html_url"),
            text(&detail, "title"),
            strip_marker(text(&detail, "body")),
        );
        let conversation: Vec<Value> = comments.iter().map(|c| comment(c, "")).collect();
        let reviews = json!({
            "reviews": reviews.iter().map(review).collect::<Vec<_>>(),
            "threads": threads(&inline, "", resolution.as_deref().unwrap_or_default()),
        });
        let pretty = |value: &Value| serde_json::to_vec_pretty(value).unwrap_or_default();
        Ok(Captured {
            repository: access.repository(),
            endpoint,
            number,
            base_ref,
            base_sha,
            head_sha,
            files: vec![
                ("pull-request.md", markdown.into_bytes()),
                ("metadata.json", pretty(&metadata)),
                ("conversation.json", pretty(&json!(conversation))),
                ("reviews.json", pretty(&reviews)),
            ],
        })
    }

    /// The base and head commits a pull request names now.
    pub async fn pins(&self, url: &str) -> Result<(String, String)> {
        let pull = self.pull_ref(url)?;
        let access = self.access(&pull.owner, &pull.name).await?;
        let detail = self
            .get(
                &access,
                &format!("/pulls/{}", pull.number),
                &[],
                "the pull request",
            )
            .await?
            .body;
        Ok((
            text(&detail["base"], "sha").to_owned(),
            text(&detail["head"], "sha").to_owned(),
        ))
    }

    fn pull_ref(&self, url: &str) -> Result<PullRef> {
        let settings = self.settings()?;
        let host = reqwest::Url::parse(&settings.web_url)
            .ok()
            .and_then(|web| web.host_str().map(str::to_owned))
            .unwrap_or_default();
        let on_host = reqwest::Url::parse(url.trim())
            .is_ok_and(|parsed| parsed.host_str() == Some(host.as_str()));
        PullRef::parse(url).filter(|_| on_host).ok_or_else(|| {
            SessionError::invalid(format!(
                "a pull request input is a web address like https://{host}/OWNER/NAME/pull/NUMBER"
            ))
        })
    }

    /// Whether each review thread is resolved and outdated, by the id of
    /// its first comment. REST does not say; GraphQL does. None when it
    /// could not be read: the threads then say their resolution is unknown.
    pub(super) async fn resolution(
        &self,
        access: &Access,
        number: u64,
    ) -> Option<Vec<(u64, bool, bool)>> {
        let api = access.settings.api_url.trim_end_matches('/');
        let path = api
            .strip_suffix("/api/v3")
            .map_or_else(|| "/graphql".to_owned(), |_| "/../graphql".to_owned());
        let query = "query($owner:String!,$name:String!,$number:Int!,$after:String){repository(owner:$owner,name:$name){pullRequest(number:$number){reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor} nodes{isResolved isOutdated comments(first:1){nodes{databaseId}}}}}}}";
        let mut found = Vec::new();
        let mut after = Value::Null;
        for _ in 0..10 {
            let body = json!({"query": query, "variables": {"owner": access.owner, "name": access.name, "number": number, "after": after}});
            let answer = self
                .request(&access.settings, Method::POST, &path, &[], Some(&body))
                .await
                .ok()?;
            if !answer.status.is_success() || answer.body.get("errors").is_some() {
                return None;
            }
            let threads = &answer.body["data"]["repository"]["pullRequest"]["reviewThreads"];
            for node in threads["nodes"].as_array()? {
                let first = node["comments"]["nodes"][0]["databaseId"].as_u64()?;
                found.push((
                    first,
                    node["isResolved"].as_bool().unwrap_or(false),
                    node["isOutdated"].as_bool().unwrap_or(false),
                ));
            }
            if threads["pageInfo"]["hasNextPage"] != true {
                return Some(found);
            }
            after = threads["pageInfo"]["endCursor"].clone();
        }
        None
    }
}

/// Inline review comments as threads: a first comment and its replies,
/// with the file, side and lines it is anchored to, the commit it was
/// written on, and whether the anchor is outdated or the thread resolved.
pub(crate) fn threads(
    inline: &[Value],
    login: &str,
    resolution: &[(u64, bool, bool)],
) -> Vec<Value> {
    let mut threads: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
    for row in inline {
        let id = row["id"].as_u64().unwrap_or_default();
        let root = row["in_reply_to_id"].as_u64().unwrap_or(id);
        threads.entry(root).or_default().push(row);
    }
    threads
        .into_iter()
        .filter_map(|(root, mut rows)| {
            rows.sort_by_key(|row| row["id"].as_u64().unwrap_or_default());
            let first = rows
                .iter()
                .find(|row| row["id"].as_u64() == Some(root))
                .or(rows.first())?;
            let known = resolution.iter().find(|(id, _, _)| *id == root);
            // REST leaves out the line of an anchor the head no longer has.
            let outdated = known.map_or(first["line"].is_null(), |(_, _, outdated)| *outdated);
            Some(json!({
                "id": root,
                "path": first["path"],
                "side": first["side"],
                "line": first["line"],
                "start_line": first["start_line"],
                "original_line": first["original_line"],
                "commit_id": first["commit_id"],
                "original_commit_id": first["original_commit_id"],
                "outdated": outdated,
                "resolved": known.map(|(_, resolved, _)| *resolved),
                "html_url": first["html_url"],
                "comments": rows.iter().map(|row| {
                    let mut c = comment(row, login);
                    c["diff_hunk"] = row["diff_hunk"].clone();
                    c
                }).collect::<Vec<_>>(),
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_addresses_parse() {
        let pull = PullRef::parse("https://github.com/cirocosta/ev/pull/123").unwrap();
        assert_eq!(
            (pull.owner.as_str(), pull.name.as_str(), pull.number),
            ("cirocosta", "ev", 123)
        );
        assert!(PullRef::parse("https://github.com/cirocosta/ev/pull/123/files").is_some());
        assert!(PullRef::parse("https://github.com/cirocosta/ev").is_none());
        assert!(PullRef::parse("https://github.com/cirocosta/ev/issues/3").is_none());
        assert!(PullRef::parse("http://github.com/cirocosta/ev/pull/3").is_none());
        assert!(PullRef::parse("https://github.com/cirocosta/ev/pull/0").is_none());
    }

    #[test]
    fn replies_join_their_thread_and_outdated_anchors_show() {
        let inline = vec![
            json!({"id": 1, "path": "a.rs", "line": null, "original_line": 4, "original_commit_id": "x", "body": "old"}),
            json!({"id": 2, "in_reply_to_id": 1, "body": "reply"}),
            json!({"id": 3, "path": "b.rs", "line": 9, "body": "new"}),
        ];
        let threads = threads(&inline, "", &[(3, true, false)]);
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0]["outdated"], true);
        assert_eq!(threads[0]["resolved"], Value::Null);
        assert_eq!(threads[0]["comments"].as_array().unwrap().len(), 2);
        assert_eq!(threads[1]["resolved"], true);
    }
}
