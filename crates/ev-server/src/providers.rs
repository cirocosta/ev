//! Provider routes: the catalog, metrics, settings, and credentials.
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::App;
use crate::api::json_response;
use crate::error::ServerError;
use crate::routes::{Call, Reply};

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
fn decode_secret<T: DeserializeOwned>(body: &[u8]) -> Result<T, ServerError> {
    serde_json::from_slice(body)
        .map_err(|_| ServerError::invalid("invalid provider settings request"))
}
fn provider_snapshot(app: &App, mut snapshot: Value) -> Value {
    snapshot["can_manage"] = json!(app.trusted);
    snapshot["can_set_defaults"] = json!(true);
    snapshot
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
