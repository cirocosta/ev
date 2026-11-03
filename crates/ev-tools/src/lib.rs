//! Native tools with explicit session directories and resource ownership.

pub mod bug;
pub mod codemode;
pub mod decisions;
pub mod files;
pub mod integrations;
mod prepared_read;
mod search;
pub use prepared_read::PreparedRead;
pub mod sessions;
pub mod shell;
pub mod skills;
pub mod test_runs;
pub mod worker;

use ev_protocol::Facts;
use ev_protocol::model::{Attachment, ToolCall, ToolSpec as Tool};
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

/// Read scheduling is independent from permission approval.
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
    pub facts: Option<Facts>,
    pub attachments: Vec<Attachment>,
}
impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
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
    fn read_policy(&self, _call: &ToolCall) -> Option<ReadPolicy> {
        None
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
    /// Runs the core tools elsewhere, such as in the session's pod.
    runner: Option<Arc<dyn worker::Runner>>,
    /// Where this server keeps the files of `directory`, when the tools
    /// run in an instance that keeps them elsewhere.
    server: Option<PathBuf>,
}
impl ToolSet {
    pub fn new(directory: PathBuf, environment: BTreeMap<String, String>) -> Self {
        Self {
            directory,
            observations: files::coordination::observations(),
            shells: shell::Manager::new(environment),
            extensions: Vec::new(),
            skills: Vec::new(),
            runner: None,
            server: None,
        }
    }
    /// Count shells starting and exiting in `changes`.
    #[must_use]
    pub fn with_shell_changes(mut self, changes: Arc<std::sync::atomic::AtomicU64>) -> Self {
        self.shells.count_changes(changes);
        self
    }
    /// Name `directory`'s files on this server by their paths below
    /// `server`, for tools that run in an instance whose workspace this
    /// server holds at another path.
    #[must_use]
    pub fn with_server_directory(mut self, server: PathBuf) -> Self {
        self.server = Some(server);
        self
    }
    /// Where this server keeps `path`, a path the tools resolve: the path
    /// itself, unless the instance keeps the workspace elsewhere; `None`
    /// for a path outside that workspace, which the server lacks.
    fn on_server(&self, path: &Path) -> Option<PathBuf> {
        match &self.server {
            Some(server) if *server != self.directory => {
                worker::map_path(&self.directory, server, path).map(PathBuf::from)
            }
            _ => Some(path.to_path_buf()),
        }
    }
    /// Send the core tools to `runner` instead of running them here.
    #[must_use]
    pub fn with_runner(mut self, runner: Arc<dyn worker::Runner>) -> Self {
        self.runner = Some(runner);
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
    pub(crate) fn shell_manager(&self) -> &shell::Manager {
        &self.shells
    }
    pub fn reserve_shell_id(&self, id: &str) {
        match &self.runner {
            Some(runner) => runner.reserve_shell_id(id),
            None => self.shells.reserve_id(id),
        }
    }
    /// The background processes, wherever the core tools run.
    pub fn shells(&self) -> Vec<shell::Info> {
        match &self.runner {
            Some(runner) => runner.shells(),
            None => self.shells.list(),
        }
    }
    /// The shells as they are now, not as the last call left them; `None`
    /// when a remote worker has no open connection to ask.
    pub fn current_shells(&self) -> Option<Vec<shell::Info>> {
        match &self.runner {
            Some(runner) => runner.current_shells(),
            None => Some(self.shells.list()),
        }
    }
    /// Drop the connection to a remote worker; the next call opens another.
    pub fn disconnect(&self) {
        if let Some(runner) = &self.runner {
            runner.close();
        }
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
        for extension in &self.extensions {
            extension.close();
        }
        if let Some(runner) = &self.runner {
            runner.close();
        }
        self.shells.close();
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
        let mut specs = vec![
            spec(
                "shell",
                "Run bash commands retained across turns. run starts command, and is the default when command is given; poll consumes new output; stop ends the process group; list shows handles. yield_ms bounds observation only, default 10000, maximum 30000.",
                json!({"action":{"type":"string","enum":["run","poll","stop","list"]},"command":{"type":"string"},"cwd":{"type":"string"},"id":{"type":"string"},"yield_ms":{"type":"integer","minimum":0,"maximum":30000},"force":{"type":"boolean"}}),
                &[],
            ),
            spec(
                "experiment",
                "Test a falsifiable hypothesis with a bash command. State the expected observation before executing; compare actual output afterward. Processes share shell lifetime and handles.",
                json!({"hypothesis":{"type":"string","minLength":1,"maxLength":2000},"expected":{"type":"string","minLength":1,"maxLength":2000},"command":{"type":"string","minLength":1},"cwd":{"type":"string"},"yield_ms":{"type":"integer","minimum":0,"maximum":30000}}),
                &["hypothesis", "expected", "command"],
            ),
            spec(
                "read_file",
                "Read numbered UTF-8 lines. start_line is one-based; line_count defaults to 200 and caps at 2000.",
                json!({"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"line_count":{"type":"integer","minimum":1,"maximum":2000}}),
                &["path"],
            ),
            spec(
                "write_file",
                "Create or atomically replace a file with content. Creates parent directories.",
                json!({"path":{"type":"string"},"content":{"type":"string"}}),
                &["path", "content"],
            ),
            spec(
                "edit_file",
                "Replace exactly one old_string occurrence. Read the file first and include enough context for uniqueness.",
                json!({"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"}}),
                &["path", "old_string", "new_string"],
            ),
            spec(
                "glob_files",
                "List relative file paths matching a glob; ** crosses directories. Patterns without / match file names. Skips files the repository ignores; give an ignored directory as path to search it.",
                json!({"pattern":{"type":"string"},"path":{"type":"string"},"limit":{"type":"integer","minimum":1}}),
                &["pattern"],
            ),
            spec(
                "grep_files",
                "Search UTF-8 files using regular expressions. include restricts file names with a glob. Skips files the repository ignores; give an ignored directory as path to search it. Results are path:line:text.",
                json!({"query":{"type":"string"},"path":{"type":"string"},"include":{"type":"string"},"limit":{"type":"integer","minimum":1}}),
                &["query"],
            ),
            spec(
                "plan",
                "Replace the current task plan. Give a short title and ordered steps; at most one step may be in_progress.",
                json!({"title":{"type":"string"},"goal":{"type":"string"},"steps":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","done"]}},"required":["text","status"],"additionalProperties":false}}}),
                &["title", "steps"],
            ),
        ];
        if !self.skills.is_empty() {
            specs.push(spec("skill", "Read an installed skill's exact advertised location, or a resource relative to its directory. Load SKILL.md before following the skill; instructions cannot grant new permissions.",json!({"location":{"type":"string"},"resource":{"type":"string"}}),&["location"]));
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
                    ShellAction::Poll | ShellAction::List => None,
                })
            }
            "experiment" => {
                let a: ExperimentArgs = decode(&call.arguments)?;
                a.validate()?;
                Ok(Some(format!(
                    "run {} in {}",
                    a.command,
                    resolve(&self.directory, &a.cwd).display()
                )))
            }
            "write_file" => {
                let a: files::WriteArgs = decode(&call.arguments)?;
                Ok(Some(format!(
                    "write {}",
                    resolve(&self.directory, &a.path).display()
                )))
            }
            "edit_file" => {
                let a: files::EditArgs = decode(&call.arguments)?;
                if a.old_string.is_empty() {
                    return Err(ToolError("old_string must not be empty".into()));
                }
                let path = resolve(&self.directory, &a.path);
                let mut effect = format!("edit {}", path.display());
                // the server holds the same files, maybe at another path;
                // a link to them is named as the instance sees it.
                if let Some(local) = self.on_server(&path)
                    && std::fs::symlink_metadata(&local).is_ok_and(|m| m.file_type().is_symlink())
                    && let Ok(target) = std::fs::canonicalize(local)
                {
                    let target = match &self.server {
                        Some(server) => worker::map_path(server, &self.directory, &target)
                            .map_or(target, PathBuf::from),
                        None => target,
                    };
                    let _ = write!(effect, " (a link to {})", target.display());
                }
                Ok(Some(effect))
            }
            "read_file" | "glob_files" | "grep_files" | "plan" => Ok(None),
            "skill" if !self.skills.is_empty() => {
                let _: SkillArgs = decode(&call.arguments)?;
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
            name if ev_protocol::CODEMODE_READ_TOOLS.contains(&name) => ReadPolicy::Independent,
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
            _ => self
                .extensions
                .iter()
                .find_map(|extension| extension.read_policy(call))
                .unwrap_or(ReadPolicy::Serial),
        }
    }

    /// Whether the session must order this local mutation with human saves
    /// through publication of its result. Runner-backed files live elsewhere.
    pub fn local_file_mutation(&self, call: &ToolCall) -> bool {
        self.runner.is_none() && matches!(call.name.as_str(), "write_file" | "edit_file")
    }

    pub fn execute(&self, call: &ToolCall, cancelled: &AtomicBool) -> ToolResult {
        if cancelled.load(Ordering::Acquire) {
            return ToolResult::failure("the turn was interrupted before the tool ran");
        }
        let result = self.run(call, cancelled);
        cap(result.unwrap_or_else(ToolResult::failure))
    }

    /// Executes like [`ToolSet::execute`], also returning the structured data a
    /// code-mode program reads: an exact file window, or an uncapped shell
    /// observation. Presentation text keeps its usual cap.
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
        if let Some(runner) = &self.runner
            && worker::CORE.contains(&call.name.as_str())
        {
            return match runner.run(call, cancelled, true) {
                Ok((result, data)) => (cap(result), data.bounded()),
                Err(error) => (ToolResult::failure(error), codemode::Data::FromText),
            };
        }
        let (mut result, data) = match call.name.as_str() {
            "read_file" => match decode(&call.arguments)
                .and_then(|a| files::read_window(&self.directory, a, true, &self.observations))
            {
                Ok((result, Some(data))) => (result, codemode::Data::Value(data)),
                Ok((result, None)) => (result, codemode::Data::FromText),
                Err(error) => (ToolResult::failure(error), codemode::Data::FromText),
            },
            "glob_files" | "grep_files" => {
                let found = if call.name == "glob_files" {
                    decode(&call.arguments)
                        .and_then(|a| search::glob(&self.directory, &a, cancelled, true))
                } else {
                    decode(&call.arguments)
                        .and_then(|a| search::grep(&self.directory, &a, cancelled, true))
                };
                match found {
                    Ok((result, Some(data))) => (result, codemode::Data::Value(data)),
                    Ok((result, None)) => (result, codemode::Data::FromText),
                    Err(error) => (ToolResult::failure(error), codemode::Data::FromText),
                }
            }
            _ => (
                self.run(call, cancelled)
                    .unwrap_or_else(ToolResult::failure),
                codemode::Data::FromText,
            ),
        };
        // the program reads a capped observation whole.
        if matches!(data, codemode::Data::FromText)
            && !result.failed
            && result.text.len() > MAX_OUTPUT
            && matches!(call.name.as_str(), "shell" | "experiment")
        {
            let full = std::mem::take(&mut result.text);
            let shell = result.facts.as_mut().and_then(|f| f.shell.as_mut());
            let written = shell.as_ref().map(|s| s.output_bytes);
            result.text =
                cap_observation(&full, written).unwrap_or_else(|| cap_at(&full, MAX_OUTPUT));
            if let Some(s) = shell {
                s.truncated = true;
            }
            return (result, codemode::Data::Json(full).bounded());
        }
        (cap(result), data.bounded())
    }
}

/// A shell observation within [`MAX_OUTPUT`], its output cut rather than
/// its JSON, so that viewers still read it as an observation; `None` when
/// `text` is not one. `written` is the bytes the command wrote, when known.
fn cap_observation(text: &str, written: Option<u64>) -> Option<String> {
    let mut observation: serde_json::Map<String, Value> = serde_json::from_str(text).ok()?;
    let output = observation.get("output")?.as_str()?.to_owned();
    observation.insert("truncated".into(), Value::Bool(true));
    // escaping lengthens the output by an amount known only once written.
    let mut budget = MAX_OUTPUT;
    for _ in 0..8 {
        let capped = cap_output(&output, budget, written);
        observation.insert("output".into(), Value::String(capped));
        let capped = serde_json::to_string(&observation).ok()?;
        if capped.len() <= MAX_OUTPUT {
            return Some(capped);
        }
        budget = budget.checked_sub(capped.len() - MAX_OUTPUT + 64)?;
    }
    None
}

fn cap(mut result: ToolResult) -> ToolResult {
    if result.text.len() > MAX_OUTPUT {
        let shell = result.facts.as_ref().and_then(|f| f.shell.as_ref());
        result.text = shell
            .and_then(|s| cap_observation(&result.text, Some(s.output_bytes)))
            .unwrap_or_else(|| cap_at(&result.text, MAX_OUTPUT));
        if let Some(f) = &mut result.facts
            && let Some(s) = &mut f.shell
        {
            s.truncated = true;
        }
    }
    result
}

impl ToolSet {
    fn run(&self, call: &ToolCall, cancelled: &AtomicBool) -> Result<ToolResult> {
        if let Some(runner) = &self.runner
            && worker::CORE.contains(&call.name.as_str())
        {
            return runner.run(call, cancelled, false).map(|(result, _)| result);
        }
        match call.name.as_str() {
            "read_file" => files::read(
                &self.directory,
                decode(&call.arguments)?,
                &self.observations,
            ),
            "write_file" => files::write(
                &self.directory,
                decode(&call.arguments)?,
                &self.observations,
            ),
            "edit_file" => files::edit(
                &self.directory,
                decode(&call.arguments)?,
                &self.observations,
            ),
            "glob_files" => {
                search::glob(&self.directory, &decode(&call.arguments)?, cancelled, false)
                    .map(|(result, _)| result)
            }
            "grep_files" => {
                search::grep(&self.directory, &decode(&call.arguments)?, cancelled, false)
                    .map(|(result, _)| result)
            }
            "plan" => plan(decode(&call.arguments)?),
            "skill" if !self.skills.is_empty() => {
                let args: SkillArgs = decode(&call.arguments)?;
                Ok(ToolResult::text(skills::read(
                    &self.skills,
                    &args.location,
                    &args.resource,
                )?))
            }
            "shell" => {
                let a = shell_args(&call.arguments)?;
                let action = validate_shell(&a)?;
                self.run_shell(&a, action, cancelled, &call.id)
            }
            "experiment" => {
                let a: ExperimentArgs = decode(&call.arguments)?;
                a.validate()?;
                self.run_shell(
                    &ShellArgs {
                        command: a.command,
                        cwd: a.cwd,
                        yield_ms: a.yield_ms,
                        ..ShellArgs::default()
                    },
                    ShellAction::Run,
                    cancelled,
                    &call.id,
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
    ) -> Result<ToolResult> {
        let wait = std::time::Duration::from_millis(a.yield_ms.unwrap_or(10000).min(30000));
        let observation = match action {
            ShellAction::List => {
                return Ok(ToolResult::text(serde_json::to_string(
                    &self.shells.list(),
                )?));
            }
            ShellAction::Run => self.shells.run_with_call(
                &a.command,
                &resolve(&self.directory, &a.cwd),
                wait,
                cancelled,
                call_id,
            )?,
            ShellAction::Poll => self.shells.poll(&a.id, wait, cancelled)?,
            ShellAction::Stop => self.shells.stop(&a.id, a.force, cancelled)?,
        };
        let facts = observation.facts();
        let tests = if action == ShellAction::Run && !observation.running && !observation.truncated
        {
            test_runs::parse(&a.command, &observation.output)
        } else {
            None
        };
        let mut value = serde_json::to_value(&observation)?;
        if action == ShellAction::Poll && observation.running && observation.output.is_empty() {
            value["suggested_yield_ms"] = json!((wait.as_millis() * 2).clamp(10000, 30000));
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
    yield_ms: Option<u64>,
    #[serde(default)]
    force: bool,
}
/// Models often omit `action`; with a command, run is the only meaning.
fn shell_args(arguments: &Value) -> Result<ShellArgs> {
    let mut a: ShellArgs = decode(arguments)?;
    if a.action.is_empty() && !a.command.is_empty() {
        a.action = "run".into();
    }
    Ok(a)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellAction {
    Run,
    Poll,
    Stop,
    List,
}
fn validate_shell(a: &ShellArgs) -> Result<ShellAction> {
    match a.action.as_str() {
        "" => Err(ToolError(
            "shell needs a command to run, or an action: poll, stop, or list".into(),
        )),
        "run" if a.command.is_empty() => Err(ToolError("run needs a command".into())),
        "poll" | "stop" if a.id.is_empty() => Err(ToolError(format!("{} needs an id", a.action))),
        "run" => Ok(ShellAction::Run),
        "poll" => Ok(ShellAction::Poll),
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
}
impl ExperimentArgs {
    fn validate(&self) -> Result<()> {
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
        if self.yield_ms.is_some_and(|ms| ms > 30000) {
            return Err(ToolError("yield_ms must be between 0 and 30000; it limits observation time, not process lifetime".into()));
        }
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArgs {
    title: String,
    #[serde(default)]
    goal: String,
    steps: Vec<PlanStep>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanStep {
    text: String,
    status: String,
}
fn plan(mut a: PlanArgs) -> Result<ToolResult> {
    a.title = a.title.trim().into();
    a.goal = a.goal.trim().into();
    if a.title.is_empty() || a.steps.is_empty() || a.steps.len() > 30 {
        return Err(ToolError("plan needs a title and 1 to 30 steps".into()));
    }
    if a.title.chars().count() > 500 || a.goal.chars().count() > 500 {
        return Err(ToolError(
            "title and goal have at most 500 characters".into(),
        ));
    }
    let mut running = 0;
    let mut steps = Vec::new();
    for step in a.steps {
        let text = step.text.trim();
        if text.is_empty() || text.chars().count() > 500 {
            return Err(ToolError("each plan step needs 1 to 500 characters".into()));
        }
        match step.status.as_str() {
            "pending" | "done" => {}
            "in_progress" => running += 1,
            _ => {
                return Err(ToolError(
                    "step status must be pending, in_progress, or done".into(),
                ));
            }
        }
        steps.push(ev_protocol::Step {
            text: text.into(),
            status: step.status,
        });
    }
    if running > 1 {
        return Err(ToolError("at most one step can be in_progress".into()));
    }
    let plan = ev_protocol::Plan {
        title: a.title,
        goal: a.goal,
        steps,
    };
    let mut text = format!(
        "Plan recorded: {} of {} done.",
        plan.done(),
        plan.steps.len()
    );
    if let Some(step) = plan.current() {
        let _ = write!(text, " Current step: {}", step.text);
    }
    Ok(ToolResult {
        text,
        facts: Some(Facts {
            plan: Some(plan),
            ..Facts::default()
        }),
        ..ToolResult::default()
    })
}
fn spec(name: &str, description: &str, properties: Value, required: &[&str]) -> Tool {
    let mut parameters = json!({"type":"object","required":required,"additionalProperties":false});
    parameters["properties"] = properties;
    Tool {
        name: name.into(),
        description: description.into(),
        parameters,
    }
}
/// Observation and cleanup still run after a panic elsewhere.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn decode<T: DeserializeOwned>(value: &Value) -> Result<T> {
    Ok(serde_json::from_value(value.clone())?)
}

pub fn resolve(directory: &Path, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        directory.join(path)
    };
    let mut normalized = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !joined.is_absolute() {
                    normalized.push("..");
                }
            }
            part => normalized.push(part.as_os_str()),
        }
    }
    normalized
}

pub fn cap_at(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    if limit < 64 {
        return cut(text, limit).into();
    }
    let half = (limit - 64) / 2;
    let head = cut(text, half);
    let mut tail = text.len() - half;
    while tail < text.len() && !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{head}\n[{} bytes omitted]\n{}",
        tail - head.len(),
        &text[tail..]
    )
}
/// [`cap_at`] for a shell's output, cut at line boundaries where that
/// keeps at least half of each end. The shell may already have dropped
/// output; the omission counts against `written`, the bytes the command
/// wrote, as both kept ends lie within what the shell kept of each end.
fn cap_output(text: &str, limit: usize, written: Option<u64>) -> String {
    if text.len() <= limit || limit < 64 {
        return cap_at(text, limit);
    }
    let half = (limit - 64) / 2;
    let mut head = cut(text, half);
    if let Some(end) = head.rfind('\n').filter(|end| *end >= head.len() / 2) {
        head = &head[..=end];
    }
    let mut start = text.len() - half;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut tail = &text[start..];
    if let Some(end) = tail.find('\n').filter(|end| *end < tail.len() / 2) {
        tail = &tail[end + 1..];
    }
    let kept = (head.len() + tail.len()) as u64;
    let omitted = written.unwrap_or(text.len() as u64).saturating_sub(kept);
    let gap = if head.ends_with('\n') { "" } else { "\n" };
    format!("{head}{gap}[{omitted} bytes omitted]\n{tail}")
}
fn cut(text: &str, mut limit: usize) -> &str {
    limit = limit.min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    &text[..limit]
}

#[cfg(test)]
mod tests {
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
    fn edit_approval_looks_for_links_where_the_server_keeps_the_files() {
        let directory = tempfile::tempdir().unwrap();
        // canonical, so the link's target maps back on macOS's /var too.
        let server = directory.path().canonicalize().unwrap();
        fs::write(server.join("target"), "same").unwrap();
        symlink("target", server.join("link")).unwrap();
        symlink("/etc/hosts", server.join("away")).unwrap();
        let edit = |tools: &ToolSet, path: &str| {
            tools
                .effect(&call(
                    "edit_file",
                    json!({"path":path,"old_string":"same","new_string":"x"}),
                ))
                .unwrap()
                .unwrap()
        };
        // the instance's workspace is not on the server; its files are.
        let instance = Path::new("/home/dev/.ev/s1/work");
        let tools = set(instance).with_server_directory(server.clone());
        assert_eq!(
            edit(&tools, "link"),
            "edit /home/dev/.ev/s1/work/link (a link to /home/dev/.ev/s1/work/target)"
        );
        assert_eq!(edit(&tools, "target"), "edit /home/dev/.ev/s1/work/target");
        let hosts = fs::canonicalize("/etc/hosts").unwrap();
        assert_eq!(
            edit(&tools, "away"),
            format!(
                "edit /home/dev/.ev/s1/work/away (a link to {})",
                hosts.display()
            )
        );
        // the server's own path, or one outside the workspace, is not
        // what the instance names.
        let own = server.join("link").display().to_string();
        assert_eq!(edit(&tools, &own), format!("edit {own}"));
        assert_eq!(
            edit(&tools, "../work/link"),
            "edit /home/dev/.ev/s1/work/link (a link to /home/dev/.ev/s1/work/target)"
        );
        // the same directory on both sides is probed as before.
        let same = set(&server).with_server_directory(server.clone());
        assert_eq!(
            edit(&same, &own),
            format!("edit {own} (a link to {})", server.join("target").display())
        );
        let outside = tempfile::tempdir().unwrap();
        let elsewhere = outside.path().canonicalize().unwrap().join("link");
        symlink(server.join("target"), &elsewhere).unwrap();
        assert!(edit(&same, &elsewhere.display().to_string()).contains("a link to"));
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
    fn search_skips_private_trees_symlinks_and_binary() {
        let directory = tempfile::tempdir().unwrap();
        let tools = set(directory.path());
        fs::create_dir_all(directory.path().join("src/deep")).unwrap();
        fs::write(
            directory.path().join("src/deep/a.rs"),
            "needle\nno\nneedle\n",
        )
        .unwrap();
        fs::create_dir(directory.path().join(".agi.local")).unwrap();
        fs::write(directory.path().join(".agi.local/secret.rs"), "needle").unwrap();
        fs::write(directory.path().join("binary.rs"), b"needle\0").unwrap();
        symlink("src", directory.path().join("linked")).unwrap();
        let result = run(&tools, "glob_files", json!({"pattern":"**/a.rs"}));
        assert_eq!(result.text, "src/deep/a.rs");
        let result = run(
            &tools,
            "grep_files",
            json!({"query":"needle","include":"*.rs","limit":1}),
        );
        assert_eq!(
            result.text,
            "src/deep/a.rs:1: needle\n[limit reached; narrow the search]"
        );
        let facts = result.facts.unwrap().search.unwrap();
        assert_eq!((facts.matches, facts.files, facts.limited), (1, 1, true));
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
    /// These messages reach the model, which corrects its next call by them.
    const ARGUMENT_ERRORS: &[(Decoder, &str, &str)] = &[
        (
            error::<files::WriteArgs>,
            r#"{"path":"a","content":"x","unknown":true}"#,
            "invalid arguments: unknown field `unknown`, expected `path` or `content`",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":"a"}"#,
            "invalid arguments: missing field `content`",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":1,"content":"x"}"#,
            "invalid arguments: invalid type: number, expected a string",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":null,"content":"x"}"#,
            "invalid arguments: invalid type: null, expected a string",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":["a"],"content":"x"}"#,
            "invalid arguments: invalid type: sequence, expected a string",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":{"a":1},"content":"x"}"#,
            "invalid arguments: invalid type: map, expected a string",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":true,"content":"x"}"#,
            "invalid arguments: invalid type: boolean `true`, expected a string",
        ),
        (
            error::<files::WriteArgs>,
            r#"{"path":1.5,"content":"x"}"#,
            "invalid arguments: invalid type: number, expected a string",
        ),
        (
            error::<files::WriteArgs>,
            r#""a""#,
            "invalid arguments: invalid type: string \"a\", expected struct WriteArgs",
        ),
        (
            error::<files::WriteArgs>,
            "null",
            "invalid arguments: invalid type: null, expected struct WriteArgs",
        ),
        (
            error::<files::WriteArgs>,
            "7",
            "invalid arguments: invalid type: number, expected struct WriteArgs",
        ),
        (
            error::<files::WriteArgs>,
            "[]",
            "invalid arguments: invalid length 0, expected struct WriteArgs with 2 elements",
        ),
        (error::<files::WriteArgs>, r#"["a","b"]"#, "decoded"),
        (
            error::<files::WriteArgs>,
            r#"["a","b","c"]"#,
            "invalid arguments: invalid length 3, expected fewer elements in array",
        ),
        (
            error::<files::EditArgs>,
            r#"{"path":"a","old_string":"x","new":"y"}"#,
            "invalid arguments: unknown field `new`, expected one of `path`, `old_string`, `new_string`",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":"2"}"#,
            "invalid arguments: invalid type: string \"2\", expected u64",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":-1}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":1.5}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":2.0}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":1e3}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":18446744073709551616}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<files::ReadArgs>,
            r#"{"path":"a","start_line":null}"#,
            "invalid arguments: invalid type: null, expected u64",
        ),
        (
            error::<search::GlobArgs>,
            r#"{"pattern":"*","limit":-1}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<search::GrepArgs>,
            r#"{"query":"x","limit":"many"}"#,
            "invalid arguments: invalid type: string \"many\", expected usize",
        ),
        (
            error::<ShellArgs>,
            r#"{"command":"true","yield_ms":"soon"}"#,
            "invalid arguments: invalid type: string \"soon\", expected u64",
        ),
        (
            error::<ShellArgs>,
            r#"{"command":"true","yield_ms":-5}"#,
            "invalid arguments: invalid number",
        ),
        (
            error::<ShellArgs>,
            r#"{"command":"true","yield_ms":null}"#,
            "decoded",
        ),
        (
            error::<ShellArgs>,
            r#"{"command":"true","force":"yes"}"#,
            "invalid arguments: invalid type: string \"yes\", expected a boolean",
        ),
        (
            error::<ShellArgs>,
            r#"{"command":"true","force":1}"#,
            "invalid arguments: invalid type: number, expected a boolean",
        ),
        (
            error::<ShellArgs>,
            r#"{"command":"true","extra":1}"#,
            "invalid arguments: unknown field `extra`, expected one of `action`, `command`, `cwd`, `id`, `yield_ms`, `force`",
        ),
        (
            error::<PlanArgs>,
            r#"{"title":"t","steps":"none"}"#,
            "invalid arguments: invalid type: string \"none\", expected a sequence",
        ),
        (
            error::<PlanArgs>,
            r#"{"title":"t","steps":[{"text":"a"}]}"#,
            "invalid arguments: missing field `status`",
        ),
        (
            error::<PlanArgs>,
            r#"{"title":"t","steps":[{"text":"a","status":1}]}"#,
            "invalid arguments: invalid type: number, expected a string",
        ),
        (
            error::<PlanArgs>,
            r#"{"title":"t","steps":[{"text":"a","status":"done","x":1}]}"#,
            "invalid arguments: unknown field `x`, expected `text` or `status`",
        ),
        (
            error::<ExperimentArgs>,
            r#"{"hypothesis":"h","expected":"e"}"#,
            "invalid arguments: missing field `command`",
        ),
        (
            error::<SkillArgs>,
            r#"{"location":7}"#,
            "invalid arguments: invalid type: number, expected a string",
        ),
    ];
    type Decoder = fn(&str) -> String;
    fn error<T: DeserializeOwned>(arguments: &str) -> String {
        let value = serde_json::from_str(arguments).unwrap();
        decode::<T>(&value).map_or_else(|error| error.0, |_| "decoded".into())
    }
    #[test]
    fn argument_errors_read_the_same() {
        for (decode, arguments, expected) in ARGUMENT_ERRORS {
            assert_eq!(decode(arguments), *expected, "{arguments}");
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
        assert_eq!(
            observation(&result)["output"],
            format!("explicit:{}", directory.path().display())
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
        assert!(tools.shell_manager().list().iter().all(|p| !p.running));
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillArgs {
    location: String,
    #[serde(default)]
    resource: String,
}
