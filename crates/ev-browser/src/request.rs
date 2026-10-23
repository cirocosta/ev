use crate::{Result, err};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub direction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tab: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub interactive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde predicate signature"
)]
fn is_false(v: &bool) -> bool {
    !*v
}
impl Request {
    pub fn parse(value: &Value) -> Result<Self> {
        if serde_json::to_vec(value)
            .map_err(|_| err("invalid browser arguments"))?
            .len()
            > 16 << 10
        {
            return Err(err("browser arguments exceed 16 KiB; send less text"));
        }
        let request: Self =
            serde_json::from_value(value.clone()).map_err(|_| err("invalid browser arguments"))?;
        let (allowed, required) = match request.action.as_str() {
            "open" | "tab_new" => ("url snapshot", "url"),
            "snapshot" => ("selector interactive", ""),
            "click" => ("selector snapshot", "selector"),
            "fill" | "select" => ("selector text snapshot", "selector text"),
            "press" => ("text snapshot", "text"),
            "scroll" => ("selector direction amount snapshot", "direction"),
            "wait" => ("selector text url timeout_ms snapshot", ""),
            "read" => ("selector", ""),
            "screenshot" | "tabs" | "console" | "errors" | "close" => ("", ""),
            "tab_switch" => ("tab snapshot", "tab"),
            "tab_close" => ("tab", "tab"),
            "viewport" => ("width height snapshot", "width height"),
            "back" | "forward" | "reload" => ("snapshot", ""),
            _ => {
                return Err(err(format!(
                    "unknown browser action {:?}; use open to begin",
                    request.action
                )));
            }
        };
        let object = value
            .as_object()
            .ok_or_else(|| err("browser arguments must be an object"))?;
        for (key, value) in object {
            if value.is_null() || key != "action" && !allowed.split_whitespace().any(|s| s == key) {
                return Err(err(format!(
                    "{} does not accept {key}; omit it",
                    request.action
                )));
            }
        }
        for key in required.split_whitespace() {
            if !object.contains_key(key) {
                return Err(err(format!("{} requires {key}", request.action)));
            }
        }
        request.validate()?;
        Ok(request)
    }
    fn validate(&self) -> Result<()> {
        if !(self.url.is_empty() || self.action == "wait" && self.url.starts_with("**/")) {
            validate_url(&self.url)?;
        }
        match self.action.as_str() {
            "open" | "tab_new" => validate_url(&self.url)?,
            "click" | "fill" | "select" if self.selector.trim().is_empty() => {
                return Err(err("selector must be a snapshot @ref or CSS selector"));
            }
            "press" if self.text.as_ref().is_none_or(|s| s.trim().is_empty()) => {
                return Err(err(
                    "press requires text naming a key, such as Enter or Control+a",
                ));
            }
            "scroll"
                if !matches!(self.direction.as_str(), "up" | "down" | "left" | "right")
                    || self.amount.is_some_and(|n| !(1..=10_000).contains(&n)) =>
            {
                return Err(err(
                    "scroll requires direction up/down/left/right and amount between 1 and 10000",
                ));
            }
            "viewport"
                if self.width.is_none_or(|n| !(240..=2560).contains(&n))
                    || self.height.is_none_or(|n| !(240..=2560).contains(&n)) =>
            {
                return Err(err(
                    "viewport width and height must be between 240 and 2560",
                ));
            }
            "tab_switch" | "tab_close" if self.tab.trim().is_empty() => {
                return Err(err("tab requires an id from tabs"));
            }
            "wait" => {
                let count = usize::from(!self.selector.is_empty())
                    + usize::from(self.text.as_ref().is_some_and(|s| !s.is_empty()))
                    + usize::from(!self.url.is_empty());
                if count != 1 {
                    return Err(err(
                        "wait requires exactly one of selector, text, or url; prefer a specific page condition",
                    ));
                }
                if self.selector.trim().starts_with('@') {
                    return Err(err(
                        "wait needs a CSS selector, not a snapshot @ref; use text or url to wait for page state",
                    ));
                }
                if self.timeout_ms.is_some_and(|n| n == 0 || n > 30_000) {
                    return Err(err(
                        "timeout_ms must be between 1 and 30000, or omitted for 10000",
                    ));
                }
            }
            _ => (),
        }
        Ok(())
    }
    pub fn effect(&self) -> Option<String> {
        if matches!(
            self.action.as_str(),
            "snapshot" | "wait" | "read" | "screenshot" | "tabs" | "console" | "errors"
        ) {
            None
        } else {
            Some(
                format!(
                    "browser {} {} {} {}",
                    self.action, self.url, self.selector, self.tab
                )
                .trim()
                .to_string(),
            )
        }
    }
    pub(crate) fn observe(&self) -> bool {
        self.snapshot.unwrap_or(matches!(
            self.action.as_str(),
            "open" | "click" | "press" | "back" | "forward" | "reload" | "tab_new" | "tab_switch"
        ))
    }
}
fn validate_url(address: &str) -> Result<()> {
    let url = url::Url::parse(address)
        .map_err(|_| err("use an absolute http:// or https:// URL (localhost is supported)"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(err(
            "use an absolute http:// or https:// URL (localhost is supported)",
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn invalid_arguments_fail_before_browser_start() {
        for value in [
            json!({"action":"read","url":"http://localhost"}),
            json!({"action":"fill","selector":"input"}),
            json!({"action":"wait","selector":"@e1"}),
            json!({"action":"open","url":"file:///etc/passwd"}),
            json!({"action":"viewport","width":0,"height":720}),
            json!({"action":"snapshot","snapshot":null}),
        ] {
            assert!(Request::parse(&value).is_err(), "{value}");
        }
    }
    #[test]
    fn empty_fill_is_a_valid_effect() {
        let request = Request::parse(&json!({"action":"fill","selector":"#a","text":""})).unwrap();
        assert!(request.effect().is_some());
        assert!(
            Request::parse(&json!({"action":"read"}))
                .unwrap()
                .effect()
                .is_none()
        );
    }
}
