//! The opt-in, manual named assistant catalog. Default keeps its legacy route.
use crate::ServerError;
use crate::routes::{Call, Reply, json_response};
use ev_protocol::assistants::NamedAssistantId;
use ev_session::SessionError;

fn id(call: &Call) -> Result<NamedAssistantId, ServerError> {
    NamedAssistantId::try_from(call.param(0).to_owned()).map_err(ServerError::invalid)
}

pub(crate) fn catalog(call: &Call) -> Reply {
    Ok(json_response(call.app.sessions.assistant_catalog()?))
}

pub(crate) fn create(call: &Call) -> Reply {
    Ok(json_response(
        call.app.sessions.create_assistant(&call.json()?)?,
    ))
}

pub(crate) fn open(call: &Call) -> Reply {
    let app = &call.app;
    let session = app.sessions.open_assistant(
        app.owner_domain.server_id.as_str(),
        &id(call)?,
        &call.client,
        app.environment(Vec::new()),
        || {
            app.providers
                .session_settings("", "", "")
                .map_err(|error| SessionError::invalid(error.to_string()))
        },
    )?;
    Ok(json_response(session.info()))
}

pub(crate) fn rename(call: &Call) -> Reply {
    Ok(json_response(
        call.app
            .sessions
            .rename_assistant(&id(call)?, &call.json()?)?,
    ))
}

pub(crate) fn save_instructions(call: &Call) -> Reply {
    Ok(json_response(
        call.app
            .sessions
            .save_assistant_instructions(&id(call)?, &call.json()?)?,
    ))
}
