//! The catalog of work projects of a machine's server.

use std::sync::Arc;

use ev_protocol::WorkProject;

use super::{Inner, transport_of};
use crate::request::{RequestError, client_error_text};

pub(super) async fn catalog(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<Vec<WorkProject>, RequestError> {
    let transport = transport_of(&inner, &machine).await?;
    transport
        .work_projects()
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}
