//! Who a request comes from, and whether it may come at all.
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use subtle::ConstantTimeEq;

use crate::{App, error::ServerError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    TrustedUnix,
    Bearer,
    OwnerDevice,
}

/// Admits a network request. A bearer of the token and a device checked
/// within the last minute are admitted at once; only asking the Tailscale
/// daemon takes a blocking hop.
pub(crate) async fn authenticate(
    app: &App,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
) -> Result<Admission, ServerError> {
    // a page that rebinds its name to this address makes same-origin
    // requests, which carry no `Origin`; browsers still mark those.
    if headers.get("Origin").is_some_and(|h| !h.is_empty())
        || headers.contains_key("Sec-Fetch-Site")
    {
        return Err(ServerError::forbidden("browser requests are refused"));
    }
    let supplied = headers
        .get("Authorization")
        .map_or(&[][..], HeaderValue::as_bytes);
    if !app.bearer.is_empty() && bool::from(supplied.ct_eq(app.bearer.as_bytes())) {
        return Ok(Admission::Bearer);
    }
    let unauthorized =
        |message| ServerError::new(StatusCode::UNAUTHORIZED, "unauthorized", message);
    let (Some(owners), Some(remote)) = (app.admission.clone(), remote) else {
        return Err(unauthorized("missing or wrong token"));
    };
    // a device admitted a moment ago needs no hop: only asking the
    // daemon blocks.
    if !owners.admitted(remote) {
        tokio::task::spawn_blocking(move || owners.check(remote))
            .await?
            .map_err(|_| unauthorized("caller is not a device of this server's owner"))?;
    }
    Ok(Admission::OwnerDevice)
}

/// The longest name a person may go by, in bytes.
const MAX_NAME: usize = 64;

/// Who the request says it comes from: the `X-Ev-User` header, UTF-8
/// that is percent-encoded. Nothing vouches for the name; a source that
/// does will take its place here.
pub(crate) fn author(headers: &HeaderMap) -> Result<Option<ev_protocol::Author>, ServerError> {
    let Some(header) = headers.get("X-Ev-User") else {
        return Ok(None);
    };
    let name = percent_encoding::percent_decode(header.as_bytes())
        .decode_utf8()
        .ok()
        .map(|name| name.trim().to_owned())
        // one line of text that reads as a name wherever it is shown,
        // including in front of what the model reads.
        .filter(|name| {
            name.len() <= MAX_NAME && !name.chars().any(|c| c.is_control() || "[]".contains(c))
        })
        .ok_or_else(|| {
            ServerError::invalid(
                "X-Ev-User takes a percent-encoded name of at most 64 bytes, without brackets or control characters",
            )
        })?;
    Ok((!name.is_empty()).then_some(ev_protocol::Author { name }))
}
