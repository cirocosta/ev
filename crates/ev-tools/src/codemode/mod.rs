//! Code mode: the `codemode` tool runs one bounded ev-lisp program that
//! composes native tools and reduces their data locally, so intermediate
//! results skip the model. The language lives in `ev-lisp`; this module owns
//! the tool's description, its outer arguments, and the limits ev gives it.

#[cfg(test)]
mod tests;

use ev_protocol::model::ToolSpec;
use serde_json::json;
use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, LazyLock};

pub use ev_lisp::{
    Data, DeferredCall, Error, GraphDriver, GraphNode, Host, Limits, MAX_CALL_ARGUMENTS, MAX_DATA,
    MAX_RECIPE_ARGUMENTS, MAX_RESOLVED_BYTES, Program, Reply, ResolvedReply,
};
pub use ev_protocol::{CODEMODE_FORBIDDEN as FORBIDDEN, CODEMODE_TOOL as TOOL};

/// The local program host has the core tools, without any session
/// extensions. Structured reads and command waits differ from direct calls.
pub fn local_parameters() -> impl Iterator<Item = (String, serde_json::Value)> {
    crate::schemas::core()
        .into_iter()
        .filter(|tool| !FORBIDDEN.contains(&tool.name.as_str()))
        .map(|tool| {
            let mut schema = Arc::unwrap_or_clone(tool.parameters);
            match tool.name.as_str() {
                "read_file" => {
                    schema["properties"]["line_count"] = json!({"type":"integer", "minimum":1});
                }
                "experiment" => {
                    schema["properties"]["yield_ms"]["minimum"] = json!(crate::MIN_STEP_YIELD_MS);
                }
                "shell" => {
                    // Omitting action starts a command. Poll can still use zero.
                    schema["if"] = json!({"properties":{"action":{"const":"run"}}});
                    schema["then"] =
                        json!({"properties":{"yield_ms":{"minimum":crate::MIN_STEP_YIELD_MS}}});
                }
                _ => {}
            }
            (tool.name, schema)
        })
}

/// The limits of a program run by ev: the language's defaults, with ev's
/// bound on deferred reads.
pub fn limits() -> Limits {
    Limits {
        recipes: ev_protocol::CODEMODE_MAX_RECIPES,
        ..Limits::default()
    }
}

/// Controls attachment forwarding, not nested evidence or tool execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttachmentPolicy {
    #[default]
    All,
    Last,
    None,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Arguments<'a> {
    pub source: &'a str,
    pub attachments: AttachmentPolicy,
}

/// Strictly decodes the complete outer call before any nested work.
pub fn arguments(arguments: &serde_json::Value) -> Result<Arguments<'_>, String> {
    let fields = arguments
        .as_object()
        .ok_or("invalid arguments: expected an object")?;
    if let Some(key) = fields
        .keys()
        .find(|key| !["source", "attachments"].contains(&key.as_str()))
    {
        return Err(format!("invalid arguments: unknown field {key:?}"));
    }
    let source = fields
        .get("source")
        .and_then(serde_json::Value::as_str)
        .ok_or("invalid arguments: source must be a string")?;
    let attachments = match fields.get("attachments").map(serde_json::Value::as_str) {
        None | Some(Some("all")) => AttachmentPolicy::All,
        Some(Some("last")) => AttachmentPolicy::Last,
        Some(Some("none")) => AttachmentPolicy::None,
        Some(_) => return Err("invalid arguments: attachments must be all, last or none".into()),
    };
    Ok(Arguments {
        source,
        attachments,
    })
}

/// Built-in prompt text, or its replacement `name` in `lab`, the server's
/// `EV_PROMPT_LAB` directory, so experiments compare variants without a rebuild.
pub fn prompt_text(lab: Option<&Path>, name: &str, builtin: &'static str) -> Cow<'static, str> {
    lab.and_then(|directory| std::fs::read_to_string(directory.join(name)).ok())
        .map_or(Cow::Borrowed(builtin), Cow::Owned)
}

/// Appends built-in guidance about available tools. Text
/// from `{{if tool ...}}` to the next `{{end}}` is left out unless the
/// request offers every tool the guard names.
pub fn append_guarded(target: &mut String, text: &str, offers: impl Fn(&str) -> bool) {
    let mut rest = text.trim();
    while let Some((before, guard)) = rest.split_once("{{if ") {
        target.push_str(before);
        let (tools, after) = guard.split_once("}}").unwrap_or((guard, ""));
        let (span, after) = after.split_once("{{end}}").unwrap_or((after, ""));
        if tools.split(' ').all(&offers) {
            target.push_str(span);
        }
        rest = after;
    }
    target.push_str(rest);
}

/// The code mode tool with all built-in operations available.
pub fn spec(lab: Option<&Path>) -> ToolSpec {
    spec_with_tools(lab, |_| true)
}

/// Match built-in examples to the session's tools. Lab overrides are verbatim.
pub fn spec_with_tools(lab: Option<&Path>, offers: impl Fn(&str) -> bool) -> ToolSpec {
    static DIRECT_ONLY: LazyLock<String> = LazyLock::new(|| {
        format!(
            "\n\nDirect-only tools (not callable inside code mode): `{}`; call them directly instead. Code mode cannot call itself.",
            FORBIDDEN.join("`, `")
        )
    });
    let source = prompt_text(lab, "codemode-tool.md", DESCRIPTION);
    let mut description = String::with_capacity(source.len() + DIRECT_ONLY.len());
    match source {
        Cow::Owned(custom) => description.push_str(&custom),
        Cow::Borrowed(builtin) => append_guarded(&mut description, builtin, offers),
    }
    description.push_str(&DIRECT_ONLY);
    ToolSpec {
        name: TOOL.into(),
        description,
        parameters: json!({
            "type":"object",
            "required":["source"],
            "additionalProperties":false,
            "properties":{
                "source":{"type":"string","description":"One Lisp expression, after any defn forms."},
                "attachments":{"type":"string","enum":["all","last","none"],"description":"Forward attachments from successful nested results: all (default, max32/8MiB), last (latest only, no older substitute if over bounds), or none. Nested evidence remains stored; failed calls do not replace earlier successful attachments."}
            },
        }).into(),
    }
}

const DESCRIPTION: &str = include_str!("../../prompts/codemode-tool.md").trim_ascii_end();
