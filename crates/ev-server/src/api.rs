use std::collections::HashMap;

use axum::body::Body;
use axum::http::Request;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tokio::{
    sync::{AcquireError, OwnedSemaphorePermit},
    time::Instant,
};

use crate::auth::{Admission, authenticate};
use crate::routes::{self, Call, Handler, Pending, Reply, Route, done, json_response};
use crate::{App, error::ServerError};
use ev_session::timing::Histogram;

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

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct HandlerQueueTime(pub(crate) std::time::Duration);

pub(crate) async fn handle(app: App, request: Request<Body>) -> Response {
    // timed from the request head to the handler's response, before
    // compression and any write, so a stream counts once. only the
    // start waits here: each request allocates what its future holds.
    let start = Instant::now();
    let (response, histogram) = execute(app, request, start).await;
    histogram.record(start.elapsed());
    response
}

/// Answers `request`, with the histogram that times it: its route's, or
/// `other`'s when no route matched.
async fn execute(
    app: App,
    request: Request<Body>,
    started: Instant,
) -> (Response, &'static Histogram) {
    let admission = if app.trusted {
        Admission::TrustedUnix
    } else {
        let remote = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0);
        match authenticate(&app, request.headers(), remote).await {
            Ok(admission) => admission,
            Err(error) => return refused(&app, None, error),
        }
    };
    let (mut head, body) = request.into_parts();
    let (route, params) = match routes::find(&head.method, head.uri.path()) {
        Ok(found) => found,
        Err(error) => return refused(&app, None, error),
    };
    let client = match client(&head.headers) {
        Ok(client) => client,
        Err(error) => return refused(&app, Some(route), error),
    };
    if let Err(error) = routes::admit(admission, route, &client) {
        return refused(&app, Some(route), error);
    }
    let mut query = HashMap::new();
    if let Some(raw) = head.uri.query() {
        // Each valid byte may be percent encoded. Bound the new sampling
        // query even before decoding its fields into owned strings.
        const LINKED_QUERY_BYTES: usize =
            3 * (33 * ev_session::MAX_LINKED_OBSERVATIONS - 1 + 32 + "lineage=&children=".len());
        if raw.len() > LINKED_QUERY_BYTES && route.path == routes::LINKED_STATUS_PATH {
            return refused(
                &app,
                Some(route),
                ServerError::invalid("linked status query is too long"),
            );
        }
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            if query.insert(key.into_owned(), value.into_owned()).is_some()
                && (matches!(route.handler, Handler::SessionPage)
                    || route.path == routes::LINKED_STATUS_PATH)
            {
                return refused(
                    &app,
                    Some(route),
                    ServerError::invalid("duplicate query parameter"),
                );
            }
        }
    }
    let (body, stream) = match routes::body(route, body).await {
        Ok(read) => read,
        Err(error) => return refused(&app, Some(route), error),
    };
    let call = Call {
        app,
        started,
        params,
        query,
        upgrade: head.extensions.remove::<hyper::upgrade::OnUpgrade>(),
        headers: head.headers,
        client,
        body,
        stream,
    };
    // the histogram is named after the waits that hold the most: what the
    // future keeps across them is what each request allocates.
    let (reply, histogram) = match route.handler {
        Handler::Blocking(handler) => {
            // waiting here holds no thread, and a caller that leaves
            // while waiting never starts its work.
            let permit = call.app.handlers.clone().acquire_owned().await;
            let histogram = call.app.requests.histogram(Some(route));
            let reply = blocking(permit, move || handler(&call)).await;
            (reply, histogram)
        }
        Handler::Async(handler) => {
            let histogram = call.app.requests.histogram(Some(route));
            (handler(call).await, histogram)
        }
        Handler::SessionPage => {
            let histogram = call.app.requests.histogram(Some(route));
            (crate::sessions::page(call).await, histogram)
        }
        Handler::SessionList => {
            let histogram = call.app.requests.histogram(Some(route));
            (crate::sessions::list(call).await, histogram)
        }
    };
    (reply.unwrap_or_else(IntoResponse::into_response), histogram)
}

/// Runs `work` on a blocking worker under one of the `handlers` permits.
/// The work starts here, not at the first poll: the future keeps only its
/// handle, as each request allocates what its future keeps.
pub(crate) fn blocking<T: Send + 'static>(
    permit: Result<OwnedSemaphorePermit, AcquireError>,
    work: impl FnOnce() -> Result<T, ServerError> + Send + 'static,
) -> impl Future<Output = Result<T, ServerError>> {
    let task = tokio::task::spawn_blocking(move || {
        // held until the work ends, even if the caller has left.
        let _permit = permit;
        work()
    });
    async {
        task.await
            .map_err(ServerError::from)
            .and_then(|reply| reply)
    }
}

/// The answer to a request refused before its handler, timed under
/// `route`, or `other` when none matched.
fn refused(app: &App, route: Option<&Route>, error: ServerError) -> (Response, &'static Histogram) {
    (error.into_response(), app.requests.histogram(route))
}

/// The client's name, which sessions record and send to every follower.
fn client(headers: &axum::http::HeaderMap) -> Result<String, ServerError> {
    Ok(match headers.get("X-Ev-Client") {
        None => String::new(),
        Some(name) => name
            .to_str()
            .ok()
            .filter(|name| name.len() <= MAX_CLIENT)
            .ok_or_else(|| {
                ServerError::invalid("X-Ev-Client takes at most 256 visible ASCII characters")
            })?
            .to_owned(),
    })
}

pub(crate) fn info(call: &Call) -> Reply {
    #[derive(serde::Serialize)]
    struct Info<'a> {
        api: u32,
        build: &'a str,
        name: &'a str,
        defaults: ev_protocol::Settings,
        capabilities: &'a [&'a str],
        sessions_directory: std::path::PathBuf,
        owner_domain: &'a ev_protocol::OwnerDomain,
        service_providers: Vec<ev_provider::config::Row>,
        service_defaults: ev_provider::config::Defaults,
        host: serde_json::Value,
    }
    let app = &call.app;
    let providers = app.providers.info()?;
    let mut capabilities = vec![
        ev_protocol::SESSION_INPUTS_CAPABILITY,
        ev_protocol::GUARDED_ANSWER_CAPABILITY,
        ev_protocol::SESSION_PAGE_CAPABILITY,
        ev_protocol::session_labels::CAPABILITY,
        ev_protocol::CONDITIONAL_FILE_READ_CAPABILITY,
        ev_protocol::ASSISTANT_CAPABILITY,
        ev_protocol::NAMED_ASSISTANTS_CAPABILITY,
        ev_protocol::PULL_WRITE_VIEWER_CAPABILITY,
    ];
    if providers.goals {
        capabilities.push("goals-v2");
    }
    if app.sessions.jira().configured() {
        capabilities.push(ev_session::jira::CAPABILITY);
    }
    Ok(json_response(Info {
        api: ev_protocol::API,
        build: &app.config.build,
        name: app.targets.local_name(),
        defaults: providers.defaults,
        capabilities: &capabilities,
        sessions_directory: app.config.state_dir.join("sessions"),
        owner_domain: &app.owner_domain,
        service_providers: providers.providers,
        service_defaults: providers.effective,
        host: app.host.report(
            &app.config.cwd,
            &app.config.state_dir,
            app.sessions.loaded_counts(),
        ),
    }))
}
/// The phone's route, available only over the trusted Unix socket.
pub(crate) fn pairing(call: Call) -> Pending {
    Box::pin(async move {
        let app = &call.app;
        // an explicit phone destination can use the TCP credential even when
        // the bind itself is not a usable destination.
        let for_override = call.query("override") == "true";
        let tailnet = app
            .tailnet_address
            .get()
            .filter(|_| !for_override || app.config.listen.is_none());
        let target = if let Some(address) = tailnet {
            json!({"address": format!("http://{address}")})
        } else if let Some(address) = app.config.listen {
            let token = if !for_override && ev_client::pairing::unusable_ip(address.ip()).is_some()
            {
                ""
            } else {
                app.bearer.strip_prefix("Bearer ").unwrap_or_default()
            };
            json!({"address": format!("http://{address}"), "token": token})
        } else {
            serde_json::Value::Null
        };
        let mut response = json_response(target);
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        Ok(response)
    })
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
pub(crate) fn activity(call: Call) -> Pending {
    Box::pin(async move {
        // Wait before taking a shared worker. Keep the turn through catalogue
        // capture and cache update, even if the caller disconnects.
        let turn = call.app.activity_turn.clone().lock_owned().await;
        let permit = call.app.handlers.clone().acquire_owned().await;
        blocking(permit, move || {
            let _turn = turn;
            activity_snapshot(&call)
        })
        .await
    })
}

fn activity_snapshot(call: &Call) -> Reply {
    let app = &call.app;
    let now = chrono::Utc::now().fixed_offset();
    let since = crate::activity::since(call.query("since"), now)?;
    let sessions = app.activity.sessions(
        &app.config.state_dir.join("sessions"),
        &app.sessions.list_legacy_shared()?,
        since,
    );
    Ok(json_response(
        json!({"now":now,"since":since,"sessions":sessions}),
    ))
}

#[cfg(all(test, feature = "perf"))]
mod perf;
#[cfg(test)]
pub(crate) mod tests;
