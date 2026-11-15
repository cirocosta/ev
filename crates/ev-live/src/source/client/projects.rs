//! The catalog of work projects of a machine's server.

use std::sync::Arc;

use ev_protocol::WorkProject;

use super::Inner;
use super::notify::transport_of;
use crate::request::RequestError;

pub(super) async fn catalog(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<Vec<WorkProject>, RequestError> {
    let transport = transport_of(&inner, &machine).await?;
    transport.work_projects().await.map_err(|error| {
        RequestError::new(&match &error {
            ev_client::Error::Refused { text, .. } if !text.is_empty() => text.clone(),
            other => other.to_string(),
        })
    })
}
