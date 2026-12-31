//! Dated built-in model metadata, extended by machine-local overrides.
use crate::Error;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

// Codex catalog snapshot 29eb79e9866b3262a777fdf8195c1b9e63684c91.
const CODEX_MODELS: [(&str, bool); 5] = [
    ("gpt-6.1-sol", true),
    ("gpt-6.1-terra", true),
    ("gpt-6.2-sol", true),
    ("gpt-6.2-astra", true),
    ("gpt-6-luna", false),
];
const CODEX_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub(crate) fn codex_efforts(model: &str) -> Option<&'static [&'static str]> {
    CODEX_MODELS
        .iter()
        .any(|&(id, _)| id == model)
        .then_some(CODEX_EFFORTS)
}

pub(crate) fn codex_effort_updates(model: &str) -> bool {
    CODEX_MODELS
        .iter()
        .any(|&(id, updates)| id == model && updates)
}

pub(crate) fn model_efforts(adapter: &str) -> BTreeMap<&'static str, &'static [&'static str]> {
    if adapter == "codex" {
        CODEX_MODELS
            .into_iter()
            .map(|(id, _)| (id, CODEX_EFFORTS))
            .collect()
    } else {
        BTreeMap::new()
    }
}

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
            model("gpt-6.2-sol", 500_000, None),
            model("gpt-6.2-astra", 272_000, None),
            model("gpt-6-luna", 272_000, None),
        ],
        "claude" => ["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"]
            .into_iter()
            .map(|id| model(id, 1_000_000, Some(true)))
            .collect(),
        "router" => vec![
            model("Smart", 1_000_000, Some(true)),
            model("Fast", 1_048_576, Some(true)),
            model("Heavy", 1_000_000, Some(true)),
        ],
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
// saved model selections keep their metadata without appearing in the picker.
fn known_model(adapter: &str, id: &str) -> Option<Model> {
    builtin(adapter)
        .into_iter()
        .find(|m| m.id == id)
        .or_else(|| {
            if adapter == "codex" && id == "gpt-6.1-sol" {
                return Some(model(id, 500_000, None));
            }
            if adapter != "router" {
                return None;
            }
            let vision = match id {
                "deepseek-ai/DeepSeek-V4.1-Flash" | "zai-org/GLM-5.3-Flash" | "claude-opus-5-5" => {
                    true
                }
                "zai-org/GLM-5.3" => false,
                _ => return None,
            };
            Some(model(id, 1_000_000, Some(vision)))
        })
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct ModelOverride {
    id: String,
    context_tokens: usize,
    vision: Option<bool>,
    auto_compact_tokens: Option<usize>,
}

fn overrides_for(home: &Path, id: &str, adapter: &str) -> Vec<ModelOverride> {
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
/// A local override's set fields on top of `value`.
fn overlay(mut value: Model, local: &ModelOverride) -> Model {
    if local.context_tokens > 0 {
        value.context_tokens = local.context_tokens;
    }
    if local.vision.is_some() {
        value.vision = local.vision;
    }
    if let Some(threshold) = local.auto_compact_tokens {
        value.auto_compact_tokens = threshold;
    }
    value
}

fn codex_metadata(built: Model, overrides: impl Iterator<Item = ModelOverride>) -> Model {
    let mut value = overrides.fold(built, |value, local| overlay(value, &local));
    if codex_efforts(&value.id).is_some() {
        value.context_tokens = value.context_tokens.min(872_000);
    }
    let ceiling = value.context_tokens.saturating_mul(90) / 100;
    value.auto_compact_tokens = if value.auto_compact_tokens == 0 {
        ceiling
    } else {
        value.auto_compact_tokens.min(ceiling)
    };
    value
}

pub fn budget(home: &Path, id: &str, adapter: &str, model_id: &str) -> (usize, usize) {
    // a Claude model that the list above lacks is as large as those on it.
    let fallback = if adapter == "claude" {
        1_000_000
    } else {
        128_000
    };
    budget_with_window(home, id, adapter, model_id, fallback)
}
pub fn budget_with_window(
    home: &Path,
    id: &str,
    adapter: &str,
    model_id: &str,
    fallback_window: usize,
) -> (usize, usize) {
    let mut overrides = overrides_for(home, id, adapter)
        .into_iter()
        .filter(|model| model.id == model_id);
    let built = match known_model(adapter, model_id) {
        Some(built) if adapter == "codex" => {
            let model = codex_metadata(built, overrides);
            return (model.context_tokens, model.auto_compact_tokens);
        }
        built => built,
    };
    let incoming = overrides.next();
    let window = incoming
        .as_ref()
        .filter(|model| model.context_tokens > 0)
        .map_or_else(
            || {
                built
                    .map_or(fallback_window, |model| model.context_tokens)
                    .max(1)
            },
            |model| model.context_tokens,
        );
    let ceiling = window
        .saturating_sub(8192.min(window / 4))
        .saturating_mul(80)
        / 100;
    let threshold = incoming
        .and_then(|model| model.auto_compact_tokens)
        .unwrap_or_default()
        .min(ceiling);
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
static LIVE: OnceLock<Mutex<BTreeMap<String, Live>>> = OnceLock::new();
/// How long a fetched listing serves before it is fetched again, which is
/// also how long a newly listed model can wait: each fetch holds a turn.
const REFRESH: Duration = Duration::from_hours(1);
/// How long before another fetch after a failure, which may have cost a turn
/// its whole timeout.
const RETRY: Duration = Duration::from_secs(60);
struct Live {
    /// The last listing fetched. A failed fetch keeps it: the fallback's
    /// smaller window would compact a large model's session far too early.
    models: Vec<Model>,
    fetch_at: Instant,
}
pub fn describe_remote(
    home: &Path,
    id: &str,
    adapter: &str,
    model_id: &str,
    base: &str,
    cancel: &AtomicBool,
) -> Result<Model, Error> {
    crate::check_cancel(cancel)?;
    let mut overrides = overrides_for(home, id, adapter)
        .into_iter()
        .filter(|model| model.id == model_id);
    if let Some(built) = known_model(adapter, model_id) {
        if adapter == "codex" {
            return Ok(codex_metadata(built, overrides));
        }
        // preserve the existing threshold policy for other adapters.
        let merged = overrides.fold(built, |mut value, local| {
            value.auto_compact_tokens = 0;
            overlay(value, &local)
        });
        return Ok(normalize(merged));
    }
    let local = overrides.next();
    let localize = |value: Model| {
        normalize(match &local {
            Some(local) => overlay(value, local),
            None => value,
        })
    };
    let fallback = || localize(model(model_id, 128_000, None));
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
    let find = |models: &[Model]| models.iter().find(|m| m.id == model_id).cloned();
    let (cached, due) = crate::lock(cache)
        .get_mut(base)
        .map_or((None, true), |live| {
            let now = Instant::now();
            let due = now >= live.fetch_at;
            if due {
                // this turn fetches; others use the listing rather than fetch too.
                live.fetch_at = now + RETRY;
            }
            (find(&live.models), due)
        });
    if !due {
        return Ok(cached.map_or_else(fallback, localize));
    }
    let fetched = match openrouter_models(base, cancel) {
        Ok(models) if !models.is_empty() => Some(models),
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        _ => None,
    };
    let selected = fetched
        .as_deref()
        .map_or(cached, find)
        .map_or_else(fallback, localize);
    let now = Instant::now();
    let mut cache = crate::lock(cache);
    if cache.len() >= 32 && !cache.contains_key(base) {
        cache.pop_first();
    }
    let live = cache.entry(base.into()).or_insert_with(|| Live {
        models: Vec::new(),
        fetch_at: now,
    });
    live.fetch_at = now + if fetched.is_some() { REFRESH } else { RETRY };
    if let Some(fetched) = fetched {
        live.models = fetched;
    }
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
    fn router_tiers_have_full_context_and_legacy_models_keep_metadata() {
        let home = Path::new("/nonexistent");
        let cancel = AtomicBool::new(false);
        let tiers = builtin("router");
        assert_eq!(
            tiers.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["Smart", "Fast", "Heavy"]
        );
        for (id, window, vision) in [
            ("Smart", 1_000_000, true),
            ("Fast", 1_048_576, true),
            ("Heavy", 1_000_000, true),
            ("deepseek-ai/DeepSeek-V4.1-Flash", 1_000_000, true),
            ("zai-org/GLM-5.3", 1_000_000, false),
            ("zai-org/GLM-5.3-Flash", 1_000_000, true),
            ("claude-opus-5-5", 1_000_000, true),
        ] {
            let metadata =
                describe_remote(home, "ai-model-router", "router", id, "", &cancel).unwrap();
            assert_eq!(metadata.context_tokens, window, "{id}");
            assert_eq!(metadata.vision, Some(vision), "{id}");
            assert_eq!(
                budget(home, "ai-model-router", "router", id).0,
                window,
                "{id}"
            );
        }
    }

    #[test]
    fn known_codex_models_use_their_own_window_and_compact_natively() {
        let home = Path::new("/nonexistent");
        for (id, window) in [("gpt-6.2-sol", 500_000), ("gpt-6.2-astra", 272_000)] {
            assert_eq!(
                budget(home, "codex", "codex", id),
                (window, window * 90 / 100)
            );
        }
        assert_eq!(
            budget(home, "codex", "codex", "gpt-6.1-sol"),
            (500_000, 450_000)
        );
        assert_eq!(
            builtin("codex")
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            [
                "gpt-6.1-terra",
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6-luna"
            ]
        );
        let legacy = describe_remote(
            home,
            "codex",
            "codex",
            "gpt-6.1-sol",
            "",
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(legacy.id, "gpt-6.1-sol");
        assert_eq!(legacy.context_tokens, 500_000);
    }
    #[test]
    fn native_compaction_limits_are_capped_by_model_window() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::write(home.join("models.json"),br#"[{"id":"gpt-6.1-sol","context_tokens":100000,"auto_compact_tokens":99000},{"id":"custom","context_tokens":100000,"auto_compact_tokens":99000}]"#).unwrap();
        assert_eq!(
            budget(home, "codex", "codex", "gpt-6.1-sol"),
            (100_000, 90_000)
        );
        assert_eq!(budget(home, "codex", "codex", "custom"), (100_000, 73_446));
    }

    #[test]
    fn codex_context_overrides_respect_the_models_maximum() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let path = home.join("models.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!([
                {"id":"gpt-6.2-sol","context_tokens":1_000_000,"auto_compact_tokens":950_000},
                {"id":"gpt-6.2-astra","context_tokens":700_000},
                {"id":"custom-codex-model","context_tokens":1_000_000},
            ]))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            budget(home, "codex", "codex", "gpt-6.2-sol"),
            (872_000, 784_800)
        );
        assert_eq!(
            budget(home, "codex", "codex", "gpt-6.2-astra"),
            (700_000, 630_000)
        );
        assert_eq!(
            budget(home, "codex", "codex", "custom-codex-model"),
            (1_000_000, 0)
        );
        let model = describe_remote(
            home,
            "codex",
            "codex",
            "gpt-6.2-sol",
            "",
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(model.context_tokens, 872_000);
        assert_eq!(model.auto_compact_tokens, 784_800);
    }
    #[test]
    fn codex_budget_and_description_agree_on_duplicate_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let model_id = "gpt-6.2-astra";
        std::fs::write(
            home.join("models.json"),
            br#"[
                {"id":"gpt-6.2-astra","context_tokens":350000,"auto_compact_tokens":315000},
                {"id":"gpt-6.2-astra","context_tokens":400000}
            ]"#,
        )
        .unwrap();

        let description = describe_remote(
            home,
            "codex",
            "codex",
            model_id,
            "",
            &AtomicBool::new(false),
        )
        .unwrap();
        let budget = budget(home, "codex", "codex", model_id);
        assert_eq!(
            budget,
            (description.context_tokens, description.auto_compact_tokens)
        );
        assert_eq!(budget, (400_000, 315_000));
        std::fs::write(
            home.join("models.json"),
            br#"[
                {"id":"gpt-6.2-astra","context_tokens":400000,"auto_compact_tokens":315000},
                {"id":"gpt-6.2-astra","auto_compact_tokens":0},
                {"id":"gpt-6.2-astra","vision":true}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            super::budget(home, "codex", "codex", model_id),
            (400_000, 360_000)
        );
        let description = describe_remote(
            home,
            "codex",
            "codex",
            model_id,
            "",
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(description.auto_compact_tokens, 360_000);
        assert_eq!(description.vision, Some(true));
    }

    #[test]
    fn custom_instances_keep_compaction_overrides_with_live_model_windows() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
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
            budget(home, "team", "codex", "gpt-6.1-sol"),
            (100_000, 25_000)
        );
        assert_eq!(
            budget_with_window(home, "openrouter", "openrouter", "live-custom", 2_000_000),
            (2_000_000, 70000)
        );
        assert_eq!(
            describe_remote(
                home,
                "team",
                "codex",
                "gpt-6.1-sol",
                "",
                &AtomicBool::new(false)
            )
            .unwrap()
            .auto_compact_tokens,
            25000
        );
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
    fn describe(base: &str, id: &str, cancel: &AtomicBool) -> Result<Model, Error> {
        let home = Path::new("/nonexistent");
        describe_remote(home, "openrouter", "openrouter", id, base, cancel)
    }
    fn window(base: &str, id: &str) -> usize {
        describe(base, id, &AtomicBool::new(false))
            .unwrap()
            .context_tokens
    }
    #[test]
    fn unknown_openrouter_metadata_is_lazy_cached_per_endpoint_and_never_authenticated() {
        let response=serde_json::json!({"data":[{"id":"new-model","context_length":2_000_000,"architecture":{"input_modalities":["text"]}}]}).to_string();
        let (base, server) = fixture(vec![(200, response)]);
        let cancel = AtomicBool::new(false);
        let home = Path::new("/nonexistent");
        let known = describe(&base, "z-ai/glm-5.3", &cancel).unwrap();
        assert_eq!(known.vision, Some(false));
        let metadata = describe(&base, "new-model", &cancel).unwrap();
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
        assert_eq!(window(&base, "not-listed"), 128_000);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].to_ascii_lowercase().contains("authorization:"));
    }
    /// As if the next fetch of `base` were due.
    fn age(base: &str) {
        crate::lock(LIVE.get().unwrap())
            .get_mut(base)
            .unwrap()
            .fetch_at = Instant::now();
    }
    fn listing(models: &[(&str, usize)]) -> String {
        let data: Vec<_> = models
            .iter()
            .map(|(id, window)| serde_json::json!({"id":id,"context_length":window}))
            .collect();
        serde_json::json!({ "data": data }).to_string()
    }
    #[test]
    fn a_stale_listing_is_refreshed_and_outlives_a_failed_refresh() {
        let (base, server) = fixture(vec![
            (200, listing(&[("m", 900_000)])),
            (503, "{}".into()),
            (200, listing(&[])),
            (200, listing(&[("m", 1_000_000), ("new", 700_000)])),
        ]);
        let window = |id| window(&base, id);
        assert_eq!(window("m"), 900_000);
        assert_eq!(window("m"), 900_000);
        // a model the listing lacks waits for the next fetch.
        assert_eq!(window("new"), 128_000);
        age(&base);
        // this refresh fails, and the next turn does not try again yet.
        assert_eq!(window("m"), 900_000);
        assert_eq!(window("m"), 900_000);
        age(&base);
        // an empty listing is a failure too, not a list of no models.
        assert_eq!(window("m"), 900_000);
        age(&base);
        assert_eq!(window("m"), 1_000_000);
        assert_eq!(window("new"), 700_000);
        assert_eq!(server.join().unwrap().len(), 4);
    }
    #[test]
    fn turns_during_a_refresh_use_the_cached_listing() {
        // never answers, so the refreshing turn holds its fetch open.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let now = Instant::now();
        crate::lock(LIVE.get_or_init(Mutex::default)).insert(
            base.clone(),
            Live {
                models: vec![model("m", 900_000, None)],
                fetch_at: now,
            },
        );
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let refreshing = scope.spawn(|| describe(&base, "m", &cancel));
            let _fetch = loop {
                if let Ok(fetch) = listener.accept() {
                    break fetch;
                }
                assert!(now.elapsed() < Duration::from_secs(5), "nothing fetched");
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(window(&base, "m"), 900_000);
            assert!(listener.accept().is_err(), "a second turn fetched too");
            cancel.store(true, std::sync::atomic::Ordering::Release);
            assert!(matches!(refreshing.join().unwrap(), Err(Error::Cancelled)));
        });
    }
    #[test]
    fn failed_model_discovery_waits_before_it_is_tried_again() {
        let response=serde_json::json!({"data":[{"id":"unknown","context_length":900_000,"architecture":{"input_modalities":["text","image"]}}]}).to_string();
        let (base, server) = fixture(vec![(503, "{}".into()), (200, response)]);
        assert_eq!(window(&base, "unknown"), 128_000);
        // a turn during an outage does not wait out another timeout.
        assert_eq!(window(&base, "unknown"), 128_000);
        age(&base);
        let metadata = describe(&base, "unknown", &AtomicBool::new(false)).unwrap();
        assert_eq!(metadata.context_tokens, 900_000);
        assert_eq!(metadata.vision, Some(true));
        assert_eq!(server.join().unwrap().len(), 2);
    }
    #[test]
    fn partial_overrides_overlay_live_metadata_without_hiding_unset_fields() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::write(home.join("models-team.json"),br#"[{"id":"new","auto_compact_tokens":70000},{"id":"explicit","context_tokens":900000,"vision":false}]"#).unwrap();
        let (base,server)=fixture(vec![(200,serde_json::json!({"data":[{"id":"new","context_length":2_000_000,"architecture":{"input_modalities":["text","image"]}}]}).to_string())]);
        let cancel = AtomicBool::new(false);
        let metadata = describe_remote(home, "team", "openrouter", "new", &base, &cancel).unwrap();
        assert_eq!(metadata.context_tokens, 2_000_000);
        assert_eq!(metadata.vision, Some(true));
        assert_eq!(metadata.auto_compact_tokens, 70_000);
        assert_eq!(
            budget_with_window(home, "team", "openrouter", "new", metadata.context_tokens),
            (2_000_000, 70_000)
        );
        let explicit =
            describe_remote(home, "team", "openrouter", "explicit", &base, &cancel).unwrap();
        assert_eq!(explicit.context_tokens, 900_000);
        assert_eq!(explicit.vision, Some(false));
        assert_eq!(server.join().unwrap().len(), 1);
    }
    #[test]
    fn custom_chat_instance_named_codex_uses_its_own_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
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
        let model =
            describe_remote(home, "codex", "chat", "shared", "", &AtomicBool::new(false)).unwrap();
        assert_eq!(model.context_tokens, 700_000);
        assert_eq!(model.vision, Some(false));
    }
}
