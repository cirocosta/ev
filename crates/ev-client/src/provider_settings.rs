//! Machine-owned nonsecret configuration. Credentials are write-only.
use crate::{Client, Error, decode};
use serde::Serialize;

pub use ev_protocol::providers::{
    AuthSource, Config, Connection, Defaults, ProviderInfo, Snapshot,
};

impl Client {
    pub fn provider_settings(&self) -> Result<Snapshot, Error> {
        self.get_json("/v1/providers/settings")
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
        self.provider_send("PUT", "/v1/providers/settings", &Body { revision, config })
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
        self.provider_send(
            "PUT",
            "/v1/providers/defaults",
            &Body { revision, defaults },
        )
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
        self.provider_send(
            "PUT",
            &format!("/v1/providers/{id}/credentials"),
            &Body {
                revision,
                source,
                key,
            },
        )
    }
    fn provider_send<T: Serialize>(
        &self,
        method: &str,
        path: &str,
        body: &T,
    ) -> Result<Snapshot, Error> {
        decode(path, &self.exchange(method, path, body)?)
    }
}
impl crate::Transport {
    /// [`Client::provider_settings`], without blocking a thread.
    pub async fn provider_settings(&self) -> Result<Snapshot, Error> {
        self.get_json("/v1/providers/settings").await
    }

    /// [`Client::put_provider_settings`], without blocking a thread.
    pub async fn put_provider_settings(
        &self,
        revision: &str,
        config: &Config,
    ) -> Result<Snapshot, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            revision: &'a str,
            config: &'a Config,
        }
        self.send_json(
            reqwest::Method::PUT,
            "/v1/providers/settings",
            &Body { revision, config },
        )
        .await
    }

    /// [`Client::put_provider_defaults`], without blocking a thread.
    pub async fn put_provider_defaults(
        &self,
        revision: &str,
        defaults: &Defaults,
    ) -> Result<Snapshot, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            revision: &'a str,
            defaults: &'a Defaults,
        }
        self.send_json(
            reqwest::Method::PUT,
            "/v1/providers/defaults",
            &Body { revision, defaults },
        )
        .await
    }

    /// [`Client::set_provider_auth`], without blocking a thread.
    pub async fn set_provider_auth(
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
        self.send_json(
            reqwest::Method::PUT,
            &format!("/v1/providers/{id}/credentials"),
            &Body {
                revision,
                source,
                key,
            },
        )
        .await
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
        let (client, task) = crate::tests::server(vec!["{}".into(); 4]);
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
        let requests = task.join().unwrap();
        assert!(requests[0].0.starts_with("GET /v1/providers/settings "));
        assert!(requests[1].0.starts_with("PUT /v1/providers/settings "));
        assert_eq!(requests[1].1["revision"], "rev-one");
        assert!(requests[2].0.starts_with("PUT /v1/providers/defaults "));
        assert!(requests[2].1.get("config").is_none());
        assert_eq!(requests[2].1["revision"], "rev-two");
        assert!(
            requests[3]
                .0
                .starts_with("PUT /v1/providers/router/credentials ")
        );
        assert_eq!(requests[3].1["revision"], "rev-three");
        assert_eq!(requests[3].1["source"], "key");
        assert_eq!(requests[3].1["key"], "secret-fixture");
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
