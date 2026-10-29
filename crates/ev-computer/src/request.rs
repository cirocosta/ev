use crate::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub action: String,
    pub window: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<bool>,
    pub x: f64,
    pub y: f64,
    pub to_x: f64,
    pub to_y: f64,
    pub button: String,
    pub count: u32,
    pub direction: String,
    pub amount: u32,
    pub key: String,
    pub text: String,
    pub screen_x: f64,
    pub screen_y: f64,
    pub width: f64,
    pub height: f64,
}
impl Request {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() > 16 << 10 {
            return Err("computer arguments exceed 16 KiB; send less text".into());
        }
        let fields: serde_json::Map<String, Value> = serde_json::from_slice(data)?;
        let action = fields
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (required, optional) = match action {
            "diagnostics" | "windows" => ("", ""),
            "screenshot" => ("window", ""),
            "focus" => ("window", "screenshot"),
            "move" => ("window x y", "focus screenshot"),
            "click" => ("window x y", "button count focus screenshot"),
            "drag" => ("window x y to_x to_y", "focus screenshot"),
            "scroll" => ("window x y direction", "amount focus screenshot"),
            "press" => ("window key", "focus screenshot"),
            "type" => ("window text", "focus screenshot"),
            "bounds" => ("window screen_x screen_y width height", ""),
            _ => return Err("unknown computer action; start with diagnostics or windows".into()),
        };
        for (key, value) in &fields {
            if value.is_null()
                || key != "action"
                    && !required
                        .split_whitespace()
                        .chain(optional.split_whitespace())
                        .any(|allowed| allowed == key)
            {
                return Err(format!(
                    "computer action does not accept {key} or null values; omit irrelevant fields"
                )
                .into());
            }
        }
        for key in required.split_whitespace() {
            if !fields.contains_key(key) {
                return Err(format!("computer action requires {key}").into());
            }
        }
        for key in ["count", "amount"] {
            if fields.get(key) == Some(&Value::from(0)) {
                return Err(format!(
                    "{key} must be positive when supplied; omit it for the default"
                )
                .into());
            }
        }
        let request: Self = serde_json::from_slice(data)?;
        request.validate()?;
        Ok(request)
    }
    pub fn validate(&self) -> Result<(), Error> {
        if !matches!(
            self.action.as_str(),
            "diagnostics"
                | "windows"
                | "screenshot"
                | "focus"
                | "move"
                | "click"
                | "drag"
                | "scroll"
                | "press"
                | "type"
                | "bounds"
        ) {
            return Err("unknown computer action".into());
        }
        let input = matches!(
            self.action.as_str(),
            "move" | "click" | "drag" | "scroll" | "press" | "type"
        );
        if self.focus.is_some() && !input
            || self.screenshot.is_some() && !(input || self.action == "focus")
        {
            return Err("focus/screenshot options are not supported for this action".into());
        }
        if !matches!(self.action.as_str(), "diagnostics" | "windows")
            && (self.window.is_empty() || self.window.len() > 128)
        {
            return Err("window must be a reference from computer windows".into());
        }
        for value in [
            self.x,
            self.y,
            self.to_x,
            self.to_y,
            self.screen_x,
            self.screen_y,
            self.width,
            self.height,
        ] {
            if !value.is_finite() || value.abs() > 100_000.0 {
                return Err(
                    "coordinates must be finite screen points between -100000 and 100000".into(),
                );
            }
        }
        if [self.x, self.y, self.to_x, self.to_y]
            .iter()
            .any(|value| *value < 0.0)
        {
            return Err("pointer coordinates must be nonnegative window-local points".into());
        }
        match self.action.as_str() {
            "click" if !matches!(self.button.as_str(),""|"left"|"right")||self.count>2 => return Err("button must be left or right; count must be 1 or 2, or omitted for 1".into()),
            "scroll" if !matches!(self.direction.as_str(),"up"|"down"|"left"|"right")||self.amount>2000 => return Err("scroll needs direction up/down/left/right and amount 1..2000 (default 600)".into()),
            "press" => { crate::input::key_inputs(&self.key)?; },
            "type" if self.text.is_empty()||self.text.len()>4096||self.text.contains('\0') => return Err("type needs 1..4096 bytes of UTF-8 text without NUL; it does not use the clipboard".into()),
            "bounds" if !(100.0..=8192.0).contains(&self.width)||!(100.0..=8192.0).contains(&self.height) => return Err("window width and height must be 100..8192 points".into()),
            _ => {},
        }
        Ok(())
    }
    pub fn effect(&self) -> Option<String> {
        if matches!(
            self.action.as_str(),
            "diagnostics" | "windows" | "screenshot"
        ) {
            None
        } else {
            Some(format!(
                "computer {} window {}{} (shared desktop; input is not sandboxed)",
                self.action,
                self.window,
                if self.focus == Some(true) {
                    " with initial focus"
                } else {
                    ""
                }
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_action_shape_precedes_effect() {
        for invalid in [
            r#"{"action":"click","window":"w","x":0}"#,
            r#"{"action":"windows","text":"secret"}"#,
            r#"{"action":"click","window":"w","x":0,"y":0,"count":0}"#,
            r#"{"action":"screenshot","window":null}"#,
            r#"{"action":"click","window":"w","x":0,"y":0,"count":-1}"#,
        ] {
            assert!(Request::parse(invalid.as_bytes()).is_err(), "{invalid}");
        }
        let valid = Request::parse(br#"{"action":"click","window":"w","x":0,"y":0}"#).unwrap();
        assert!(valid.effect().unwrap().contains("click window w"));
        assert!(
            Request::parse(br#"{"action":"windows"}"#)
                .unwrap()
                .effect()
                .is_none()
        );
    }
    #[test]
    fn combined_input_options_parse_without_weakening_other_actions() {
        for valid in [
            r#"{"action":"type","window":"w","text":"hello","focus":true,"screenshot":true}"#,
            r#"{"action":"focus","window":"w","screenshot":true}"#,
        ] {
            assert!(Request::parse(valid.as_bytes()).is_ok(), "{valid}");
        }
        for invalid in [
            r#"{"action":"windows","focus":false}"#,
            r#"{"action":"screenshot","window":"w","screenshot":false}"#,
            r#"{"action":"bounds","window":"w","screen_x":0,"screen_y":0,"width":200,"height":100,"focus":true}"#,
            r#"{"action":"type","window":"w","text":"hello","focus":"true"}"#,
            r#"{"action":"type","window":"w","text":"hello","screenshot":null}"#,
        ] {
            assert!(Request::parse(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }
    #[test]
    fn direct_validation_rejects_irrelevant_option_presence() {
        for action in ["diagnostics", "windows", "screenshot", "bounds"] {
            let request = Request {
                action: action.into(),
                window: "w".into(),
                focus: Some(false),
                ..Request::default()
            };
            assert!(request.validate().is_err(), "{action}");
        }
        let request =
            Request::parse(br#"{"action":"type","window":"w","text":"private","focus":true}"#)
                .unwrap();
        let effect = request.effect().unwrap();
        assert!(effect.contains("initial focus"));
        assert!(!effect.contains("private"));
    }
    #[test]
    fn effect_never_discloses_typed_content() {
        let value =
            Request::parse(br#"{"action":"type","window":"w","text":"private-value"}"#).unwrap();
        assert!(!value.effect().unwrap().contains("private-value"));
        assert!(Request::parse(br#"{"action":"type","window":"w","text":"\u0000"}"#).is_err());
    }
}
