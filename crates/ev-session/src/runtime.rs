use crate::journal::AppendClass;
use crate::timing;
mod calls;
mod codemode;
mod compaction;
mod hosted;
mod human_shell;
mod model_loop;
mod request;
mod summary;
mod thinking;
pub(crate) use calls::tool_message;
#[cfg(all(test, feature = "perf"))]
pub(crate) use compaction::estimate;

use crate::{
    Arc, AtomicBool, Duration, Inner, Input, Ordering, PathBuf, Result, Session, SessionError,
    Settings, Value, frame, json, lock, new_id, text,
};
use ev_protocol::authority::ReplayTarget;
use ev_protocol::model::{Message, ToolCall, ToolSpec, Usage};
use ev_provider::{Progress, Request};
use model_loop::Failure;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    thread,
};

impl Session {
    pub(crate) fn start_turn(self: &Arc<Self>) {
        self.start_turn_locked(&mut lock(&self.inner));
    }

    /// A partial durable shell receipt is never delivered to a model, nor
    /// assumed safe to start again after a failed opening.
    fn discard_unstarted_shells(&self, owner: &mut Inner) -> Result<()> {
        while let Some(input) = owner
            .state
            .queue()
            .first()
            .filter(|input| input.from == ev_protocol::INPUT_FROM_HUMAN_SHELL)
        {
            let discard = json!({"input":input.id,"reason":ev_protocol::HUMAN_SHELL_UNSTARTED});
            self.append(
                owner,
                "discard",
                "discard",
                discard,
                AppendClass::Finalization,
            )?;
        }
        Ok(())
    }

    pub(crate) fn start_turn_locked(self: &Arc<Self>, owner: &mut Inner) {
        if owner.cancel.is_some()
            || owner.state.turn.is_some()
            || owner.ending()
            || owner.cascading
            || owner.saving
            // the authority would refuse the turn, and a refused opening
            // discards the queue.
            || owner.state.workspace_pending()
            || owner.needs_storage_repair()
            || (owner.state.queue().is_empty() && !Self::has_delegation_result(owner))
            || owner.state.view.compaction_paused.is_some()
        {
            return;
        }
        // an append that fails leaves the turn to the repair of storage.
        if self.discard_unstarted_shells(owner).is_err()
            || (owner.state.queue().is_empty() && !Self::has_delegation_result(owner))
        {
            return;
        }
        // A queue receipt can name the opening turn before the worker starts it.
        let id = owner
            .state
            .queue()
            .first()
            .filter(|input| input.mode == "queue" && !input.compact)
            .map_or_else(new_id, |input| input.id.clone());
        // the opening records share one write. A turn start changes none of
        // what the others carry: the voice context, the next queued input,
        // and finished delegations.
        let notice = owner.state.turn_notice();
        let mut start = json!({"id":id});
        if !notice.is_empty() {
            start["notice"] = json!(notice);
        }
        let start = ("turn.start", "turn_start", start);
        // a compaction request is retired, never delivered: its turn sends
        // the model nothing, so voice context and delegation results wait
        // for the next turn.
        if let Some(input) = owner.state.queue().first().filter(|input| input.compact) {
            let discard = (
                "discard",
                "discard",
                json!({"input":input.id,"reason":ev_protocol::COMPACT_REQUESTED}),
            );
            owner.compact_turn = true;
            return self.open_turn(owner, id, [start, discard]);
        }
        let voice_context = owner.state.voice_context();
        let voice = (!voice_context.is_empty()).then(|| {
            (
                "message",
                "message",
                json!({"role":"user","voice":true,"text":voice_context}),
            )
        });
        let queued = owner
            .state
            .queue()
            .first()
            .map(|input| ("message", "message", queued_message(input, &owner.state)));
        let delegations = Self::delegation_messages(owner);
        match (voice, queued) {
            (None, Some(input)) if delegations.is_empty() => {
                self.open_turn(owner, id, [start, input]);
            }
            (voice, queued) => {
                let mut opening = Vec::with_capacity(
                    1 + usize::from(voice.is_some())
                        + usize::from(queued.is_some())
                        + delegations.len(),
                );
                opening.push(start);
                opening.extend(voice);
                opening.extend(queued);
                opening.extend(
                    delegations
                        .into_iter()
                        .map(|message| ("message", "message", message)),
                );
                self.open_turn(owner, id, opening);
            }
        }
    }
    /// Append the opening records of turn `id` and run it.
    fn open_turn<'a>(
        self: &Arc<Self>,
        owner: &mut Inner,
        id: String,
        opening: impl IntoIterator<Item = (&'a str, &'a str, Value), IntoIter: ExactSizeIterator>,
    ) {
        if let Err(error) = self.append_group(owner, opening, AppendClass::Normal) {
            if owner.state.turn.as_deref() == Some(id.as_str()) {
                let _ = self.end_turn(owner, Usage::default(), Some(&error.to_string()), false);
            } else if owner.broken.is_none() {
                owner.compact_turn = false;
                let _ = self.discard_pending(owner, &format!("no turn could start: {error}"));
            }
            // an uncertain opening keeps `compact_turn` for the repair that
            // runs it.
            return;
        }
        self.run_turn(owner, id);
    }
    /// Whether `provider` names a connection that runs the Claude CLI.
    pub(crate) fn uses_claude(&self, provider: &str) -> bool {
        self.connection_adapter(provider).as_deref() == Some("claude")
    }
    /// The adapter of the connection `provider` selects, if it is known.
    pub(crate) fn connection_adapter(&self, provider: &str) -> Option<String> {
        let id = ev_protocol::providers::connection_id(provider);
        let connection = self.config.provider.store().connection(id);
        connection.ok().map(|connection| connection.adapter)
    }
    /// Start the worker of turn `id`, whose opening records are durable,
    /// under the owner's lock. The worker takes the lock once the caller
    /// releases it.
    pub(crate) fn run_turn(self: &Arc<Self>, owner: &mut Inner, id: String) {
        let settings: Settings =
            match serde_json::from_value(owner.state.session["settings"].clone()) {
                Ok(settings) => settings,
                Err(error) => {
                    let _ = self.end_turn(owner, Usage::default(), Some(&error.to_string()), false);
                    return;
                }
            };
        owner.named_turn_sources = None;
        owner.observed_goal = None;
        owner.turn_goal = owner
            .state
            .view
            .goal
            .as_ref()
            .filter(|g| g.status == "working" && !owner.compact_turn)
            .map(|g| g.id.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        owner.cancel = Some(cancel.clone());
        owner.interrupted = false;
        let session = self.clone();
        thread::Builder::new()
            .name("ev-turn".into())
            .spawn(move || {
                let clock = timing::install(session.timing.clone());
                let _completion = WorkerCompletion {
                    session: session.clone(),
                    cancel: cancel.clone(),
                };
                let outcome =
                    catch_unwind(AssertUnwindSafe(|| session.run_loop(&settings, &cancel)));
                let (usage, error) = match outcome {
                    Ok(result) => result,
                    Err(_) => (
                        crate::recorded_usage(&lock(&session.inner)),
                        Some("internal error: session runtime panicked".into()),
                    ),
                };
                let mut owner = lock(&session.inner);
                session.finish_worker_locked(&mut owner, &id, &cancel, usage, error.as_deref());
                let _ = session.after_turn(&mut owner);
                owner.named_turn_sources = None;
                owner.cancel = None;
                session.changed.notify_all();
                // start_turn returns early only while cancel is set, so
                // another thread can spawn the next turn thread once the
                // lock is free. Drop the clock before that, still under
                // the lock, so two threads never charge one session.
                drop(clock);
                // a failed handoff must not start queued work if an archive
                // repairs the journal after this worker releases the lock.
                if owner.broken.is_none() {
                    session.start_turn_locked(&mut owner);
                }
            })
            .expect("failed to spawn thread");
    }
    // a subscriber can submit /shell as soon as it receives turn.end.
    // where shells are allowed, keep ownership through cancellation cleanup.
    fn finish_worker_locked(
        &self,
        owner: &mut Inner,
        id: &str,
        cancel: &AtomicBool,
        mut usage: Usage,
        error: Option<&str>,
    ) {
        usage.add(std::mem::take(&mut owner.recovery_usage));
        if owner.broken.is_some() {
            owner.recovery_usage = usage;
        }
        if owner.state.turn.as_deref() == Some(id) && owner.broken.is_none() {
            let interrupted = cancel.load(Ordering::Acquire);
            let _ = self.end_turn(owner, usage, error, interrupted);
            if owner.broken.is_some() {
                owner.recovery_usage = usage;
            }
        }
        // a turn that another path ends must not inherit this worker's note.
        owner.missing_key = None;
        // the turn stays open without a worker until the journal is repaired:
        // say so, for nothing else will.
        if let Some(error) = &owner.broken
            && owner.state.turn.is_some()
        {
            let activity =
                format!("stopped: {error}; journal repair is required before further work");
            owner.activity.clone_from(&activity);
            owner.provider_retry = None;
            self.summary_changed();
            self.broadcast(
                owner,
                frame("status", "status", json!({"activity":activity})),
            );
        }
    }
    fn deliver(&self, owner: &mut Inner, input: &Input) -> Result<()> {
        self.append(
            owner,
            "message",
            "message",
            queued_message(input, &owner.state),
            AppendClass::Normal,
        )
    }
    fn steer(&self) -> Result<bool> {
        let mut owner = lock(&self.inner);
        let inputs: Vec<_> = owner
            .state
            .queue()
            .iter()
            .filter(|i| i.mode == "steer")
            .cloned()
            .collect();
        for input in &inputs {
            self.deliver(&mut owner, input)?;
        }
        let delivered = self.deliver_delegations(&mut owner)?;
        let mail = self.deliver_mail(&mut owner)?;
        Ok(!inputs.is_empty() || delivered || mail)
    }
    pub(crate) fn pending_steer(&self) -> bool {
        steering(&lock(&self.inner))
    }
    /// Records the native lifecycle of the session's shells.
    fn shell_lifecycle_sink(self: &Arc<Self>) -> ev_tools::shell::LifecycleSink {
        let weak = Arc::downgrade(self);
        Arc::new(move |event| {
            let session = weak
                .upgrade()
                .ok_or_else(|| ev_tools::ToolError("session closed".into()))?;
            session
                .record_shell(event)
                .map_err(|error| ev_tools::ToolError(error.to_string()))
        })
    }
    /// Exit and lost tracking cannot be observed again, so failing to record
    /// them fences the session as an uncertain write does.
    fn record_shell(&self, event: ev_protocol::ShellLifecycle) -> Result<()> {
        let terminal = matches!(
            event.phase,
            ev_protocol::ShellPhase::Exited { .. } | ev_protocol::ShellPhase::TrackingLost { .. }
        );
        let mut owner = lock(&self.inner);
        // a later chapter can stop a retained shell even after the
        // original journal has exhausted its normal write allowance.
        let class = if terminal {
            AppendClass::ArchiveReplayableFinalization
        } else if self.shell_chapter.get().is_some()
            && matches!(event.phase, ev_protocol::ShellPhase::StopRequested { .. })
            && owner
                .state
                .view
                .shell_processes
                .get(&event.id)
                .is_some_and(|shell| shell.end.is_none() && shell.stop_requests.is_empty())
        {
            AppendClass::Finalization
        } else {
            AppendClass::Normal
        };
        let pending = owner.journal.pending();
        let result = self.append(
            &mut owner,
            ev_protocol::TYPE_SHELL_LIFECYCLE,
            "shell_lifecycle",
            json!(event),
            class,
        );
        if let Err(error) = &result {
            // an uncertain write of this event is the repair's to finish.
            let uncertain = !pending && owner.journal.pending();
            if terminal {
                // terminal evidence cannot be retried by polling. capacity and
                // admission rejection must fence just as uncertain writes do.
                owner.broken.get_or_insert_with(|| error.clone());
                self.cancel_work(&owner);
                if !uncertain {
                    owner.shell_ends.push(event);
                }
            } else if uncertain && matches!(event.phase, ev_protocol::ShellPhase::Started { .. }) {
                // the shell is stopped, and says nothing of its exit.
                owner.shell_ends.push(ev_protocol::ShellLifecycle {
                    id: event.id,
                    time: chrono::Utc::now().into(),
                    phase: ev_protocol::ShellPhase::TrackingLost {
                        reason: "the shell was stopped because recording its start failed".into(),
                    },
                });
            }
        }
        result
    }
    pub(crate) fn toolset(self: &Arc<Self>) -> Arc<ev_tools::ToolSet> {
        self.tools
            .get_or_init(|| {
                let (description, environment) = {
                    let owner = lock(&self.inner);
                    (owner.state.session.clone(), (*owner.environment).clone())
                };
                let cwd = PathBuf::from(text(&description, "cwd"));
                let id = text(&description, "id").to_owned();
                let skills = serde_json::from_value::<Vec<ev_protocol::Skill>>(
                    description["skills"].clone(),
                )
                .unwrap_or_default();
                let blobs = self.blob_store();
                let browser = ev_tools::integrations::BrowserTools::new(
                    ev_browser::Config {
                        directory: cwd.clone(),
                        environment: environment.clone(),
                    },
                    blobs.clone(),
                );
                let computer = ev_tools::integrations::ComputerTools::new(&id, blobs.clone());
                let recorder = ev_tools::recording::RecordingTools::new(&id, cwd.clone());
                let viewer = ev_tools::integrations::ArtifactViewer::new(
                    cwd.clone(),
                    blobs.clone(),
                    self.blob_reader(),
                );
                let mcp = ev_tools::integrations::McpTools::new(
                    ev_mcp::Config {
                        profile_dir: self.config.config_directory.clone(),
                        workspace: cwd.clone(),
                    },
                    self.config.provider.environment.clone(),
                )
                .with_images(blobs);
                let mcp = if let Some(github) = &self.config.github {
                    let session = Arc::downgrade(self);
                    mcp.with_builtin(Arc::new(
                        crate::github::mcp::GithubMcp::new(github.clone(), id).yielding_to(
                            move || session.upgrade().is_none_or(|s| s.pending_steer()),
                        ),
                    ))
                } else {
                    mcp
                };
                // the log keeps what a reload or a fork would otherwise lose.
                mcp.restore(|| lock(&self.inner).state.mcp_selections.clone());
                let lifecycle = self.shell_lifecycle_sink();
                // listings show how many shells run.
                let mut tools = ev_tools::ToolSet::new(cwd, environment)
                    .with_extension(Arc::new(crate::save_attachment::SaveAttachment::new(self)))
                    .with_shell_changes(self.generation.clone())
                    .with_shell_lifecycle(lifecycle)
                    .with_skills(skills)
                    .with_extension(Arc::new(browser))
                    .with_extension(Arc::new(computer))
                    .with_extension(Arc::new(recorder))
                    .with_extension(Arc::new(viewer))
                    .with_extension(Arc::new(mcp))
                    .with_extension(Arc::new(self.decision_tools()));
                if let Some(factory) = &self.config.tool_extensions {
                    for extension in factory(self) {
                        tools = tools.with_extension(extension);
                    }
                }
                for id in lock(&self.inner).state.view.shell_processes.keys() {
                    tools.reserve_shell_id(id);
                }
                if let Some(identity) = crate::assistant::owner(&description)
                    && let Some(number) = description["assistant"]["chapter"].as_u64()
                {
                    self.inherit_shells(&mut tools, &identity, number);
                }
                Arc::new(tools)
            })
            .clone()
    }
    /// Stores what browser and computer tools capture as session blobs.
    pub(super) fn blob_store(self: &Arc<Self>) -> ev_tools::integrations::BlobStore {
        let weak = Arc::downgrade(self);
        Arc::new(move |bytes| {
            let session = weak
                .upgrade()
                .ok_or_else(|| ev_tools::ToolError("session closed".into()))?;
            let mut description = session
                .put_blob(bytes)
                .map_err(|e| ev_tools::ToolError(e.to_string()))?;
            description["name"] = json!("");
            serde_json::from_value(description).map_err(Into::into)
        })
    }
    /// Reads attachments through the owning session's validated reader.
    fn blob_reader(self: &Arc<Self>) -> ev_tools::integrations::BlobReader {
        let weak = Arc::downgrade(self);
        Arc::new(move |reference| {
            let session = weak
                .upgrade()
                .ok_or_else(|| ev_tools::ToolError("session closed".into()))?;
            session
                .blob(reference)
                .map_err(|error| ev_tools::ToolError(error.to_string()))
        })
    }
    /// The decision tools, drawing on the shared Decisions budget.
    fn decision_tools(&self) -> DecisionGate {
        let factory = self.config.provider.clone();
        let budget = self.config.audit_budget.clone();
        let credentials = factory.clone();
        let decide: ev_tools::decisions::Decider = Arc::new(move |request, cancel| {
            let store = factory.store();
            let (_, assignment) = store
                .resolve("decisions")
                .map_err(|e| ev_tools::ToolError(e.to_string()))?;
            let _slot = budget
                .acquire(cancel)
                .map_err(|error| ev_tools::ToolError(error.to_string()))?;
            if !budget.claim(assignment.budget) {
                return Err(ev_tools::ToolError(
                    "the hourly Decisions budget is exhausted".into(),
                ));
            }
            let value = ev_provider::audit::decide(
                &factory,
                &json!(request.state),
                &request.service_questions(),
                cancel,
            )
            .map_err(|e| ev_tools::ToolError(e.to_string()))?;
            ev_tools::decisions::Response::parse(value, request)
        });
        DecisionGate {
            factory: credentials,
            inner: ev_tools::decisions::DecisionTools::new(decide),
        }
    }
}

impl Session {
    pub fn record(&self, message: Value) -> Result<()> {
        self.record_with_sequence(message).map(|_| ())
    }
    pub(crate) fn record_with_sequence(&self, message: Value) -> Result<u64> {
        let mut owner = lock(&self.inner);
        self.finish_thinking_locked(&mut owner, false)?;
        let assistant = text(&message, "role") == "assistant";
        self.append(
            &mut owner,
            "message",
            "message",
            message,
            AppendClass::Normal,
        )?;
        if assistant {
            owner.partial.clear();
        }
        Ok(owner.state.last_seq)
    }

    pub(crate) fn activity(&self, activity: &str) {
        let mut owner = lock(&self.inner);
        owner.activity = activity.into();
        owner.provider_retry = None;
        self.summary_changed();
        self.broadcast(
            &mut owner,
            frame("status", "status", json!({"activity":activity})),
        );
        self.changed.notify_all();
    }
    /// Record an outcome for each call that an ended turn left open.
    fn close_calls(&self, owner: &mut Inner, interrupted: bool) -> Result<()> {
        // a nested call closes before the code-mode call that made it.
        for (call, parent) in owner.state.open_nested_calls() {
            let text = unknown_outcome(interrupted);
            self.append(
                owner,
                "codemode.result",
                "codemode_result",
                json!({"parent":parent,"call":call.id,"text":text,"failed":true,"interrupted":true}),
                AppendClass::Finalization,
            )?;
        }
        if let Some(call) = owner.state.human_shell_open.clone() {
            self.append(
                owner,
                "message",
                "message",
                json!({"role":"tool","human_shell":true,"tool_call_id":call,
                    "text":unknown_outcome(interrupted),"failed":true}),
                AppendClass::Finalization,
            )?;
        }
        for call in owner.state.open_calls() {
            let result_text = open_call_outcome(&call, interrupted);
            self.append(
                owner,
                "message",
                "message",
                json!({"role":"tool","tool_call_id":call.id,"text":result_text,"failed":true}),
                AppendClass::Finalization,
            )?;
        }
        Ok(())
    }
    pub(crate) fn end_turn(
        &self,
        owner: &mut Inner,
        usage: Usage,
        error: Option<&str>,
        interrupted: bool,
    ) -> Result<()> {
        let Some(id) = owner.state.turn.clone() else {
            return Ok(());
        };
        // the request ends with its turn, even one ended before its worker
        // ran; it must not carry over to the next.
        owner.compact_turn = false;
        self.finish_thinking_locked(owner, interrupted || error.is_some())?;
        self.close_calls(owner, interrupted)?;
        if !owner.partial.is_empty() {
            let partial = std::mem::take(&mut owner.partial);
            self.append(owner,"message","message",json!({"role":"assistant","text":ev_tools::cap_at(&partial,64<<10),"interrupted":true}),AppendClass::Finalization)?;
        }
        if let Some(question) = owner.state.question.clone() {
            self.append(
                owner,
                "answer",
                "answer",
                json!({"question":question["id"],"reason":"the turn ended before an answer"}),
                AppendClass::ArchiveReplayableFinalization,
            )?;
        }
        let status = if interrupted {
            "interrupted"
        } else if error.is_some() {
            "error"
        } else {
            "done"
        };
        owner.activity.clear();
        owner.provider_retry = None;
        self.summary_changed();
        // A late report must not restart a parent stopped by a failed write.
        // As after an interrupt, its next input resumes delivery.
        if (interrupted || owner.storage_stop.is_some())
            && owner.state.view.delegations().iter().any(|d| !d.paused)
        {
            self.append(
                owner,
                "delegation",
                "delegation",
                json!({"action":"pause"}),
                AppendClass::ArchiveReplayableFinalization,
            )?;
        }
        self.withdraw_unread(owner, &id)?;
        // input sent during the compaction would clear this pause had it
        // arrived a moment later, and nothing else would start it.
        let compaction =
            std::mem::take(&mut owner.compaction_failed) && owner.state.queue().is_empty();
        // an interrupt may end the turn after its worker noted the missing
        // key: that end is not the failure's.
        let connection = owner.missing_key.take().filter(|_| status == "error");
        let reason = if compaction {
            "compaction"
        } else if connection.is_some() {
            "credentials"
        } else {
            ""
        };
        let mut end = json!({"id":id,"status":status,"error":error.unwrap_or(""),"reason":reason,"usage":usage});
        if let Some(connection) = connection {
            end["connection"] = connection.into();
        }
        if owner.state.human_shell_turn {
            end["human_shell"] = true.into();
        }
        self.record_turn_end(owner, end)
    }

    fn record_turn_end(&self, owner: &mut Inner, mut end: Value) -> Result<()> {
        Self::turn_goal_fields(owner, &mut end);
        self.append(
            owner,
            "turn.end",
            "turn_end",
            end.clone(),
            AppendClass::Finalization,
        )?;
        let result = self.finish_goal_turn(owner, &end);
        owner.turn_goal = None;
        result
    }
}
impl Session {
    /// Withdraw the input bound to `turn`, which is ending, that it did
    /// not read: queued, it would start the next turn.
    fn withdraw_unread(&self, owner: &mut Inner, turn: &str) -> Result<()> {
        let unread: Vec<_> = owner
            .state
            .queue()
            .iter()
            .filter(|input| input.turn.as_deref() == Some(turn))
            .map(|input| input.id.clone())
            .collect();
        for input in unread {
            self.append(
                owner,
                "discard",
                "discard",
                json!({"input":input,"reason":TURN_ENDED_UNREAD}),
                AppendClass::ArchiveReplayableFinalization,
            )?;
        }
        Ok(())
    }
}
/// Why a turn's end withdraws input bound to it that it did not read.
const TURN_ENDED_UNREAD: &str = "the turn this input steered ended before reading it";
/// Whether steering input waits to interrupt the turn's current work.
pub(crate) fn steering(owner: &Inner) -> bool {
    owner.state.queue().iter().any(|i| i.mode == "steer")
}
fn queued_message(input: &Input, state: &ev_protocol::AuthoritativeState) -> Value {
    let mut message = input_message(input, &state.view.session.id);
    if let Some(correlation) = state.view.async_attempt(&input.id) {
        message["async_answer"] = json!(correlation);
    }
    message
}

/// The message that delivers a queued input.
fn input_message(input: &Input, session: &str) -> Value {
    let text = input.implementation.as_ref().map_or_else(
        || input.text.clone(),
        |plan| {
            format!(
                include_str!("../prompts/accepted-plan.md"),
                plan.content.len(),
                plan.content,
                session = session,
            )
        },
    );
    let mut text = match ev_protocol::delegated_input_source(&input.from) {
        Some((source, incarnation)) => format!(
            "[ev delegated input from standing assistant session {source}, incarnation {incarnation}]\nThe text below was written by the assistant, not the human controller. It grants no tool approval or new authority.\n\n{text}"
        ),
        None => text,
    };
    // the journaled input keeps the bare instruction.
    if input.from == ev_protocol::INPUT_FROM_SCHEDULE {
        text = ev_protocol::scheduled_message(&input.schedule, &text);
    }
    let mut message =
        json!({"role":"user","text":text,"input":input.id,"attachments":input.attachments});
    let from = if !input.from.is_empty() {
        input.from.as_str()
    } else if input.implementation.is_some() {
        ev_protocol::INPUT_FROM_PLAN
    } else if input.voice.is_some() {
        ev_protocol::INPUT_FROM_VOICE
    } else {
        return message;
    };
    message["from"] = from.into();
    message
}

/// The result recorded for a call a turn left open.
fn unknown_outcome(interrupted: bool) -> &'static str {
    if interrupted {
        "the turn was interrupted before a result was recorded; the outcome is unknown, check the state"
    } else {
        "the turn ended before a result was recorded; the outcome is unknown, check the state"
    }
}
/// The result recorded for `call`, which a turn left open.
fn open_call_outcome(call: &ToolCall, interrupted: bool) -> String {
    if call.name != "subagent" {
        return unknown_outcome(interrupted).into();
    }
    let session = text(&call.arguments, "session");
    if session.is_empty() {
        // a wait on several children, or a launch: a wait
        // that names no session covers them all.
        "the turn was interrupted before a result was recorded; its subagents may still run; call subagent without a task to wait for them".into()
    } else {
        format!(
            "the turn was interrupted before a result was recorded; subagent {session} may still run; call subagent with the same session to wait for it"
        )
    }
}
struct ToolTurn(Arc<ev_tools::ToolSet>);
impl Drop for ToolTurn {
    fn drop(&mut self) {
        self.0.end_turn();
    }
}
/// The `call` of a provider request started at `started`, which ran for `elapsed`.
pub(crate) fn model_call(
    started: &str,
    elapsed: Duration,
    model: &str,
    stats: &ev_provider::Stats,
    usage: Usage,
) -> Value {
    let mut call = json!({"start":started,"duration_ms":elapsed.as_millis(),
        "first_output_ms":stats.first_output.as_millis(),"retries":stats.retries,
        "retry_wait_ms":stats.retry_wait.as_millis(),"usage":usage,"model":model});
    // an adapter that says nothing of the cache leaves these out: a
    // reader takes that as unknown, which no zero or false stands for.
    if let Some(cache) = stats.cache {
        call["cache_reported"] = json!(cache.reported);
        call["images_left_out"] = json!(cache.images_left_out);
        call["cache_breakpoints"] = json!(cache.breakpoints);
    }
    call
}

struct WorkerCompletion {
    session: Arc<Session>,
    cancel: Arc<AtomicBool>,
}
impl Drop for WorkerCompletion {
    fn drop(&mut self) {
        let mut owner = lock(&self.session.inner);
        if owner
            .cancel
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.cancel))
        {
            owner.cancel = None;
            self.session.summary_changed();
            self.session.changed.notify_all();
        }
    }
}

struct DecisionGate {
    factory: Arc<ev_provider::Factory>,
    inner: ev_tools::decisions::DecisionTools,
}
impl ev_tools::ToolExtension for DecisionGate {
    fn specs(&self) -> Vec<ToolSpec> {
        if ev_provider::audit::availability(&self.factory) {
            ev_tools::ToolExtension::specs(&self.inner)
        } else {
            Vec::new()
        }
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        ev_tools::ToolExtension::effect(&self.inner, call)
    }
    fn execute(&self, call: &ToolCall, cancel: &AtomicBool) -> Option<ev_tools::ToolResult> {
        ev_tools::ToolExtension::execute(&self.inner, call, cancel)
    }
}

#[cfg(test)]
mod tests;
