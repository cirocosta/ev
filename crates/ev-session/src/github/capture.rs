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
use std::collections::{BTreeMap, HashMap};

/// Pages read from each kind of discussion; a longer one fails the capture
/// rather than record part of it.
const CAPTURE_PAGES: u32 = 50;

/// A pull request named by its web address.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PullRef {
    owner: String,
    name: String,
    number: u64,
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
        let (comments, reviews, inline, resolution) = tokio::try_join!(
            pages(format!("/issues/{number}/comments"), "comments"),
            pages(format!("/pulls/{number}/reviews"), "reviews"),
            pages(format!("/pulls/{number}/comments"), "review comments"),
            async { Ok(self.resolution(&access, number).await) },
        )?;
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
            "threads": threads(&inline, "", resolution.as_deref().unwrap_or_default(), false),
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
        if let Some((parsed, owner, name, number)) = ev_protocol::github_pull_url(url)
            && parsed.host_str() == Some(host.as_str())
        {
            return Ok(PullRef {
                owner,
                name,
                number,
            });
        }
        Err(SessionError::invalid(format!(
            "a pull request input is a web address like https://{host}/OWNER/NAME/pull/NUMBER"
        )))
    }

    /// The state, review decision, merge state and checks of a pull request
    /// in one request, without its text or discussion.
    pub(super) async fn pull_status(&self, access: &Access, number: u64) -> Result<Value> {
        let body = json!({"query":"query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){number url state isDraft merged mergeCommit{oid} headRefName headRefOid baseRefName baseRefOid reviewDecision mergeStateStatus commits(last:1){nodes{commit{statusCheckRollup{state}}}}}}}",
            "variables":{"owner":access.owner,"name":access.name,"number":number}});
        let answer = self
            .request(
                &access.settings,
                Method::POST,
                super::graphql_path(&access.settings),
                &[],
                Some(&body),
            )
            .await
            .map_err(|_| SessionError::unavailable("GitHub PR status read failed"))?;
        let pull = &answer.body["data"]["repository"]["pullRequest"];
        if !answer.status.is_success() || pull["number"].as_u64() != Some(number) {
            return Err(SessionError::unavailable("GitHub did not return PR status"));
        }
        Ok(
            json!({"number":number,"url":pull["url"],"state":pull["state"],"draft":pull["isDraft"],
            "merged":pull["merged"],"merge_commit_sha":pull["mergeCommit"]["oid"],"head":pull["headRefName"],
            "head_sha":pull["headRefOid"],"base":pull["baseRefName"],"base_sha":pull["baseRefOid"],
            "review_decision":pull["reviewDecision"],"merge_state":pull["mergeStateStatus"],
            "checks_rollup":pull["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"]}),
        )
    }

    /// Whether each review thread is resolved and outdated, by the id of
    /// its first comment. REST does not say; GraphQL does. None when it
    /// could not be read: the threads then say their resolution is unknown.
    pub(super) async fn resolution(&self, access: &Access, number: u64) -> Option<Vec<Resolution>> {
        self.read_resolution(access, number, false).await.0
    }

    /// The GraphQL id of the one resolvable thread that `comment` started.
    pub(super) async fn thread_id(
        &self,
        access: &Access,
        number: u64,
        comment: u64,
    ) -> Option<String> {
        let mut matching = self
            .resolution(access, number)
            .await?
            .into_iter()
            .filter(|thread| thread.root == comment);
        let target = matching.next()?.target?;
        matching
            .next()
            .is_none()
            .then(|| target["thread_id"].as_str().map(str::to_owned))
            .flatten()
    }

    /// The same read, with the pull request's commits and the head's checks
    /// asked for on its first page. What GitHub refuses or does not know
    /// stays absent without losing the threads.
    pub(super) async fn resolution_with_facts(
        &self,
        access: &Access,
        number: u64,
    ) -> (Option<Vec<Resolution>>, Facts) {
        self.read_resolution(access, number, true).await
    }

    async fn read_resolution(
        &self,
        access: &Access,
        number: u64,
        mut want_facts: bool,
    ) -> (Option<Vec<Resolution>>, Facts) {
        let mut facts = Facts::default();
        let found = self
            .resolution_pages(access, number, &mut want_facts, &mut facts)
            .await;
        (found, facts)
    }

    async fn resolution_pages(
        &self,
        access: &Access,
        number: u64,
        want_facts: &mut bool,
        facts: &mut Facts,
    ) -> Option<Vec<Resolution>> {
        let path = super::graphql_path(&access.settings);
        let modern = "query($owner:String!,$name:String!,$number:Int!,$after:String){repository(owner:$owner,name:$name){pullRequest(number:$number){reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor} nodes{id viewerCanResolve viewerCanUnresolve isResolved isOutdated comments(first:1){nodes{fullDatabaseId}}}}}}}";
        let legacy = "query($owner:String!,$name:String!,$number:Int!,$after:String){repository(owner:$owner,name:$name){pullRequest(number:$number){reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor} nodes{isResolved isOutdated comments(first:1){nodes{databaseId}}}}}}}";
        let mut query = modern;
        let mut found = Vec::new();
        let mut after = None::<String>;
        let mut cursors = std::collections::HashSet::new();
        // one more round than the page bound: a server without the facts'
        // fields refuses the first query and is asked again without them
        let mut rounds = 10;
        while rounds > 0 {
            rounds -= 1;
            let asked = *want_facts && after.is_none();
            let document = if asked {
                with_facts(query)
            } else {
                query.to_owned()
            };
            let body = json!({"query": document, "variables": {"owner": access.owner, "name": access.name, "number": number, "after": after}});
            let answer = self
                .request(&access.settings, Method::POST, path, &[], Some(&body))
                .await
                .ok()?;
            if query == modern
                && undefined_field(&answer.body, "PullRequestReviewComment", "fullDatabaseId")
            {
                query = legacy;
                found.clear();
                after = None;
                cursors.clear();
                continue;
            }
            // the facts make the query heavier: one that fails on them, as
            // by a limit on a large pull request, still reads its threads
            let refused = undefined_facts(&answer.body)
                || answer.status.is_server_error()
                || (answer.body.get("errors").is_some() && !errors_spare_threads(&answer.body));
            if asked && refused {
                *want_facts = false;
                rounds += 1;
                continue;
            }
            if !answer.status.is_success() || (answer.body.get("errors").is_some() && !asked) {
                return None;
            }
            if asked {
                // a refused fact nulls its own field: the threads still read
                *facts = read_facts(&answer.body);
            }
            let threads = &answer.body["data"]["repository"]["pullRequest"]["reviewThreads"];
            for node in threads["nodes"].as_array()? {
                let first = &node["comments"]["nodes"][0];
                let root = if query == legacy {
                    first["databaseId"].as_u64()?
                } else {
                    full_database_id(&first["fullDatabaseId"])?
                };
                found.push(Resolution {
                    root,
                    resolved: node["isResolved"].as_bool()?,
                    outdated: node["isOutdated"].as_bool().unwrap_or(false),
                    target: (query == modern).then(|| resolution_target(node)).flatten(),
                });
            }
            let page = &threads["pageInfo"];
            if !page["hasNextPage"].as_bool()? {
                return Some(found);
            }
            let cursor = page["endCursor"].as_str()?;
            if cursor.trim().is_empty()
                || cursor.chars().any(char::is_control)
                || !cursors.insert(cursor.to_owned())
            {
                return None;
            }
            after = Some(cursor.to_owned());
        }
        None
    }
}

/// What the thread query also answers about the pull request.
#[derive(Default)]
pub(super) struct Facts {
    pub commits: Option<Value>,
    /// The commit the checks are of, and the checks.
    pub checks: Option<(String, Value)>,
}

const FACTS: &str = "history:commits(last:100){totalCount nodes{commit{oid messageHeadline committedDate author{name user{login}}}}} tip:commits(last:1){nodes{commit{oid statusCheckRollup{contexts(first:100){totalCount nodes{__typename ... on CheckRun{name status conclusion detailsUrl} ... on StatusContext{context state targetUrl}}}}}}} ";

/// `query` with the facts' fields beside the review threads.
fn with_facts(query: &str) -> String {
    query.replacen("reviewThreads(", &format!("{FACTS}reviewThreads("), 1)
}

/// GitHub refused the query for a field that only the facts ask for, as an
/// older Enterprise server does.
fn undefined_facts(body: &Value) -> bool {
    body["data"].is_null()
        && body["errors"].as_array().is_some_and(|errors| {
            errors.iter().any(|error| {
                error["extensions"]["code"] == "undefinedField"
                    && error["extensions"]["typeName"] != "PullRequestReviewThread"
                    && error["extensions"]["typeName"] != "PullRequestReviewComment"
            })
        })
}

/// Whether every error of a reply lies in a fact's field, away from the
/// review threads.
fn errors_spare_threads(body: &Value) -> bool {
    body.get("errors").is_none_or(|errors| {
        errors.as_array().is_some_and(|errors| {
            errors
                .iter()
                .all(|error| matches!(error["path"][2].as_str(), Some("history" | "tip")))
        })
    })
}

fn read_facts(body: &Value) -> Facts {
    let pull = &body["data"]["repository"]["pullRequest"];
    // an error under a field leaves that fact unknown, not empty
    let refused = |field: &str| {
        body["errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|error| error["path"][2] == field))
    };
    let commits = (!refused("history"))
        .then(|| {
            let history = &pull["history"];
            let items = history["nodes"]
                .as_array()?
                .iter()
                .map(|node| {
                    let commit = &node["commit"];
                    let author = &commit["author"];
                    json!({
                        "sha": text(commit, "oid"),
                        "subject": text(commit, "messageHeadline"),
                        "author": author["user"]["login"].as_str().or(author["name"].as_str()),
                        "committed_at": commit["committedDate"],
                    })
                })
                .collect::<Vec<_>>();
            Some(json!({"total": history["totalCount"].as_u64()?, "items": items}))
        })
        .flatten();
    let checks = (!refused("tip"))
        .then(|| {
            let commit = &pull["tip"]["nodes"][0]["commit"];
            let sha = commit["oid"].as_str()?.to_owned();
            let rollup = commit.get("statusCheckRollup")?;
            if rollup.is_null() {
                return Some((sha, json!({"total": 0, "items": []})));
            }
            let contexts = &rollup["contexts"];
            let items = contexts["nodes"]
                .as_array()?
                .iter()
                .map(rollup_check)
                .collect::<Option<Vec<_>>>()?;
            let total = contexts["totalCount"].as_u64()?;
            Some((sha, json!({"total": total, "items": items})))
        })
        .flatten();
    Facts { commits, checks }
}

/// One entry of the head's status rollup: a check run or a commit status.
fn rollup_check(node: &Value) -> Option<Value> {
    let lower = |key: &str| text(node, key).to_ascii_lowercase();
    let (name, outcome, url) = match node["__typename"].as_str()? {
        "CheckRun" => (
            node["name"].as_str()?,
            super::checks::outcome(&lower("status"), &lower("conclusion")),
            &node["detailsUrl"],
        ),
        "StatusContext" => (
            node["context"].as_str()?,
            match lower("state").as_str() {
                "success" => "passed",
                "failure" | "error" => "failed",
                "pending" | "expected" => "pending",
                _ => "unknown",
            },
            &node["targetUrl"],
        ),
        _ => return None,
    };
    Some(json!({"name": name, "outcome": outcome, "url": url}))
}

pub(super) struct Resolution {
    root: u64,
    resolved: bool,
    outdated: bool,
    target: Option<Value>,
}

pub(super) fn full_database_id(value: &Value) -> Option<u64> {
    let id = match value.as_str() {
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u64>().ok()?
        }
        _ => value.as_u64()?,
    };
    (id > 0 && i64::try_from(id).is_ok()).then_some(id)
}

pub(super) fn valid_thread_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control)
}

fn resolution_target(node: &Value) -> Option<Value> {
    let id = node["id"].as_str().filter(|id| valid_thread_id(id))?;
    Some(
        json!({"thread_id": id, "viewer_can_resolve": node["viewerCanResolve"] == true, "viewer_can_unresolve": node["viewerCanUnresolve"] == true}),
    )
}

pub(super) fn undefined_field(body: &Value, parent: &str, field: &str) -> bool {
    body["data"].is_null()
        && body["errors"].as_array().is_some_and(|errors| {
            errors.len() == 1
                && errors[0]["extensions"]["code"] == "undefinedField"
                && errors[0]["extensions"]["typeName"] == parent
                && errors[0]["extensions"]["fieldName"] == field
        })
}

/// Inline review comments as threads: a first comment and its replies,
/// with the file, side and lines it is anchored to, the commit it was
/// written on, and whether the anchor is outdated or the thread resolved.
pub(super) fn threads(
    inline: &[Value],
    login: &str,
    resolution: &[Resolution],
    live: bool,
) -> Vec<Value> {
    let mut by_root = HashMap::with_capacity(resolution.len());
    let mut by_thread_id = HashMap::new();
    for row in resolution {
        // keep the first state for display, but never offer an ambiguous target.
        by_root
            .entry(row.root)
            .and_modify(|(_, unique)| *unique = false)
            .or_insert((row, true));
        if live
            && let Some(id) = row
                .target
                .as_ref()
                .and_then(|target| target["thread_id"].as_str())
        {
            *by_thread_id.entry(id).or_insert(0usize) += 1;
        }
    }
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
            let known = by_root.get(&root);
            let state = known.map(|(row, _)| *row);
            // REST leaves out the line of an anchor the head no longer has.
            let outdated = state.map_or(first["line"].is_null(), |row| row.outdated);
            let mut thread = json!({
                "id": root,
                "path": first["path"],
                "side": first["side"],
                "line": first["line"],
                "start_line": first["start_line"],
                "original_line": first["original_line"],
                "commit_id": first["commit_id"],
                "original_commit_id": first["original_commit_id"],
                "outdated": outdated,
                "resolved": state.map(|row| row.resolved),
                "html_url": first["html_url"],
                "comments": rows.iter().map(|row| {
                    let mut c = comment(row, login);
                    if live && let Some(revision) = super::preview_revision(row) {
                        c["preview_revision"] = json!(revision);
                    }
                    c["diff_hunk"] = row["diff_hunk"].clone();
                    c
                }).collect::<Vec<_>>(),
            });
            if live
                && let Some((row, true)) = known
                && first["id"].as_u64() == Some(root)
                && first["in_reply_to_id"].is_null()
                && let Some(target) = row.target.as_ref()
                && let Some(id) = target["thread_id"].as_str()
                && by_thread_id.get(id) == Some(&1)
            {
                thread["resolution_target"] = target.clone();
            }
            Some(thread)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_threads() -> (Vec<Value>, Vec<Resolution>) {
        let inline = (1..=1000)
            .map(|id| json!({"id":id,"path":"src.rs","line":3}))
            .chain([json!({"id":1001,"in_reply_to_id":1})])
            .collect();
        let row = |root, id: String, resolved| Resolution {
            root,
            resolved,
            outdated: resolved,
            target: resolution_target(
                &json!({"id":id,"viewerCanResolve":true,"viewerCanUnresolve":true}),
            ),
        };
        let mut resolution: Vec<_> = (1..=1000)
            .map(|root| row(root, format!("thread-{root}"), true))
            .collect();
        resolution.push(row(1, "extra-root".into(), false));
        resolution.push(row(1002, "thread-2".into(), false));
        (inline, resolution)
    }

    #[test]
    fn large_join_never_exports_ambiguous_targets() {
        let (inline, resolution) = synthetic_threads();
        let live = threads(&inline, "owner", &resolution, true);
        let captured = threads(&inline, "owner", &resolution, false);
        assert_eq!(live.len(), 1000);
        assert_eq!(live[0]["id"], 1);
        assert_eq!(live[0]["comments"][1]["id"], 1001);
        for (index, (mut thread, captured)) in live.into_iter().zip(captured).enumerate() {
            let target = thread.as_object_mut().unwrap().remove("resolution_target");
            if index < 2 {
                assert!(target.is_none(), "ambiguous root {}", index + 1);
            } else {
                assert_eq!(target.unwrap()["viewer_can_unresolve"], true);
            }
            assert_eq!(thread["resolved"], true);
            assert_eq!(thread["outdated"], true);
            assert_eq!(thread, captured);
        }
    }

    #[test]
    fn inline_preview_revision_stays_out_of_captures() {
        let inline = [json!({"id":1,"path":"src.rs","line":3,"body":"text"})];
        let live = threads(&inline, "owner", &[], true);
        let captured = threads(&inline, "owner", &[], false);
        assert_eq!(
            live[0]["comments"][0]["preview_revision"],
            json!(super::super::preview_revision(&inline[0]))
        );
        assert!(captured[0]["comments"][0].get("preview_revision").is_none());
    }

    #[test]
    fn full_database_id_is_exact_and_positive() {
        for text in [
            "3123456789",
            "\"3123456789\"",
            "9223372036854775807",
            "\"9223372036854775807\"",
        ] {
            let value = serde_json::from_str(text).unwrap();
            assert_eq!(
                full_database_id(&value),
                Some(text.trim_matches('"').parse().unwrap())
            );
        }
        for text in [
            "0",
            "-1",
            "1.0",
            "1e0",
            "\"+1\"",
            "\" 1\"",
            "\"\"",
            "null",
            "9223372036854775808",
            "\"9223372036854775808\"",
        ] {
            assert_eq!(
                full_database_id(&serde_json::from_str(text).unwrap()),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn pull_addresses_must_use_the_configured_host() {
        let home = crate::github::tests::home();
        let settings = home.path().join(super::super::SETTINGS_FILE);
        ev_store::fs::replace(
            &settings,
            br#"{"token":"fixture","repositories":["o/r"],"web_url":"https://github.example","api_url":"https://github.example/api/v3"}"#,
        ).unwrap();
        let service = Service::new(settings, home.path().join("state"));
        let pull = service
            .pull_ref(" https://github.example:8443/o/r/pull/123/files?diff=split#top ")
            .unwrap();
        assert_eq!(
            (pull.owner.as_str(), pull.name.as_str(), pull.number),
            ("o", "r", 123)
        );
        let error = service
            .pull_ref("https://github.com/o/r/pull/123")
            .unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::Invalid);
    }

    #[test]
    fn replies_join_their_thread_and_outdated_anchors_show() {
        let inline = vec![
            json!({"id": 1, "path": "a.rs", "line": null, "original_line": 4, "original_commit_id": "x", "body": "old"}),
            json!({"id": 2, "in_reply_to_id": 1, "body": "reply"}),
            json!({"id": 3, "path": "b.rs", "line": 9, "body": "new"}),
        ];
        let threads = threads(
            &inline,
            "",
            &[Resolution {
                root: 3,
                resolved: true,
                outdated: false,
                target: None,
            }],
            false,
        );
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0]["outdated"], true);
        assert_eq!(threads[0]["resolved"], Value::Null);
        assert_eq!(threads[0]["comments"].as_array().unwrap().len(), 2);
        assert_eq!(threads[1]["resolved"], true);
    }
}
