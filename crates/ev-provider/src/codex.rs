use crate::{
    Error, Message, Progress, Provider, Replay, Request, Response, Stats, ToolCall, Usage,
    auth::CodexAuth,
    images::{self, Budget},
    sse,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Config {
    pub model: String,
    pub effort: String,
    pub home: PathBuf,
    pub codex_home: PathBuf,
    pub version: String,
}
pub(crate) const COMPACTION_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Request bodies at least this large go out compressed with zstd: a
/// request carries the whole conversation, often hundreds of kilobytes
/// of text that compresses about fourfold.
const COMPRESS_FROM: usize = 32 << 10;
/// Cleared for the rest of the process once the endpoint refuses a
/// compressed body, which is then sent again as it is.
static COMPRESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
const COMPACTION_MAX_ATTEMPTS: usize = 3;

pub struct Codex {
    config: Config,
    runtime: &'static tokio::runtime::Runtime,
    client: reqwest::Client,
    compaction_client: reqwest::Client,
    endpoint: String,
    budget: Option<(usize, usize)>,
}
impl Codex {
    pub fn new(config: Config) -> Result<Self, Error> {
        if config.model.is_empty() {
            return Err(Error::Protocol("missing Codex model".into()));
        }
        let shared = crate::shared()?;
        Ok(Self {
            config,
            runtime: &shared.runtime,
            client: shared.client.clone(),
            compaction_client: shared.compaction.clone(),
            endpoint: "https://chatgpt.com/backend-api/codex/responses".into(),
            budget: None,
        })
    }
    #[must_use]
    pub fn with_context_budget(mut self, budget: (usize, usize)) -> Self {
        self.budget = Some(budget);
        self
    }
    /// A loopback endpoint for deterministic integration tests.
    pub fn with_test_endpoint(mut self, endpoint: &str) -> Result<Self, Error> {
        let url = url::Url::parse(endpoint)
            .map_err(|_| Error::Protocol("invalid test endpoint".into()))?;
        if !crate::config::safe_url(endpoint)
            || !url.host_str().is_some_and(|s| {
                s == "localhost" || s.parse::<std::net::IpAddr>().is_ok_and(|i| i.is_loopback())
            })
        {
            return Err(Error::Protocol(
                "test endpoint must use a loopback host".into(),
            ));
        }
        self.endpoint = endpoint.into();
        Ok(self)
    }
    #[cfg(test)]
    pub(crate) fn set_compaction_read_timeout(&mut self, timeout: Duration) {
        let _enter = self.runtime.enter();
        self.compaction_client = crate::client_builder()
            .read_timeout(timeout)
            .build()
            .unwrap();
    }
    pub fn body(&self, request: &Request) -> Result<Value, Error> {
        body(&self.config.model, &self.config.effort, request)
    }
    #[expect(
        clippy::too_many_lines,
        reason = "retry budgets, partial output and usage accounting share one loop"
    )]
    async fn execute(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
        compact: bool,
    ) -> Result<Response, Error> {
        crate::check_cancel(cancel)?;
        let mut body = self.body(request)?;
        if compact {
            body["input"]
                .as_array_mut()
                .expect("request input is an array")
                .push(json!({"type":"compaction_trigger"}));
        }
        let auth = CodexAuth {
            home: self.config.home.clone(),
            codex_home: self.config.codex_home.clone(),
        };
        let mut credentials = auth.credentials_async(false, cancel).await?;
        let mut metrics = Stats::default();
        let start = Instant::now();
        let mut refreshed = false;
        let mut usage = Usage::default();
        let max_attempts = if request.single_attempt {
            1
        } else if compact {
            COMPACTION_MAX_ATTEMPTS
        } else {
            5
        };
        let client = if compact {
            &self.compaction_client
        } else {
            &self.client
        };
        let json = serde_json::to_vec(&body)?;
        let compressed = if json.len() >= COMPRESS_FROM {
            Some(zstd::bulk::compress(&json, 3).map_err(Error::Io)?)
        } else {
            None
        };
        for attempt in 1..=max_attempts {
            let mut state = Stream::new(&self.config.model, progress, start, compact);
            let request = |zstd: bool| {
                let send = client
                    .post(&self.endpoint)
                    .bearer_auth(&credentials.token)
                    .header("Accept", "text/event-stream")
                    .header("Content-Type", "application/json")
                    .header(
                        "User-Agent",
                        format!("cirocosta/ev/{}", self.config.version),
                    )
                    .header("OpenAI-Beta", "responses=experimental")
                    .header("originator", "ev")
                    .header("chatgpt-account-id", &credentials.account)
                    .header("session-id", &request.session);
                let send = if compact {
                    send.header("x-codex-beta-features", "remote_compaction_v2")
                } else {
                    send
                };
                match &compressed {
                    Some(compressed) if zstd => send
                        .header("Content-Encoding", "zstd")
                        .body(compressed.clone()),
                    _ => send.body(json.clone()),
                }
            };
            let result=async {
                let zstd = compressed.is_some() && COMPRESS.load(std::sync::atomic::Ordering::Relaxed);
                let mut response=tokio::select!{()=crate::cancelled(cancel)=>return Err(Error::Cancelled),r=request(zstd).send()=>r?};
                if zstd && matches!(response.status().as_u16(), 400 | 415) {
                    // an endpoint that cannot read the encoding reads the body as it is.
                    COMPRESS.store(false, std::sync::atomic::Ordering::Relaxed);
                    response=tokio::select!{()=crate::cancelled(cancel)=>return Err(Error::Cancelled),r=request(false).send()=>r?};
                }
                let status=response.status().as_u16();
                if status!=200 {
                    let delay=response.headers().get("Retry-After").and_then(|s|s.to_str().ok()).and_then(|s|s.parse::<u64>().ok()).map(|n|Duration::from_secs(n.min(10)));
                    let bytes=crate::read_response(response,64<<10,cancel).await?;
                    let value=serde_json::from_slice(&bytes[..bytes.len().min(64<<10)]).unwrap_or(Value::Null);
                    return Err(crate::fault(status,&value,delay));
                }
                if response.headers().get("Content-Type").and_then(|v|v.to_str().ok()).is_some_and(|v|!v.starts_with("text/event-stream")){return Err(Error::Protocol("Codex did not return an event stream".into()));}
                sse::read(response,cancel,|data|state.consume(data)).await?;
                state.response()
            }.await;
            match result {
                Ok(mut response) => {
                    usage.add(response.usage);
                    response.usage = usage;
                    metrics.first_output = response.stats.first_output;
                    response.stats = metrics;
                    return Ok(response);
                }
                Err(error) => {
                    usage.add(state.usage);
                    // compaction has no externally emitted work; discard partial checkpoints.
                    if state.observed && !compact {
                        let error = if matches!(error.cause(), Error::ContextLimit(_)) {
                            Error::Protocol(format!(
                                "Codex completion failed after output: {error}"
                            ))
                        } else {
                            error
                        };
                        return Err(error.with_usage(usage));
                    }
                    let error = if compact && matches!(error.cause(), Error::Transport(_)) {
                        Error::Transport(format!("Codex compaction: {error}"))
                    } else {
                        error
                    };
                    let unauthorized = matches!(&error, Error::Provider { status: 401, .. });
                    if unauthorized && !refreshed {
                        credentials = auth
                            .credentials_async(true, cancel)
                            .await
                            .map_err(|error| error.with_usage(usage))?;
                        refreshed = true;
                        if attempt == max_attempts {
                            return Err(Error::Credentials(
                                "Codex credentials refreshed; retry the request".into(),
                            )
                            .with_usage(usage));
                        }
                        metrics.retries += 1;
                        continue;
                    }
                    if attempt == max_attempts {
                        return Err(error.with_usage(usage));
                    }
                    let Some(delay) = crate::retry_delay(attempt, &error) else {
                        return Err(error.with_usage(usage));
                    };
                    metrics.retry_wait += crate::wait_retry(delay, cancel)
                        .await
                        .map_err(|error| error.with_usage(usage))?;
                    metrics.retries += 1;
                }
            }
        }
        Err(Error::Protocol("Codex retry budget exhausted".into()))
    }
}
impl Provider for Codex {
    fn model(&self) -> &str {
        &self.config.model
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        self.runtime
            .block_on(self.execute(request, cancel, progress, false))
    }
    fn compact(&self, request: &Request, cancel: &AtomicBool) -> Result<Response, Error> {
        self.runtime
            .block_on(self.execute(request, cancel, &mut |_| {}, true))
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        self.budget.or_else(|| {
            Some(crate::catalog::budget(
                &self.config.home,
                "codex",
                "codex",
                &self.config.model,
            ))
        })
    }
    fn replay_size(&self, message: &Message) -> usize {
        message
            .replay
            .as_ref()
            .filter(|r| {
                r.model == self.config.model && ["", "codex"].contains(&r.provider.as_str())
            })
            .map_or(0, |r| {
                r.items
                    .iter()
                    .filter(|i| {
                        matches!(
                            i["type"].as_str(),
                            Some("compaction" | "compaction_summary")
                        )
                    })
                    .map(|i| i.to_string().len())
                    .sum()
            })
    }
}
fn body(model: &str, effort: &str, request: &Request) -> Result<Value, Error> {
    let output_limit = request.output_limit()?;
    let mut input = Vec::new();
    let mut images = Budget::new(request);
    for message in images::messages(request) {
        let replay = message.replay.as_ref().filter(|r| {
            r.model == model && ["", "codex", "codex-output"].contains(&r.provider.as_str())
        });
        let full =
            replay.is_some_and(|r| r.provider == "codex-output" && message.role == "assistant");
        if let Some(replay) = replay {
            for raw in &replay.items {
                let mut raw = raw.clone();
                if full
                    && raw["type"] == "function_call"
                    && raw.get("arguments").is_none()
                    && let Some(call) = message
                        .tool_calls
                        .iter()
                        .find(|c| raw["call_id"].as_str() == Some(c.id.as_str()))
                {
                    raw["arguments"] = Value::String(serde_json::to_string(&call.arguments)?);
                }
                input.push(raw);
            }
        }
        if full {
            continue;
        }
        if message.role == "tool" {
            input.push(json!({"type":"function_call_output","call_id":message.tool_call_id,"output":message.text}));
            continue;
        }
        let content = images.parts(&message, false, None, model);
        if !content.is_empty() {
            let mut value = json!({"type":"message","role":message.role,"content":content});
            if !message.phase.is_empty() {
                value["phase"] = json!(message.phase);
            }
            input.push(value);
        }
        for call in &message.tool_calls {
            input.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":serde_json::to_string(&call.arguments)?}));
        }
    }
    let tools:Vec<_>=request.tools.iter().map(|t|json!({"type":"function","name":t.name,"description":t.description,"parameters":t.parameters,"strict":false})).collect();
    let mut body = json!({"model":model,"prompt_cache_key":if request.cache_key.is_empty(){&request.session}else{&request.cache_key},"instructions":if request.instructions.is_empty(){"You are a helpful coding assistant."}else{&request.instructions},"input":input,"tools":tools,"store":false,"stream":true,"parallel_tool_calls":true,"include":["reasoning.encrypted_content"]});
    if !effort.is_empty() && effort != "auto" {
        body["reasoning"] = json!({"effort":effort,"summary":"auto"});
    }
    if let Some(limit) = output_limit {
        body["max_output_tokens"] = json!(limit);
    }
    Ok(body)
}
struct Item {
    value: Value,
    complete: bool,
    arguments: String,
}
#[allow(clippy::struct_excessive_bools)] // independent protocol bookkeeping, output and mode flags.
struct Stream<'a> {
    model: &'a str,
    progress: &'a mut dyn FnMut(Progress),
    items: BTreeMap<usize, Item>,
    text: String,
    usage: Usage,
    observed: bool,
    complete: bool,
    thinking: bool,
    start: Instant,
    first: Option<Duration>,
    compact: bool,
}
impl<'a> Stream<'a> {
    fn new(
        model: &'a str,
        progress: &'a mut dyn FnMut(Progress),
        start: Instant,
        compact: bool,
    ) -> Self {
        Self {
            model,
            progress,
            items: BTreeMap::new(),
            text: String::new(),
            usage: Usage::default(),
            observed: false,
            complete: false,
            thinking: false,
            start,
            first: None,
            compact,
        }
    }
    fn thinking(&mut self) {
        if !self.thinking {
            self.thinking = true;
            (self.progress)(Progress::Thinking);
        }
    }
    fn item(&mut self, index: usize, value: Value, complete: bool) -> Result<(), Error> {
        if index >= 256 {
            return Err(Error::Protocol("Codex output index exceeds limit".into()));
        }
        if !value.is_object() {
            return Err(Error::Protocol("invalid Codex output item".into()));
        }
        let arguments = value["arguments"].as_str().unwrap_or_default().to_owned();
        if arguments.len() > 4 << 20 {
            return Err(Error::Protocol(
                "function arguments exceed byte limit".into(),
            ));
        }
        self.items.insert(
            index,
            Item {
                value,
                complete,
                arguments,
            },
        );
        Ok(())
    }
    fn consume(&mut self, data: &[u8]) -> Result<bool, Error> {
        let value: Value = serde_json::from_slice(data)?;
        let kind = value["type"]
            .as_str()
            .ok_or_else(|| Error::Protocol("missing Codex event type".into()))?;
        if ![
            "response.created",
            "response.queued",
            "response.in_progress",
            "response.failed",
            "error",
        ]
        .contains(&kind)
        {
            self.observed = true;
            if self.first.is_none() {
                self.first = Some(self.start.elapsed());
            }
        }
        match kind {
            "response.output_text.delta" | "response.refusal.delta" => {
                let delta = value["delta"].as_str().unwrap_or_default();
                self.text.push_str(delta);
                if !self.compact {
                    (self.progress)(Progress::Text(delta.into()));
                }
            }
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                self.thinking();
            }
            "response.output_item.added" | "response.output_item.done" => {
                let index = value["output_index"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| Error::Protocol("missing Codex output index".into()))?;
                if kind == "response.output_item.added" && value["item"]["type"] == "reasoning" {
                    self.thinking();
                }
                self.item(
                    index,
                    value["item"].clone(),
                    kind == "response.output_item.done",
                )?;
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                self.record_arguments(&value, kind)?;
            }
            "response.completed" => {
                self.usage = usage(&value["response"]["usage"]);
                if let Some(output) = value["response"].get("output") {
                    self.items.clear();
                    self.text.clear();
                    if !output.is_null() {
                        for (index, item) in output
                            .as_array()
                            .ok_or_else(|| Error::Protocol("invalid Codex terminal output".into()))?
                            .iter()
                            .enumerate()
                        {
                            self.item(index, item.clone(), true)?;
                        }
                    }
                }
                self.complete = true;
                return Ok(true);
            }
            "response.failed" | "response.incomplete" | "error" => {
                self.usage = usage(&value["response"]["usage"]);
                let fault = if value["response"]["error"].is_null() {
                    &value
                } else {
                    &value["response"]["error"]
                };
                if kind == "response.incomplete" {
                    return Err(Error::Protocol(format!(
                        "Codex response incomplete: {}",
                        value["response"]["incomplete_details"]["reason"]
                    )));
                }
                return Err(crate::fault(0, fault, None));
            }
            _ => {}
        }
        Ok(false)
    }
    fn record_arguments(&mut self, value: &Value, kind: &str) -> Result<(), Error> {
        let index = value["output_index"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::Protocol("missing Codex output index".into()))?;
        let item = self
            .items
            .get_mut(&index)
            .filter(|i| i.value["type"] == "function_call")
            .ok_or_else(|| Error::Protocol("function arguments have no preceding call".into()))?;
        if kind == "response.function_call_arguments.done" {
            item.arguments = value["arguments"].as_str().unwrap_or_default().into();
        } else {
            item.arguments
                .push_str(value["delta"].as_str().unwrap_or_default());
        }
        if item.arguments.len() > 4 << 20 {
            return Err(Error::Protocol(
                "function arguments exceed byte limit".into(),
            ));
        }
        Ok(())
    }
    fn compaction_response(&self) -> Result<Response, Error> {
        let mut checkpoint = None;
        for item in self.items.values() {
            match item.value["type"].as_str() {
                Some("message" | "reasoning") => {}
                Some("compaction" | "compaction_summary") => {
                    if checkpoint.is_some()
                        || item.value["encrypted_content"]
                            .as_str()
                            .is_none_or(|v| v.trim().is_empty())
                    {
                        return Err(Error::Protocol(
                            "Codex compaction requires exactly one valid encrypted checkpoint"
                                .into(),
                        ));
                    }
                    checkpoint = Some(item.value.clone());
                }
                _ => {
                    return Err(Error::Protocol(
                        "Codex compaction returned unexpected output item".into(),
                    ));
                }
            }
        }
        let checkpoint = checkpoint.ok_or_else(|| {
            Error::Protocol("Codex compaction requires exactly one completed checkpoint".into())
        })?;
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                replay: Some(Replay {
                    provider: "codex".into(),
                    model: self.model.into(),
                    items: vec![checkpoint],
                }),
                ..Message::default()
            },
            usage: self.usage,
            stats: Stats::default(),
        })
    }
    fn response(&self) -> Result<Response, Error> {
        if !self.complete {
            return Err(Error::Protocol(
                "Codex stream has no terminal response".into(),
            ));
        }
        if self.compact {
            return self.compaction_response();
        }
        let mut message = Message {
            role: "assistant".into(),
            text: self.text.clone(),
            ..Message::default()
        };
        let mut text = String::new();
        let mut completed_message = false;
        let mut full = !self.items.is_empty();
        for item in self.items.values() {
            full &= item.complete;
            match item.value["type"].as_str() {
                Some("message") => {
                    message.phase = item.value["phase"].as_str().unwrap_or_default().into();
                    completed_message |= item.complete;
                    if let Some(parts) = item.value["content"].as_array() {
                        for part in parts {
                            text.push_str(part["text"].as_str().unwrap_or_default());
                            text.push_str(part["refusal"].as_str().unwrap_or_default());
                        }
                    }
                }
                Some("function_call") => {
                    let arguments = serde_json::from_str(&item.arguments).map_err(|_| {
                        Error::Protocol("Codex function arguments are invalid JSON".into())
                    })?;
                    message.tool_calls.push(ToolCall {
                        id: item.value["call_id"].as_str().unwrap_or_default().into(),
                        name: item.value["name"].as_str().unwrap_or_default().into(),
                        arguments,
                    });
                }
                _ => {}
            }
        }
        if completed_message {
            message.text = text;
        }
        full &= completed_message || message.text.is_empty();
        let mut replay = Vec::new();
        for item in self.items.values() {
            if item.complete && (full || item.value["type"] == "reasoning") {
                let mut value = item.value.clone();
                if full && value["type"] == "function_call" {
                    value
                        .as_object_mut()
                        .expect("validated object")
                        .remove("arguments");
                }
                replay.push(value);
            }
        }
        if !replay.is_empty() {
            message.replay = Some(Replay {
                provider: if full { "codex-output" } else { "codex" }.into(),
                model: self.model.into(),
                items: replay,
            });
        }
        Ok(Response {
            message,
            usage: self.usage,
            stats: Stats {
                first_output: self.first.unwrap_or_default(),
                ..Stats::default()
            },
        })
    }
}
fn usage(value: &Value) -> Usage {
    Usage {
        input_tokens: value["input_tokens"].as_i64().unwrap_or_default(),
        output_tokens: value["output_tokens"].as_i64().unwrap_or_default(),
        cached_input_tokens: value["input_tokens_details"]["cached_tokens"]
            .as_i64()
            .unwrap_or_default(),
        reasoning_tokens: value["output_tokens_details"]["reasoning_tokens"]
            .as_i64()
            .unwrap_or_default(),
        cost_usd: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(events: Vec<Value>, compact: bool) -> Result<Response, Error> {
        let mut progress = |_| {};
        let mut stream = Stream::new("test-model", &mut progress, Instant::now(), compact);
        for event in events {
            stream.consume(&serde_json::to_vec(&event)?)?;
        }
        stream.response()
    }
    #[test]
    fn explicit_empty_and_null_terminal_output_discard_streamed_work() {
        for terminal in [Value::Null, json!([])] {
            let response=run(vec![json!({"type":"response.output_text.delta","delta":"discard"}),json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"old","name":"shell","arguments":"{}"}}),json!({"type":"response.completed","response":{"output":terminal}})],false).unwrap();
            assert_eq!(response.message.text, "");
            assert_eq!(
                response.message.tool_calls,
                [] as [ev_protocol::model::ToolCall; 0]
            );
            assert!(response.message.replay.is_none());
        }
    }
    #[test]
    fn absent_terminal_output_preserves_delta_only_text() {
        let response = run(
            vec![
                json!({"type":"response.output_text.delta","delta":"kept"}),
                json!({"type":"response.completed","response":{}}),
            ],
            false,
        )
        .unwrap();
        assert_eq!(response.message.text, "kept");
    }
    #[test]
    fn ordered_full_replay_replaces_generic_projection_and_restores_arguments() {
        let output = json!([{"type":"reasoning","id":"r","encrypted_content":"opaque"},{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"searching"}]},{"type":"function_call","call_id":"c","name":"read","arguments":"{\"path\":\"a\"}"},{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"done"}]}]);
        let response = run(
            vec![json!({"type":"response.completed","response":{"output":output}})],
            false,
        )
        .unwrap();
        assert_eq!(response.message.phase, "final_answer");
        assert_eq!(response.message.text, "searchingdone");
        assert_eq!(
            response.message.replay.as_ref().unwrap().provider,
            "codex-output"
        );
        assert!(
            response.message.replay.as_ref().unwrap().items[2]
                .get("arguments")
                .is_none()
        );
        let request = Request {
            messages: vec![response.message],
            ..Request::default()
        };
        let wire = body("test-model", "high", &request).unwrap();
        assert_eq!(wire["input"].as_array().unwrap().len(), 4);
        assert_eq!(wire["input"][2]["arguments"], "{\"path\":\"a\"}");
        assert_eq!(wire["input"][3]["phase"], "final_answer");
    }
    #[test]
    fn legacy_replay_supplements_and_cross_model_replay_falls_back() {
        let message = Message {
            role: "assistant".into(),
            text: "plain".into(),
            replay: Some(Replay {
                provider: "codex".into(),
                model: "a".into(),
                items: vec![json!({"type":"reasoning","encrypted_content":"opaque"})],
            }),
            ..Message::default()
        };
        let request = Request {
            messages: vec![message],
            ..Request::default()
        };
        let same = body("a", "", &request).unwrap();
        assert_eq!(same["input"].as_array().unwrap().len(), 2);
        let other = body("b", "", &request).unwrap();
        assert_eq!(other["input"].as_array().unwrap().len(), 1);
        assert_eq!(other["input"][0]["content"][0]["text"], "plain");
    }
    #[test]
    fn completed_message_text_overrides_streamed_delta() {
        let response=run(vec![json!({"type":"response.output_text.delta","delta":"wrong"}),json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"right"}]}}),json!({"type":"response.completed","response":{}})],false).unwrap();
        assert_eq!(response.message.text, "right");
    }
    #[test]
    fn tool_arguments_need_preceding_call() {
        assert!(run(vec![json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{}"})],false).is_err());
    }
    #[test]
    fn function_argument_fragments_are_reconstructed() {
        let response=run(vec![json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"c","name":"read"}}),json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":"}),json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"\"a\"}"}),json!({"type":"response.completed","response":{}})],false).unwrap();
        assert_eq!(
            response.message.tool_calls[0].arguments,
            json!({"path":"a"})
        );
    }
    #[test]
    fn compaction_requires_one_checkpoint_and_rejects_tool_work() {
        for output in [
            json!([]),
            json!([{"type":"compaction","encrypted_content":""}]),
            json!([{"type":"compaction","encrypted_content":"a"},{"type":"compaction","encrypted_content":"b"}]),
            json!([{"type":"function_call","name":"shell","arguments":"{}"}]),
        ] {
            assert!(
                run(
                    vec![json!({"type":"response.completed","response":{"output":output}})],
                    true
                )
                .is_err()
            );
        }
        let response=run(vec![json!({"type":"response.completed","response":{"output":[{"type":"compaction_summary","encrypted_content":"checkpoint","unknown":"retained"}]}})],true).unwrap();
        assert_eq!(
            response.message.replay.unwrap().items[0]["unknown"],
            "retained"
        );
    }
    #[test]
    fn native_compaction_explicit_empty_does_not_fall_back() {
        assert!(run(vec![json!({"type":"response.output_item.done","output_index":0,"item":{"type":"compaction","encrypted_content":"old"}}),json!({"type":"response.completed","response":{"output":null}})],true).is_err());
    }
}
