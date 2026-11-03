//! Passive peer routes. They never call `Manager::get`, so reading or mailing
//! a session does not load, recover, claim, or wake it. Account authentication
//! is the boundary; native tools apply task-tree policy before calling here.
use std::collections::HashMap;

use ev_protocol::peer::{MAX_PAGE, Mail};
use serde_json::json;

use crate::api::json_response;
use crate::error::ServerError;
use crate::routes::{Call, Reply};

pub(crate) fn list(call: &Call) -> Reply {
    let (after, limit) = bounds(&call.query, 1)?;
    Ok(json_response(json!(
        call.app.sessions.peer_list(after, limit)?
    )))
}
pub(crate) fn page(call: &Call) -> Reply {
    let (after, limit) = bounds(&call.query, 0)?;
    Ok(json_response(json!(call.app.sessions.peer_page(
        call.param(0),
        after,
        limit
    )?)))
}
pub(crate) fn mail(call: &Call) -> Reply {
    let mail: Mail = call.decode(&["id", "key", "from", "to", "text", "evidence"])?;
    if mail.to.session != call.param(0) {
        return Err(ServerError::invalid(
            "mail recipient does not match the route",
        ));
    }
    Ok(json_response(json!(call.app.sessions.receive_mail(&mail)?)))
}

fn bounds(query: &HashMap<String, String>, minimum: usize) -> Result<(u64, usize), ServerError> {
    let after = query
        .get("after")
        .map_or(Ok(0), |s| s.parse::<u64>())
        .map_err(|_| ServerError::invalid("after must be a non-negative integer"))?;
    let limit = query
        .get("limit")
        .map_or(Ok(10), |s| s.parse::<usize>())
        .ok()
        .filter(|limit| (minimum..=MAX_PAGE).contains(limit))
        .ok_or_else(|| ServerError::invalid(format!("limit must be {minimum} to {MAX_PAGE}")))?;
    Ok((after, limit))
}

/// Account access matches child APIs, not cryptographic parent sender proof.
/// This separate route may load owners and resume existing followers.
pub(crate) fn coordinate(call: &Call) -> Reply {
    let request = call.decode(&["action", "child", "call", "task", "request", "member"])?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    Ok(json_response(json!(call.app.sessions.coordinate(
        call.param(0),
        request,
        &cancel
    )?)))
}
