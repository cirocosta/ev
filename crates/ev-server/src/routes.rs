//! The route table. A request is matched before its body is read, so a bad
//! route, method, or caller costs no body and no blocking hop.
use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use ev_protocol::timing::RequestTiming;
use ev_session::timing::Histogram;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::{App, error::ServerError};

/// Who may call a route. A network caller is admitted by the listener but
/// still untrusted; `local` routes answer it 403.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Access {
    /// Requires a nonempty `X-Ev-Client`.
    pub client: bool,
    /// Requires the trusted Unix socket.
    pub local: bool,
}
/// Bootstrap routes stay callable by any build, which may send no client.
pub(crate) const OPEN: Access = Access {
    client: false,
    local: false,
};
/// A bootstrap route only the server's own machine may call.
pub(crate) const OPEN_LOCAL: Access = Access {
    client: false,
    local: true,
};
pub(crate) const CLIENT: Access = Access {
    client: true,
    local: false,
};
pub(crate) const LOCAL: Access = Access {
    client: true,
    local: true,
};

const MAX_GITHUB_OPERATION_BODY: usize = 6400 << 10;

/// How much of a request body the route reads before its handler runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Limit {
    /// The body is never read.
    Empty,
    /// The body is buffered up to this many bytes, in 30 s; more is 413.
    Read(usize),
    /// As [`Limit::Read`], but a body that declares its length gets another
    /// second for each 64 KiB: an image may come over a slow link. The
    /// async client allows its upload as long.
    Image(usize),
    /// The handler streams the body itself.
    Stream,
}
pub(crate) const LINKED_STATUS_PATH: &str = "/v1/sessions/{}/incarnations/{}/linked-status";
/// The default cap of a JSON body.
pub(crate) const JSON: Limit = Limit::Read(2 << 20);

pub(crate) type Reply = Result<Response, ServerError>;
pub(crate) type Pending = Pin<Box<dyn Future<Output = Reply> + Send>>;

pub(crate) enum Handler {
    /// Runs on the blocking pool: it may take locks and touch files.
    Blocking(fn(&Call) -> Reply),
    /// Runs on the runtime: streams and work that awaits.
    Async(fn(Call) -> Pending),
    /// Takes a catalogue turn before it takes a blocking worker.
    SessionList,
    SessionPage,
}

pub(crate) struct Route {
    pub method: Method,
    /// `/`-separated literals; `{}` is a parameter.
    pub path: &'static str,
    pub access: Access,
    pub body: Limit,
    pub handler: Handler,
    /// Its position in the table, which picks its request histogram.
    pub index: usize,
}

/// One request, as its handler sees it.
pub(crate) struct Call {
    pub app: App,
    /// When the request head arrived, before authentication and body reads.
    pub started: tokio::time::Instant,
    /// Percent-decoded path parameters, in order.
    pub params: Vec<String>,
    pub query: HashMap<String, String>,
    pub headers: HeaderMap,
    pub upgrade: Option<hyper::upgrade::OnUpgrade>,
    pub client: String,
    pub body: Bytes,
    /// The unread body of a [`Limit::Stream`] route.
    pub stream: Option<Body>,
}
impl Call {
    pub fn param(&self, index: usize) -> &str {
        &self.params[index]
    }
    pub fn query(&self, key: &str) -> &str {
        self.query.get(key).map_or("", String::as_str)
    }
    /// The `after` cursor of a stream; 0 when absent.
    pub fn after(&self) -> Result<u64, ServerError> {
        self.query
            .get("after")
            .map_or(Ok(0), |s| s.parse::<u64>())
            .map_err(|_| ServerError::invalid("after must be a sequence number"))
    }
    /// Decodes the body as `T`, a request type that refuses the fields it
    /// does not define.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, ServerError> {
        // a struct also decodes from an array, by position; a request is
        // an object.
        if self.body.trim_ascii_start().first() != Some(&b'{') {
            return Err(ServerError::invalid("request must be a JSON object"));
        }
        serde_json::from_slice(&self.body)
            .map_err(|e| ServerError::invalid(format!("invalid request: {e}")))
    }
    /// Decodes the body as a JSON object with only `fields`: for a body
    /// passed on as a `Value`, or a type that itself ignores unknown fields.
    pub fn decode<T: DeserializeOwned>(&self, fields: &[&str]) -> Result<T, ServerError> {
        let value: Value = serde_json::from_slice(&self.body)
            .map_err(|e| ServerError::invalid(format!("invalid request: {e}")))?;
        let object = value
            .as_object()
            .ok_or_else(|| ServerError::invalid("request must be a JSON object"))?;
        if let Some(field) = object.keys().find(|key| !fields.contains(&key.as_str())) {
            return Err(ServerError::invalid(format!(
                "unknown request field {field:?}"
            )));
        }
        serde_json::from_value(value)
            .map_err(|e| ServerError::invalid(format!("invalid request: {e}")))
    }
}

/// A 200 with `value` as its JSON body, encoded once from the value itself.
pub(crate) fn json_response(value: impl serde::Serialize) -> Response {
    axum::Json(value).into_response()
}
pub(crate) fn done() -> Response {
    json_response(json!({}))
}
pub(crate) fn bytes_response(data: Vec<u8>, mime: &'static str, cache: &'static str) -> Response {
    (
        [
            ("Content-Type", mime),
            ("Cache-Control", cache),
            ("X-Content-Type-Options", "nosniff"),
        ],
        data,
    )
        .into_response()
}
pub(crate) fn tagged_response(
    body: axum::body::Bytes,
    tag: &str,
    headers: &HeaderMap,
) -> Result<Response, ServerError> {
    let matched = headers
        .get("If-None-Match")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|header| {
            header.split(',').any(|item| {
                let item = item.trim().trim_start_matches("W/");
                item == "*" || item == tag
            })
        });
    let mut response = if matched {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([("Content-Type", "application/json")], body).into_response()
    };
    response.headers_mut().insert(
        "ETag",
        HeaderValue::from_str(tag).map_err(|e| ServerError::internal(e.to_string()))?,
    );
    Ok(response)
}

fn route(
    method: Method,
    path: &'static str,
    access: Access,
    body: Limit,
    handler: Handler,
) -> Route {
    Route {
        method,
        path,
        access,
        body,
        handler,
        index: 0,
    }
}
/// The routes, first match wins: a literal segment must precede a
/// parameter at the same position, which `literals_precede_parameters`
/// checks.
#[rustfmt::skip]
#[allow(clippy::too_many_lines)] // one route per line keeps the table auditable
fn table() -> Vec<Route> {
    use Handler::{Async, Blocking};
    use Limit::{Empty, Image, Read, Stream};
    use Method as M;
    use crate::{api, github, jira, mcp, notifications, peers, providers, sessions, ssh, voice, volumes, terminal};
    let file = Read(ev_protocol::FILE_JSON_BYTES);
    vec![
        route(M::GET, "/v1/info", OPEN, Empty, Blocking(api::info)),
        route(M::GET, "/v1/pairing", LOCAL, Empty, Async(api::pairing)),
        route(M::POST, "/v1/shutdown", OPEN_LOCAL, JSON, Async(api::shutdown)),
        route(M::GET, "/v1/models", CLIENT, Empty, Blocking(providers::models)),
        route(M::GET, "/v1/providers/metrics", CLIENT, Empty, Blocking(providers::provider_metrics)),
        route(M::GET, "/v1/providers/settings", CLIENT, Empty, Blocking(providers::provider_settings)),
        route(M::PUT, "/v1/providers/settings", LOCAL, JSON, Blocking(providers::save_provider_settings)),
        route(M::PUT, "/v1/providers/defaults", CLIENT, JSON, Blocking(providers::save_provider_defaults)),
        route(M::PUT, "/v1/providers/{}/credentials", LOCAL, JSON, Blocking(providers::set_provider_key)),
        route(M::DELETE, "/v1/providers/{}/credentials", LOCAL, JSON, Blocking(providers::log_out_provider)),
        route(M::GET, "/v1/server/machine", CLIENT, Empty, Blocking(api::machine)),
        route(M::GET, "/v1/server/timing", CLIENT, Empty, Blocking(api::timing)),
        route(M::GET, "/v1/machines", LOCAL, Empty, Blocking(api::machines)),
        route(M::GET, "/v1/directories", LOCAL, Empty, Async(crate::files::host_directories)),
        route(M::GET, "/v1/activity", CLIENT, Empty, Async(api::activity)),
        route(M::GET, "/v1/jira/mine", CLIENT, Empty, Async(jira::mine)),
        route(M::GET, "/v1/jira/issues/{}", CLIENT, Empty, Async(jira::issue)),
        route(M::POST, "/v1/git/review", CLIENT, Read(64 << 10), Blocking(crate::git_review::review)),
        route(M::GET, "/v1/ssh/aliases", LOCAL, Empty, Blocking(ssh::ssh_aliases)),
        route(M::POST, "/v1/ssh/operations", LOCAL, JSON, Blocking(ssh::begin_ssh)),
        route(M::GET, "/v1/ssh/operations/{}", LOCAL, Empty, Blocking(ssh::ssh_operation)),
        route(M::DELETE, "/v1/ssh/operations/{}", LOCAL, Empty, Blocking(ssh::cancel_ssh)),
        // server-owned host terminals
        route(M::POST, "/v1/terminals", CLIENT, JSON, Blocking(terminal::create)),
        route(M::GET, "/v1/terminals", CLIENT, Empty, Blocking(terminal::list)),
        route(M::GET, "/v1/terminals/{}/attach", CLIENT, Empty, Async(terminal::attach)),
        route(M::GET, "/v1/terminals/{}", CLIENT, Empty, Blocking(terminal::describe)),
        route(M::DELETE, "/v1/terminals/{}", CLIENT, Empty, Blocking(terminal::close)),
        // schedules
        route(M::GET, "/v1/schedules", CLIENT, Empty, Blocking(crate::schedules::list)),
        route(M::POST, "/v1/schedules", CLIENT, JSON, Blocking(crate::schedules::create)),
        route(M::GET, "/v1/schedules/{}", CLIENT, Empty, Blocking(crate::schedules::status)),
        route(M::DELETE, "/v1/schedules/{}", CLIENT, Empty, Blocking(crate::schedules::delete)),
        route(M::POST, "/v1/schedules/{}/cancel", CLIENT, JSON, Blocking(crate::schedules::cancel)),
        route(M::POST, "/v1/schedules/{}/pause", CLIENT, JSON, Blocking(crate::schedules::pause)),
        route(M::POST, "/v1/schedules/{}/resume", CLIENT, JSON, Blocking(crate::schedules::resume)),
        route(M::POST, "/v1/schedules/{}/revise", CLIENT, JSON, Blocking(crate::schedules::revise)),
        route(M::GET, "/v1/review-watches", CLIENT, Empty, Blocking(crate::review_watches::list)),
        route(M::POST, "/v1/review-watches", CLIENT, JSON, Async(crate::review_watches::create)),
        route(M::POST, "/v1/review-watches/{}/cancel", CLIENT, Empty, Blocking(crate::review_watches::cancel)),
        // sessions
        route(M::GET, "/v1/session-page", CLIENT, Empty, Handler::SessionPage),
        route(M::GET, "/v1/sessions", CLIENT, Empty, Handler::SessionList),
        route(M::POST, "/v1/sessions", CLIENT, JSON, Blocking(sessions::create)),
        route(M::PUT, "/v1/assistant", CLIENT, JSON, Blocking(sessions::assistant)),
        route(M::PUT, "/v1/assistant/labels", CLIENT, JSON, Blocking(crate::assistants::set_primary_labels)),
        route(M::GET, "/v1/assistants", CLIENT, Empty, Blocking(crate::assistants::catalog)),
        route(M::POST, "/v1/assistants", CLIENT, Read(512 << 10), Blocking(crate::assistants::create)),
        route(M::PUT, "/v1/assistants/{}/open", CLIENT, Empty, Blocking(crate::assistants::open)),
        route(M::PUT, "/v1/assistants/{}/name", CLIENT, JSON, Blocking(crate::assistants::rename)),
        route(M::PUT, "/v1/assistants/{}/labels", CLIENT, JSON, Blocking(crate::assistants::set_labels)),
        route(M::PUT, "/v1/assistants/{}/instructions", CLIENT, Read(512 << 10), Blocking(crate::assistants::save_instructions)),
        route(M::GET, "/v1/sessions/{}/events", CLIENT, Empty, Async(sessions::events)),
        // every command a client sends a session; each takes any client.
        route(M::POST, "/v1/sessions/{}/commands", CLIENT, JSON, Blocking(sessions::command)),
        route(M::GET, "/v1/sessions/{}/inputs/{}", CLIENT, Empty, Blocking(sessions::input_status)),
        route(M::GET, "/v1/sessions/{}/questions", CLIENT, Empty, Blocking(sessions::questions)),
        route(M::GET, "/v1/sessions/{}/questions/{}", CLIENT, Empty, Blocking(sessions::question)),
        route(M::POST, "/v1/sessions/{}/questions/{}/{}", CLIENT, Read(128 << 10), Blocking(sessions::question_operation)),
        route(M::POST, "/v1/sessions/{}/workspace", CLIENT, Empty, Blocking(sessions::retry_workspace)),
        route(M::PUT, "/v1/sessions/{}/archive", CLIENT, JSON, Blocking(sessions::archive)),
        route(M::DELETE, "/v1/sessions/{}/archive/workspace", CLIENT, Empty, Blocking(sessions::confirm_archive_cleanup)),
        route(M::DELETE, "/v1/sessions/{}/incarnations/{}/archive/workspace", CLIENT, Empty, Blocking(sessions::confirm_archive_cleanup)),
        route(M::GET, "/v1/sessions/{}", CLIENT, Empty, Async(sessions::show)),
        route(M::DELETE, "/v1/sessions/{}", CLIENT, Empty, Blocking(sessions::delete)),
        route(M::POST, "/v1/sessions/{}/forks", CLIENT, JSON, Blocking(sessions::fork)),
        route(M::POST, "/v1/sessions/{}/label", CLIENT, JSON, Blocking(sessions::label)),
        route(M::PUT, "/v1/sessions/{}/labels", CLIENT, JSON, Blocking(sessions::set_labels)),
        route(M::GET, "/v1/sessions/{}/verdicts", CLIENT, Empty, Blocking(sessions::verdicts)),
        route(M::GET, "/v1/sessions/{}/changes", CLIENT, Empty, Blocking(sessions::changes)),
        route(M::GET, "/v1/sessions/{}/changes/file", CLIENT, Empty, Blocking(sessions::file_change)),
        route(M::GET, "/v1/sessions/{}/file", CLIENT, Empty, Blocking(sessions::read_file)),
        route(M::GET, "/v1/sessions/{}/file/head", CLIENT, Empty, Blocking(sessions::read_file_head)),
        route(M::PUT, "/v1/sessions/{}/file", CLIENT, file, Blocking(sessions::save_file)),
        route(M::GET, "/v1/sessions/{}/files", CLIENT, Empty, Blocking(sessions::list_files)),
        route(M::GET, "/v1/sessions/{}/files/status", CLIENT, Empty, Blocking(sessions::file_status)),
        route(M::GET, "/v1/sessions/{}/files/all", CLIENT, Empty, Blocking(sessions::all_files)),
        route(M::GET, "/v1/sessions/{}/image", CLIENT, Empty, Blocking(sessions::image)),
        route(M::GET, "/v1/sessions/{}/document/file", CLIENT, Empty, Blocking(sessions::document_file)),
        route(M::GET, "/v1/sessions/{}/document/image", CLIENT, Empty, Blocking(sessions::document_image)),
        route(M::POST, "/v1/sessions/{}/incarnations/{}/blobs", CLIENT, Image(ev_session::MAX_BLOB), Blocking(sessions::put_blob_guarded)),
        route(M::GET, "/v1/sessions/{}/incarnations/{}/transcript", CLIENT, Empty, Blocking(sessions::read_transcript)),
        route(M::GET, "/v1/sessions/{}/incarnations/{}/records", CLIENT, Empty, Blocking(sessions::read_records)),
        route(M::GET, LINKED_STATUS_PATH, CLIENT, Empty, Blocking(sessions::linked_status)),
        route(M::GET, "/v1/sessions/{}/blobs/{}", CLIENT, Empty, Blocking(sessions::blob)),
        route(M::GET, "/v1/sessions/{}/visual-preview", CLIENT, Empty, Async(crate::visual_preview::get)),
        route(M::POST, "/v1/mermaid-preview", CLIENT, Read(16 << 10), Async(crate::visual_preview::post_mermaid)),
        route(M::GET, "/v1/sessions/{}/skill/file", CLIENT, Empty, Blocking(sessions::read_skill_file)),
        route(M::PUT, "/v1/sessions/{}/skill/file", CLIENT, file, Blocking(sessions::save_skill_file)),
        route(M::GET, "/v1/sessions/{}/skill/files", CLIENT, Empty, Blocking(sessions::list_skill_files)),
        route(M::GET, "/v1/sessions/{}/skill/files/status", CLIENT, Empty, Blocking(sessions::skill_file_status)),
        route(M::GET, "/v1/sessions/{}/skill/image", CLIENT, Empty, Blocking(sessions::skill_image)),
        // validated coordination can load owners; passive peer routes cannot.
        route(M::POST, "/v1/sessions/{}/coordination", CLIENT, Read(64 << 10), Blocking(peers::coordinate)),
        // peers
        route(M::GET, "/v1/peers", CLIENT, Empty, Blocking(peers::list)),
        route(M::GET, "/v1/peers/{}", CLIENT, Empty, Blocking(peers::page)),
        route(M::POST, "/v1/peers/{}/mail", CLIENT, JSON, Blocking(peers::mail)),
        // volumes
        route(M::GET, "/v1/volumes", CLIENT, Empty, Blocking(volumes::list)),
        route(M::POST, "/v1/volumes/pull", LOCAL, JSON, Blocking(volumes::pull)),
        route(M::GET, "/v1/volumes/{}", CLIENT, Empty, Blocking(volumes::describe_one)),
        route(M::PUT, "/v1/volumes/{}", CLIENT, Stream, Async(volumes::upload)),
        route(M::DELETE, "/v1/volumes/{}", CLIENT, Empty, Blocking(volumes::destroy)),
        route(M::GET, "/v1/volumes/{}/archive", CLIENT, Empty, Async(volumes::export)),
        route(M::POST, "/v1/volume-sessions", CLIENT, Read(64 << 10), Async(volumes::create_session)),
        // github, with the server's credential
        route(M::GET, "/v1/github", CLIENT, Empty, Async(github::connection)),
        route(M::GET, "/v1/github/operations/{}", CLIENT, Empty, Async(github::operation)),
        route(M::GET, "/v1/github/operations/{}/ready-status", CLIENT, Empty, Async(github::ready_status)),
        route(M::GET, "/v1/github/repos/{}/{}", CLIENT, Empty, Async(github::repository)),
        route(M::GET, "/v1/github/repos/{}/{}/labels", CLIENT, Empty, Async(github::labels)),
        route(M::GET, "/v1/github/repos/{}/{}/issues", CLIENT, Empty, Async(github::issues)),
        route(M::GET, "/v1/github/repos/{}/{}/issues/{}", CLIENT, Empty, Async(github::issue)),
        route(M::GET, "/v1/github/repos/{}/{}/pulls", CLIENT, Empty, Async(github::pulls)),
        route(M::GET, "/v1/github/repos/{}/{}/pulls/{}", CLIENT, Empty, Async(github::pull)),
        route(M::GET, "/v1/github/repos/{}/{}/pulls/{}/ready", CLIENT, Empty, Async(github::pull_ready)),
        route(M::GET, "/v1/github/repos/{}/{}/pulls/{}/files", CLIENT, Empty, Async(github::pull_files)),
        route(M::GET, "/v1/github/repos/{}/{}/pulls/{}/checks", CLIENT, Empty, Async(github::checks)),
        route(M::GET, "/v1/github/repos/{}/{}/jobs/{}", CLIENT, Empty, Async(github::job)),
        route(M::GET, "/v1/github/repos/{}/{}/jobs/{}/log", CLIENT, Empty, Async(github::job_log)),
        route(M::GET, "/v1/github/repos/{}/{}/runs/{}/jobs", CLIENT, Empty, Async(github::attempt_jobs)),
        route(M::GET, "/v1/github/repos/{}/{}/operations/{}", CLIENT, Empty, Async(github::observe_operation)),
        route(M::POST, "/v1/github/repos/{}/{}/operations", CLIENT, Read(MAX_GITHUB_OPERATION_BODY), Async(github::submit)),
        route(M::POST, "/v1/github/repos/{}/{}/images", CLIENT, Read(ev_session::github::MAX_IMAGE_BYTES), Async(github::upload_image)),
        route(M::POST, "/v1/github/repos/{}/{}/image-previews", CLIENT, Read(1024), Async(github::image_previews)),
        // notifications and voice
        route(M::GET, "/v1/notifications/events", CLIENT, Empty, Async(notifications::events)),
        route(M::POST, "/v1/notifications/read", CLIENT, JSON, Blocking(notifications::read)),
        route(M::POST, "/v1/notifications/{}/act", CLIENT, JSON, Blocking(notifications::act)),
        route(M::GET, "/v1/dictation", LOCAL, Empty, Async(voice::dictation::open)),
        route(M::GET, "/v1/voice", LOCAL, Empty, Async(voice::state)),
        route(M::PATCH, "/v1/voice", LOCAL, JSON, Async(voice::control)),
        route(M::GET, "/v1/voice/events", LOCAL, Empty, Async(voice::events)),
        route(M::GET, "/v1/sessions/{}/voice/rooms", CLIENT, Empty, Blocking(voice::room::availability)),
        route(M::POST, "/v1/sessions/{}/voice/rooms", CLIENT, Read(1024), Async(voice::room::create)),
        route(M::DELETE, "/v1/sessions/{}/voice/rooms", CLIENT, Empty, Async(voice::room::release_attempt)),
        route(M::GET, "/v1/sessions/{}/voice/rooms/{}", CLIENT, Empty, Async(voice::room::status)),
        route(M::DELETE, "/v1/sessions/{}/voice/rooms/{}", CLIENT, Empty, Async(voice::room::end)),
        route(M::POST, "/v1/sessions/{}/voice/rooms/{}/control", CLIENT, Read(1024), Async(voice::room::control)),
        route(M::GET, "/v1/sessions/{}/voice/rooms/{}/media", CLIENT, Empty, Async(voice::room::media)),
        // MCP
        route(M::GET, "/v1/mcp-servers", CLIENT, Empty, Blocking(mcp::servers)),
        route(M::POST, "/v1/mcp-servers/probe", LOCAL, Empty, Blocking(mcp::probe)),
        route(M::GET, "/v1/mcp-servers/{}", LOCAL, Empty, Blocking(mcp::server)),
        route(M::PUT, "/v1/mcp-servers/{}", LOCAL, JSON, Blocking(mcp::add)),
        route(M::PATCH, "/v1/mcp-servers/{}", LOCAL, JSON, Blocking(mcp::enable)),
        route(M::DELETE, "/v1/mcp-servers/{}", LOCAL, Empty, Blocking(mcp::remove)),
        route(M::PUT, "/v1/mcp-servers/{}/trust", LOCAL, JSON, Blocking(mcp::trust)),
    ]
}

/// A route's path split into literals and parameters, done once.
struct Compiled {
    segments: Box<[Option<&'static str>]>,
    route: Route,
}
static ROUTES: LazyLock<Vec<Compiled>> = LazyLock::new(|| {
    table()
        .into_iter()
        .enumerate()
        .map(|(index, route)| Compiled {
            segments: split(route.path)
                .map(|segment| (segment != "{}").then_some(segment))
                .collect(),
            route: Route { index, ..route },
        })
        .collect()
});

/// Request time by route: a histogram for each route of the table, in
/// its order, then one for requests no route matched. A request costs
/// two relaxed adds; the table bounds the routes.
pub(crate) struct Requests(Box<[Histogram]>);

/// The server's request times.
pub(crate) static REQUESTS: LazyLock<Requests> = LazyLock::new(Requests::new);

impl Requests {
    pub(crate) fn new() -> Self {
        Self((0..=ROUTES.len()).map(|_| Histogram::new()).collect())
    }

    /// The histogram of `route`, or `other`'s when none matched.
    pub(crate) fn histogram(&self, route: Option<&Route>) -> &Histogram {
        let other = self.0.len() - 1;
        let at = route.map_or(other, |route| route.index);
        // the table sized these, so `at` is in range
        self.0.get(at).unwrap_or(&self.0[other])
    }

    /// The routes that have served a request, `other` last.
    pub(crate) fn read(&self) -> Vec<RequestTiming> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(at, histogram)| {
                let time = histogram.read();
                (time.count > 0).then(|| RequestTiming {
                    route: ROUTES.get(at).map_or_else(
                        || "other".to_owned(),
                        |compiled| format!("{} {}", compiled.route.method, compiled.route.path),
                    ),
                    time,
                })
            })
            .collect()
    }
}

/// Every route, for tests that hold the whole table to a rule.
#[cfg(test)]
pub(crate) fn all() -> impl Iterator<Item = &'static Route> {
    ROUTES.iter().map(|compiled| &compiled.route)
}

fn split(path: &str) -> std::str::Split<'_, char> {
    path.trim_matches('/').split('/')
}

/// The most segments a route has.
const MAX_SEGMENTS: usize = 8;

/// The route `method` and `path` name, with its decoded parameters.
pub(crate) fn find(
    method: &Method,
    path: &str,
) -> Result<(&'static Route, Vec<String>), ServerError> {
    // split once onto the stack; every candidate compares slices.
    let mut storage = [""; MAX_SEGMENTS];
    let mut count = 0;
    for segment in split(path) {
        let Some(slot) = storage.get_mut(count) else {
            return Err(ServerError::not_found("unknown API route"));
        };
        *slot = segment;
        count += 1;
    }
    let segments = &storage[..count];
    let mut allowed: Vec<&str> = Vec::new();
    for compiled in ROUTES.iter() {
        if compiled.segments.len() != count
            || !segments
                .iter()
                .zip(&compiled.segments)
                .all(|(segment, literal)| literal.is_none_or(|literal| literal == *segment))
        {
            continue;
        }
        if compiled.route.method != *method {
            allowed.push(compiled.route.method.as_str());
            continue;
        }
        let params = segments
            .iter()
            .zip(&compiled.segments)
            .filter(|(_, literal)| literal.is_none())
            .map(|(segment, _)| parameter(segment))
            .collect::<Result<_, _>>()?;
        return Ok((&compiled.route, params));
    }
    if allowed.is_empty() {
        return Err(ServerError::not_found("unknown API route"));
    }
    Err(ServerError::method_not_allowed(&allowed))
}

fn parameter(segment: &str) -> Result<String, ServerError> {
    let decoded = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map_err(|_| ServerError::invalid("path parameters must be UTF-8"))?;
    if decoded.is_empty() || decoded.contains('\0') {
        return Err(ServerError::invalid("invalid path parameter"));
    }
    Ok(match decoded {
        Cow::Borrowed(segment) => segment.to_owned(),
        Cow::Owned(segment) => segment,
    })
}

/// Refuses a caller the route does not admit.
pub(crate) fn admit(
    admission: crate::auth::Admission,
    route: &Route,
    client: &str,
) -> Result<(), ServerError> {
    if route.access.client && client.is_empty() {
        return Err(ServerError::invalid("missing client header"));
    }
    if route.access.local && admission != crate::auth::Admission::TrustedUnix {
        return Err(ServerError::forbidden(
            "perform this operation on the executing machine",
        ));
    }
    Ok(())
}

/// Reads the body the route takes: none, a capped buffer, or the stream.
pub(crate) async fn body(route: &Route, body: Body) -> Result<(Bytes, Option<Body>), ServerError> {
    let (limit, extra) = match route.body {
        Limit::Empty => return Ok((Bytes::new(), None)),
        Limit::Stream => return Ok((Bytes::new(), Some(body))),
        Limit::Read(limit) => (limit, 0),
        Limit::Image(limit) => {
            let declared = http_body::Body::size_hint(&body).exact().unwrap_or(0);
            // one that is too long gets no more time, but is still read:
            // answered at once, its sender would often fail to write the
            // rest and never see the 413.
            let fits = declared <= limit as u64;
            (limit, if fits { declared >> 16 } else { 0 })
        }
    };
    let bytes = tokio::time::timeout(
        Duration::from_secs(30 + extra),
        axum::body::to_bytes(body, limit),
    )
    .await
    .map_err(|_| {
        ServerError::new(
            StatusCode::REQUEST_TIMEOUT,
            "invalid",
            "request body timed out",
        )
    })?
    .map_err(|error| {
        // a body cut short or badly framed is not one that is too large.
        if error.into_inner().is::<http_body_util::LengthLimitError>() {
            ServerError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid",
                "request body exceeds its size limit",
            )
        } else {
            ServerError::invalid("request body could not be read")
        }
    })?;
    Ok((bytes, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body of `left` parts of 64 KiB, one every `pace`, that declares
    /// the length `declared` and fails at its end if it was `cut` short.
    struct Slow {
        left: u64,
        pace: Duration,
        declared: Option<u64>,
        cut: bool,
        next: Pin<Box<tokio::time::Sleep>>,
    }

    impl http_body::Body for Slow {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            if self.left == 0 {
                let error = std::io::ErrorKind::UnexpectedEof.into();
                return std::task::Poll::Ready(self.cut.then_some(Err(error)));
            }
            std::task::ready!(self.next.as_mut().poll(cx));
            self.left -= 1;
            let next = tokio::time::Instant::now() + self.pace;
            self.next.as_mut().reset(next);
            let part = Bytes::from(vec![7; 64 << 10]);
            std::task::Poll::Ready(Some(Ok(http_body::Frame::data(part))))
        }

        fn size_hint(&self) -> http_body::SizeHint {
            self.declared.map_or_else(
                http_body::SizeHint::default,
                http_body::SizeHint::with_exact,
            )
        }
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_declared_image_gets_more_than_30_seconds() {
        const IMAGE: &str = "/v1/sessions/s/incarnations/i/blobs";
        const JSON: &str = "/v1/sessions";
        // MiB sent, ms for each 64 KiB, MiB declared; status and seconds.
        for (case, path, sent, pace, declared, expected, seconds) in [
            ("slow image", IMAGE, 5, 500, Some(5), 200, 40),
            ("stalled image", IMAGE, 5, 9000, Some(5), 408, 110),
            ("largest image", IMAGE, 16, 9000, Some(16), 408, 286),
            ("no length", IMAGE, 5, 500, None, 408, 30),
            ("cut short", IMAGE, 1, 500, Some(5), 400, 8),
            ("too large", IMAGE, 17, 10, Some(17), 413, 2),
            ("too large, no length", IMAGE, 17, 10, None, 413, 2),
            ("too large and slow", IMAGE, 17, 500, Some(17), 408, 30),
            ("slow JSON", JSON, 1, 2500, Some(1), 408, 30),
            ("JSON in time", JSON, 1, 1500, Some(1), 200, 24),
            ("large JSON", JSON, 3, 10, Some(3), 413, 0),
        ] {
            let (sent, declared) = (sent << 20, declared.map(|size: u64| size << 20));
            let (route, _) = find(&Method::POST, path).unwrap();
            let pace = Duration::from_millis(pace);
            let start = tokio::time::Instant::now();
            let slow = Body::new(Slow {
                left: sent >> 16,
                pace,
                declared,
                cut: declared.is_some_and(|declared| declared != sent),
                next: Box::pin(tokio::time::sleep(pace)),
            });
            let status = match body(route, slow).await {
                Ok((bytes, _)) => {
                    assert_eq!(bytes.len() as u64, sent, "{case}");
                    200
                }
                Err(error) => error.into_response().status().as_u16(),
            };
            assert_eq!(status, expected, "{case}");
            assert_eq!(start.elapsed().as_secs(), seconds, "{case}");
        }
    }

    #[test]
    fn literals_precede_parameters() {
        // a parameter route listed before a literal one of the same shape
        // would shadow it.
        for (index, earlier) in ROUTES.iter().enumerate() {
            for later in &ROUTES[index + 1..] {
                if earlier.route.method != later.route.method
                    || earlier.segments.len() != later.segments.len()
                {
                    continue;
                }
                let shadows = earlier
                    .segments
                    .iter()
                    .zip(&later.segments)
                    .all(|(a, b)| a.is_none() || a == b);
                assert!(
                    !shadows,
                    "{} {} shadows {}",
                    earlier.route.method, earlier.route.path, later.route.path
                );
            }
        }
    }

    #[test]
    fn every_route_finds_itself() {
        for compiled in ROUTES.iter() {
            let path = compiled.route.path.replace("{}", "p");
            let (route, params) = find(&compiled.route.method, &path).unwrap();
            assert_eq!(route.path, compiled.route.path);
            assert!(params.iter().all(|p| p == "p"), "{path}");
        }
    }

    #[test]
    fn attachment_upload_requires_an_incarnation_in_the_route() {
        let Err(error) = find(&Method::POST, "/v1/sessions/session/blobs") else {
            panic!("retired attachment route is still registered");
        };
        assert_eq!(error.status, axum::http::StatusCode::NOT_FOUND);
        let (route, _) = find(
            &Method::POST,
            "/v1/sessions/session/incarnations/life/blobs",
        )
        .unwrap();
        assert_eq!(route.path, "/v1/sessions/{}/incarnations/{}/blobs");
        assert!(find(&Method::GET, "/v1/sessions/session/blobs/ref").is_ok());
    }

    #[test]
    fn route_index_matches_dispatcher() {
        use std::collections::BTreeMap;

        let docs = concat!(
            include_str!("../../../docs/http-api-routes.md"),
            "\n",
            include_str!("../../../docs/http-api-integrations.md"),
        );
        let mut indexed = BTreeMap::new();
        let mut problems = Vec::new();
        // only endpoint index tables, not access legends or stream summaries.
        for table in docs
            .split("| Method and path | Access | Purpose |\n")
            .skip(1)
        {
            for row in table
                .lines()
                .skip(1)
                .take_while(|line| line.starts_with('|'))
            {
                let mut cells = row.split('|').skip(1).map(str::trim);
                let label = cells.next().unwrap().trim_matches('`');
                let access = cells.next().unwrap();
                let (method, path) = label.split_once(' ').expect("method and path");
                let path = path.split('?').next().unwrap();
                let normalized = path
                    .split('/')
                    .map(|segment| {
                        if segment.starts_with('{') && segment.ends_with('}') {
                            "{}"
                        } else {
                            segment
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                let key = format!("{method} {normalized}");
                if let Some((previous, _)) = indexed.insert(key, (label, access)) {
                    problems.push(format!("duplicate index row: {label} (also {previous})"));
                }
            }
        }
        for route in all() {
            let key = format!("{} {}", route.method, route.path);
            let expected = match route.access {
                OPEN => "open",
                OPEN_LOCAL => "open, local",
                CLIENT => "client",
                LOCAL => "local",
            };
            match indexed.remove(&key) {
                None => problems.push(format!("missing index row: {key} ({expected})")),
                Some((label, access)) if access != expected => problems.push(format!(
                    "access mismatch: {label}: index says {access:?}, dispatcher says {expected:?}"
                )),
                Some(_) => {}
            }
        }
        for (label, _) in indexed.into_values() {
            problems.push(format!("extra index row: {label}"));
        }
        assert!(
            problems.is_empty(),
            "HTTP route index drift:\n{}",
            problems.join("\n")
        );
    }

    #[test]
    fn literals_win_over_parameters_and_parameters_decode() {
        let (route, params) = find(&Method::POST, "/v1/volumes/pull").unwrap();
        assert_eq!((route.path, params.len()), ("/v1/volumes/pull", 0));
        let (route, params) = find(&Method::GET, "/v1/volumes/a%2Fb%20c").unwrap();
        assert_eq!(route.path, "/v1/volumes/{}");
        assert_eq!(params, ["a/b c"]);
        // a trailing slash names the same route, as it always has.
        assert!(find(&Method::GET, "/v1/sessions/").is_ok());
        for bad in ["/v1/volumes/%FF", "/v1/volumes/a%00"] {
            let Err(error) = find(&Method::GET, bad) else {
                panic!("{bad} matched");
            };
            assert_eq!(error.status, StatusCode::BAD_REQUEST, "{bad}");
        }
    }

    #[test]
    fn bootstrap_routes_admit_any_build() {
        // `ev stop` of any version reads info and asks for shutdown.
        let (info, _) = find(&Method::GET, "/v1/info").unwrap();
        let (shutdown, _) = find(&Method::POST, "/v1/shutdown").unwrap();
        assert!(!info.access.client && !info.access.local);
        assert!(!shutdown.access.client && shutdown.access.local);
    }
}
