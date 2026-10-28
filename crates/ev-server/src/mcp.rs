use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde_json::json;

use crate::App;
use crate::api::{ServerError, json_response};
use crate::routes::{Call, Reply};

/// The MCP configuration of the workspace `cwd` names, or of the server's.
fn config(call: &Call) -> ev_mcp::Config {
    ev_mcp::Config {
        profile_dir: call.app.config.config_dir.clone(),
        workspace: call
            .query
            .get("cwd")
            .map_or_else(|| call.app.config.cwd.clone(), std::path::PathBuf::from),
    }
}

/// A network caller learns only that MCP configuration is unavailable:
/// errors may name local paths and commands.
fn masked(app: &App, outcome: Reply) -> Reply {
    if app.trusted {
        outcome
    } else {
        outcome.map_err(|error| {
            if error.status == axum::http::StatusCode::FORBIDDEN {
                error
            } else {
                ServerError::invalid("MCP configuration unavailable on the executing machine")
            }
        })
    }
}

pub(crate) fn servers(call: &Call) -> Reply {
    masked(&call.app, list(call))
}
fn list(call: &Call) -> Reply {
    let app = &call.app;
    let config = config(call);
    let connect = call.query("connect");
    if !connect.is_empty() && connect != "1" {
        return Err(ServerError::invalid("connect must be 1"));
    }
    if connect == "1" {
        local(app)?;
    }
    let mut servers = config.usable()?;
    if !app.trusted {
        for server in &mut servers {
            server.fingerprint.clear();
        }
    }
    let mut response = json!({"servers":servers});
    if app.trusted
        && let Err(error) = config.list()
    {
        response["problem"] = json!(error.to_string());
    }
    if connect == "1" {
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = cancel.clone();
        let timer = tokio::runtime::Handle::current().spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            deadline.store(true, Ordering::Release);
        });
        let mut manager = ev_mcp::Manager::new(config, std::env::vars().collect());
        let health = manager.probe(&cancel);
        manager.close();
        timer.abort();
        response["health"] = json!(health?);
    }
    Ok(json_response(response))
}
pub(crate) fn server(call: &Call) -> Reply {
    let entry = config(call)
        .usable()?
        .into_iter()
        .find(|entry| entry.name == call.param(0))
        .ok_or_else(|| ServerError::not_found("MCP server not found"))?;
    Ok(json_response(json!({"entry":entry,"server":entry.server})))
}
pub(crate) fn mutate(call: &Call) -> Reply {
    config(call).mutate_bytes(&call.body)?;
    Ok(json_response(json!({})))
}
fn local(app: &App) -> Result<(), ServerError> {
    if app.trusted {
        Ok(())
    } else {
        Err(ServerError::forbidden(
            "manage MCP on its machine through the local Unix socket",
        ))
    }
}
