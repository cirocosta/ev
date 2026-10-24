//! Passive peer routes. They never call `Manager::get`, so reading or mailing
//! a session does not load, recover, claim, or wake it. Account authentication
//! is the boundary; native tools apply task-tree policy before calling here.
use std::collections::HashMap;

use axum::{http::Method, response::Response};
use ev_protocol::peer::{MAX_PAGE, Mail};
use serde_json::json;

use crate::{
    App,
    api::{ServerError, decode, json_response},
};

pub(crate) fn dispatch(
    app: &App,
    method: &Method,
    path: &[&str],
    query: &HashMap<String, String>,
    body: &[u8],
) -> Result<Response, ServerError> {
    match (method.as_str(), path) {
        ("GET", ["v1", "peers"]) => {
            let (after, limit) = page(query, 1)?;
            Ok(json_response(json!(app.sessions.peer_list(after, limit)?)))
        }
        ("GET", ["v1", "peers", id]) => {
            let (after, limit) = page(query, 0)?;
            Ok(json_response(json!(
                app.sessions.peer_page(id, after, limit)?
            )))
        }
        ("POST", ["v1", "peers", id, "mail"]) => {
            let mail: Mail = decode(body, &["id", "key", "from", "to", "text", "evidence"])?;
            if mail.to.session != *id {
                return Err(ServerError::invalid(
                    "mail recipient does not match the route",
                ));
            }
            Ok(json_response(json!(app.sessions.receive_mail(&mail)?)))
        }
        _ => Err(ServerError::not_found("unknown peer route")),
    }
}

fn page(query: &HashMap<String, String>, minimum: usize) -> Result<(u64, usize), ServerError> {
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
