use std::collections::HashMap;
use std::fmt;

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use ev_protocol::{Answer, Change, Decision, Input, MetaChange, Parent, Settings};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::App;

#[derive(Debug)]
pub struct ServerError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}
impl ServerError {
    pub(crate) fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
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
            ErrorCode::Cancelled | ErrorCode::Forbidden | ErrorCode::Invalid => {
                StatusCode::BAD_REQUEST
            }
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
impl From<ev_mcp::Error> for ServerError {
    fn from(error: ev_mcp::Error) -> Self {
        Self::invalid(error.to_string())
    }
}
impl IntoResponse for ServerError {
    fn into_response(self) -> Response {
        (
            self.status,
            axum::Json(json!({"error":self.message,"code":self.code})),
        )
            .into_response()
    }
}

pub(crate) async fn handle(State(app): State<App>, request: Request<Body>) -> Response {
    match execute(app, request).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

#[allow(clippy::too_many_lines)] // keep the route table explicit and easy to audit
async fn execute(app: App, request: Request<Body>) -> Result<Response, ServerError> {
    // the trusted socket needs no credentials, so skip the blocking hop.
    if !app.trusted {
        let auth_app = app.clone();
        let auth_headers = request.headers().clone();
        let remote = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0);
        tokio::task::spawn_blocking(move || authenticate(&auth_app, &auth_headers, remote))
            .await
            .map_err(|e| ServerError::internal(e.to_string()))??;
    }
    let (head, body) = request.into_parts();
    let path = head.uri.path().to_owned();
    let query: HashMap<String, String> = head.uri.query().map_or_else(HashMap::new, |query| {
        url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect()
    });
    let client = head
        .headers
        .get("X-Ev-Client")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    if !app.memory_enabled && (path == "/v1/memory" || path.starts_with("/v1/memory/")) {
        require_client(&client)?;
        return Err(ServerError::not_found("memory is off on this server"));
    }
    let method = head.method;
    let fields: Vec<_> = path.trim_matches('/').split('/').collect();
    if method == Method::GET && (path == "/v1/voice" || path == "/v1/voice/events") {
        require_client(&client)?;
        require_trusted(&app)?;
        let voice = app.voice.get_or_init(|| crate::voice::Service::new(&app));
        if path.ends_with("/events") {
            return Ok(crate::voice::events(app.clone(), voice));
        }
        return Ok(json_response(json!(voice.state())));
    }
    if method == Method::GET && path == "/v1/memory/watch" {
        require_client(&client)?;
        let after = query
            .get("after")
            .map_or(Ok(0), |s| s.parse::<u64>())
            .map_err(|_| ServerError::invalid("after must be a sequence number"))?;
        return crate::stream::memory(app, after).await;
    }
    if method == Method::GET && path == "/v1/notifications/events" {
        require_client(&client)?;
        return crate::notifications::events(app).await;
    }
    if method == Method::GET
        && let ["v1", "sessions", id, "events"] = fields.as_slice()
    {
        require_client(&client)?;
        let after = query
            .get("after")
            .map_or(Ok(0), |s| s.parse::<u64>())
            .map_err(|_| ServerError::invalid("after must be a sequence number"))?;
        let claim = (query.get("claim").is_some_and(|v| v == "1")).then_some(client);
        return crate::stream::events(app, (*id).to_owned(), after, claim).await;
    }
    if method == Method::GET
        && let ["v1", "volumes", handle, "stream"] = fields.as_slice()
    {
        require_client(&client)?;
        return crate::volumes::export(app, (*handle).to_owned()).await;
    }
    if method == Method::PUT
        && let ["v1", "volumes", handle] = fields.as_slice()
    {
        require_client(&client)?;
        return crate::volumes::upload(app, (*handle).to_owned(), body).await;
    }
    // a blob body is the raw attachment, so its cap is the session's.
    let limit = if path.ends_with("/blobs") {
        ev_session::MAX_BLOB
    } else if path.ends_with("/file") {
        (6 << 20) + (64 << 10)
    } else {
        2 << 20
    };
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(30), to_bytes(body, limit))
        .await
        .map_err(|_| {
            ServerError::new(
                StatusCode::REQUEST_TIMEOUT,
                "invalid",
                "request body timed out",
            )
        })?
        .map_err(|_| {
            ServerError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid",
                "request body exceeds its size limit",
            )
        })?;
    if method == Method::POST && path == "/v1/voice" {
        require_client(&client)?;
        require_trusted(&app)?;
        let control: ev_voice::owner::Control = decode(&bytes, &["action", "machine", "session"])?;
        let voice = app.voice.get_or_init(|| crate::voice::Service::new(&app));
        return Ok(json_response(json!(voice.control(&client, control).await?)));
    }
    if method == Method::POST && path == "/v1/volume-sessions" {
        require_client(&client)?;
        if bytes.len() > 64 << 10 {
            return Err(ServerError::invalid(
                "volume session request must be at most 64 KiB",
            ));
        }
        let mut request: Value = decode(
            &bytes,
            &["id", "project_id", "inputs", "settings", "env", "pod"],
        )?;
        // a network caller must not read server directories, whether named
        // as one or as a local Git repository; the session admits its pool.
        if !app.trusted
            && request["inputs"]
                .as_array()
                .is_some_and(|inputs| inputs.iter().any(reads_server_files))
        {
            return Err(ServerError::forbidden(
                "directory and local repository inputs are only for the server's own machine",
            ));
        }
        let environment = request_environment(&app, &mut request)?;
        return Ok(crate::stream::volumes(app, request, environment));
    }
    let response = tokio::task::spawn_blocking(move || {
        dispatch(&app, &method, &path, &query, &head.headers, &client, &bytes)
    })
    .await
    .map_err(|e| ServerError::internal(e.to_string()))??;
    Ok(response)
}

/// Whether a volume input copies the server's own files: a directory, or
/// a Git repository at a local path.
fn reads_server_files(input: &Value) -> bool {
    input.get("directory").is_some()
        || input["repository"].as_str().is_some_and(|repository| {
            std::path::Path::new(repository).is_absolute()
                || repository
                    .get(..7)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
        })
}

/// A trusted caller may supply the session environment; others get the
/// server's.
fn request_environment(app: &App, request: &mut Value) -> Result<Vec<String>, ServerError> {
    let supplied = request
        .as_object_mut()
        .and_then(|object| object.remove("env"));
    match supplied {
        Some(env) if app.trusted => serde_json::from_value(env)
            .map_err(|_| ServerError::invalid("env must be an array of strings")),
        _ => Ok(std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()),
    }
}

fn authenticate(
    app: &App,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
) -> Result<(), ServerError> {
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
            return Ok(());
        }
        return Err(ServerError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or wrong token",
        ));
    }
    Ok(())
}
fn require_client(client: &str) -> Result<(), ServerError> {
    if client.is_empty() {
        Err(ServerError::invalid("missing client header"))
    } else {
        Ok(())
    }
}
fn require_trusted(app: &App) -> Result<(), ServerError> {
    if app.trusted {
        Ok(())
    } else {
        Err(ServerError::forbidden(
            "perform this operation on the executing machine",
        ))
    }
}

#[allow(clippy::too_many_lines)] // keep the route table explicit and easy to audit
fn dispatch(
    app: &App,
    method: &Method,
    path: &str,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    client: &str,
    body: &[u8],
) -> Result<Response, ServerError> {
    let fields: Vec<_> = path.trim_matches('/').split('/').collect();
    match (method.as_str(), fields.as_slice()) {
        ("GET", ["v1", "volumes"]) => crate::volumes::list(app),
        ("POST", ["v1", "volumes", "pull"]) => {
            require_client(client)?;
            require_trusted(app)?;
            crate::volumes::pull(app.clone(), body)
        }
        ("GET", ["v1", "volumes", handle]) => Ok(json_response(json!(crate::volumes::describe(
            &app.sessions.get_volume(handle)?
        )))),
        ("DELETE", ["v1", "volumes", handle]) => {
            require_client(client)?;
            app.sessions.destroy_volume(handle)?;
            Ok(done())
        }
        ("GET", ["v1", "info"]) => {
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
                "service_providers":snapshot.get("providers"),"service_defaults":snapshot.get("effective"),
                "host":app.host.report(&app.config.cwd,&app.config.state_dir,&app.sessions.loaded_infos()),
            })))
        }
        ("GET", ["v1", "provider-metrics"]) => {
            let window = match query.get("window").map_or("15m", String::as_str) {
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
        ("GET", ["v1", "models"]) => Ok(json_response(app.providers.catalog()?)),
        ("GET", ["v1", "sessions"]) => {
            require_client(client)?;
            let (body, tag) = crate::listing::listing(app)?;
            tagged_response(body, &tag, headers)
        }
        ("POST", ["v1", "sessions"]) => create(app, client, body),
        ("POST", ["v1", "shutdown"]) => {
            require_trusted(app)?;
            app.shutdown.send_replace(true);
            Ok(done())
        }
        ("GET", ["v1", "provider-settings"]) => {
            Ok(json_response(provider_snapshot(app, app.providers.read()?)))
        }
        ("PUT", ["v1", "provider-settings"]) => {
            require_trusted(app)?;
            let request: ProviderSave<ev_provider::config::Config> = decode_secret(body)?;
            Ok(json_response(provider_snapshot(
                app,
                app.providers.save(&request.revision, request.config)?,
            )))
        }
        ("PUT", ["v1", "provider-defaults"]) => {
            let request: DefaultsSave = decode_secret(body)?;
            Ok(json_response(provider_snapshot(
                app,
                app.providers
                    .save_defaults(&request.revision, request.defaults)?,
            )))
        }
        ("POST" | "DELETE", ["v1", "provider-settings", id, "key"]) => {
            require_trusted(app)?;
            let request: KeySave = decode_secret(body)?;
            let source = if method == Method::DELETE {
                "logged-out"
            } else {
                request.source.as_str()
            };
            app.providers
                .set_auth(&request.revision, id, source, &request.key)?;
            Ok(json_response(provider_snapshot(app, app.providers.read()?)))
        }
        ("GET", ["v1", "machines"]) => {
            require_client(client)?;
            require_trusted(app)?;
            let machines = app.targets.machines(
                query
                    .get("refresh")
                    .is_some_and(|value| value == "true" || value == "1"),
            )?;
            Ok(json_response(json!(machines)))
        }
        ("GET", ["v1", "compute"]) => {
            require_client(client)?;
            // checks reach the owner's clusters and machines, and the
            // listing names them: the server's own machine only.
            require_trusted(app)?;
            let pools = app.sessions.compute_pools(
                query
                    .get("refresh")
                    .is_some_and(|value| value == "true" || value == "1"),
            )?;
            Ok(json_response(json!({ "pools": pools })))
        }
        ("GET", ["v1", "machine"]) => {
            require_client(client)?;
            Ok(json_response(app.machine.report(app)?))
        }
        ("GET", ["v1", "activity"]) => {
            require_client(client)?;
            let now = chrono::Utc::now().fixed_offset();
            let since = crate::activity::since(query.get("since").map_or("", String::as_str), now)?;
            let sessions = app.activity.sessions(
                &app.config.state_dir.join("sessions"),
                &app.sessions.list_shared()?,
                since,
            )?;
            Ok(json_response(
                json!({"now":now,"since":since,"sessions":sessions}),
            ))
        }
        (_, ["v1", "project-catalog" | "memory", ..]) => {
            require_client(client)?;
            crate::stores::dispatch(app, method, &fields, query, client, body)
        }
        (_, ["v1", "mcp", ..]) => crate::mcp::dispatch(app, method, &fields, query, body),
        (_, ["v1", "notifications", ..]) => {
            require_client(client)?;
            crate::notifications::dispatch(app, method, &fields, client, body)
        }
        (_, ["v1", "peers", ..]) => {
            require_client(client)?;
            crate::peers::dispatch(app, method, &fields, query, body)
        }
        ("GET", ["v1", "ssh", "aliases"]) => {
            require_client(client)?;
            require_trusted(app)?;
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
        ("POST", ["v1", "ssh", "operations"]) => {
            require_client(client)?;
            require_trusted(app)?;
            let request: ev_remote::ssh::Request = decode(
                body,
                &["id", "host", "config", "socket", "action", "previous"],
            )?;
            Ok((
                StatusCode::ACCEPTED,
                axum::Json(json!(app.ssh.begin(request)?)),
            )
                .into_response())
        }
        ("GET" | "DELETE", ["v1", "ssh", "operations", id]) => {
            require_client(client)?;
            require_trusted(app)?;
            let operation = if method == Method::DELETE {
                app.ssh.cancel(id)
            } else {
                app.ssh.get(id)
            };
            Ok(json_response(json!(operation.ok_or_else(|| {
                ServerError::not_found("unknown SSH operation")
            })?)))
        }
        (_, ["v1", "sessions", id, tail @ ..]) => {
            session_route(app, method, id, tail, query, client, body)
        }
        _ => Err(ServerError::not_found("unknown API route")),
    }
}

fn create(app: &App, client: &str, body: &[u8]) -> Result<Response, ServerError> {
    require_client(client)?;
    let request: Create = decode(
        body,
        &[
            "id",
            "cwd",
            "general",
            "project_id",
            "env",
            "provider",
            "model",
            "effort",
            "permissions",
            "parent",
        ],
    )?;
    let mut settings = app.providers.defaults()?;
    let catalog = app.providers.catalog()?;
    select_model(&mut settings, &catalog, &request.provider, &request.model)?;
    if !request.effort.is_empty() {
        settings.effort = request.effort;
    }
    if !request.permissions.is_empty() {
        settings.permissions = request.permissions;
    }
    if !matches!(settings.permissions.as_str(), "ask" | "full-access") {
        return Err(ServerError::invalid(
            "permissions must be full-access or ask",
        ));
    }
    let cwd = if request.cwd.is_empty() {
        app.config.cwd.to_string_lossy().into_owned()
    } else {
        expand_home(&request.cwd)?
    };
    let environment = if app.trusted && !request.env.is_empty() {
        request.env
    } else {
        std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()
    };
    if request.general {
        if !request.cwd.is_empty() || request.parent.is_some() {
            return Err(ServerError::invalid(
                "general sessions cannot specify cwd or parent",
            ));
        }
        return Ok(json_response(
            app.sessions
                .create_general_in_project(
                    &request.id,
                    environment,
                    settings,
                    request.project_id.as_deref(),
                )?
                .info(),
        ));
    }
    if let Some(project_id) = request.project_id.as_deref() {
        if request.parent.is_some() {
            return Err(ServerError::invalid(
                "a child inherits its project association",
            ));
        }
        return Ok(json_response(
            app.sessions
                .create_in_project(&request.id, &cwd, environment, &settings, project_id)?
                .info(),
        ));
    }
    Ok(json_response(
        app.sessions
            .create(&request.id, &cwd, environment, settings, request.parent)?
            .info(),
    ))
}

#[allow(clippy::too_many_lines)] // keep the route table explicit and easy to audit
fn session_route(
    app: &App,
    method: &Method,
    id: &str,
    tail: &[&str],
    query: &HashMap<String, String>,
    client: &str,
    body: &[u8],
) -> Result<Response, ServerError> {
    require_client(client)?;
    // a retried delete finds no session; deleting is idempotent.
    if method == Method::POST && tail == ["delete"] {
        app.sessions.delete(id)?;
        remove_companion(app, id);
        return Ok(done());
    }
    let session = app.sessions.get(id)?;
    if matches!(tail.first(), Some(&"file" | &"files" | &"image" | &"skill")) {
        session.verify_workspace()?;
    }
    if let Some(tail) = tail.strip_prefix(&["skill"]) {
        let skill = query
            .get("skill")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServerError::invalid("skill is required; provide the installed skill location")
            })?;
        let root = session.skill_root(skill)?;
        let path = query.get("path").map_or("", String::as_str);
        return match (method.as_str(), tail) {
            ("GET", ["file"]) => Ok(json_response(crate::files::read(&root, path)?)),
            ("POST", ["file"]) => {
                let request: Value = decode(body, &["path", "content", "version", "git_head"])?;
                Ok(json_response(
                    session.save_skill_file(client, skill, request)?,
                ))
            }
            ("GET", ["image"]) => {
                let (data, mime) = crate::files::image(&root, path)?;
                Ok(bytes_response(data, mime, "no-store"))
            }
            ("GET", ["files"]) => Ok(json_response(crate::files::list(
                &root,
                path,
                query.get("git").is_some_and(|v| v == "defer"),
            )?)),
            ("GET", ["files", "status"]) => Ok(json_response(crate::files::status(&root, path)?)),
            _ => Err(ServerError::not_found("unknown skill file route")),
        };
    }
    match (method.as_str(), tail) {
        ("POST", ["claim"]) => {
            session.claim(client)?;
            Ok(done())
        }
        ("POST", ["input"]) => {
            let input: InputRequest = decode(
                body,
                &[
                    "id",
                    "text",
                    "mode",
                    "review",
                    "attachments",
                    "voice",
                    "resume",
                ],
            )?;
            session.submit(client, input.into())?;
            Ok(done())
        }
        ("POST", ["discard"]) => {
            let request: Discard = decode(body, &["input"])?;
            session.discard(client, &request.input)?;
            Ok(done())
        }
        ("POST", ["interrupt"]) => {
            let request: Interrupt = decode(body, &["turn"])?;
            session.interrupt(client, &request.turn)?;
            Ok(done())
        }
        ("POST", ["decide"]) => {
            let request: Decision = decode(body, &["approval", "approved", "reason"])?;
            session.decide(client, request)?;
            Ok(done())
        }
        ("POST", ["answer"]) => {
            let request: Answer = decode(body, &["question", "answers", "reason"])?;
            session.answer(client, request)?;
            Ok(done())
        }
        ("POST", ["settings"]) => {
            let mut change: Change = decode(body, &["provider", "model", "effort"])?;
            if !change.provider.is_empty() {
                let mut settings = Settings::default();
                select_model(
                    &mut settings,
                    &app.providers.catalog()?,
                    &change.provider,
                    &change.model,
                )?;
                change.model = settings.model;
            }
            session.configure(client, change)?;
            Ok(done())
        }
        ("POST", ["archive-cleanup"]) => {
            let _: Value = decode(body, &[])?;
            app.sessions.confirm_archive_cleanup(id)?;
            Ok(done())
        }
        ("POST", ["project-association"]) => {
            let request: ev_protocol::ProjectAssociation =
                decode(body, &["request_id", "expected_revision", "project_id"])?;
            Ok(json_response(json!(
                app.sessions.associate_project(id, client, request)?
            )))
        }
        ("POST", ["meta"]) => {
            let request: MetaRequest =
                decode(body, &["title", "description", "client", "if_title"])?;
            let change = MetaChange {
                title: request.title,
                description: request.description,
                client: client.into(),
            };
            session.set_meta_if_title(client, change, request.if_title.as_ref())?;
            Ok(done())
        }
        ("POST", ["close"]) => {
            let request: Close = if body.is_empty() {
                Close::default()
            } else {
                decode(body, &["keep_workspace", "force", "review"])?
            };
            if let Some(review) = request.review {
                app.sessions
                    .archive_reviewed(id, client, review, request.force)?;
            } else {
                app.sessions
                    .archive(id, client, request.keep_workspace, request.force)?;
            }
            Ok(done())
        }
        ("POST", ["fork"]) => {
            let request: Fork = decode(body, &["id", "seq"])?;
            Ok(json_response(
                app.sessions.fork(id, &request.id, request.seq)?.info(),
            ))
        }
        ("POST", ["side-question"]) => {
            let request: SideQuestion = decode(body, &["question"])?;
            Ok(json_response(session.side_question(&request.question)?))
        }
        ("POST", ["voice"]) => {
            let value: Value = decode(body, &["action", "role", "text", "by"])?;
            session.record_voice(client, value)?;
            Ok(done())
        }
        ("POST", ["label"]) => Ok(json_response(
            app.background
                .refresh_label(id, &std::sync::atomic::AtomicBool::new(false))?,
        )),
        ("GET", ["verdicts"]) => Ok(json_response(
            json!({"verdicts":app.background.verdicts(id)?}),
        )),
        ("POST", ["goal"]) => {
            let request: Value = decode(body, &["action", "objective", "budget"])?;
            session.goal(client, request)?;
            Ok(done())
        }
        ("POST", ["planning"]) => {
            let request: Planning = decode(body, &["enabled"])?;
            session.planning(client, request.enabled)?;
            Ok(done())
        }
        ("GET", ["changes"]) => Ok(json_response(session.changes()?)),
        ("POST", ["file"]) => {
            let request: Value = decode(body, &["path", "content", "version", "git_head"])?;
            Ok(json_response(session.save_file(client, request)?))
        }
        ("GET", ["file"]) => Ok(json_response(crate::files::read(
            &session.cwd(),
            query.get("path").map_or("", String::as_str),
        )?)),
        ("GET", ["files"]) => Ok(json_response(crate::files::list(
            &session.cwd(),
            query.get("path").map_or("", String::as_str),
            query.get("git").is_some_and(|v| v == "defer"),
        )?)),
        ("GET", ["files", "status"]) => Ok(json_response(crate::files::status(
            &session.cwd(),
            query.get("path").map_or("", String::as_str),
        )?)),
        ("GET", ["files", "all"]) => Ok(json_response(crate::files::all(&session.cwd())?)),
        ("GET", ["image"]) => {
            let (data, mime) =
                crate::files::image(&session.cwd(), query.get("path").map_or("", String::as_str))?;
            Ok(bytes_response(data, mime, "no-store"))
        }
        ("POST", ["blobs"]) => Ok(json_response(session.put_blob(body)?)),
        ("GET", ["blobs", reference]) => {
            let data = session.blob(reference)?;
            let mime = crate::files::image_type(&data).unwrap_or("application/octet-stream");
            Ok(bytes_response(
                data,
                mime,
                "private, max-age=31536000, immutable",
            ))
        }
        _ => Err(ServerError::not_found("unknown session route")),
    }
}

/// Removes a deleted session's companion once any background pass ends;
/// the delete has already succeeded, so the response does not wait.
fn remove_companion(app: &App, id: &str) {
    let background = app.background.clone();
    let id = id.to_owned();
    tokio::runtime::Handle::current().spawn_blocking(move || {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        if let Err(error) = background.remove_companion(&id, &cancel) {
            eprintln!("ev: companion cleanup for session {id}: {error}");
        }
    });
}

fn select_model(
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
fn expand_home(path: &str) -> Result<String, ServerError> {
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
fn done() -> Response {
    json_response(json!({}))
}
fn provider_snapshot(app: &App, mut snapshot: Value) -> Value {
    snapshot["can_manage"] = json!(app.trusted);
    snapshot["can_set_defaults"] = json!(true);
    snapshot
}
fn bytes_response(data: Vec<u8>, mime: &'static str, cache: &'static str) -> Response {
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
fn tagged_response(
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

#[derive(Default, Deserialize)]
#[serde(default)]
struct Create {
    id: String,
    cwd: String,
    general: bool,
    project_id: Option<String>,
    env: Vec<String>,
    provider: String,
    model: String,
    effort: String,
    permissions: String,
    parent: Option<Parent>,
}
#[derive(Deserialize)]
struct Discard {
    input: String,
}
#[derive(Deserialize)]
struct Interrupt {
    turn: String,
}
#[derive(Deserialize)]
struct Fork {
    id: String,
    seq: u64,
}
// persisted viewer inputs use lenient decoding; incoming requests must reject
// malformed attachments and voice markers before any input is accepted.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct InputRequest {
    id: String,
    text: String,
    mode: String,
    resume: Option<Box<str>>,
    review: Option<ev_protocol::Review>,
    attachments: Vec<ev_protocol::Attachment>,
    voice: Option<ev_protocol::VoiceInput>,
}
impl From<InputRequest> for Input {
    fn from(value: InputRequest) -> Self {
        Self {
            id: value.id,
            text: value.text,
            mode: value.mode,
            resume: value.resume,
            review: value.review,
            attachments: value.attachments,
            voice: value.voice,
        }
    }
}
#[derive(Deserialize)]
struct SideQuestion {
    question: String,
}
#[derive(Deserialize)]
struct Planning {
    enabled: bool,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Close {
    keep_workspace: bool,
    force: bool,
    review: Option<Value>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct MetaRequest {
    title: Option<String>,
    description: Option<String>,
    if_title: Option<ev_protocol::Edited>,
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
mod tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test]
    async fn session_errors_preserve_http_status_and_wire_body() {
        use ev_session::{ErrorCode, SessionError};
        for (code, wire, status) in [
            (ErrorCode::Cancelled, "cancelled", 400),
            (ErrorCode::Closed, "closed", 410),
            (ErrorCode::Conflict, "conflict", 409),
            (ErrorCode::Cursor, "cursor", 409),
            (ErrorCode::Forbidden, "forbidden", 400),
            (ErrorCode::Invalid, "invalid", 400),
            (ErrorCode::NotController, "not_controller", 409),
            (ErrorCode::NotFound, "not_found", 404),
            (ErrorCode::SavedUncertain, "saved_uncertain", 500),
            (ErrorCode::Unavailable, "unavailable", 503),
        ] {
            let response =
                ServerError::from(SessionError::new(code, "original diagnostic")).into_response();
            assert_eq!(response.status().as_u16(), status, "{code:?}");
            assert_eq!(
                value(response).await,
                json!({"code":wire,"error":"original diagnostic"}),
                "{code:?}"
            );
        }
    }

    #[tokio::test]
    async fn archive_cleanup_only_preserves_the_existing_archive_decision() {
        let (root, app) = fixture(true);
        let id = "e".repeat(32);
        assert_eq!(
            request(
                app.clone(),
                "POST",
                "/v1/sessions",
                &json!({"id":id,"general":true}).to_string()
            )
            .await
            .status(),
            StatusCode::OK
        );
        let path = format!("/v1/sessions/{id}/archive-cleanup");
        assert_eq!(
            request(app.clone(), "POST", &path, "{}").await.status(),
            StatusCode::CONFLICT
        );
        let session = app.sessions.get(&id).unwrap();
        session.claim("original-controller").unwrap();
        app.sessions
            .archive(&id, "original-controller", true, false)
            .unwrap();
        let original = session.events();
        assert_eq!(
            request(app.clone(), "POST", &path, "{}").await.status(),
            StatusCode::OK
        );
        assert_eq!(session.events(), original);
        assert_eq!(session.info()["controller"], "original-controller");
        assert_eq!(session.info()["archive"]["keep_workspace"], true);
        assert!(std::path::Path::new(&session.cwd()).is_dir());
        assert_eq!(
            request(app.clone(), "POST", &path, r#"{"force":true}"#)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        drop(session);
        app.sessions.shutdown().unwrap();
        drop(app);
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let app = crate::make_app(config, "secret".into(), shutdown).unwrap();
        assert_eq!(
            request(app.clone(), "POST", &path, "{}").await.status(),
            StatusCode::OK
        );
        let reloaded = app.sessions.get(&id).unwrap();
        assert_eq!(reloaded.events(), original);
        assert_eq!(reloaded.info()["archive"]["keep_workspace"], true);
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn project_association_http_cas_and_controller_admission() {
        let (_root, app) = fixture(true);
        let project = ev_protocol::WorkProject {
            archived: false,
            id: "a".repeat(32),
            name: "Work".into(),
            description: None,
        };
        app.sessions
            .work_projects()
            .unwrap()
            .put(project.clone(), None)
            .unwrap();
        let id = "b".repeat(32);
        let create = json!({"id":id,"general":true}).to_string();
        assert_eq!(
            request(app.clone(), "POST", "/v1/sessions", &create)
                .await
                .status(),
            StatusCode::OK
        );
        let path = format!("/v1/sessions/{id}/project-association");
        let change =
            json!({"request_id":"c".repeat(32),"expected_revision":0,"project_id":project.id});
        let first = request(app.clone(), "POST", &path, &change.to_string()).await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(value(first).await["current_revision"], 1);
        assert_eq!(
            value(request(app.clone(), "POST", &path, &change.to_string()).await).await["revision"],
            1
        );
        let mut stale = change.clone();
        stale["request_id"] = json!("d".repeat(32));
        assert_eq!(
            request(app.clone(), "POST", &path, &stale.to_string())
                .await
                .status(),
            StatusCode::CONFLICT
        );
        let mut unknown = change.clone();
        unknown["force"] = json!(true);
        assert_eq!(
            request(app.clone(), "POST", &path, &unknown.to_string())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        app.sessions.get(&id).unwrap().claim("other").unwrap();
        assert_eq!(
            request(app.clone(), "POST", &path, &change.to_string())
                .await
                .status(),
            StatusCode::CONFLICT
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn organizational_project_catalog_cas_and_workspace_associations() {
        let (_root, app) = fixture(true);
        let id = "a".repeat(32);
        let project = json!({"id":id,"name":"Work","description":"independent of Git"});
        let path = format!("/v1/project-catalog/{id}");
        let body = json!({"definition":project,"previous":null}).to_string();
        assert_eq!(
            request(app.clone(), "PUT", &path, &body).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            request(app.clone(), "PUT", &path, &body).await.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            value(request(app.clone(), "GET", "/v1/project-catalog", "").await).await,
            json!([project])
        );
        let create = json!({"id":"b".repeat(32),"general":true,"project_id":id}).to_string();
        let response = request(app.clone(), "POST", "/v1/sessions", &create).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(value(response).await["project_id"], id);
        let directory =
            json!({"id":"e".repeat(32),"cwd":app.config.cwd,"project_id":id}).to_string();
        for _ in 0..2 {
            let response = request(app.clone(), "POST", "/v1/sessions", &directory).await;
            assert_eq!(response.status(), StatusCode::OK);
            let info = value(response).await;
            assert_eq!(info["project_id"], id);
            assert_eq!(info["cwd"], json!(app.config.cwd));
            assert!(info["workspace"].is_null());
            assert!(info["volume"].is_null());
        }
        let missing =
            json!({"id":"c".repeat(32),"general":true,"project_id":"d".repeat(32)}).to_string();
        assert_eq!(
            request(app.clone(), "POST", "/v1/sessions", &missing)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn organizational_project_volume_http_preserves_inputs_and_retry() {
        let (root, app) = fixture(true);
        let project = ev_protocol::WorkProject {
            archived: false,
            id: "a".repeat(32),
            name: "Research".into(),
            description: None,
        };
        app.sessions
            .work_projects()
            .unwrap()
            .put(project.clone(), None)
            .unwrap();
        let source = root.path().join("notes");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("interview.md"), "original").unwrap();
        let id = "b".repeat(32);
        let body = json!({"id":id,"project_id":project.id,"inputs":[{"name":"notes","directory":source}],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
        let mut original = None;
        for _ in 0..2 {
            let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            let terminal: Value = serde_json::from_slice(
                bytes
                    .split(|b| *b == b'\n')
                    .rfind(|line| !line.is_empty())
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(terminal["type"], "result", "{terminal}");
            let info = &terminal["result"];
            assert_eq!(info["project_id"], project.id);
            assert_eq!(info["provisioning"]["ready"], true);
            let copied =
                std::path::Path::new(info["cwd"].as_str().unwrap()).join("notes/interview.md");
            if let Some(handle) = &original {
                assert_eq!(&info["volume"]["handle"], handle);
                assert_eq!(std::fs::read_to_string(&copied).unwrap(), "edited");
            } else {
                assert_eq!(std::fs::read_to_string(&copied).unwrap(), "original");
                std::fs::write(&copied, "edited").unwrap();
                original = Some(info["volume"]["handle"].clone());
            }
        }
        assert_eq!(
            app.sessions.get(&id).unwrap().events()[0]["session"]["project_id"],
            project.id
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn prepared_stream_serializes_session_error_code_as_text() {
        let (_root, app) = fixture(true);
        let response = crate::stream::volumes(app.clone(), json!({}), Vec::new());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            to_bytes(response.into_body(), 1 << 20),
        )
        .await
        .unwrap()
        .unwrap();
        let frames: Vec<Value> = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(frames[0]["type"], "progress");
        let error = frames.last().unwrap();
        assert_eq!(error["type"], "error");
        assert_eq!(error["code"], "invalid");
        assert_ne!(error["message"].as_str().unwrap(), "");
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn volume_outputs_stream_out_and_back_in() {
        let (root, app) = fixture(true);
        let id = "0123456789abcdef0123456789abcdef";
        let body = json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
        let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let result: Value =
            serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
        assert_eq!(result["type"], "result", "{result}");
        let session = &result["result"];
        assert_eq!(session["provisioning"]["ready"], true);
        let handle = session["volume"]["handle"].as_str().unwrap().to_owned();
        let cwd = std::path::PathBuf::from(session["cwd"].as_str().unwrap());
        std::fs::write(cwd.join("notes.md"), "kept\n").unwrap();

        let stream = format!("/v1/volumes/{handle}/stream");
        let open = request(app.clone(), "GET", &stream, "").await;
        assert_eq!(open.status(), StatusCode::CONFLICT);
        let response = request(app.clone(), "DELETE", &format!("/v1/volumes/{handle}"), "").await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        request(app.clone(), "POST", &format!("/v1/sessions/{id}/claim"), "").await;
        let closed = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/close"),
            "{}",
        )
        .await;
        assert_eq!(closed.status(), StatusCode::OK, "{}", value(closed).await);

        let response = request(app.clone(), "GET", &stream, "").await;
        assert_eq!(response.headers()["Content-Type"], "application/x-tar");
        let archive = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        // another store takes the stream under the same handle.
        let copy = ev_store::volume::Volumes::open(root.path().join("copy")).unwrap();
        let spec = ev_store::volume::Spec {
            handle: "e".repeat(32),
            labels: std::collections::BTreeMap::new(),
        };
        let imported = copy.import(&spec, archive.as_ref()).unwrap();
        assert_eq!(
            std::fs::read_to_string(imported.path.join("notes.md")).unwrap(),
            "kept\n"
        );
        // a client uploads the same stream as a new volume, and again.
        let uploaded = "f".repeat(32);
        for _ in 0..2 {
            let put = Request::builder()
                .method("PUT")
                .uri(format!("/v1/volumes/{uploaded}"))
                .header("X-Ev-Client", "test")
                .body(Body::from(archive.clone()))
                .unwrap();
            let response = crate::router(app.clone()).oneshot(put).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let volume = value(response).await;
            assert_eq!(volume["labels"]["origin"], "upload");
            let path = std::path::Path::new(volume["path"].as_str().unwrap());
            assert_eq!(
                std::fs::read_to_string(path.join("notes.md")).unwrap(),
                "kept\n"
            );
        }
        let cut = Request::builder()
            .method("PUT")
            .uri(format!("/v1/volumes/{}", "d".repeat(32)))
            .header("X-Ev-Client", "test")
            .body(Body::from(archive.slice(..archive.len() - 20)))
            .unwrap();
        let response = crate::router(app.clone()).oneshot(cut).await.unwrap();
        assert_ne!(response.status(), StatusCode::OK);
        let shown =
            value(request(app.clone(), "GET", &format!("/v1/volumes/{handle}"), "").await).await;
        assert_eq!(shown["labels"]["session"], id);
        assert_eq!(shown["copy_mode"], "none");
        let pull = json!({"machine":"elsewhere","volume":handle}).to_string();
        // a network caller cannot make this server reach other machines.
        let (_other, untrusted) = fixture(false);
        let request_pull = Request::builder()
            .method("POST")
            .uri("/v1/volumes/pull")
            .header("X-Ev-Client", "test")
            .header("Authorization", "Bearer secret")
            .body(Body::from(pull))
            .unwrap();
        let refused = crate::router(untrusted)
            .oneshot(request_pull)
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        let listed = value(request(app.clone(), "GET", "/v1/volumes", "").await).await;
        assert_eq!(listed["volumes"].as_array().unwrap().len(), 2);
        app.sessions.shutdown().unwrap();
    }

    fn fixture(trusted: bool) -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(config, "secret".into(), shutdown).unwrap();
        app.trusted = trusted;
        (root, app)
    }
    async fn request(app: App, method: &str, path: &str, body: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Ev-Client", "test")
            .body(Body::from(body.to_owned()))
            .unwrap();
        crate::router(app).oneshot(request).await.unwrap()
    }
    async fn value(response: Response) -> Value {
        serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_servers_own_machine_lists_its_pools() {
        // a pool whose settings fail runs no check, so nothing reaches a
        // real cluster.
        let settings =
            json!({"compute": {"old": {"provider": "podman", "context": "kind-ev"}}}).to_string();
        let (root, local) = fixture(true);
        std::fs::create_dir_all(root.path().join("home")).unwrap();
        std::fs::write(root.path().join("home/settings.json"), &settings).unwrap();
        let response = request(local.clone(), "GET", "/v1/compute?refresh=1", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let listed = value(response).await;
        assert_eq!(listed["pools"][0]["name"], "old");
        assert_eq!(listed["pools"][0]["context"], "kind-ev");
        assert_eq!(
            listed["pools"][0]["status"],
            "settings compute.old.provider must be kubernetes, docker, or ssh"
        );
        local.sessions.shutdown().unwrap();

        let (_root, remote) = fixture(false);
        let listing = Request::builder()
            .uri("/v1/compute")
            .header("X-Ev-Client", "test")
            .header("Authorization", "Bearer secret")
            .body(Body::empty())
            .unwrap();
        let response = crate::router(remote.clone())
            .oneshot(listing)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        remote.sessions.shutdown().unwrap();
    }

    /// A network caller copies no server files into a volume, neither
    /// as a directory nor as a Git repository at a local path.
    #[tokio::test(flavor = "multi_thread")]
    async fn network_callers_may_not_copy_server_repositories() {
        let (_root, remote) = fixture(false);
        for input in [
            json!({"name":"x","directory":"/etc"}),
            json!({"name":"x","repository":"/Users/someone/private","branch":"main"}),
            json!({"name":"x","repository":"FILE:///Users/someone/private","branch":"main"}),
        ] {
            let body = json!({"id":"0123456789abcdef0123456789abcdef","inputs":[input],
                "settings":{"provider":"codex","model":"m","permissions":"ask"}});
            let request = Request::builder()
                .method("POST")
                .uri("/v1/volume-sessions")
                .header("X-Ev-Client", "test")
                .header("Authorization", "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = crate::router(remote.clone())
                .oneshot(request)
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{input}");
        }
        remote.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn network_callers_may_name_or_choose_only_listed_pools() {
        let (root, app) = fixture(false);
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        // limits the session refuses, so a placed pod stops before it
        // reaches a cluster.
        std::fs::write(
            home.join("settings.json"),
            json!({"compute": {"kind-ev": {"cpu": "two cpus"},
                "gpu": {"context": "kind-ev", "cpu": "two cpus",
                    "labels": {"accelerator": "l4"}}}})
            .to_string(),
        )
        .unwrap();
        let create = |pod: Value| {
            let body = json!({"id":"0123456789abcdef0123456789abcdef","inputs":[],
                "pod":pod,
                "settings":{"provider":"codex","model":"m","permissions":"ask"}});
            Request::builder()
                .method("POST")
                .uri("/v1/volume-sessions")
                .header("X-Ev-Client", "test")
                .header("Authorization", "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let outcome = |pod: Value| {
            let app = app.clone();
            let request = create(pod);
            async move {
                let response = crate::router(app).oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
                let last: Value = serde_json::from_slice(
                    bytes
                        .split(|b| *b == b'\n')
                        .rfind(|line| !line.is_empty())
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(last["type"], "error", "{last}");
                last
            }
        };
        // a listed pool is placed from its own settings.
        for (listed, key) in [("kind-ev", "compute.kind-ev"), ("gpu", "compute.gpu")] {
            let placed = outcome(json!({"context":listed})).await;
            assert_eq!(
                placed["message"],
                format!("settings {key}.cpu must be a Kubernetes quantity such as 2 or 4Gi"),
                "{placed}"
            );
        }
        // a context only a pool names is not itself a pool.
        let refused = outcome(json!({"context":"kind-other"})).await;
        assert_eq!(refused["code"], "forbidden", "{refused}");
        assert_eq!(
            refused["message"],
            "list kind-other under compute in the server's settings to run pods there"
        );
        assert_eq!(outcome(json!({"context":""})).await["code"], "invalid");
        // labels choose among listed pools only, the first by name.
        for (on, name, key) in [
            (json!({"accelerator":"l4"}), "gpu", "compute.gpu"),
            (json!({"provider":"kubernetes"}), "gpu", "compute.gpu"),
            (json!({"pool":"kind-ev"}), "kind-ev", "compute.kind-ev"),
        ] {
            let chosen = outcome(json!({"on":on})).await;
            assert_eq!(
                chosen["message"],
                format!(
                    "--on chose pool {name}: settings {key}.cpu must be a Kubernetes quantity such as 2 or 4Gi"
                ),
                "{on}"
            );
        }
        let unmatched = outcome(json!({"on":{"accelerator":"t4"}})).await;
        assert_eq!(
            unmatched["message"],
            "no pool matches --on accelerator=t4:\n  gpu: accelerator is l4, not t4\n  kind-ev: accelerator is not set"
        );
        app.sessions.shutdown().unwrap();
        // every server serves every route: only goals vary.
        let (_root, local) = fixture(true);
        let info = value(request(local.clone(), "GET", "/v1/info", "").await).await;
        assert!(
            info["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c == "goals"),
            "{info}"
        );
        local.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn remote_auth_refuses_browser_and_wrong_token() {
        let (_root, app) = fixture(false);
        let response = request(app.clone(), "GET", "/v1/info", "").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let request = Request::builder()
            .uri("/v1/info")
            .header("Authorization", "Bearer secret")
            .header("Origin", "https://example.com")
            .body(Body::empty())
            .unwrap();
        let response = crate::router(app.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let request = Request::builder()
            .method("POST")
            .uri("/v1/shutdown")
            .header("Authorization", "Bearer secret")
            .body(Body::empty())
            .unwrap();
        let response = crate::router(app).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    #[tokio::test]
    async fn create_claim_and_replay_preserve_cursor_contract() {
        let (root, app) = fixture(true);
        let id = "0123456789abcdef0123456789abcdef";
        let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
        let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            value(response).await
        );
        assert_eq!(
            request(app.clone(), "POST", &format!("/v1/sessions/{id}/claim"), "")
                .await
                .status(),
            StatusCode::OK
        );
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/events?after=2"),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(value(response).await["code"], "cursor");
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/events?after=0"),
            "",
        )
        .await;
        assert_eq!(response.headers()["Content-Type"], "application/x-ndjson");
        app.shutdown.send_replace(true);
        let bytes = tokio::time::timeout(
            Duration::from_secs(2),
            to_bytes(response.into_body(), 1 << 20),
        )
        .await
        .unwrap()
        .unwrap();
        let frames: Vec<Value> = bytes
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::from_slice(s).unwrap())
            .collect();
        assert_eq!(frames[0]["seq"], 1);
        assert_eq!(frames[0]["type"], "session");
        assert_eq!(frames[1]["type"], "live");
        assert_eq!(frames[1]["live"]["controller"], "test");
        assert!(frames[1].get("seq").is_none());
    }
    #[tokio::test]
    async fn peer_routes_read_and_mail_without_loading_the_session() {
        let root = tempfile::tempdir().unwrap();
        let config = || {
            crate::Config::new(
                root.path().join("state"),
                root.path().join("home"),
                root.path().into(),
            )
        };
        let id = "0123456789abcdef0123456789abcdef";
        let sender = "fedcba9876543210fedcba9876543210";
        {
            let (shutdown, _) = tokio::sync::watch::channel(false);
            let mut app = crate::make_app(config(), "secret".into(), shutdown).unwrap();
            app.trusted = true;
            let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
            let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
            assert_eq!(response.status(), StatusCode::OK);
            app.sessions.shutdown().unwrap();
        }
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(config(), "secret".into(), shutdown).unwrap();
        app.trusted = true;
        let mail = ev_protocol::peer::Mail {
            id: ev_protocol::peer::mail_id(sender, "k", id),
            key: "k".into(),
            from: ev_protocol::peer::PeerAddress {
                machine: "laptop".into(),
                session: sender.into(),
            },
            to: ev_protocol::peer::PeerAddress {
                machine: String::new(),
                session: id.into(),
            },
            text: "status".into(),
            evidence: Vec::new(),
        };
        let path = format!("/v1/peers/{id}/mail");
        let body = json!(mail).to_string();
        let receipt = value(request(app.clone(), "POST", &path, &body).await).await;
        assert_eq!(receipt["id"], mail.id.as_str());
        assert!(receipt.get("duplicate").is_none());
        let again = value(request(app.clone(), "POST", &path, &body).await).await;
        assert_eq!(again["duplicate"], true);
        let mut changed = json!(mail);
        changed["text"] = json!("other");
        let response = request(app.clone(), "POST", &path, &changed.to_string()).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let mut extra = json!(mail);
        extra["wake"] = json!(true);
        let response = request(app.clone(), "POST", &path, &extra.to_string()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let other = format!("/v1/peers/{sender}/mail");
        let response = request(app.clone(), "POST", &other, &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let page: ev_protocol::peer::PeerPage = serde_json::from_value(
            value(request(app.clone(), "GET", &format!("/v1/peers/{id}?limit=0"), "").await).await,
        )
        .unwrap();
        assert_eq!(page.session.session, id);
        assert_eq!(page.session.status, "idle");
        let list: ev_protocol::peer::PeerList = serde_json::from_value(
            value(request(app.clone(), "GET", "/v1/peers?limit=5", "").await).await,
        )
        .unwrap();
        assert_eq!(list.sessions.len(), 1);
        let response = request(app.clone(), "GET", "/v1/peers?limit=0", "").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = request(app.clone(), "GET", &format!("/v1/peers/{sender}"), "").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        // none of these routes loaded, recovered, or woke the session.
        assert_eq!(app.sessions.loaded_infos().len(), 0);
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn rejects_unknown_fields_and_tags_unchanged_listings() {
        let (_root, app) = fixture(true);
        let response = request(
            app.clone(),
            "POST",
            "/v1/sessions",
            r#"{"id":"a","typo":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(value(response).await["code"], "invalid");
        let response = request(app.clone(), "GET", "/v1/sessions", "").await;
        let tag = response.headers()["ETag"].clone();
        let req = Request::builder()
            .uri("/v1/sessions")
            .header("X-Ev-Client", "test")
            .header("If-None-Match", tag)
            .body(Body::empty())
            .unwrap();
        let response = crate::router(app).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert!(
            to_bytes(response.into_body(), 100)
                .await
                .unwrap()
                .is_empty()
        );
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_kept_listing_answers_until_something_it_shows_changes() {
        const ID: &str = "0123456789abcdef0123456789abcdef";
        let (root, app) = fixture(true);
        let poll = |tag: &str| {
            let request = Request::builder()
                .uri("/v1/sessions")
                .header("X-Ev-Client", "test")
                .header("If-None-Match", tag)
                .body(Body::empty())
                .unwrap();
            let app = app.clone();
            async move {
                let response = crate::router(app).oneshot(request).await.unwrap();
                let status = response.status();
                let tag = response.headers()["ETag"].to_str().unwrap().to_owned();
                let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
                (status, tag, body)
            }
        };
        let (_, mut tag, _) = poll("\"none\"").await;
        let changes: [&dyn Fn(); 3] = [
            &|| {
                let cwd = root.path().to_str().unwrap();
                app.sessions
                    .create(
                        ID,
                        cwd,
                        Vec::new(),
                        Settings {
                            permissions: "ask".into(),
                            ..Settings::default()
                        },
                        None,
                    )
                    .unwrap();
            },
            &|| app.sessions.get(ID).unwrap().claim("viewer").unwrap(),
            // an unloaded session lists the summary it left.
            &|| {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while app
                    .sessions
                    .unload_idle(std::time::Duration::ZERO)
                    .is_empty()
                {
                    assert!(std::time::Instant::now() < until);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            },
        ];
        for change in changes {
            assert_eq!(poll(&tag).await.0, StatusCode::NOT_MODIFIED);
            change();
            let (status, next, body) = poll(&tag).await;
            assert_eq!(status, StatusCode::OK);
            assert_ne!(next, tag);
            // the body is the one a listing built now shows.
            let (fresh, _) = crate::listing::sessions(&app, false).unwrap();
            let mut expected = serde_json::to_vec(&json!(fresh)).unwrap();
            expected.push(b'\n');
            assert_eq!(body, expected);
            tag = next;
        }
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn matches_recorded_go_session_http_contract() {
        let (_root, mut app) = fixture(true);
        app.providers = std::sync::Arc::new(ev_provider::config::Store::new(
            app.config.config_dir.clone(),
            app.config.config_dir.join("codex"),
            std::collections::BTreeMap::new(),
        ));
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/http-v7.json")).unwrap();
        for case in cases {
            let body = if case["body"].is_null() {
                String::new()
            } else {
                case["body"].to_string()
            };
            let req = Request::builder()
                .method(case["method"].as_str().unwrap())
                .uri(case["path"].as_str().unwrap())
                .header("X-Ev-Client", case["client"].as_str().unwrap())
                .body(Body::from(body))
                .unwrap();
            let response = crate::router(app.clone()).oneshot(req).await.unwrap();
            let status = response.status().as_u16();
            let actual = value(response).await;
            assert_eq!(
                status,
                u16::try_from(case["status"].as_u64().unwrap()).unwrap(),
                "{}: {actual}",
                case["name"]
            );
            let expected = &case["response"];
            if let Some(code) = expected.get("code") {
                assert_eq!(&actual["code"], code, "{}: {actual}", case["name"]);
            } else {
                for (key, value) in expected.as_object().unwrap() {
                    assert_eq!(
                        &actual[key], value,
                        "{} field {key}: {actual}",
                        case["name"]
                    );
                }
                for private in [
                    "instructions",
                    "instruction_sources",
                    "env",
                    "settings",
                    "replay",
                    "cache_key",
                    "skills",
                ] {
                    assert!(
                        actual.get(private).is_none(),
                        "{} leaked {private}",
                        case["name"]
                    );
                }
            }
        }
    }
    use std::time::Duration;

    #[tokio::test]
    async fn native_editor_round_trip_rejects_stale_save() {
        let (root, app) = fixture(true);
        std::fs::write(root.path().join("note.txt"), "before\n").unwrap();
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let response = request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"cwd":root.path()}).to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        request(app.clone(), "POST", &format!("/v1/sessions/{id}/claim"), "").await;
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/file?path=note.txt"),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut file = value(response).await;
        let original = file.clone();
        assert_eq!(file["content"], "before\n");
        file["content"] = json!("after\n");
        // response-only metadata is accepted but cannot supply the saved baseline.
        file["git_head"] = json!("untrusted submitted baseline");
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/file"),
            &file.to_string(),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            value(response).await
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("note.txt")).unwrap(),
            "after\n"
        );
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/file"),
            &original.to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/changes"),
            "",
        )
        .await;
        assert_eq!(value(response).await["files"][0]["human_edits"], 1);
        let response = request(app, "GET", "/v1/machine", "").await;
        let _: ev_client::MachineReport = serde_json::from_value(value(response).await).unwrap();
    }

    #[tokio::test]
    async fn memory_http_mutations_and_history_use_shared_wire_types() {
        let (_root, app) = fixture(true);
        let response = request(
            app.clone(),
            "POST",
            "/v1/memory/facts",
            r#"{"level":"machine","text":"Run verification with private temporary paths"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let fact: ev_protocol::Fact = serde_json::from_value(value(response).await).unwrap();
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/memory/facts/{}", fact.id),
            r#"{"pinned":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(value(response).await["pinned"].as_bool().unwrap());
        let response = request(app.clone(), "GET", "/v1/memory?level=machine", "").await;
        let memory: ev_client::MemoryList = serde_json::from_value(value(response).await).unwrap();
        assert_eq!(memory.facts.len(), 1);
        assert_eq!(memory.facts[0].id, fact.id);
        let response = request(
            app,
            "GET",
            &format!("/v1/memory/facts/{}/history", fact.id),
            "",
        )
        .await;
        assert_eq!(
            value(response).await["versions"].as_array().unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn provider_credential_errors_are_private_and_remote_management_refused() {
        let (_root, app) = fixture(true);
        let response = request(
            app.clone(),
            "POST",
            "/v1/provider-settings/openrouter/key",
            r#"{"revision":"stale","key":"secret-do-not-echo"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(
            !value(response)
                .await
                .to_string()
                .contains("secret-do-not-echo")
        );
        let mut remote = app;
        remote.trusted = false;
        let req = Request::builder()
            .method("PUT")
            .uri("/v1/provider-settings")
            .header("Authorization", "Bearer secret")
            .body(Body::from("{}".to_owned()))
            .unwrap();
        let response = crate::router(remote).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn idle_streams_leave_blocking_workers_available() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(2)
            .build()
            .unwrap();
        let result = runtime.block_on(async {
            let (root, app) = fixture(true);
            let id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
            let body = json!({"id":id,"cwd":root.path()}).to_string();
            let _ = request(app.clone(), "POST", "/v1/sessions", &body).await;
            let mut responses = Vec::new();
            for _ in 0..64 {
                match tokio::time::timeout(
                    Duration::from_secs(2),
                    request(app.clone(), "GET", &format!("/v1/sessions/{id}/events"), ""),
                )
                .await
                {
                    Ok(response) => responses.push(response),
                    Err(error) => {
                        app.shutdown.send_replace(true);
                        return Err(error.to_string());
                    }
                }
            }
            let reply = tokio::time::timeout(
                Duration::from_secs(2),
                request(app.clone(), "GET", "/v1/info", ""),
            )
            .await;
            app.shutdown.send_replace(true);
            drop(responses);
            reply
                .map(|response| assert_eq!(response.status(), StatusCode::OK))
                .map_err(|error| error.to_string())
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
        result.unwrap();
    }

    #[tokio::test]
    async fn provider_mutation_keeps_settings_edit_permissions() {
        let (_root, app) = fixture(true);
        let snapshot = value(request(app.clone(), "GET", "/v1/provider-settings", "").await).await;
        let body = json!({"revision":snapshot["revision"],"config":snapshot["config"]}).to_string();
        let response = request(app.clone(), "PUT", "/v1/provider-settings", &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let snapshot = value(response).await;
        assert_eq!(snapshot["can_manage"], true);
        assert_eq!(snapshot["can_set_defaults"], true);
        let body =
            json!({"revision":snapshot["revision"],"defaults":snapshot["config"]["defaults"]})
                .to_string();
        let mut remote = app;
        remote.trusted = false;
        let req = Request::builder()
            .method("PUT")
            .uri("/v1/provider-defaults")
            .header("Authorization", "Bearer secret")
            .body(Body::from(body))
            .unwrap();
        let response = crate::router(remote).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let snapshot = value(response).await;
        assert_eq!(snapshot["can_manage"], false);
        assert_eq!(snapshot["can_set_defaults"], true);
    }

    #[tokio::test]
    async fn input_refuses_malformed_attachments_without_dropping_them() {
        let (root, app) = fixture(true);
        let id = "cccccccccccccccccccccccccccccccc";
        let body = json!({"id":id,"cwd":root.path()}).to_string();
        let _ = request(app.clone(), "POST", "/v1/sessions", &body).await;
        let body=json!({"id":"dddddddddddddddddddddddddddddddd","mode":"queue","text":"inspect","attachments":["broken"]}).to_string();
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/input"),
            &body,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(value(response).await["code"], "invalid");
        assert_eq!(app.sessions.get(id).unwrap().events().len(), 1);
    }
    #[tokio::test]
    async fn machine_and_info_expose_native_health_through_client_types() {
        let (_root, app) = fixture(true);
        let info = value(request(app.clone(), "GET", "/v1/info", "").await).await;
        let host: ev_client::Host = serde_json::from_value(info["host"].clone()).unwrap();
        assert!(host.cpus > 0);
        assert_ne!(host.arch, "");
        assert!(host.mem_total > 0);
        let response = request(app, "GET", "/v1/machine", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let report: ev_client::MachineReport =
            serde_json::from_value(value(response).await).unwrap();
        assert_eq!(report.sessions.unwrap().len(), 0);
    }
    async fn record_native_provider_metrics(app: &App) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider_id = format!("api-metrics-{}", address.port());
        let model = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(
                |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                    assert_eq!(headers["authorization"], "Bearer metrics-secret-do-not-echo");
                    assert_eq!(body["model"], "metrics-model");
                    assert!(body.to_string().contains("metrics-request-do-not-echo"));
                    (
                        [("content-type", "text/event-stream")],
                        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"local reply\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    )
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
        let (mut config, revision) = app.providers.config().unwrap();
        config.connections.push(ev_provider::config::Connection {
            id: provider_id.clone(),
            name: "API metrics fixture".into(),
            adapter: "chat".into(),
            base_url: format!("http://{address}/v1"),
            models: vec!["metrics-model".into()],
        });
        let saved = app.providers.save(&revision, config).unwrap();
        app.providers
            .set_auth(
                saved["revision"].as_str().unwrap(),
                &provider_id,
                "key",
                "metrics-secret-do-not-echo",
            )
            .unwrap();
        let factory = ev_provider::Factory {
            home: app.config.config_dir.clone(),
            codex_home: app.config.config_dir.join("isolated-codex"),
            version: "test".into(),
            environment: std::collections::BTreeMap::default(),
        };
        let id = provider_id.clone();
        let result = tokio::task::spawn_blocking(move || {
            let request = ev_provider::Request {
                instructions: "metrics-request-do-not-echo".into(),
                single_attempt: true,
                ..Default::default()
            };
            let provider = factory.provider(&id, "metrics-model", "high").unwrap();
            let reply = provider
                .complete(
                    &request,
                    &std::sync::atomic::AtomicBool::new(false),
                    &mut |_| {},
                )
                .unwrap();
            assert_eq!(reply.message.text, "local reply");
            let cancelled = factory.provider(&id, "metrics-model", "low").unwrap();
            assert!(matches!(
                cancelled.complete(
                    &request,
                    &std::sync::atomic::AtomicBool::new(true),
                    &mut |_| {}
                ),
                Err(ev_provider::Error::Cancelled)
            ));
        })
        .await;
        server.abort();
        let _ = server.await;
        result.unwrap();
        provider_id
    }

    #[tokio::test]
    async fn provider_metrics_route_validates_windows_and_decodes_shared_schema() {
        let (_root, app) = fixture(true);
        let provider_id = record_native_provider_metrics(&app).await;
        for (window, seconds) in [("15m", 900), ("1h", 3600)] {
            let response = request(
                app.clone(),
                "GET",
                &format!("/v1/provider-metrics?window={window}"),
                "",
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let snapshot = value(response).await;
            let encoded = snapshot.to_string();
            assert!(!encoded.contains("metrics-secret-do-not-echo"));
            assert!(!encoded.contains("metrics-request-do-not-echo"));
            assert!(!encoded.contains("local reply"));
            let metrics: ev_client::ProviderMetrics = serde_json::from_value(snapshot).unwrap();
            assert_eq!(metrics.window_seconds, seconds);
            assert_eq!(metrics.coverage, "native-provider-calls");
            let rows: Vec<_> = metrics
                .rows
                .iter()
                .filter(|row| row.provider == provider_id)
                .collect();
            assert_eq!(rows.len(), 2);
            for (effort, cancelled) in [("high", 0), ("low", 1)] {
                let row = rows.iter().find(|row| row.effort == effort).unwrap();
                assert_eq!(row.model, "metrics-model");
                assert_eq!(row.calls, 1);
                assert_eq!(row.errors, 0);
                assert_eq!(row.cancelled, cancelled);
                assert_eq!(row.in_flight, 0);
                assert_eq!(row.retries, 0);
                assert_eq!(row.p50_ms.is_some(), cancelled == 0);
                assert_eq!(row.p95_ms, None, "one sample cannot establish p95");
                assert_eq!(row.p99_ms, None, "one sample cannot establish p99");
                assert_eq!(row.successes, 1 - cancelled);
                assert!(row.latency_complete);
                assert_eq!(metrics.point_seconds, 60);
                assert_eq!(row.points.len(), usize::try_from(seconds / 60 + 1).unwrap());
                let last = row.points.last().unwrap();
                assert_eq!(last.p99_ms, row.p99_ms);
                assert_eq!(last.successes, row.successes);
                assert_eq!(last.latency_complete, row.latency_complete);
                assert_eq!(last.observed_seconds, metrics.observed_seconds);
                for pair in row.points.windows(2) {
                    let earlier = chrono::DateTime::parse_from_rfc3339(&pair[0].at).unwrap();
                    let later = chrono::DateTime::parse_from_rfc3339(&pair[1].at).unwrap();
                    assert_eq!((later - earlier).num_seconds(), 60);
                }
                assert!(
                    row.points
                        .iter()
                        .all(|point| point.observed_seconds <= seconds)
                );
            }
        }
        assert_eq!(
            request(app, "GET", "/v1/provider-metrics?window=invalid", "")
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    #[tokio::test]
    async fn a_retried_delete_still_succeeds() {
        let (_root, app) = fixture(true);
        let id = "f".repeat(32);
        let create = json!({"id":id,"general":true}).to_string();
        assert_eq!(
            request(app.clone(), "POST", "/v1/sessions", &create)
                .await
                .status(),
            StatusCode::OK
        );
        let path = format!("/v1/sessions/{id}");
        request(app.clone(), "POST", &format!("{path}/claim"), "").await;
        // an unarchived session is in the wrong state, as for archive-cleanup.
        let response = request(app.clone(), "POST", &format!("{path}/delete"), "").await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(value(response).await["code"], "conflict");
        assert_eq!(
            request(app.clone(), "POST", &format!("{path}/close"), "")
                .await
                .status(),
            StatusCode::OK
        );
        for _ in 0..2 {
            let response = request(app.clone(), "POST", &format!("{path}/delete"), "").await;
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{}",
                value(response).await
            );
        }
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn unknown_routes_and_methods_are_not_found() {
        let (_root, app) = fixture(true);
        let id = "f".repeat(32);
        let create = json!({"id":id,"general":true}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        for (method, path) in [
            ("DELETE", format!("/v1/sessions/{id}")),
            ("GET", format!("/v1/sessions/{id}/claim")),
            ("POST", format!("/v1/sessions/{id}/nothing")),
            ("GET", "/v1/voice/nothing".into()),
            ("GET", "/v1/ssh/nothing".into()),
            ("POST", "/v1/activity".into()),
        ] {
            let response = request(app.clone(), method, &path, "").await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
            assert_eq!(value(response).await["code"], "not_found");
        }
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn missing_files_and_blobs_are_not_found() {
        let (root, app) = fixture(true);
        let id = "f".repeat(32);
        let create = json!({"id":id,"cwd":root.path()}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        let path = format!("/v1/sessions/{id}");
        for route in [
            "files?path=missing".to_owned(),
            "file?path=missing".to_owned(),
            format!("blobs/{}", "0".repeat(64)),
        ] {
            let response = request(app.clone(), "GET", &format!("{path}/{route}"), "").await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{route}");
            assert_eq!(value(response).await["code"], "not_found", "{route}");
        }
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn the_blob_body_limit_is_the_sessions_blob_cap() {
        let (root, app) = fixture(true);
        let id = "f".repeat(32);
        let create = json!({"id":id,"cwd":root.path()}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        let path = format!("/v1/sessions/{id}/blobs");
        // a body at the cap reaches the session, which rejects its type.
        for (size, status) in [
            (ev_session::MAX_BLOB, StatusCode::BAD_REQUEST),
            (ev_session::MAX_BLOB + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let response = request(app.clone(), "POST", &path, &"a".repeat(size)).await;
            assert_eq!(response.status(), status, "{size}");
        }
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn a_memory_listing_without_a_scope_says_what_to_give() {
        let (_root, app) = fixture(true);
        for path in ["/v1/memory", "/v1/memory?level=session"] {
            let response = request(app.clone(), "GET", path, "").await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
            assert_eq!(
                value(response).await["error"],
                "give a session, or level project or machine",
                "{path}"
            );
        }
    }
    #[tokio::test]
    async fn explicitly_disabled_memory_refuses_snapshot_and_watch() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        std::fs::write(home.join("settings.json"), r#"{"memory":false}"#).unwrap();
        std::fs::set_permissions(
            home.join("settings.json"),
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        let config = crate::Config::new(root.path().join("state"), home, root.path().into());
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let app = crate::make_app(config, String::new(), shutdown).unwrap();
        for path in ["/v1/memory", "/v1/memory/watch"] {
            assert_eq!(
                request(app.clone(), "GET", path, "").await.status(),
                StatusCode::NOT_FOUND
            );
        }
    }
}
