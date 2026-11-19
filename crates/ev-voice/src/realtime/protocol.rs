use crate::{Error, transcription::Credentials};
use ev_protocol::providers::CODEX_REALTIME_MODEL;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
const DEFAULT_BASE: &str = "https://chatgpt.com/backend-api/codex";
pub trait TokenSource: Send + Sync {
    fn credentials(&self, force: bool) -> Result<Credentials, Error>;
    /// returns promptly when cancellation is requested, including lock admission and refresh.
    /// stateful credential sources should override this method.
    fn credentials_cancellable(
        &self,
        force: bool,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Credentials, Error> {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("voice credentials cancelled".into());
        }
        self.credentials(force)
    }
}
impl TokenSource for Credentials {
    fn credentials(&self, _force: bool) -> Result<Credentials, Error> {
        Ok(self.clone())
    }
}
#[derive(Clone, Debug)]
pub struct Config {
    pub model: String,
    pub voice: String,
    pub base_url: String,
    pub instructions: String,
    pub sideband_url: Option<String>,
    pub user_agent: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            model: CODEX_REALTIME_MODEL.into(),
            voice: "maple".into(),
            base_url: DEFAULT_BASE.into(),
            instructions: String::new(),
            sideband_url: None,
            user_agent: "cirocosta/ev".into(),
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.model != CODEX_REALTIME_MODEL {
            return Err(
                format!("realtime requires the subscription {CODEX_REALTIME_MODEL} model").into(),
            );
        }
        endpoint(&self.base_url, Some(DEFAULT_BASE), &["http", "https"])?;
        if let Some(sideband) = &self.sideband_url {
            endpoint(sideband, None, &["ws", "wss"])?;
        }
        resolve_voice(&self.voice)?;
        Ok(())
    }
}
fn endpoint(raw: &str, production: Option<&str>, schemes: &[&str]) -> Result<(), Error> {
    let url = reqwest::Url::parse(raw).map_err(|_| "invalid realtime endpoint")?;
    if !schemes.contains(&url.scheme())
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("invalid realtime endpoint".into());
    }
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    if Some(raw) != production
        && host != "localhost"
        && !host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return Err("realtime endpoint override must use loopback".into());
    }
    Ok(())
}
fn resolve_voice(name: &str) -> Result<String, Error> {
    let voice = name.trim().to_ascii_lowercase();
    let voice = if voice == "cov" {
        "cove"
    } else {
        voice.as_str()
    };
    if [
        "arbor", "breeze", "cove", "ember", "juniper", "maple", "sol", "spruce", "vale",
    ]
    .contains(&voice)
    {
        Ok(voice.into())
    } else {
        Err(format!("unknown subscription voice {name:?}; choose from: arbor, breeze, cove, ember, juniper, maple, sol, spruce, vale").into())
    }
}
pub fn call_request(offer: &str, config: &Config) -> Result<Value, Error> {
    config.validate()?;
    Ok(
        json!({"sdp":offer,"session":{"model":config.model,"instructions":config.instructions,"audio":{"output":{"voice":resolve_voice(&config.voice)?}},"delegation":{"type":"client","ack_filler":false}}}),
    )
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub delegation_id: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub transcript_id: String,
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub audio: Vec<u8>,
    #[serde(default)]
    pub audio_epoch: u64,
    #[serde(default)]
    pub final_: bool,
}
pub fn parse_event(raw: &[u8]) -> Result<Event, Error> {
    let v: Value = serde_json::from_slice(raw)?;
    let kind = get(&v, "type");
    let item = &v["item"];
    let mut event = Event {
        kind: kind.into(),
        role: get(&v, "role").into(),
        text: ["text", "transcript", "delta"]
            .into_iter()
            .map(|key| get(&v, key))
            .find(|text| !text.is_empty())
            .unwrap_or_default()
            .into(),
        transcript_id: get(&v, "item_id").into(),
        ..Event::default()
    };
    if event.transcript_id.is_empty() && get(item, "type") != "delegation" {
        event.transcript_id = get(item, "id").into();
    }
    event.item_id = event.transcript_id.clone();
    let (role, final_) = match kind {
        "conversation.input_transcript.delta"
        | "conversation.item.input_audio_transcription.delta"
        | "input_transcript.added" => ("user", false),
        "conversation.input_transcript.turn_marked"
        | "conversation.item.input_audio_transcription.completed" => ("user", true),
        "conversation.output_transcript.delta"
        | "response.text.delta"
        | "response.output_text.delta"
        | "response.output_audio_transcript.delta"
        | "output_transcript.added" => ("assistant", false),
        "response.text.done"
        | "response.output_text.done"
        | "response.output_audio_transcript.done" => ("assistant", true),
        _ => ("", false),
    };
    if !role.is_empty() {
        event.role = role.into();
        event.final_ = final_;
        if !final_ && event.text.is_empty() {
            event.text = get(item, "text").into();
        }
    }
    match kind {
        "session.closed" => event.text = get(&v, "reason").into(),
        "turn.done" => {
            event.role = get(&v["turn"], "role").into();
            event.text = get(&v["turn"], "transcript").into();
            event.transcript_id = get(&v["turn"], "id").into();
            event.final_ = true;
        }
        "error" if event.text.is_empty() => event.text = get(&v["error"], "message").into(),
        "input_transcript.added" | "output_transcript.added" => event.transcript_id.clear(),
        "delegation.created" => {
            if get(item, "type") == "delegation" {
                if get(item, "target") != "client" || get(item, "id").is_empty() {
                    return Ok(Event::default());
                }
                event.delegation_id = get(item, "id").into();
                event.prompt = item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|value| get(value, "type") == "input_text")
                    .map(|value| get(value, "text"))
                    .collect::<String>();
                if event.prompt.trim().is_empty() {
                    return Ok(Event::default());
                }
            } else {
                let delegation = &v["delegation"];
                if !matches!(get(delegation, "target"), "" | "client") {
                    return Ok(Event::default());
                }
                event.delegation_id = get(delegation, "id").into();
                event.prompt = get(delegation, "input").into();
                if event.prompt.is_empty() {
                    event.prompt = get(delegation, "prompt").into();
                }
            }
        }
        _ => {}
    }
    Ok(event)
}
fn get<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}
pub fn validate_message(text: &str) -> Result<(), Error> {
    if text.trim().is_empty() {
        return Err("realtime message is empty".into());
    }
    if text.len() > 8192 {
        return Err("realtime message exceeds 8 KiB".into());
    }
    Ok(())
}
pub(crate) fn call_id(location: &str) -> Result<String, Error> {
    let path = location.split('?').next().unwrap_or_default();
    for part in path.rsplit('/') {
        if part.starts_with("rtc_") && part.len() > 4 || uuid::Uuid::parse_str(part).is_ok() {
            return Ok(part.into());
        }
    }
    Err("realtime call response has no call ID".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegates_only_client_items_and_normalizes_transcripts() {
        let event=parse_event(br#"{"type":"delegation.created","item":{"type":"delegation","id":"d","target":"client","content":[{"type":"input_text","text":"do "},{"type":"input_text","text":"work"}]}}"#).unwrap();
        assert_eq!(
            (event.delegation_id.as_str(), event.prompt.as_str()),
            ("d", "do work")
        );
        assert_eq!(
            parse_event(
                br#"{"type":"delegation.created","delegation":{"target":"server","id":"d"}}"#
            )
            .unwrap()
            .kind,
            ""
        );
        let event=parse_event(br#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"hello","item_id":"i"}"#).unwrap();
        assert_eq!(event.role, "user");
        assert!(event.final_);
        assert_eq!(event.transcript_id, "i");
    }
    #[test]
    fn endpoints_and_voice_names_are_not_guessed() {
        assert_eq!(resolve_voice(" Cov ").unwrap(), "cove");
        assert!(resolve_voice("alloy").is_err());
        let mut config = Config {
            base_url: "https://evil.example".into(),
            ..Config::default()
        };
        assert!(config.validate().is_err());
        config.base_url = "http://127.0.0.1:123".into();
        assert!(config.validate().is_ok());
        assert_eq!(call_id("/v1/live/rtc_abc").unwrap(), "rtc_abc");
        assert!(call_id("/bad").is_err());
    }
}
