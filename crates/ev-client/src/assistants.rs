//! Manual assistant RPCs. Discover support via `Info::capabilities`.
use crate::{Client, Error, SessionInfo, Transport, decode};
use ev_protocol::assistants::{
    AssistantCatalog, AssistantConfig, AssistantId, AssistantLabels, CreateAssistant,
    NamedAssistantId, RenameAssistant, SaveAssistantInstructions,
};
use reqwest::Method;
use serde::Deserialize;

const CATALOG: &str = "/v1/assistants";
const PRIMARY_LABELS: &str = "/v1/assistant/labels";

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

fn checked_catalog(
    catalog: AssistantCatalog<AssistantCatalogEntry>,
) -> Result<AssistantCatalog<AssistantCatalogEntry>, Error> {
    let mut seen = std::collections::HashSet::new();
    for row in &catalog.named {
        if !seen.insert(&row.config.id) {
            return Err(Error::Decode("duplicate named assistant in catalog".into()));
        }
        if let Some(current) = &row.current {
            validate_session(current, &row.config.id)?;
        }
    }
    Ok(catalog)
}

impl Client {
    pub fn assistant_catalog(&self) -> Result<Vec<AssistantCatalogEntry>, Error> {
        Ok(self.assistant_profiles()?.named)
    }

    pub fn assistant_profiles(&self) -> Result<AssistantCatalog<AssistantCatalogEntry>, Error> {
        checked_catalog(self.get_json(CATALOG)?)
    }

    pub fn set_primary_assistant_labels(
        &self,
        request: &AssistantLabels,
    ) -> Result<AssistantLabels, Error> {
        decode(
            PRIMARY_LABELS,
            &self.exchange("PUT", PRIMARY_LABELS, request)?,
        )
    }

    pub fn set_assistant_labels(
        &self,
        id: &NamedAssistantId,
        request: &AssistantLabels,
    ) -> Result<AssistantConfig, Error> {
        let path = format!("{CATALOG}/{id}/labels");
        checked_config(decode(&path, &self.exchange("PUT", &path, request)?)?, id)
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
        Ok(self.assistant_profiles().await?.named)
    }

    pub async fn assistant_profiles(
        &self,
    ) -> Result<AssistantCatalog<AssistantCatalogEntry>, Error> {
        checked_catalog(self.get_json(CATALOG).await?)
    }

    pub async fn set_primary_assistant_labels(
        &self,
        request: &AssistantLabels,
    ) -> Result<AssistantLabels, Error> {
        self.send_json(Method::PUT, PRIMARY_LABELS, request).await
    }

    pub async fn set_assistant_labels(
        &self,
        id: &NamedAssistantId,
        request: &AssistantLabels,
    ) -> Result<AssistantConfig, Error> {
        checked_config(
            self.send_json(Method::PUT, &format!("{CATALOG}/{id}/labels"), request)
                .await?,
            id,
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted::{ok, serve};
    use serde_json::{Value, json};

    #[tokio::test]
    async fn profiles_and_label_edits_address_the_observed_assistant() {
        let id = new_assistant_id();
        let labels = json!([{"key":"project","value":"ev"}]);
        let primary = json!({"revision":"one","labels":labels});
        let config = json!({"id":id,"name":"A","instructions":"","project":null,
            "revision":"two","labels":labels});
        let catalog = json!({"primary":primary,"named":[{"config":config,"current":null}]});
        let (client, mut seen, server) = serve(vec![
            ok(&catalog.to_string()),
            ok(&catalog.to_string()),
            ok(&primary.to_string()),
            ok(&config.to_string()),
            ok(&config.to_string()),
        ])
        .await;
        let all = client.assistant_profiles().await.unwrap();
        let observed = all.primary.unwrap();
        assert_eq!(json!(observed), primary);
        let rows = client.assistant_catalog().await.unwrap();
        assert_eq!(json!(rows[0].config), config);
        let edit = AssistantLabels {
            revision: "old".into(),
            labels: observed.labels.clone(),
        };
        let saved = client.set_primary_assistant_labels(&edit).await.unwrap();
        assert_eq!(saved, observed);
        let saved = client.set_assistant_labels(&id, &edit).await.unwrap();
        assert_eq!(saved, rows[0].config);
        assert!(matches!(
            client
                .set_assistant_labels(&new_assistant_id(), &edit)
                .await,
            Err(Error::Decode(_))
        ));
        server.await.unwrap();
        for _ in 0..2 {
            assert!(
                seen.recv()
                    .await
                    .unwrap()
                    .head
                    .starts_with("GET /v1/assistants ")
            );
        }
        for path in [PRIMARY_LABELS, &format!("/v1/assistants/{id}/labels")] {
            let request = seen.recv().await.unwrap();
            assert!(request.head.starts_with(&format!("PUT {path} ")));
            assert_eq!(
                serde_json::from_str::<Value>(&request.body).unwrap(),
                json!(edit)
            );
        }
    }
}
