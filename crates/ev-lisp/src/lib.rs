//! A bounded Lisp: one expression that composes a host's calls and reduces
//! their data locally. ev's `codemode` tool runs it so intermediate tool
//! results skip the model.
//!
//! Programs compile to immutable stack bytecode. Each run owns its stack,
//! locals, iteration frames, and counters. Limits bound logical work; they are
//! not a heap or CPU sandbox, and tools keep the server account's access.

mod compile;
pub mod debug;
mod json;
mod recipe;
pub mod record;
mod value;
mod vm;

#[cfg(test)]
mod tests;

use compile::{Const, Op};
use std::fmt;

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
    /// How deep function calls nest.
    pub frames: u32,
    pub output: usize,
    /// The most recipes `defer` makes in one run.
    pub recipes: u32,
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
            frames: 1000,
            output: 1 << 20,
            recipes: 32,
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
    /// Remaining encoded arguments across eager, mapped and deferred calls.
    argument_room: usize,
    values: u64,
    bytes: u64,
    max_values: u64,
    max_bytes: u64,
}
impl Budget {
    fn new(limits: &Limits) -> Self {
        Self {
            argument_room: MAX_CALL_ARGUMENTS,
            values: 0,
            bytes: 0,
            max_values: limits.values,
            max_bytes: limits.bytes,
        }
    }
    fn unlimited() -> Self {
        Self {
            argument_room: MAX_CALL_ARGUMENTS,
            values: 0,
            bytes: 0,
            max_values: u64::MAX,
            max_bytes: u64::MAX,
        }
    }
    fn charge_arguments(&mut self, bytes: usize) -> Result<(), String> {
        self.argument_room = self
            .argument_room
            .checked_sub(bytes)
            .ok_or_else(|| format!("program exceeds {MAX_CALL_ARGUMENTS} call argument bytes"))?;
        Ok(())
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
    /// The values and bytes charged so far.
    pub(crate) fn spent(&self) -> (u64, u64) {
        (self.values, self.bytes)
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

    /// Whether `defer` accepts a call to `name`: a read this host can run out
    /// of order. The answer is an input of the run like a reply is, so a
    /// host can fail to give one. `from_call` is true for an implicit map
    /// batch, which a host may decline while still supporting explicit defer.
    fn can_defer(&mut self, _name: &str, _from_call: bool) -> Result<bool, String> {
        Ok(false)
    }

    /// Resolves concrete read requests, draining owned work before returning.
    fn resolve(
        &mut self,
        _calls: &[DeferredCall],
        _max_reply_bytes: usize,
    ) -> Result<Vec<ResolvedReply>, String> {
        Err("this host does not support deferred reads".into())
    }

    /// Runs one dependency-driven demand. Materialize only ready nodes, and
    /// accept each successful reply after durable completion, before starting
    /// its consumers. Drain owned work before returning, including on error.
    fn resolve_graph(
        &mut self,
        _nodes: &[GraphNode],
        _max_reply_bytes: usize,
        _driver: &mut dyn GraphDriver,
    ) -> Result<(), String> {
        Err("this host does not support deferred read dependency graphs".into())
    }

    /// The completed resolve delivered this recipe's envelope, data, or
    /// data.content to the program. The reply may come from an earlier demand.
    fn resolved_content(&mut self, _recipe: u32) {}
}

/// One uncached node in a demand, in recipe construction order. Only other
/// nodes in this demand appear in `dependencies`; cached replies are ready.
#[derive(Clone, Debug)]
pub struct GraphNode {
    pub recipe: u32,
    pub name: String,
    pub dependencies: Vec<u32>,
}

/// Run-local callbacks for the owner thread. Values and budgets stay in the VM.
pub trait GraphDriver {
    fn materialize(&mut self, recipe: u32) -> Result<DeferredCall, String>;
    /// Validates demanded projections as soon as the source reply arrives.
    fn accept(&mut self, result: ResolvedReply) -> Result<(), String>;
}

/// An inert run-local read request; identity is independent of its arguments.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferredCall {
    pub recipe: u32,
    pub name: String,
    pub arguments: String,
    /// A map generated this request from an ordinary call.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_call: bool,
}

/// A durably completed reply, associated by identity rather than completion order.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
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
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub text: String,
    #[serde(default)]
    pub data: Data,
}

impl Reply {
    /// Counts call payload bytes without charging JSON escaping or metadata.
    /// The VM accounts for decoding and values when it builds the envelope.
    pub fn call_payload_bytes(&self, limit: usize) -> Result<usize, String> {
        fn spend(room: &mut usize, bytes: usize) -> Option<()> {
            *room = room.checked_sub(bytes)?;
            Some(())
        }
        fn data(room: &mut usize, value: &serde_json::Value) -> Option<()> {
            match value {
                serde_json::Value::String(text) => spend(room, text.len())?,
                serde_json::Value::Array(items) => {
                    for item in items {
                        data(room, item)?;
                    }
                }
                serde_json::Value::Object(fields) => {
                    for (key, value) in fields {
                        spend(room, key.len())?;
                        data(room, value)?;
                    }
                }
                _ => (),
            }
            Some(())
        }
        let mut room = limit;
        let counted = match &self.data {
            Data::Text(whole) => spend(&mut room, whole.len()),
            other => spend(&mut room, self.text.len()).and_then(|()| match other {
                Data::Json(raw) => spend(&mut room, raw.len()),
                Data::Value(value) => data(&mut room, value),
                _ => Some(()),
            }),
        };
        counted.map(|()| limit - room).ok_or_else(|| {
            format!(
                "map replies exceed the remaining cumulative data bytes; read less, {WAY_FORWARD}"
            )
        })
    }

    /// Counts the complete JSON representation without allocating an encoding.
    pub fn retained_bytes(&self, limit: usize) -> Result<usize, String> {
        /// Counts encoded bytes without keeping them.
        struct Counter {
            bytes: usize,
            limit: usize,
        }
        impl std::io::Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > self.limit.saturating_sub(self.bytes) {
                    return Err(std::io::Error::other("over the limit"));
                }
                self.bytes += bytes.len();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut counter = Counter { bytes: 0, limit };
        match serde_json::to_writer(&mut counter, self) {
            Ok(()) => Ok(counter.bytes),
            Err(_) => Err(format!(
                "resolved replies exceed the byte limit for this resolve; read less, {WAY_FORWARD}"
            )),
        }
    }
}

/// Immutable bytecode; runs share nothing.
#[derive(Debug)]
pub struct Program {
    ops: Vec<Op>,
    /// Where each op came from, for diagnostics and the debugger.
    marks: Vec<compile::Mark>,
    /// Each name and where it is bound; only a debugger reads them.
    bindings: Vec<compile::Binding>,
    consts: Vec<Const>,
    functions: Vec<compile::Function>,
    /// Where the main expression starts, after the functions.
    entry: u32,
    /// The source offset of the main expression.
    main_at: u32,
    /// The locals the main expression needs.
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
            Some(op) => Error::at(message, &self.lines, self.marks[op].at),
            None => Error::new(message),
        })
    }
}
