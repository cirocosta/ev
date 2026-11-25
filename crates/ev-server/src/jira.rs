use axum::http::{HeaderValue, StatusCode, header::CACHE_CONTROL};
use axum::response::{IntoResponse, Response};
use ev_session::jira::Error;
use serde_json::Value;

use crate::error::ServerError;
use crate::routes::{Call, Pending, json_response};

pub(crate) fn mine(call: Call) -> Pending {
    Box::pin(async move {
        Ok(reply(
            call.app.sessions.jira().mine(call.query("cursor")).await,
        ))
    })
}

pub(crate) fn issue(call: Call) -> Pending {
    Box::pin(async move { Ok(reply(call.app.sessions.jira().issue(call.param(0)).await)) })
}

fn reply(result: Result<Value, Error>) -> Response {
    let mut response = match result {
        Ok(value) => json_response(value),
        Err(cause) => error(cause).into_response(),
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn error(error: Error) -> ServerError {
    let (status, code, message) = match error {
        Error::Unconfigured => (
            StatusCode::NOT_FOUND,
            "jira_unconfigured",
            "Jira is not configured; add jira.json to the server's configuration directory",
        ),
        Error::Configuration => (
            StatusCode::SERVICE_UNAVAILABLE,
            "jira_configuration",
            "check the server's jira.json settings and file permissions",
        ),
        Error::Inaccessible => (
            StatusCode::FORBIDDEN,
            "jira_inaccessible",
            "Jira refused access; check the server's Jira credential and permissions",
        ),
        Error::NotFound => {
            return ServerError::not_found(
                "the Jira issue was not found or is not visible to the server's Jira account",
            );
        }
        Error::InvalidKey => {
            return ServerError::invalid("expected a Jira issue key, such as PAY-123");
        }
        Error::InvalidUrl | Error::WrongOrigin => {
            return ServerError::invalid(
                "expected a Jira browse URL on the server's configured Jira site",
            );
        }
        Error::InvalidCursor => {
            return ServerError::invalid("expected a Jira cursor from next_cursor");
        }
        Error::Busy => (
            StatusCode::SERVICE_UNAVAILABLE,
            "jira_busy",
            "too many Jira reads are in progress; try again shortly",
        ),
        Error::RateLimited => (
            StatusCode::SERVICE_UNAVAILABLE,
            "jira_rate_limited",
            "Jira is rate limiting reads; try again later",
        ),
        Error::Upstream => (
            StatusCode::BAD_GATEWAY,
            "jira_upstream",
            "Jira did not return a usable response",
        ),
    };
    ServerError::new(status, code, message)
}

#[cfg(test)]
mod tests;
