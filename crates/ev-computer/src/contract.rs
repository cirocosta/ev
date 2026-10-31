//! The accessibility-first computer contract. This is not wired to the legacy tool.
//!
//! `timeout_ms` is the overall operation deadline. Match modes are `exact` or
//! `contains` (case-insensitive). State predicates use a state name and boolean.
//! Physical coordinates are logical points in `screen` or `window` space; the
//! latter requires a window handle, while screen coordinates forbid one.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const REQUEST_LIMIT: usize = 16 * 1024;
const DETAILS_LIMIT: usize = 4096;

fn coordinate<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let number = serde_json::Number::deserialize(deserializer)?;
    number
        .as_f64()
        .ok_or_else(|| serde::de::Error::custom("invalid coordinate"))
}

fn timeout() -> u32 {
    10_000
}
fn display_depth() -> u32 {
    3
}
fn search_depth() -> u32 {
    20
}
fn one() -> u32 {
    1
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    #[default]
    Exact,
    Contains,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Skeleton,
    Subtree,
    Interactive,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    Screen,
    Window,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Enabled,
    Visible,
    Checked,
}
/// A live state must equal `value`; false expresses a negated predicate.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    pub state: State,
    pub value: bool,
}

/// Requests use `ref` for an element reference and `match` for the match mode.
/// Always use `Request::parse` at the wire boundary: direct deserialization and
/// construction produce unvalidated requests.
/// `app` and `title` in `wait_window` are match strings; `app` in `launch`
/// is a desktop entry or platform app identifier. Depth and timeout are integers.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Diagnostics {},
    Windows {},
    WaitWindow {
        #[serde(skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(rename = "match", default)]
        matching: Match,
        #[serde(default = "timeout")]
        timeout_ms: u32,
    },
    Snapshot {
        window: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        root: Option<String>,
        #[serde(default)]
        mode: Mode,
        #[serde(default = "display_depth")]
        depth: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        child_offset: Option<u32>,
        #[serde(default = "timeout")]
        timeout_ms: u32,
    },
    Find {
        window: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        root: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(rename = "match", default)]
        matching: Match,
        #[serde(default = "search_depth")]
        depth: u32,
        #[serde(default = "timeout")]
        timeout_ms: u32,
    },
    Wait {
        window: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        root: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(rename = "match", default)]
        matching: Match,
        #[serde(skip_serializing_if = "Option::is_none")]
        predicate: Option<Predicate>,
        #[serde(default = "search_depth")]
        depth: u32,
        #[serde(default = "timeout")]
        timeout_ms: u32,
    },
    Get {
        #[serde(rename = "ref")]
        element: String,
    },
    Click {
        #[serde(rename = "ref")]
        element: String,
    },
    ContextMenu {
        #[serde(rename = "ref")]
        element: String,
    },
    Toggle {
        #[serde(rename = "ref")]
        element: String,
    },
    Check {
        #[serde(rename = "ref")]
        element: String,
    },
    Uncheck {
        #[serde(rename = "ref")]
        element: String,
    },
    Select {
        #[serde(rename = "ref")]
        element: String,
    },
    Expand {
        #[serde(rename = "ref")]
        element: String,
    },
    Collapse {
        #[serde(rename = "ref")]
        element: String,
    },
    FocusElement {
        #[serde(rename = "ref")]
        element: String,
    },
    ScrollIntoView {
        #[serde(rename = "ref")]
        element: String,
    },
    Type {
        #[serde(rename = "ref")]
        element: String,
        text: String,
    },
    SetValue {
        #[serde(rename = "ref")]
        element: String,
        text: String,
    },
    Scroll {
        #[serde(rename = "ref")]
        element: String,
        direction: Direction,
        #[serde(default = "one")]
        steps: u32,
    },
    Press {
        key: String,
    },
    PhysicalClick {
        space: Space,
        #[serde(skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        #[serde(deserialize_with = "coordinate")]
        x: f64,
        #[serde(deserialize_with = "coordinate")]
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u32,
    },
    PhysicalScroll {
        space: Space,
        #[serde(skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        #[serde(deserialize_with = "coordinate")]
        x: f64,
        #[serde(deserialize_with = "coordinate")]
        y: f64,
        direction: Direction,
        #[serde(default = "one")]
        steps: u32,
    },
    PhysicalType {
        text: String,
    },
    Launch {
        app: String,
    },
    CloseApp {
        window: String,
    },
    FocusWindow {
        window: String,
    },
    Screenshot {
        #[serde(skip_serializing_if = "Option::is_none")]
        window: Option<String>,
    },
}

impl Request {
    /// Parse and validate before any effect. All string limits are UTF-8 bytes.
    #[allow(clippy::items_after_statements)]
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > REQUEST_LIMIT {
            return Err("request exceeds 16 KiB".into());
        }
        // serde Option accepts explicit null; this contract does not.
        let value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        fn has_null(v: &Value) -> bool {
            match v {
                Value::Null => true,
                Value::Array(a) => a.iter().any(has_null),
                Value::Object(o) => o.values().any(has_null),
                _ => false,
            }
        }
        if has_null(&value) {
            return Err("null is not accepted".into());
        }
        // Deserialize the original bytes so duplicate fields are rejected.
        let request: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        request.validate()?;
        Ok(request)
    }
    #[allow(clippy::too_many_lines, clippy::ref_option)]
    fn validate(&self) -> Result<(), String> {
        fn string(s: &str, max: usize, empty: bool) -> Result<(), String> {
            if (!empty && s.is_empty()) || s.len() > max || s.contains('\0') {
                Err("invalid string length or NUL".into())
            } else {
                Ok(())
            }
        }
        fn optional(s: &Option<String>, max: usize) -> Result<(), String> {
            if let Some(s) = s {
                string(s, max, false)?;
            }
            Ok(())
        }
        fn deadline(n: u32) -> Result<(), String> {
            if (1..=30_000).contains(&n) {
                Ok(())
            } else {
                Err("timeout_ms must be 1..30000".into())
            }
        }
        fn search(
            window: &str,
            root: &Option<String>,
            role: &Option<String>,
            name: &Option<String>,
            depth: u32,
            time: u32,
        ) -> Result<(), String> {
            string(window, 512, false)?;
            optional(root, 512)?;
            optional(role, 512)?;
            optional(name, 512)?;
            if role.is_none() && name.is_none() {
                return Err("role or name is required".into());
            }
            if !(1..=50).contains(&depth) {
                return Err("search depth must be 1..50".into());
            }
            deadline(time)
        }
        fn position(space: &Space, window: &Option<String>, x: f64, y: f64) -> Result<(), String> {
            optional(window, 512)?;
            if matches!(space, Space::Window) != window.is_some()
                || !x.is_finite()
                || !y.is_finite()
                || x.abs() > 100_000.0
                || y.abs() > 100_000.0
                || (matches!(space, Space::Window) && (x < 0.0 || y < 0.0))
            {
                return Err("invalid coordinate space, window or coordinates".into());
            }
            Ok(())
        }
        match self {
            Self::Diagnostics {} | Self::Windows {} => Ok(()),
            Self::WaitWindow {
                app,
                title,
                timeout_ms,
                ..
            } => {
                optional(app, 512)?;
                optional(title, 512)?;
                if app.is_none() && title.is_none() {
                    return Err("app or title is required".into());
                }
                deadline(*timeout_ms)
            }
            Self::Snapshot {
                window,
                root,
                mode,
                depth,
                child_offset,
                timeout_ms,
            } => {
                string(window, 512, false)?;
                optional(root, 512)?;
                if !(1..=20).contains(depth) {
                    return Err("display depth must be 1..20".into());
                }
                if *mode == Mode::Subtree && root.is_none()
                    || child_offset.is_some()
                        && !(*mode == Mode::Subtree && root.is_some() && *depth == 1)
                {
                    return Err(
                        "subtree requires root; child_offset requires rooted subtree depth 1"
                            .into(),
                    );
                }
                deadline(*timeout_ms)
            }
            Self::Find {
                window,
                root,
                role,
                name,
                depth,
                timeout_ms,
                ..
            }
            | Self::Wait {
                window,
                root,
                role,
                name,
                depth,
                timeout_ms,
                ..
            } => search(window, root, role, name, *depth, *timeout_ms),
            Self::Get { element }
            | Self::Click { element }
            | Self::ContextMenu { element }
            | Self::Toggle { element }
            | Self::Check { element }
            | Self::Uncheck { element }
            | Self::Select { element }
            | Self::Expand { element }
            | Self::Collapse { element }
            | Self::FocusElement { element }
            | Self::ScrollIntoView { element } => string(element, 512, false),
            Self::Type { element, text } => {
                string(element, 512, false)?;
                string(text, 4096, false)
            }
            Self::SetValue { element, text } => {
                string(element, 512, false)?;
                string(text, 4096, true)
            }
            Self::Scroll { element, steps, .. } => {
                string(element, 512, false)?;
                if !(1..=10).contains(steps) {
                    return Err("steps must be 1..10".into());
                }
                Ok(())
            }
            Self::Press { key } => {
                string(key, 512, false)?;
                let key = key
                    .split('+')
                    .map(|part| {
                        if part.eq_ignore_ascii_case("ctrl") {
                            "control"
                        } else {
                            part
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("+");
                crate::input::key_inputs(&key).map_err(|e| e.to_string())?;
                Ok(())
            }
            Self::PhysicalClick {
                space,
                window,
                x,
                y,
                count,
                ..
            } => {
                position(space, window, *x, *y)?;
                if !(1..=2).contains(count) {
                    return Err("count must be 1..2".into());
                }
                Ok(())
            }
            Self::PhysicalScroll {
                space,
                window,
                x,
                y,
                steps,
                ..
            } => {
                position(space, window, *x, *y)?;
                if !(1..=10).contains(steps) {
                    return Err("steps must be 1..10".into());
                }
                Ok(())
            }
            Self::PhysicalType { text } => string(text, 4096, false),
            Self::Launch { app } => string(app, 512, false),
            Self::CloseApp { window } | Self::FocusWindow { window } => string(window, 512, false),
            Self::Screenshot { window } => optional(window, 512),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    NotDelivered,
    DeliveredUnverified,
    DeliveredVerified,
    Uncertain,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidArgs,
    Unsupported,
    PermissionDenied,
    NoDesktop,
    WindowNotFound,
    AppNotFound,
    ElementNotFound,
    Ambiguous,
    StaleRef,
    Timeout,
    Cancelled,
    LimitExceeded,
    ActionFailed,
    Internal,
}

/// The optional details object is limited to 4096 encoded bytes. For incomplete
/// empty searches, put partial counts and reason there; do not publish a ref map
/// for a failed observation or a timed-out wait with no returned matches.
#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
pub struct Envelope(Response);

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
enum Response {
    Success {
        ok: bool,
        action: String,
        data: Map<String, Value>,
    },
    Failure {
        ok: bool,
        action: Option<String>,
        error: Failure,
    },
}
#[derive(Clone, Debug, Serialize)]
pub struct Failure {
    code: ErrorCode,
    message: String,
    delivery: Delivery,
    retry_safe: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
}
impl Envelope {
    /// Payload fields must not override delivery metadata.
    pub fn success(
        action: impl Into<String>,
        delivery: Delivery,
        retry_safe: bool,
        mut data: Map<String, Value>,
    ) -> Result<Self, String> {
        if data.contains_key("delivery") || data.contains_key("retry_safe") {
            return Err("reserved delivery metadata".into());
        }
        data.insert(
            "delivery".into(),
            serde_json::to_value(delivery).map_err(|e| e.to_string())?,
        );
        data.insert("retry_safe".into(), Value::Bool(retry_safe));
        Ok(Self(Response::Success {
            ok: true,
            action: action.into(),
            data,
        }))
    }
    pub fn failure(
        action: Option<String>,
        code: ErrorCode,
        message: impl Into<String>,
        delivery: Delivery,
        retry_safe: bool,
        details: Option<Value>,
    ) -> Result<Self, String> {
        if let Some(ref d) = details
            && (!d.is_object()
                || serde_json::to_vec(d).map_err(|e| e.to_string())?.len() > DETAILS_LIMIT)
        {
            return Err("details must be an object of at most 4096 bytes".into());
        }
        Ok(Self(Response::Failure {
            ok: false,
            action,
            error: Failure {
                code,
                message: message.into(),
                delivery,
                retry_safe,
                details,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_action_has_a_strict_shape() {
        let cases = [
            r#"{"action":"diagnostics"}"#,
            r#"{"action":"windows"}"#,
            r#"{"action":"wait_window","app":"editor"}"#,
            r#"{"action":"snapshot","window":"w"}"#,
            r#"{"action":"find","window":"w","name":"x"}"#,
            r#"{"action":"wait","window":"w","role":"button","predicate":{"state":"enabled","value":false}}"#,
            r#"{"action":"get","ref":"@1:1"}"#,
            r#"{"action":"click","ref":"@1:1"}"#,
            r#"{"action":"context_menu","ref":"@1:1"}"#,
            r#"{"action":"toggle","ref":"@1:1"}"#,
            r#"{"action":"check","ref":"@1:1"}"#,
            r#"{"action":"uncheck","ref":"@1:1"}"#,
            r#"{"action":"select","ref":"@1:1"}"#,
            r#"{"action":"expand","ref":"@1:1"}"#,
            r#"{"action":"collapse","ref":"@1:1"}"#,
            r#"{"action":"focus_element","ref":"@1:1"}"#,
            r#"{"action":"scroll_into_view","ref":"@1:1"}"#,
            r#"{"action":"type","ref":"@1:1","text":"x"}"#,
            r#"{"action":"set_value","ref":"@1:1","text":""}"#,
            r#"{"action":"scroll","ref":"@1:1","direction":"up"}"#,
            r#"{"action":"press","key":"Ctrl+L"}"#,
            r#"{"action":"physical_click","space":"screen","x":0,"y":0}"#,
            r#"{"action":"physical_scroll","space":"window","window":"w","x":0,"y":0,"direction":"down"}"#,
            r#"{"action":"physical_type","text":"x"}"#,
            r#"{"action":"launch","app":"editor"}"#,
            r#"{"action":"close_app","window":"w"}"#,
            r#"{"action":"focus_window","window":"w"}"#,
            r#"{"action":"screenshot"}"#,
        ];
        for s in cases {
            let parsed = Request::parse(s.as_bytes()).unwrap_or_else(|e| panic!("{s}: {e}"));
            assert_eq!(
                Request::parse(&serde_json::to_vec(&parsed).unwrap()).unwrap(),
                parsed
            );
            let bad = s.replacen('{', "{\"unexpected\":1,", 1);
            assert!(Request::parse(bad.as_bytes()).is_err(), "{bad}");
            let bad = s.replacen('{', "{\"unexpected\":null,", 1);
            assert!(Request::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        for s in [
            r"{}",
            r#"{"action":"bad"}"#,
            r#"{"action":"windows","action":"windows"}"#,
            r#"{"action":"find","window":"w"}"#,
            r#"{"action":"click","ref":null}"#,
            r#"{"action":"click","ref":42}"#,
            r#"{"action":"wait","window":"w","name":"n","predicate":{"state":"visible","value":null}}"#,
        ] {
            assert!(Request::parse(s.as_bytes()).is_err(), "{s}");
        }
    }
    #[test]
    fn limits_defaults_and_conditional_fields() {
        let snapshot = Request::parse(br#"{"action":"snapshot","window":"w"}"#).unwrap();
        assert!(matches!(
            snapshot,
            Request::Snapshot {
                mode: Mode::Skeleton,
                depth: 3,
                timeout_ms: 10000,
                ..
            }
        ));
        let find = Request::parse(br#"{"action":"find","window":"w","name":"x"}"#).unwrap();
        assert!(matches!(
            find,
            Request::Find {
                matching: Match::Exact,
                depth: 20,
                timeout_ms: 10000,
                ..
            }
        ));
        for (s, valid) in [
            (
                r#"{"action":"snapshot","window":"w","mode":"subtree","root":"r","depth":1,"child_offset":0}"#,
                true,
            ),
            (
                r#"{"action":"snapshot","window":"w","mode":"subtree","root":"r","child_offset":0}"#,
                false,
            ),
            (
                r#"{"action":"snapshot","window":"w","child_offset":0}"#,
                false,
            ),
            (
                r#"{"action":"snapshot","window":"w","mode":"subtree"}"#,
                false,
            ),
            (
                r#"{"action":"snapshot","window":"w","depth":20,"timeout_ms":30000}"#,
                true,
            ),
            (r#"{"action":"snapshot","window":"w","depth":21}"#, false),
            (
                r#"{"action":"find","window":"w","name":"x","depth":50,"timeout_ms":1}"#,
                true,
            ),
            (
                r#"{"action":"find","window":"w","name":"x","depth":51}"#,
                false,
            ),
            (
                r#"{"action":"find","window":"w","name":"x","timeout_ms":0}"#,
                false,
            ),
            (
                r#"{"action":"scroll","ref":"r","direction":"up","steps":10}"#,
                true,
            ),
            (
                r#"{"action":"scroll","ref":"r","direction":"up","steps":11}"#,
                false,
            ),
            (
                r#"{"action":"physical_click","space":"screen","window":"w","x":0,"y":0}"#,
                false,
            ),
            (
                r#"{"action":"physical_click","space":"window","x":0,"y":0}"#,
                false,
            ),
        ] {
            assert_eq!(Request::parse(s.as_bytes()).is_ok(), valid, "{s}");
        }
        for (n, valid) in [(256, true), (257, false)] {
            let v = json!({"action":"find", "window":"w", "name":"é".repeat(n)}).to_string();
            assert_eq!(Request::parse(v.as_bytes()).is_ok(), valid);
        }
        for (n, valid) in [(2048, true), (2049, false)] {
            let v = json!({"action":"set_value", "ref":"r", "text":"é".repeat(n)}).to_string();
            assert_eq!(Request::parse(v.as_bytes()).is_ok(), valid);
        }
        let mut padded = br#"{"action":"windows"}"#.to_vec();
        padded.resize(16384, b' ');
        assert!(Request::parse(&padded).is_ok());
        padded.push(b' ');
        assert!(Request::parse(&padded).is_err());
    }
    #[test]
    fn envelope_examples_and_partial_results() {
        let success =
            Envelope::success("check", Delivery::DeliveredVerified, false, Map::new()).unwrap();
        assert_eq!(
            serde_json::to_value(success).unwrap(),
            json!({"ok":true,"action":"check","data":{"delivery":"delivered_verified","retry_safe":false}})
        );
        let noop = Envelope::success(
            "check",
            Delivery::NotDelivered,
            true,
            Map::from_iter([("already_satisfied".into(), json!(true))]),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(noop).unwrap(),
            json!({"ok":true,"action":"check","data":{"delivery":"not_delivered","retry_safe":true,"already_satisfied":true}})
        );
        let err = Envelope::failure(
            Some("click".into()),
            ErrorCode::StaleRef,
            "Take a new snapshot",
            Delivery::NotDelivered,
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(err).unwrap(),
            json!({"ok":false,"action":"click","error":{"code":"STALE_REF","message":"Take a new snapshot","delivery":"not_delivered","retry_safe":true}})
        );
        let partial = Envelope::success(
            "find",
            Delivery::NotDelivered,
            true,
            Map::from_iter([
                ("complete".into(), json!(false)),
                ("matches".into(), json!(["@1:0"])),
            ]),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(partial).unwrap()["data"]["complete"],
            false
        );
        let err = Envelope::failure(
            Some("wait".into()),
            ErrorCode::Timeout,
            "deadline",
            Delivery::NotDelivered,
            true,
            Some(json!({"visited":5,"returned":0,"complete":false,"reason":"deadline"})),
        )
        .unwrap();
        let result = serde_json::to_value(err).unwrap();
        assert!(result.get("data").is_none());
        assert!(result["error"]["details"].get("generation").is_none());
        assert!(
            Envelope::failure(
                None,
                ErrorCode::LimitExceeded,
                "limit",
                Delivery::NotDelivered,
                true,
                Some(json!({"x":"x".repeat(4096)}))
            )
            .is_err()
        );
    }
}
