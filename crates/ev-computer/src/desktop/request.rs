//! Strict model-facing requests; validation completes before native work.
use super::{Failure, Result};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const ACTIONS: &[&str] = &[
    "diagnostics",
    "windows",
    "wait_window",
    "snapshot",
    "find",
    "wait",
    "get",
    "click",
    "context_menu",
    "toggle",
    "check",
    "uncheck",
    "select",
    "expand",
    "collapse",
    "focus_element",
    "type",
    "set_value",
    "scroll",
    "scroll_into_view",
    "press",
    "physical_click",
    "physical_drag",
    "physical_scroll",
    "physical_type",
    "release_input",
    "launch",
    "close_app",
    "focus_window",
    "screenshot",
];

// drag waypoints and coordinate bounds: one source for validation and schema.
const MAX_COORDINATE: f64 = 100_000.0;
const MIN_POINTS: usize = 2;
const MAX_POINTS: usize = 16;
#[derive(Clone, Debug)]
pub struct Request {
    pub(crate) fields: serde_json::Map<String, Value>,
}
impl Request {
    #[allow(clippy::too_many_lines)] // keep the complete action validation table together.
    pub fn parse(value: &Value) -> Result<Self> {
        if serde_json::to_vec(value).map_or(true, |v| v.len() > 16 * 1024) {
            return Err(Failure::invalid("request exceeds 16 KiB"));
        }
        let fields = value
            .as_object()
            .ok_or_else(|| Failure::invalid("expected a JSON object"))?;
        let action = fields.get("action").and_then(Value::as_str).unwrap_or("");
        let (required, optional) = match action {
            // release_input is strand recovery: it reads global held-input
            // state and takes no fields.
            "diagnostics" | "windows" | "release_input" => ("", ""),
            "wait_window" => ("", "app title match pid app_path newer_than"),
            "snapshot" => (
                "window",
                "root mode depth child_offset max_nodes projection",
            ),
            "find" => (
                "window",
                "root role name match depth state max_nodes projection",
            ),
            "wait" => (
                "",
                "window ref value root role name match depth state max_nodes projection",
            ),
            "get" | "click" | "context_menu" | "toggle" | "check" | "uncheck" | "select"
            | "expand" | "collapse" | "focus_element" | "scroll_into_view" => ("ref", ""),
            "type" | "set_value" => ("ref text", ""),
            "scroll" => ("ref direction", "steps"),
            "press" => ("key", "window"),
            "physical_click" => ("x y space", "window button count"),
            "physical_drag" => ("space window points", "unverified_drop"),
            "physical_scroll" => ("x y space direction", "window steps"),
            "physical_type" => ("text", "window"),
            "launch" => ("app", ""),
            "close_app" | "focus_window" => ("window", ""),
            "screenshot" => ("", "window"),
            _ => {
                return Err(Failure::invalid(
                    "unknown action; start with diagnostics or windows",
                ));
            }
        };
        for key in required.split_whitespace() {
            if !fields.contains_key(key) {
                return Err(Failure::invalid(format!("{action} requires {key}")));
            }
        }
        for (key, value) in fields {
            if value.is_null()
                || !["action", "timeout_ms"].contains(&key.as_str())
                    && !required
                        .split_whitespace()
                        .chain(optional.split_whitespace())
                        .any(|k| k == key)
            {
                return Err(Failure::invalid(format!(
                    "{action} has an unsupported field or null value"
                )));
            }
            if ["x", "y"].contains(&key.as_str()) {
                if !value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && n.abs() <= MAX_COORDINATE)
                {
                    return Err(Failure::invalid(
                        "coordinates must be finite points within +/-100000",
                    ));
                }
            } else if key == "points" {
                let Some(points) = value.as_array() else {
                    return Err(Failure::invalid(
                        "points must be an array of {x,y} waypoints",
                    ));
                };
                if !(MIN_POINTS..=MAX_POINTS).contains(&points.len()) {
                    return Err(Failure::invalid(format!(
                        "points must contain {MIN_POINTS}..={MAX_POINTS} waypoints"
                    )));
                }
                for point in points {
                    let valid = point.as_object().is_some_and(|object| {
                        object.len() == 2
                            && [object.get("x"), object.get("y")].into_iter().all(|v| {
                                v.and_then(Value::as_f64)
                                    .is_some_and(|n| n.is_finite() && n.abs() <= MAX_COORDINATE)
                            })
                    });
                    if !valid {
                        return Err(Failure::invalid(
                            "each point must be an object with finite x and y within +/-100000",
                        ));
                    }
                }
            } else if key == "unverified_drop" {
                if value.as_bool().is_none() {
                    return Err(Failure::invalid("unverified_drop must be a boolean"));
                }
            } else if key == "pid" {
                if value
                    .as_u64()
                    .is_none_or(|n| !(1..=2_147_483_647).contains(&n))
                {
                    return Err(Failure::invalid("pid must be an integer in 1..2147483647"));
                }
            } else if key == "child_offset" {
                if value.as_u64().is_none_or(|n| n > 2_147_483_647) {
                    return Err(Failure::invalid(
                        "child_offset must be an integer in 0..2147483647",
                    ));
                }
            } else if ["depth", "steps", "count", "timeout_ms", "max_nodes"].contains(&key.as_str())
            {
                let maximum = match key.as_str() {
                    "depth" => {
                        if action == "snapshot" {
                            20
                        } else {
                            50
                        }
                    }
                    "steps" => 10,
                    "count" => 2,
                    "max_nodes" => 500,
                    _ => 30000,
                };
                if !value.as_u64().is_some_and(|n| (1..=maximum).contains(&n)) {
                    return Err(Failure::invalid(format!(
                        "{key} must be an integer in 1..{maximum}"
                    )));
                }
            } else {
                let text = value
                    .as_str()
                    .ok_or_else(|| Failure::invalid(format!("{key} must be a string")))?;
                let cap = match key.as_str() {
                    "text" => 4096,
                    // listings omit longer paths, so this cap admits every reported one.
                    "app_path" => 1024,
                    "name" | "app" | "title" | "value" => 512,
                    _ => 128,
                };
                if text.len() > cap
                    || text.contains('\0')
                    || text.is_empty() && !(key == "text" && action == "set_value")
                {
                    return Err(Failure::invalid(format!("invalid {key} length or NUL")));
                }
            }
        }
        let request = Self {
            fields: fields.clone(),
        };
        if fields.contains_key("child_offset")
            && (request.string("mode") != "subtree"
                || request.string("root").is_empty()
                || request.number("depth", 1) != 1
                || request.number("max_nodes", 500) < 2)
        {
            return Err(Failure::invalid(
                "child_offset requires subtree mode, root, depth 1 (the paging default), and max_nodes >= 2",
            ));
        }
        for (key, allowed) in [
            ("mode", &["skeleton", "subtree", "interactive"][..]),
            ("projection", &["full", "compact"][..]),
            ("match", &["exact", "contains"][..]),
            ("direction", &["up", "down", "left", "right"][..]),
            ("button", &["left", "right"][..]),
            ("space", &["screen", "window"][..]),
            (
                "state",
                &[
                    "enabled",
                    "!enabled",
                    "visible",
                    "!visible",
                    "checked",
                    "!checked",
                    "expanded",
                    "!expanded",
                    "selected",
                    "!selected",
                    "focused",
                    "!focused",
                ][..],
            ),
        ] {
            if fields.contains_key(key) && !allowed.contains(&request.string(key)) {
                return Err(Failure::invalid(format!("unsupported {key}")));
            }
        }
        if matches!(action, "find" | "wait")
            && !fields.contains_key("ref")
            && request.string("name").is_empty()
            && request.string("role").is_empty()
        {
            return Err(Failure::invalid("search requires role or name"));
        }
        // wait takes either the search form (window plus role/name) or the ref
        // form; a ref wait polls one retained node, so the search fields would
        // describe a different traversal and the two forms are exclusive.
        if action == "wait" {
            if !fields.contains_key("ref") && !fields.contains_key("window") {
                return Err(Failure::invalid("wait requires window or ref"));
            }
            if !fields.contains_key("ref") && fields.contains_key("value") {
                return Err(Failure::invalid("wait with value requires ref"));
            }
            if fields.contains_key("ref") {
                for key in [
                    "window",
                    "root",
                    "role",
                    "name",
                    "depth",
                    "max_nodes",
                    "projection",
                ] {
                    if fields.contains_key(key) {
                        return Err(Failure::invalid(format!(
                            "wait with ref takes value, match, state, and timeout_ms; remove {key}"
                        )));
                    }
                }
            }
        }
        if action == "snapshot"
            && request.string("mode") == "subtree"
            && request.string("root").is_empty()
        {
            return Err(Failure::invalid("subtree requires root"));
        }
        if action == "wait_window"
            && !["app", "title", "pid", "app_path", "newer_than"]
                .iter()
                .any(|key| fields.contains_key(*key))
        {
            return Err(Failure::invalid(
                "wait_window requires app, title, pid, app_path, or newer_than",
            ));
        }
        if action.starts_with("physical_")
            && action != "physical_type"
            && (request.string("space") == "window") == request.string("window").is_empty()
        {
            return Err(Failure::invalid(
                "window space requires window; screen space omits window",
            ));
        }
        // the XOR rule alone would admit screen space because it omits window.
        if action == "physical_drag" && request.string("space") != "window" {
            return Err(Failure::invalid("physical_drag requires window space"));
        }
        if action == "press" {
            crate::input::key_inputs(&request.chord()).map_err(|_| Failure::invalid("unsupported key chord; use Cmd/Control/Ctrl/Shift/Option/Alt and a letter, digit, Enter, Tab, Escape, Space, arrow, navigation key or F1..F12"))?;
        }
        Ok(request)
    }
    pub fn action(&self) -> &str {
        self.string("action")
    }
    /// the validated drag waypoints; validation already checked shape and bounds.
    pub(crate) fn points(&self) -> Result<Vec<crate::Point>> {
        self.fields["points"]
            .as_array()
            .ok_or_else(|| Failure::invalid("physical_drag requires points"))?
            .iter()
            .map(|point| {
                Ok(crate::Point {
                    x: point
                        .get("x")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| Failure::invalid("each point needs finite x and y"))?,
                    y: point
                        .get("y")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| Failure::invalid("each point needs finite x and y"))?,
                })
            })
            .collect()
    }
    pub(crate) fn string(&self, key: &str) -> &str {
        self.fields.get(key).and_then(Value::as_str).unwrap_or("")
    }
    pub(crate) fn number(&self, key: &str, default: u64) -> u64 {
        self.fields
            .get(key)
            .and_then(Value::as_u64)
            .unwrap_or(default)
    }
    pub(crate) fn chord(&self) -> String {
        self.string("key")
            .to_lowercase()
            .split('+')
            .map(|part| match part {
                "ctrl" => "control",
                "alt" => "option",
                part => part,
            })
            .collect::<Vec<_>>()
            .join("+")
    }
    pub fn deadline(&self) -> Instant {
        Instant::now() + Duration::from_millis(self.number("timeout_ms", 10000))
    }
    pub fn effect(&self) -> Option<String> {
        (!matches!(
            self.action(),
            "diagnostics"
                | "windows"
                | "wait_window"
                | "snapshot"
                | "find"
                | "wait"
                | "get"
                | "screenshot"
        ))
        .then(|| format!("computer {} on the shared desktop", self.action()))
    }
    pub fn schema() -> Value {
        json!({"action":{"type":"string","enum":ACTIONS},"window":{"type":"string","description":"target window; on press and physical_type an optional guard: dispatch rejects with not_delivered when that window is not focused; retry only after re-verifying focus"},"ref":{"type":"string","description":"a retained @GENERATION:INDEX entry; on wait, ref polls this node each poll and excludes the search fields"},"root":{"type":"string"},"mode":{"type":"string","enum":["skeleton","subtree","interactive"]},"projection":{"type":"string","enum":["full","compact"],"description":"snapshot/find/wait row presentation; default full; compact omits only false name_truncated, null value and empty states/actions; get remains full"},"depth":{"type":"integer","minimum":1,"maximum":50},"max_nodes":{"type":"integer","minimum":1,"maximum":500,"description":"snapshot/find/wait visit budget; default 500 per observation (per poll for wait); child_offset paging requires at least 2"},"child_offset":{"type":"integer","minimum":0,"maximum":2_147_483_647,"description":"flat subtree paging; requires root and mode:subtree; depth defaults to 1 and must be 1"},"name":{"type":"string"},"role":{"type":"string"},"app":{"type":"string"},"title":{"type":"string"},"pid":{"type":"integer","minimum":1,"maximum":2_147_483_647,"description":"wait_window only: a listed row's owning process"},"app_path":{"type":"string","description":"wait_window only: a listed row's app bundle or executable path, compared with match; at most 1024 UTF-8 bytes"},"newer_than":{"type":"string","description":"wait_window only: a listing id from windows; selects only windows that listing did not include"},"match":{"type":"string","enum":["exact","contains"]},"state":{"type":"string"},"value":{"type":"string","description":"wait with ref only: expected node value compared per poll with match (exact = equality, contains = case-insensitive substring); at most 512 UTF-8 bytes; never matches an omitted value (protected or over 4096 bytes)"},"timeout_ms":{"type":"integer","minimum":1,"maximum":30000},"text":{"type":"string","description":"at most 4096 UTF-8 bytes; empty set_value clears"},"direction":{"type":"string","enum":["up","down","left","right"]},"steps":{"type":"integer","minimum":1,"maximum":10},"key":{"type":"string"},"space":{"type":"string","enum":["window","screen"]},"x":{"type":"number"},"y":{"type":"number"},"button":{"type":"string","enum":["left","right"]},"count":{"type":"integer","minimum":1,"maximum":2},"points":{"type":"array","minItems":MIN_POINTS,"maxItems":MAX_POINTS,"items":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"],"additionalProperties":false},"description":"physical_drag only: window-space waypoints; the first entry is the down anchor and the last is the drop point; each coordinate finite within +/-100000"},"unverified_drop":{"type":"boolean","description":"physical_drag only: true is consent to release without the same-window guard, for cross-window gestures; the down stays guarded and the result carries unverified_drop:true; macOS only; Linux rejects the field"}})
    }
}
