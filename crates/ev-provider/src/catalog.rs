//! Dated built-in model metadata, extended by machine-local overrides.
use crate::Error;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::Duration,
};
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub context_tokens: usize,
    pub vision: Option<bool>,
    pub auto_compact_tokens: usize,
}
fn model(id: &str, context_tokens: usize, vision: Option<bool>) -> Model {
    Model {
        id: id.into(),
        context_tokens,
        vision,
        auto_compact_tokens: 0,
    }
}
pub fn builtin(adapter: &str) -> Vec<Model> {
    match adapter {
        "codex" => vec![
            model("gpt-6.1-terra", 500_000, None),
            model("gpt-6.1-sol", 500_000, None),
            model("gpt-6-luna", 272_000, None),
        ],
        "claude" => ["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"]
            .into_iter()
            .map(|id| model(id, 1_000_000, Some(true)))
            .collect(),
        "router" => {
            let mut models: Vec<_> = [
                "claude-opus-5-5",
                "claude-sonnet-5-5",
                "claude-sonnet-5",
                "claude-haiku-5-5",
                "gpt-6.1-sol",
                "deepseek-ai/DeepSeek-V4.1-Flash",
                "zai-org/GLM-5.3-Flash",
            ]
            .into_iter()
            .map(|id| model(id, 1_000_000, Some(true)))
            .collect();
            models.push(model("claude-haiku-4-5", 200_000, Some(true)));
            models.extend(
                ["gpt-5.6-luna", "gpt-6-luna", "gpt-6-sol"]
                    .into_iter()
                    .map(|id| model(id, 1_050_000, Some(true))),
            );
            models.extend(
                [
                    "deepseek-ai/DeepSeek-V4-Pro-0813",
                    "deepseek-ai/DeepSeek-V4-Flash-0731",
                    "zai-org/GLM-5.3",
                ]
                .into_iter()
                .map(|id| model(id, 1_000_000, Some(false))),
            );
            models.push(model("moonshotai/Kimi-K3", 1_048_576, Some(true)));
            models
        }
        "openrouter" => vec![
            model("z-ai/glm-5.3-flash", 1_048_576, Some(true)),
            model("z-ai/glm-5.3", 1_048_576, Some(false)),
            model("anthropic/claude-opus-5.5", 1_000_000, Some(true)),
            model("anthropic/claude-sonnet-5.5", 1_000_000, Some(true)),
            model("anthropic/claude-haiku-5.5", 1_000_000, Some(true)),
            model("openai/gpt-6.1-sol", 1_050_000, Some(true)),
            model("openai/gpt-6-luna", 1_050_000, Some(true)),
            model("google/gemini-4-argon", 1_048_576, Some(true)),
            model("deepseek/deepseek-v4.1-flash", 1_048_576, Some(true)),
            model("moonshotai/kimi-k3", 1_048_576, Some(true)),
        ],
        "typesafe" => vec![model("jev-1.14.0", 0, None)],
        _ => vec![],
    }
}
pub fn overrides_for(home: &Path, id: &str, adapter: &str) -> Vec<Model> {
    let path = home.join(if id == "codex" && adapter == "codex" {
        "models.json".into()
    } else {
        format!("models-{id}.json")
    });
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
pub fn catalog(home: &Path, id: &str, adapter: &str) -> Vec<Model> {
    let mut models = builtin(adapter);
    for incoming in overrides_for(home, id, adapter) {
        if incoming.id.is_empty() {
            continue;
        }
        if let Some(existing) = models.iter_mut().find(|m| m.id == incoming.id) {
            if incoming.context_tokens > 0 {
                existing.context_tokens = incoming.context_tokens;
            }
            if incoming.vision.is_some() {
                existing.vision = incoming.vision;
            }
            existing.auto_compact_tokens = incoming.auto_compact_tokens;
        } else {
            models.push(incoming);
        }
    }
    models
}
pub fn describe(home: &Path, id: &str, adapter: &str, model: &str) -> Model {
    let mut result = catalog(home, id, adapter)
        .into_iter()
        .find(|m| m.id == model)
        .unwrap_or_else(|| self::model(model, 128_000, None));
    if result.context_tokens == 0 {
        result.context_tokens = 128_000;
    }
    result
}
pub fn budget(home: &Path, id: &str, adapter: &str, model_id: &str) -> (usize, usize) {
    budget_with_window(home, id, adapter, model_id, 128_000)
}
pub fn budget_with_window(
    home: &Path,
    id: &str,
    adapter: &str,
    model_id: &str,
    fallback_window: usize,
) -> (usize, usize) {
    let built = builtin(adapter).into_iter().find(|m| m.id == model_id);
    let known = built.is_some();
    let mut window = built.map_or(fallback_window.max(1), |m| m.context_tokens.max(1));
    let incoming = overrides_for(home, id, adapter)
        .into_iter()
        .find(|m| m.id == model_id);
    if let Some(m) = &incoming
        && m.context_tokens > 0
    {
        window = m.context_tokens;
    }
    let ceiling = if adapter == "codex" && known {
        window.saturating_mul(90) / 100
    } else {
        window
            .saturating_sub(8192.min(window / 4))
            .saturating_mul(80)
            / 100
    };
    let requested = incoming.map_or(0, |m| m.auto_compact_tokens);
    let threshold = if requested > 0 {
        requested.min(ceiling)
    } else if adapter == "codex" && known {
        ceiling
    } else {
        0
    };
    (window, threshold)
}
/// A public model listing never sends machine credentials.
pub fn openrouter_models(
    base: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<Model>, Error> {
    if !crate::config::safe_url(base) {
        return Err(Error::Protocol("invalid model listing endpoint".into()));
    }
    let shared = crate::shared()?;
    shared.runtime.block_on(async{
        let client=&shared.client;
        let response=tokio::select!{()=crate::cancelled(cancel)=>return Err(Error::Cancelled),r=client.get(format!("{}/models",base.trim_end_matches('/'))).timeout(Duration::from_secs(10)).send()=>r?};
        if response.status().as_u16()!=200{return Err(Error::Protocol("model list request failed".into()));}
        let bytes=crate::read_response(response,32<<20,cancel).await?;
        let value:serde_json::Value=serde_json::from_slice(&bytes)?;
        let data=value["data"].as_array().ok_or_else(||Error::Protocol("model list has no data array".into()))?;
        if data.len()>4096{return Err(Error::Protocol("model list exceeds 4096 entries".into()));}
        let mut models=Vec::with_capacity(data.len());
        for item in data{
            let id=item["id"].as_str().filter(|id|!id.is_empty()&&id.len()<=512&&!id.chars().any(char::is_control)).ok_or_else(||Error::Protocol("model list contains an invalid model ID".into()))?;
            let vision=item["architecture"]["input_modalities"].as_array().is_some_and(|inputs|inputs.iter().any(|v|v=="image"));
            models.push(model(id,item["context_length"].as_u64().and_then(|v|usize::try_from(v).ok()).unwrap_or_default(),Some(vision)));
        }
        Ok(models)
    })
}

// model metadata is public, process-wide, and keyed by its captured endpoint.
static LIVE: OnceLock<Mutex<BTreeMap<String, Vec<Model>>>> = OnceLock::new();
pub fn describe_remote(
    home: &Path,
    id: &str,
    adapter: &str,
    model_id: &str,
    base: &str,
    cancel: &AtomicBool,
) -> Result<Model, Error> {
    crate::check_cancel(cancel)?;
    if builtin(adapter).iter().any(|m| m.id == model_id) {
        return Ok(describe(home, id, adapter, model_id));
    }
    let local = overrides_for(home, id, adapter)
        .into_iter()
        .find(|m| m.id == model_id);
    let overlay = |mut value: Model| {
        if let Some(local) = &local {
            if local.context_tokens > 0 {
                value.context_tokens = local.context_tokens;
            }
            if local.vision.is_some() {
                value.vision = local.vision;
            }
            value.auto_compact_tokens = local.auto_compact_tokens;
        }
        normalize(value)
    };
    let fallback = || overlay(model(model_id, 128_000, None));
    if adapter != "openrouter" {
        return Ok(fallback());
    }
    if local
        .as_ref()
        .is_some_and(|m| m.context_tokens > 0 && m.vision.is_some())
    {
        return Ok(fallback());
    }
    let cache = LIVE.get_or_init(Mutex::default);
    let cached = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(base)
        .map(|models| models.iter().find(|m| m.id == model_id).cloned());
    if let Some(cached) = cached {
        return Ok(cached.map_or_else(fallback, overlay));
    }
    let fetched = match openrouter_models(base, cancel) {
        Ok(models) => models,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => return Ok(fallback()),
    };
    let selected = fetched
        .iter()
        .find(|m| m.id == model_id)
        .cloned()
        .map_or_else(fallback, overlay);
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= 32 {
        cache.pop_first();
    }
    cache.insert(base.into(), fetched);
    Ok(selected)
}
fn normalize(mut model: Model) -> Model {
    if model.context_tokens == 0 {
        model.context_tokens = 128_000;
    }
    model
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terra_has_native_codex_context_budget() {
        let home = Path::new("/nonexistent");
        assert_eq!(
            describe(home, "codex", "codex", "gpt-6.1-terra").context_tokens,
            500_000
        );
        assert_eq!(
            budget(home, "codex", "codex", "gpt-6.1-terra"),
            (500_000, 450_000)
        );
    }
    #[test]
    fn native_compaction_limits_are_capped_by_model_window() {
        let home = std::env::temp_dir().join(format!(
            "ev-catalog-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("models.json"),br#"[{"id":"gpt-6.1-sol","context_tokens":100000,"auto_compact_tokens":99000},{"id":"custom","context_tokens":100000,"auto_compact_tokens":99000}]"#).unwrap();
        assert_eq!(
            budget(&home, "codex", "codex", "gpt-6.1-sol"),
            (100_000, 90_000)
        );
        assert_eq!(budget(&home, "codex", "codex", "custom"), (100_000, 73_446));
        std::fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn nonvision_models_are_known_without_network_access() {
        let model = describe(
            Path::new("/nonexistent"),
            "openrouter",
            "openrouter",
            "z-ai/glm-5.3",
        );
        assert_eq!(model.vision, Some(false));
        assert_eq!(model.context_tokens, 1_048_576);
    }
    #[test]
    fn custom_instances_keep_compaction_overrides_with_live_model_windows() {
        let home = std::env::temp_dir().join(format!(
            "ev-budgets-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("models-team.json"),
            br#"[{"id":"gpt-6.1-sol","context_tokens":100000,"auto_compact_tokens":25000}]"#,
        )
        .unwrap();
        std::fs::write(
            home.join("models-openrouter.json"),
            br#"[{"id":"live-custom","auto_compact_tokens":70000}]"#,
        )
        .unwrap();
        assert_eq!(
            budget(&home, "team", "codex", "gpt-6.1-sol"),
            (100_000, 25_000)
        );
        assert_eq!(
            budget_with_window(&home, "openrouter", "openrouter", "live-custom", 2_000_000),
            (2_000_000, 70000)
        );
        assert_eq!(
            describe(&home, "team", "codex", "gpt-6.1-sol").auto_compact_tokens,
            25000
        );
        std::fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    fn fixture(responses: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "http://{}/{}",
            listener.local_addr().unwrap(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        );
        let thread = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut byte = [0];
                while !bytes.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                }
                requests.push(String::from_utf8(bytes).unwrap());
                write!(socket,"HTTP/1.1 {status} fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
            requests
        });
        (base, thread)
    }
    #[test]
    fn unknown_openrouter_metadata_is_lazy_cached_per_endpoint_and_never_authenticated() {
        let response=serde_json::json!({"data":[{"id":"new-model","context_length":2_000_000,"architecture":{"input_modalities":["text"]}}]}).to_string();
        let (base, server) = fixture(vec![(200, response)]);
        let cancel = AtomicBool::new(false);
        let home = Path::new("/nonexistent");
        let known = describe_remote(
            home,
            "openrouter",
            "openrouter",
            "z-ai/glm-5.3",
            &base,
            &cancel,
        )
        .unwrap();
        assert_eq!(known.vision, Some(false));
        let metadata = describe_remote(
            home,
            "openrouter",
            "openrouter",
            "new-model",
            &base,
            &cancel,
        )
        .unwrap();
        assert_eq!(metadata.context_tokens, 2_000_000);
        assert_eq!(metadata.vision, Some(false));
        assert_eq!(
            describe_remote(
                home,
                "other-instance",
                "openrouter",
                "new-model",
                &base,
                &cancel
            )
            .unwrap()
            .context_tokens,
            2_000_000
        );
        assert_eq!(
            describe_remote(
                home,
                "openrouter",
                "openrouter",
                "not-listed",
                &base,
                &cancel
            )
            .unwrap()
            .context_tokens,
            128_000
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].to_ascii_lowercase().contains("authorization:"));
    }
    #[test]
    fn failed_model_discovery_is_retried_without_blocking_generation() {
        let response=serde_json::json!({"data":[{"id":"unknown","context_length":900_000,"architecture":{"input_modalities":["text","image"]}}]}).to_string();
        let (base, server) = fixture(vec![(503, "{}".into()), (200, response)]);
        let cancel = AtomicBool::new(false);
        let home = Path::new("/nonexistent");
        assert_eq!(
            describe_remote(home, "openrouter", "openrouter", "unknown", &base, &cancel)
                .unwrap()
                .context_tokens,
            128_000
        );
        let metadata =
            describe_remote(home, "openrouter", "openrouter", "unknown", &base, &cancel).unwrap();
        assert_eq!(metadata.context_tokens, 900_000);
        assert_eq!(metadata.vision, Some(true));
        assert_eq!(server.join().unwrap().len(), 2);
    }
    #[test]
    fn partial_overrides_overlay_live_metadata_without_hiding_unset_fields() {
        let home = std::env::temp_dir().join(format!(
            "ev-live-overlay-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("models-team.json"),br#"[{"id":"new","auto_compact_tokens":70000},{"id":"explicit","context_tokens":900000,"vision":false}]"#).unwrap();
        let (base,server)=fixture(vec![(200,serde_json::json!({"data":[{"id":"new","context_length":2_000_000,"architecture":{"input_modalities":["text","image"]}}]}).to_string())]);
        let cancel = AtomicBool::new(false);
        let metadata = describe_remote(&home, "team", "openrouter", "new", &base, &cancel).unwrap();
        assert_eq!(metadata.context_tokens, 2_000_000);
        assert_eq!(metadata.vision, Some(true));
        assert_eq!(metadata.auto_compact_tokens, 70_000);
        assert_eq!(
            budget_with_window(&home, "team", "openrouter", "new", metadata.context_tokens),
            (2_000_000, 70_000)
        );
        let explicit =
            describe_remote(&home, "team", "openrouter", "explicit", &base, &cancel).unwrap();
        assert_eq!(explicit.context_tokens, 900_000);
        assert_eq!(explicit.vision, Some(false));
        assert_eq!(server.join().unwrap().len(), 1);
        std::fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn custom_chat_instance_named_codex_uses_its_own_overrides() {
        let home = std::env::temp_dir().join(format!(
            "ev-custom-models-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("models.json"),
            br#"[{"id":"shared","context_tokens":100000}]"#,
        )
        .unwrap();
        std::fs::write(
            home.join("models-codex.json"),
            br#"[{"id":"shared","context_tokens":700000,"vision":false}]"#,
        )
        .unwrap();
        let model = describe(&home, "codex", "chat", "shared");
        assert_eq!(model.context_tokens, 700_000);
        assert_eq!(model.vision, Some(false));
        std::fs::remove_dir_all(home).unwrap();
    }
}
