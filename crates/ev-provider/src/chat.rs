use crate::{
    Breakpoints, Cache, CacheReported, Error, Message, Progress, Provider, Replay, Request,
    Response, Stats, ToolCall, Usage,
    codex::{Encoded, capacity, reused},
    images::{self, Budget},
    sse,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};
pub type KeySource = Arc<dyn Fn() -> Result<String, Error> + Send + Sync>;
#[derive(Clone)]
pub struct Config {
    pub name: String,
    pub model: String,
    pub url: String,
    pub key: KeySource,
    pub version: String,
    pub vision: Option<bool>,
    pub context_tokens: usize,
    pub auto_compact_tokens: usize,
    /// Used only when a request has no explicit output limit.
    pub default_output_tokens: Option<u32>,
    pub headers: BTreeMap<String, String>,
    /// Mark prompt cache breakpoints with `cache_control`, which chat
    /// endpoints pass to Anthropic models. Other models do not cache by
    /// breakpoint, and some endpoints refuse the field.
    pub cache_control: bool,
}
impl Config {
    pub fn new(name: String, model: String, url: String, key: KeySource) -> Self {
        Self {
            name,
            model,
            url,
            key,
            version: String::new(),
            vision: None,
            context_tokens: 128_000,
            auto_compact_tokens: 0,
            default_output_tokens: None,
            headers: BTreeMap::new(),
            cache_control: false,
        }
    }
}
/// The most events in one answer's stream. Some endpoints send one for each
/// token, so this is twice the most tokens ev asks for.
const MAX_EVENTS: usize = 1 << 18;
pub struct Chat {
    config: Config,
    runtime: &'static tokio::runtime::Runtime,
    client: reqwest::Client,
    /// What earlier calls sent, by message.
    sent: Mutex<Sent>,
}
/// What an endpoint refuses to go without, as its refusals tell.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    /// Reasoning content on every assistant message.
    Reasoning,
    /// An answer between what the user says and what came before it.
    Turns,
    /// Tool call IDs of nine letters and digits.
    ShortIds,
    /// The older name for the limit on an answer's length.
    MaxTokens,
}
type Needs = BTreeSet<Need>;
/// Fills in what one encoded message lacks.
fn fill(needs: &Needs, message: &mut Value) {
    // the endpoint requires this exact field even if a different
    // reasoning field was replayed. keep the latter intact.
    if needs.contains(&Need::Reasoning)
        && message["role"] == "assistant"
        && message.get("reasoning_content").is_none()
    {
        message["reasoning_content"] = json!(" ");
    }
    if needs.contains(&Need::ShortIds) {
        let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut);
        let ids = calls.into_iter().flatten().map(|call| &mut call["id"]);
        for id in ids {
            *id = json!(short_id(id.as_str().unwrap_or_default()));
        }
        if let Some(id) = message.get_mut("tool_call_id") {
            *id = json!(short_id(id.as_str().unwrap_or_default()));
        }
    }
}
/// The same nine letters and digits for a call and for its result, whichever
/// provider named the call. Mistral's own IDs have this form and stay.
fn short_id(id: &str) -> Cow<'_, str> {
    const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    if id.len() == 9 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return id.into();
    }
    let digest = Sha256::digest(id);
    let digits = digest.iter().take(9);
    digits
        .map(|byte| char::from(DIGITS[usize::from(*byte) % DIGITS.len()]))
        .collect()
}
#[derive(Default)]
struct Sent {
    /// What the request filled in.
    needs: Needs,
    /// Whether text went as parts, which changes every message.
    breakpoints: bool,
    /// An omitted image can suggest a smaller copy while this tool is offered.
    viewer: bool,
    messages: Vec<Option<Encoded>>,
}
impl Chat {
    pub fn new(config: Config) -> Result<Self, Error> {
        if config.name.is_empty()
            || config.model.is_empty()
            || !crate::config::safe_url(&config.url)
        {
            return Err(Error::Protocol(
                "chat completions requires a name, model, and safe endpoint".into(),
            ));
        }
        let shared = crate::shared()?;
        Ok(Self {
            config,
            runtime: &shared.runtime,
            client: shared.client.clone(),
            sent: Mutex::default(),
        })
    }
    /// What a first call sends for `request`.
    pub fn body(&self, request: &Request) -> Result<Value, Error> {
        let json = self.encode_with(
            request,
            &mut Sent {
                breakpoints: self.breakpoints(),
                needs: self.needs(),
                ..Sent::default()
            },
        )?;
        Ok(serde_json::from_slice(&json)?)
    }
    /// The JSON a call sends for `request`, with cache breakpoints when
    /// `breakpoints`. It reuses the encoding of each message an earlier
    /// call of this provider sent unchanged, such as the history before a
    /// turn's newest tool results.
    pub fn encode(&self, request: &Request, breakpoints: bool) -> Result<Vec<u8>, Error> {
        self.encode_for(request, breakpoints, &self.needs())
    }
    fn needs(&self) -> Needs {
        let endpoint = (self.config.url.clone(), self.config.model.clone());
        lock_needs().get(&endpoint).cloned().unwrap_or_default()
    }
    fn encode_for(
        &self,
        request: &Request,
        breakpoints: bool,
        needs: &Needs,
    ) -> Result<Vec<u8>, Error> {
        let mut sent = crate::lock(&self.sent);
        let viewer = self.config.cache_control && images::offers_viewer(request);
        if sent.breakpoints != breakpoints || sent.viewer != viewer {
            *sent = Sent {
                breakpoints,
                viewer,
                ..Sent::default()
            };
        }
        if sent.needs != *needs {
            sent.needs.clone_from(needs);
            sent.messages.clear();
        }
        self.encode_with(request, &mut sent)
    }
    /// Whether requests mark cache breakpoints: the connection asks for
    /// them and its endpoint has not refused them.
    fn breakpoints(&self) -> bool {
        self.config.cache_control && !lock_refused().contains(&self.config.url)
    }
    /// What a call records of the attempt that answered, which sent
    /// `request` with or without `breakpoints`.
    fn cache(&self, request: &Request, breakpoints: bool, reported: CacheReported) -> Cache {
        Cache {
            reported,
            images_left_out: images::images_left_out(request, self.config.vision),
            breakpoints: match (breakpoints, self.config.cache_control) {
                (true, _) => Breakpoints::Marked,
                (false, true) => Breakpoints::Refused,
                (false, false) => Breakpoints::Unmarked,
            },
        }
    }
    fn encode_with(&self, request: &Request, sent: &mut Sent) -> Result<Vec<u8>, Error> {
        let envelope = self.envelope(request, &sent.needs)?;
        let mut json = Vec::with_capacity(capacity(request, &sent.messages));
        json.push(b'{');
        for (key, value) in envelope.as_object().expect("the body is an object") {
            if json.len() > 1 {
                json.push(b',');
            }
            serde_json::to_writer(&mut json, key)?;
            json.push(b':');
            match key.as_str() {
                "messages" => self.messages(request, sent, &mut json)?,
                "tools" => serde_json::to_writer(&mut json, &tools(request))?,
                _ => serde_json::to_writer(&mut json, value)?,
            }
        }
        json.push(b'}');
        Ok(json)
    }
    /// The body without its messages and its tools, which go where those
    /// are null.
    fn envelope(&self, request: &Request, needs: &Needs) -> Result<Value, Error> {
        let output_limit = request
            .output_limit()?
            .or(self.config.default_output_tokens);
        let mut body = json!({
            "model": self.config.model,
            "messages": null,
            "stream": true,
            "stream_options": {"include_usage": true},
            "tools": null,
        });
        if let Some(limit) = output_limit {
            let name = if needs.contains(&Need::MaxTokens) {
                "max_tokens"
            } else {
                "max_completion_tokens"
            };
            body[name] = json!(limit);
        }
        Ok(body)
    }
    /// Append the message array to `json`, reusing what `sent` holds for
    /// each message equal to the one before at its position. One with a
    /// breakpoint is always built, as a later call leaves it out.
    fn messages(
        &self,
        request: &Request,
        sent: &mut Sent,
        json: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let breakpoints = sent.breakpoints;
        let needs = &sent.needs;
        let sent = &mut sent.messages;
        let messages: Vec<_> = images::messages(request).collect();
        // the connection marks breakpoints for Anthropic's models alone.
        let mut images = Budget::new(request).for_anthropic(self.config.cache_control);
        let left_out: Vec<_> = messages.iter().map(|m| images.left_out(m)).collect();
        // only an image-only message needs a read to select breakpoints.
        // a missing or oversized image becomes text. validate other images
        // when writing the message so a marked rebuild reads them just once.
        let probe = |message: &Message, omitted| {
            breakpoints
                && !message.attachments.is_empty()
                && message.text.is_empty()
                && omitted == 0
                && self.config.vision != Some(false)
        };
        let mut shown = BTreeMap::new();
        for (index, message) in messages.iter().enumerate() {
            if !probe(message, left_out[index])
                || reused(sent, index, message, left_out[index])
                    .is_some_and(|entry| entry.available(request))
            {
                continue;
            }
            // the write pass must use this result, even if the read failed.
            if let Some(entry) = sent.get_mut(index) {
                *entry = None;
            }
            let built = self.message(message, left_out[index], breakpoints, &images)?;
            shown.insert(index, built);
        }
        let marks = if breakpoints {
            marks(&messages, !request.instructions.is_empty(), |index| {
                let message = &messages[index];
                match shown.get(&index) {
                    Some((built, _)) => text_part(built).is_some(),
                    None if message.attachments.is_empty() => !content_is_null(message),
                    None if probe(message, left_out[index]) => sent
                        .get(index)
                        .and_then(Option::as_ref)
                        .is_some_and(|entry| entry.image_note),
                    None => true,
                }
            })
        } else {
            [None; 3]
        };
        json.push(b'[');
        if !request.instructions.is_empty() {
            let mut system = json!({"role":"system"});
            system["content"] = text(&request.instructions, breakpoints);
            if breakpoints {
                mark(&mut system);
            }
            serde_json::to_writer(&mut *json, &system)?;
        }
        sent.truncate(messages.len());
        let turns = needs.contains(&Need::Turns);
        let mut last = Speaker::Nobody;
        for (index, message) in messages.into_iter().enumerate() {
            last = last.hand_over(&message, turns.then_some(needs), json)?;
            let marked = marks.contains(&Some(index));
            let left_out = left_out[index];
            let known = reused(sent, index, &message, left_out);
            if !marked
                && let Some(known) = known
                && (probe(&message, left_out) || known.available(request))
            {
                json.extend_from_slice(&known.items);
                continue;
            }
            let (mut value, complete) = match (shown.remove(&index), known) {
                (Some(built), _) => built,
                // the probe validated these bytes. mark a copy of the note.
                (None, Some(entry)) if entry.image_note => {
                    (serde_json::from_slice(&entry.items)?, true)
                }
                _ => self.message(&message, left_out, breakpoints, &images)?,
            };
            fill(needs, &mut value);
            if marked {
                mark(&mut value);
            }
            let start = json.len();
            serde_json::to_writer(&mut *json, &value)?;
            if known.is_some_and(|entry| entry.image_note || message.attachments.is_empty()) {
                continue;
            }
            let entry = (complete && !marked).then(|| Encoded {
                reader: images.reader(&message, left_out, self.config.vision),
                image_note: probe(&message, left_out) && text_part(&value).is_some(),
                message,
                items: json[start..].to_vec(),
                left_out,
            });
            if index < sent.len() {
                sent[index] = entry;
            } else {
                sent.push(entry);
            }
        }
        json.push(b']');
        Ok(())
    }
    /// One message of `images::messages`, without a breakpoint and without
    /// its first `left_out` images. Whether every other image could be read.
    fn message(
        &self,
        message: &Message,
        left_out: usize,
        breakpoints: bool,
        images: &Budget,
    ) -> Result<(Value, bool), Error> {
        let mut complete = true;
        let content = if !message.attachments.is_empty() {
            let (vision, model) = (self.config.vision, &self.config.model);
            let parts = images.parts(message, left_out, true, vision, model);
            complete = parts.complete;
            Value::Array(parts.values)
        } else if content_is_null(message) {
            Value::Null
        } else {
            text(&message.text, breakpoints)
        };
        let mut projected = json!({"role":message.role});
        projected["content"] = content;
        if !message.tool_call_id.is_empty() {
            projected["tool_call_id"] = json!(message.tool_call_id);
        }
        if !message.tool_calls.is_empty() {
            let mut calls = Vec::with_capacity(message.tool_calls.len());
            for call in &message.tool_calls {
                calls.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":serde_json::to_string(&call.arguments)?}}));
            }
            projected["tool_calls"] = Value::Array(calls);
        }
        if let Some(replay) = message.replay.as_ref().filter(|r| {
            message.role == "assistant"
                && r.provider == self.config.name
                && r.model == self.config.model
        }) {
            for key in ["reasoning", "reasoning_content"] {
                let joined: String = replay
                    .items
                    .iter()
                    .filter_map(|i| i[key].as_str())
                    .collect();
                if !joined.is_empty() {
                    projected[key] = Value::String(joined);
                }
            }
            // back as they came: they may hold a signature that the model
            // needs to go on after a tool call.
            let details: Vec<_> = replay
                .items
                .iter()
                .filter_map(|i| i["reasoning_details"].as_array())
                .flatten()
                .collect();
            if !details.is_empty() {
                projected["reasoning_details"] = json!(details);
            }
            let calls = projected.get_mut("tool_calls");
            for call in calls.and_then(Value::as_array_mut).into_iter().flatten() {
                let extra = replay
                    .items
                    .iter()
                    .find_map(|i| i["extra_content"].get(call["id"].as_str()?));
                if let Some(extra) = extra {
                    call["extra_content"] = extra.clone();
                }
            }
        }
        Ok((projected, complete))
    }
    /// Send one attempt and read its reply into `state`. The id that the
    /// provider gave it is kept even when the attempt fails.
    async fn stream(
        &self,
        body: bytes::Bytes,
        key: &str,
        state: &mut Stream<'_>,
        request_id: &mut Option<String>,
        cancel: &AtomicBool,
    ) -> Result<(), Error> {
        let mut send = self
            .client
            .post(&self.config.url)
            .bearer_auth(key)
            .header("Accept", "text/event-stream")
            .header(
                "User-Agent",
                format!("cirocosta/ev/{}", self.config.version),
            )
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
        for (name, value) in &self.config.headers {
            send = send.header(name, value);
        }
        let response = tokio::select! {
            () = crate::cancelled(cancel) => return Err(Error::Cancelled),
            response = send.send() => response?,
        };
        *request_id = crate::request_id(response.headers());
        let status = response.status().as_u16();
        if status != 200 {
            let delay = crate::retry_after(response.headers());
            let value = crate::refusal_body(response, cancel).await?;
            return Err(rejected(status, &value, delay));
        }
        if response
            .headers()
            .get("Content-Type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| !value.starts_with("text/event-stream"))
        {
            return Err(Error::Protocol(
                "chat provider did not return an event stream".into(),
            ));
        }
        sse::read(response, cancel, |data| state.consume(data)).await
    }
    async fn execute(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        crate::check_cancel(cancel)?;
        let mut breakpoints = self.breakpoints();
        let known = self.needs();
        let mut needs = known.clone();
        let mut bytes = bytes::Bytes::from(self.encode_for(request, breakpoints, &needs)?);
        let key = (self.config.key)()?;
        let mut metrics = Stats::default();
        let start = Instant::now();
        let mut failed_usage = Usage::default();
        let mut retries = crate::Retries::of(request, crate::MAX_ATTEMPTS);
        loop {
            let mut state = Stream::new(&self.config.name, &self.config.model, progress, start);
            let mut request_id = None;
            let result = self
                .stream(bytes.clone(), &key, &mut state, &mut request_id, cancel)
                .await;
            let observed = state.observed;
            let usage = state.usage;
            let reported = state.reported;
            let result = result
                .and_then(|()| state.into_response())
                .map_err(|error| crate::with_request_id(error, request_id.as_deref()));
            match result {
                Ok(mut response) => {
                    if needs != known {
                        let endpoint = (self.config.url.clone(), self.config.model.clone());
                        lock_needs().entry(endpoint).or_default().extend(needs);
                    }
                    metrics.first_output = response.stats.first_output;
                    metrics.cache = Some(self.cache(request, breakpoints, reported));
                    response.stats = metrics;
                    failed_usage.add(response.usage);
                    response.usage = failed_usage;
                    return Ok(response);
                }
                Err(error) => {
                    let error = if observed && matches!(error.cause(), Error::ContextLimit(_)) {
                        Error::Protocol(format!("chat completion failed after output: {error}"))
                    } else {
                        error
                    };
                    let error = mask(error, &key);
                    if breakpoints && !observed && refuses_breakpoints(&error) {
                        // send it again as an endpoint that ignores them reads it.
                        lock_refused().insert(self.config.url.clone());
                        breakpoints = false;
                        bytes = bytes::Bytes::from(self.encode_for(request, false, &needs)?);
                        continue;
                    }
                    if !observed
                        && let Some(need) = lacks(&error)
                        && !needs.contains(&need)
                    {
                        let mut more = needs.clone();
                        more.insert(need);
                        let retry = self.encode_for(request, breakpoints, &more)?;
                        if retry != bytes {
                            needs = more;
                            bytes = bytes::Bytes::from(retry);
                            continue;
                        }
                    }
                    failed_usage.add(usage);
                    retries
                        .retry(error, progress, cancel, &mut metrics)
                        .await
                        .map_err(|error| error.with_usage(failed_usage))?;
                }
            }
        }
    }
}
impl Provider for Chat {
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
            .block_on(self.execute(request, cancel, progress))
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        Some((
            self.config.context_tokens.max(1),
            self.config.auto_compact_tokens,
        ))
    }
    fn replay_size(&self, message: &Message) -> usize {
        message
            .replay
            .as_ref()
            .filter(|r| {
                message.role == "assistant"
                    && r.provider == self.config.name
                    && r.model == self.config.model
            })
            .map_or(0, |r| r.items.iter().map(crate::replay_item_size).sum())
    }
}
/// Endpoints that refused a request for its cache breakpoints; later
/// requests to them go without.
fn lock_refused() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    static REFUSED: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    crate::lock(&REFUSED)
}
fn refuses_breakpoints(error: &Error) -> bool {
    matches!(error, Error::Provider { status: 400 | 422, message, .. } if message.contains("cache_control"))
}
/// What endpoints and their models have refused to go without; later
/// requests to them fill it in.
fn lock_needs() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), Needs>> {
    static NEEDS: std::sync::Mutex<BTreeMap<(String, String), Needs>> =
        std::sync::Mutex::new(BTreeMap::new());
    crate::lock(&NEEDS)
}
/// What `error` says the request went without.
fn lacks(error: &Error) -> Option<Need> {
    [
        (Need::Reasoning, misses_reasoning(error)),
        (Need::Turns, refuses_order(error)),
        (Need::ShortIds, refuses_ids(error)),
        (Need::MaxTokens, refuses_limit_name(error)),
    ]
    .into_iter()
    .find_map(|(need, lacking)| lacking.then_some(need))
}
/// Whose message it is, as far as the order of a conversation goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Speaker {
    Nobody,
    User,
    Tool,
    /// A model that called tools, whose results come next.
    Caller,
    /// A model that answered.
    Model,
}
impl Speaker {
    fn of(message: &Message) -> Self {
        match message.role.as_str() {
            "tool" => Self::Tool,
            "assistant" if message.tool_calls.is_empty() => Self::Model,
            "assistant" => Self::Caller,
            _ => Self::User,
        }
    }
    /// Goes on to `next` in the array at the end of `json`. Where the two
    /// must take turns, a short message with what else the endpoint `needs`
    /// goes between them if one is missing: a message that arrives while tools
    /// run follows their results, and a summary of the earlier conversation
    /// comes before any other.
    fn hand_over(
        self,
        next: &Message,
        needs: Option<&Needs>,
        json: &mut Vec<u8>,
    ) -> Result<Self, Error> {
        let next = Self::of(next);
        let filler = match (self, next) {
            (Self::User | Self::Tool, Self::User) => {
                Some(json!({"role":"assistant","content":" "}))
            }
            (Self::Nobody | Self::Model, Self::Caller | Self::Model) => {
                Some(json!({"role":"user","content":"Continue."}))
            }
            _ => None,
        };
        let separate = |json: &mut Vec<u8>| {
            if json.last() != Some(&b'[') {
                json.push(b',');
            }
        };
        separate(json);
        if let Some((mut filler, needs)) = filler.zip(needs) {
            fill(needs, &mut filler);
            serde_json::to_writer(&mut *json, &filler)?;
            separate(json);
        }
        Ok(next)
    }
}
/// Whether an endpoint refuses the order of the messages, as Mistral's API
/// ("Unexpected role 'user' after role 'tool'") and the chat templates of
/// Devstral and Gemma ("conversation roles must alternate") word it. A
/// server that fails to render the template may call that its own error.
fn refuses_order(error: &Error) -> bool {
    let Error::Provider { message, .. } = error else {
        return false;
    };
    let message = message.to_ascii_lowercase();
    message.contains("roles must alternate")
        || message.contains("unexpected role") && message.contains("after role")
}
/// Whether a thinking model asks for reasoning that the request left out, as
/// `DeepSeek` ("must be passed back") and Kimi ("is missing") word it. An
/// endpoint that does not know the field names it too.
fn misses_reasoning(error: &Error) -> bool {
    let Error::Provider {
        status: 400 | 422,
        message,
        ..
    } = error
    else {
        return false;
    };
    let message = message.to_ascii_lowercase().replace(['\'', '"', '`'], "");
    message.contains("reasoning_content is missing")
        || message.contains("reasoning_content must be passed back")
        || message.contains("reasoning_content in the thinking mode must be passed back")
}
/// Whether an endpoint refuses another provider's tool call IDs, as Mistral
/// does: "Tool call id was `call_1` but must be a-z, A-Z, 0-9, with a length of
/// 9."
fn refuses_ids(error: &Error) -> bool {
    matches!(error, Error::Provider { status: 400 | 422, message, .. }
        if message.contains("Tool call id") && message.contains("length of 9"))
}
/// Whether an endpoint does not know the newer name of the output limit, as
/// Mistral's does not. One that knows it may name it for a limit too high.
fn refuses_limit_name(error: &Error) -> bool {
    const UNKNOWN: [&str; 4] = ["not permitted", "unsupported", "unknown", "unrecognized"];
    let Error::Provider {
        status: 400 | 422,
        message,
        ..
    } = error
    else {
        return false;
    };
    let message = message.to_ascii_lowercase();
    message.contains("max_completion_tokens") && UNKNOWN.iter().any(|word| message.contains(word))
}
/// A message's text. A breakpoint goes on a text part, so with them text
/// is always sent as parts, and a request keeps the bytes of the one
/// before it.
fn text(text: &str, breakpoints: bool) -> Value {
    if breakpoints {
        json!([{"type":"text","text":text}])
    } else {
        json!(text)
    }
}
/// Whether a message without images only calls tools.
fn content_is_null(message: &Message) -> bool {
    message.text.is_empty() && !message.tool_calls.is_empty()
}
fn text_part(message: &Value) -> Option<usize> {
    message["content"]
        .as_array()
        .and_then(|parts| parts.iter().rposition(|part| part["type"] == "text"))
}
/// mark the first system message, the end, and the text just before
/// the newest assistant message. the last mark keeps the previous
/// prefix in reach even after a batch of more than 20 tool results.
fn marks(
    messages: &[Arc<Message>],
    has_instructions: bool,
    has_text: impl Fn(usize) -> bool,
) -> [Option<usize>; 3] {
    let before = |end: usize| (0..end).rev().find(|&index| has_text(index));
    let assistant = messages.iter().rposition(|m| m.role == "assistant");
    // instructions, when present, already occupy the first system slot.
    let system =
        !has_instructions && messages.first().is_some_and(|m| m.role == "system") && has_text(0);
    [
        system.then_some(0),
        before(messages.len()),
        assistant.and_then(before),
    ]
}
fn mark(message: &mut Value) {
    let part = text_part(message).expect("marked message has a text part");
    message["content"][part]["cache_control"] = json!({"type":"ephemeral"});
}
/// Whether a refusal's words say the conversation does not fit the model.
/// Few compatible endpoints send `OpenAI`'s code for it, so each phrase is
/// one that some endpoint uses and that names the length of the input.
fn refuses_length(message: &str) -> bool {
    const PHRASES: [&str; 16] = [
        "context length",               // vLLM, OpenRouter, Together, LM Studio, Mistral
        "exceeds the context window",   // OpenAI
        "context window exceeds limit", // MiniMax
        "available context size",       // llama.cpp
        "prompt is too long",           // Anthropic
        "exceed context limit",         // Anthropic, counting the output too
        "input is too long",            // Bedrock
        "maximum prompt length",        // xAI
        "maximum allowed input length", // Poolside
        "exceeded model token limit",   // Kimi
        "token length too long",        // Kimi
        "more than max tokens allowed", // Z.ai
        "prompt exceeds max length",    // Z.ai
        "prompt too long",              // Z.ai, Ollama
        "range of input length",        // Alibaba
        "message token length exceed",  // Alibaba
    ];
    let message = message.to_ascii_lowercase();
    // a token count alone could describe a minimum, which a summary cannot fix.
    let over_limit = message
        .split_once("input token count")
        .is_some_and(|(_, rest)| rest.contains("exceeds the maximum"));
    over_limit || PHRASES.iter().any(|phrase| message.contains(phrase))
}
fn rejected(status: u16, value: &Value, retry_after: Option<Duration>) -> Error {
    // a size or validation refusal can also carry an explicit context
    // code. only a 400 is eligible for the less precise prose match.
    let fault = crate::fault_with_context(
        status,
        value,
        retry_after,
        matches!(status, 400 | 413 | 422),
    );
    match fault {
        Error::Provider {
            status,
            code,
            mut message,
            retry_after,
        } => {
            // OpenAI and Groq say this of a request that needs more tokens than
            // the account may use in a minute: no wait makes it fit.
            let over_rate = matches!(status, 413 | 429)
                && message
                    .to_ascii_lowercase()
                    .contains("request too large for");
            // Z.ai's own number, whose words can be Chinese.
            let over_length = status == 400 && (code == "1261" || refuses_length(&message));
            if over_rate || over_length {
                return Error::ContextLimit(message);
            }
            let hint = match status {
                403 if message.to_ascii_lowercase().contains("moderation")
                    || message.to_ascii_lowercase().contains("flagged") =>
                {
                    "the request was flagged by moderation; try another model or rephrase the prompt"
                }
                401 | 403 => "check the API key in provider settings",
                402 => "add credits to the account, then retry",
                429 if code == crate::DAILY_QUOTA => {
                    "a daily quota is used up; use another model until it resets"
                }
                // the provider's own words say what is used up.
                429 if crate::quota_used_up(&code) => "",
                429 => "rate limited; wait, then retry",
                500..=599 => "the provider failed; retry later",
                _ => "",
            };
            if !hint.is_empty() {
                message.push_str("; ");
                message.push_str(hint);
            }
            Error::Provider {
                status,
                code,
                message,
                retry_after,
            }
        }
        other => other,
    }
}
pub(crate) fn mask(error: Error, key: &str) -> Error {
    if key.is_empty() {
        return error;
    }
    match error {
        Error::Provider {
            status,
            code,
            message,
            retry_after,
        } => Error::Provider {
            status,
            code: code.replace(key, "[redacted]"),
            message: message.replace(key, "[redacted]"),
            retry_after,
        },
        Error::Protocol(s) => Error::Protocol(s.replace(key, "[redacted]")),
        Error::ContextLimit(s) => Error::ContextLimit(s.replace(key, "[redacted]")),
        Error::Credentials(s) => Error::Credentials(s.replace(key, "[redacted]")),
        Error::Transport(s) => Error::Transport(s.replace(key, "[redacted]")),
        other => other,
    }
}
#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
    /// What Gemini's own endpoint adds to a call: its thought signature.
    extra: Value,
}
impl Call {
    /// The arguments as JSON. Some endpoints send none for a tool without
    /// parameters; that is an empty object.
    fn arguments(&self) -> serde_json::Result<Value> {
        if self.arguments.trim().is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&self.arguments)
    }
}
struct Stream<'a> {
    provider: &'a str,
    model: &'a str,
    progress: &'a mut dyn FnMut(Progress),
    text: String,
    reasoning: String,
    reasoning_content: String,
    /// `OpenRouter`'s reasoning blocks, which may be signed or encrypted.
    details: Vec<Value>,
    calls: BTreeMap<usize, Call>,
    last_call: Option<usize>,
    usage: Usage,
    /// Whether `usage` counted the cache.
    reported: CacheReported,
    finish: String,
    /// Validated arguments in `calls` order, present after [DONE].
    completed_arguments: Option<Vec<Value>>,
    observed: bool,
    thinking: bool,
    detail_bytes: usize,
    start: Instant,
    first: Option<Duration>,
    bytes: usize,
    events: usize,
}
impl<'a> Stream<'a> {
    fn new(
        provider: &'a str,
        model: &'a str,
        progress: &'a mut dyn FnMut(Progress),
        start: Instant,
    ) -> Self {
        Self {
            provider,
            model,
            progress,
            text: String::new(),
            reasoning: String::new(),
            reasoning_content: String::new(),
            details: Vec::new(),
            calls: BTreeMap::new(),
            last_call: None,
            usage: Usage::default(),
            reported: CacheReported::default(),
            finish: String::new(),
            completed_arguments: None,
            observed: false,
            thinking: false,
            detail_bytes: 0,
            start,
            first: None,
            bytes: 0,
            events: 0,
        }
    }
    fn consume(&mut self, data: &[u8]) -> Result<bool, Error> {
        self.bytes += data.len();
        self.events += 1;
        if self.bytes > 64 << 20 || self.events > MAX_EVENTS {
            return Err(Error::Protocol("chat stream exceeds limit".into()));
        }
        if data == b"[DONE]" {
            self.completed_arguments = Some(self.finish_arguments()?);
            return Ok(true);
        }
        let value = sse::event(data)?;
        if let Some(usage) = value.get("usage").filter(|v| !v.is_null()) {
            self.record_usage(usage)?;
        }
        if !value["error"].is_null() {
            return Err(crate::fault(0, &value, None));
        }
        if let Some(choice) = only_choice(&value)? {
            self.record_choice(choice)?;
        }
        Ok(false)
    }
    /// Record what the completion's choice adds to the answer.
    fn record_choice(&mut self, choice: &Value) -> Result<(), Error> {
        let delta = &choice["delta"];
        let (text, thinking) = answer_parts(delta);
        let reasoning = delta["reasoning"].as_str().unwrap_or_default();
        let content = delta["reasoning_content"].as_str().unwrap_or_default();
        let calls = delta["tool_calls"].as_array();
        // before the check of the finish: a signature may be the last to come.
        self.record_details(&delta["reasoning_details"])?;
        let output = !text.is_empty()
            || !reasoning.is_empty()
            || !content.is_empty()
            || !thinking.is_empty()
            || calls.is_some_and(|c| !c.is_empty());
        if !self.finish.is_empty() {
            if output
                || choice["finish_reason"]
                    .as_str()
                    .is_some_and(|s| s != self.finish)
            {
                return Err(Error::Protocol(
                    "chat provider sent output after its finish reason".into(),
                ));
            }
            return Ok(());
        }
        if output {
            self.observed = true;
            if self.first.is_none() {
                self.first = Some(self.start.elapsed());
            }
        }
        self.reasoning.push_str(reasoning);
        self.reasoning_content.push_str(content);
        if self.reasoning.len() + self.reasoning_content.len() > 4 << 20 {
            return Err(Error::Protocol("chat reasoning exceeds byte limit".into()));
        }
        if !self.thinking
            && [reasoning, content, &thinking]
                .iter()
                .any(|text| !text.is_empty())
        {
            self.thinking = true;
            (self.progress)(Progress::Thinking);
        }
        // aliases describe the same readable stream; prefer reasoning_content.
        // `thinking` is shown but not replayed: it has no field to go back in.
        let readable = [content, reasoning, &thinking]
            .into_iter()
            .find(|text| !text.is_empty());
        if let Some(readable) = readable {
            (self.progress)(Progress::Reasoning(readable.into()));
        }
        if let Some(calls) = calls {
            for delta in calls {
                self.record_call(delta)?;
            }
        }
        if !text.is_empty() {
            self.text.push_str(&text);
            (self.progress)(Progress::Text(text));
        }
        if let Some(finish) = choice["finish_reason"].as_str() {
            self.finish = finish.into();
        }
        Ok(())
    }
    fn record_details(&mut self, details: &Value) -> Result<(), Error> {
        for detail in details.as_array().into_iter().flatten() {
            self.observed = true;
            self.record_detail(detail)?;
        }
        Ok(())
    }
    /// Adds a reasoning block, or the next piece of the last one: text comes
    /// in pieces, and its signature may come after it.
    fn record_detail(&mut self, detail: &Value) -> Result<(), Error> {
        let key = match detail["type"].as_str() {
            Some("reasoning.text") => Some("text"),
            Some("reasoning.summary") => Some("summary"),
            _ => None,
        };
        let last = self.details.last_mut().filter(|last| {
            last["type"] == detail["type"]
                && last["index"] == detail["index"]
                && (detail["id"].is_null() || last["id"].is_null() || last["id"] == detail["id"])
                && last["signature"].as_str().is_none_or(str::is_empty)
        });
        // count the encoded bytes we keep, without re-encoding the growing text.
        let kept = |bytes| {
            if bytes > 4 << 20 {
                return Err(Error::Protocol("chat reasoning exceeds byte limit".into()));
            }
            Ok(bytes)
        };
        let (Some(key), Some(last), Some(fields)) = (key, last, detail.as_object()) else {
            self.detail_bytes = kept(self.detail_bytes + detail.to_string().len())?;
            self.details.push(detail.clone());
            return Ok(());
        };
        for (name, value) in fields {
            if name == key
                && let Some(text) = value.as_str()
                && let Some(Value::String(joined)) = last.get_mut(key)
            {
                self.detail_bytes = kept(self.detail_bytes + value.to_string().len() - 2)?;
                joined.push_str(text);
            } else if !value.is_null() && last[name] != *value {
                let mut bytes = self.detail_bytes + value.to_string().len();
                if let Some(old) = last.get(name) {
                    bytes -= old.to_string().len();
                } else {
                    // the new field's name, colon and comma.
                    bytes += json!(name).to_string().len() + 2;
                }
                self.detail_bytes = kept(bytes)?;
                last[name] = value.clone();
            }
        }
        Ok(())
    }
    fn record_usage(&mut self, usage: &Value) -> Result<(), Error> {
        let input = count(usage, "prompt_tokens")?.unwrap_or(self.usage.input_tokens);
        let output = count(usage, "completion_tokens")?.unwrap_or(self.usage.output_tokens);
        // OpenRouter reports cache use in the details; LiteLLM also
        // passes Anthropic's own counts.
        let (mut cached, read) = cache_count(usage, "cached_tokens", "cache_read_input_tokens")?;
        let (mut written, write) =
            cache_count(usage, "cache_write_tokens", "cache_creation_input_tokens")?;
        // a later usage of the same answer may leave out a count an earlier
        // one held; that count still stands. a stream is one attempt's.
        if !read && self.reported.read {
            cached = self.usage.cached_input_tokens;
        }
        if !write && self.reported.write {
            written = self.usage.cache_write_tokens;
        }
        let reasoning = count(&usage["completion_tokens_details"], "reasoning_tokens")?
            .unwrap_or(self.usage.reasoning_tokens);
        let cost = usage["cost"].as_f64().unwrap_or(self.usage.cost_usd);
        if !cost.is_finite() || cost < 0.0 {
            return Err(Error::Protocol(
                "chat provider reported an invalid cost".into(),
            ));
        }
        self.usage = Usage {
            input_tokens: input,
            output_tokens: output,
            cached_input_tokens: cached,
            cache_write_tokens: written,
            reasoning_tokens: reasoning,
            cost_usd: cost,
        };
        self.reported = CacheReported {
            read: read || self.reported.read,
            write: write || self.reported.write,
        };
        Ok(())
    }
    /// The index of a call that came without one, as Gemini streams them: a
    /// new ID starts the next call, and a piece without an ID is the last's.
    fn unnumbered(&self, id: &str) -> Option<usize> {
        if id.is_empty() {
            return self.last_call;
        }
        let known = self.calls.iter().find(|(_, call)| call.id == id);
        Some(known.map_or_else(
            || self.calls.keys().next_back().map_or(0, |last| last + 1),
            |(index, _)| *index,
        ))
    }
    fn record_call(&mut self, delta: &Value) -> Result<(), Error> {
        let index = match &delta["index"] {
            Value::Null => self.unnumbered(delta["id"].as_str().unwrap_or_default()),
            index => index.as_u64().and_then(|n| usize::try_from(n).ok()),
        };
        let index = index
            .filter(|i| *i < 128)
            .ok_or_else(|| Error::Protocol("invalid chat tool index".into()))?;
        if delta["type"]
            .as_str()
            .is_some_and(|t| !t.is_empty() && t != "function")
        {
            return Err(Error::Protocol("invalid chat tool type".into()));
        }
        let arguments = match &delta["function"]["arguments"] {
            Value::String(arguments) => arguments,
            Value::Null => "",
            _ => {
                return Err(Error::Protocol(
                    "chat tool argument fragments must be strings".into(),
                ));
            }
        };
        self.last_call = Some(index);
        let call = self.calls.entry(index).or_default();
        if let Some(id) = delta["id"].as_str().filter(|s| !s.is_empty()) {
            if !call.id.is_empty() && call.id != id {
                return Err(Error::Protocol("chat tool call changed identity".into()));
            }
            call.id = id.into();
        }
        call.name
            .push_str(delta["function"]["name"].as_str().unwrap_or_default());
        call.arguments.push_str(arguments);
        if delta["extra_content"].is_object() {
            call.extra = delta["extra_content"].clone();
        }
        if call.id.len() > 1024 || call.name.len() > 1024 || call.arguments.len() > 4 << 20 {
            return Err(Error::Protocol("chat tool call exceeds byte limit".into()));
        }
        Ok(())
    }
    fn finish_arguments(&self) -> Result<Vec<Value>, Error> {
        // Gemini's reason, which its compatible endpoint puts a prefix before.
        if self.finish.contains("MALFORMED_FUNCTION_CALL") {
            return Err(Error::Provider {
                status: 0,
                code: crate::BROKEN_CALL.into(),
                message: "the model wrote a tool call that the provider could not read".into(),
                retry_after: None,
            });
        }
        let invalid = match self.finish.as_str() {
            // Gemini stops after calls too; one with its arguments is whole.
            "stop" if self.calls.values().any(|c| c.arguments.trim().is_empty()) => {
                Some("chat completion stopped with unfinished tool calls")
            }
            "tool_calls" if self.calls.is_empty() => {
                Some("chat completion finished tool calls without any calls")
            }
            "stop" | "tool_calls" => None,
            "length" => Some("chat completion reached its output token limit"),
            "content_filter" | "sensitive" => {
                Some("chat completion was blocked by a content filter")
            }
            // Z.ai answers a conversation that fills the window with this.
            "model_context_window_exceeded" => {
                return Err(Error::ContextLimit(
                    "the conversation no longer fits this model".into(),
                ));
            }
            // and one that it could not finish, which another attempt may.
            "network_error" => {
                return Err(Error::Provider {
                    status: 0,
                    code: "server_error".into(),
                    message: "the provider lost its connection to the model".into(),
                    retry_after: None,
                });
            }
            _ => Some("chat completion has no usable finish reason"),
        };
        if let Some(message) = invalid {
            return Err(Error::Protocol(message.into()));
        }
        let mut ids = HashSet::new();
        let mut arguments = Vec::with_capacity(self.calls.len());
        for call in self.calls.values() {
            if call.id.is_empty() || call.name.is_empty() || !ids.insert(&call.id) {
                return Err(Error::Protocol(
                    "chat tool calls require unique IDs and nonempty names".into(),
                ));
            }
            let value = call
                .arguments()
                .map_err(|_| Error::Protocol("chat tool arguments must be a JSON object".into()))?;
            if !value.is_object() {
                return Err(Error::Protocol(
                    "chat tool arguments must be a JSON object".into(),
                ));
            }
            arguments.push(value);
        }
        Ok(arguments)
    }
    fn into_response(self) -> Result<Response, Error> {
        let Some(arguments) = self.completed_arguments else {
            return Err(Error::Protocol("chat stream has no DONE marker".into()));
        };
        let reasoned = !self.reasoning.is_empty()
            || !self.reasoning_content.is_empty()
            || !self.details.is_empty();
        // the details hold the same text as `reasoning`.
        let reasoning = if self.details.is_empty() {
            self.reasoning
        } else {
            String::new()
        };
        let mut item = json!({"reasoning":reasoning,"reasoning_content":self.reasoning_content});
        if !self.details.is_empty() {
            item["reasoning_details"] = Value::Array(self.details);
        }
        for call in self.calls.values().filter(|call| !call.extra.is_null()) {
            item["extra_content"][&call.id] = call.extra.clone();
        }
        let mut message = Message {
            role: "assistant".into(),
            text: self.text,
            tool_calls: self
                .calls
                .into_values()
                .zip(arguments)
                .map(|(call, arguments)| ToolCall {
                    arguments,
                    id: call.id,
                    name: call.name,
                })
                .collect(),
            ..Message::default()
        };
        if reasoned || !item["extra_content"].is_null() {
            message.replay = Some(Replay {
                provider: self.provider.into(),
                model: self.model.into(),
                items: vec![item],
                ..Replay::default()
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
/// The one choice of a chunk, whose delta holds only what ev understands;
/// none in a chunk without an answer.
fn only_choice(value: &Value) -> Result<Option<&Value>, Error> {
    let choices = value["choices"]
        .as_array()
        .ok_or_else(|| Error::Protocol("chat chunk has no completion choice".into()))?;
    // a chunk may carry only the usage, or Azure's check of the prompt.
    if choices.is_empty() {
        return Ok(None);
    }
    if choices.len() != 1 {
        return Err(Error::Protocol(
            "chat provider must return one completion choice".into(),
        ));
    }
    let choice = &choices[0];
    if choice["index"].as_i64() != Some(0) || !choice["delta"].is_object() {
        return Err(Error::Protocol("invalid chat choice index or delta".into()));
    }
    let delta = &choice["delta"];
    if delta["role"]
        .as_str()
        .is_some_and(|r| !r.is_empty() && r != "assistant")
        || !delta["function_call"].is_null()
        || !delta["audio"].is_null()
    {
        return Err(Error::Protocol("unsupported chat completion delta".into()));
    }
    Ok(Some(choice))
}
/// The answer and the thinking in a delta, whose content is a string or, as
/// Mistral streams a reasoning model, a list of typed parts.
fn answer_parts(delta: &Value) -> (String, String) {
    let content = &delta["content"];
    let refusal = delta["refusal"].as_str().unwrap_or_default();
    let texts = |parts: &Value, kind: &str| -> String {
        let parts = parts.as_array().into_iter().flatten();
        parts
            .filter(|part| part["type"] == kind)
            .filter_map(|part| part["text"].as_str())
            .collect()
    };
    if !content.is_array() {
        let answer = content.as_str().unwrap_or_default();
        return (format!("{answer}{refusal}"), String::new());
    }
    let thinking = content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "thinking")
        .map(|part| texts(&part["thinking"], "text"))
        .collect();
    (texts(content, "text") + refusal, thinking)
}
/// A token count, where the provider sent one.
fn count(value: &Value, key: &str) -> Result<Option<i64>, Error> {
    match value[key].as_i64() {
        Some(n) if n < 0 => Err(Error::Protocol(
            "chat provider reported a negative token count".into(),
        )),
        n => Ok(n),
    }
}
/// A cache count from the details or, where they hold none or a zero,
/// from its `alias` beside them; and whether the usage held either.
fn cache_count(usage: &Value, detail: &str, alias: &str) -> Result<(i64, bool), Error> {
    match count(&usage["prompt_tokens_details"], detail)? {
        Some(n) if n != 0 => Ok((n, true)),
        detail => {
            let alias = count(usage, alias)?;
            Ok((alias.unwrap_or_default(), detail.or(alias).is_some()))
        }
    }
}

/// The tools of a request, borrowed, with their keys in the order of a
/// `Value`: every call sends them, and a copy of each schema is many maps.
fn tools(request: &Request) -> Vec<impl Serialize> {
    #[derive(Serialize)]
    struct Tool<'a> {
        function: Function<'a>,
        r#type: &'a str,
    }
    #[derive(Serialize)]
    struct Function<'a> {
        description: &'a str,
        name: &'a str,
        parameters: &'a Value,
    }
    let tools = request.tools.iter();
    tools
        .map(|tool| Tool {
            function: Function {
                description: &tool.description,
                name: &tool.name,
                parameters: &tool.parameters,
            },
            r#type: "function",
        })
        .collect()
}

#[cfg(test)]
mod tests;
