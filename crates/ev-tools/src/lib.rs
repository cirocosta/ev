//! Native tools with explicit session directories and resource ownership.

pub mod bug;
mod cap;
pub mod codemode;
pub mod decisions;
pub mod files;
pub mod integrations;
mod plan;
mod prepared_read;
pub mod recording;
mod schemas;
mod search;
use cap::{cap, cut};
pub use cap::{cap_at, may_be_capped};
use plan::plan;
pub use prepared_read::PreparedRead;
use schemas::spec;
pub mod sessions;
pub mod shell;
pub mod skills;
pub mod test_runs;

use ev_protocol::model::{Attachment, ToolCall, ToolSpec as Tool};
use ev_protocol::{Facts, ShellFacts};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_OUTPUT: usize = 64 << 10;
/// Below this, a program's wait can lose to a command that does nothing.
const MIN_STEP_YIELD_MS: u64 = 100;

#[derive(Debug)]
pub struct ToolError(pub String);
impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ToolError {}
impl From<std::io::Error> for ToolError {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}
impl From<serde_json::Error> for ToolError {
    fn from(e: serde_json::Error) -> Self {
        Self(format!("invalid arguments: {e}"))
    }
}
pub type Result<T> = std::result::Result<T, ToolError>;

/// What a tool call returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    Text,
    /// Also the data a code-mode program reads.
    Data,
}

/// Which calls may run beside others. The owner runs those without asking
/// for their effect, so only a call that names none is anything but
/// `Serial`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadPolicy {
    Serial,
    Independent,
    Resource(String),
}

#[derive(Debug, Clone, Default)]
pub struct ToolResult {
    pub text: String,
    pub failed: bool,
    /// The tool observed cancellation rather than an independent failure.
    pub cancelled: bool,
    pub facts: Option<Facts>,
    pub attachments: Vec<Attachment>,
    /// What a code-mode program reads as `data`, instead of parsing `text`.
    /// Neither the model nor the log sees it.
    pub data: Option<Value>,
}
impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
    pub(crate) fn cancelled(message: &str) -> Self {
        Self {
            cancelled: true,
            ..Self::failure(message)
        }
    }
    pub fn failure(error: impl fmt::Display) -> Self {
        Self {
            text: format!("error: {error}"),
            failed: true,
            ..Self::default()
        }
    }
}

/// Optional tools are bound to their session or turn by the assembly owner.
/// Returning `None` leaves a name available to the next extension.
pub trait ToolExtension: Send + Sync {
    fn specs(&self) -> Vec<Tool>;
    /// Tools added while the session runs, such as selected MCP tools,
    /// in the order they were added.
    fn added_specs(&self) -> Vec<Tool> {
        Vec::new()
    }
    fn effect(&self, call: &ToolCall) -> Option<Result<Option<String>>>;
    fn execute(&self, call: &ToolCall, cancelled: &AtomicBool) -> Option<ToolResult>;
    /// How a call that names no effect may run beside others. The tool set
    /// keeps a call with an effect serial whatever this answers.
    fn read_policy(&self, _call: &ToolCall) -> Option<ReadPolicy> {
        None
    }
    fn independent_builtin_read(&self, _name: &str) -> bool {
        false
    }
    fn begin_turn(&self) {}
    fn end_turn(&self) {}
    /// Whether it holds a resource, such as an open browser, that closing
    /// would lose.
    fn in_use(&self) -> bool {
        false
    }
    fn close(&self) {}
}

/// The owner must authorize `effect` before calling `execute`.
/// Dropping a turn does not drop this session's background processes.
pub struct ToolSet {
    directory: PathBuf,
    observations: Arc<std::sync::Mutex<files::coordination::Observations>>,
    shells: shell::Manager,
    extensions: Vec<Arc<dyn ToolExtension>>,
    skills: Vec<ev_protocol::Skill>,
}
impl ToolSet {
    pub fn new(directory: PathBuf, environment: BTreeMap<String, String>) -> Self {
        Self {
            directory,
            observations: files::coordination::observations(),
            shells: shell::Manager::new(environment),
            extensions: Vec::new(),
            skills: Vec::new(),
        }
    }
    /// Count shells starting and exiting in `changes`.
    #[must_use]
    pub fn with_shell_changes(mut self, changes: Arc<std::sync::atomic::AtomicU64>) -> Self {
        self.shells.count_changes(changes);
        self
    }
    #[must_use]
    pub fn with_skills(mut self, catalog: Vec<ev_protocol::Skill>) -> Self {
        self.skills = catalog;
        self
    }
    #[must_use]
    pub fn with_extension(mut self, extension: Arc<dyn ToolExtension>) -> Self {
        self.extensions.push(extension);
        self
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    #[must_use]
    pub fn with_shell_lifecycle(mut self, sink: shell::LifecycleSink) -> Self {
        self.shells.set_lifecycle_sink(sink);
        self
    }
    pub fn reserve_shell_id(&self, id: &str) {
        self.shells.reserve_id(id);
    }
    /// make an earlier chapter's running local shells available to the shell tool.
    pub fn inherit_shells(&mut self, chapter: u64, previous: &Self) {
        self.shells.inherit(chapter, &previous.shells);
    }
    /// The session's background processes.
    pub fn shells(&self) -> Vec<shell::Info> {
        self.shells.list()
    }
    /// How many background processes still run: a listing counts them for
    /// every session it describes.
    pub fn running_shells(&self) -> usize {
        self.shells.running_count()
    }
    /// Emergency cleanup for an owned local command after publication fails.
    pub fn abort_local_shell(&self, id: &str) {
        self.shells.abort(id);
    }
    pub fn begin_turn(&self) {
        for extension in &self.extensions {
            extension.begin_turn();
        }
    }
    pub fn end_turn(&self) {
        for extension in &self.extensions {
            extension.end_turn();
        }
    }
    /// Whether no local shell runs or holds output not yet read.
    pub fn shells_settled(&self) -> bool {
        self.shells.settled()
    }
    /// Whether an extension holds a resource closing would lose.
    pub fn in_use(&self) -> bool {
        self.extensions.iter().any(|extension| extension.in_use())
    }
    /// Wake shell observations to see a cancel flag just set.
    pub fn wake(&self) {
        self.shells.wake();
    }
    pub fn close(&self) {
        self.close_extensions();
        self.close_shells();
    }
    /// finish cleanup after the last local shell exits.
    pub fn close_shells(&self) {
        self.shells.close();
    }
    /// Close local shell groups, skipping their grace period on cancellation.
    pub fn close_shells_on_cancel(&self, cancelled: &AtomicBool) {
        self.shells.close_on_cancel(Some(cancelled));
    }
    /// a closed assistant chapter can still own local background shells.
    pub fn close_extensions(&self) {
        for extension in &self.extensions {
            extension.close();
        }
    }

    /// Every tool: the fixed ones, then the added ones.
    pub fn specs(&self) -> Vec<Tool> {
        let mut specs = self.fixed_specs();
        self.add_specs(&mut specs);
        specs
    }
    /// The tools added while the session runs, appended to `specs`
    /// unless named there already. A model request lists them after
    /// every fixed tool: a provider caches a prompt only as far as the
    /// next request repeats it, so adding a tool keeps the list before.
    pub fn add_specs(&self, specs: &mut Vec<Tool>) {
        for extension in &self.extensions {
            for tool in extension.added_specs() {
                if !specs.iter().any(|existing| existing.name == tool.name) {
                    specs.push(tool);
                }
            }
        }
    }
    /// The tools offered whatever the session has done.
    pub fn fixed_specs(&self) -> Vec<Tool> {
        let mut specs = schemas::core();
        if !self.skills.is_empty() {
            specs.push(schemas::skill());
        }
        for extension in &self.extensions {
            for tool in extension.specs() {
                if !specs.iter().any(|existing| existing.name == tool.name) {
                    specs.push(tool);
                }
            }
        }
        specs
    }

    pub fn effect(&self, call: &ToolCall) -> Result<Option<String>> {
        match call.name.as_str() {
            "shell" => {
                let a = shell_args(&call.arguments)?;
                Ok(match validate_shell(&a)? {
                    ShellAction::Run => Some(format!(
                        "run {} in {}",
                        a.command,
                        resolve(&self.directory, &a.cwd).display()
                    )),
                    ShellAction::Stop => Some(format!("stop {}", a.id)),
                    ShellAction::Poll | ShellAction::Wait | ShellAction::List => None,
                })
            }
            "experiment" => {
                let mut a: ExperimentArgs = read_arguments(&call.arguments)?;
                a.validate()?;
                Ok(Some(format!(
                    "run {} in {}",
                    a.command,
                    resolve(&self.directory, &a.cwd).display()
                )))
            }
            "write_file" => {
                let a: files::WriteArgs = read_arguments(&call.arguments)?;
                Ok(Some(format!(
                    "write {}",
                    resolve(&self.directory, &a.path).display()
                )))
            }
            "edit_file" => {
                let a: files::EditArgs = read_arguments(&call.arguments)?;
                a.hunks()?;
                let path = resolve(&self.directory, &a.path);
                let mut effect = format!("edit {}", path.display());
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
                    && let Ok(target) = std::fs::canonicalize(&path)
                {
                    let _ = write!(effect, " (a link to {})", target.display());
                }
                Ok(Some(effect))
            }
            "read_file" | "glob_files" | "grep_files" | "plan" => Ok(None),
            "skill" if !self.skills.is_empty() => {
                let _: SkillArgs = read_arguments(&call.arguments)?;
                Ok(None)
            }
            _ => self
                .extensions
                .iter()
                .find_map(|extension| extension.effect(call))
                .unwrap_or_else(|| Err(ToolError(format!("unknown tool {:?}", call.name)))),
        }
    }

    pub fn read_policy(&self, call: &ToolCall) -> ReadPolicy {
        match call.name.as_str() {
            name if ev_protocol::READ_ONLY_TOOLS.contains(&name) => ReadPolicy::Independent,
            "skill" if !self.skills.is_empty() => ReadPolicy::Independent,
            "shell" => {
                let Ok(a) = shell_args(&call.arguments) else {
                    return ReadPolicy::Serial;
                };
                match validate_shell(&a) {
                    Ok(ShellAction::List) => ReadPolicy::Independent,
                    Ok(ShellAction::Poll) => ReadPolicy::Resource(format!("shell/{}", a.id)),
                    _ => ReadPolicy::Serial,
                }
            }
            // the calls above name no effect. An extension's schedule holds
            // only for a call that names none either: one with an effect,
            // or whose effect cannot be told, must reach the owner's gate,
            // and calls that run together skip it.
            _ => self
                .extensions
                .iter()
                .find_map(|extension| extension.read_policy(call))
                .filter(|_| matches!(self.effect(call), Ok(None)))
                .unwrap_or(ReadPolicy::Serial),
        }
    }

    /// Whether the session must order this local mutation with human saves
    /// through publication of its result.
    pub fn local_file_mutation(&self, call: &ToolCall) -> bool {
        matches!(
            call.name.as_str(),
            "write_file" | "edit_file" | "save_attachment"
        )
    }

    /// Whether this tool's failed result proves it left no file content changed:
    /// local reads change nothing, and local writes fail at or before one atomic
    /// rename. A shell or extension can fail with its effects unknown,
    /// and a result's `failed` cannot say which.
    pub fn failure_is_definite(&self, name: &str) -> bool {
        ev_protocol::READ_ONLY_TOOLS.contains(&name) || matches!(name, "write_file" | "edit_file")
    }

    pub fn execute(&self, call: &ToolCall, cancelled: &AtomicBool) -> ToolResult {
        if cancelled.load(Ordering::Acquire) {
            return ToolResult::failure("the turn was interrupted before the tool ran");
        }
        let result = self.run(call, cancelled, Returns::Text);
        cap(result.unwrap_or_else(ToolResult::failure))
    }

    /// Executes like [`ToolSet::execute`], also returning the structured data a
    /// code-mode program reads: an exact file window, or text past the text
    /// cap. Presentation text keeps its usual cap. A command
    /// still running fails the call, since later steps may depend on it.
    pub fn execute_structured(
        &self,
        call: &ToolCall,
        cancelled: &AtomicBool,
    ) -> (ToolResult, codemode::Data) {
        if cancelled.load(Ordering::Acquire) {
            return (
                ToolResult::failure("the turn was interrupted before the tool ran"),
                codemode::Data::FromText,
            );
        }
        // a step that outlives its wait fails with its effects done, so a
        // wait too short for any command must fail before those effects.
        let command_yield = match command_yield(call) {
            Ok(wait) => wait,
            Err(error) => {
                return (ToolResult::failure(error), codemode::Data::FromText);
            }
        };
        if command_yield.is_some_and(|ms| ms < MIN_STEP_YIELD_MS) {
            return (
                ToolResult::failure(format!(
                    "the command did not start: a program waits for each command, so yield_ms must be at least {MIN_STEP_YIELD_MS}; omit it, or end the command with & to leave it running"
                )),
                codemode::Data::FromText,
            );
        }
        let (result, data) = match call.name.as_str() {
            "read_file" => with_data(read_arguments(&call.arguments).and_then(|a| {
                files::read_window(&self.directory, a, Returns::Data, &self.observations)
            })),
            "glob_files" => with_data(
                read_arguments(&call.arguments)
                    .and_then(|a| search::glob(&self.directory, &a, cancelled, Returns::Data)),
            ),
            "grep_files" => with_data(
                read_arguments(&call.arguments)
                    .and_then(|a| search::grep(&self.directory, &a, cancelled, Returns::Data)),
            ),
            _ => result_with_data(
                self.run(call, cancelled, Returns::Data)
                    .unwrap_or_else(ToolResult::failure),
            ),
        };
        bounded(&call.name, cap(result), data)
    }
    fn run(&self, call: &ToolCall, cancelled: &AtomicBool, returns: Returns) -> Result<ToolResult> {
        match call.name.as_str() {
            "read_file" => files::read(
                &self.directory,
                read_arguments(&call.arguments)?,
                &self.observations,
            ),
            "write_file" => files::write(
                &self.directory,
                read_arguments(&call.arguments)?,
                &self.observations,
            ),
            "edit_file" => files::edit(
                &self.directory,
                &read_arguments(&call.arguments)?,
                &self.observations,
            ),
            "glob_files" => search::glob(
                &self.directory,
                &read_arguments(&call.arguments)?,
                cancelled,
                Returns::Text,
            )
            .map(|(result, _)| result),
            "grep_files" => search::grep(
                &self.directory,
                &read_arguments(&call.arguments)?,
                cancelled,
                Returns::Text,
            )
            .map(|(result, _)| result),
            "plan" => plan(read_arguments(&call.arguments)?),
            "skill" if !self.skills.is_empty() => {
                let args: SkillArgs = read_arguments(&call.arguments)?;
                Ok(ToolResult::text(skills::read(
                    &self.skills,
                    &args.location,
                    &args.resource,
                )?))
            }
            "shell" => {
                let a = shell_args(&call.arguments)?;
                let action = validate_shell(&a)?;
                self.run_shell(&a, action, cancelled, &call.id, returns)
            }
            "experiment" => {
                let mut a: ExperimentArgs = read_arguments(&call.arguments)?;
                a.validate()?;
                self.run_shell(
                    &ShellArgs {
                        command: a.command,
                        cwd: a.cwd,
                        yield_ms: a.yield_ms,
                        yield_time_ms: a.yield_time_ms,
                        ..ShellArgs::default()
                    },
                    ShellAction::Run,
                    cancelled,
                    &call.id,
                    returns,
                )
            }
            _ => self
                .extensions
                .iter()
                .find_map(|extension| extension.execute(call, cancelled))
                .map_or_else(
                    || Err(ToolError(format!("unknown tool {:?}", call.name))),
                    Ok,
                ),
        }
    }
    fn run_shell(
        &self,
        a: &ShellArgs,
        action: ShellAction,
        cancelled: &AtomicBool,
        call_id: &str,
        returns: Returns,
    ) -> Result<ToolResult> {
        // a program's calls are serial, so a step waits as long as one call can.
        let step = returns == Returns::Data && action == ShellAction::Run;
        let default = if step || action == ShellAction::Wait {
            MAX_YIELD_MS
        } else {
            10000
        };
        let requested = a.yield_ms.unwrap_or(default);
        let wait = std::time::Duration::from_millis(requested.min(MAX_YIELD_MS));
        let observation = match action {
            ShellAction::List => {
                let mut shells = self.shells.list_for_tool();
                // the text cap would cut handles; a program reads commands whole.
                if returns == Returns::Text {
                    for shell in &mut shells {
                        shell.command = cap_at(&shell.command, 512);
                    }
                }
                return Ok(ToolResult::text(serde_json::to_string(&shells)?));
            }
            ShellAction::Run => self.shells.run_with_call(
                &a.command,
                &resolve(&self.directory, &a.cwd),
                wait,
                cancelled,
                call_id,
                step,
            )?,
            ShellAction::Wait => {
                let rows =
                    self.shells
                        .wait(a.ids.as_deref().unwrap_or_default(), wait, cancelled)?;
                return cap::shell_wait(&rows, requested, a.yield_time_ms.is_some(), returns);
            }
            ShellAction::Poll => self.shells.poll(&a.id, wait, cancelled)?,
            ShellAction::Stop => self.shells.stop(&a.id, a.force, cancelled)?,
        };
        let facts = observation.facts();
        if step && observation.running {
            return Ok(still_running(facts, cancelled));
        }
        let tests = if action == ShellAction::Run && !observation.running && !observation.truncated
        {
            test_runs::parse(&a.command, &observation.output)
        } else {
            None
        };
        let mut value = serde_json::to_value(&observation)?;
        // a command still running is reachable only through its handle, so the
        // result names the call that collects it: a model that has to work
        // that out for itself sleeps instead.
        if observation.running {
            let waited = u64::try_from(facts.duration_ms.saturating_mul(2)).unwrap_or(0);
            value["suggested"] = json!({
                "action":"poll",
                "id":facts.id,
                "yield_ms":waited.clamp(10_000, MAX_YIELD_MS),
            });
        }
        shell_warning(&observation, &mut value);
        // a caller that asked to wait longer should know it did not.
        if requested > MAX_YIELD_MS {
            value["requested_yield_ms"] = json!(requested);
            value["effective_yield_ms"] = json!(MAX_YIELD_MS);
        }
        if action == ShellAction::Run && !a.id.is_empty() {
            value["ignored"] = json!(format!(
                "id {:?}: run chooses its own handle, returned as id; id names a shell for poll and stop",
                a.id
            ));
        }
        if a.yield_time_ms.is_some() {
            value["notice"] = json!("yield_time_ms was read as yield_ms; the field is yield_ms");
        }
        Ok(ToolResult {
            text: serde_json::to_string(&value)?,
            facts: Some(Facts {
                shell: Some(facts),
                tests,
                ..Facts::default()
            }),
            ..ToolResult::default()
        })
    }
}
impl Drop for ToolSet {
    fn drop(&mut self) {
        self.close();
    }
}

fn shell_warning(observation: &shell::Observation, value: &mut Value) {
    if !observation.running && observation.exit_code == Some(0) && observation.failure_like_output {
        value["warning"] = json!(
            "possible output/status mismatch: the command exited 0 after failure-like text; \
                 fixtures or expected panics can also produce that text, so verify the outcome. \
                 For pipelines use `set -o pipefail`; for command lists run commands directly, \
                 check their statuses, or chain them with `&&`"
        );
    }
}

/// Separate program data from the result before capping model-facing text.
fn result_with_data(mut result: ToolResult) -> (ToolResult, codemode::Data) {
    let data = match result.data.take() {
        Some(data) => codemode::Data::Value(data),
        None if result.failed || result.text.len() <= MAX_OUTPUT => codemode::Data::FromText,
        // the text cap would cut what the program reads, with no error to say so.
        None if is_json(&result.text) => codemode::Data::Json(result.text.clone()),
        None => codemode::Data::Text(result.text.clone()),
    };
    (result, data)
}

/// Data a program cannot hold fails its call: anything standing in for the
/// data would only fail the program's next `get`, and hide the reason. A shell
/// observation is exempt: the shell's buffer bounds its output, its command
/// acted, and failing would lose the exit code and invite a rerun.
fn bounded(
    name: &str,
    mut result: ToolResult,
    data: codemode::Data,
) -> (ToolResult, codemode::Data) {
    use codemode::{Data, MAX_DATA};
    let size = match &data {
        Data::FromText => 0,
        Data::Json(_) if result.facts.as_ref().is_some_and(|f| f.shell.is_some()) => 0,
        Data::Json(text) | Data::Text(text) => text.len(),
        // a file window's content dominates it; search data is measured whole.
        Data::Value(v) => v
            .get("content")
            .and_then(Value::as_str)
            .map_or_else(|| serde_json::to_string(v).map_or(0, |s| s.len()), str::len),
    };
    if size <= MAX_DATA {
        return (result, data);
    }
    let advice = if ev_protocol::READ_ONLY_TOOLS.contains(&name) {
        "this read changed nothing, so request less: a narrower search or a lower limit"
    } else {
        "the call ran, so check its effects before repeating it"
    };
    result.failed = true;
    result.text = format!(
        "error: structured data is {size} bytes, over a program's {MAX_DATA} byte limit; {advice}\n{}",
        result.text
    );
    (cap(result), Data::FromText)
}

fn is_json(text: &str) -> bool {
    matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'['))
        && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

/// A step that outlived its wait stops the program, naming the id that a
/// poll or stop needs. An interrupt ended the wait early, and says nothing
/// about how long the command takes, nor whether it survives: a server
/// stopping interrupts the turn too, then ends its shells.
fn still_running(facts: ShellFacts, cancelled: &AtomicBool) -> ToolResult {
    let reason = if cancelled.load(Ordering::Acquire) {
        format!(
            "the turn was interrupted; {} was still running then, so poll it for its output, or stop it",
            facts.id
        )
    } else {
        format!(
            "{} is still running after {} ms, so the program stops before its later steps; poll it for its output, or stop it",
            facts.id, facts.duration_ms
        )
    };
    ToolResult {
        facts: Some(Facts {
            shell: Some(facts),
            ..Facts::default()
        }),
        ..ToolResult::failure(reason)
    }
}

/// the effective explicit wait, after validation and alias normalization, for
/// a call that starts a command. Keep the original arguments for alias notices.
fn command_yield(call: &ToolCall) -> Result<Option<u64>> {
    match call.name.as_str() {
        "shell" => {
            let a = shell_args(&call.arguments)?;
            Ok((validate_shell(&a)? == ShellAction::Run)
                .then_some(a.yield_ms)
                .flatten())
        }
        "experiment" => {
            let mut a: ExperimentArgs = read_arguments(&call.arguments)?;
            a.validate()?;
            Ok(a.yield_ms)
        }
        _ => Ok(None),
    }
}

fn with_data(found: Result<(ToolResult, Option<Value>)>) -> (ToolResult, codemode::Data) {
    match found {
        Ok((result, Some(data))) => (result, codemode::Data::Value(data)),
        Ok((result, None)) => (result, codemode::Data::FromText),
        Err(error) => (ToolResult::failure(error), codemode::Data::FromText),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillArgs {
    location: String,
    #[serde(default)]
    resource: String,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArgs {
    #[serde(default)]
    action: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    ids: Option<Vec<String>>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    yield_ms: Option<u64>,
    /// A spelling models often use for `yield_ms`; it only bounds how long
    /// the call observes, so reading it as `yield_ms` is harmless.
    #[serde(default)]
    yield_time_ms: Option<u64>,
    #[serde(default)]
    force: bool,
}
/// The longest one shell call observes; the process outlives it.
const MAX_YIELD_MS: u64 = 30000;
/// Models often omit `action`; with a command, run is the only meaning.
fn shell_args(arguments: &Value) -> Result<ShellArgs> {
    let mut a: ShellArgs = read_arguments(arguments)?;
    if a.action.is_empty() && !a.command.is_empty() {
        a.action = "run".into();
    }
    a.yield_ms = yield_alias(a.yield_ms, a.yield_time_ms)?;
    Ok(a)
}
/// `yield_time_ms` stands in for `yield_ms` unless the two disagree.
fn yield_alias(ms: Option<u64>, alias: Option<u64>) -> Result<Option<u64>> {
    match (ms, alias) {
        (Some(ms), Some(alias)) if ms != alias => Err(ToolError(
            "yield_time_ms disagrees with yield_ms; pass only yield_ms".into(),
        )),
        (ms, alias) => Ok(ms.or(alias)),
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellAction {
    Run,
    Poll,
    Wait,
    Stop,
    List,
}
fn validate_shell(a: &ShellArgs) -> Result<ShellAction> {
    if a.action != "wait" && (a.ids.is_some() || a.until.is_some()) {
        return Err(ToolError("ids and until apply only to shell wait".into()));
    }
    match a.action.as_str() {
        "" => Err(ToolError(
            "shell needs a command to run, or an action: poll, wait, stop, or list".into(),
        )),
        "run" if a.command.is_empty() => Err(ToolError("run needs a command".into())),
        "poll" | "stop" if a.id.is_empty() => Err(ToolError(format!("{} needs an id", a.action))),
        "run" => Ok(ShellAction::Run),
        "poll" => Ok(ShellAction::Poll),
        "wait" => {
            if !a.id.is_empty() || !a.command.is_empty() || !a.cwd.is_empty() || a.force {
                return Err(ToolError(
                    "wait takes ids, until, and yield_ms, not id, command, cwd, or force".into(),
                ));
            }
            if a.until.as_deref().is_some_and(|until| until != "all") {
                return Err(ToolError("shell wait only supports until: all".into()));
            }
            let ids = a.ids.as_deref().unwrap_or_default();
            if !(1..=4).contains(&ids.len()) || ids.iter().any(String::is_empty) {
                return Err(ToolError(
                    "wait needs one to four nonempty shell ids".into(),
                ));
            }
            Ok(ShellAction::Wait)
        }
        "stop" => Ok(ShellAction::Stop),
        "list" => Ok(ShellAction::List),
        _ => Err(ToolError(format!("unknown action {:?}", a.action))),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExperimentArgs {
    hypothesis: String,
    expected: String,
    command: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    yield_ms: Option<u64>,
    /// The spelling models use for `yield_ms`. Like it, it bounds how long the
    /// call observes and nothing else, so reading it as `yield_ms` is harmless.
    #[serde(default)]
    yield_time_ms: Option<u64>,
}
impl ExperimentArgs {
    fn validate(&mut self) -> Result<()> {
        for (field, text) in [
            ("hypothesis", &self.hypothesis),
            ("expected", &self.expected),
        ] {
            if text.trim().is_empty() || text.chars().count() > 2000 {
                return Err(ToolError(format!(
                    "{field} must contain 1 to 2000 characters"
                )));
            }
        }
        if self.command.trim().is_empty() || self.command.len() > 16384 {
            return Err(ToolError(
                "command must contain 1 to 16384 UTF-8 bytes".into(),
            ));
        }
        // a wait longer than one call can observe is the shell's business: it
        // clamps and says so, where a rejection here only costs a round trip.
        self.yield_ms = yield_alias(self.yield_ms, self.yield_time_ms)?;
        Ok(())
    }
}
/// Observation and cleanup still run after a panic elsewhere.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn decode<T: DeserializeOwned>(value: &Value) -> Result<T> {
    Ok(T::deserialize(value)?)
}

/// retry a malformed workspace call once, using the fields of its argument
/// struct. other tools still require the exact arguments they advertised.
fn read_arguments<T: DeserializeOwned>(value: &Value) -> Result<T> {
    Ok(T::deserialize(value).or_else(|_| T::deserialize(WorkspaceFields(value)))?)
}

struct WorkspaceFields<'a>(&'a Value);
impl<'de> serde::Deserializer<'de> for WorkspaceFields<'de> {
    type Error = serde_json::Error;

    fn deserialize_struct<V: serde::de::Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> serde_json::Result<V::Value> {
        // keep text such as a numeric path or a JSON file's contents intact.
        const NON_TEXT: &[&str] = &[
            "start_line",
            "line_count",
            "limit",
            "edits",
            "steps",
            "ids",
            "yield_ms",
            "yield_time_ms",
            "force",
            "tools",
            "crop",
            "downsample",
        ];
        let Some(mut args) = self.0.as_object().cloned() else {
            return self.deserialize_any(visitor);
        };
        // only declared fields may be omitted. a misspelling must still
        // reach deny_unknown_fields, even when the model supplied null.
        for &name in fields {
            let Some(value) = args.get_mut(name) else {
                continue;
            };
            if value.is_null() {
                // a missing replacement defaults to deletion. only a batch
                // leaves the top-level replacement unused.
                if name == "new_string" && self.0["edits"].is_null() {
                    continue;
                }
                args.remove(name);
            } else if NON_TEXT.contains(&name)
                && let Some(text) = value.as_str()
                && let Ok(parsed) = serde_json::from_str::<Value>(text)
                && !parsed.is_null()
                && !parsed.is_string()
            {
                *value = parsed;
            }
        }
        Value::Object(args).deserialize_any(visitor)
    }
    fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> serde_json::Result<V::Value> {
        self.0.deserialize_any(visitor)
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct
        map enum identifier ignored_any
    }
}

/// `path` joined to `directory`, with `.` dropped and `..` applied
/// lexically where that names what the kernel would. After a link or a
/// file, the kernel's `..` differs, so the rest is left for it to resolve.
pub fn resolve(directory: &Path, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        directory.join(path)
    };
    let mut normalized = PathBuf::new();
    let mut parts = joined.components();
    while let Some(part) = parts.next() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                // a missing entry has nothing to follow, so it pops too.
                let lexical = normalized.as_os_str().is_empty()
                    || std::fs::symlink_metadata(&normalized)
                        .map_or(true, |metadata| metadata.is_dir());
                if !lexical {
                    normalized.push("..");
                    normalized.extend(parts);
                    break;
                }
                if !normalized.pop() && !joined.is_absolute() {
                    normalized.push("..");
                }
            }
            part => normalized.push(part.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests;
