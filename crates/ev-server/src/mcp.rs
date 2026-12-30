use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::routes::{Call, Reply, done, json_response};
use crate::{App, error::ServerError};

/// The MCP configuration of the workspace `cwd` names, or of the server's.
fn config(call: &Call) -> ev_mcp::Config {
    ev_mcp::Config {
        profile_dir: call.app.config.config_dir.clone(),
        workspace: call
            .query
            .get("cwd")
            .filter(|cwd| !cwd.is_empty())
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

/// The servers a workspace can use; a network caller sees no fingerprints.
pub(crate) fn servers(call: &Call) -> Reply {
    masked(&call.app, list(call, false))
}
/// The servers with the health of each, from connecting to them.
pub(crate) fn probe(call: &Call) -> Reply {
    list(call, true)
}
fn list(call: &Call, connect: bool) -> Reply {
    let app = &call.app;
    let config = config(call);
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
    if connect {
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = cancel.clone();
        let timer = tokio::runtime::Handle::current().spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            deadline.store(true, Ordering::Release);
        });
        let mut manager = ev_mcp::Manager::new(config, ev_provider::environment().collect());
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
pub(crate) fn add(call: &Call) -> Reply {
    config(call).add_bytes(call.param(0), &call.body)?;
    Ok(done())
}
pub(crate) fn enable(call: &Call) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Enable {
        enabled: bool,
    }
    let request: Enable = call.json()?;
    config(call).enable(call.param(0), request.enabled)?;
    Ok(done())
}
pub(crate) fn remove(call: &Call) -> Reply {
    config(call).remove(call.param(0))?;
    Ok(done())
}
/// Approves or rejects a project server's exact definition.
pub(crate) fn trust(call: &Call) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Trust {
        fingerprint: String,
        approved: bool,
    }
    let request: Trust = call.json()?;
    let decision = if request.approved {
        "approve"
    } else {
        "reject"
    };
    config(call).trust(call.param(0), &request.fingerprint, decision)?;
    Ok(done())
}
