//! Compact tool rows are a bounded projection of recorded calls and results.
mod recorded;
mod test_run;
use super::{feed, output};
use ev_protocol::{Facts, Run, ToolCall};
pub(super) use recorded::recorded_row;
use std::collections::VecDeque;
use std::fmt::Write as _;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const PENDING: usize = 1024;
const FIELD: usize = 1024;

struct Call {
    parent: String,
    id: String,
    name: String,
    hint: String,
    action: String,
    shell: Option<output::Source>,
    test_runner: Option<&'static str>,
    calls: usize,
    failed: usize,
    unique: bool,
}

impl Call {
    /// A program's source stays out of its row; its recorded calls say more.
    fn detail(&self) -> String {
        let plural = if self.calls == 1 { "" } else { "s" };
        match (self.calls, self.failed) {
            (0, _) => self.hint.clone(),
            (calls, 0) => format!("{calls} call{plural}"),
            (calls, failed) => format!("{calls} call{plural}, {failed} failed"),
        }
    }
}

pub(super) struct Tools {
    compact: bool,
    pending: VecDeque<Call>,
    expanded: feed::ShellOutput,
}

#[derive(Default)]
pub(super) struct Outcome<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub failed: bool,
    pub interrupted: bool,
    pub skipped: bool,
    pub facts: Option<&'a Facts>,
    pub run: Option<&'a Run>,
    // A direct preview can name a lookup only after Recent accepts the observation.
    pub lookup: Option<&'a str>,
    pub background_poll: Option<BackgroundPoll>,
    pub parsed: std::cell::OnceCell<Option<serde_json::Value>>,
}

#[derive(Clone, Copy)]
pub(super) struct BackgroundPoll {
    pub exit_code: Option<i64>,
}

#[cfg(test)]
thread_local! {
    pub(super) static SHELL_DECODES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl Outcome<'_> {
    // The live feed and the recorded-output reader can inspect the same result.
    pub(super) fn shell_value(&self) -> Option<&serde_json::Value> {
        self.parsed
            .get_or_init(|| {
                #[cfg(test)]
                SHELL_DECODES.set(SHELL_DECODES.get() + 1);
                serde_json::from_str(self.text).ok()
            })
            .as_ref()
    }

    fn failed_tests(&self) -> Option<&ev_protocol::TestFacts> {
        self.facts?
            .tests
            .as_ref()
            .filter(|tests| !self.skipped && !self.interrupted && tests.totals.failed > 0)
    }

    fn failed_case(&self) -> Option<&ev_protocol::TestCase> {
        self.failed_tests()?
            .files
            .iter()
            .flat_map(|file| &file.cases)
            .find(|case| case.failed() && !case.name.trim().is_empty())
    }
}

impl Tools {
    pub fn new(compact: bool) -> Self {
        Self {
            compact,
            pending: VecDeque::new(),
            expanded: feed::ShellOutput::default(),
        }
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.expanded = feed::ShellOutput::default();
    }

    pub fn start(&mut self, parent: &str, call: &ToolCall, width: usize) -> String {
        let recorded = !call.id.is_empty() && call.id.len() <= FIELD && parent.len() <= FIELD;
        if recorded {
            self.record(parent, call);
        }
        if !self.compact {
            self.expanded.record(call);
            return feed::action_at(call, width);
        }
        // scrollback only appends, so a program's row opens above its children.
        if recorded && parent.is_empty() && call.name == ev_protocol::CODEMODE_TOOL {
            "λ program".into()
        } else {
            String::new()
        }
    }

    fn record(&mut self, parent: &str, call: &ToolCall) {
        // do not attribute output when direct and nested calls share an ID.
        let mut unique = true;
        self.pending.retain_mut(|pending| {
            if pending.id != call.id {
                return true;
            }
            unique = false;
            pending.unique = false;
            pending.parent != parent
        });
        if self.pending.len() == PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back(Call {
            parent: parent.into(),
            id: call.id.clone(),
            name: one_line(&call.name),
            hint: hint(call),
            action: one_line(call.arguments["action"].as_str().unwrap_or("run")),
            shell: output::Source::new(call),
            test_runner: test_run::runner(call),
            calls: 0,
            failed: 0,
            unique,
        });
        if let Some(program) = self.program(parent) {
            program.calls += 1;
        }
    }

    pub(super) fn shell_source(&self, parent: &str, id: &str) -> Option<&output::Source> {
        self.pending
            .iter()
            .find(|call| call.parent == parent && call.id == id)?
            .shell
            .as_ref()
    }

    /// The call at work; a row prints only once its call finishes, which for
    /// a shell is up to its yield. One message's calls run in order, so that
    /// is the oldest direct call. A program already has its opening row, so
    /// for one it is the newest open child, if any.
    pub fn running(&self) -> Option<String> {
        if !self.compact {
            return None;
        }
        let direct = self.pending.iter().find(|call| call.parent.is_empty())?;
        let call = if direct.name == ev_protocol::CODEMODE_TOOL {
            self.pending
                .iter()
                .rev()
                .find(|call| call.parent == direct.id)?
        } else {
            direct
        };
        let mut text = verb(&call.name, &call.action).to_string();
        if !call.parent.is_empty() {
            text.insert_str(0, "program: ");
        }
        if !call.hint.is_empty() {
            text.push(' ');
            text.push_str(&call.hint);
        }
        Some(text)
    }

    fn program(&mut self, id: &str) -> Option<&mut Call> {
        self.pending
            .iter_mut()
            .find(|call| call.parent.is_empty() && call.id == id)
    }

    #[cfg(test)]
    pub fn finish(&mut self, parent: &str, result: &Outcome<'_>, width: usize) -> String {
        self.finish_from(parent, result, width, false)
    }

    pub fn finish_from(
        &mut self,
        parent: &str,
        result: &Outcome<'_>,
        width: usize,
        human_shell: bool,
    ) -> String {
        let call = self
            .pending
            .iter()
            .position(|call| call.parent == parent && call.id == result.id)
            .and_then(|index| self.pending.remove(index));
        if !self.compact {
            return self.expanded.render_outcome(result, width);
        }
        if human_shell
            && parent.is_empty()
            && let Some(call) = &call
            && let Some(row) = test_run::render(call, result, width)
        {
            return row;
        }
        let name = call.as_ref().map_or("tool", |call| call.name.as_str());
        let detail = call
            .as_ref()
            .map_or_else(|| one_line(result.id), Call::detail);
        let action = call.as_ref().map_or("", |call| call.action.as_str());
        let mut summary = Summary::new(result, detail);
        let shell = name == "shell" || result.facts.is_some_and(|facts| facts.shell.is_some());
        let output = if shell {
            let preview_width =
                ((human_shell && name == "shell" && matches!(action, "run" | "poll"))
                    || result.background_poll.is_some())
                .then_some(width);
            summary.shell(result, action, preview_width)
        } else {
            None
        };
        if let Some(facts) = result.facts {
            let runner = call
                .as_ref()
                .filter(|call| {
                    !human_shell
                        && call.unique
                        && result.lookup.is_some()
                        && matches!(call.shell, Some(output::Source::Run))
                })
                .and_then(|call| call.test_runner);
            summary.facts(facts, result, runner);
        }
        if summary.failed
            && let Some(program) = self.program(parent)
        {
            program.failed += 1;
        }
        if summary.suppressed {
            return String::new();
        }
        if result.failed
            && output.is_none()
            && summary.reason.is_empty()
            && (!shell || result.failed_tests().is_none())
        {
            summary.reason = first_line(result.text);
        }
        let label = verb(name, action);
        let Some(output) = output.filter(|text| !text.is_empty()) else {
            return row(label, &summary, width);
        };
        // A diagnostic may come from much later in the log. Keep it outside
        // the output gutter so the preview still reads in command order.
        let note = std::mem::take(&mut summary.reason);
        let mut rendered = row(label, &summary, width);
        rendered.push('\n');
        rendered.push_str(&feed::output(&output, false));
        if !note.is_empty() {
            let note = format!("diagnostic  {note}");
            rendered.push_str(&wrapped_reason(&note, width.saturating_sub(3), "  "));
        }
        rendered
    }
}

struct Summary {
    detail: String,
    status: String,
    reason: String,
    duration: Option<i64>,
    attention: bool,
    suppressed: bool,
    failed: bool,
}

impl Summary {
    fn new(result: &Outcome<'_>, detail: String) -> Self {
        Self {
            detail,
            status: if result.skipped {
                "skipped"
            } else if result.interrupted {
                "interrupted; outcome unknown"
            } else if result.failed {
                "failed"
            } else {
                ""
            }
            .into(),
            reason: result
                .failed_case()
                .map(|case| one_line(&case.name))
                .unwrap_or_default(),
            duration: result.run.map(|run| run.duration_ms).filter(|ms| *ms >= 0),
            // a skip is what steering does, whatever failure it records.
            attention: !result.skipped && (result.failed || result.interrupted),
            suppressed: false,
            failed: result.failed && !result.skipped,
        }
    }

    fn wait_summary(&mut self, rows: &[serde_json::Value]) {
        let pending = rows
            .iter()
            .filter(|row| row["running"] == true || row["output_end"] == "pending")
            .count();
        let failed = rows
            .iter()
            .filter(|row| row["exit_code"].as_i64().is_some_and(|code| code != 0))
            .count();
        self.detail = format!(
            "{} command{}",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" }
        );
        if pending > 0 {
            append(&mut self.status, &format!("{pending} pending"));
        }
        if failed > 0 {
            append(&mut self.status, &format!("{failed} nonzero"));
            self.attention = true;
            self.failed = true;
        }
        if rows
            .iter()
            .any(|row| row["warning"].as_str().is_some_and(|w| !w.is_empty()))
        {
            append(&mut self.status, "check output");
            self.attention = true;
        }
        if rows
            .iter()
            .any(|row| row["truncated"] == true || row["output_end"] == "aborted")
        {
            append(&mut self.status, "incomplete output");
            self.attention = true;
        }
    }

    fn shell(
        &mut self,
        result: &Outcome<'_>,
        action: &str,
        preview_width: Option<usize>,
    ) -> Option<String> {
        // interpret envelopes only after call metadata or facts prove shell provenance.
        let value = result.shell_value();
        if action == "list" {
            if let Some(processes) = value.and_then(serde_json::Value::as_array) {
                self.detail = format!("{} processes", processes.len());
            }
            return None;
        }
        if action == "wait" {
            if let Some(rows) = value.and_then(|value| value["results"].as_array()) {
                self.wait_summary(rows);
            }
            return None;
        }
        let shell = result.facts.and_then(|facts| facts.shell.as_ref());
        let exit = shell
            .and_then(|shell| shell.exit_code)
            .or_else(|| value.and_then(|value| value["exit_code"].as_i64()));
        let id = shell
            .map(|shell| shell.id.as_str())
            .filter(|id| !id.is_empty())
            .or_else(|| value.and_then(|value| value["id"].as_str()))
            .unwrap_or_default();
        let running = value.and_then(|value| value["running"].as_bool()) == Some(true)
            || shell.is_some_and(|shell| shell.background && shell.exit_code.is_none());
        let reported = result.background_poll.and_then(|poll| poll.exit_code);
        let error = value
            .and_then(|value| value["error"].as_str())
            .unwrap_or_default();
        let truncated = shell.is_some_and(|shell| shell.truncated)
            || value.is_some_and(|value| value["truncated"] == true);
        // The request precedes signaling. A signal exit does not identify its sender.
        let stop_signal = action == "stop" && !result.failed && exit.is_some_and(|exit| exit < 0);
        let warning = matches!(action, "" | "run" | "poll")
            && !result.failed
            && !result.skipped
            && !result.interrupted
            && exit == Some(0)
            && !running
            && error.is_empty()
            && value.is_some_and(|v| {
                v["running"] == false
                    && v["exit_code"] == 0
                    && v["warning"].as_str().is_some_and(|s| !s.is_empty())
            });
        if !result.skipped && !result.interrupted {
            if let Some(exit) = exit {
                if exit != 0 && Some(exit) != reported || result.failed || action == "stop" {
                    self.status = format!("exit {exit}");
                }
                if exit != 0 && !stop_signal || result.failed {
                    self.attention = true;
                    self.failed = true;
                }
            } else if running && !result.failed {
                self.status = "running".into();
            } else if !result.failed {
                self.status = "outcome unknown".into();
                self.attention = true;
            }
            if !error.is_empty() {
                self.status = "failed".into();
                self.attention = true;
                self.failed = true;
                self.reason = one_line(error);
            } else if warning {
                self.output_warning();
            }
        }
        if truncated {
            append(&mut self.status, "output truncated");
            self.attention = true;
        }
        let id = one_line(id);
        if !id.is_empty() {
            // keep the lookup id in the protected suffix when details clip.
            if self.detail == id {
                self.detail.clear();
            }
            append(&mut self.status, &id);
        }
        if let Some(shell) =
            shell.filter(|shell| shell.exit_code.is_some() && shell.duration_ms >= 0)
        {
            self.duration = Some(shell.duration_ms);
        }
        let output = preview_width
            .and_then(|width| feed::compact_shell_preview(value?, width, result.lookup));
        if self.reason.is_empty() && !result.skipped && !result.interrupted && !stop_signal {
            let failed = self.failed || result.failed_tests().is_some();
            if failed || warning && output.is_some() {
                let body = value.map_or(result.text, |v| v["output"].as_str().unwrap_or_default());
                self.reason = shell_diagnostic(body, output.as_deref());
            }
        }
        self.suppressed = action == "poll"
            && (running && exit.is_none() || exit.is_some() && exit == reported)
            && !truncated
            && quiet_poll(result, value);
        output
    }

    fn output_warning(&mut self) {
        // A fixture or an expected panic can trigger the same advisory.
        self.status = "exit 0 | check output".into();
        self.attention = true;
    }

    fn work_facts(&mut self, facts: &Facts, result: &Outcome<'_>, runner: Option<&str>) {
        if let Some(tests) = &facts.tests {
            self.suppressed = false;
            let totals = &tests.totals;
            let noun = if totals.tests == 1 { "test" } else { "tests" };
            let mut counts = if !self.attention
                && !result.skipped
                && !result.interrupted
                && runner == Some(tests.runner.as_str())
                && facts
                    .shell
                    .as_ref()
                    .is_some_and(|s| !s.background && !s.truncated && s.exit_code == Some(0))
                && totals.failed == 0
                && test_run::consistent(*totals)
            {
                format!("{} passed", totals.passed)
            } else {
                format!("{} {noun}", totals.tests)
            };
            if totals.failed > 0 {
                let _ = write!(counts, ", {} failed", totals.failed);
            }
            if totals.skipped > 0 {
                let _ = write!(counts, ", {} skipped", totals.skipped);
            }
            if result.failed_tests().is_some() {
                append(&mut self.status, &counts);
                self.attention = true;
            } else {
                append(&mut counts, &self.detail);
                self.detail = counts;
            }
        }
        if let Some(edit) = &facts.edit {
            let path = if self.detail.is_empty() {
                one_line(&edit.path)
            } else {
                std::mem::take(&mut self.detail)
            };
            self.detail = format!("{path} +{} -{}", edit.added, edit.removed);
        }
        if let Some(read) = &facts.read {
            let path = if self.detail.is_empty() {
                one_line(&read.path)
            } else {
                std::mem::take(&mut self.detail)
            };
            self.detail = if read.end == 0 {
                format!("{path} (no lines)")
            } else {
                format!("{path}:{}-{}", read.start, read.end)
            };
        }
        if let Some(search) = &facts.search {
            append(
                &mut self.detail,
                &format!(
                    "{} {} in {} {}{}",
                    search.matches,
                    if search.matches == 1 {
                        "match"
                    } else {
                        "matches"
                    },
                    search.files,
                    if search.files == 1 { "file" } else { "files" },
                    if search.limited { ", limited" } else { "" }
                ),
            );
        }
        if let Some(plan) = &facts.plan
            && !plan.steps.is_empty()
            && !result.failed
            && !result.skipped
            && !result.interrupted
        {
            append(
                &mut self.status,
                &format!("{}/{} done", plan.done(), plan.steps.len()),
            );
        }
    }

    fn facts(&mut self, facts: &Facts, result: &Outcome<'_>, runner: Option<&str>) {
        self.work_facts(facts, result, runner);
        if let Some(child) = &facts.subagent {
            append(&mut self.detail, &one_line(&child.child));
            if !child.machine.is_empty() {
                append(&mut self.detail, &one_line(&child.machine));
            }
            if !result.skipped && !result.interrupted && !child.status.is_empty() {
                append(&mut self.status, &one_line(&child.status));
                self.attention |= !matches!(child.status.as_str(), "starting" | "done" | "running");
            }
        }
        if let Some(plan) = &facts.plan {
            self.detail = one_line(&plan.title);
            if !result.failed
                && !result.skipped
                && !result.interrupted
                && let Some(step) = plan.current()
            {
                append(&mut self.detail, &one_line(&step.text));
            }
        }
    }
}

fn quiet_poll(result: &Outcome<'_>, value: Option<&serde_json::Value>) -> bool {
    !result.failed
        && !result.interrupted
        && !result.skipped
        && value.is_some_and(|value| {
            value["output"].as_str() == Some("")
                && ["error", "warning", "background"]
                    .into_iter()
                    .all(|field| value[field].as_str().is_none_or(str::is_empty))
        })
}

pub(super) fn shell_end(process: &ev_protocol::ShellLifetime, width: usize) -> String {
    use ev_protocol::ShellEnd;

    let (label, status, duration, attention) = match process.end.as_ref() {
        Some(ShellEnd::Exited {
            exit_code,
            duration_ms,
            ..
        }) => (
            if *exit_code == 0 { "done" } else { "exit" },
            format!("exit {exit_code}"),
            i64::try_from(*duration_ms).ok(),
            *exit_code != 0,
        ),
        Some(ShellEnd::TrackingLost { .. }) => ("shell", "tracking lost".into(), None, true),
        None => return String::new(),
    };
    row(
        label,
        &Summary {
            detail: one_line(&process.command),
            status: format!("{status} | {}", one_line(&process.id)),
            reason: String::new(),
            duration,
            attention,
            suppressed: false,
            failed: attention,
        },
        width,
    )
}

fn append(text: &mut String, extra: &str) {
    if !text.is_empty() && !extra.is_empty() {
        text.push_str(" | ");
    }
    text.push_str(extra);
}

fn verb<'a>(name: &'a str, action: &str) -> &'a str {
    match name {
        "read_file" | "read_tool_result" => "read",
        "write_file" => "write",
        "edit_file" => "edit",
        "grep_files" => "grep",
        "glob_files" => "find",
        "web_search" => "search",
        "web_fetch" => "fetch",
        "capability_search" => "discover",
        "shell" => match action {
            "poll" => "observe",
            "wait" => "wait",
            "stop" => "stop",
            "list" => "list",
            "" | "run" => "run",
            _ => "shell",
        },
        ev_protocol::CODEMODE_TOOL => "program",
        _ => name,
    }
}

fn hint(call: &ToolCall) -> String {
    let keys: &[&str] = match call.name.as_str() {
        "read_file" | "write_file" | "edit_file" | "read_tool_result" => &["path", "id"],
        "grep_files" => &["query", "path"],
        "glob_files" => &["pattern", "path"],
        "web_search" => &["query"],
        "web_fetch" => &["url"],
        "shell" => &["command", "id"],
        "skill" => &["location", "resource"],
        "subagent" => &["action", "name", "id"],
        "plan" => &["action"],
        _ => &[],
    };
    keys.iter()
        .filter_map(|key| call.arguments[*key].as_str())
        .map(one_line)
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_line(text: &str) -> String {
    one_line(
        text.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default(),
    )
}

// A final poll may have no test facts. Prefer a failure near either end of
// the output over the runner banner, without scanning an entire build log.
fn shell_diagnostic(text: &str, preview: Option<&str>) -> String {
    const EDGE: usize = 32 << 10;
    let (head, tail) = if text.len() > 2 * EDGE {
        let head = &text[..text.floor_char_boundary(EDGE)];
        let tail = &text[text.ceil_char_boundary(text.len() - EDGE)..];
        (head, tail.split_once('\n').map_or("", |(_, rest)| rest))
    } else {
        (text, "")
    };
    for line in head.lines().chain(tail.lines()).map(str::trim) {
        let diagnostic = if let Some(case) = line
            .strip_prefix("test ")
            .and_then(|s| s.strip_suffix(" ... FAILED"))
        {
            case
        } else if [
            "error[",
            "error:",
            "fatal:",
            "--- FAIL:",
            "FAILED ",
            "test result: FAILED",
            "Traceback (most recent call last)",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
            || line.starts_with("thread '") && line.contains("panicked at")
        {
            line
        } else {
            continue;
        };
        if preview.is_some_and(|shown| shown.lines().any(|row| row.trim() == line)) {
            return String::new();
        }
        return one_line(diagnostic);
    }
    if preview.is_some() {
        String::new()
    } else {
        first_line(head)
    }
}

fn one_line(text: &str) -> String {
    // bound work before sanitizing; never retain a source/result-sized hint.
    let end = text
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|i| *i <= FIELD)
        .last()
        .unwrap_or(0);
    let text = if text.len() > FIELD {
        &text[..end]
    } else {
        text
    };
    super::display_text(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn duration(ms: i64) -> String {
    match ms {
        0 => "<1ms".into(),
        1..1000 => format!("{ms}ms"),
        1000..10000 => format!("{}.{:01}s", ms / 1000, ms % 1000 / 100),
        10000..60000 => format!("{}s", ms / 1000),
        _ => format!("{}m{:02}s", ms / 60000, ms / 1000 % 60),
    }
}

fn fit(text: &str, cells: usize) -> String {
    if text.width() <= cells {
        return text.to_owned();
    }
    if cells == 0 {
        return String::new();
    }
    // long path hints retain their filename rather than only their directory.
    let first = text.split_whitespace().next().unwrap_or_default();
    if first.width() > cells
        && let Some((_, test)) = first.rsplit_once("::")
        && !test.is_empty()
        && test.width() + 3 <= cells
    {
        return format!("…::{test}");
    }
    if let Some((_, filename)) = first.rsplit_once('/') {
        let tail = &text[first.len() - filename.len()..];
        if tail.width() + 2 <= cells {
            return format!("…/{tail}");
        }
    }
    let mut shown = String::new();
    let mut used = 0;
    for ch in text.graphemes(true) {
        let width = ch.width();
        if used + width > cells - 1 {
            break;
        }
        shown.push_str(ch);
        used += width;
    }
    shown.push('…');
    shown
}

// keep each status field together on narrow terminals when it fits a line.
fn narrow_status(prefix: &str, status: &str, limit: usize) -> String {
    let mut line = prefix.to_owned();
    let mut used = line.width();
    let mut open = false;
    for field in status.split(" | ") {
        for (index, part) in field.split(", ").enumerate() {
            let separator = match (open, index) {
                (false, _) => " [",
                (true, 0) => " | ",
                _ => ", ",
            };
            let cells = part.width();
            if used + separator.len() + cells + 1 > limit {
                if open {
                    line.push(']');
                }
                line.push_str("\n[");
                used = 1;
            } else {
                line.push_str(separator);
                used += separator.len();
            }
            line.push_str(part);
            used += cells;
            open = true;
        }
    }
    line.push(']');
    line
}

// Keep the first diagnostic attached to its command even when both cannot
// fit on one row. A full-width test name is more useful than a gutter.
fn diagnostic(reason: &str, limit: usize) -> String {
    let width = limit.saturating_sub(4);
    if reason.width() > width && reason.width() <= limit {
        let indent = " ".repeat((limit - reason.width()).min(2));
        return format!("\n{indent}{reason}");
    }
    if width < 8 {
        return format!("\n{}", fit(reason, limit.max(2)));
    }
    if reason.contains("::") && !reason.contains(' ') {
        return format!("\n  │ {}", fit(reason, width));
    }
    wrapped_reason(reason, width, "  │ ")
}

fn wrapped_reason(reason: &str, width: usize, gutter: &str) -> String {
    let rows = feed::wrap(reason, width);
    let mut text = String::new();
    for (i, range) in rows.iter().take(3).enumerate() {
        text.push('\n');
        text.push_str(gutter);
        if i == 2 && rows.len() > 3 {
            text.push_str(&fit(&reason[range.start..], width));
        } else {
            text.push_str(&reason[range.clone()]);
        }
    }
    text
}

fn row_prefix(label: &str, summary: &Summary, room: usize, detail: usize) -> String {
    let mark = if summary.attention { "!" } else { "·" };
    let compact = format!("{mark} {label}");
    let Some(ms) = summary.duration else {
        return compact;
    };
    // A diagnostic that needs another line even without timing should
    // not move the command out of alignment with adjacent commands.
    let detail = if summary.attention && compact.width() + 2 + detail > room {
        summary.detail.width()
    } else {
        detail
    };
    let timing = duration(ms);
    let aligned = format!(
        "{compact}{} {timing:>6}",
        " ".repeat(8_usize.saturating_sub(label.width()))
    );
    let needed = if detail == 0 { 0 } else { detail + 2 };
    if aligned.width() + needed <= room {
        return aligned;
    }
    // In a split pane spend padding, then timing, before clipping the action.
    // Failure diagnostics can already continue on their own line.
    let timed = format!("{compact} {timing}");
    if timed.width() + needed <= room
        || summary.attention && compact.width() + needed > room && timed.width() <= room
    {
        timed
    } else {
        compact
    }
}

fn row(name: &str, summary: &Summary, width: usize) -> String {
    let ms = summary.duration;
    let status = &summary.status;
    let exceptional = summary.attention;
    let identity = one_line(name);
    let label = if identity.width() > 8 {
        "tool"
    } else {
        &identity
    };
    let heading = if identity.width() > 8 {
        format!("{} {identity}\n", if exceptional { "!" } else { "·" })
    } else {
        String::new()
    };
    let suffix = if status.is_empty() {
        String::new()
    } else {
        format!(" [{status}]")
    };
    let limit = width.saturating_sub(1);
    let combined = match (summary.reason.as_str(), summary.detail.as_str()) {
        ("", detail) => detail.to_owned(),
        (reason, "") => reason.to_owned(),
        (reason, detail) => format!("{reason} | {detail}"),
    };
    let prefix = row_prefix(
        label,
        summary,
        limit.saturating_sub(suffix.width()),
        combined.width(),
    );
    let available = limit.saturating_sub(prefix.width() + suffix.width() + 2);
    let mut continuation = String::new();
    // If a protected status crowds out even the command name, carry the
    // action onto a second line instead of leaving a bare ellipsis.
    let crowded = !status.is_empty()
        && summary
            .detail
            .split_whitespace()
            .next()
            .is_some_and(|word| word.width() >= available);
    let detail = if (exceptional || crowded) && combined.width() > available {
        let detail = if summary.detail.width().min(12) > available {
            let indent = limit.saturating_sub(2).min(2);
            continuation = format!(
                "\n{:indent$}{}",
                "",
                fit(&summary.detail, limit.max(2) - indent)
            );
            String::new()
        } else {
            fit(&summary.detail, available)
        };
        if !summary.reason.is_empty() {
            continuation.push_str(&diagnostic(&summary.reason, limit));
        }
        detail
    } else {
        fit(&combined, available)
    };
    // a long name's second row exists only to carry what follows it.
    let bare = ms.is_none() && detail.is_empty() && suffix.is_empty() && continuation.is_empty();
    let line = if !heading.is_empty() && bare {
        heading.trim_end().to_owned()
    } else if !status.is_empty() && prefix.width() + suffix.width() > limit {
        format!(
            "{heading}{}{continuation}",
            narrow_status(&prefix, status, limit)
        )
    } else {
        format!(
            "{heading}{prefix}{}{detail}{suffix}{continuation}",
            if detail.is_empty() { "" } else { "  " }
        )
    };
    // narrow terminals wrap identity and exceptional status instead of discarding them.
    let mut wrapped = String::new();
    let mut used = 0;
    for ch in line.graphemes(true) {
        if ch == "\n" {
            wrapped.push('\n');
            used = 0;
            continue;
        }
        let cells = ch.width();
        if used > 0 && used + cells > limit.max(2) {
            wrapped.push('\n');
            used = 0;
        }
        wrapped.push_str(ch);
        used += cells;
    }
    wrapped
}

#[cfg(test)]
mod tests;
