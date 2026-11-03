//! SSH routes: host aliases and connection operations.
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde_json::json;

use crate::api::json_response;
use crate::error::ServerError;
use crate::routes::{Call, Reply};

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
