//! Who a request comes from, and whether it may come at all.
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use subtle::ConstantTimeEq;

use crate::{App, error::ServerError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    TrustedUnix,
    Bearer,
    /// A bearer on the explicitly loopback-bound TCP listener, where an
    /// external HTTPS endpoint can terminate TLS on the same host.
    LoopbackBearer,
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
    // a same-origin read carries no `Origin`, and browsers mark it only
    // over HTTPS or to loopback; an owner's device needs more, below.
    if headers.get("Origin").is_some_and(|h| !h.is_empty())
        || headers.contains_key("Sec-Fetch-Site")
    {
        return Err(ServerError::forbidden("browser requests are refused"));
    }
    let supplied = headers
        .get("Authorization")
        .map_or(&[][..], HeaderValue::as_bytes);
    if !app.bearer.is_empty() && bool::from(supplied.ct_eq(app.bearer.as_bytes())) {
        return Ok(
            if app.admission.is_none()
                && app
                    .config
                    .listen
                    .is_some_and(|listen| listen.ip().is_loopback())
                && remote.is_some_and(|peer| peer.ip().is_loopback())
            {
                Admission::LoopbackBearer
            } else {
                Admission::Bearer
            },
        );
    }
    let unauthorized =
        |message| ServerError::new(StatusCode::UNAUTHORIZED, "unauthorized", message);
    let (Some(owners), Some(remote)) = (app.admission.clone(), remote) else {
        return Err(unauthorized("missing or wrong token"));
    };
    // check the requested name even when the device is cached.
    let mut hosts = headers.get_all("Host").iter();
    let first = hosts
        .next()
        .and_then(|host| host.to_str().ok())
        .filter(|host| !host.is_empty());
    let (Some(host), None) = (first, hosts.next()) else {
        return Err(ServerError::invalid("expected one nonempty Host header"));
    };
    if !owners.addressed(host) {
        return Err(ServerError::forbidden(
            "ask for this machine by its address or its Tailscale name, or send the server's token",
        ));
    }
    // a device admitted a moment ago needs no hop: only asking the
    // daemon blocks.
    if !owners.admitted(remote) {
        tokio::task::spawn_blocking(move || owners.check(remote))
            .await?
            .map_err(|_| unauthorized("caller is not a device of this server's owner"))?;
    }
    Ok(Admission::OwnerDevice)
}
