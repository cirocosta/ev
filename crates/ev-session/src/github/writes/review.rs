//! Reviews and their threads: what a write finds on the pull request before
//! it is sent, and how a sent one is recognized.
use super::{
    super::{Access, Service, Transport, text},
    OperationRequest, Outcome, RECONCILE_PAGES, Record,
};
use crate::{Result, SessionError};
use reqwest::Method;
use serde_json::{Value, json};

impl Service {
    pub(super) async fn review_thread_target(
        &self,
        access: &Access,
        request: &mut OperationRequest,
    ) -> Result<Value> {
        if request.thread_id.is_none() {
            let comment = request.comment_id.unwrap_or_default();
            let row = self
                .get(
                    access,
                    &format!("/pulls/comments/{comment}"),
                    &[],
                    "the review comment",
                )
                .await?
                .body;
            let number = text(&row, "pull_request_url")
                .rsplit_once("/pulls/")
                .and_then(|(_, number)| number.parse::<u64>().ok())
                .filter(|&number| number > 0)
                .ok_or_else(|| {
                    SessionError::invalid("GitHub did not identify the comment's pull request")
                })?;
            request.thread_id = self.thread_id(access, number, comment).await;
            if request.thread_id.is_none() {
                return Err(SessionError::invalid(
                    "no resolvable review thread with that root comment",
                ));
            }
            request.number = Some(number);
        }
        self.review_thread(access, request).await
    }

    pub(super) async fn review_thread(
        &self,
        access: &Access,
        request: &OperationRequest,
    ) -> Result<Value> {
        let query = "query($id:ID!){node(id:$id){__typename ... on PullRequestReviewThread{id pullRequest{number} repository{nameWithOwner} comments(first:1){nodes{fullDatabaseId}} isResolved viewerCanResolve viewerCanUnresolve}}}";
        let body = json!({"query":query,"variables":{"id":request.thread_id}});
        let answer = self
            .graphql_read(&access.settings, &body)
            .await
            .map_err(|_| {
                SessionError::unavailable(
                    "could not verify the GitHub review thread; nothing was sent",
                )
            })?;
        if !answer.status.is_success() || answer.body.get("errors").is_some() {
            return Err(SessionError::unavailable(
                "GitHub did not provide a verifiable review thread",
            ));
        }
        let node = &answer.body["data"]["node"];
        if node["__typename"] != "PullRequestReviewThread"
            || node["id"].as_str() != request.thread_id.as_deref()
            || node["pullRequest"]["number"].as_u64() != request.number
            || !node["repository"]["nameWithOwner"]
                .as_str()
                .is_some_and(|repo| repo.eq_ignore_ascii_case(&access.repository()))
            || crate::github::capture::full_database_id(
                &node["comments"]["nodes"][0]["fullDatabaseId"],
            ) != request.comment_id
            || node["isResolved"].as_bool().is_none()
        {
            return Err(SessionError::invalid(
                "the GitHub review thread does not match the repository, pull request and root comment",
            ));
        }
        Ok(node.clone())
    }

    pub(super) async fn dispatch_thread(
        &self,
        access: &Access,
        request: &OperationRequest,
    ) -> Outcome {
        let desired = request.resolved.unwrap();
        let (field, input) = if desired {
            ("resolveReviewThread", "ResolveReviewThreadInput")
        } else {
            ("unresolveReviewThread", "UnresolveReviewThreadInput")
        };
        let query = format!(
            "mutation($input:{input}!){{{field}(input:$input){{thread{{id isResolved}}}}}}"
        );
        let body = json!({"query":query,"variables":{"input":{"threadId":request.thread_id}}});
        match self.graphql_mutation(&access.settings, &body).await {
            Err(Transport::NotSent) => Outcome::not_sent(),
            Ok(answer)
                if crate::github::capture::undefined_field(&answer.body, "Mutation", field) =>
            {
                Outcome::Rejected(SessionError::unavailable(
                    "GitHub does not support this review-thread mutation",
                ))
            }
            Ok(answer) if answer.status.is_success() && answer.body.get("errors").is_none() => {
                let thread = &answer.body["data"][field]["thread"];
                if thread["id"].as_str() == request.thread_id.as_deref()
                    && thread["isResolved"] == desired
                {
                    return Outcome::Applied(thread_receipt(request, desired));
                }
                Outcome::Unknown("GitHub returned an unusable review-thread mutation result".into())
            }
            _ => Outcome::Unknown("GitHub did not confirm the review-thread mutation".into()),
        }
    }

    pub(super) async fn prepare_review(&self, access: &Access, record: &mut Record) -> Result<()> {
        if let Some(login) = &record.request.review_login
            && !login.eq_ignore_ascii_case(&access.login)
        {
            return Err(SessionError::invalid(format!(
                "review_login is {login}, but this server's GitHub account is {}; nothing was sent",
                access.login
            )));
        }
        record.review_user_id = self
            .request(&access.settings, Method::GET, "/user", &[], None)
            .await
            .ok()
            .filter(|answer| answer.status.is_success())
            .filter(|answer| text(&answer.body, "login").eq_ignore_ascii_case(&access.login))
            .and_then(|answer| answer.body["id"].as_u64())
            .filter(|id| *id > 0)
            .ok_or_else(|| {
                SessionError::unavailable("could not verify the GitHub account; nothing was sent")
            })?;
        self.check_review(access, &record.request, &mut record.current)
            .await
    }

    /// The receipt of the review that `record` created, when exactly one
    /// carries its marker.
    pub(super) async fn find_review(&self, access: &Access, record: &Record) -> Option<Value> {
        let path = format!("/pulls/{}/reviews", record.request.number?);
        let mut found: Option<(u64, Value)> = None;
        let mut last = None;
        for page in 1..=RECONCILE_PAGES {
            let query = [("per_page", "100".into()), ("page", page.to_string())];
            let answer = self.get(access, &path, &query, "reviews").await.ok()?;
            for row in answer.body.as_array()? {
                if let Some(id) = review_matches(access, record, row) {
                    match &found {
                        Some((prior, _)) if *prior != id => return None,
                        Some(_) => (),
                        None => found = Some((id, row.clone())),
                    }
                }
            }
            if !more_reviews(&answer.headers, page, &mut last).ok()? {
                return found.map(|(_, row)| review_receipt(record, &row));
            }
        }
        None
    }
}

/// What GitHub accepted, kept even if the item is edited again later.
pub(super) fn review_state(event: Option<&str>) -> Option<&'static str> {
    match event? {
        "COMMENT" => Some("COMMENTED"),
        "APPROVE" => Some("APPROVED"),
        "REQUEST_CHANGES" => Some("CHANGES_REQUESTED"),
        _ => None,
    }
}

/// A partial list cannot establish either a write receipt or a watch baseline.
pub(in crate::github) fn more_reviews(
    headers: &reqwest::header::HeaderMap,
    page: u32,
    last: &mut Option<u32>,
) -> std::result::Result<bool, ()> {
    let (next, reported) = review_pages(headers)?;
    if let (Some(prior), Some(end)) = (*last, reported)
        && prior != end
    {
        return Err(());
    }
    *last = reported.or(*last);
    if last.is_some_and(|end| end < page || (end > page) != next.is_some())
        || next.is_some_and(|n| n != page + 1)
    {
        return Err(());
    }
    Ok(next.is_some())
}

pub(super) fn review_pages(
    headers: &reqwest::header::HeaderMap,
) -> std::result::Result<(Option<u32>, Option<u32>), ()> {
    let mut next = None;
    let mut last = None;
    for header in headers.get_all("link") {
        for part in header.to_str().map_err(|_| ())?.split(',') {
            let (target, relation) = part
                .trim()
                .strip_prefix('<')
                .ok_or(())?
                .split_once('>')
                .ok_or(())?;
            let url = reqwest::Url::parse(target).map_err(|_| ())?;
            let destination = match relation.trim() {
                "; rel=\"next\"" => &mut next,
                "; rel=\"last\"" => &mut last,
                "; rel=\"prev\"" | "; rel=\"first\"" => continue,
                _ => return Err(()),
            };
            let mut pages = url.query_pairs().filter(|(key, _)| key == "page");
            let page = pages.next().ok_or(())?.1.parse::<u32>().map_err(|_| ())?;
            if page == 0 || pages.next().is_some() || destination.replace(page).is_some() {
                return Err(());
            }
        }
    }
    Ok((next, last))
}

pub(super) fn review_receipt(record: &Record, row: &Value) -> Value {
    let mut receipt = crate::github::review(row);
    receipt["number"] = json!(record.request.number);
    receipt["repository"] = json!(record.repository);
    receipt["user_id"] = row["user"]["id"].clone();
    receipt
}

pub(super) fn review_matches(access: &Access, record: &Record, row: &Value) -> Option<u64> {
    let id = row["id"].as_u64().filter(|id| *id > 0)?;
    let target = reqwest::Url::parse(text(row, "pull_request_url")).ok()?;
    let expected = reqwest::Url::parse(&format!(
        "{}{}",
        access.settings.api_url.trim_end_matches('/'),
        access.repo_path(&format!("/pulls/{}", record.request.number?))
    ))
    .ok()?;
    (target.origin() == expected.origin()
        && target.path().eq_ignore_ascii_case(expected.path())
        && target.query().is_none()
        && target.fragment().is_none()
        && record.review_user_id > 0
        && row["user"]["id"].as_u64() == Some(record.review_user_id)
        && row["commit_id"].as_str() == record.request.commit_id.as_deref()
        && row["state"].as_str() == review_state(record.request.event.as_deref())
        && crate::github::review_wrapper(text(row, "body"))
            .is_some_and(|(id, _)| id == record.request.id))
    .then_some(id)
}

pub(super) fn thread_receipt(request: &OperationRequest, resolved: bool) -> Value {
    json!({"number": request.number, "comment_id": request.comment_id, "thread_id": request.thread_id, "resolved": resolved})
}
