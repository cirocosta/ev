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
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tower::ServiceExt;

    #[tokio::test]
    async fn session_errors_preserve_http_status_and_wire_body() {
        use ev_session::{ErrorCode, SessionError};
        for (code, wire, status) in [
            (ErrorCode::Cancelled, "cancelled", 400),
            (ErrorCode::Closed, "closed", 410),
            (ErrorCode::Conflict, "conflict", 409),
            (ErrorCode::Cursor, "cursor", 409),
            (ErrorCode::Forbidden, "forbidden", 403),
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
        let path = format!("/v1/sessions/{id}/archive/workspace");
        assert_eq!(
            request(app.clone(), "DELETE", &path, "").await.status(),
            StatusCode::CONFLICT
        );
        let session = app.sessions.get(&id).unwrap();
        session.claim("original-controller").unwrap();
        app.sessions
            .archive(&id, "original-controller", true, false)
            .unwrap();
        let original = session.events();
        assert_eq!(
            request(app.clone(), "DELETE", &path, "").await.status(),
            StatusCode::OK
        );
        assert_eq!(session.events(), original);
        assert_eq!(session.info()["controller"], "original-controller");
        assert_eq!(session.info()["archive"]["keep_workspace"], true);
        assert!(std::path::Path::new(&session.cwd()).is_dir());
        drop(session);
        app.sessions.shutdown().unwrap();
        drop(app);
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let app = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        assert_eq!(
            request(app.clone(), "DELETE", &path, "").await.status(),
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
        let path = format!("/v1/sessions/{id}/project");
        let change =
            json!({"request_id":"c".repeat(32),"expected_revision":0,"project_id":project.id});
        let first = request(app.clone(), "PUT", &path, &change.to_string()).await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(value(first).await["current_revision"], 1);
        assert_eq!(
            value(request(app.clone(), "PUT", &path, &change.to_string()).await).await["revision"],
            1
        );
        let mut stale = change.clone();
        stale["request_id"] = json!("d".repeat(32));
        assert_eq!(
            request(app.clone(), "PUT", &path, &stale.to_string())
                .await
                .status(),
            StatusCode::CONFLICT
        );
        let mut unknown = change.clone();
        unknown["force"] = json!(true);
        assert_eq!(
            request(app.clone(), "PUT", &path, &unknown.to_string())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        app.sessions.get(&id).unwrap().claim("other").unwrap();
        assert_eq!(
            request(app.clone(), "PUT", &path, &change.to_string())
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
        let path = format!("/v1/projects/{id}");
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
            value(request(app.clone(), "GET", "/v1/projects", "").await).await,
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

    #[test]
    fn directory_home_is_expanded_only_by_the_server() {
        const CHILD: &str = "EV_TEST_DIRECTORY_HOME";
        if std::env::var_os(CHILD).is_none() {
            let home = tempfile::tempdir().unwrap();
            std::fs::create_dir(home.path().join("Case 雪 work")).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "api::tests::directory_home_is_expanded_only_by_the_server",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("HOME", home.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (_root, app) = fixture(true);
            for (index, path) in ["~", "~/Case 雪 work"].into_iter().enumerate() {
                let id = format!("{index:032x}");
                let body = json!({"id":id,"cwd":path}).to_string();
                for _ in 0..2 {
                    let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
                    assert_eq!(response.status(), StatusCode::OK);
                    let info = value(response).await;
                    assert_eq!(info["id"], id);
                    assert_eq!(info["cwd"], expand_home(path).unwrap());
                    assert!(info["workspace"].is_null());
                    assert!(info["volume"].is_null());
                }
            }
            // closing an unmanaged directory never turns it into previous-work output.
            for id in [format!("{:032x}", 0), format!("{:032x}", 1)] {
                let session = app.sessions.get(&id).unwrap();
                session.close("test").unwrap();
                assert!(session.info()["volume"].is_null());
            }
            let file = app.config.cwd.join("ordinary.txt");
            std::fs::write(&file, "file").unwrap();
            for (index, path) in [file, app.config.cwd.join("missing")]
                .into_iter()
                .enumerate()
            {
                let body = json!({"id":format!("{:032x}", index + 10),"cwd":path}).to_string();
                let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
                assert!(response.status().is_client_error());
            }
            app.sessions.shutdown().unwrap();
        });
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

        let stream = format!("/v1/volumes/{handle}/archive");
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

    #[tokio::test]
    async fn identity_is_shared_and_not_client_attribution() {
        let (_root, app) = fixture(true);
        let expected = serde_json::to_value(&app.owner_domain).unwrap();
        let local = value(request(app.clone(), "GET", "/v1/info", "").await).await;
        assert_eq!(local["owner_domain"], expected);
        assert!(
            local["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| !v.as_str().unwrap().contains("fs"))
        );
        assert!(routes::find(&axum::http::Method::GET, "/v1/fs/read").is_err());
        let mut network = app.clone();
        network.trusted = false;
        for token in ["secret", "rotated"] {
            network.token = std::sync::Arc::new(token.into());
            let req = Request::builder()
                .uri("/v1/info")
                .header("Authorization", format!("Bearer {token}"))
                .header("X-Ev-Client", "spoofed-owner")
                .header("X-Ev-Owner-Domain", "spoofed")
                .body(Body::empty())
                .unwrap();
            let response = crate::router(network.clone()).oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(value(response).await["owner_domain"], expected);
        }
        assert_eq!(
            request(network.clone(), "GET", "/v1/info", "")
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let mut headers = HeaderMap::new();
        headers.insert("Authorization", HeaderValue::from_static("Bearer rotated"));
        assert_eq!(
            authenticate(&network, &headers, None).unwrap().admission,
            Admission::Bearer
        );
        headers.insert("Origin", HeaderValue::from_static("https://example.test"));
        assert_eq!(
            authenticate(&network, &headers, None).unwrap_err().status,
            StatusCode::FORBIDDEN
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn identity_owner_device_uses_the_same_domain() {
        use std::io::{BufRead, Write};
        let (_root, mut app) = fixture(false);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ts.sock");
        let unix = std::os::unix::net::UnixListener::bind(&path).unwrap();
        unix.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let responses = [
                json!({"Self":{"DNSName":"self.example.","UserID":42,"TailscaleIPs":["127.0.0.1"]},"Peer":{}}),
                json!({"Node":{"DNSName":"foreign.example."},"UserProfile":{"ID":7}}),
                json!({"Node":{"DNSName":"owner.example."},"UserProfile":{"ID":42}}),
            ];
            for response in responses {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let mut stream = loop {
                    match unix.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "fake Tailscale request timeout"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    assert_ne!(
                        reader.read_line(&mut line).unwrap(),
                        0,
                        "fake Tailscale request closed before headers"
                    );
                    if line == "\r\n" {
                        break;
                    }
                }
                let body = response.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let daemon = std::sync::Arc::new(ev_remote::tailnet::Daemon::at_socket(path));
        let listener = ev_remote::discovery::Listener::bind(daemon).unwrap();
        app.admission = Some(std::sync::Arc::new(listener.admission));
        let remote = "127.0.0.2:12345".parse::<std::net::SocketAddr>().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("Authorization", HeaderValue::from_static("Bearer secret"));
        assert_eq!(
            authenticate(&app, &headers, Some(remote))
                .unwrap()
                .admission,
            Admission::Bearer
        );
        headers.insert("Authorization", HeaderValue::from_static("Bearer wrong"));
        assert!(authenticate(&app, &headers, None).is_err());
        assert!(authenticate(&app, &headers, Some(remote)).is_err());
        let context = authenticate(&app, &headers, Some(remote)).unwrap();
        assert_eq!(context.admission, Admission::OwnerDevice);
        assert_eq!(context.owner_domain, app.owner_domain);
        let mut req = Request::builder()
            .uri("/v1/info")
            .header("X-Ev-Client", "spoofed")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(remote));
        assert_eq!(
            value(crate::router(app.clone()).oneshot(req).await.unwrap()).await["owner_domain"],
            serde_json::to_value(&app.owner_domain).unwrap()
        );
        server.join().unwrap();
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
        let mut app = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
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
    /// A request from the network, with the server's token.
    async fn remote_request(app: App, method: &str, path: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Ev-Client", "test")
            .header("Authorization", "Bearer secret")
            .body(Body::empty())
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
        let response = request(local.clone(), "GET", "/v1/compute-pools?refresh=1", "").await;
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
            .uri("/v1/compute-pools")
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
    async fn coordination_identity_route_keeps_unloaded_pending_journals_passive() {
        use std::io::Write as _;
        let (root, app) = fixture(true);
        let id = "e".repeat(32);
        let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
        assert_eq!(
            request(app.clone(), "POST", "/v1/sessions", &body)
                .await
                .status(),
            StatusCode::OK
        );
        app.sessions.shutdown().unwrap();
        drop(app);
        let path = root
            .path()
            .join("state/sessions")
            .join(format!("{id}.jsonl"));
        let bytes = std::fs::read(&path).unwrap();
        let last: Value = serde_json::from_slice(
            bytes
                .split(|byte| *byte == b'\n')
                .rfind(|line| !line.is_empty())
                .unwrap(),
        )
        .unwrap();
        let event = json!({"seq":last["seq"].as_u64().unwrap()+1,"time":"2026-01-01T00:00:00Z","type":"input","input":{
            "id":"f".repeat(32),"text":"pending human input","mode":"queue",
        }});
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "{event}").unwrap();
        file.sync_all().unwrap();
        let before = std::fs::read(&path).unwrap();
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        app.trusted = true;
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/coordination"),
            r#"{"action":"identity"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let loaded = app.sessions.loaded_infos().len();
        let after = std::fs::read(&path).unwrap();
        app.sessions.shutdown().unwrap();
        assert_eq!(loaded, 0, "read-only coordination loaded a pending owner");
        assert_eq!(
            after, before,
            "read-only coordination recovered or wrote the journal"
        );
    }

    #[tokio::test]
    async fn coordination_routes_validate_requests_and_never_expose_raw_ledger_mutation() {
        let (root, app) = fixture(true);
        let id = "a".repeat(32);
        let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
        assert_eq!(
            request(app.clone(), "POST", "/v1/sessions", &body)
                .await
                .status(),
            StatusCode::OK
        );
        let path = format!("/v1/sessions/{id}/coordination");
        let identity =
            value(request(app.clone(), "POST", &path, r#"{"action":"identity"}"#).await).await;
        assert_eq!(identity["kind"], "identity");
        assert_eq!(identity["value"]["address"]["session"], id);
        let status =
            json!({"action":"status","member":{"session":id,"machine":"LOCAL"}}).to_string();
        let status = value(request(app.clone(), "POST", &path, &status).await).await;
        assert_eq!(status["kind"], "status");
        assert_eq!(status["value"]["active"], 0);
        assert_eq!(status["value"]["limit"], 50);
        for body in [
            json!({"action":"admit"}),
            json!({"action":"release"}),
            json!({"action":"identity","member":{"session":id}}),
            json!({"action":"reserve","request":{"parent":{"session":id,"machine":""},"child":{"session":ev_protocol::child_id(&id,"forged"),"machine":""},"call":"forged","max_active_subagents":1}}),
        ] {
            let response = request(app.clone(), "POST", &path, &body.to_string()).await;
            assert!(response.status().is_client_error());
        }
        let status = app
            .sessions
            .get(&id)
            .unwrap()
            .coordinate(
                ev_protocol::coordination::CoordinationRequest::Status {
                    member: ev_protocol::peer::PeerAddress {
                        session: id,
                        machine: String::new(),
                    },
                },
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        let ev_protocol::coordination::CoordinationResponse::Status(status) = status else {
            panic!()
        };
        assert_eq!(status.active, 0);
        assert_eq!(
            status.reservations,
            [] as [ev_protocol::SubagentReservation; 0]
        );
        app.sessions.shutdown().unwrap();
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
            let mut app = crate::make_app(
                config(),
                "secret".into(),
                shutdown,
                crate::identity::synthetic(),
            )
            .unwrap();
            app.trusted = true;
            let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
            let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
            assert_eq!(response.status(), StatusCode::OK);
            app.sessions.shutdown().unwrap();
        }
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(
            config(),
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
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
            serde_json::from_str(include_str!("../tests/fixtures/http-v8.json")).unwrap();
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
    #[expect(
        clippy::too_many_lines,
        reason = "exercise alias reads, committed versions, and stale saves at the HTTP boundary"
    )]
    async fn native_editor_accessible_paths_round_trip() {
        let (root, app) = fixture(true);
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("work")).unwrap();
        std::fs::write(outside.path().join("note"), "before").unwrap();
        std::fs::write(root.path().join("parent"), "before").unwrap();
        std::fs::create_dir(root.path().join("work/.git")).unwrap();
        std::fs::write(root.path().join("work/.git/fixture"), "before").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["add", "note"],
            vec![
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "baseline",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(outside.path())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        std::os::unix::fs::symlink(outside.path().join("note"), root.path().join("work/alias"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("work/linked")).unwrap();
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let response = request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"cwd":root.path().join("work")}).to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        request(app.clone(), "POST", &format!("/v1/sessions/{id}/claim"), "").await;
        let mut paths = vec![
            outside.path().join("note").to_string_lossy().into_owned(),
            "../parent".into(),
            "linked/note".into(),
            "alias".into(),
            ".git/fixture".into(),
            root.path().join("parent").to_string_lossy().into_owned(),
        ];
        if outside.path().join("NOTE").exists() {
            paths.push(outside.path().join("NOTE").to_string_lossy().into_owned());
        }
        for path in paths {
            let url = format!("/v1/sessions/{id}/file?path={path}");
            let response = request(app.clone(), "GET", &url, "").await;
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{path}: {}",
                value(response).await
            );
            let mut file = value(response).await;
            assert_eq!(file["path"], path);
            if path.to_ascii_lowercase().contains("note") || path == "alias" {
                assert_eq!(file["git_head"], "before");
            }
            let original = file.clone();
            file["content"] = json!("after");
            let response = request(
                app.clone(),
                "PUT",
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
            let saved = value(response).await;
            let current = value(request(app.clone(), "GET", &url, "").await).await;
            assert_eq!(saved["version"], current["version"]);
            assert_eq!(saved["path"], path);
            let response = request(
                app.clone(),
                "PUT",
                &format!("/v1/sessions/{id}/file"),
                &original.to_string(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::CONFLICT);
        }
        assert!(
            std::fs::symlink_metadata(root.path().join("work/alias"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::symlink_metadata(root.path().join("work/linked"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[tokio::test]
    async fn native_editor_search_only_directories_allow_file_access() {
        use std::os::unix::fs::PermissionsExt as _;
        let (root, app) = fixture(true);
        let ancestor = root.path().join("search");
        let parent = ancestor.join("parent");
        std::fs::create_dir_all(&parent).unwrap();
        let target = parent.join("note");
        std::fs::write(&target, "before").unwrap();
        let version = ev_session::file_version(&std::fs::metadata(&target).unwrap(), b"before");
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            request(
                app.clone(),
                "POST",
                "/v1/sessions",
                &json!({"id":id,"cwd":root.path()}).to_string()
            )
            .await
            .status(),
            StatusCode::OK
        );
        request(app.clone(), "POST", &format!("/v1/sessions/{id}/claim"), "").await;
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o111)).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o111)).unwrap();
        let read = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/file?path={}", target.display()),
            "",
        )
        .await;
        // macOS search descriptors can sync even an unreadable parent; Linux
        // needs a readable final parent for its directory durability barrier.
        let mode = if cfg!(target_os = "macos") {
            0o300
        } else {
            0o700
        };
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(mode)).unwrap();
        let save = request(
            app.clone(),
            "PUT",
            &format!("/v1/sessions/{id}/file"),
            &json!({"path":target,"version":version,"content":"after"}).to_string(),
        )
        .await;
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read.status(), StatusCode::OK, "{}", value(read).await);
        assert_eq!(value(read).await["content"], "before");
        assert_eq!(save.status(), StatusCode::OK, "{}", value(save).await);
        assert_eq!(std::fs::read_to_string(target).unwrap(), "after");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pod_file_http_reads_only_confined_snapshots() {
        let (root, app) = fixture(true);
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("host"), "host fixture").unwrap();
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let body = json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
        let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let result: Value =
            serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
        assert_eq!(result["type"], "result", "{result}");
        let cwd = std::path::PathBuf::from(result["result"]["cwd"].as_str().unwrap());
        std::fs::write(cwd.join("note"), "snapshot").unwrap();
        request(app.clone(), "POST", &format!("/v1/sessions/{id}/claim"), "").await;
        assert_eq!(
            request(
                app.clone(),
                "POST",
                &format!("/v1/sessions/{id}/close"),
                "{}"
            )
            .await
            .status(),
            StatusCode::OK
        );
        app.sessions.shutdown().unwrap();
        drop(app);
        // a closed local snapshot with pod metadata needs no container runtime.
        let path = root.path().join(format!("state/sessions/{id}.jsonl"));
        let text = std::fs::read_to_string(&path).unwrap();
        let mut events: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        events[0]["session"]["pod"] = json!({"provider":"docker","context":"default","pool":"default","name":format!("ev-{id}"), "image":"fixture", "cpu":"1", "memory":"1Gi", "disk":"1Gi"});
        std::fs::write(
            &path,
            events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        app.trusted = true;
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/file?path=note"),
            "",
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            value(response).await
        );
        assert_eq!(value(response).await["content"], "snapshot");
        let response = request(
            app.clone(),
            "GET",
            &format!(
                "/v1/sessions/{id}/file?path={}",
                outside.path().join("host").display()
            ),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        app.sessions.shutdown().unwrap();
    }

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
            "PUT",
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
            "PUT",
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
        let response = request(app, "GET", "/v1/server/machine", "").await;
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
            "PATCH",
            &format!("/v1/memory/facts/{}", fact.id),
            r#"{"pinned":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(value(response).await["pinned"].as_bool().unwrap());
        let response = request(app.clone(), "GET", "/v1/memory/facts?level=machine", "").await;
        let memory: ev_client::MemoryList = serde_json::from_value(value(response).await).unwrap();
        assert_eq!(memory.facts.len(), 1);
        assert_eq!(memory.facts[0].id, fact.id);
        let history = format!("/v1/memory/facts/{}/history", fact.id);
        let response = request(app.clone(), "GET", &history, "").await;
        let versions = value(response).await["versions"].clone();
        assert_eq!(versions.as_array().unwrap().len(), 2);
        // a revert returns the fact to its first version, unpinned.
        let revert = format!("/v1/memory/facts/{}/revert", fact.id);
        let to = json!({"to":versions[0]["updated"]}).to_string();
        let response = request(app.clone(), "POST", &revert, &to).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!value(response).await["pinned"].as_bool().unwrap_or(false));
        // a change cannot carry a revert, and a revert needs its time.
        let patch = format!("/v1/memory/facts/{}", fact.id);
        let response = request(app.clone(), "PATCH", &patch, &to.replace("to", "revert")).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = request(app, "POST", &revert, "{}").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn provider_credential_errors_are_private_and_remote_management_refused() {
        let (_root, app) = fixture(true);
        let response = request(
            app.clone(),
            "PUT",
            "/v1/providers/openrouter/credentials",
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
            .uri("/v1/providers/settings")
            .header("Authorization", "Bearer secret")
            .header("X-Ev-Client", "remote")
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
        let snapshot = value(request(app.clone(), "GET", "/v1/providers/settings", "").await).await;
        let body = json!({"revision":snapshot["revision"],"config":snapshot["config"]}).to_string();
        let response = request(app.clone(), "PUT", "/v1/providers/settings", &body).await;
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
            .uri("/v1/providers/defaults")
            .header("Authorization", "Bearer secret")
            .header("X-Ev-Client", "remote")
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
            &format!("/v1/sessions/{id}/inputs"),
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
        let response = request(app, "GET", "/v1/server/machine", "").await;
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
                &format!("/v1/providers/metrics?window={window}"),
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
            request(app, "GET", "/v1/providers/metrics?window=invalid", "")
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
        // an unarchived session is in the wrong state, as for archive cleanup.
        let response = request(app.clone(), "DELETE", &path, "").await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(value(response).await["code"], "conflict");
        assert_eq!(
            request(app.clone(), "POST", &format!("{path}/close"), "")
                .await
                .status(),
            StatusCode::OK
        );
        for _ in 0..2 {
            let response = request(app.clone(), "DELETE", &path, "").await;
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
    async fn unknown_routes_are_not_found_and_other_methods_not_allowed() {
        let (_root, app) = fixture(true);
        let id = "f".repeat(32);
        let create = json!({"id":id,"general":true}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        for (method, path) in [
            ("POST", format!("/v1/sessions/{id}/nothing")),
            ("GET", "/v1/voice/nothing".into()),
            ("GET", "/v1/ssh/nothing".into()),
        ] {
            let response = request(app.clone(), method, &path, "").await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
            assert_eq!(value(response).await["code"], "not_found");
        }
        for (method, path, allow) in [
            ("DELETE", format!("/v1/sessions/{id}/claim"), "POST"),
            ("GET", format!("/v1/sessions/{id}/claim"), "POST"),
            ("POST", "/v1/activity".into(), "GET"),
        ] {
            let response = request(app.clone(), method, &path, "").await;
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {path}"
            );
            assert_eq!(response.headers()["Allow"], allow, "{method} {path}");
            assert_eq!(value(response).await["code"], "invalid");
        }
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn network_callers_see_no_mcp_fingerprints_or_diagnostics() {
        let (root, app) = fixture(true);
        let servers = json!({"servers":{"local":{"transport":"stdio","command":"/bin/cat"}}});
        std::fs::write(root.path().join(".mcp.json"), servers.to_string()).unwrap();
        let cwd: String =
            url::form_urlencoded::byte_serialize(root.path().to_string_lossy().as_bytes())
                .collect();
        let path = format!("/v1/mcp-servers?cwd={cwd}");
        let local = value(request(app.clone(), "GET", &path, "").await).await;
        assert_ne!(local["servers"][0]["fingerprint"].as_str(), Some(""));
        assert!(local["servers"][0]["fingerprint"].is_string());
        let mut remote = app.clone();
        remote.trusted = false;
        let listed = value(remote_request(remote.clone(), "GET", &path).await).await;
        assert_eq!(listed["servers"][0]["name"], "local");
        assert_eq!(listed["servers"][0]["fingerprint"], "");
        let probe = format!("/v1/mcp-servers/probe?cwd={cwd}");
        let probe = remote_request(remote.clone(), "POST", &probe).await;
        assert_eq!(probe.status(), StatusCode::FORBIDDEN);
        // a missing workspace names its path to a local caller only.
        let missing = "/v1/mcp-servers?cwd=%2Fno%2Fsuch%2Fworkspace";
        let refused = remote_request(remote, "GET", missing).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            value(refused).await["error"],
            "MCP configuration unavailable on the executing machine"
        );
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn a_retried_notification_action_runs_once() {
        let (_root, app) = fixture(true);
        let session = "a".repeat(32);
        let create = json!({"id":session,"general":true}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        let slot = format!("session/{session}");
        let offer = |state: &str| ev_store::notify::Notification {
            id: slot.clone(),
            kind: "session".into(),
            state: state.into(),
            target: ev_store::notify::Target {
                session: session.clone(),
                ..ev_store::notify::Target::default()
            },
            actions: vec![ev_store::notify::Action {
                id: "retry".into(),
                label: "Retry".into(),
                effect: "retry".into(),
                text: "try again".into(),
                ..ev_store::notify::Action::default()
            }],
            ..ev_store::notify::Notification::default()
        };
        app.notifications.set(&slot, Some(offer("failed"))).unwrap();
        let key = "b".repeat(32);
        let act = |state: &str, action: &str, key: &str| {
            json!({"state":state,"action":action,"key":key}).to_string()
        };
        let route = format!("/v1/notifications/session%2F{session}/act");
        for _ in 0..2 {
            let response =
                request(app.clone(), "POST", &route, &act("failed", "retry", &key)).await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let inputs = |app: &App| {
            app.sessions
                .get(&session)
                .unwrap()
                .events()
                .iter()
                .filter(|e| e["type"] == "input")
                .map(|e| e["input"]["id"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(inputs(&app), [json!(key)]);
        let reused = request(app.clone(), "POST", &route, &act("failed", "dismiss", &key)).await;
        assert_eq!(reused.status(), StatusCode::CONFLICT);
        // the slot's next state offers the same action for something else.
        app.notifications
            .set(&slot, Some(offer("failed again")))
            .unwrap();
        let stale = request(
            app.clone(),
            "POST",
            &route,
            &act("failed", "retry", &"c".repeat(32)),
        )
        .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(inputs(&app).len(), 1);
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn goal_changes_do_one_thing_per_request() {
        let (_root, app) = fixture(true);
        let id = "d".repeat(32);
        let create = json!({"id":id,"general":true}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        let goal = format!("/v1/sessions/{id}/goal");
        for body in [r#"{"objective":"x","paused":true}"#, r#"{"paused":"yes"}"#] {
            let response = request(app.clone(), "PATCH", &goal, body).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        }
        // clearing a session with no goal changes nothing, and succeeds.
        for _ in 0..2 {
            let response = request(app.clone(), "DELETE", &goal, "").await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let session = app.sessions.get(&id).unwrap();
        assert!(!session.events().iter().any(|e| e["type"] == "goal"));
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn notifications_are_marked_and_dismissed_by_their_own_route() {
        let (_root, app) = fixture(true);
        let slot = "machine/a b";
        let notification = ev_store::notify::Notification {
            id: slot.into(),
            kind: "machine".into(),
            state: "down".into(),
            ..ev_store::notify::Notification::default()
        };
        app.notifications.set(slot, Some(notification)).unwrap();
        let path = "/v1/notifications/machine%2Fa%20b";
        let response = request(app.clone(), "PATCH", path, r#"{"read":false}"#).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = request(app.clone(), "PATCH", path, r#"{"read":true}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(app.notifications.get(slot).unwrap().unwrap().read);
        let response = request(app.clone(), "DELETE", path, "").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(app.notifications.get(slot).unwrap().is_none());
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn mcp_servers_are_added_changed_and_removed_by_name() {
        let (root, app) = fixture(true);
        let cwd: String =
            url::form_urlencoded::byte_serialize(root.path().to_string_lossy().as_bytes())
                .collect();
        let server = format!("/v1/mcp-servers/tools?cwd={cwd}");
        let add = r#"{"server":{"transport":"stdio","command":"/bin/cat"}}"#;
        let response = request(app.clone(), "PUT", &server, add).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            value(response).await
        );
        let response = request(app.clone(), "PATCH", &server, r#"{"enabled":false}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
        let shown = value(request(app.clone(), "GET", &server, "").await).await;
        assert_eq!(shown["entry"]["disabled"], true);
        let response = request(app.clone(), "DELETE", &server, "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = request(app.clone(), "GET", &server, "").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        // a duplicate key is refused, as the strict decoder always has.
        let duplicate = r#"{"file":"a.json","file":"b.json"}"#;
        let response = request(app.clone(), "PUT", &server, duplicate).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn an_action_kept_before_a_restart_finishes_on_retry() {
        let (_root, app) = fixture(true);
        let session = "e".repeat(32);
        let create = json!({"id":session,"general":true}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &create).await;
        let slot = format!("session/{session}");
        let retry = ev_store::notify::Action {
            id: "retry".into(),
            label: "Retry".into(),
            effect: "retry".into(),
            text: "try again".into(),
            ..ev_store::notify::Action::default()
        };
        let key = "f".repeat(32);
        // the server kept the action, then stopped before running it; by
        // the retry, the notification is gone.
        app.notifications
            .pend(
                &key,
                ev_store::notify::Acted {
                    id: slot.clone(),
                    state: "failed".into(),
                    action: retry,
                    session: session.clone(),
                    ..ev_store::notify::Acted::default()
                },
            )
            .unwrap();
        let route = format!("/v1/notifications/session%2F{session}/act");
        let body = json!({"state":"failed","action":"retry","key":key}).to_string();
        for _ in 0..2 {
            let response = request(app.clone(), "POST", &route, &body).await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let inputs = app
            .sessions
            .get(&session)
            .unwrap()
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count();
        assert_eq!(inputs, 1);
        assert!(app.notifications.acted(&key).unwrap().unwrap().done);
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn an_open_action_keeps_its_key() {
        let (_root, app) = fixture(true);
        let slot = "machine/m";
        let notification = ev_store::notify::Notification {
            id: slot.into(),
            kind: "machine".into(),
            state: "down".into(),
            actions: vec![ev_store::notify::Action {
                id: "open".into(),
                effect: "open".into(),
                ..ev_store::notify::Action::default()
            }],
            ..ev_store::notify::Notification::default()
        };
        app.notifications.set(slot, Some(notification)).unwrap();
        let body = json!({"state":"down","action":"open","key":"a".repeat(32)}).to_string();
        let route = "/v1/notifications/machine%2Fm/act";
        let response = request(app.clone(), "POST", route, &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(app.notifications.get(slot).unwrap().unwrap().read);
        app.notifications.set(slot, None).unwrap();
        let response = request(app.clone(), "POST", route, &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        app.sessions.shutdown().unwrap();
    }
    #[tokio::test]
    async fn the_same_proposal_decision_again_answers_the_recorded_one() {
        let (_root, app) = fixture(true);
        let response = request(
            app.clone(),
            "POST",
            "/v1/memory/facts",
            r#"{"level":"machine","text":"Run the checks before pushing"}"#,
        )
        .await;
        let fact = value(response).await["id"].as_str().unwrap().to_owned();
        let (proposal, _) = app
            .memory
            .propose(ev_store::memory::Proposal {
                kind: "forget".into(),
                fact,
                text: "Run the checks before pushing".into(),
                reason: "no longer true".into(),
                ..ev_store::memory::Proposal::default()
            })
            .unwrap();
        let path = format!("/v1/memory/proposals/{}/decision", proposal.id);
        for _ in 0..2 {
            let response = request(app.clone(), "PUT", &path, r#"{"accept":false}"#).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(value(response).await["status"], "rejected");
        }
        let response = request(app.clone(), "PUT", &path, r#"{"accept":true}"#).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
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
        for path in ["/v1/memory/facts", "/v1/memory/facts?level=session"] {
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
        let app = crate::make_app(
            config,
            String::new(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        for path in ["/v1/memory/facts", "/v1/memory/watch"] {
            assert_eq!(
                request(app.clone(), "GET", path, "").await.status(),
                StatusCode::NOT_FOUND
            );
        }
    }
}
