//! What a client is told when GitHub refuses or cannot be reached.
use super::{Answer, Transport, text};
use crate::{ErrorCode, Result, SessionError};
use reqwest::StatusCode;
use serde_json::Value;

/// A refusal from GitHub as an error a client can branch on.
pub(crate) fn check(answer: Answer, what: &str) -> Result<Answer> {
    if answer.status.is_success() {
        return Ok(answer);
    }
    Err(refusal(&answer, what))
}

pub(crate) fn refusal(answer: &Answer, what: &str) -> SessionError {
    refusal_with_query_hint(answer, what, None)
}

pub(super) fn refusal_with_query_hint(
    answer: &Answer,
    what: &str,
    query_hint: Option<&str>,
) -> SessionError {
    let status = answer.status.as_u16();
    let code = match status {
        _ if rate_limited(answer) => ErrorCode::Unavailable,
        401 | 403 => ErrorCode::Forbidden,
        404 | 410 => ErrorCode::NotFound,
        405 | 409 | 422 => ErrorCode::Invalid,
        _ => ErrorCode::Unavailable,
    };
    let details = refusal_details(&answer.body);
    let details = if details.is_empty() {
        "GitHub gave no reason".into()
    } else {
        details.join("; ")
    };
    let next = next_step(answer, query_hint);
    SessionError::new(
        code,
        format!("GitHub answered {status} for {what}: {details}. {next}."),
    )
}

/// What GitHub says of a refusal, bounded.
fn refusal_details(body: &Value) -> Vec<String> {
    // a 422's message is often only "Unprocessable Entity"; the reason,
    // such as refusing a review of one's own pull request, is in `errors`.
    let mut details = Vec::new();
    let message = text(body, "message");
    if !message.is_empty() {
        details.push(ev_tools::cap_at(message, 300));
    }
    for error in body["errors"].as_array().into_iter().flatten().take(4) {
        let parts: Vec<_> = ["resource", "field", "code", "message"]
            .into_iter()
            .filter_map(|key| error[key].as_str())
            .map(|part| ev_tools::cap_at(part, 120))
            .collect();
        if let Some(detail) = error.as_str() {
            details.push(ev_tools::cap_at(detail, 200));
        } else if !parts.is_empty() {
            details.push(parts.join(" "));
        }
    }
    details
}

/// What a person or a model can do about a refusal.
fn next_step(answer: &Answer, query_hint: Option<&str>) -> String {
    let status = answer.status.as_u16();
    let header = |name| answer.headers.get(name).and_then(|v| v.to_str().ok());
    if rate_limited(answer) {
        let wait = rate_limit_wait(answer);
        format!("Wait at least {wait} seconds before another request")
    } else if let (422, Some(hint)) = (status, query_hint) {
        hint.into()
    } else if status == 401 {
        "Check the server credential with gh auth status; renew it with gh auth login on the server if needed".into()
    } else if status == 403 {
        let granted = header("x-oauth-scopes");
        let missing = header("x-accepted-oauth-scopes").and_then(|accepted| {
            let granted = granted?;
            accepted.split(',').map(str::trim).find(|scope| {
                matches!(*scope, "repo" | "workflow" | "read:org")
                    && !granted.split(',').map(str::trim).any(|s| s == *scope)
            })
        });
        if let Some(scope) = missing {
            format!(
                "For a gh-managed credential, request the reported scope with gh auth refresh -h github.com -s {scope} and check repository permissions"
            )
        } else {
            "The cause is not confirmed; check the server account's repository access and token permissions".into()
        }
    } else if matches!(status, 301 | 302 | 307 | 308) {
        "Check whether the repository was renamed or moved and verify its current owner/name".into()
    } else if matches!(status, 404 | 410) {
        "Verify the repository and target ID, and that the server account can see them".into()
    } else {
        "Check the GitHub details and read the target again before deciding whether to retry".into()
    }
}

/// The seconds that GitHub asks a limited client to wait.
fn rate_limit_wait(answer: &Answer) -> u64 {
    let header = |name| answer.headers.get(name).and_then(|v| v.to_str().ok());
    header("retry-after")
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            (header("x-ratelimit-remaining") == Some("0"))
                .then(|| {
                    let reset = header("x-ratelimit-reset")?.parse::<i64>().ok()?;
                    Some(
                        reset
                            .saturating_sub(chrono::Utc::now().timestamp())
                            .max(1)
                            .cast_unsigned(),
                    )
                })
                .flatten()
        })
        .unwrap_or(60)
}

/// Whether GitHub refused this answer for a rate limit rather than for what
/// the request named. A secondary limit arrives as a 403 with `retry-after`
/// or a rate-limit message, so it must be classified before the generic
/// access denial of that status.
pub(crate) fn rate_limited(answer: &Answer) -> bool {
    answer.status == StatusCode::TOO_MANY_REQUESTS
        || (answer.status == StatusCode::FORBIDDEN
            && (answer
                .headers
                .get("x-ratelimit-remaining")
                .is_some_and(|value| value == "0")
                || answer.headers.contains_key("retry-after")
                || text(&answer.body, "message")
                    .to_ascii_lowercase()
                    .contains("rate limit")))
}

#[allow(clippy::needless_pass_by_value)] // used as a `map_err` callback.
pub(crate) fn transport_error(error: Transport) -> SessionError {
    match error {
        Transport::NotSent => SessionError::unavailable("GitHub is not reachable"),
        Transport::Lost(_) => SessionError::unavailable("the connection to GitHub failed"),
    }
}
