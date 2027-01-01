//! What a call of the subagent tool asks for.
use crate::{Result, SessionError, Value, text};

/// The most items `owns` or `excludes` holds, and the longest item in
/// bytes: a scope names questions, it does not restate the task.
pub(super) const SCOPE_ITEMS: usize = 16;
pub(super) const SCOPE_ITEM_BYTES: usize = 200;
/// The longest task in bytes.
pub(super) const TASK_BYTES: usize = 32768;

pub(super) enum Request<'a> {
    /// The models a child can use, here or on `machine`.
    Models {
        machine: &'a str,
    },
    Start(Start<'a>),
    Stop {
        child: &'a str,
        now: bool,
    },
    /// Wait for the named children, or for every one that owes a result.
    Wait {
        child: &'a str,
        sessions: &'a [Value],
    },
}

/// A new child; each empty string leaves its setting to the default.
pub(super) struct Start<'a> {
    pub(super) task: &'a str,
    pub(super) owns: Vec<&'a str>,
    pub(super) excludes: Vec<&'a str>,
    pub(super) machine: &'a str,
    pub(super) cwd: &'a str,
    pub(super) provider: &'a str,
    pub(super) model: &'a str,
    pub(super) effort: &'a str,
    pub(super) max_active: Option<u32>,
}

impl<'a> Request<'a> {
    pub(super) fn parse(request: &'a Value) -> Result<Self> {
        let invalid = |why: &str| Err(SessionError::invalid(why));
        let task = text(request, "task");
        let child = text(request, "session");
        let action = text(request, "action");
        let machine = text(request, "machine");
        let sessions = match request.get("sessions") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(sessions)) if sessions.iter().all(Value::is_string) => sessions,
            Some(_) => return invalid("sessions must be a list of session ids"),
        };
        let named = !child.is_empty() || !sessions.is_empty();
        let now = match request.get("now") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(now)) => *now,
            Some(_) => return invalid("now must be true or false"),
        };
        if now && action != "stop" {
            return invalid("now requires action=stop");
        }
        let owns = scope(request, "owns")?;
        let excludes = scope(request, "excludes")?;
        if task.is_empty() && !(owns.is_empty() && excludes.is_empty()) {
            return invalid("owns and excludes require a new task");
        }
        let max_active = request
            .get("max_active_subagents")
            .map(positive)
            .transpose()?;
        if max_active.is_some() && (task.is_empty() || named || !action.is_empty()) {
            return invalid("max_active_subagents requires a new task");
        }
        if action == "models" {
            if !task.is_empty() || named {
                return invalid("models accepts only action and optional machine");
            }
            return Ok(Self::Models { machine });
        }
        if !task.is_empty() {
            if named {
                return invalid("task and session are mutually exclusive");
            }
            if task.trim().is_empty() || task.len() > TASK_BYTES || !action.is_empty() {
                return invalid("new subagent task needs 1 to 32768 bytes and no action");
            }
            return Ok(Self::Start(Start {
                task,
                owns,
                excludes,
                machine,
                cwd: text(request, "cwd"),
                provider: text(request, "provider"),
                model: text(request, "model"),
                effort: text(request, "effort"),
                max_active,
            }));
        }
        // launch settings with no task and no session stay the error
        // they were: only a bare call waits on every owned child.
        let launch = ["machine", "cwd", "provider", "model", "effort"];
        match action {
            "" if named || launch.iter().all(|key| text(request, key).is_empty()) => {
                Ok(Self::Wait { child, sessions })
            }
            "stop" if !child.is_empty() && sessions.is_empty() => Ok(Self::Stop { child, now }),
            _ => invalid(
                "subagent needs a task, owned sessions to wait on, or action=stop with one session",
            ),
        }
    }
}

fn positive(value: &Value) -> Result<u32> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| SessionError::invalid("max_active_subagents must be a positive integer"))
}

/// The `key` list of a new task's scope, each item trimmed: none when
/// absent, else at most `SCOPE_ITEMS` one-line items of 1 to
/// `SCOPE_ITEM_BYTES` bytes.
fn scope<'a>(request: &'a Value, key: &str) -> Result<Vec<&'a str>> {
    let invalid = || {
        SessionError::invalid(format!(
            "{key} must be a list of at most {SCOPE_ITEMS} one-line items of 1 to {SCOPE_ITEM_BYTES} bytes"
        ))
    };
    let items = match request.get(key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= SCOPE_ITEMS => items,
        Some(_) => return Err(invalid()),
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::trim)
                .filter(|item| {
                    (1..=SCOPE_ITEM_BYTES).contains(&item.len()) && !item.contains(char::is_control)
                })
                .ok_or_else(invalid)
        })
        .collect()
}
