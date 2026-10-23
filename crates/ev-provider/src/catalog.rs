//! Dated built-in model metadata, extended by machine-local overrides.
use crate::Error;
use serde::{Deserialize, Serialize};
use std::path::Path;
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
            model("gpt-6.1-sol", 500_000, None),
            model("gpt-6-luna", 272_000, None),
        ],
        "claude" => ["default", "opus", "sonnet", "fable"]
            .into_iter()
            .map(|id| model(id, 0, None))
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
pub fn overrides(home: &Path, id: &str) -> Vec<Model> {
    let path = home.join(if id == "codex" {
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
    for incoming in overrides(home, id) {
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
    let built = builtin(adapter).into_iter().find(|m| m.id == model_id);
    let known = built.is_some();
    let mut window = built.map_or(128_000, |m| m.context_tokens.max(1));
    let incoming = overrides(home, id).into_iter().find(|m| m.id == model_id);
    if let Some(m) = &incoming
        && m.context_tokens > 0
    {
        window = m.context_tokens;
    }
    let ceiling = if adapter == "codex" && known {
        window * 90 / 100
    } else {
        window.saturating_sub(8192.min(window / 4)) * 80 / 100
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
    crate::runtime()?.block_on(async{
        let client=crate::client()?;let response=tokio::select!{()=crate::cancelled(cancel)=>return Err(Error::Cancelled),r=client.get(format!("{}/models",base.trim_end_matches('/'))).send()=>r?};
        if response.status().as_u16()!=200{return Err(Error::Protocol("model list request failed".into()));}
        let mut response=response;let mut bytes=Vec::new();while let Some(chunk)=response.chunk().await?{bytes.extend_from_slice(&chunk);if bytes.len()>32<<20{return Err(Error::Protocol("model list exceeds size limit".into()));}}
        let value:serde_json::Value=serde_json::from_slice(&bytes)?;let mut models=Vec::new();if let Some(data)=value["data"].as_array(){for item in data{if let Some(id)=item["id"].as_str(){let vision=item["architecture"]["input_modalities"].as_array().is_some_and(|inputs|inputs.iter().any(|v|v=="image"));models.push(model(id,item["context_length"].as_u64().and_then(|v|usize::try_from(v).ok()).unwrap_or_default(),Some(vision)));}}}Ok(models)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
