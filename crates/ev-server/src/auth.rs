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
