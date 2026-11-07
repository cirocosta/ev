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

pub use value::Value;

use compile::{Const, Op};
use ev_protocol::model::ToolSpec;
use serde_json::json;
use std::borrow::Cow;
use std::fmt;
use std::path::Path;

pub use ev_protocol::{CODEMODE_FORBIDDEN as FORBIDDEN, CODEMODE_TOOL as TOOL};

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
    fn at(message: String, source: &str, offset: u32) -> Self {
        let offset = (offset as usize).min(source.len());
        let before = &source[..source.floor_char_boundary(offset)];
        let line = before.matches('\n').count() + 1;
        let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
        Self {
            message,
            at: Some((
                u32::try_from(line).unwrap_or(u32::MAX),
                u32::try_from(column).unwrap_or(u32::MAX),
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
#[derive(Debug)]
pub struct DeferredCall {
    pub recipe: u32,
    pub name: String,
    pub arguments: String,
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

/// A call whose structured data is larger than this fails.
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
}
impl Data {
    /// Why a program cannot hold this data, if it cannot.
    pub(crate) fn oversized(&self) -> Option<String> {
        let size = match self {
            Data::FromText => 0,
            Data::Json(text) => text.len(),
            // a file window's content dominates it; search data is measured whole.
            Data::Value(v) => v
                .get("content")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| serde_json::to_string(v).map_or(0, |s| s.len()), str::len),
        };
        (size > MAX_DATA).then(|| {
            format!(
                "structured data is {size} bytes, over a program's {MAX_DATA} byte limit; narrow the search, or send command output to a file and filter it"
            )
        })
    }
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
        struct Count {
            bytes: usize,
            limit: usize,
        }
        impl std::io::Write for Count {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > self.limit.saturating_sub(self.bytes) {
                    return Err(std::io::Error::other(format!(
                        "resolved replies exceed the byte limit for this resolve; read less, {WAY_FORWARD}"
                    )));
                }
                self.bytes += bytes.len();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut count = Count { bytes: 0, limit };
        serde_json::to_writer(&mut count, self).map_err(|error| error.to_string())?;
        Ok(count.bytes)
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
            Some(op) => {
                let offset = self.at[op] as usize;
                let line = self
                    .lines
                    .partition_point(|&start| start as usize <= offset);
                let column = offset - self.lines[line - 1] as usize + 1;
                Error {
                    message,
                    at: Some((
                        u32::try_from(line).unwrap_or(u32::MAX),
                        u32::try_from(column).unwrap_or(u32::MAX),
                    )),
                }
            }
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
    let attachments = match fields.get("attachments") {
        None => AttachmentPolicy::All,
        Some(serde_json::Value::String(policy)) => match policy.as_str() {
            "all" => AttachmentPolicy::All,
            "last" => AttachmentPolicy::Last,
            "none" => AttachmentPolicy::None,
            _ => return Err("invalid arguments: attachments must be all, last or none".into()),
        },
        Some(_) => return Err("invalid arguments: attachments must be all, last or none".into()),
    };
    Ok(Arguments {
        source,
        attachments,
    })
}

/// Built-in prompt text, or its replacement from the server's
/// `EV_PROMPT_LAB` directory, so experiments compare variants without a rebuild.
pub fn prompt_text(name: &str, builtin: &'static str) -> Cow<'static, str> {
    std::env::var_os("EV_PROMPT_LAB")
        .and_then(|directory| std::fs::read_to_string(Path::new(&directory).join(name)).ok())
        .map_or(Cow::Borrowed(builtin), Cow::Owned)
}

pub fn spec() -> ToolSpec {
    let description = prompt_text("codemode-tool.md", DESCRIPTION);
    ToolSpec {
        name: TOOL.into(),
        description: format!(
            "{description}\nDirect-only tools (not callable inside code mode): {}; call them directly instead. Code mode cannot call itself.",
            FORBIDDEN
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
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

const DESCRIPTION: &str = r#"Run one bounded Lisp expression that composes tools and reduces their data locally; only the final value returns to you. Prefer it when a task chains several tool calls or would otherwise read large intermediate output (filter, count, sum, group, join, pick fields). Use ordinary tools for one simple call.
Syntax: JSON literals (strings, numbers, true, false, null); bare names are variables; ; starts a comment. {"k": expr ...} (colons and commas optional) and [expr ...] build objects and arrays. This is a small expression language, not Common Lisp, Clojure, Python, or JavaScript; use only the forms below. Return a small summary, never raw file contents: a result over 1 MiB fails the program, and one over 64 KiB loses its middle.
Bindings: (let a value b value body) has flat name/value pairs followed by ONE final expression, all INSIDE the same parentheses. No binding list, brackets, assignment, or extra closing parenthesis before the body. Example: (let a 2 b (+ a 3) {"sum": (+ a b)}). For several body steps use (do expr ... final-value). Prefer one let with several bindings.
Forms: (let a value b value ... body) binds in order; (do expr...) (if cond then else) (and a b) (or a b) (map item array expr) (filter item array pred) (reduce acc init item array expr) (sum item array number-expr) (sort-by item array key) (group-by item array string-key) returns {key: [items]}. Conditions must be booleans; and/or each take exactly two expressions. sort-by is stable; its keys must be uniformly numbers or uniformly strings, not arrays/tuples; use (- number) for descending numeric order. Object literal keys are constant strings; use (object key-expression value ...) for computed keys.
Builtins: (list v...) (object "k" v ...) (get container key-or-index...) (get-or container key default) (has container key) (assoc object "k" v) returns a new object; (len v) (type v) (keys object) (+ a b...) (- a b) (- a) (* a b...) (/ a b) (round n [decimals]) (floor n) (ceil n) (num v [default]) reads a number or numeric text such as "+05.50" or "1e3", else errors or returns default; (= a b) (< a b) (> a b) (<= a b) (>= a b) (not b) (json string) (str v) (concat strings-or-arrays...) (split string sep) (join strings sep) (trim string) (contains string-or-array v) (slice array-or-string start [end]) (reverse array) (flatten array) one level; (call "tool" args-object) (try-call "tool" args-object) (defer "tool" args-object) (resolve value).
= supports scalars only: comparing arrays/objects, even to null, errors. Array contains first rejects unresolved operands, then uses the same scalar comparisons in order, stopping on a match or an unsupported comparison. type returns "null", "boolean", "number", "string", "array", or "object" without traversing the value; unresolved recipes still error. Guard unfamiliar JSON with (if (= (type value) "object") (get-or value "name" null) null), not (= value null).
get-or handles one key/index, not null-safe path traversal: missing object keys and invalid/out-of-range array indices use the fallback; present null stays null, and null or wrongly typed containers error. For known numeric amounts where the task defines missing/null as zero, rows [{} {"amount":null} {"amount":-2} {"amount":5}] give 3 with: (sum row rows (let value (get-or row "amount" 0) (if (= value null) 0 value))).
call is eager and serial; it returns {"text":..., "data":...}. For read_file specifically, use (get reply "data" "content") for nested lookup; (get-or object "key" default) supplies a default, NOT (get object "key" default). (concat "line " (str 42)) builds strings; str converts ONE value. No get-in, lambda, def, or user-defined functions.
read_file data: {content (unnumbered, exact), path, start_line, end_line, total_lines, truncated}; in a program it reads the whole file by default (up to 2 MiB); start_line and line_count select a window, and a larger window fails the call, naming the file's line count. Only a direct read cuts a line over 4 KiB. shell data: {id, running, exit_code, output}, plus truncated:true only when output passed 1 MiB and a [N bytes omitted] marker replaced its middle. output merges stdout and stderr. A nonzero exit does not fail the call or stop the program: check exit_code. A run waits up to yield_ms (in a program, default and maximum 30000); a command still running then fails the call, stopping the program before later steps, and keeps running: poll or stop the id in the error. End a command with & to leave it running on purpose. A poll returns only new output, and running may be true; action list returns an array. glob_files data: {matches: [path...], limited}; grep_files data: {matches: [{path, line, text}...], limited}; paths are relative to the search path, as in the text. Other tools: data may be explicit structured data or JSON-parsed text, or null for non-JSON text. Parsed data may itself be an envelope; there is no universal MCP payload path. Inspect an unfamiliar read reply directly before extracting fields; never repeat a mutation to learn its reply shape. A failed or denied call stops the program, and its error lists each nested call that completed or failed; effects are never rolled back, so do not blindly rerun a program with effects.
try-call is call for a batch that should survive a failed local edit_file, write_file, read_file, glob_files or grep_files: it adds "ok", and that tool's failure gives {"ok":false,"text":error,"data":null} and continues. Denial, cancellation and limits still stop the program, failed tries count against the 32 calls, and nothing rolls back. Other tools and runner-backed sessions reject it, because their failures can leave effects unknown. Batch edit that reports what to fix: (map e edits (let r (try-call "edit_file" {"path":(get e "path") "old_string":(get e "old") "new_string":(get e "new")}) {"path":(get e "path") "ok":(get r "ok") "text":(get r "text")})).
Known nested-document example (no tool call): (let doc {"rows":[{"n":2},{"n":5}]} rows (get doc "rows") (map row rows (get row "n"))) returns [2,5]. Select the document's array field before iterating; map binds each element value, not its index.
Example: (let reply (call "read_file" {"path":"rows.json"}) values (json (get reply "data" "content")) {"count":(len values) "sum":(sum value values value)})
Known numeric-array input [2,4,7] gives {"count":3,"sum":13}. Compute the actual input's answer before an authorized write; write the computed object once, then separately read it back and compare its scalar fields with the computed fields. A reread verifies persistence, not arithmetic. Adapt the example to the observed input shape; ordinary tools or Python remain valid when simpler.
defer constructs an inert recipe for local builtin read_file, glob_files or grep_files only. Arguments must already be concrete; recipes cannot be arguments to another recipe. resolve demands recipes inside a value and returns the same shape containing {text,data} replies, preserving order. It can overlap at most four reads. Reuse one recipe to execute once across resolves; equal separately constructed recipes stay distinct. Undemanded recipes start nothing. Resolve a first stage before constructing dependent reads. Unresolved content cannot be inspected, eagerly passed or returned. No ref, agent or implicit parallel map. Runner-backed sessions reject deferred reads. For lookup by catalog ID, build an object keyed by unique string IDs before resolving; arrays require numeric indices. For already inspected rows with id and concrete path fields: (let reads (reduce acc {} row rows (assoc acc (get row "id") (defer "read_file" {"path":(get row "path")}))) replies (resolve reads) (map row rows [(get row "id") (len (get replies (get row "id") "data" "content"))])). A failed resolve stops new admissions and drains started reads; no partial aggregate or automatic retry. Deferred search limits above 1000 are rejected; native structured overflow fails explicitly. At most 32 recipes share the existing 32-call budget with eager calls.
No functions, recursion, mutation, or imports. Limits: 64 KiB source, 16M steps, 1M values, 64 MiB data, 32 calls, 8 MiB call arguments, 1 MiB result, 64 KiB of it shown."#;
