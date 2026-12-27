//! Submitted lines: approvals, answers, input, and slash commands.
use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::Arc;

use ev_client::{Client, Create, SessionInfo};
use ev_protocol::command::{self, Command, ExpectGoal};
use ev_protocol::{Answer, Decision, Input, Question};

use super::history::{Entry, GoalTarget};
use super::requests::{Failure, Lane, PendingReply, no_session};
use super::{Envelope, ForkAttempt, Reconnect, SettingsNotice, Ui, Update, replies, submit_input};
use crate::app::{claim, require_session_inputs, session_incarnation};
use crate::selection::single_line;
use crate::{Error, Result};

/// The editable spelling of a literal message in the ordinary composer.
pub(super) fn message_spelling(text: &str) -> Cow<'_, str> {
    if text.starts_with('/') {
        Cow::Owned(format!("/{text}"))
    } else {
        Cow::Borrowed(text)
    }
}

type HelpEntry = (&'static str, &'static str);

const COMMANDS: &[(&str, &[HelpEntry])] = &[
    (
        "Sessions",
        &[
            (
                "/new",
                "Starts a fresh session here. Keeps the directory and current settings.",
            ),
            (
                "/resume [ID | [--all] [--search TEXT]]",
                "Lists recent open sessions. Search by title or directory with --search TEXT. Use --all for every row, or an ID or unique prefix to switch.",
            ),
            (
                "/fork [PROMPT]",
                "Switches to a copy of this conversation. An optional prompt starts its next turn after replay. Use /fork --forget to abandon an unresolved retry.",
            ),
            (
                "/close",
                "Closes this session and exits the terminal client.",
            ),
        ],
    ),
    (
        "Client",
        &[
            (
                "/help [COMMAND]",
                "Lists keys and commands, or explains one command.",
            ),
            (
                "/status",
                "Shows session settings and token usage. Includes the session ID, workspace, model, permissions and reported cache counts.",
            ),
            (
                "/quit",
                "Detaches this terminal. The session stays open. Use ev resume ID to return.",
            ),
            ("/exit", "Detaches this terminal, just like /quit."),
        ],
    ),
    (
        "Settings",
        &[
            (
                "/provider [NAME [MODEL]]",
                "Shows or changes the provider. You can set a model at the same time. Changes apply from the next turn.",
            ),
            (
                "/model [ID]",
                "Shows or changes the model. Changes apply from the next turn.",
            ),
            (
                "/effort [LEVEL]",
                "Shows or changes reasoning effort. Changes apply from the next turn.",
            ),
        ],
    ),
    (
        "Work",
        &[
            (
                "/edits [--all] [--file PATH]",
                "Lists edited files or shows a patch. Shows up to eight files with edit counts and available net line changes. Use --all for the full list. With --file, paste a listed path to read its recorded net patch. Use --all --file for up to 1,024 retained rows that wrap.",
            ),
            (
                "/plan [on|off|show|implement]",
                "Toggles plan mode. Use on or off to set it, show to review the saved plan, or implement to start a presented plan as a goal. Repeat /plan implement forget to abandon an unconfirmed retry.",
            ),
            (
                "/goal [OBJECTIVE|pause|resume|clear]",
                "Shows or manages the current goal. Give an objective to start a goal, or pause, resume or clear it. Replacing unfinished work asks for confirmation. Use /goal edit to load the current objective into the composer, or /goal edit OBJECTIVE to change it directly. Use /goal --budget TOKENS OBJECTIVE to set a cap before the first turn, or /goal budget TOKENS to change it. Use /goal budget off to remove the cap. Use /goal -- OBJECTIVE for objectives that begin with a goal command.",
            ),
            (
                "/compact",
                "Compacts earlier messages to free context. A running turn finishes first.",
            ),
        ],
    ),
    (
        "Input",
        &[
            (
                "/files TEXT",
                "Finds workspace paths containing TEXT, ignoring case. Shows up to eight complete paths. For pods, searches the server copy.",
            ),
            (
                "/skills [TEXT]",
                "Lists skills recorded for this session. Filter by name, description or path. Type $name in a message to load a unique skill. Right completes a visible match. For duplicate names, ask the agent to read the exact location.",
            ),
            (
                "/queue [--all | edit [ID]]",
                "Lists waiting inputs, oldest first. Use --all for every row. Use /queue edit to withdraw your latest waiting message for editing, or give its exact ID.",
            ),
            (
                "/voice [status|mute|unmute|off]",
                "Starts or controls voice input. Check its status, mute or unmute it, or stop it with off or stop.",
            ),
        ],
    ),
    (
        "Shell",
        &[
            (
                "/output [shID]",
                "Shows the last direct shell output or a process by ID. Type /output and a space to see recent IDs. Use /output sh3 to read sh3. Keeps up to 64 KiB and shows up to 128 logical lines per process for the last 8 processes. Observers can read it.",
            ),
            (
                "/shell COMMAND",
                "Runs the literal command in this session's workspace. Press Enter while controlling an idle session. After an unconfirmed request, Enter on the same command retries its original ID. Bare /shell forgets an uncertain retry.",
            ),
        ],
    ),
];

fn entries() -> impl Iterator<Item = HelpEntry> {
    COMMANDS.iter().flat_map(|(_, group)| group.iter().copied())
}

fn token_count(count: impl ToString + Copy) -> String {
    let mut number = count.to_string();
    let mut at = number.len();
    while at > 3 + usize::from(number.starts_with('-')) {
        at -= 3;
        number.insert(at, ',');
    }
    number
}

pub(super) fn goal_status_label(status: &str) -> &str {
    match status {
        ev_protocol::GOAL_BUDGET_LIMITED => "budget reached",
        other => other,
    }
}

fn goal_field(report: &mut String, value: &str) {
    for line in value.lines() {
        let _ = write!(report, "\n  {line}");
    }
}

fn goal_command(arguments: &str) -> std::result::Result<Command, &'static str> {
    let (verb, rest) = arguments
        .split_once(char::is_whitespace)
        .map_or((arguments, ""), |(verb, rest)| (verb, rest.trim()));
    Ok(match (verb, rest) {
        ("pause", "") => Command::GoalPause(command::GoalGuard::default()),
        ("resume", "") => Command::GoalResume(command::GoalGuard::default()),
        ("clear", "") => Command::GoalClear(command::GoalGuard::default()),
        ("edit", "") => return Err("usage: /goal edit OBJECTIVE"),
        ("edit", objective) => Command::GoalEdit(command::GoalEdit {
            objective: objective.to_owned(),
            ..Default::default()
        }),
        ("budget", value) => {
            let tokens = if value == "off" {
                0
            } else {
                value
                    .parse::<u64>()
                    .map_err(|_| "usage: /goal budget TOKENS|off")?
            };
            Command::GoalEdit(command::GoalEdit {
                token_budget: Some(tokens),
                ..Default::default()
            })
        }
        ("--budget", rest) => {
            const USAGE: &str = "usage: /goal --budget TOKENS OBJECTIVE";
            let (budget, objective) = rest.split_once(char::is_whitespace).ok_or(USAGE)?;
            let tokens = budget.parse::<u64>().ok().filter(|n| *n > 0).ok_or(USAGE)?;
            Command::GoalSet(command::GoalSet {
                id: ev_client::new_input_id(),
                objective: objective.trim().to_owned(),
                token_budget: Some(tokens),
                expect: None,
                expected_incarnation: None,
                take_control: false,
            })
        }
        ("--", "") => return Err("usage: /goal -- OBJECTIVE"),
        _ => Command::GoalSet(command::GoalSet {
            id: ev_client::new_input_id(),
            objective: if verb == "--" { rest } else { arguments }.to_owned(),
            token_budget: None,
            expect: None,
            expected_incarnation: None,
            take_control: false,
        }),
    })
}

fn name(syntax: &str) -> &str {
    syntax.split_once(' ').map_or(syntax, |(name, _)| name)
}

fn topic(command: &str) -> Option<HelpEntry> {
    entries().find(|(syntax, _)| name(syntax).strip_prefix('/') == Some(command))
}

pub(super) fn usage(command: &str) -> Option<&'static str> {
    topic(command.strip_prefix('/')?).map(|(syntax, _)| syntax)
}

/// A single status row for a slash command while its name is being typed.
pub(super) fn hint(draft: &str, at_end: bool, columns: usize) -> (String, Option<&'static str>) {
    let budget = columns.saturating_sub(3);
    if draft == "/" {
        let mut hint = String::from("/help lists commands");
        for command in ["/status", "/model", "/resume", "/edits", "/shell", "/plan"] {
            if hint.len() + 2 + command.len() > budget {
                break;
            }
            hint.push_str("  ");
            hint.push_str(command);
        }
        return (hint, None);
    }
    let Some(prefix) = draft.strip_prefix('/') else {
        return (String::new(), None);
    };
    if let Some((syntax, description)) = topic(prefix) {
        let summary = description.split_inclusive('.').next().unwrap_or_default();
        let hint = if syntax.len() + 5 + summary.len() <= budget {
            format!("{syntax}  ·  {summary}")
        } else {
            syntax.to_owned()
        };
        return (hint, None);
    }
    let matches = entries()
        .map(|(syntax, _)| syntax)
        .filter(|usage| {
            let name = name(usage);
            name.starts_with(draft) || (name != *usage && draft.strip_suffix(' ') == Some(name))
        })
        .collect::<Vec<_>>();
    if at_end && let [syntax] = matches.as_slice() {
        let command = name(syntax);
        if command.len() > draft.len() && "Right: ".len() + command.len() <= budget {
            return (format!("Right: {syntax}"), Some(command));
        }
    }
    let mut hint = matches.join("  ");
    if matches.len() > 1 && hint.len() > budget {
        hint = matches
            .iter()
            .map(|syntax| name(syntax))
            .collect::<Vec<_>>()
            .join("  ");
    }
    (hint, None)
}

fn help_index(columns: u16) -> String {
    let mut text = String::from("Commands: /help NAME for details");
    for (label, group) in COMMANDS {
        let names = group
            .iter()
            .map(|(syntax, _)| name(syntax))
            .collect::<Vec<_>>()
            .join(" ");
        if columns >= 42 {
            let _ = write!(text, "\n  {label:<8} {names}");
        } else {
            let _ = write!(text, "\n  {names}");
        }
    }
    text.push_str(
        "

Keys:
  Enter send/steer  Tab queue
  Ctrl-J newline    ↑/↓ recall
  Ctrl-P/N move between lines
  Ctrl-G edit in $VISUAL/$EDITOR
  Ctrl-V paste image
  Alt-V remove image
  Ctrl-R history    Ctrl-T files
  Ctrl-X cut draft  Ctrl-Y yank
  Ctrl-W cut word  Ctrl-Z suspend
  Esc interrupts a turn.
  Esc denies an approval.
  Esc cancels a search.
  Ctrl-C clears the draft.
  Ctrl-C/D detach if empty.
Work keeps running.
Return with ev resume ID.
Type //quit for a literal /quit.
A leading space is sent as typed.",
    );
    text
}

fn help(topics: &[&str], columns: u16) -> std::result::Result<String, String> {
    match topics {
        [] => Ok(help_index(columns)),
        [command] => topic(command.strip_prefix('/').unwrap_or(command))
            .map(|(syntax, description)| format!("{syntax}\n{description}"))
            .ok_or_else(|| "ev: unknown help topic; /help lists commands; draft kept".into()),
        _ => Err(invalid_command("/help")),
    }
}

fn invalid_command(name: &str) -> String {
    match usage(name) {
        Some(usage) => format!("ev: usage: {usage}; draft kept"),
        None => "ev: unknown command; /help lists commands; double the first slash to send it literally; draft kept".into(),
    }
}

fn resume_search<'a>(text: &'a str, args: &[&str]) -> std::result::Result<&'a str, String> {
    let rest = args.strip_prefix(&["--all"]).unwrap_or(args);
    if !rest
        .first()
        .is_some_and(|s| *s == "--search" || s.starts_with("--search="))
    {
        return Err(invalid_command("/resume"));
    }
    let (_, tail) = text.split_once("--search").expect("matched search flag");
    let phrase = tail.strip_prefix('=').unwrap_or(tail).trim();
    if phrase.is_empty() {
        return Err("usage: /resume [--all] --search TEXT; draft kept".into());
    }
    Ok(phrase)
}

fn displayed(value: &str, fallback: &str) -> String {
    single_line(if value.is_empty() { fallback } else { value })
}

fn model(settings: &ev_protocol::Settings) -> String {
    displayed(&settings.model, "unknown (not yet known)")
}

fn effort(settings: &ev_protocol::Settings) -> String {
    displayed(&settings.effort, "provider default")
}

// an empty recorded provider denotes the legacy Codex provider.
fn provider(settings: &ev_protocol::Settings) -> String {
    displayed(&settings.provider, "codex")
}

/// Acknowledges a change of settings. A model the catalog leaves out only
/// warns: the catalog lists what ev knows, not all a provider takes, such as
/// most models of an `OpenRouter` connection. Efforts differ by model while
/// the catalog lists them by provider, so it cannot judge one.
fn settled(change: &command::Configure, models: &ev_client::Models, provider: &str) -> String {
    let (name, value, listed) = if !change.provider.is_empty() {
        ("provider", &change.provider, &[][..])
    } else if !change.model.is_empty() {
        ("model", &change.model, models.of(provider))
    } else {
        ("effort", &change.effort, &[][..])
    };
    let applies = format!("ev: {name} {value} applies from the next turn");
    if listed.is_empty() || listed.contains(value) {
        return applies;
    }
    let names = listed[..listed.len().min(8)].join(", ");
    let more = match listed.len().saturating_sub(8) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{applies}; the catalog lists {names}{more}, so that turn may fail")
}

#[derive(Clone)]
pub(super) enum Delivery {
    Queue,
    Steer,
    PlanQueue {
        lineage: String,
        expected_planning: bool,
    },
}

impl Ui<'_> {
    pub(super) fn submit(&mut self, spelling: &str, delivery: Delivery) -> Result<()> {
        let text = if spelling.starts_with("//") {
            &spelling[1..]
        } else {
            spelling
        };
        if self.queue_message(text, delivery)? {
            self.draft.clear();
            self.remember(spelling);
        }
        Ok(())
    }

    pub(super) fn queue_message(&mut self, text: &str, delivery: Delivery) -> Result<bool> {
        if self.images.blocked() {
            self.print("ev: wait for the screenshot or remove it with Alt-V; draft kept")?;
            return Ok(false);
        }
        // far enough over this, the server's answer is lost to a transport error.
        if text.len() > ev_protocol::MAX_INPUT_TEXT {
            if self.draft.is_empty() && !self.has_images() {
                self.recover_draft(&message_spelling(text));
            }
            self.print("ev: a message must fit within 1 MB; draft kept")?;
            return Ok(false);
        }
        if self.implementation_pending
            || self
                .retry_input
                .as_ref()
                .is_some_and(|input| input.implementation.is_some())
        {
            self.print("ev: resolve the implementation request with /plan implement before sending another message; draft kept")?;
            return Ok(false);
        }
        self.prune_input_guards();
        let (mode, turn, plan) = match delivery {
            Delivery::Queue => ("queue", None, None),
            Delivery::Steer => {
                let turn = self
                    .retry_input
                    .as_ref()
                    .filter(|retry| {
                        retry.text == text && retry.attachments == self.draft.attachments
                    })
                    .and_then(|retry| retry.turn.as_deref())
                    .unwrap_or(self.turn.as_str());
                ("steer", Some(turn), None)
            }
            Delivery::PlanQueue {
                lineage,
                expected_planning,
            } => ("queue", None, Some((lineage, expected_planning))),
        };
        if let Some(retry) = self.retry_input.as_ref().filter(|retry| {
            retry.implementation.is_none()
                && retry.text == text
                && retry.attachments == self.draft.attachments
        }) {
            if self.input_seen(&retry.id) {
                self.retry_input = None;
                self.retry_input_uncertain = false;
                self.prune_input_guards();
                self.print("ev: that input ID is already recorded; check the feed before sending this draft again")?;
                return Ok(false);
            }
            if self.retry_input_uncertain && (retry.mode != mode || retry.turn.as_deref() != turn) {
                self.print("ev: this draft may already have been accepted; retry it in its original mode, or edit the draft to send something else")?;
                return Ok(false);
            }
        }
        let input = match self.retry_input.as_ref().filter(|retry| {
            retry.implementation.is_none()
                && retry.text == text
                && retry.attachments == self.draft.attachments
                && retry.mode == mode
                && retry.turn.as_deref() == turn
        }) {
            Some(retry) => retry.clone(),
            None => Input {
                id: ev_client::new_input_id(),
                mode: mode.into(),
                turn: turn.map(Into::into),
                text: text.to_owned(),
                attachments: self.draft.attachments.clone(),
                ..Input::default()
            },
        };
        let guard = match self.input_guard(Some(&input)) {
            Ok(guard) => guard,
            Err(error) => {
                if self.draft.is_empty() && !self.has_images() {
                    self.recover_draft(&message_spelling(text));
                }
                self.print(&format!("ev: {error}; draft kept"))?;
                return Ok(false);
            }
        };
        self.schedule_input(text, input, guard, plan)
    }

    fn schedule_input(
        &mut self,
        text: &str,
        input: Input,
        guard: String,
        plan: Option<(String, bool)>,
    ) -> Result<bool> {
        self.input_guards.insert(input.id.clone(), guard.clone());
        let request = input.clone();
        let sent = input.id.clone();
        let retrying = self
            .retry_input
            .as_ref()
            .is_some_and(|retry| retry.id == sent);
        let previous_plan = self
            .retry_plan_input
            .as_ref()
            .filter(|(id, _, _)| *id == sent)
            .map(|(_, lineage, expected)| (lineage.clone(), *expected));
        if retrying && previous_plan.is_none() && plan.is_some() {
            self.print("ev: this draft may already have been accepted without a Plan selection; retry its original request or check the feed")?;
            return Ok(false);
        }
        let guarded = if retrying { previous_plan } else { plan };
        let failure = match &guarded {
            Some((lineage, expected)) => {
                Failure::PlanInput(Box::new(input), lineage.clone(), *expected)
            }
            None => Failure::Input(Box::new(input)),
        };
        let fence = self.setup_fence();
        if let Err(failure) = self.schedule(Lane::Normal, failure, move |client, id| {
            fence.check()?;
            submit_input(
                &client,
                &id,
                &request,
                &guard,
                guarded
                    .as_ref()
                    .map(|(lineage, expected)| (lineage.as_str(), *expected)),
            )
        }) {
            self.queue_full("request queue is full; draft kept", failure)?;
            return Ok(false);
        }
        // a retry keeps its input id, so it stays one line.
        self.unconfirmed.retain(|(id, _)| *id != sent);
        self.queued_here.insert(sent.clone());
        self.unconfirmed.push((sent, text.to_owned()));
        Ok(true)
    }

    fn forget_implementation(&mut self) -> Result<()> {
        if self.implementation_pending {
            return self.print(
                "ev: wait for the pending implementation request before forgetting its retry",
            );
        }
        if self
            .retry_input
            .as_ref()
            .is_none_or(|input| input.implementation.is_none())
        {
            self.implementation_forget_confirm = false;
            return self.print("ev: no unconfirmed implementation retry");
        }
        if !self.implementation_forget_confirm {
            self.implementation_forget_confirm = true;
            return self.print("ev: the earlier implementation may have been accepted. Run /plan implement forget again to abandon its retry");
        }
        self.retry_input = None;
        self.retry_input_uncertain = false;
        self.prune_input_guards();
        self.implementation_forget_confirm = false;
        self.print(
            "ev: implementation retry forgotten; the earlier request may still have been accepted",
        )
    }

    fn implement_plan(&mut self) -> Result<()> {
        self.implementation_forget_confirm = false;
        if self.implementation_pending {
            return self.print(
                "ev: implementation request is pending; wait for confirmation or reconnect",
            );
        }
        let retry = self
            .retry_input
            .as_ref()
            .filter(|input| input.implementation.is_some())
            .cloned();
        if retry.is_none() {
            if let Some(earlier) = self.retry_input.take() {
                self.prune_input_guards();
                self.retry_input_uncertain = false;
                // a full queue keeps the text in the draft, out of history.
                let place = if !earlier.text.is_empty()
                    && *self.draft == *message_spelling(&earlier.text)
                {
                    "it is in the draft"
                } else {
                    "Up recalls it"
                };
                return self.print(&format!("ev: an earlier message may not have been sent; {place}. /plan implement again goes on without it"));
            }
            if let Err(error) = self.state.planning_switch_ready() {
                return self.print(&format!("ev: {error}"));
            }
        }
        let planning = self.state.planning.clone();
        if retry.is_none()
            && !planning
                .as_ref()
                .is_some_and(|p| p.enabled && p.proposal.is_some())
        {
            return self.print(
                "ev: review the saved plan and have the model present it before /plan implement",
            );
        }
        let guard = match self.input_guard(retry.as_ref()) {
            Ok(guard) => guard,
            Err(error) => return self.print(&format!("ev: {error}")),
        };
        let report = self.reporter();
        self.implementation_pending = true;
        let fence = self.setup_fence();
        if let Err(failure) =
            self.schedule(Lane::Normal, Failure::Implementation, move |client, id| {
                let input = if let Some(input) = retry {
                    input
                } else {
                    let planning = planning.unwrap();
                    let file = client.file(&id, &planning.path)?;
                    if file.version != planning.proposal.unwrap().version {
                        return Err(Error::Message(
                            "plan changed; review and present it again".into(),
                        ));
                    }
                    Input {
                        id: ev_client::new_input_id(),
                        text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
                        mode: "steer".into(),
                        implementation: Some(ev_protocol::PlanImplementation {
                            goal: true,
                            version: file.version,
                            content: file.content,
                        }),
                        ..Default::default()
                    }
                };
                input.check_implementation().map_err(Error::Message)?;
                fence.check()?;
                report(Update::ImplementationAttempt(
                    Box::new(input.clone()),
                    guard.clone(),
                ));
                submit_input(&client, &id, &input, &guard, None)
            })
        {
            self.implementation_pending = false;
            self.queue_full(
                "request queue is full; implementation was not submitted",
                failure,
            )?;
        }
        Ok(())
    }

    fn show_plan(&mut self) -> Result<()> {
        if self.reconnect != Reconnect::None {
            return self.print("ev: reconnecting; /plan show needs the saved file. Draft kept.");
        }
        let Some(planning) = &self.state.planning else {
            return self.print("ev: no plan yet. Use /plan on to start planning.");
        };
        if self.plan_preview.strong_count() != 0 {
            return self.print("ev: plan preview is already loading");
        }
        let path = planning.path.clone();
        let client = self.client.clone();
        let id = self.session.id.clone();
        let report = self.reporter();
        // keep one preview per terminal even across session switches. the
        // generation-tagged reporter discards output for a detached session.
        let in_flight = std::sync::Arc::new(());
        self.plan_preview = std::sync::Arc::downgrade(&in_flight);
        if let Err(error) = std::thread::Builder::new()
            .name("ev-plan-preview".into())
            .spawn(move || {
                let update = match client.file_working(&id, &path) {
                    Ok(working) => Update::PlanPreview(working.file),
                    Err(error) if error.code() == Some("not_found") => Update::Print(
                        "ev: no saved plan at this path yet. Ask the model to draft a plan.".into(),
                    ),
                    Err(error) => Update::Print(format!("ev: {error}")),
                };
                report(update);
                drop(in_flight);
            })
        {
            self.print(&format!("ev: could not load plan preview: {error}"))?;
        }
        Ok(())
    }

    fn loading_command(&mut self, text: &str, words: &[&str]) -> Result<()> {
        let pending = match words {
            ["/help", ..] | ["/quit" | "/exit"] => return self.command(text),
            ["/status"] => "full session status",
            ["/queue"] | ["/queue", "--all"] => "input queue",
            _ => return self.print("ev: waiting for session replay; draft kept"),
        };
        let phase = if self.reconnect == Reconnect::Disconnected {
            "disconnected"
        } else {
            "replaying"
        };
        self.print(&format!("ev: {phase}; {pending} pending; draft kept"))
    }

    pub(super) fn send_line(&mut self, text: String, mode: &str) -> Result<()> {
        if self.transition {
            return self
                .print("ev: changing sessions; your draft is kept until the target is confirmed");
        }
        // only a slash in the first column opens a command; preserve literal
        // input even when an observer would otherwise run a local command.
        let slash = text.starts_with('/');
        let words = if slash {
            text.split_whitespace().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if words.as_slice() != ["/plan", "implement", "forget"] {
            self.implementation_forget_confirm = false;
        }
        // A local read must not retry a pending decision or claim control.
        if words.first() == Some(&"/output") {
            return self.show_output(&text);
        }
        if !self.live {
            return self.loading_command(&text, &words);
        }
        if matches!(words.as_slice(), ["/goal"] | ["/plan", "show"]) {
            return self.command(&text);
        }
        let local_command = matches!(
            words.as_slice(),
            ["/model" | "/provider" | "/effort" | "/quit" | "/exit" | "/queue"]
                | ["/status" | "/help" | "/skills", ..]
                | ["/queue", "--all"]
        ) || !self.passive && words.first() == Some(&"/queue");
        let observing = !self.controls();
        // At a retry prompt the saved choice owns Enter, even when the
        // user has since typed a different answer or a slash command.
        if !observing
            && !self.attention_waiting()
            && let Some(approval) = &self.approval
        {
            if self.deciding.as_ref() == Some(&approval.id) {
                return Ok(());
            }
            if let Some(choice) = self.approval_retry().cloned() {
                return self.send_decision(choice, false);
            }
        }
        // an observer answers no prompt. what only reads waits for an approval,
        // which takes every line but /fork. at a question, a leading space says
        // the line is its reply.
        let replying = !observing && self.question.is_some() && !slash;
        let held = replying || !observing && self.approval.is_some();
        let reads = local_command
            || matches!(
                words.as_slice(),
                ["/resume"] | ["/files" | "/edits", ..] | ["/voice", "status"]
            )
            || matches!(words.as_slice(), ["/resume", flag, ..] if flag.starts_with("--"));
        if observing
            && matches!(words.as_slice(), ["/goal", "pause" | "resume" | "clear"])
            && (self.current_goal().is_none() || self.goal_target_changed())
        {
            return self.change_goal(&text);
        }
        if self.passive {
            if reads || matches!(words.as_slice(), ["/resume", _]) {
                return self.command(&text);
            }
            return self.refuse_passive_action();
        }
        if observing && words.first() == Some(&"/goal") {
            if mode != "steer" {
                return self.print("ev: press Enter to review the goal change; draft kept");
            }
            return self.change_goal(&text);
        }
        // these claim only where they go, which leaves the driver in control here.
        let leaves = observing && matches!(words.as_slice(), ["/new"] | ["/resume", ..]);
        if words.first() == Some(&"/fork") && !replying || reads && !held || leaves {
            return self.command(&text);
        }
        if observing {
            if text.trim().is_empty() && !self.has_images() {
                return self.print(super::OBSERVING);
            }
            let guard = match self.input_guard(None) {
                Ok(guard) => guard,
                Err(error) => return self.print(&format!("ev: {error}; draft kept")),
            };
            let fence = self.setup_fence();
            self.action(Lane::Urgent, move |client, id| {
                fence.check()?;
                claim(&client, &id, &guard)?;
                Ok(None)
            });
            return self.print("ev: taking control; press Enter again to send the draft");
        }
        if self.attention_waiting() {
            return self.print("ev: waiting for the session connection; draft kept");
        }
        if let Some(approval) = self.approval.as_ref().map(|approval| approval.id.clone()) {
            return self.decide_line(approval, &text);
        }
        if let Some(question) = self.question.clone() {
            return self.answer_line(&question, text);
        }
        if slash && !text.starts_with("//") {
            self.command(&text)
        } else {
            self.send_message_line(text, mode)
        }
    }

    fn send_message_line(&mut self, text: String, mode: &str) -> Result<()> {
        if self.planning_waiting && mode == "steer" {
            if self.has_images() {
                return self
                    .print("ev: wait for Plan mode to confirm before sending images; draft kept");
            }
            self.planning_send = Some(text);
            return self.print("ev: will queue this draft after Plan mode is confirmed");
        }
        self.planning_send = None;
        if self.planning_unconfirmed && mode == "steer" {
            return self
                .print("ev: Plan mode is not confirmed; draft kept. Tab explicitly queues it");
        }
        if self.planning_receipt.is_some() || self.state.planning_pending.is_some() {
            let selected = self
                .planning_receipt
                .as_ref()
                .map_or_else(|| self.state.planning_selected(), |(_, selected)| *selected);
            let lineage = self.lineage.clone().filter(|lineage| {
                self.planning_receipt
                    .as_ref()
                    .is_none_or(|(receipt, _)| receipt.lineage.as_ref() == Some(lineage))
            });
            let Some(lineage) = lineage else {
                return self.print("ev: Plan selection is not confirmed; draft kept");
            };
            return self.submit(
                &text,
                Delivery::PlanQueue {
                    lineage,
                    expected_planning: selected,
                },
            );
        }
        let delivery = if mode == "steer" && !self.turn.is_empty() {
            Delivery::Steer
        } else {
            Delivery::Queue
        };
        self.submit(&text, delivery)
    }

    /// Takes `text` as the decision on the pending approval.
    fn decide_line(&mut self, approval: String, text: &str) -> Result<()> {
        let Some(approved) = replies::approval(text) else {
            return self.print("ev: answer approval with y or n; your draft is kept");
        };
        self.send_decision(
            Decision {
                approval,
                approved,
                ..Decision::default()
            },
            true,
        )
    }

    pub(super) fn approval_retry(&self) -> Option<&Decision> {
        let approval = self.approval.as_ref()?;
        self.retry_decision
            .as_ref()
            .filter(|retry| retry.approval == approval.id)
    }

    pub(super) fn send_decision(&mut self, decision: Decision, typed: bool) -> Result<()> {
        if self.deciding.as_ref() == Some(&decision.approval) {
            return Ok(());
        }
        let target = decision.approval.clone();
        let failure = Failure::Decision(decision.clone());
        match self.schedule(Lane::Urgent, failure, move |client, id| {
            no_session(client.decide(&id, &decision))
        }) {
            Ok(()) => {
                self.deciding = Some(target);
                self.retry_decision = None;
                // a quick refusal can return to this approval before the next paint.
                self.decision_attempt += 1;
                if typed {
                    self.draft.clear();
                }
            }
            Err(_) => self.print("ev: control queue is full; decision kept")?,
        }
        Ok(())
    }

    /// Takes `text` as the reply to the pending question's next part, and
    /// sends the answer once every part has one.
    fn answer_line(&mut self, question: &Question, text: String) -> Result<()> {
        let Some(query) = question.questions.get(self.replies.len()) else {
            return self.print("ev: waiting for the answer acknowledgement; draft kept");
        };
        let reply = match replies::parse(query, &text) {
            Ok(reply) => reply,
            Err(error) => return self.print(&format!("ev: {error}; your draft is kept")),
        };
        let id = question.id.clone();
        let count = question.questions.len();
        self.replies.push(reply);
        self.draft.clear();
        self.remember(&text);
        if self.replies.len() < count {
            return self.print_question();
        }
        let answer = std::sync::Arc::new(Answer {
            question: id,
            answers: self.replies.clone(),
            ..Answer::default()
        });
        self.pending_reply = Some(PendingReply {
            answer: answer.clone(),
            draft: Some(text),
        });
        if let Err(failure) = self.schedule(
            Lane::Urgent,
            Failure::Reply(answer.clone()),
            move |client, id| no_session(client.answer(&id, &answer)),
        ) {
            self.queue_full("control queue is full; reply kept", failure)?;
        }
        Ok(())
    }

    pub(super) fn session_status(&self) -> String {
        let freshness = match self.reconnect {
            Reconnect::Disconnected => "ev: last known status (disconnected); draft kept\n",
            Reconnect::Replaying => "ev: last known status (replaying); draft kept\n",
            Reconnect::None => "",
        };
        let settings = &self.state.session.settings;
        let usage = &self.state.usage;
        let place = super::place(&self.session);
        let session = single_line(&self.session.id);
        let remote = displayed(self.args.get("remote"), "local");
        let place = single_line(&place);
        let model = format!("{} / {}", provider(settings), model(settings));
        let effort = effort(settings);
        let access = displayed(&settings.permissions, "not reported");
        let mut tokens = format!(
            "{} input  ·  {} output",
            token_count(usage.input_tokens),
            token_count(usage.output_tokens)
        );
        // ended turns aggregate calls, including providers that omit cache
        // counts. a zero here cannot distinguish a miss from an unknown.
        let mut separator = "\n  ";
        for (count, label) in [
            (usage.cached_input_tokens, "cached input"),
            (usage.cache_write_tokens, "written to cache"),
        ] {
            if count > 0 {
                let _ = write!(tokens, "{separator}{} {label}", token_count(count));
                separator = "  ·  ";
            }
        }
        if self.columns() < 56 {
            return format!(
                "{freshness}Session  {remote}\n  {session}\nPlace\n  {place}\nModel\n  {model}\n  effort {effort}\nAccess   {access}\nReported tokens (ended turns)\n  {tokens}"
            );
        }
        format!(
            "{freshness}Session  {session}  ·  {remote}\nPlace    {place}\nModel    {model}  ·  effort {effort}\nAccess   {access}\nReported tokens (ended turns)  {tokens}"
        )
    }

    /// Shows or changes a setting. False when the line fits neither, so the
    /// draft keeps it.
    fn configure(&mut self, words: &[&str]) -> Result<bool> {
        let settings = &self.state.session.settings;
        let mut change = match words {
            [command @ ("/model" | "/effort" | "/provider")] => {
                let value = match *command {
                    "/model" => model(settings),
                    "/effort" => effort(settings),
                    _ => provider(settings),
                };
                self.print(&format!("ev: {}: {value}", &command[1..]))?;
                return Ok(true);
            }
            ["/model", model] => command::Configure {
                model: (*model).to_owned(),
                ..command::Configure::default()
            },
            ["/effort", effort] => command::Configure {
                effort: (*effort).to_owned(),
                ..command::Configure::default()
            },
            ["/provider", provider] | ["/provider", provider, _] => command::Configure {
                provider: (*provider).to_owned(),
                model: words.get(2).copied().unwrap_or_default().to_owned(),
                ..command::Configure::default()
            },
            _ => {
                self.print(&invalid_command(words[0]))?;
                return Ok(false);
            }
        };
        change.expected_incarnation = match self.input_guard(None) {
            Ok(guard) => Some(guard),
            Err(error) => {
                self.print(&format!("ev: {error}; draft kept"))?;
                return Ok(false);
            }
        };
        // the stream can stay behind indefinitely. Bound the accepted notices
        // as well as requests in the worker and its reply queue.
        if self.settings_notices.len() >= 32 {
            self.print("ev: settings updates are pending; wait for session events; draft kept")?;
            return Ok(false);
        }
        let selected = (!change.provider.is_empty()).then(|| change.provider.clone());
        let provider = self
            .sent_provider
            .clone()
            .unwrap_or_else(|| settings.provider.clone());
        let history = self.settings_history;
        let report = self.reporter();
        let fence = self.setup_fence();
        if self
            .schedule(Lane::Normal, Failure::Report, move |client, id| {
                fence.check()?;
                let receipt = client.command(&id, &Command::Configure(change.clone()))?;
                // a server that cannot list its catalog has still made the change.
                let models = client.models().unwrap_or_default();
                report(Update::SettingsAccepted {
                    history,
                    notice: SettingsNotice {
                        seq: receipt.seq,
                        applies: settled(&change, &models, &provider),
                        change,
                    },
                });
                Ok(None)
            })
            .is_err()
        {
            self.print("ev: request queue is full; wait for pending work; draft kept")?;
            return Ok(false);
        }
        if let Some(selected) = selected {
            self.sent_provider = Some(selected);
        }
        Ok(true)
    }

    fn voice(&self, action: &str) {
        if action == "start" && self.voice.here(&self.session.id)
            || action == "status" && self.voice_following
        {
            let _ = self.print(&format!(
                "ev: {}",
                self.voice.status(&self.session.id, self.passive)
            ));
            return;
        }
        let app = self.app.clone();
        let machine = self.args.get("remote").to_owned();
        let session = self.session.id.clone();
        let action = action.to_owned();
        let report = self.reporter();
        let passive = self.passive;
        self.action(Lane::Normal, move |_, _| {
            let local = app.local_while_attached(passive)?;
            let state: ev_client::VoiceState = match action.as_str() {
                "status" => {
                    serde_json::from_value(local.request_json("GET", "/v1/voice", None)?)?
                }
                "off" | "stop" => local.voice_action(&ev_client::VoiceAction::Stop)?,
                "mute" => local.voice_action(&ev_client::VoiceAction::Mute)?,
                "unmute" => local.voice_action(&ev_client::VoiceAction::Unmute)?,
                "start" => {
                    local.voice_action(&ev_client::VoiceAction::Start { machine, session })?
                }
                other => {
                    return Err(Error::Usage(format!("unknown voice action {other:?}")));
                }
            };
            report(Update::Voice(Box::new(ev_client::VoiceSignal::Frame(
                ev_client::VoiceFrame::State(state),
            ))));
            report(Update::WatchVoice(local));
            Ok(None)
        });
    }

    pub(super) fn current_goal(&self) -> Option<&ev_protocol::Goal> {
        self.state
            .goal
            .as_ref()
            .filter(|g| g.status != ev_protocol::GOAL_CLEARED)
    }

    pub(super) fn goal_status(&self) -> String {
        let mut report = if self.reconnect == Reconnect::None {
            String::new()
        } else {
            String::from("ev: last known goal\n")
        };
        let Some(goal) = self.current_goal() else {
            report.push_str("No goal set. Use /goal OBJECTIVE to start one.");
            return report;
        };
        let _ = write!(
            report,
            "Goal  {}\nObjective",
            goal_status_label(&goal.status)
        );
        goal_field(&mut report, &goal.objective);
        report.push_str("\nTokens  ");
        report.push_str(&token_count(goal.tokens_used));
        if let Some(budget) = goal.token_budget {
            let _ = write!(report, " / {}", token_count(budget));
        } else {
            report.push_str(" used");
        }
        if !goal.reason.is_empty() {
            report.push_str("\nReason");
            goal_field(&mut report, &goal.reason);
        }
        if !goal.milestone.is_empty() {
            let _ = write!(report, "\nLatest milestone ({})", goal.milestones);
            goal_field(&mut report, &goal.milestone);
        }
        if self.controls()
            && self.reconnect == Reconnect::None
            && matches!(
                goal.status.as_str(),
                ev_protocol::GOAL_PAUSED
                    | ev_protocol::GOAL_BLOCKED
                    | ev_protocol::GOAL_BUDGET_LIMITED
            )
        {
            let next = if goal.token_budget.is_some_and(|cap| goal.tokens_used >= cap) {
                "Raise the cap with /goal budget TOKENS, then /goal resume"
            } else {
                "/goal resume"
            };
            let _ = write!(report, "\nNext  {next}");
        }
        report
    }

    fn goal_target(&self, expect: ExpectGoal) -> Arc<GoalTarget> {
        Arc::new(GoalTarget {
            generation: self.generation,
            expect,
        })
    }

    fn prefill_goal(&mut self, text: &str, target: ExpectGoal, hint: &str) -> Result<()> {
        self.recover_draft(text);
        self.draft.goal_target = Some(self.goal_target(target));
        self.print(hint)
    }

    fn goal_target_changed(&self) -> bool {
        self.draft.goal_target.as_ref().is_some_and(|target| {
            target.generation != self.generation || !target.expect.matches(self.current_goal())
        })
    }

    fn change_goal(&mut self, text: &str) -> Result<()> {
        let arguments = text["/goal".len()..].trim();
        if self.goal_target_changed() {
            self.goal_confirmation = None;
            return self.print("ev: the goal changed while you were editing; draft kept. Check /goal before retrying.");
        }
        let goal = self.current_goal();
        if arguments == "edit" {
            if let Some(goal) = goal {
                return self.prefill_goal(
                    &format!("/goal edit {}", goal.objective),
                    goal.into(),
                    "ev: edit the objective and press Enter to save",
                );
            }
            return self.print("ev: no goal to edit. Use /goal OBJECTIVE to start one.");
        }
        let mut parts = arguments.splitn(2, char::is_whitespace);
        let replace = parts.next() == Some("replace");
        let body = if replace {
            let Some(body) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                return self.print("ev: usage: /goal replace OBJECTIVE; draft kept");
            };
            body
        } else {
            arguments
        };
        let mut command = match goal_command(body) {
            Ok(command) => command,
            Err(usage) => return self.print(&format!("ev: {usage}. Draft kept.")),
        };
        let sets_goal = matches!(command, Command::GoalSet(_));
        if replace && !sets_goal {
            return self.print("ev: /goal replace needs a new objective; use /goal replace -- OBJECTIVE for literal text");
        }
        if sets_goal
            && !replace
            && let Some(goal) = goal
            && !matches!(
                goal.status.as_str(),
                ev_protocol::GOAL_COMPLETED | ev_protocol::GOAL_VERIFIED
            )
        {
            return self.prefill_goal(
                &format!("/goal replace {arguments}"),
                goal.into(),
                "ev: replace the unfinished goal? Enter confirms · Ctrl-C cancels",
            );
        }
        let target = match (&self.draft.goal_target, goal) {
            (Some(target), _) => Arc::clone(target),
            (_, Some(goal)) => self.goal_target(goal.into()),
            _ if sets_goal && !replace || matches!(command, Command::GoalClear(_)) => {
                self.goal_target(ExpectGoal::Absent {})
            }
            _ => {
                return self
                    .print("ev: no goal to change; draft kept. Use /goal OBJECTIVE to start one.");
            }
        };
        let entry = Entry {
            text: text.to_owned(),
            goal_target: Some(target),
        };
        if matches!(command, Command::GoalClear(_)) && goal.is_none() {
            self.print("ev: no goal to clear")?;
        } else if let Command::GoalEdit(edit) = &command
            && !edit.objective.is_empty()
            && goal.is_some_and(|g| g.objective == edit.objective)
        {
            self.print("ev: goal unchanged")?;
        } else {
            let take_control = !self.controls();
            if take_control && self.goal_confirmation.take().as_ref() != Some(&entry) {
                self.draft.goal_target.clone_from(&entry.goal_target);
                self.goal_confirmation = Some(entry);
                self.painted_prompt.draft_changed();
                return self.print("ev: press Enter again to take control and change the goal");
            }
            if let Err(error) = self.guard_goal_command(&mut command, &entry, take_control) {
                return self.print(&format!("ev: {error}. Goal not changed; draft kept"));
            }
            let fence = self.setup_fence();
            if self
                .schedule(
                    Lane::Normal,
                    Failure::Goal(entry.clone()),
                    move |client, id| {
                        fence.check()?;
                        no_session(client.command(&id, &command))
                    },
                )
                .is_err()
            {
                self.draft.goal_target = entry.goal_target;
                return self.print("ev: request queue is full; draft kept");
            }
        }
        self.draft.clear();
        self.remember_entry(entry);
        Ok(())
    }

    fn guard_goal_command(
        &self,
        command: &mut Command,
        entry: &Entry,
        take_control: bool,
    ) -> Result<()> {
        let expect = entry
            .goal_target
            .as_ref()
            .map(|target| target.expect.clone());
        let incarnation = Some(self.input_guard(None)?);
        match command {
            Command::GoalSet(set) => {
                set.expect = expect;
                set.expected_incarnation = incarnation;
                set.take_control = take_control;
            }
            Command::GoalEdit(edit) => {
                edit.expect = expect;
                edit.expected_incarnation = incarnation;
                edit.take_control = take_control;
            }
            Command::GoalPause(guard) | Command::GoalResume(guard) | Command::GoalClear(guard) => {
                guard.expected_incarnation = incarnation;
                guard.expect = expect;
                guard.take_control = take_control;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn navigate(
        &mut self,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) -> Result<()> {
        let passive = self.passive;
        let fence = self.setup_fence();
        match self.schedule(Lane::Normal, Failure::Transition, move |client, id| {
            fence.check()?;
            let session = action(client.clone(), id)?;
            if !passive && let Some(session) = &session {
                fence.check()?;
                claim(&client, &session.id, session_incarnation(session)?)?;
            }
            Ok(session)
        }) {
            Ok(()) => {
                self.transition = true;
                Ok(())
            }
            Err(failure) => self.queue_full("request queue is full; session unchanged", failure),
        }
    }

    fn fork(&mut self, text: &str) -> Result<()> {
        if self.last_message == 0 {
            return self.print("ev: wait for a recorded message before creating a fork");
        }
        let seq = self.last_message;
        let text = text.trim_start_matches("/fork").trim().to_owned();
        let source_incarnation = match self.input_guard(None) {
            Ok(guard) => guard,
            Err(error) => return self.print(&format!("ev: {error}. Fork not started")),
        };
        let attempt = if let Some(attempt) = &self.fork_attempt {
            if attempt.source != self.session.id || attempt.prompt != text {
                return self.print(&format!(
                    "ev: unresolved fork {}: retry /fork with its original prompt from session {}",
                    attempt.target, attempt.source
                ));
            }
            attempt.clone()
        } else {
            ForkAttempt {
                source: self.session.id.clone(),
                source_incarnation,
                target: ev_client::new_input_id(),
                seq,
                prompt: text,
                guard: std::sync::Arc::default(),
                uncertain: std::sync::Arc::default(),
            }
        };
        let fence = self.setup_fence();
        self.fork_attempt = Some(attempt.clone());
        self.transition = true;
        let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = refused.clone();
        if self
            .schedule(Lane::Normal, Failure::Fork(refused), move |client, _| {
                fence.check()?;
                let fork = client
                    .fork_guarded(
                        &attempt.source,
                        &attempt.target,
                        attempt.seq,
                        &attempt.source_incarnation,
                    )
                    .inspect_err(|error| {
                        if matches!(error.write_refusal_code(), Some("invalid" | "not_found" | "forbidden"))
                            && !attempt.uncertain.load(std::sync::atomic::Ordering::Acquire)
                        {
                            flag.store(true, std::sync::atomic::Ordering::Release);
                        } else {
                            attempt
                                .uncertain
                                .store(true, std::sync::atomic::Ordering::Release);
                        }
                    })?;
                if attempt.uncertain.load(std::sync::atomic::Ordering::Acquire)
                    && attempt.guard.get().is_none()
                {
                    return Err(Error::Message(format!(
                        "fork creation is unconfirmed; review it explicitly with /resume {} before sending the prompt",
                        attempt.target
                    )));
                }
                let incarnation = session_incarnation(&fork).inspect_err(|_| {
                    attempt
                        .uncertain
                        .store(true, std::sync::atomic::Ordering::Release);
                })?;
                let saved = attempt.guard.get_or_init(|| incarnation.to_owned());
                if saved != incarnation {
                    return Err(Error::Message(
                        "fork incarnation changed; input not sent".into(),
                    ));
                }
                fence.check()?;
                claim(&client, &fork.id, saved)?;
                Ok(Some(fork))
            })
            .is_err()
        {
            self.transition = false;
            self.print("ev: request queue is full; fork identity retained for retry")?;
        }
        Ok(())
    }

    fn report(&self, text: &str) -> Result<()> {
        self.print_block(&super::feed::Block::new(
            super::feed::Kind::Report,
            text.to_owned(),
        ))
    }

    fn new_session(&mut self) -> Result<()> {
        if let Err(error) = self.input_guard(None) {
            return self.print(&format!("ev: {error}. Session not started"));
        }
        let settings = &self.state.session.settings;
        let request = Create {
            id: ev_client::new_input_id(),
            cwd: self.session.cwd.clone(),
            env: self.app.environment(&self.client),
            provider: settings.provider.clone(),
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            permissions: settings.permissions.clone(),
            ..Create::default()
        };
        self.navigate(move |client, _| Ok(Some(client.create(&request)?)))
    }

    fn resume_session(&mut self, prefix: &str) -> Result<()> {
        let app = self.app.clone();
        let args = self.args.clone();
        let prefix = prefix.to_owned();
        let report = self.reporter();
        let fence = self.setup_fence();
        self.navigate(move |_, _| {
            let (client, session, machine) = app.locate_reusing_server(&args, &prefix)?;
            if !args.flag("observe") {
                require_session_inputs(&client)?;
                fence.check()?;
                claim(&client, &session.id, session_incarnation(&session)?)?;
            }
            report(Update::Located(Box::new((client, session, machine))));
            Ok(None)
        })
    }

    fn archive_current_session(&mut self) -> Result<()> {
        let report = self.reporter();
        let close = ev_client::Close {
            expected_incarnation: Some(self.input_guard(None)?),
            discard_owned_volume: self.session.volume.is_some(),
            ..Default::default()
        };
        self.navigate(move |client, id| {
            client.close(&id, &close)?;
            report(Update::Closed);
            Ok(None)
        })
    }

    fn command(&mut self, text: &str) -> Result<()> {
        let words = text.split_whitespace().collect::<Vec<_>>();
        match words.as_slice() {
            ["/help"] if self.passive => self.report(
                "Observing this session.\n/status   /goal   /plan show   /queue   /skills   /edits   /output\n/files TEXT   /model   /provider   /effort   /resume [ID]   /voice status\n/help COMMAND describes a command. Ctrl-D on an empty draft detaches."
            )?,
            ["/help", topics @ ..] => match help(topics, self.columns()) {
                Ok(text) => self.report(&text)?,
                Err(reason) => return self.print(&reason),
            },
            ["/steer", _, ..] => return self.steer(text),
            ["/steer"] if !self.draft.attachments.is_empty() => return self.steer(text),
            ["/skills", ..] => self.report(&super::skills::report(
                &self.state.session.skills,
                text["/skills".len()..].trim(),
                usize::from(self.columns()),
            ))?,
            ["/files", _, ..] => return self.search_files(text),
            ["/edits", ..] if let Some(path) = text.strip_prefix("/edits --file ") => {
                return self.show_edit(text, path, false);
            }
            ["/edits", ..] if let Some(path) = text.strip_prefix("/edits --all --file ") => {
                return self.show_edit(text, path, true);
            }
            ["/edits"] | ["/edits", "--all"] => return self.list_edits(text, words.len() == 2),
            ["/queue", "edit"] => return self.edit_queue(None),
            ["/queue", "edit", id] => return self.edit_queue(Some(id)),
            ["/queue"] | ["/queue", "--all"] => return self.show_queue(text, words.len() == 2),
            ["/status"] => {
                self.report(&self.session_status())?;
                if self.reconnect != Reconnect::None {
                    return Ok(());
                }
            }
            ["/quit" | "/exit"] => self.done = true,
            ["/close"] => self.archive_current_session()?,
            ["/new"] => {
                self.new_session()?;
                if !self.transition {
                    return Ok(());
                }
            }
            ["/resume"] | ["/resume", "--all"] => self.list_sessions(words.len() == 2, None),
            ["/resume", flag, ..] if flag.starts_with("--") => {
                match resume_search(text, &words[1..]) {
                    Ok(phrase) => self.list_sessions(*flag == "--all", Some(phrase.to_owned())),
                    Err(reason) => return self.print(&reason),
                }
            }
            ["/resume", prefix] => self.resume_session(prefix)?,
            ["/model" | "/effort" | "/provider", ..] => {
                if !self.configure(&words)? {
                    return Ok(());
                }
            }
            ["/plan", "implement", "forget"] => {
                self.forget_implementation()?;
            }
            ["/plan", "show"] if self.reconnect != Reconnect::None => return self.show_plan(),
            ["/plan", "show"] => self.show_plan()?,
            ["/plan", "implement"] | ["/plan", "implement", "goal"] => {
                self.implement_plan()?;
            }
            ["/plan"] | ["/plan", "on" | "off"] => {
                if !self.select_planning(&words)? {
                    return Ok(());
                }
            }
            ["/fork", "--forget"] => {
                if self.fork_attempt.take().is_some() {
                    self.print("ev: fork retry forgotten; the earlier fork may still exist")?;
                } else {
                    self.print("ev: no unresolved fork")?;
                }
            }
            ["/fork", ..] => {
                self.fork(text)?;
                // only a scheduled fork stands in for the draft.
                if !self.transition {
                    return Ok(());
                }
            }
            ["/goal"] => self.report(&self.goal_status())?,
            ["/goal", ..] => return self.change_goal(text),
            ["/compact"] => match self.input_guard(None) {
                Ok(guard) => self.compact(guard),
                Err(error) => return self.print(&format!("ev: {error}; draft kept")),
            },
            ["/voice"] | ["/voice", "status" | "mute" | "unmute" | "off" | "stop"] => {
                self.voice(words.get(1).copied().unwrap_or("start"));
            }
            _ => return self.print(&invalid_command(words.first().copied().unwrap_or(""))),
        }
        self.draft.clear();
        self.remember(text);
        Ok(())
    }

    fn steer(&mut self, text: &str) -> Result<()> {
        if self.turn.is_empty() {
            return self.print("ev: no model turn to steer; draft kept");
        }
        if self.queue_message(text["/steer".len()..].trim_start(), Delivery::Steer)? {
            self.draft.clear();
            self.remember(text);
        }
        Ok(())
    }

    fn select_planning(&mut self, words: &[&str]) -> Result<bool> {
        if self.planning_waiting || (words.len() == 1 && self.planning_receipt.is_some()) {
            self.print("ev: wait for the selected Plan mode in the feed, or use /plan on or /plan off; draft kept")?;
            return Ok(false);
        }
        let enabled = words
            .get(1)
            .map_or(!self.state.planning_selected(), |word| *word == "on");
        let guard = match self.input_guard(None) {
            Ok(guard) => guard,
            Err(error) => {
                self.print(&format!("ev: {error}; draft kept"))?;
                return Ok(false);
            }
        };
        let fence = self.setup_fence();
        let report = self.reporter();
        self.planning_waiting = true;
        if let Err(failure) = self.schedule(Lane::Normal, Failure::Planning, move |client, id| {
            fence.check()?;
            let receipt = client.command(
                &id,
                &command::Command::Planning(command::Planning {
                    enabled,
                    expected_incarnation: Some(guard),
                }),
            )?;
            report(Update::PlanningAccepted(receipt, enabled));
            Ok(None)
        }) {
            self.planning_waiting = false;
            self.queue_full("request queue is full; draft kept", failure)?;
            return Ok(false);
        }
        self.planning_receipt = None;
        self.planning_send = None;
        Ok(true)
    }

    /// Asks the session to compact its conversation once. The request
    /// waits behind a running turn; its refusal is printed.
    fn compact(&self, guard: String) {
        let input = Input {
            id: ev_client::new_input_id(),
            mode: ev_protocol::QUEUE.into(),
            compact: true,
            ..Input::default()
        };
        let fence = self.setup_fence();
        self.action(Lane::Normal, move |client, id| {
            fence.check()?;
            submit_input(&client, &id, &input, &guard, None)
        });
    }

    /// Reports a request refused by a full queue, keeping what it carried.
    fn queue_full(&mut self, message: &str, failure: Failure) -> Result<()> {
        self.failed(&Error::Message(message.into()), failure)
    }

    /// Sends a request's worker's updates to this session's display.
    pub(super) fn reporter(&self) -> impl Fn(Update) + Send + use<> {
        let sender = self.sender.clone();
        let generation = self.generation;
        move |update| {
            let _ = sender.send(Envelope { generation, update });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_unique_missing_command_name_has_a_completion() {
        let names: Vec<_> = entries().map(|(syntax, _)| name(syntax)).collect();
        for command in &names {
            for end in 1..=command.len() {
                let prefix = &command[..end];
                let matches: Vec<_> = names
                    .iter()
                    .copied()
                    .filter(|n| n.starts_with(prefix))
                    .collect();
                let target = match matches.as_slice() {
                    [one] if prefix.len() > 1 && *one != prefix => Some(*one),
                    _ => None,
                };
                assert_eq!(hint(prefix, true, 80).1, target, "{prefix}");
                assert_eq!(hint(prefix, false, 80).1, None);
            }
        }
        for draft in [
            " /clo",
            "/clo ",
            "/resu arg",
            "/resu\n",
            "/resu\t",
            "/unknown",
        ] {
            assert_eq!(hint(draft, true, 80).1, None, "{draft:?}");
        }
    }

    #[test]
    fn each_command_can_explain_itself_in_an_eighty_column_pane() {
        use unicode_width::UnicodeWidthStr as _;
        for (syntax, description) in entries() {
            let (hint, completion) = hint(name(syntax), true, 80);
            assert!(hint.width() <= 77 && hint.contains("  ·  "), "{hint}");
            assert!(description.starts_with(hint.split_once("  ·  ").unwrap().1));
            assert!(completion.is_none());
        }
    }

    #[test]
    fn command_index_fits_a_split_pane_and_every_topic_has_help() {
        use unicode_width::UnicodeWidthStr as _;
        for columns in 36..=44 {
            for line in help_index(columns).lines() {
                assert!(
                    line.width() + 3 <= usize::from(columns),
                    "{columns}: {line}"
                );
            }
        }
        let index = help_index(80);
        for cue in [
            "Esc interrupts",
            "Esc denies",
            "Esc cancels",
            "leading space",
        ] {
            assert!(index.contains(cue), "{cue}");
        }
        for (syntax, description) in entries() {
            let command = name(syntax);
            assert!(index.split_whitespace().any(|word| word == command));
            assert_eq!(usage(command), Some(syntax));
            assert_ne!(description, "");
        }
        assert_eq!(usage("close"), None);
    }

    #[test]
    fn the_catalog_warning_names_a_few_and_counts_the_rest() {
        let models = ev_client::Models {
            models: (0..400).map(|n| format!("model-{n}")).collect(),
            ..Default::default()
        };
        let change = command::Configure {
            model: "typo".into(),
            ..command::Configure::default()
        };
        let warning = settled(&change, &models, "");
        assert!(warning.contains("model-7 and 392 more"), "{warning}");
        assert!(!warning.contains("model-8"), "{warning}");
    }
    #[test]
    fn goal_edits_preserve_the_objective_or_budget_that_was_not_supplied() {
        let Command::GoalEdit(edit) = goal_command("edit  First line\nSecond line").unwrap() else {
            panic!("expected an edit");
        };
        assert_eq!(edit.objective, "First line\nSecond line");
        assert_eq!(edit.token_budget, None);
        for (arg, expected) in [("5000", 5000), ("off", 0)] {
            let Command::GoalEdit(edit) = goal_command(&format!("budget {arg}")).unwrap() else {
                panic!("expected a budget edit");
            };
            assert_eq!(edit.objective, "");
            assert_eq!(edit.token_budget, Some(expected));
        }
        for invalid in ["edit", "budget", "budget -1", "budget 42 extra", "--"] {
            assert!(goal_command(invalid).is_err(), "{invalid}");
        }
        let Command::GoalSet(set) = goal_command("-- edit the report").unwrap() else {
            panic!("expected a new goal");
        };
        assert_eq!(set.objective, "edit the report");
        let Command::GoalSet(set) = goal_command("--budget 5000  Check\nthen report").unwrap()
        else {
            panic!("expected a new goal");
        };
        assert_eq!(set.token_budget, Some(5000));
        assert_eq!(set.objective, "Check\nthen report");
        assert!(goal_command("--budget 0 Check").is_err());
        assert!(goal_command("--budget 5000").is_err());
    }
}
