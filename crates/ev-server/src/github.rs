//! GitHub routes: repository-scoped reads and writes for clients that
//! browse and act without a checkout or a session. The server's own
//! credential reaches GitHub; see `ev_session::github`.
use crate::error::ServerError;
use crate::routes::{Call, Pending, json_response};
use ev_session::github::{Kind, OperationRequest};

/// A positive number from a path parameter or query value.
fn number(raw: &str, what: &str) -> Result<u64, ServerError> {
    raw.parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| ServerError::invalid(format!("{what} must be a positive number")))
}

fn optional(call: &Call, key: &str) -> Result<Option<u64>, ServerError> {
    match call.query.get(key) {
        None => Ok(None),
        Some(raw) => raw
            .parse::<u64>()
            .map(Some)
            .map_err(|_| ServerError::invalid(format!("{key} must be a number"))),
    }
}

pub(crate) fn connection(call: Call) -> Pending {
    Box::pin(async move { Ok(json_response(call.app.github.connection().await?)) })
}

pub(crate) fn repository(call: Call) -> Pending {
    Box::pin(async move {
        let github = &call.app.github;
        let (owner, name) = (call.param(0), call.param(1));
        let result = match call.query("view") {
            "" => github.repository(owner, name).await?,
            "viewer" => github.repository_viewer(owner, name).await?,
            "counts" => github.repository_counts(owner, name).await?,
            _ => return Err(ServerError::invalid("view must be viewer or counts")),
        };
        Ok(json_response(result))
    })
}

pub(crate) fn labels(call: Call) -> Pending {
    Box::pin(async move {
        let page = match call.query.get("page") {
            None => 1,
            Some(raw) => u32::try_from(number(raw, "page")?)
                .map_err(|_| ServerError::invalid("page is too large"))?,
        };
        Ok(json_response(
            call.app
                .github
                .labels(call.param(0), call.param(1), page)
                .await?,
        ))
    })
}

pub(crate) fn image_previews(call: Call) -> Pending {
    Box::pin(async move {
        let request = call.json()?;
        let mut response = json_response(
            call.app
                .github
                .image_previews(call.param(0), call.param(1), request)
                .await?,
        );
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("private, no-store"),
        );
        Ok(response)
    })
}

pub(crate) fn upload_image(call: Call) -> Pending {
    Box::pin(async move {
        let (owner, name) = (call.param(0).to_owned(), call.param(1).to_owned());
        Ok(json_response(
            call.app
                .github
                .upload_image(&owner, &name, call.body)
                .await?,
        ))
    })
}

fn list(call: Call, kind: Kind) -> Pending {
    Box::pin(async move {
        let state = match call.query("state") {
            "" => "open",
            state => state,
        };
        let page = match call.query("page") {
            "" => 1,
            raw => u32::try_from(number(raw, "page")?)
                .map_err(|_| ServerError::invalid("page is too large"))?,
        };
        let github = &call.app.github;
        if kind == Kind::Pull && call.query.contains_key("warm") {
            let refresh = call.query.get("refresh").map(String::as_str);
            let paging = call.query.get("paging").map(String::as_str);
            if call.query("warm") != "1"
                || state != "open"
                || !matches!(refresh, None | Some("1"))
                || (page == 1 && paging.is_some())
                || (page > 1 && (paging.is_none_or(str::is_empty) || refresh.is_some()))
            {
                return Err(ServerError::invalid(
                    "use warm=1 for open pulls, refresh=1 on page 1, or paging on later pages",
                ));
            }
            let mut response = json_response(
                github
                    .warm_pulls(
                        call.param(0),
                        call.param(1),
                        page,
                        refresh.is_some(),
                        paging,
                    )
                    .await?,
            );
            response.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store"),
            );
            return Ok(response);
        }
        Ok(json_response(
            github
                .list(call.param(0), call.param(1), kind, state, page)
                .await?,
        ))
    })
}
pub(crate) fn issues(call: Call) -> Pending {
    list(call, Kind::Issue)
}
pub(crate) fn pulls(call: Call) -> Pending {
    list(call, Kind::Pull)
}

pub(crate) fn issue(call: Call) -> Pending {
    Box::pin(async move {
        let n = number(call.param(2), "an issue number")?;
        let github = &call.app.github;
        let detail = if call.query("refresh_viewer") == "1" {
            github
                .refresh_issue(call.param(0), call.param(1), n)
                .await?
        } else {
            github.issue(call.param(0), call.param(1), n).await?
        };
        Ok(json_response(detail))
    })
}

pub(crate) fn pull(call: Call) -> Pending {
    Box::pin(async move {
        let n = number(call.param(2), "a pull request number")?;
        let github = &call.app.github;
        let detail = if call.query("refresh_viewer") == "1" {
            github.refresh_pull(call.param(0), call.param(1), n).await?
        } else {
            github.pull(call.param(0), call.param(1), n).await?
        };
        Ok(json_response(detail))
    })
}

pub(crate) fn pull_ready(call: Call) -> Pending {
    Box::pin(async move {
        let n = number(call.param(2), "a pull request number")?;
        let github = &call.app.github;
        Ok(json_response(
            github.pull_ready(call.param(0), call.param(1), n).await?,
        ))
    })
}

pub(crate) fn pull_files(call: Call) -> Pending {
    Box::pin(async move {
        let n = number(call.param(2), "a pull request number")?;
        let page = match call.query.get("page") {
            None => 1,
            Some(raw) => u32::try_from(number(raw, "page")?)
                .map_err(|_| ServerError::invalid("page is too large"))?,
        };
        Ok(json_response(
            call.app
                .github
                .pull_files(call.param(0), call.param(1), n, page, None)
                .await?,
        ))
    })
}

pub(crate) fn checks(call: Call) -> Pending {
    Box::pin(async move {
        let n = number(call.param(2), "a pull request number")?;
        let github = &call.app.github;
        Ok(json_response(
            github.checks(call.param(0), call.param(1), n).await?,
        ))
    })
}

pub(crate) fn job(call: Call) -> Pending {
    Box::pin(async move {
        let id = number(call.param(2), "a job id")?;
        let github = &call.app.github;
        Ok(json_response(
            github.job(call.param(0), call.param(1), id).await?,
        ))
    })
}

pub(crate) fn job_log(call: Call) -> Pending {
    Box::pin(async move {
        let id = number(call.param(2), "a job id")?;
        let (offset, limit) = (optional(&call, "offset")?, optional(&call, "limit")?);
        let before = optional(&call, "before")?;
        let github = &call.app.github;
        let response = match (offset, before) {
            (Some(_), Some(_)) => {
                return Err(ServerError::invalid(
                    "offset and before are mutually exclusive",
                ));
            }
            (_, Some(before)) => {
                github
                    .job_log_before(call.param(0), call.param(1), id, before, limit)
                    .await?
            }
            _ => {
                github
                    .job_log(call.param(0), call.param(1), id, offset, limit)
                    .await?
            }
        };
        Ok(json_response(response))
    })
}

pub(crate) fn attempt_jobs(call: Call) -> Pending {
    Box::pin(async move {
        let run = number(call.param(2), "a run id")?;
        let attempt = number(call.query("attempt"), "attempt")?;
        let github = &call.app.github;
        Ok(json_response(
            github
                .attempt_jobs(call.param(0), call.param(1), run, attempt)
                .await?,
        ))
    })
}

/// Sends a write, or observes it. The work runs as a task of its own: a
/// client that disconnects must not cancel it between saving a record and
/// releasing the operation's lock, nor between a request and its receipt.
pub(crate) fn submit(call: Call) -> Pending {
    Box::pin(async move {
        let request: OperationRequest = call.json()?;
        let github = call.app.github.clone();
        let (owner, name) = (call.param(0).to_owned(), call.param(1).to_owned());
        let client = call.client.clone();
        let status =
            tokio::spawn(async move { github.submit(&owner, &name, &client, request).await })
                .await
                .map_err(|_| ServerError::internal("the GitHub write task failed"))??;
        Ok(json_response(status))
    })
}

pub(crate) fn ready_status(call: Call) -> Pending {
    Box::pin(async move {
        let github = call.app.github.clone();
        let id = call.param(0).to_owned();
        let status = tokio::spawn(async move { github.ready_status(&id).await })
            .await
            .map_err(|_| ServerError::internal("the GitHub ready status task failed"))??;
        Ok(json_response(status))
    })
}

/// Checks a repository's operation without driving the write ledger.
pub(crate) fn observe_operation(call: Call) -> Pending {
    Box::pin(async move {
        let github = &call.app.github;
        Ok(json_response(
            github
                .observe_operation(call.param(0), call.param(1), call.param(2))
                .await?,
        ))
    })
}

pub(crate) fn operation(call: Call) -> Pending {
    Box::pin(async move {
        let github = call.app.github.clone();
        let id = call.param(0).to_owned();
        let status = tokio::spawn(async move { github.operation(&id).await })
            .await
            .map_err(|_| ServerError::internal("the GitHub write task failed"))??;
        Ok(json_response(status))
    })
}
