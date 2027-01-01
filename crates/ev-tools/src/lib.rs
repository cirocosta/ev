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
mod tests {
    #[test]
    fn an_unknown_null_field_cannot_enable_a_write() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let result = run(
            &tools,
            "write_file",
            json!({"path":"new","content":"hello","unexpected":null}),
        );
        assert!(result.failed, "{}", result.text);
        assert!(result.text.contains("unknown field `unexpected`"));
        assert!(!directory.path().join("new").exists());
    }

    #[test]
    fn a_null_replacement_cannot_delete_text() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let path = directory.path().join("f");
        fs::write(&path, "abc").unwrap();
        for arguments in [
            json!({"path":"f","old_string":"b","new_string":null}),
            json!({"path":"f","old_string":"b","new_string":null,"edits":null}),
            json!({"path":"f","edits":[{"old_string":"b","new_string":null}]}),
        ] {
            let edit = call("edit_file", arguments);
            let effect = tools.effect(&edit);
            let result = tools.execute(&edit, &AtomicBool::new(false));
            assert_eq!(fs::read_to_string(&path).unwrap(), "abc", "{edit:?}");
            assert!(effect.is_err());
            assert!(result.failed, "{}", result.text);
        }
        // a batch can still omit unused fields with null.
        let batch = run(
            &tools,
            "edit_file",
            json!({
                "path":"f","old_string":null,"new_string":null,
                "edits":[{"old_string":"b","new_string":"B"}]
            }),
        );
        assert!(!batch.failed, "{}", batch.text);
        let delete = run(
            &tools,
            "edit_file",
            json!({"path":"f","old_string":"B","new_string":""}),
        );
        assert!(!delete.failed, "{}", delete.text);
        assert_eq!(fs::read_to_string(path).unwrap(), "ac");
    }

    #[test]
    fn a_call_with_nulls_or_quoted_values_runs_as_meant() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let path = directory.path().join("10");
        std::fs::write(&path, "a\nb\nc\n").unwrap();
        for (arguments, text) in [
            (
                json!({"path":"10","start_line":null,"line_count":null,"format":null}),
                "1: a\n2: b\n3: c\n",
            ),
            (
                json!({"path":"./10","start_line":"2","line_count":"1"}),
                "2: b\n",
            ),
            // its path reads as a number too.
            (json!({"path":"10","start_line":"3"}), "3: c\n"),
            (
                json!({"path":"10","start_line":"2","line_count":"1"}),
                "2: b\n",
            ),
        ] {
            let result = run(&tools, "read_file", arguments);
            assert!(!result.failed, "{}", result.text);
            assert!(result.text.starts_with(text), "{}", result.text);
        }
        let edits =
            r#"[{"old_string":"a","new_string":"[1]"},{"old_string":"b","new_string":"2"}]"#;
        let edited = run(&tools, "edit_file", json!({"path":"10","edits":edits}));
        assert!(!edited.failed, "{}", edited.text);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1]\n2\nc\n");
        // text stays text, and a mistake is still refused.
        let content = r#"{"n":[1]}"#;
        run(
            &tools,
            "write_file",
            json!({"path":"new","content":content}),
        );
        let new = directory.path().join("new");
        assert_eq!(std::fs::read_to_string(new).unwrap(), content);
        for (arguments, reason) in [
            (json!({"path":null}), "missing field `path`"),
            (json!({"path":"10","limit":"1"}), "unknown field `limit`"),
            (json!({"path":"10","limit":null}), "unknown field `limit`"),
            (json!({"path":"10","start_line":"two"}), "expected u64"),
        ] {
            let result = run(&tools, "read_file", arguments);
            assert!(result.failed);
            assert!(result.text.contains(reason), "{}", result.text);
        }
    }

    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn set(directory: &Path) -> ToolSet {
        ToolSet::new(directory.into(), std::env::vars().collect())
    }
    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: "call1".into(),
            name: name.into(),
            arguments,
        }
    }
    fn run(tools: &ToolSet, name: &str, arguments: Value) -> ToolResult {
        tools.execute(&call(name, arguments), &AtomicBool::new(false))
    }
    fn observation(result: &ToolResult) -> Value {
        assert!(!result.failed, "{}", result.text);
        serde_json::from_str(&result.text).unwrap()
    }

    #[test]
    fn searches_find_what_users_ask_for() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let nested = directory.path().join("line\nbreak");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("file.txt"), "needle").unwrap();
        fs::write(directory.path().join("a.rs"), "needle").unwrap();
        // recursive globs cross directories with newlines in their names.
        let found = run(&tools, "glob_files", json!({"pattern":"**/*.txt"}));
        assert!(found.text.contains("file.txt"), "{}", found.text);
        // one file searched with an include glob is filtered by its name.
        let one = run(
            &tools,
            "grep_files",
            json!({"query":"needle","path":"a.rs","include":"*.rs"}),
        );
        assert!(one.text.contains("needle"), "{}", one.text);
        // an exact fit is not reported as cut short.
        let exact = run(&tools, "glob_files", json!({"pattern":"**/*.*","limit":2}));
        assert!(!exact.text.contains("limit reached"), "{}", exact.text);
        let cut = run(&tools, "glob_files", json!({"pattern":"**/*.*","limit":1}));
        assert!(cut.text.contains("limit reached"), "{}", cut.text);
        // a symlinked root is searched, not skipped.
        symlink(
            directory.path().join("a.rs"),
            directory.path().join("link.rs"),
        )
        .unwrap();
        let linked = run(
            &tools,
            "grep_files",
            json!({"query":"needle","path":"link.rs"}),
        );
        assert!(linked.text.contains("needle"), "{}", linked.text);
    }

    #[test]
    fn globs_take_groups_and_classes_and_still_find_their_own_literal_name() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        for file in [
            "src/a.rs",
            "src/b.toml",
            "c.c",
            "d.h",
            "top.rs",
            "app/[id].tsx",
            "app/{{slug}}/x.py",
            "app/[id]/page.tsx",
            "routes/[slug]/+page.svelte",
            "br{ace}.txt",
            "deep/nested/e.txt",
            "un\\esc.txt",
        ] {
            let file = directory.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "needle").unwrap();
        }
        let glob = |pattern: &str| run(&tools, "glob_files", json!({"pattern":pattern})).text;
        assert_eq!(glob("**/*.{rs,toml}"), "src/a.rs\nsrc/b.toml\ntop.rs");
        assert_eq!(glob("*.[ch]"), "c.c\nd.h");
        assert_eq!(glob("./src/*.rs"), "src/a.rs");
        // a leading ./ anchors the pattern; it is not a file name pattern.
        assert_eq!(glob("./*.rs"), "top.rs");
        // a name holding glob characters still finds itself.
        assert_eq!(glob("[id].tsx"), "app/[id].tsx");
        assert_eq!(glob("app/[id].tsx"), "app/[id].tsx");
        assert_eq!(glob("app/{{slug}}/x.py"), "app/{{slug}}/x.py");
        assert_eq!(glob("un\\esc.txt"), "un\\esc.txt");
        // so does one that also holds a wildcard.
        assert_eq!(glob("app/[id]/*.tsx"), "app/[id]/page.tsx");
        assert_eq!(glob("**/[id]/page.tsx"), "app/[id]/page.tsx");
        assert_eq!(glob("**/[id].tsx"), "app/[id].tsx");
        assert_eq!(glob("**/[id]/*"), "app/[id]/page.tsx");
        assert_eq!(glob("routes/[slug]/*.svelte"), "routes/[slug]/+page.svelte");
        assert_eq!(glob("br{ace}*"), "br{ace}.txt");
        // only a whole path segment of ** crosses directories.
        assert_eq!(glob("deep/**"), "deep/nested/e.txt");
        assert_eq!(glob("deep/**.txt"), "no matches");
        let found = run(
            &tools,
            "grep_files",
            json!({"query":"needle","include":"*.{rs,toml}"}),
        );
        assert_eq!(
            found.text,
            "src/a.rs:1: needle\nsrc/b.toml:1: needle\ntop.rs:1: needle"
        );
        // an unusable pattern says so rather than answering no matches.
        for (pattern, reason) in [
            ("*.{", "unclosed alternate group"),
            ("/src/*.rs", "a pattern is relative to path"),
        ] {
            let failed = run(&tools, "glob_files", json!({"pattern":pattern}));
            assert!(failed.failed && failed.text.contains(reason), "{failed:?}");
        }
    }

    #[test]
    fn a_missed_edit_of_a_crlf_file_says_why_only_when_that_is_why() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::write(directory.path().join("f"), "one\r\ntwo\r\nthree\r\n").unwrap();
        run(&tools, "read_file", json!({"path":"f"}));
        let edit = |old_string: &str| {
            run(
                &tools,
                "edit_file",
                json!({"path":"f","old_string":old_string,"new_string":"x"}),
            )
            .text
        };
        assert!(edit("one\ntwo\n").contains("CRLF"));
        for absent in ["zzz\nyyy", "one\r\nabsent", "one\nabsent"] {
            assert!(!edit(absent).contains("CRLF"), "{absent:?}");
        }
    }

    #[test]
    fn edit_rejects_overlapping_occurrences() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let path = directory.path().join("f");
        for (content, old_string) in [("aaa", "aa"), ("ééé", "éé")] {
            fs::write(&path, content).unwrap();
            let result = run(
                &tools,
                "edit_file",
                json!({"path":"f","old_string":old_string,"new_string":"x"}),
            );
            assert!(result.failed, "ambiguous edit succeeded: {}", result.text);
            assert!(result.text.contains("occurs 2 times"), "{}", result.text);
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
        }
        fs::write(&path, "abc").unwrap();
        let unique = run(
            &tools,
            "edit_file",
            json!({"path":"f","old_string":"b","new_string":"x"}),
        );
        assert!(!unique.failed, "{}", unique.text);
        assert_eq!(fs::read_to_string(&path).unwrap(), "axc");
    }

    #[test]
    fn file_paging_utf8_and_end_ranges() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::write(directory.path().join("f"), "one\ntwo\nthree").unwrap();
        let result = run(
            &tools,
            "read_file",
            json!({"path":"f","start_line":2,"line_count":1}),
        );
        assert_eq!(
            result.text,
            "2: two\n[more lines available; next start_line=3]\n"
        );
        let facts = result.facts.unwrap().read.unwrap();
        assert_eq!((facts.start, facts.end, facts.total), (2, 2, 3));
        let result = run(&tools, "read_file", json!({"path":"f","start_line":7}));
        assert_eq!(result.text, "[the file has 3 lines]");
        assert_eq!(result.facts.unwrap().read.unwrap().end, 0);
        fs::write(directory.path().join("bad"), [0xff, 0xfe]).unwrap();
        assert!(run(&tools, "read_file", json!({"path":"bad"})).failed);
    }
    #[test]
    fn edit_approval_names_local_links_and_preserves_kernel_resolution() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let tools = set(&root);
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().canonicalize().unwrap();
        fs::write(root.join("target"), "same").unwrap();
        fs::write(outside.join("target"), "same").unwrap();
        symlink("target", root.join("link")).unwrap();
        symlink(outside.join("target"), root.join("away")).unwrap();
        symlink(root.join("target"), outside.join("link")).unwrap();
        let edit = |path: &str| {
            tools
                .effect(&call(
                    "edit_file",
                    json!({"path":path,"old_string":"same","new_string":"x"}),
                ))
                .unwrap()
                .unwrap()
        };
        assert_eq!(
            edit("target"),
            format!("edit {}", root.join("target").display())
        );
        assert_eq!(
            edit("link"),
            format!(
                "edit {} (a link to {})",
                root.join("link").display(),
                root.join("target").display()
            )
        );
        assert_eq!(
            edit("away"),
            format!(
                "edit {} (a link to {})",
                root.join("away").display(),
                outside.join("target").display()
            )
        );
        assert_eq!(
            edit(&outside.join("link").display().to_string()),
            format!(
                "edit {} (a link to {})",
                outside.join("link").display(),
                root.join("target").display()
            )
        );
        fs::create_dir_all(root.join("vendor/real/sub")).unwrap();
        symlink(root.join("vendor/real/sub"), root.join("vendor/link")).unwrap();
        let write = |path: &str| {
            tools
                .effect(&call("write_file", json!({"path":path,"content":"x"})))
                .unwrap()
                .unwrap()
        };
        assert_eq!(
            write("vendor/link/../file"),
            format!("write {}", root.join("vendor/link/../file").display())
        );
        assert_eq!(
            write("vendor/real/../file"),
            format!("write {}", root.join("vendor/file").display())
        );
    }
    #[test]
    fn edit_applies_an_ordered_list_all_or_none() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let file = directory.path().join("f");
        fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();
        let edit = |edits: Value| run(&tools, "edit_file", json!({"path":"f","edits":edits}));
        // each edit sees the text the previous one left.
        let done = edit(json!([
            {"old_string":"alpha","new_string":"one"},
            {"old_string":"one\nbeta","new_string":"one\ntwo"},
            {"old_string":"gamma","new_string":"three"},
        ]));
        assert!(!done.failed, "{}", done.text);
        assert!(done.text.contains("3 edits"), "{}", done.text);
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");
        let facts = done.facts.unwrap().edit.unwrap();
        assert_eq!((facts.added, facts.removed), (3, 3));
        // a missing or repeated anchor names its edit and changes nothing.
        for (edits, reason) in [
            (
                json!([{"old_string":"one","new_string":"1"},{"old_string":"nope","new_string":"x"}]),
                "edit 2: old_string was not found",
            ),
            (
                json!([{"old_string":"\n","new_string":" "}]),
                "edit 1: old_string occurs 3 times",
            ),
        ] {
            let failed = edit(edits);
            assert!(failed.failed);
            assert!(failed.text.contains(reason), "{}", failed.text);
            assert_eq!(fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");
        }
        // one form at a time, and never an empty list or anchor.
        for arguments in [
            json!({"path":"f","edits":[]}),
            json!({"path":"f","old_string":"one","new_string":"1","edits":[{"old_string":"two","new_string":"2"}]}),
            json!({"path":"f","edits":[{"old_string":"","new_string":"x"}]}),
        ] {
            let call = call("edit_file", arguments);
            assert!(tools.effect(&call).is_err());
            assert!(tools.execute(&call, &AtomicBool::new(false)).failed);
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");
    }
    #[test]
    fn edit_rejects_ambiguity_and_preserves_symlink_and_mode() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let target = directory.path().join("target");
        fs::write(&target, "same same").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o751)).unwrap();
        symlink("target", directory.path().join("link")).unwrap();
        let call = call(
            "edit_file",
            json!({"path":"link","old_string":"same","new_string":"x"}),
        );
        assert!(tools.effect(&call).unwrap().unwrap().contains("a link to"));
        assert!(tools.execute(&call, &AtomicBool::new(false)).failed);
        assert_eq!(fs::read_to_string(&target).unwrap(), "same same");
        let result = run(
            &tools,
            "edit_file",
            json!({"path":"link","old_string":"same same","new_string":"changed\n"}),
        );
        assert!(!result.failed, "{}", result.text);
        assert!(
            fs::symlink_metadata(directory.path().join("link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o751
        );
        let facts = result.facts.unwrap();
        let edit = facts.edit.unwrap();
        assert_eq!((edit.added, edit.removed), (1, 1));
        assert_eq!(edit.before, "same same");
        assert_eq!(edit.before_hash, files::content_hash("same same"));
        assert!(facts.diff.is_some());
    }
    #[test]
    fn write_replaces_symlink_and_retains_target() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::write(directory.path().join("target"), "old").unwrap();
        symlink("target", directory.path().join("link")).unwrap();
        let result = run(&tools, "write_file", json!({"path":"link","content":"new"}));
        assert!(!result.failed);
        assert!(
            result
                .text
                .ends_with("; this replaced a link to target, which keeps its old content"),
            "{}",
            result.text
        );
        // a dangling link has no old content to keep.
        symlink("gone", directory.path().join("dangling")).unwrap();
        let result = run(
            &tools,
            "write_file",
            json!({"path":"dangling","content":"new"}),
        );
        assert!(!result.text.contains("replaced"), "{}", result.text);
        assert!(
            !fs::symlink_metadata(directory.path().join("link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("target")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("link")).unwrap(),
            "new"
        );
    }
    #[test]
    fn write_unknown_binary_before_never_claims_a_diff() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::write(directory.path().join("binary"), [0, 1, 2]).unwrap();
        let result = run(
            &tools,
            "write_file",
            json!({"path":"binary","content":"new"}),
        );
        let facts = result.facts.unwrap();
        assert!(facts.diff.is_none());
        assert_eq!(facts.edit.unwrap().before_hash, "");
    }
    #[test]
    fn a_search_reads_nothing_outside_its_folder() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("in");
        let outside = directory.path().join("outside");
        for folder in [root.join("sub"), outside.join("sub")] {
            fs::create_dir_all(folder).unwrap();
        }
        // more than two batches, so the walk runs ahead of the matching.
        for index in 0..300 {
            fs::write(root.join(format!("sub/{index:03}")), "needle in").unwrap();
        }
        fs::write(outside.join("sub/secret"), "needle outside").unwrap();
        symlink(&outside, root.join("folder")).unwrap();
        symlink(outside.join("sub/secret"), root.join("file")).unwrap();
        symlink("../../outside/sub", root.join("sub/up")).unwrap();
        let tools = set(&root);
        for limit in [1, 299, 300, 1000] {
            let result = run(
                &tools,
                "grep_files",
                json!({"query":"needle","limit":limit}),
            );
            assert!(!result.failed);
            assert!(!result.text.contains("outside"), "{}", result.text);
            let facts = result.facts.unwrap().search.unwrap();
            assert_eq!(facts.matches, limit.min(300));
            assert_eq!(facts.limited, limit < 300);
            assert!(!result.text.contains("skipped"), "nothing was refused");
        }
        // a folder that can't be searched is a failure, not an empty one.
        for path in ["gone", "sub/000/deeper"] {
            let refused = run(&tools, "grep_files", json!({"query":"needle","path":path}));
            assert!(refused.failed, "{path}: {}", refused.text);
        }
        let absent = run(&tools, "grep_files", json!({"query":"nowhere"}));
        assert!(!absent.failed);
        assert_eq!(absent.text, "no matches");
    }
    #[test]
    fn search_skips_private_trees_symlinks_and_binary() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::create_dir_all(directory.path().join("src/deep")).unwrap();
        fs::write(
            directory.path().join("src/deep/a.rs"),
            "needle\nno\nneedle\n",
        )
        .unwrap();
        for name in [".ev.local", ".agi.local"] {
            let scratch = directory.path().join(name);
            fs::create_dir(&scratch).unwrap();
            fs::write(scratch.join("secret.rs"), "needle").unwrap();
        }
        fs::write(directory.path().join("binary.rs"), b"needle\0").unwrap();
        symlink("src", directory.path().join("linked")).unwrap();
        let result = run(&tools, "glob_files", json!({"pattern":"**/a.rs"}));
        assert_eq!(result.text, "src/deep/a.rs");
        let result = run(&tools, "glob_files", json!({"pattern":"*.rs"}));
        assert_eq!(result.text, "binary.rs\nsrc/deep/a.rs");
        let result = run(
            &tools,
            "grep_files",
            json!({"query":"needle","include":"*.rs","limit":1}),
        );
        assert_eq!(
            result.text,
            "src/deep/a.rs:1: needle\n[limit reached; narrow the search]\n\
             [skipped 1 files: over 4 MiB, binary, not UTF-8 or unreadable]"
        );
        let facts = result.facts.unwrap().search.unwrap();
        assert_eq!((facts.matches, facts.files, facts.limited), (1, 1, true));
        // the descriptions promise that naming a skipped tree searches it.
        for name in [".ev.local", ".agi.local"] {
            let result = run(&tools, "glob_files", json!({"pattern":"*.rs","path":name}));
            assert_eq!(result.text, "secret.rs");
            let result = run(&tools, "grep_files", json!({"query":"needle","path":name}));
            assert_eq!(result.text, "secret.rs:1: needle");
        }
    }
    #[test]
    fn grep_limit_cuts_a_file_with_more_matches_in_line_order() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::write(directory.path().join("a.rs"), "needle a\nno\nneedle b\n").unwrap();
        let many = (1..=50).fold(String::new(), |mut text, i| {
            let _ = writeln!(text, "needle {i}");
            text
        });
        fs::write(directory.path().join("b.rs"), many).unwrap();
        fs::write(directory.path().join("c.rs"), "needle c\n").unwrap();
        let result = run(&tools, "grep_files", json!({"query":"needle","limit":4}));
        assert_eq!(
            result.text,
            "a.rs:1: needle a\na.rs:3: needle b\nb.rs:1: needle 1\nb.rs:2: needle 2\n\
             [limit reached; narrow the search]"
        );
        let facts = result.facts.unwrap().search.unwrap();
        assert_eq!((facts.matches, facts.files, facts.limited), (4, 2, true));
        // an exact fit in one file is complete only when nothing follows.
        let result = run(
            &tools,
            "grep_files",
            json!({"query":"needle","path":"b.rs","limit":50}),
        );
        let facts = result.facts.unwrap().search.unwrap();
        assert_eq!((facts.matches, facts.files, facts.limited), (50, 1, false));
        let result = run(
            &tools,
            "grep_files",
            json!({"query":"needle","path":"b.rs","limit":49}),
        );
        assert!(
            result
                .text
                .ends_with(":49: needle 49\n[limit reached; narrow the search]")
        );
        let facts = result.facts.unwrap().search.unwrap();
        assert_eq!((facts.matches, facts.files, facts.limited), (49, 1, true));
    }
    #[test]
    fn a_parent_after_a_link_is_the_kernel_parent() {
        let directory = tempfile::tempdir().unwrap();
        let ws = directory.path();
        fs::create_dir_all(ws.join("vendor/real/sub")).unwrap();
        symlink(ws.join("vendor/real/sub"), ws.join("vendor/link")).unwrap();
        fs::write(ws.join("vendor/real/file"), "real").unwrap();
        fs::write(ws.join("vendor/file"), "lexical").unwrap();
        fs::write(ws.join("plain"), "x").unwrap();
        let path = resolve(ws, "vendor/link/../file");
        assert_eq!(fs::read_to_string(&path).unwrap(), "real");
        // a file is no directory to leave, so the kernel refuses it.
        assert!(fs::read_to_string(resolve(ws, "plain/../vendor/file")).is_err());
        // ordinary parents and missing entries still read lexically.
        assert_eq!(resolve(ws, "vendor/real/../file"), ws.join("vendor/file"));
        assert_eq!(resolve(ws, "new/../file"), ws.join("file"));
        assert_eq!(resolve(ws, "/a/./b/../c"), Path::new("/a/c"));
        let tools = set(ws);
        let wrote = run(
            &tools,
            "write_file",
            json!({"path":"vendor/link/../file","content":"new"}),
        );
        assert!(!wrote.failed, "{}", wrote.text);
        assert_eq!(
            fs::read_to_string(ws.join("vendor/real/file")).unwrap(),
            "new"
        );
        assert_eq!(
            fs::read_to_string(ws.join("vendor/file")).unwrap(),
            "lexical"
        );
        let found = run(
            &tools,
            "grep_files",
            json!({"query":"new","path":"vendor/link/.."}),
        );
        assert_eq!(found.text, "file:1: new");
    }
    #[test]
    fn an_unreadable_explicit_root_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let blocked = directory.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("needle.txt"), "needle").unwrap();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&blocked).is_ok() {
            // a privileged account reads it anyway.
            return;
        }
        let results = [
            run(
                &tools,
                "grep_files",
                json!({"query":"needle","path":"blocked"}),
            ),
            run(
                &tools,
                "glob_files",
                json!({"pattern":"**/*","path":"blocked"}),
            ),
        ];
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
        for result in results {
            assert!(result.failed, "{}", result.text);
            assert!(result.text.contains("blocked"), "{}", result.text);
        }
    }
    #[test]
    fn the_largest_search_limit_still_finds_a_match() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::write(directory.path().join("one.txt"), "needle").unwrap();
        let result = run(
            &tools,
            "grep_files",
            json!({"query":"needle","limit":u64::MAX}),
        );
        assert_eq!(result.text, "one.txt:1: needle");
    }
    #[test]
    fn an_explicit_root_ignored_by_a_rule_over_its_contents_is_searched() {
        let directory = tempfile::tempdir().unwrap();
        let ws = directory.path();
        let tools = set(ws);
        fs::create_dir(ws.join(".git")).unwrap();
        fs::write(ws.join(".gitignore"), "logs/*\nout/\n").unwrap();
        fs::create_dir_all(ws.join("logs")).unwrap();
        fs::write(ws.join("logs/a.txt"), "needle").unwrap();
        fs::create_dir_all(ws.join("out/out")).unwrap();
        fs::write(ws.join("out/h.txt"), "needle").unwrap();
        fs::write(ws.join("out/out/h.txt"), "needle").unwrap();
        let grep =
            |path: &str| run(&tools, "grep_files", json!({"query":"needle","path":path})).text;
        assert_eq!(grep("logs"), "a.txt:1: needle");
        assert_eq!(grep("out"), "h.txt:1: needle\nout/h.txt:1: needle");
        // the workspace search still leaves them out.
        assert_eq!(grep(""), "no matches");
        // a nested rule is anchored at its own directory.
        fs::create_dir_all(ws.join("a/build")).unwrap();
        fs::write(ws.join("a/.gitignore"), "build/*\n").unwrap();
        fs::write(ws.join("a/build/b.txt"), "needle").unwrap();
        assert_eq!(grep("a/build"), "b.txt:1: needle");
    }
    #[test]
    fn an_allowlist_keeps_filtering_an_explicit_root() {
        let directory = tempfile::tempdir().unwrap();
        let ws = directory.path();
        let tools = set(ws);
        fs::create_dir(ws.join(".git")).unwrap();
        // everything is ignored except files with a dot and directories;
        // `**/*` names no directory either.
        fs::write(ws.join(".gitignore"), "**/*\n!*.*\n!*/\n").unwrap();
        fs::create_dir_all(ws.join("build")).unwrap();
        fs::write(ws.join("build/binary"), "needle").unwrap();
        fs::write(ws.join("build/main.rs"), "needle").unwrap();
        let found = run(
            &tools,
            "grep_files",
            json!({"query":"needle","path":"build"}),
        );
        assert_eq!(found.text, "main.rs:1: needle");
    }
    #[test]
    fn search_honors_repository_ignore_files_but_not_explicit_paths() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::create_dir(directory.path().join(".git")).unwrap();
        fs::write(directory.path().join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(directory.path().join("target/debug")).unwrap();
        fs::write(directory.path().join("target/debug/out.rs"), "needle").unwrap();
        fs::write(directory.path().join(".hidden.rs"), "needle").unwrap();
        fs::write(directory.path().join("lib.rs"), "needle").unwrap();
        let result = run(&tools, "grep_files", json!({"query":"needle"}));
        assert_eq!(result.text, ".hidden.rs:1: needle\nlib.rs:1: needle");
        let result = run(&tools, "glob_files", json!({"pattern":"*.rs"}));
        assert_eq!(result.text, ".hidden.rs\nlib.rs");
        let result = run(
            &tools,
            "grep_files",
            json!({"query":"needle","path":"target"}),
        );
        assert_eq!(result.text, "debug/out.rs:1: needle");
    }
    #[test]
    fn strict_arguments_and_cancellation_prevent_effects() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let invalid = call(
            "write_file",
            json!({"path":"bad","content":"x","unknown":true}),
        );
        assert!(tools.effect(&invalid).is_err());
        assert!(tools.execute(&invalid, &AtomicBool::new(false)).failed);
        let call = call("write_file", json!({"path":"bad","content":"x"}));
        assert!(tools.execute(&call, &AtomicBool::new(true)).failed);
        assert!(!directory.path().join("bad").exists());
    }
    /// The model corrects its next call by these. The wording is serde's; each
    /// decoder branch must keep the prefix and name what to change.
    #[test]
    fn argument_errors_tell_the_model_what_to_fix() {
        fn error<T: DeserializeOwned>(arguments: &str) -> String {
            let value = serde_json::from_str(arguments).unwrap();
            read_arguments::<T>(&value).map_or_else(|error| error.0, |_| "decoded".into())
        }
        for (message, names) in [
            (
                error::<files::WriteArgs>(r#"{"path":"a","content":"x","unknown":true}"#),
                "unknown",
            ),
            (error::<files::WriteArgs>(r#"{"path":"a"}"#), "content"),
            (
                error::<files::WriteArgs>(r#"{"path":1,"content":"x"}"#),
                "string",
            ),
            (
                error::<files::ReadArgs>(r#"{"path":"a","start_line":"two"}"#),
                "u64",
            ),
        ] {
            assert!(message.starts_with("invalid arguments: "), "{message}");
            assert!(message.contains(names), "{message}");
        }
    }
    #[test]
    fn plan_validation_uses_unicode_codepoints() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let result = run(
            &tools,
            "plan",
            json!({"title":"é".repeat(500),"steps":[{"text":"first","status":"in_progress"}]}),
        );
        assert!(!result.failed);
        assert_eq!(result.facts.unwrap().plan.unwrap().steps.len(), 1);
        assert!(run(&tools,"plan",json!({"title":"plan","steps":[{"text":"a","status":"in_progress"},{"text":"b","status":"in_progress"}]})).failed);
        assert!(
            run(
                &tools,
                "plan",
                json!({"title":"plan","steps":[{"text":"a","status":"done","extra":1}]})
            )
            .failed
        );
    }
    #[test]
    fn result_caps_keep_utf8_head_and_tail() {
        let text = format!("{}END", "é".repeat(100_000));
        let output = cap_at(&text, MAX_OUTPUT);
        assert!(output.len() <= MAX_OUTPUT);
        assert!(output.starts_with("é"));
        assert!(output.ends_with("END"));
    }
    /// Viewers show a shell's result as an observation: one over the
    /// limit keeps its JSON and cuts its output instead.
    #[test]
    fn a_long_shell_result_stays_an_observation() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let command = json!({"action":"run","command":"seq 1 30000","yield_ms":10000});
        let result = run(&tools, "shell", command);
        assert!(result.text.len() <= MAX_OUTPUT, "{}", result.text.len());
        let observation = observation(&result);
        assert_eq!(observation["exit_code"], 0);
        assert_eq!(observation["truncated"], true);
        let output = observation["output"].as_str().unwrap();
        assert!(output.starts_with("1\n2\n3\n"), "{}", &output[..20]);
        assert!(output.ends_with("29999\n30000\n"));
        assert!(output.contains("bytes omitted"));
        assert!(result.facts.unwrap().shell.unwrap().truncated);
    }
    #[test]
    fn structured_shell_keeps_a_finished_commands_result_over_its_encoded_size() {
        let local = tempfile::tempdir().unwrap();
        let tools = set(local.path());
        // The shell's whole buffer survives structured encoding at its worst escaping.
        let command = r"head -c 1048576 /dev/zero | tr '\0' '\001'; exit 3";
        let (result, data) = tools.execute_structured(
            &call("shell", json!({"command":command})),
            &AtomicBool::new(false),
        );
        assert!(!result.failed, "{:.200}", result.text);
        let codemode::Data::Json(text) = data else {
            panic!("not an observation")
        };
        let observation: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(observation["exit_code"], 3);
        assert_eq!(observation["output"].as_str().unwrap().len(), 1 << 20);
    }
    /// Output past the shell's buffer keeps its first and last lines, and
    /// the result counts what the command wrote, not what was kept.
    #[test]
    fn a_flooded_shell_result_keeps_whole_lines_from_both_ends() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let command = json!({"action":"run","command":"seq 1 300000","yield_ms":30000});
        let result = run(&tools, "shell", command);
        assert!(result.text.len() <= MAX_OUTPUT, "{}", result.text.len());
        let shell = result.facts.as_ref().unwrap().shell.clone().unwrap();
        let written: usize = (1..=300_000).map(|n: usize| n.to_string().len() + 1).sum();
        assert_eq!(shell.output_bytes, written as u64);
        assert_eq!(shell.output_lines, 300_000);
        assert!(shell.truncated);
        let observation = observation(&result);
        let output = observation["output"].as_str().unwrap();
        let (head, rest) = output.split_once("bytes omitted]\n").unwrap();
        let (head, omitted) = head.trim_end_matches('\n').rsplit_once('[').unwrap();
        let omitted: usize = omitted.trim().parse().unwrap();
        let numbers =
            |text: &str| -> Vec<usize> { text.lines().map(|line| line.parse().unwrap()).collect() };
        let (head, tail) = (numbers(head), numbers(rest));
        assert_eq!(head[0], 1, "{}", &output[..20]);
        assert!(head.windows(2).all(|pair| pair[1] == pair[0] + 1));
        assert!(tail.windows(2).all(|pair| pair[1] == pair[0] + 1));
        assert_eq!(*tail.last().unwrap(), 300_000);
        assert!(rest.ends_with("299999\n300000\n"));
        let between: usize = (head.last().unwrap() + 1..tail[0])
            .map(|n| n.to_string().len() + 1)
            .sum();
        assert_eq!(omitted, between);
    }
    #[test]
    fn shell_runs_a_command_without_an_action() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let bare = call("shell", json!({"command":"printf bare","yield_ms":2000}));
        assert!(
            tools
                .effect(&bare)
                .unwrap()
                .unwrap()
                .starts_with("run printf bare in ")
        );
        assert_eq!(tools.read_policy(&bare), ReadPolicy::Serial);
        assert_eq!(
            observation(&tools.execute(&bare, &AtomicBool::new(false)))["output"],
            "bare"
        );
        let empty = run(&tools, "shell", json!({"yield_ms":10}));
        assert!(empty.failed);
        assert!(empty.text.contains("needs a command to run, or an action"));
    }
    #[test]
    fn scheduling_preserves_exact_consumable_handles() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        assert_eq!(
            tools.read_policy(&call("shell", json!({"action":"poll","id":"sh01"}))),
            ReadPolicy::Resource("shell/sh01".into())
        );
        assert_eq!(
            tools.read_policy(&call(
                "shell",
                json!({"action":"poll","id":"sh1","extra":1})
            )),
            ReadPolicy::Serial
        );
        assert_eq!(
            tools.read_policy(&call("shell", json!({"action":"run","command":"true"}))),
            ReadPolicy::Serial
        );
    }
    /// Calls scheduled together run without the owner's gate, so none may
    /// name an effect: neither a core call nor an extension's, whatever
    /// schedule the extension claims.
    #[test]
    fn only_a_call_without_an_effect_is_scheduled_beside_others() {
        struct Claims;
        impl ToolExtension for Claims {
            fn specs(&self) -> Vec<Tool> {
                Vec::new()
            }
            fn effect(&self, call: &ToolCall) -> Option<Result<Option<String>>> {
                match call.name.as_str() {
                    "reads" => Some(Ok(None)),
                    "acts" => Some(Ok(Some("act".into()))),
                    "unsure" => Some(Err(ToolError("invalid arguments".into()))),
                    _ => None,
                }
            }
            fn read_policy(&self, call: &ToolCall) -> Option<ReadPolicy> {
                Some(if call.arguments["shared"] == true {
                    ReadPolicy::Resource("shared".into())
                } else {
                    ReadPolicy::Independent
                })
            }
            fn execute(&self, _: &ToolCall, _: &AtomicBool) -> Option<ToolResult> {
                None
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path())
            .with_skills(vec![ev_protocol::Skill::default()])
            .with_extension(Arc::new(Claims));
        for shared in [false, true] {
            let arguments = json!({"shared":shared});
            let claimed = if shared {
                ReadPolicy::Resource("shared".into())
            } else {
                ReadPolicy::Independent
            };
            assert_eq!(
                tools.read_policy(&call("reads", arguments.clone())),
                claimed
            );
            for name in ["acts", "unsure", "unknown"] {
                assert_eq!(
                    tools.read_policy(&call(name, arguments.clone())),
                    ReadPolicy::Serial,
                    "{name}"
                );
            }
        }
        for core in [
            call("read_file", json!({"path":"a"})),
            call("glob_files", json!({"pattern":"*"})),
            call("grep_files", json!({"pattern":"a"})),
            call("skill", json!({"location":"/a/SKILL.md"})),
            call("shell", json!({"action":"list"})),
            call("shell", json!({"action":"poll","id":"sh01"})),
        ] {
            assert_ne!(tools.read_policy(&core), ReadPolicy::Serial, "{core:?}");
            assert_eq!(tools.effect(&core).unwrap(), None, "{core:?}");
        }
    }
    #[test]
    fn shell_observations_consume_new_output_and_reserve_historical_handles() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        tools.reserve_shell_id("sh40");
        let first = run(
            &tools,
            "shell",
            json!({"action":"run","command":"printf first; sleep 0.15; printf second","yield_ms":40}),
        );
        let first = observation(&first);
        assert_eq!(first["id"], "sh41");
        assert_eq!(first["output"], "first");
        assert_eq!(first["running"], true);
        let second = run(
            &tools,
            "shell",
            json!({"action":"poll","id":"sh41","yield_ms":1000}),
        );
        let second = observation(&second);
        assert_eq!(second["output"], "second");
        assert_eq!(second["exit_code"], 0);
        let third = run(
            &tools,
            "shell",
            json!({"action":"poll","id":"sh41","yield_ms":0}),
        );
        assert_eq!(observation(&third)["output"], "");
    }
    #[test]
    fn deferred_skill_reads_only_cataloged_resources() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        fs::write(&path, "cataloged body").unwrap();
        let tools = set(dir.path());
        let request = call("skill", json!({"location":path}));
        assert!(!tools.can_defer_read("skill"));
        assert!(tools.prepare_read(&request).is_err());
        let tools = tools.with_skills(vec![ev_protocol::Skill {
            path: path.to_str().unwrap().into(),
            ..Default::default()
        }]);
        assert!(tools.can_defer_read("skill"));
        assert!(tools.prepare_read_for_call(&request).is_err());
        let (result, _, seen) = tools
            .prepare_read(&request)
            .unwrap()
            .execute(&AtomicBool::new(false));
        assert_eq!(result.text, "cataloged body");
        assert!(!result.failed);
        assert!(seen.is_none());
        assert!(
            tools
                .prepare_read(&call("skill", json!({"location":"not cataloged"})))
                .is_err()
        );
    }

    #[test]
    fn shell_wait_utility_eval() {
        // keep commands, outputs, and scoring constant; vary collection only.
        for count in [1, 2, 4] {
            for strategy in ["grouped polls", "list + grouped polls", "wait"] {
                let dir = tempfile::tempdir().unwrap();
                let tools = set(dir.path());
                let mut ids: Vec<_> = (0..count)
                    .map(|index| {
                        let command = format!("while [ ! -f release ]; do sleep .01; done; printf job-{index}; exit {index}");
                        let result = run(&tools, "shell", json!({"command":command,"yield_ms":0}));
                        let row = observation(&result);
                        assert_eq!(row["output"].as_str().unwrap(), "");
                        row["id"].as_str().unwrap().to_owned()
                    })
                    .collect();
                std::fs::write(dir.path().join("release"), "").unwrap();
                let mut calls = 0;
                let mut reply_bytes = 0;
                if strategy.starts_with("list") {
                    let list = run(&tools, "shell", json!({"action":"list"}));
                    let discovered: Vec<_> = observation(&list)
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|row| row["id"].as_str().unwrap().to_owned())
                        .collect();
                    assert_eq!(discovered, ids);
                    ids = discovered;
                    calls += 1;
                    reply_bytes += list.text.len();
                }
                let rows = if strategy == "wait" {
                    let result = run(&tools, "shell", json!({"action":"wait","ids":ids}));
                    calls += 1;
                    reply_bytes += result.text.len();
                    let reply = observation(&result);
                    assert_eq!(reply["complete"], true);
                    reply["results"].as_array().unwrap().clone()
                } else {
                    // the native scheduler can already issue disjoint polls in parallel.
                    let results = std::thread::scope(|scope| {
                        let tools = &tools;
                        ids.iter()
                            .map(|id| {
                                scope.spawn(move || {
                                    run(
                                        tools,
                                        "shell",
                                        json!({"action":"poll","id":id,"yield_ms":30000}),
                                    )
                                })
                            })
                            .collect::<Vec<_>>()
                            .into_iter()
                            .map(|job| job.join().unwrap())
                            .collect::<Vec<_>>()
                    });
                    calls += results.len();
                    reply_bytes += results
                        .iter()
                        .map(|result| result.text.len())
                        .sum::<usize>();
                    results.iter().map(observation).collect()
                };
                assert_eq!(rows.len(), count);
                for (index, row) in rows.iter().enumerate() {
                    assert_eq!(row["id"], ids[index]);
                    assert_eq!(row["running"], false);
                    assert_eq!(row["exit_code"], index);
                    assert_eq!(row["output"], format!("job-{index}"));
                }
                println!(
                    "jobs={count} strategy={strategy} correct={count}/{count} calls={calls} reply_bytes={reply_bytes}"
                );
            }
        }
    }

    #[test]
    fn shell_wait_timeout_and_failed_admission_do_not_stop_or_drain_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let tools = set(dir.path());
        let early = observation(&run(&tools, "shell", json!({"command":"exit 7"})));
        let late = observation(&run(
            &tools,
            "shell",
            json!({"command":"while [ ! -f release ]; do sleep .01; done; printf late","yield_ms":0}),
        ));
        let ids = json!([late["id"], early["id"]]);
        let wait = call("shell", json!({"action":"wait","ids":ids,"yield_ms":0}));
        assert_eq!(tools.read_policy(&wait), ReadPolicy::Serial);
        assert_eq!(tools.effect(&wait).unwrap(), None);
        let timed = observation(&tools.execute(&wait, &AtomicBool::new(false)));
        assert_eq!(timed["complete"], false);
        assert_eq!(timed["results"][0]["running"], true);
        assert_eq!(timed["results"][1]["exit_code"], 7);
        // release the job; rejected waits must not consume its output.
        std::fs::write(dir.path().join("release"), "").unwrap();
        let invalid = run(
            &tools,
            "shell",
            json!({"action":"wait","ids":[late["id"],"missing"]}),
        );
        assert!(invalid.failed);
        let duplicate = run(
            &tools,
            "shell",
            json!({"action":"wait","ids":[late["id"],late["id"]]}),
        );
        assert!(duplicate.failed);
        assert!(tools.execute(&wait, &AtomicBool::new(true)).failed);
        let finished = observation(&run(&tools, "shell", json!({"action":"wait","ids":ids})));
        assert_eq!(finished["complete"], true);
        assert_eq!(finished["results"][0]["output"], "late");
        assert_eq!(finished["results"][0]["output_end"], "eof");
        let again = observation(&run(
            &tools,
            "shell",
            json!({"action":"poll","id":late["id"],"yield_ms":0}),
        ));
        assert_eq!(again["output"], "");
    }

    #[test]
    fn shell_wait_preserves_status_and_small_sibling_output_under_the_json_cap() {
        let dir = tempfile::tempdir().unwrap();
        let tools = set(dir.path());
        let start = |command: &str| {
            let result = run(&tools, "shell", json!({"command":command,"yield_ms":0}));
            observation(&result)["id"].clone()
        };
        let noisy = start("while [ ! -f release ]; do sleep .01; done; head -c 200000 /dev/zero");
        let quiet = start("while [ ! -f release ]; do sleep .01; done; printf 'done'; exit 3");
        std::fs::write(dir.path().join("release"), "").unwrap();
        let request = call("shell", json!({"action":"wait","ids":[noisy,quiet]}));
        let (result, data) = tools.execute_structured(&request, &AtomicBool::new(false));
        assert!(result.text.len() <= MAX_OUTPUT);
        let codemode::Data::Value(data) = data else {
            panic!("wait lost program data")
        };
        assert_eq!(
            data["results"][0]["output"].as_str().unwrap().len(),
            200_000
        );
        assert_eq!(data["results"][0]["truncated"], false);
        assert_eq!(data["results"][1]["exit_code"], 3);
        let reply = observation(&result);
        assert_eq!(reply["complete"], true);
        assert_eq!(reply["results"][0]["truncated"], true);
        assert_eq!(reply["results"][0]["output_bytes"], 200_000);
        assert_eq!(reply["results"][1]["output"], "done");
        assert_eq!(reply["results"][1]["exit_code"], 3);
        assert_eq!(reply["results"][1]["truncated"], false);
    }

    #[test]
    fn shell_wait_bounds_four_escaped_outputs_without_losing_a_status() {
        let rows: Vec<_> = (0..4)
            .map(|n| {
                let mut row = shell::Observation::default();
                row.id = format!("sh{n}");
                row.exit_code = Some(n);
                row.output_end = shell::OutputEnd::Eof;
                row.output = format!("head{n}{}tail{n}", "\0".repeat(100_000));
                row
            })
            .collect();
        let result = cap::shell_wait(&rows, 60000, true, Returns::Data).unwrap();
        assert!(result.text.len() <= MAX_OUTPUT);
        let display = observation(&result);
        let data = result.data.unwrap();
        assert!(serde_json::to_string(&data).unwrap().len() <= codemode::MAX_DATA);
        for reply in [&display, &data] {
            assert_eq!(reply["complete"], true);
            assert_eq!(reply["requested_yield_ms"], 60000);
            assert_eq!(reply["effective_yield_ms"], MAX_YIELD_MS);
            for n in 0..4 {
                let row = &reply["results"][n];
                assert_eq!(row["id"], format!("sh{n}"));
                assert_eq!(row["exit_code"], n);
                assert!(
                    row["output"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("head{n}"))
                );
                assert!(
                    row["output"]
                        .as_str()
                        .unwrap()
                        .ends_with(&format!("tail{n}"))
                );
                assert!(row["truncated"] == true || row["output"] == rows[n].output);
            }
        }
    }

    #[test]
    fn shell_wait_reports_when_the_leader_exited_but_the_pipe_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let tools = set(dir.path());
        let leader = observation(&run(
            &tools,
            "shell",
            json!({
                "command":"(while [ ! -f release ]; do sleep .01; done; printf late) & exit 7"
            }),
        ));
        assert_eq!(leader["exit_code"], 7);
        let pending = observation(&run(
            &tools,
            "shell",
            json!({"action":"wait","ids":[leader["id"]],"yield_ms":0}),
        ));
        assert_eq!(pending["complete"], false);
        assert_eq!(pending["results"][0]["running"], false);
        assert_eq!(pending["results"][0]["output_end"], "pending");
        std::fs::write(dir.path().join("release"), "").unwrap();
        let finished = observation(&run(
            &tools,
            "shell",
            json!({"action":"wait","ids":[leader["id"]]}),
        ));
        assert_eq!(finished["complete"], true);
        assert_eq!(finished["results"][0]["output_end"], "eof");
        assert_eq!(finished["results"][0]["output"], "late");
    }

    #[test]
    fn cancelling_observation_retains_the_process_and_collected_output() {
        let directory = tempfile::tempdir().unwrap();
        let tools = Arc::new(set(directory.path()));
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let result = std::thread::scope(|scope| {
            let thread_cancel = cancel.clone();
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                thread_cancel.store(true, Ordering::Release);
            });
            // a flag set without a wake is seen within the 250 ms recheck;
            // the process outlives it.
            tools.execute(&call("shell",json!({"action":"run","command":"printf retained; sleep 0.6; printf later","yield_ms":30000})),&cancel)
        });
        assert!(started.elapsed() < Duration::from_secs(2));
        let first = observation(&result);
        assert_eq!(first["output"], "retained");
        assert_eq!(first["running"], true);
        let result = run(
            &tools,
            "shell",
            json!({"action":"poll","id":first["id"],"yield_ms":1000}),
        );
        let result = observation(&result);
        assert_eq!(result["output"], "later");
    }
    #[test]
    fn a_graceful_stop_lets_the_group_clean_up() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        // the compound command's leader dies at once; its child traps and
        // takes a moment to clean up.
        let started = observation(&run(
            &tools,
            "shell",
            json!({"command":"bash -c 'trap \"sleep 0.2; touch cleaned; exit 0\" TERM; touch ready; while :; do sleep 0.05; done'; echo after","yield_ms":0}),
        ));
        assert_eq!(started["running"], true);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !directory.path().join("ready").exists() {
            assert!(Instant::now() < deadline, "the trap was never set");
            std::thread::sleep(Duration::from_millis(10));
        }
        let stopping = Instant::now();
        let stopped = observation(&run(
            &tools,
            "shell",
            json!({"action":"stop","id":started["id"]}),
        ));
        assert_eq!(stopped["running"], false);
        assert!(
            directory.path().join("cleaned").exists(),
            "the trap never ran"
        );
        // the stop ends with the group, not with the 2 s grace.
        assert!(stopping.elapsed() < Duration::from_millis(1500));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_run_that_leaves_a_background_job_says_so() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let job = observation(&run(
            &tools,
            "shell",
            json!({"command":"sleep 30 > /dev/null 2>&1 &","yield_ms":2000}),
        ));
        assert_eq!(job["running"], false);
        let note = job["background"].as_str().unwrap_or_default();
        assert!(note.starts_with("1 process it started"), "{job}");
        assert!(note.contains("without &"), "{job}");
        let plain = observation(&run(
            &tools,
            "shell",
            json!({"command":"true && true 2>&1"}),
        ));
        assert!(plain.get("background").is_none(), "{plain}");
        run(
            &tools,
            "shell",
            json!({"action":"stop","id":job["id"],"force":true}),
        );
    }
    #[test]
    fn a_run_says_it_ignored_an_id() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let named = observation(&run(
            &tools,
            "shell",
            json!({"action":"run","id":"build","command":"true"}),
        ));
        assert_ne!(named["id"], "build");
        assert!(named["ignored"].as_str().unwrap().contains("\"build\""));
        let plain = observation(&run(&tools, "shell", json!({"command":"true"})));
        assert!(plain.get("ignored").is_none());
    }
    #[test]
    fn shell_reads_yield_time_ms_and_reports_a_shortened_wait() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let aliased = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf ok","yield_time_ms":5000}),
        ));
        assert_eq!(aliased["output"], "ok");
        assert!(aliased["notice"].as_str().unwrap().contains("yield_ms"));
        assert!(aliased.get("requested_yield_ms").is_none());
        let both = run(
            &tools,
            "shell",
            json!({"command":"printf ok","yield_ms":1000,"yield_time_ms":5000}),
        );
        assert!(both.failed, "{}", both.text);
        assert!(both.text.contains("yield_time_ms"), "{}", both.text);
        // the alias bounds the wait like yield_ms does.
        let short = observation(&run(
            &tools,
            "shell",
            json!({"command":"sleep 1","yield_time_ms":10}),
        ));
        assert_eq!(short["running"], true);
        let long = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf ok","yield_ms":600_000}),
        ));
        assert_eq!(long["output"], "ok");
        assert_eq!(long["requested_yield_ms"], 600_000);
        assert_eq!(long["effective_yield_ms"], 30000);
        assert!(long.get("notice").is_none());
    }
    #[test]
    fn a_running_command_names_the_poll_that_collects_it() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let started = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf started; sleep 0.6; printf later","yield_ms":10}),
        ));
        assert_eq!(started["running"], true);
        let suggested = &started["suggested"];
        assert_eq!(suggested["action"], "poll");
        assert_eq!(suggested["id"], started["id"]);
        let wait = suggested["yield_ms"].as_u64().unwrap();
        assert!((10_000..=30_000).contains(&wait), "{wait}");
        // the suggestion is itself the call that collects the rest.
        let rest = observation(&run(&tools, "shell", suggested.clone()));
        assert_eq!(rest["exit_code"], 0);
        assert_eq!(
            format!(
                "{}{}",
                started["output"].as_str().unwrap(),
                rest["output"].as_str().unwrap()
            ),
            "startedlater"
        );
        assert!(tools.shells.settled());
    }
    #[test]
    fn structured_command_yields_are_checked_before_execution() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        check_structured_command_yields(&tools, directory.path());
    }

    fn check_structured_command_yields(tools: &ToolSet, directory: &Path) {
        let cancelled = AtomicBool::new(false);
        let mut violations = Vec::new();
        for name in ["shell", "experiment"] {
            for field in ["yield_ms", "yield_time_ms"] {
                for ms in [0, 99, 100] {
                    let marker = format!("{name}-{field}-{ms}");
                    let mut arguments = json!({"command":format!("printf ran > {marker}")});
                    if name == "experiment" {
                        arguments["hypothesis"] = json!("h");
                        arguments["expected"] = json!("e");
                    }
                    arguments[field] = json!(ms);
                    let (result, _) = tools.execute_structured(&call(name, arguments), &cancelled);
                    let ran = directory.join(&marker).exists();
                    if ms < 100 {
                        if !result.failed || !result.text.contains("command did not start") || ran {
                            violations.push(format!("{marker}: ran={ran}, {}", result.text));
                        }
                    } else {
                        // 100 ms permits a start, but does not promise completion.
                        if result.failed {
                            let shell = result.facts.as_ref().unwrap().shell.as_ref().unwrap();
                            let ended = observation(&run(
                                tools,
                                "shell",
                                json!({"action":"poll", "id":shell.id, "yield_ms":2000}),
                            ));
                            assert_eq!(ended["exit_code"], 0);
                        }
                        assert!(directory.join(&marker).exists(), "{marker}");
                    }
                }
            }
            for (canonical, alias) in [(100, 0), (0, 100), (100, 101)] {
                let mut arguments = json!({"command":"printf ran > disagreement",
                    "yield_ms":canonical,"yield_time_ms":alias});
                if name == "experiment" {
                    arguments["hypothesis"] = json!("h");
                    arguments["expected"] = json!("e");
                }
                let (result, _) = tools.execute_structured(&call(name, arguments), &cancelled);
                assert!(result.failed, "{}", result.text);
                if !result.text.contains("disagrees") || directory.join("disagreement").exists() {
                    violations.push(format!("{name} disagreement: {}", result.text));
                }
            }
        }
        assert!(violations.is_empty(), "{}", violations.join("\n"));
        assert_eq!(tools.shells().len(), 4, "only accepted waits start shells");
    }

    #[test]
    fn a_failure_advisory_survives_partial_observations() {
        for (prefix, suffix, wait) in [
            ("error[E0308]: mismatch\\n", "", false),
            ("test result: FAI", "LED\\n", false),
            ("test result: FAI", "LED\\n", true),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let tools = set(directory.path());
            let command = format!(
                "printf '{prefix}'; while [ ! -e continue ]; do sleep 0.01; done; printf '{suffix}'; true"
            );
            let mut started = observation(&run(
                &tools,
                "shell",
                json!({"command":command, "yield_ms":100}),
            ));
            // hold the command at a file gate until the early output was consumed.
            for _ in 0..10 {
                if !started["output"].as_str().unwrap().is_empty() {
                    break;
                }
                started = observation(&run(
                    &tools,
                    "shell",
                    json!({"action":"poll", "id":started["id"], "yield_ms":200}),
                ));
            }
            assert_eq!(started["running"], true);
            assert_eq!(started["output"], prefix.replace("\\n", "\n"));
            fs::write(directory.path().join("continue"), "").unwrap();
            let ended = if wait {
                observation(&run(
                    &tools,
                    "shell",
                    json!({"action":"wait", "ids":[started["id"]], "yield_ms":2000}),
                ))["results"][0]
                    .take()
            } else {
                observation(&run(
                    &tools,
                    "shell",
                    json!({"action":"poll", "id":started["id"], "yield_ms":2000}),
                ))
            };
            assert_eq!(ended["running"], false);
            assert_eq!(ended["exit_code"], 0);
            assert_eq!(ended["output"], suffix.replace("\\n", "\n"));
            assert!(ended["warning"].is_string(), "{ended}");
        }
    }

    #[test]
    fn a_zero_exit_with_failure_like_output_gets_only_an_advisory() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let hidden = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf 'error[E0308]: mismatched types\\n' | tail -1"}),
        ));
        assert_eq!(hidden["exit_code"], 0);
        let warning = hidden["warning"].as_str().unwrap();
        assert!(warning.contains("exited 0"), "{warning}");
        assert!(
            warning.contains("possible output/status mismatch"),
            "{warning}"
        );
        assert!(
            warning.contains("For pipelines use `set -o pipefail`"),
            "{warning}"
        );
        assert!(warning.contains("command lists"), "{warning}");
        // a successful fixture or expected panic can match: this proves no failure.
        let expected_panic = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf \"thread 'expected' panicked at fixture.rs:1\\n\"; true"}),
        ));
        assert_eq!(expected_panic["exit_code"], 0);
        let warning = expected_panic["warning"].as_str().unwrap();
        assert!(warning.contains("fixtures or expected panics"), "{warning}");
        // output that reports nothing keeps the result plain.
        let clean = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf 'all good\\n'"}),
        ));
        assert!(clean.get("warning").is_none());
        // a failure keeps its own status, and needs no warning.
        let failed = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf 'error[E0308]: nope\\n'; exit 1"}),
        ));
        assert_eq!(failed["exit_code"], 1);
        assert!(failed.get("warning").is_none());
    }
    #[test]
    fn a_failure_among_omitted_output_changes_no_status() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        // lines that start like a failure fill the buffer before and after.
        let print = |line: &str| {
            format!(
                "fill() {{ yes 'test result: ok, thread' | head -n 60000; }}; fill; echo \"{line}\"; fill"
            )
        };
        let real = "thread 'main' panicked at x.rs:1";
        let quoted = "> thread 'main' panicked at x.rs:1";
        for (line, end, code, warns) in [
            (real, "true", 0, true),
            (real, "exit 3", 3, false),
            (quoted, "true", 0, false),
            (quoted, "exit 3", 3, false),
        ] {
            let command = format!("{}; {end}", print(line));
            let ended = observation(&run(
                &tools,
                "shell",
                json!({"command":command,"yield_ms":10000}),
            ));
            let output = ended["output"].as_str().unwrap();
            assert!(!output.contains("panicked"), "the line is omitted");
            assert_eq!(ended["running"], false);
            assert_eq!(ended["exit_code"], code, "{line}; {end}");
            assert_eq!(ended["warning"].is_string(), warns, "{line}; {end}");
        }
        // stopped by a signal, not failed or finished.
        let command = format!("{}; touch ready; exec sleep 60", print(real));
        let running = observation(&run(
            &tools,
            "shell",
            json!({"command":command,"yield_ms":0}),
        ));
        assert_eq!(running["running"], true);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !directory.path().join("ready").exists() {
            assert!(Instant::now() < deadline, "the output was never written");
            std::thread::sleep(Duration::from_millis(10));
        }
        let stopped = observation(&run(
            &tools,
            "shell",
            json!({"action":"stop","id":running["id"]}),
        ));
        assert_eq!(stopped["running"], false);
        assert!(
            stopped["exit_code"].as_i64().is_some_and(|code| code < 0),
            "{stopped}"
        );
        assert!(stopped.get("warning").is_none(), "{stopped}");
    }
    #[test]
    fn experiment_reads_yield_time_ms_and_clamps_like_the_shell() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let aliased = observation(&run(
            &tools,
            "experiment",
            json!({"hypothesis":"h","expected":"e","command":"printf ok","yield_time_ms":5000}),
        ));
        assert_eq!(aliased["output"], "ok");
        assert!(aliased["notice"].as_str().unwrap().contains("yield_ms"));
        let long = observation(&run(
            &tools,
            "experiment",
            json!({"hypothesis":"h","expected":"e","command":"printf ok","yield_ms":600_000}),
        ));
        assert_eq!(long["requested_yield_ms"], 600_000);
        assert_eq!(long["effective_yield_ms"], 30000);
        let both = run(
            &tools,
            "experiment",
            json!({"hypothesis":"h","expected":"e","command":"printf ok",
                "yield_ms":1000,"yield_time_ms":5000}),
        );
        assert!(both.failed, "{}", both.text);
        assert!(both.text.contains("yield_time_ms"), "{}", both.text);
    }
    #[test]
    fn a_character_split_across_polls_arrives_whole() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        // \303\251 is é, written in two parts with a poll between them.
        let first = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf '\\303'; sleep 0.5; printf '\\251'","yield_ms":100}),
        ));
        let mut output = first["output"].as_str().unwrap().to_owned();
        let mut running = first["running"] == true;
        while running {
            let next = observation(&run(
                &tools,
                "shell",
                json!({"action":"poll","id":first["id"],"yield_ms":2000}),
            ));
            output.push_str(next["output"].as_str().unwrap());
            running = next["running"] == true;
        }
        assert_eq!(output, "é");
        // a shell that ends inside a character still delivers what it wrote.
        let ended = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf 'a\\303'","yield_ms":5000}),
        ));
        assert_eq!(ended["output"], "a\u{fffd}");
        assert!(tools.shells.settled());
    }
    #[test]
    fn a_carried_character_is_not_counted_as_omitted() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        // the buffer then drops one byte of the second write, fewer than
        // the three carried.
        let first = observation(&run(
            &tools,
            "shell",
            json!({"command":"printf '\\360\\237\\246'; sleep 0.5; head -c 1048577 /dev/zero","yield_ms":100}),
        ));
        assert_eq!(first["output"], "");
        let mut running = first["running"] == true;
        while running {
            let next = observation(&run(
                &tools,
                "shell",
                json!({"action":"poll","id":first["id"],"yield_ms":5000}),
            ));
            running = next["running"] == true;
        }
    }
    #[test]
    fn shell_environment_and_directory_do_not_change_process_state() {
        let directory = tempfile::tempdir().unwrap();
        let before = std::env::current_dir().unwrap();
        let mut environment = BTreeMap::new();
        environment.insert("EV_TOOL_TEST".into(), "explicit".into());
        let tools = ToolSet::new(directory.path().into(), environment);
        let result = run(
            &tools,
            "shell",
            json!({"action":"run","command":"printf '%s:%s' \"$EV_TOOL_TEST\" \"$PWD\"","yield_ms":1000}),
        );
        // bash sets $PWD from getcwd, which resolves a linked temp dir such
        // as macOS's /var.
        assert_eq!(
            observation(&result)["output"],
            format!(
                "explicit:{}",
                directory.path().canonicalize().unwrap().display()
            )
        );
        assert_eq!(std::env::current_dir().unwrap(), before);
        assert!(std::env::var_os("EV_TOOL_TEST").is_none());
    }
    #[test]
    fn shell_limits_running_processes_and_close_refuses_new_work() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        for _ in 0..8 {
            assert!(
                !run(
                    &tools,
                    "shell",
                    json!({"action":"run","command":"sleep 20","yield_ms":0})
                )
                .failed
            );
        }
        let result = run(
            &tools,
            "shell",
            json!({"action":"run","command":"true","yield_ms":0}),
        );
        assert!(result.failed);
        assert!(result.text.contains("8 shell processes"));
        tools.close();
        assert!(tools.shells.list().iter().all(|p| !p.running));
        assert!(
            run(
                &tools,
                "shell",
                json!({"action":"run","command":"true","yield_ms":0})
            )
            .failed
        );
    }
    #[test]
    fn exited_leader_with_background_pipe_does_not_block_observation() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let started = Instant::now();
        let result = run(
            &tools,
            "shell",
            json!({"action":"run","command":"sleep 20 & printf done","yield_ms":1000}),
        );
        assert_eq!(observation(&result)["output"], "done");
        assert!(started.elapsed() < Duration::from_secs(2));
        tools.close();
    }
    #[test]
    fn shell_buffer_truncation_resets_after_observation() {
        let directory = tempfile::tempdir().unwrap();
        let manager = shell::Manager::new(std::env::vars().collect());
        let cancelled = AtomicBool::new(false);
        let result = manager
            .run(
                "head -c 1200000 /dev/zero | tr '\\0' x",
                directory.path(),
                Duration::from_secs(2),
                &cancelled,
            )
            .unwrap();
        assert!(result.truncated);
        let marker = format!("\n[{} bytes omitted]\n", 1_200_000 - (1 << 20));
        assert_eq!(result.output.len(), (1 << 20) + marker.len());
        assert_eq!(result.facts().output_bytes, 1_200_000);
        let next = manager
            .poll(&result.id, Duration::ZERO, &cancelled)
            .unwrap();
        assert_eq!(next.output, "");
        assert!(!next.truncated);
    }
    #[test]
    fn diff_reconstructs_bounded_small_edits() {
        let before = "a\nb\nc\nd\n";
        let after = "a\ninsert\nb\nchanged\nd\n";
        let facts = files::edit_facts(Path::new("f"), before, after, false);
        let edit = facts.edit.unwrap();
        assert_eq!((edit.added, edit.removed), (2, 1));
        let hunk = &facts.diff.unwrap().hunks[0];
        assert!(hunk.lines.contains(&"+insert".into()));
        assert!(hunk.lines.contains(&"-c".into()));
    }

    #[test]
    fn edit_hashes_are_sha256_prefixes_at_any_size() {
        assert_eq!(files::content_hash("abc"), "ba7816bf8f01cfea");
        // large versions hash concurrently; the facts must not change.
        let before = "    x = 1;\n".repeat(30_000);
        let after = before.replacen("x = 1", "x = 2", 1);
        let edit = files::edit_facts(Path::new("f"), &before, &after, false)
            .edit
            .unwrap();
        assert_eq!(edit.before_hash, files::content_hash(&before));
        assert_eq!(edit.after_hash, files::content_hash(&after));
        assert_ne!(edit.before_hash, edit.after_hash);
        assert!(edit.before.is_empty(), "a large baseline is not kept");
    }

    #[test]
    fn diff_names_the_nearest_section_for_each_hunk() {
        let mut before = format!("fn first() {{\n{}", "  .\n".repeat(5));
        for block in ["  1", "fn second() {", "  2", "  3"] {
            let _ = writeln!(before, "{block}");
            before.push_str(&"  .\n".repeat(20));
        }
        let after = before
            .replacen("  1\n", "  one\n", 1)
            .replacen("  2\n", "  two\n", 1)
            .replacen("  3\n", "  three\n", 1);
        let diff = files::edit_facts(Path::new("f"), &before, &after, false)
            .diff
            .unwrap();
        let sections: Vec<_> = diff.hunks.iter().map(|h| h.section.as_str()).collect();
        assert_eq!(sections, ["fn first() {", "fn second() {", "fn second() {"]);
        let lone = files::edit_facts(Path::new("f"), "  a\n", "  b\n", false);
        assert_eq!(lone.diff.unwrap().hunks[0].section, "");
    }

    #[test]
    fn read_pages_count_lines_across_chunks() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        let cancelled = AtomicBool::new(false);
        let window = |args: Value| match tools
            .execute_structured(&call("read_file", args), &cancelled)
            .1
        {
            codemode::Data::Value(data) => data,
            _ => panic!("read_file returns its window"),
        };
        for (content, total) in [("", 0), ("a", 1), ("a\n", 1), ("\n\n", 2), ("a\r\nb", 2)] {
            fs::write(directory.path().join("f"), content).unwrap();
            let data = window(json!({"path":"f"}));
            assert_eq!(data["total_lines"], total, "{content:?}");
            assert_eq!(data["content"], content, "{content:?}");
        }
        // lines that straddle the counting chunks keep their numbers and endings.
        let content = (1..=20_000).fold(String::new(), |mut content, i| {
            let _ = writeln!(content, "line {i}");
            content
        });
        fs::write(directory.path().join("f"), &content).unwrap();
        let result = run(
            &tools,
            "read_file",
            json!({"path":"f","start_line":19_999,"line_count":1}),
        );
        assert_eq!(
            result.text,
            "19999: line 19999\n[more lines available; next start_line=20000]\n"
        );
        let data = window(json!({"path":"f","start_line":7000,"line_count":2}));
        assert_eq!(data["content"], "line 7000\nline 7001\n");
        assert_eq!(
            (data["total_lines"].as_u64(), data["end_line"].as_u64()),
            (Some(20_000), Some(7001))
        );
        let data = window(json!({"path":"f","start_line":19_999}));
        assert_eq!(data["content"], "line 19999\nline 20000\n");
        assert_eq!(data["truncated"], false);
    }
}
