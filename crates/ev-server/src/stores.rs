use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ServerError;
use crate::routes::{Call, Reply, json_response};

pub(crate) fn list_projects(call: &Call) -> Reply {
    Ok(json_response(call.app.sessions.work_projects()?.list()?))
}
pub(crate) fn put_project(call: &Call) -> Reply {
    #[derive(Deserialize)]
    struct Put {
        definition: ev_protocol::WorkProject,
        previous: Option<ev_protocol::WorkProject>,
    }
    let value: Value = call.decode(&["definition", "previous"])?;
    if value.get("previous").is_none() {
        return Err(ServerError::invalid("provide previous project or null"));
    }
    let request: Put =
        serde_json::from_value(value).map_err(|e| ServerError::invalid(e.to_string()))?;
    if request.definition.id != call.param(0) {
        return Err(ServerError::invalid("project id must match route"));
    }
    call.app
        .sessions
        .work_projects()?
        .put(request.definition.clone(), request.previous.as_ref())?;
    crate::listing::project_names_changed(&call.app);
    Ok(json_response(request.definition))
}
pub(crate) fn remove_project(call: &Call) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Delete {
        previous: ev_protocol::WorkProject,
    }
    let request: Delete = call.json()?;
    if request.previous.id != call.param(0) {
        return Err(ServerError::invalid("project id must match route"));
    }
    call.app
        .sessions
        .work_projects()?
        .remove(&request.previous)?;
    crate::listing::project_names_changed(&call.app);
    Ok(json_response(json!({"removed":true})))
}
