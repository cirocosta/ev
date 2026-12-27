//! Code mode: one bounded Lisp expression that composes native tools and
//! reduces their data locally, so intermediate results skip the model.
//!
//! Programs compile to immutable stack bytecode. Each run owns its stack,
//! locals, iteration frames, and counters. Limits bound logical work; they are
//! not a heap or CPU sandbox, and tools keep the server account's access.

mod compile;
mod json;
mod recipe;
mod value;
mod vm;

#[cfg(test)]
mod tests;

use compile::{Const, Op};
use ev_protocol::model::ToolSpec;
use serde_json::json;
use std::borrow::Cow;
use std::fmt;
use std::path::Path;
use std::sync::LazyLock;

pub use ev_protocol::{CODEMODE_FORBIDDEN as FORBIDDEN, CODEMODE_TOOL as TOOL};

/// Steps bound CPU: a step costs 5 to 35 ns for most ops and up to about 130 for
/// `has` in a big object, so the default limit can take about 2.3 s; every charge
/// can stop the run. Data and values bound memory, at about data + 75 MiB, since
/// a loop holds its results uncharged until it ends, which only steps bound.
#[derive(Debug, Clone)]
pub struct Limits {
    pub source: usize,
    pub depth: u32,
    pub instructions: usize,
    pub steps: u64,
    pub values: u64,
    pub bytes: u64,
    pub calls: u32,
    pub output: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            source: 64 << 10,
            depth: 128,
            instructions: 32 << 10,
            steps: 16_000_000,
            values: 1_000_000,
            bytes: 64 << 20,
            calls: 32,
            output: 1 << 20,
        }
    }
}

/// Models retry windowed reads inside one program, which cannot help, so a
/// budget error names its scope and the ways forward.
const WAY_FORWARD: &str =
    "split the work into separate programs, or use shell/Python for that much work";

fn exceeded(limit: impl fmt::Display, what: &str, narrow: &str) -> String {
    format!("program exceeds {limit} {what}, a budget per program; narrow {narrow}, {WAY_FORWARD}")
}

fn steps_exceeded(limit: u64) -> String {
    exceeded(limit, "steps", "the data before splitting or looping")
}

fn calls_exceeded(limit: u32, what: &str) -> String {
    exceeded(
        limit,
        what,
        "to fewer calls with one grep_files or glob_files",
    )
}

/// Logical work spent by one run.
#[derive(Clone)]
pub(crate) struct Budget {
    values: u64,
    bytes: u64,
    max_values: u64,
    max_bytes: u64,
}
impl Budget {
    fn new(limits: &Limits) -> Self {
        Self {
            values: 0,
            bytes: 0,
            max_values: limits.values,
            max_bytes: limits.bytes,
        }
    }
    fn unlimited() -> Self {
        Self {
            values: 0,
            bytes: 0,
            max_values: u64::MAX,
            max_bytes: u64::MAX,
        }
    }
    fn values(&mut self, n: usize) -> Result<(), String> {
        self.values = self.values.saturating_add(n as u64);
        if self.values > self.max_values {
            return Err(self.exhaustion());
        }
        Ok(())
    }
    /// Bytes left before the data limit.
    fn room(&self) -> usize {
        usize::try_from(self.max_bytes.saturating_sub(self.bytes)).unwrap_or(usize::MAX)
    }
    fn overflow(&self) -> String {
        exceeded(
            self.max_bytes,
            "cumulative data bytes",
            "the data before splitting or concatenating",
        )
    }
    fn exhausted(&self) -> bool {
        self.values > self.max_values || self.bytes > self.max_bytes
    }
    fn exhaustion(&self) -> String {
        if self.values > self.max_values {
            exceeded(
                self.max_values,
                "values",
                "the data before building collections",
            )
        } else {
            self.overflow()
        }
    }
    fn bytes(&mut self, n: usize) -> Result<(), String> {
        self.bytes = self.bytes.saturating_add(n as u64);
        if self.bytes > self.max_bytes {
            return Err(self.overflow());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    /// One-based line and column of the failing form, when known.
    pub at: Option<(u32, u32)>,
}
impl Error {
    fn new(message: String) -> Self {
        Self { message, at: None }
    }
    /// Locates `offset` in `lines`, the offset of each line's start.
    fn at(message: String, lines: &[u32], offset: u32) -> Self {
        let line = lines.partition_point(|&start| start <= offset);
        Self {
            message,
            at: Some((
                u32::try_from(line).unwrap_or(u32::MAX),
                offset - lines[line - 1] + 1,
            )),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.at {
            Some((line, column)) => write!(f, "line {line}, column {column}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}
impl std::error::Error for Error {}
impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

/// Executes nested tool calls for a run. An error stops the program.
pub trait Host {
    fn call(&mut self, name: &str, arguments: &str) -> Result<Reply, String>;

    /// Calls like [`Host::call`], except that a tool failure known to have no
    /// effect is the inner error. Anything else still stops: a denial, a
    /// cancellation, or a tool whose failure can leave its effects unknown.
    fn try_call(&mut self, _name: &str, _arguments: &str) -> Result<Result<Reply, String>, String> {
        Err("this host does not support try-call".into())
    }

    fn can_defer(&self, name: &str) -> bool {
        ev_protocol::READ_ONLY_TOOLS.contains(&name)
    }

    /// Resolves concrete read requests, draining owned work before returning.
    fn resolve(
        &mut self,
        _calls: &[DeferredCall],
        _max_reply_bytes: usize,
    ) -> Result<Vec<ResolvedReply>, String> {
        Err("this host does not support deferred reads".into())
    }
}

/// An inert run-local read request; identity is independent of its arguments.
#[derive(Clone, Debug)]
pub struct DeferredCall {
    pub recipe: u32,
    pub name: String,
    pub arguments: String,
    /// The compiler generated this recipe from a call, not an explicit defer.
    pub from_call: bool,
}

/// A durably completed reply, associated by identity rather than completion order.
#[derive(Debug)]
pub struct ResolvedReply {
    pub recipe: u32,
    pub reply: Reply,
}

/// Each recipe has bounded concrete arguments before host admission.
pub const MAX_RECIPE_ARGUMENTS: usize = 64 << 10;
/// A program's call arguments, journaled verbatim, stay within this whatever
/// the data budget: a session's journal is capped and never shrinks.
pub const MAX_CALL_ARGUMENTS: usize = 8 << 20;
/// A batch cannot retain more reply payload than this, before VM decoding.
pub const MAX_RESOLVED_BYTES: usize = 8 << 20;

/// A call whose structured data is larger than this fails, unless it is a
/// shell observation, which the shell's buffer bounds.
pub const MAX_DATA: usize = 2 << 20;

/// What a program reads as a nested result's `data`.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Data {
    /// The presentation text, when it is JSON; otherwise null.
    #[default]
    FromText,
    /// JSON text kept whole, such as a shell observation beyond the text cap.
    Json(String),
    Value(serde_json::Value),
    /// Null data, and the whole text a program reads in place of the cut one.
    Text(String),
}

/// A successful nested result.
#[derive(Debug, Default, serde::Serialize)]
pub struct Reply {
    pub text: String,
    pub data: Data,
}

impl Reply {
    /// Counts the complete JSON representation without allocating an encoding.
    pub fn retained_bytes(&self, limit: usize) -> Result<usize, String> {
        crate::prepared_read::encoded_size(self, limit).map_err(|_| {
            format!(
                "resolved replies exceed the byte limit for this resolve; read less, {WAY_FORWARD}"
            )
        })
    }
}

/// Immutable bytecode; runs share nothing.
#[derive(Debug)]
pub struct Program {
    ops: Vec<Op>,
    /// Source offset of each op, for diagnostics.
    at: Vec<u32>,
    consts: Vec<Const>,
    slots: usize,
    lines: Vec<u32>,
    limits: Limits,
}
impl Program {
    pub fn compile(source: &str, limits: &Limits) -> Result<Self, Error> {
        compile::compile(source, limits)
    }
    /// Returns the final value as compact JSON.
    pub fn run(
        &self,
        host: &mut dyn Host,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<String, Error> {
        vm::run(self, host, cancel).map_err(|(message, op)| match op {
            Some(op) => Error::at(message, &self.lines, self.at[op]),
            None => Error::new(message),
        })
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
            "\nDirect-only tools (not callable inside code mode): `{}`; call them directly instead. Code mode cannot call itself.",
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
                "source":{"type":"string","description":"One Lisp expression."},
                "attachments":{"type":"string","enum":["all","last","none"],"description":"Forward attachments from successful nested results: all (default, max32/8MiB), last (latest only, no older substitute if over bounds), or none. Nested evidence remains stored; failed calls do not replace earlier successful attachments."}
            },
        }),
    }
}

const DESCRIPTION: &str = include_str!("../../prompts/codemode-tool.md").trim_ascii_end();
