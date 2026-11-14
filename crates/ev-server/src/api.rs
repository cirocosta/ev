use std::collections::HashMap;
use std::time::Instant;

use axum::body::Body;
use axum::http::Request;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::auth::{Admission, authenticate};
use crate::routes::{self, Call, Handler, Pending, Reply, Route, done, json_response};
use crate::{App, error::ServerError};

/// How many blocking handlers run at once. Slow ones, such as an archive
/// that removes a workspace, would otherwise take every thread of the
/// runtime's blocking pool (512 by default), which streams, admission, and
/// the sessions' own work also need.
pub(crate) const BLOCKING_HANDLERS: usize = 256;
/// How many preparations and volume transfers run at once. Each holds a
/// blocking thread for up to an hour, outside the handlers' bound; a
/// burst of volume sessions would otherwise take the threads that stream
/// attaches, admission and shutdown need.
pub(crate) const LONG_WORKERS: usize = 64;

/// The longest client name a request may carry.
const MAX_CLIENT: usize = 256;

pub(crate) async fn handle(app: App, request: Request<Body>) -> Response {
    // timed from the request head to the response head: a stream counts
    // once, when its head is ready.
    let start = Instant::now();
    let requests = app.requests;
    let mut matched = None;
    let response = match execute(app, request, &mut matched).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    requests.record(matched, start.elapsed());
    response
}

/// Answers `request`, setting `matched` once a route matches it.
async fn execute(
    app: App,
    request: Request<Body>,
    matched: &mut Option<&'static Route>,
) -> Result<Response, ServerError> {
    let admission = if app.trusted {
        Admission::TrustedUnix
    } else {
        let remote = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0);
        authenticate(&app, request.headers(), remote).await?
    };
    let (mut head, body) = request.into_parts();
    let (route, params) = routes::find(&head.method, head.uri.path())?;
    *matched = Some(route);
    // sessions record the client's name and send it to every follower.
    let client = match head.headers.get("X-Ev-Client") {
        None => String::new(),
        Some(name) => name
            .to_str()
            .ok()
            .filter(|name| name.len() <= MAX_CLIENT)
            .ok_or_else(|| {
                ServerError::invalid("X-Ev-Client takes at most 256 visible ASCII characters")
            })?
            .to_owned(),
    };
    routes::admit(&app, admission, route, &client)?;
    let query: HashMap<String, String> = head.uri.query().map_or_else(HashMap::new, |query| {
        url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect()
    });
    let (body, stream) = routes::body(route, body).await?;
    let call = Call {
        app,
        params,
        query,
        upgrade: head.extensions.remove::<hyper::upgrade::OnUpgrade>(),
        headers: head.headers,
        client,
        body,
        stream,
    };
    match route.handler {
        Handler::Blocking(handler) => {
            // waiting here holds no thread, and a caller that leaves
            // while waiting never starts its work.
            let permit = call.app.handlers.clone().acquire_owned().await;
            tokio::task::spawn_blocking(move || {
                // held until the work ends, even if the caller has left.
                let _permit = permit;
                handler(&call)
            })
            .await?
        }
        Handler::Async(handler) => handler(call).await,
    }
}

pub(crate) fn info(call: &Call) -> Reply {
    let app = &call.app;
    let defaults = app.providers.defaults()?;
    let snapshot = app.providers.read()?;
    // every server serves every route; only goals depend on a
    // configured decisions provider.
    let mut capabilities = Vec::new();
    if app
        .providers
        .resolve("decisions")
        .is_ok_and(|(connection, _)| app.providers.key_for(&connection).is_ok())
    {
        capabilities.push("goals");
    }
    Ok(json_response(json!({
        "api":ev_protocol::API,"build":app.config.build,"name":app.targets.local_name(),"defaults":defaults,
        "capabilities":capabilities,
        "sessions_directory":app.config.state_dir.join("sessions"),
        "owner_domain":app.owner_domain,
        "service_providers":snapshot.get("providers"),"service_defaults":snapshot.get("effective"),
        "host":app.host.report(&app.config.cwd,&app.config.state_dir,app.sessions.loaded_counts()),
    })))
}
/// Stops the server. It runs on the runtime, so a server whose blocking
/// workers are all busy can still be told to stop.
pub(crate) fn shutdown(call: Call) -> Pending {
    Box::pin(async move {
        call.app.shutdown.send_replace(true);
        Ok(done())
    })
}
fn refresh(call: &Call) -> bool {
    matches!(call.query("refresh"), "true" | "1")
}
pub(crate) fn machine(call: &Call) -> Reply {
    Ok(json_response(call.app.machine.report(&call.app)?))
}
#[allow(clippy::unnecessary_wraps)] // route handlers share this signature
pub(crate) fn timing(call: &Call) -> Reply {
    let mut timing = call.app.sessions.timing();
    timing.requests = call.app.requests.read();
    Ok(json_response(timing))
}
pub(crate) fn machines(call: &Call) -> Reply {
    Ok(json_response(call.app.targets.machines(refresh(call))?))
}
pub(crate) fn compute(call: &Call) -> Reply {
    // checks reach the owner's clusters and machines, and the listing
    // names them: the server's own machine only.
    let pools = call.app.sessions.compute_pools(refresh(call))?;
    Ok(json_response(json!({ "pools": pools })))
}
pub(crate) fn activity(call: &Call) -> Reply {
    let app = &call.app;
    let now = chrono::Utc::now().fixed_offset();
    let since = crate::activity::since(call.query("since"), now)?;
    let sessions = app.activity.sessions(
        &app.config.state_dir.join("sessions"),
        &app.sessions.list_shared()?,
        since,
    );
    Ok(json_response(
        json!({"now":now,"since":since,"sessions":sessions}),
    ))
}

#[cfg(all(test, feature = "perf"))]
mod perf;
#[cfg(test)]
mod tests;
