use std::collections::HashMap;
use std::fmt;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use ev_protocol::Settings;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::App;
use crate::routes::{self, Call, Handler, Reply};

#[derive(Debug)]
pub struct ServerError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    /// The `Allow` header of a 405.
    pub allow: Option<String>,
}
impl ServerError {
    pub(crate) fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            allow: None,
        }
    }
    pub(crate) fn method_not_allowed(allowed: &[&str]) -> Self {
        Self {
            allow: Some(allowed.join(", ")),
            ..Self::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "invalid",
                "the route does not take this method",
            )
        }
    }
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid", message)
    }
    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }
    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}
impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ServerError {}
impl From<std::io::Error> for ServerError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            return Self::not_found("no such file or directory");
        }
        Self::internal(e.to_string())
    }
}
impl From<ev_session::SessionError> for ServerError {
    fn from(e: ev_session::SessionError) -> Self {
        use ev_session::ErrorCode;
        let status = match e.code {
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::Closed => StatusCode::GONE,
            ErrorCode::Conflict | ErrorCode::NotController | ErrorCode::Cursor => {
                StatusCode::CONFLICT
            }
            ErrorCode::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::SavedUncertain => StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::Cancelled | ErrorCode::Invalid => StatusCode::BAD_REQUEST,
        };
        Self::new(status, e.code.as_str(), e.message)
    }
}
impl From<ev_provider::Error> for ServerError {
    fn from(e: ev_provider::Error) -> Self {
        match e {
            ev_provider::Error::Conflict => Self::conflict(e.to_string()),
            ev_provider::Error::Io(_) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "provider settings unavailable; check the executing server configuration",
            ),
            _ => Self::invalid(e.to_string()),
        }
    }
}
impl From<ev_store::Error> for ServerError {
    fn from(error: ev_store::Error) -> Self {
        match error {
            ev_store::Error::Conflict(message) | ev_store::Error::Dirty(message) => {
                Self::conflict(message)
            }
            ev_store::Error::NotFound(message) => Self::not_found(message),
            ev_store::Error::Invalid(message) => Self::invalid(message),
            ev_store::Error::Io(error) => error.into(),
            error => Self::invalid(error.to_string()),
        }
    }
}
impl From<ev_remote::Error> for ServerError {
    fn from(error: ev_remote::Error) -> Self {
        Self::invalid(error.to_string())
    }
}
impl From<ev_remote::ssh::Refusal> for ServerError {
    fn from(refusal: ev_remote::ssh::Refusal) -> Self {
        match refusal {
            ev_remote::ssh::Refusal::Conflict => {
                Self::conflict("the operation id was used for another request; use a new id")
            }
            ev_remote::ssh::Refusal::Invalid(error) => error.into(),
        }
    }
}
impl From<ev_mcp::Error> for ServerError {
    fn from(error: ev_mcp::Error) -> Self {
        Self::invalid(error.to_string())
    }
}
impl IntoResponse for ServerError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            axum::Json(json!({"error":self.message,"code":self.code})),
        )
            .into_response();
        if let Some(allow) = self
            .allow
            .and_then(|allow| HeaderValue::from_str(&allow).ok())
        {
            response.headers_mut().insert("Allow", allow);
        }
        response
    }
}

pub(crate) async fn handle(State(app): State<App>, request: Request<Body>) -> Response {
    match execute(app, request).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    TrustedUnix,
    Bearer,
    OwnerDevice,
}

#[derive(Clone, Debug)]
pub(crate) struct AuthContext {
    pub owner_domain: ev_protocol::OwnerDomain,
    pub admission: Admission,
}

async fn execute(app: App, request: Request<Body>) -> Result<Response, ServerError> {
    // the trusted socket needs no credentials, so skip the blocking hop.
    let auth = if app.trusted {
        AuthContext {
            owner_domain: app.owner_domain.clone(),
            admission: Admission::TrustedUnix,
        }
    } else {
        let auth_app = app.clone();
        let auth_headers = request.headers().clone();
        let remote = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0);
        tokio::task::spawn_blocking(move || authenticate(&auth_app, &auth_headers, remote))
            .await
            .map_err(|e| ServerError::internal(e.to_string()))??
    };
    let (head, body) = request.into_parts();
    let (route, params) = routes::find(&head.method, head.uri.path())?;
    let client = head
        .headers
        .get("X-Ev-Client")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    routes::admit(&app, &auth, route, &client)?;
    let query: HashMap<String, String> = head.uri.query().map_or_else(HashMap::new, |query| {
        url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect()
    });
    let (body, stream) = routes::body(route, body).await?;
    let call = Call {
        auth,
        app,
        params,
        query,
        headers: head.headers,
        client,
        body,
        stream,
    };
    match route.handler {
        Handler::Blocking(handler) => tokio::task::spawn_blocking(move || handler(&call))
            .await
            .map_err(|e| ServerError::internal(e.to_string()))?,
        Handler::Async(handler) => handler(call).await,
    }
}

fn authenticate(
    app: &App,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
) -> Result<AuthContext, ServerError> {
    if headers.get("Origin").is_some_and(|h| !h.is_empty()) {
        return Err(ServerError::forbidden("browser requests are refused"));
    }
    let supplied = headers
        .get("Authorization")
        .map_or(&[][..], HeaderValue::as_bytes);
    let expected = format!("Bearer {}", app.token);
    if app.token.is_empty() || !bool::from(supplied.ct_eq(expected.as_bytes())) {
        if let (Some(admission), Some(remote)) = (&app.admission, remote) {
            admission.check(remote).map_err(|_| {
                ServerError::new(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "caller is not a device of this server's owner",
                )
            })?;
            return Ok(AuthContext {
                owner_domain: app.owner_domain.clone(),
                admission: Admission::OwnerDevice,
            });
        }
        return Err(ServerError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or wrong token",
        ));
    }
    Ok(AuthContext {
        owner_domain: app.owner_domain.clone(),
        admission: Admission::Bearer,
    })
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
        "owner_domain":call.auth.owner_domain,
        "service_providers":snapshot.get("providers"),"service_defaults":snapshot.get("effective"),
        "host":app.host.report(&app.config.cwd,&app.config.state_dir,&app.sessions.loaded_infos()),
    })))
}
#[allow(clippy::unnecessary_wraps)] // every route handler has this type
pub(crate) fn shutdown(call: &Call) -> Reply {
    call.app.shutdown.send_replace(true);
    Ok(done())
}
pub(crate) fn models(call: &Call) -> Reply {
    Ok(json_response(call.app.providers.catalog()?))
}
pub(crate) fn provider_metrics(call: &Call) -> Reply {
    let window = match call.query.get("window").map_or("15m", String::as_str) {
        "15m" => 900,
        "1h" => 3600,
        _ => {
            return Err(ServerError::invalid(
                "provider metrics window must be 15m or 1h",
            ));
        }
    };
    Ok(json_response(json!(ev_provider::metrics::snapshot(window))))
}
pub(crate) fn provider_settings(call: &Call) -> Reply {
    let app = &call.app;
    Ok(json_response(provider_snapshot(app, app.providers.read()?)))
}
pub(crate) fn save_provider_settings(call: &Call) -> Reply {
    let app = &call.app;
    let request: ProviderSave<ev_provider::config::Config> = decode_secret(&call.body)?;
    Ok(json_response(provider_snapshot(
        app,
        app.providers.save(&request.revision, request.config)?,
    )))
}
pub(crate) fn save_provider_defaults(call: &Call) -> Reply {
    let app = &call.app;
    let request: DefaultsSave = decode_secret(&call.body)?;
    Ok(json_response(provider_snapshot(
        app,
        app.providers
            .save_defaults(&request.revision, request.defaults)?,
    )))
}
pub(crate) fn set_provider_key(call: &Call) -> Reply {
    let request: KeySave = decode_secret(&call.body)?;
    provider_auth(call, &request, &request.source)
}
pub(crate) fn log_out_provider(call: &Call) -> Reply {
    let request: KeySave = decode_secret(&call.body)?;
    provider_auth(call, &request, "logged-out")
}
fn provider_auth(call: &Call, request: &KeySave, source: &str) -> Reply {
    let app = &call.app;
    app.providers
        .set_auth(&request.revision, call.param(0), source, &request.key)?;
    Ok(json_response(provider_snapshot(app, app.providers.read()?)))
}
fn refresh(call: &Call) -> bool {
    matches!(call.query("refresh"), "true" | "1")
}
pub(crate) fn machine(call: &Call) -> Reply {
    Ok(json_response(call.app.machine.report(&call.app)?))
}
pub(crate) fn machines(call: &Call) -> Reply {
    Ok(json_response(json!(
        call.app.targets.machines(refresh(call))?
    )))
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
    )?;
    Ok(json_response(
        json!({"now":now,"since":since,"sessions":sessions}),
    ))
}
pub(crate) fn ssh_aliases(_: &Call) -> Reply {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| ServerError::invalid("HOME is required"))?;
    Ok(json_response(json!(ev_remote::ssh::scan_aliases(
        &[
            home.join(".ssh/config"),
            std::path::PathBuf::from("/etc/ssh/ssh_config")
        ],
        &home
    ))))
}
pub(crate) fn begin_ssh(call: &Call) -> Reply {
    let request: ev_remote::ssh::Request =
        call.decode(&["id", "host", "config", "socket", "action", "previous"])?;
    Ok((
        StatusCode::ACCEPTED,
        axum::Json(json!(call.app.ssh.begin(request)?)),
    )
        .into_response())
}
pub(crate) fn ssh_operation(call: &Call) -> Reply {
    ssh_answer(call.app.ssh.get(call.param(0)))
}
pub(crate) fn cancel_ssh(call: &Call) -> Reply {
    ssh_answer(call.app.ssh.cancel(call.param(0)))
}
fn ssh_answer(operation: Option<ev_remote::ssh::Operation>) -> Reply {
    Ok(json_response(json!(operation.ok_or_else(|| {
        ServerError::not_found("unknown SSH operation")
    })?)))
}

pub(crate) fn select_model(
    settings: &mut Settings,
    catalog: &Value,
    provider: &str,
    model: &str,
) -> Result<(), ServerError> {
    if !provider.is_empty() && provider != settings.provider {
        let providers = catalog.get("providers").and_then(Value::as_array);
        let entry = providers
            .and_then(|providers| {
                providers
                    .iter()
                    .find(|p| p.get("name").and_then(Value::as_str) == Some(provider))
            })
            .ok_or_else(|| ServerError::invalid(format!("unknown provider {provider:?}")))?;
        settings.provider = provider.into();
        settings.model = entry
            .get("models")
            .and_then(Value::as_array)
            .and_then(|m| m.first())
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into();
    }
    if !model.is_empty() {
        settings.model = model.into();
    }
    if settings.model.is_empty() {
        return Err(ServerError::invalid(
            "provider has no default model; specify a model",
        ));
    }
    Ok(())
}
pub(crate) fn expand_home(path: &str) -> Result<String, ServerError> {
    if path != "~" && !path.starts_with("~/") {
        return Ok(path.into());
    }
    let home = std::env::var("HOME")
        .map_err(|_| ServerError::invalid("cannot resolve execution host home"))?;
    Ok(std::path::Path::new(&home)
        .join(path.strip_prefix("~/").unwrap_or(""))
        .to_string_lossy()
        .into_owned())
}
pub(crate) fn decode<T: DeserializeOwned>(body: &[u8], fields: &[&str]) -> Result<T, ServerError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|e| ServerError::invalid(format!("invalid request: {e}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| ServerError::invalid("request must be a JSON object"))?;
    if let Some(field) = object.keys().find(|key| !fields.contains(&key.as_str())) {
        return Err(ServerError::invalid(format!(
            "unknown request field {field:?}"
        )));
    }
    serde_json::from_value(value).map_err(|e| ServerError::invalid(format!("invalid request: {e}")))
}
fn decode_secret<T: DeserializeOwned>(body: &[u8]) -> Result<T, ServerError> {
    serde_json::from_slice(body)
        .map_err(|_| ServerError::invalid("invalid provider settings request"))
}
pub(crate) fn json_response(value: Value) -> Response {
    axum::Json(value).into_response()
}
pub(crate) fn done() -> Response {
    json_response(json!({}))
}
fn provider_snapshot(app: &App, mut snapshot: Value) -> Value {
    snapshot["can_manage"] = json!(app.trusted);
    snapshot["can_set_defaults"] = json!(true);
    snapshot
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderSave<T> {
    revision: String,
    config: T,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultsSave {
    revision: String,
    defaults: ev_provider::config::Defaults,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct KeySave {
    revision: String,
    source: String,
    key: String,
}

#[cfg(test)]
mod tests;
