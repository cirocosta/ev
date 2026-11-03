//! Who a request comes from, and whether it may come at all.
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use subtle::ConstantTimeEq;

use crate::App;
use crate::error::ServerError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    TrustedUnix,
    Bearer,
    OwnerDevice,
}

#[derive(Clone, Debug)]
pub(crate) struct AuthContext {
    pub owner_domain: ev_protocol::OwnerDomain,
    pub admission: Admission,
}

pub(crate) fn authenticate(
    app: &App,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
) -> Result<AuthContext, ServerError> {
    if headers.get("Origin").is_some_and(|h| !h.is_empty()) {
        return Err(ServerError::forbidden("browser requests are refused"));
    }
    let supplied = headers
        .get("Authorization")
        .map_or(&[][..], HeaderValue::as_bytes);
    let expected = format!("Bearer {}", app.token);
    if app.token.is_empty() || !bool::from(supplied.ct_eq(expected.as_bytes())) {
        if let (Some(admission), Some(remote)) = (&app.admission, remote) {
            admission.check(remote).map_err(|_| {
                ServerError::new(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "caller is not a device of this server's owner",
                )
            })?;
            return Ok(AuthContext {
                owner_domain: app.owner_domain.clone(),
                admission: Admission::OwnerDevice,
            });
        }
        return Err(ServerError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or wrong token",
        ));
    }
    Ok(AuthContext {
        owner_domain: app.owner_domain.clone(),
        admission: Admission::Bearer,
    })
}
