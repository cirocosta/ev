//! Machine-owned nonsecret configuration. Credentials are write-only.
use crate::{Client, Error, HEAD_TIMEOUT, answer, decode, encode, http, optional};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub adapter: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Assignment {
    pub connection: String,
    pub model: String,
    pub effort: String,
    pub enabled: bool,
    pub budget: i64,
    pub voice: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    pub work: Assignment,
    pub background: Assignment,
    pub decisions: Assignment,
    pub realtime: Assignment,
    pub dictation: Assignment,
}
impl Defaults {
    pub fn roles(&self) -> [&Assignment; 5] {
        [
            &self.work,
            &self.background,
            &self.decisions,
            &self.realtime,
            &self.dictation,
        ]
    }
    pub fn roles_mut(&mut self) -> [&mut Assignment; 5] {
        [
            &mut self.work,
            &mut self.background,
            &mut self.decisions,
            &mut self.realtime,
            &mut self.dictation,
        ]
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub connections: Vec<Connection>,
    pub defaults: Defaults,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub adapter: String,
    pub capabilities: Vec<String>,
    pub models: Vec<String>,
    pub auth_configured: bool,
    pub auth_source: String,
    pub problem: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub capabilities: Vec<String>,
    pub auth: String,
    pub models: Vec<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub revision: String,
    pub config: Config,
    pub effective: Defaults,
    pub providers: Vec<ProviderInfo>,
    pub adapters: Vec<AdapterInfo>,
    pub overrides: Vec<String>,
    pub can_manage: bool,
    pub can_set_defaults: bool,
}
#[derive(Clone, Copy, Serialize)]
pub enum AuthSource {
    #[serde(rename = "key")]
    Key,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "logged-out")]
    LoggedOut,
}
impl Client {
    pub fn provider_settings(&self) -> Result<Option<Snapshot>, Error> {
        optional(self.get_json("/v1/provider-settings"))
    }
    pub fn put_provider_settings(
        &self,
        revision: &str,
        config: &Config,
    ) -> Result<Snapshot, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            revision: &'a str,
            config: &'a Config,
        }
        self.provider_put("/v1/provider-settings", &Body { revision, config })
    }
    pub fn put_provider_defaults(
        &self,
        revision: &str,
        defaults: &Defaults,
    ) -> Result<Snapshot, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            revision: &'a str,
            defaults: &'a Defaults,
        }
        self.provider_put("/v1/provider-defaults", &Body { revision, defaults })
    }
    pub fn set_provider_auth(
        &self,
        revision: &str,
        id: &str,
        source: AuthSource,
        key: &str,
    ) -> Result<Snapshot, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            revision: &'a str,
            source: AuthSource,
            key: &'a str,
        }
        validate_id(id)?;
        self.send(
            &format!("/v1/provider-settings/{id}/key"),
            &Body {
                revision,
                source,
                key,
            },
        )
    }
    /// Selects logged-out credentials without changing external CLI login files.
    pub fn delete_provider_auth(&self, revision: &str, id: &str) -> Result<Snapshot, Error> {
        validate_id(id)?;
        let path = format!("/v1/provider-settings/{id}/key");
        let bytes = encode(&serde_json::json!({"revision": revision}))?;
        let response = http::request(
            &self.endpoint,
            "DELETE",
            &path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                bytes: &bytes,
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        decode(&path, &answer(response, &path)?)
    }
    fn provider_put<T: Serialize>(&self, path: &str, body: &T) -> Result<Snapshot, Error> {
        let bytes = encode(body)?;
        let response = http::request(
            &self.endpoint,
            "PUT",
            path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                bytes: &bytes,
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, HEAD_TIMEOUT),
        )?;
        decode(path, &answer(response, path)?)
    }
}
fn validate_id(id: &str) -> Result<(), Error> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(Error::Invalid("Invalid connection ID".into()));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http_methods_revision_and_auth_payloads_match_contract() {
        let (client, task) = crate::general_tests::server(vec!["{}".into(); 5]);
        client.provider_settings().unwrap();
        client
            .put_provider_settings("rev-one", &Config::default())
            .unwrap();
        client
            .put_provider_defaults("rev-two", &Defaults::default())
            .unwrap();
        client
            .set_provider_auth("rev-three", "router", AuthSource::Key, "secret-fixture")
            .unwrap();
        client.delete_provider_auth("rev-four", "router").unwrap();
        let requests = task.join().unwrap();
        assert!(requests[0].0.starts_with("GET /v1/provider-settings "));
        assert!(requests[1].0.starts_with("PUT /v1/provider-settings "));
        assert_eq!(requests[1].1["revision"], "rev-one");
        assert!(requests[2].0.starts_with("PUT /v1/provider-defaults "));
        assert!(requests[2].1.get("config").is_none());
        assert_eq!(requests[2].1["revision"], "rev-two");
        assert!(
            requests[3]
                .0
                .starts_with("POST /v1/provider-settings/router/key ")
        );
        assert_eq!(requests[3].1["revision"], "rev-three");
        assert_eq!(requests[4].1["revision"], "rev-four");
        assert_eq!(requests[3].1["source"], "key");
        assert_eq!(requests[3].1["key"], "secret-fixture");
        assert!(
            requests[4]
                .0
                .starts_with("DELETE /v1/provider-settings/router/key ")
        );
    }
    #[test]
    fn auth_ids_cannot_escape_route() {
        let client = Client::new(crate::Endpoint::Tcp("127.0.0.1:1".into()), "test");
        assert!(matches!(
            client.set_provider_auth("rev", "../work", AuthSource::Auto, ""),
            Err(Error::Invalid(_))
        ));
    }
    #[test]
    fn older_discovery_defaults_are_empty() {
        let info: crate::Info = serde_json::from_str(r#"{"api":7}"#).unwrap();
        assert_eq!(info.service_providers, Vec::<ProviderInfo>::new());
        assert!(info.service_defaults.is_none());
    }
    #[test]
    fn snapshot_keeps_effective_separate_and_never_serializes_keys() {
        let s: Snapshot = serde_json::from_str(r#"{"config":{"defaults":{"work":{"model":"saved"}}},"effective":{"work":{"model":"override"}},"can_manage":false,"can_set_defaults":true}"#).unwrap();
        assert_eq!(s.config.defaults.work.model, "saved");
        assert_eq!(s.effective.work.model, "override");
        assert!(!s.can_manage && s.can_set_defaults);
        assert!(!serde_json::to_string(&s.config).unwrap().contains("key"));
    }
    #[test]
    fn auth_sources_match_wire_contract() {
        assert_eq!(
            serde_json::to_string(&AuthSource::LoggedOut).unwrap(),
            "\"logged-out\""
        );
        assert_eq!(
            serde_json::to_string(&AuthSource::Auto).unwrap(),
            "\"auto\""
        );
    }
}
