use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use axum::{http::Method, response::Response};
use serde_json::json;

use crate::{
    App,
    api::{ServerError, json_response},
};

pub(crate) fn dispatch(
    app: &App,
    method: &Method,
    path: &[&str],
    query: &HashMap<String, String>,
    body: &[u8],
) -> Result<Response, ServerError> {
    let config = ev_mcp::Config {
        profile_dir: app.config.config_dir.clone(),
        workspace: query
            .get("cwd")
            .map_or_else(|| app.config.cwd.clone(), std::path::PathBuf::from),
    };
    let outcome = (|| match (method.as_str(), path) {
        ("GET", ["v1", "mcp"]) => {
            let connect = query.get("connect").map_or("", String::as_str);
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
        ("GET", ["v1", "mcp", name]) => {
            local(app)?;
            let entry = config
                .usable()?
                .into_iter()
                .find(|entry| entry.name == *name)
                .ok_or_else(|| ServerError::not_found("MCP server not found"))?;
            Ok(json_response(json!({"entry":entry,"server":entry.server})))
        }
        ("POST", ["v1", "mcp"]) => {
            local(app)?;
            config.mutate_bytes(body)?;
            Ok(json_response(json!({})))
        }
        _ => Err(ServerError::not_found("unknown MCP route")),
    })();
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
fn local(app: &App) -> Result<(), ServerError> {
    if app.trusted {
        Ok(())
    } else {
        Err(ServerError::forbidden(
            "manage MCP on its machine through the local Unix socket",
        ))
    }
}
