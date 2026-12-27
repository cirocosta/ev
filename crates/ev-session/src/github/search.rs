use super::{Kind, Service, refusal_with_query_hint, summary, text, transport_error};
use crate::{Result, SessionError};
use reqwest::Method;
use serde_json::{Value, json};

// Use a page size that divides GitHub's result window exactly.
const PER_PAGE: u32 = 25;
const LAST_PAGE: u32 = 1_000 / PER_PAGE;

impl Service {
    pub(super) async fn search_issues(
        &self,
        owner: &str,
        repo: &str,
        query: &str,
        kind: Option<Kind>,
        page: u32,
    ) -> Result<Value> {
        if page > LAST_PAGE {
            return Err(SessionError::invalid(
                "GitHub search only returns the first 1,000 results; narrow the query.",
            ));
        }
        let repository = format!("{owner}/{repo}");
        if conflicting_scope(query, &repository) {
            return Err(SessionError::invalid(format!(
                "Search is scoped to repository {repository}; omit org:, user:, and repo: qualifiers that name another repository."
            )));
        }
        let access = self.access(owner, repo).await?;
        let type_qualifier = match kind {
            Some(Kind::Issue) => " is:issue",
            Some(Kind::Pull) => " is:pull-request",
            None => "",
        };
        let answer = self
            .request(
                &access.settings,
                Method::GET,
                "/search/issues",
                &[
                    ("q", format!("repo:{repository}{type_qualifier} {query}")),
                    ("per_page", PER_PAGE.to_string()),
                    ("page", page.to_string()),
                ],
                None,
            )
            .await
            .map_err(transport_error)?;
        if !answer.status.is_success() {
            return Err(refusal_with_query_hint(
                &answer,
                "issue search",
                Some("Correct the query and try again"),
            ));
        }
        let unreadable =
            || SessionError::unavailable("GitHub returned an unreadable issue search answer");
        let rows = answer.body["items"].as_array().ok_or_else(unreadable)?;
        let total = answer.body["total_count"].as_u64().ok_or_else(unreadable)?;
        let incomplete = answer.body["incomplete_results"]
            .as_bool()
            .ok_or_else(unreadable)?;
        // Fail closed if GitHub interprets the query differently than expected.
        let repository_url = format!(
            "{}{}",
            access.settings.api_url.trim_end_matches('/'),
            access.repo_path("")
        );
        if rows
            .iter()
            .any(|row| !text(row, "repository_url").eq_ignore_ascii_case(&repository_url))
        {
            return Err(SessionError::unavailable(
                "GitHub issue search returned an item outside the requested repository; no results were returned.",
            ));
        }
        let items: Vec<_> = rows.iter().map(search_row).collect();
        let mut result = json!({
            "repository": repository,
            "kind": kind.map(Kind::singular),
            "page": page,
            "next": answer.next_page().filter(|next| (page + 1..=LAST_PAGE).contains(next)),
            "total_count": total,
            "items": items,
        });
        if incomplete {
            result["incomplete_results"] = json!(true);
            result["note"] = json!("GitHub says these search results are incomplete.");
        }
        Ok(result)
    }
}

fn search_row(row: &Value) -> Value {
    let kind = if row["pull_request"].is_object() {
        Kind::Pull
    } else {
        Kind::Issue
    };
    let mut result = summary(row, kind);
    let body = text(row, "body").trim();
    if !body.is_empty() {
        result["excerpt"] = json!(ev_tools::cap_at(body, 240));
    }
    result
}

fn conflicting_scope(query: &str, repository: &str) -> bool {
    // Only inspect qualifier tokens, not the contents of phrases or quoted values.
    let mut quoted = false;
    let mut escaped = false;
    query
        .split(|c: char| {
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            } else if !quoted {
                return c.is_whitespace() || matches!(c, '(' | ')');
            }
            false
        })
        .any(|token| {
            let Some((key, value)) = token.trim_start_matches('-').split_once(':') else {
                return false;
            };
            if key.eq_ignore_ascii_case("repo") {
                let value = value
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(value);
                !value.eq_ignore_ascii_case(repository)
            } else {
                key.eq_ignore_ascii_case("org") || key.eq_ignore_ascii_case("user")
            }
        })
}
