//! Manual named assistant RPCs. Discover support via `Info::capabilities`.
use crate::{Client, Error, SessionInfo, Transport, decode};
use ev_protocol::assistants::{
    AssistantConfig, AssistantId, CreateAssistant, NamedAssistantId, RenameAssistant,
    SaveAssistantInstructions,
};
use reqwest::Method;
use serde::Deserialize;

const CATALOG: &str = "/v1/assistants";

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantCatalogEntry {
    pub config: AssistantConfig,
    pub current: Option<SessionInfo>,
}

/// Generate this once per create request; keep it and the exact body for retry.
pub fn new_assistant_id() -> NamedAssistantId {
    NamedAssistantId::try_from(crate::new_input_id()).expect("generated assistant ID")
}

fn checked_config(
    config: AssistantConfig,
    id: &NamedAssistantId,
) -> Result<AssistantConfig, Error> {
    if &config.id == id {
        Ok(config)
    } else {
        Err(Error::Decode(
            "answer belongs to a different assistant".into(),
        ))
    }
}

fn validate_session(info: &SessionInfo, id: &NamedAssistantId) -> Result<(), Error> {
    if info
        .assistant
        .as_ref()
        .is_some_and(|chapter| matches!(&chapter.owner, AssistantId::Named(owner) if owner == id))
        && info.incarnation.as_ref().is_some_and(|id| !id.is_empty())
    {
        Ok(())
    } else {
        Err(Error::Decode(
            "answer is not a fenced chapter of the requested assistant".into(),
        ))
    }
}

fn checked_catalog(rows: Vec<AssistantCatalogEntry>) -> Result<Vec<AssistantCatalogEntry>, Error> {
    let mut seen = std::collections::HashSet::new();
    for row in &rows {
        if !seen.insert(&row.config.id) {
            return Err(Error::Decode("duplicate named assistant in catalog".into()));
        }
        if let Some(current) = &row.current {
            validate_session(current, &row.config.id)?;
        }
    }
    Ok(rows)
}

impl Client {
    pub fn assistant_catalog(&self) -> Result<Vec<AssistantCatalogEntry>, Error> {
        checked_catalog(self.get_json(CATALOG)?)
    }

    pub fn create_assistant(&self, request: &CreateAssistant) -> Result<AssistantConfig, Error> {
        checked_config(self.send(CATALOG, request)?, &request.id)
    }

    pub fn open_assistant(&self, id: &NamedAssistantId) -> Result<SessionInfo, Error> {
        let path = format!("{CATALOG}/{id}/open");
        let info = decode(&path, &self.exchange("PUT", &path, &serde_json::json!({}))?)?;
        validate_session(&info, id)?;
        Ok(info)
    }

    pub fn rename_assistant(
        &self,
        id: &NamedAssistantId,
        request: &RenameAssistant,
    ) -> Result<AssistantConfig, Error> {
        let path = format!("{CATALOG}/{id}/name");
        checked_config(decode(&path, &self.exchange("PUT", &path, request)?)?, id)
    }

    pub fn save_assistant_instructions(
        &self,
        id: &NamedAssistantId,
        request: &SaveAssistantInstructions,
    ) -> Result<AssistantConfig, Error> {
        let path = format!("{CATALOG}/{id}/instructions");
        checked_config(decode(&path, &self.exchange("PUT", &path, request)?)?, id)
    }
}

impl Transport {
    pub async fn assistant_catalog(&self) -> Result<Vec<AssistantCatalogEntry>, Error> {
        checked_catalog(self.get_json(CATALOG).await?)
    }

    pub async fn create_assistant(
        &self,
        request: &CreateAssistant,
    ) -> Result<AssistantConfig, Error> {
        checked_config(
            self.send_json(Method::POST, CATALOG, request).await?,
            &request.id,
        )
    }

    pub async fn open_assistant(&self, id: &NamedAssistantId) -> Result<SessionInfo, Error> {
        let info = self
            .send_json(
                Method::PUT,
                &format!("{CATALOG}/{id}/open"),
                &serde_json::json!({}),
            )
            .await?;
        validate_session(&info, id)?;
        Ok(info)
    }

    pub async fn rename_assistant(
        &self,
        id: &NamedAssistantId,
        request: &RenameAssistant,
    ) -> Result<AssistantConfig, Error> {
        checked_config(
            self.send_json(Method::PUT, &format!("{CATALOG}/{id}/name"), request)
                .await?,
            id,
        )
    }

    pub async fn save_assistant_instructions(
        &self,
        id: &NamedAssistantId,
        request: &SaveAssistantInstructions,
    ) -> Result<AssistantConfig, Error> {
        checked_config(
            self.send_json(
                Method::PUT,
                &format!("{CATALOG}/{id}/instructions"),
                request,
            )
            .await?,
            id,
        )
    }
}
