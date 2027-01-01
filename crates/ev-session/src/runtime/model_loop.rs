//! The requests of one turn to ev's own providers, until the model is done.
use super::{
    Compaction, Offer, Snapshot, ToolTurn, compaction_due, compaction_threshold, model_call,
};
use crate::{
    Arc, AtomicBool, Duration, Ordering, Result, Session, Settings, Value,
    context::RequestMessages,
    journal::AppendClass,
    json, lock,
    timing::{self, Regime},
};
use ev_protocol::{
    authority::ReplayTarget,
    model::{Message, ToolCall, Usage},
};
use ev_provider::{Progress, Provider, ReasoningEffort, Request, Response};
use std::{ops::ControlFlow, time::Instant};

/// The most responses in a row that may hold neither text nor tool calls.
const MAX_EMPTY: u32 = 2;
/// The most responses with only commentary that don't end a turn.
const MAX_COMMENTARY: u32 = 3;
const PREAMBLE: &str = "\n\nBefore calling tools, write a short commentary preamble (8 to 12 words) saying what you intend to do.";
const WRAP_UP: &str = "\n\nThe goal token budget has been reached. Stop work now. Give a short summary of verified progress, what remains, and any unresolved effects. Do not call tools or claim unverified completion.";
/// The room a wrap-up has for its summary.
const WRAP_UP_TOKENS: u32 = 512;

/// Why a turn's work failed, as its end records it. It has no `Display`, so
/// that `?` can turn every error that does into one.
pub(super) struct Failure(pub(super) String);

impl<E: std::fmt::Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

/// Whether the turn needs another request.
type Next = std::result::Result<ControlFlow<()>, Failure>;
const AGAIN: Next = Ok(ControlFlow::Continue(()));
const DONE: Next = Ok(ControlFlow::Break(()));

struct ModelLoop<'a> {
    session: &'a Arc<Session>,
    provider: &'a dyn Provider,
    tools: &'a Arc<ev_tools::ToolSet>,
    /// The turn's settings, with the model the provider chose.
    settings: Settings,
    target: ReplayTarget<'a>,
    compaction: Compaction<'a>,
    threshold: usize,
    cancel: &'a AtomicBool,
    usage: &'a mut Usage,
    reasoning_base: Option<ReasoningEffort>,
    /// Each request sends the whole conversation; a record is decoded once.
    decoded: RequestMessages,
    /// The goal's token budget is spent: the next response is the last one.
    wrap_up: bool,
    /// The last tool calls asked the user and the user replied. A batch with
    /// an answered ask counts, whatever its other calls did; a batch whose
    /// asks were all skipped, refused or failed does not.
    answered: bool,
    empty: u32,
    commentary: u32,
    /// The last request was too large for the model and has been compacted.
    refused: bool,
}

impl Session {
    /// Do the work of a turn; what it used, and why it failed.
    pub(crate) fn run_loop(
        self: &Arc<Self>,
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> (Usage, Option<String>) {
        let mut usage = Usage::default();
        let result = self.run_model(settings, &mut usage, cancel);
        (usage, result.err().map(|Failure(error)| error))
    }

    fn run_model(
        self: &Arc<Self>,
        settings: &Settings,
        usage: &mut Usage,
        cancel: &AtomicBool,
    ) -> std::result::Result<(), Failure> {
        let compact = lock(&self.inner).compact_turn;
        self.verify_workspace()?;
        self.freeze_named_sources()?;
        let connection = if settings.provider.is_empty() {
            "codex"
        } else {
            &settings.provider
        };
        if self.config.runtime.is_none() {
            let store = self.config.provider.store();
            if let Ok(connection) = store.connection(connection)
                && connection.adapter == "claude"
            {
                store.session_enabled(&connection)?;
                return self.run_claude(settings, compact, usage, cancel);
            }
        }
        let provider = self.provider(settings, cancel)?;
        let provider = provider.as_ref();
        let tools = self.toolset();
        tools.begin_turn();
        let _resources = ToolTurn(tools.clone());
        let (window, requested_threshold) = provider.context_budget().unwrap_or_else(|| {
            let factory = &self.config.provider;
            let adapter = factory
                .store()
                .connection(connection)
                .map_or_else(|_| connection.to_owned(), |stored| stored.adapter);
            ev_provider::catalog::budget(&factory.home, connection, &adapter, provider.model())
        });
        let compaction = Compaction::new(provider, window);
        let target = ReplayTarget::new(
            connection,
            provider.model(),
            provider.supports_native_replay(),
        );
        if compact {
            let offer = Offer::Tools(&tools);
            return self.compact_on_request(compaction, connection, target, offer, usage, cancel);
        }
        let mut settings = settings.clone();
        provider.model().clone_into(&mut settings.model);
        ModelLoop {
            session: self,
            provider,
            tools: &tools,
            settings,
            target,
            compaction,
            threshold: compaction_threshold(window, requested_threshold),
            cancel,
            usage,
            reasoning_base: self.pin_reasoning(connection, provider, cancel)?,
            decoded: RequestMessages::default(),
            wrap_up: false,
            answered: false,
            empty: 0,
            commentary: 0,
            refused: false,
        }
        .run()
    }

    fn provider(
        &self,
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> std::result::Result<Box<dyn Provider>, ev_provider::Error> {
        let provider = match &self.config.runtime {
            Some(factory) => factory.provider(settings),
            None => self.config.provider.provider_with_cancel(
                &settings.provider,
                &settings.model,
                &settings.effort,
                cancel,
            ),
        };
        if let Err(ev_provider::Error::MissingKey { connection, .. }) = &provider {
            lock(&self.inner).missing_key = Some(connection.clone());
        }
        provider
    }

    pub(super) fn record_provider_response(
        &self,
        message: Option<Value>,
        reasoning: Option<ev_protocol::Reasoning>,
    ) -> Result<u64> {
        let Some(mut reasoning) = reasoning else {
            return message.map_or(Ok(0), |message| self.record_with_sequence(message));
        };
        let mut owner = lock(&self.inner);
        reasoning.turn = owner.state.turn.clone().expect("model call runs in a turn");
        let advisory = (
            ev_protocol::TYPE_REASONING,
            ev_protocol::TYPE_REASONING,
            serde_json::to_value(reasoning).expect("reasoning serializes"),
        );
        let class = AppendClass::Normal;
        let result = if let Some(message) = &message {
            // do not commit the advisory prefix unless the response fits too.
            self.append_group_all(
                &mut owner,
                [advisory, ("message", "message", message.clone())],
                class,
            )
        } else {
            self.append(&mut owner, advisory.0, advisory.1, advisory.2, class)
        };
        if let Err(error) = result {
            // only a clean capacity refusal may drop the advisory record.
            // uncertain bytes are left for the ordinary journal repair path.
            if error.code != crate::ErrorCode::Conflict
                || owner.broken.is_some()
                || owner.journal.pending()
            {
                return Err(error);
            }
            if let Some(message) = message {
                self.append(&mut owner, "message", "message", message, class)?;
                owner.partial.clear();
            }
        } else if message.is_some() {
            owner.partial.clear();
        }
        Ok(owner.state.last_seq)
    }
}

impl ModelLoop<'_> {
    fn run(mut self) -> std::result::Result<(), Failure> {
        while !self.cancelled() && self.step()?.is_continue() {}
        Ok(())
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Send one request and act on its response.
    fn step(&mut self) -> Next {
        self.session.verify_named_project()?;
        self.session.steer()?;
        self.session.prepare_context(self.cancel)?;
        let Snapshot {
            mut request,
            records,
            through,
        } = self.request()?;
        if !self.wrap_up {
            self.wrap_up = self.session.limit_goal_tokens(*self.usage)?;
        }
        let instructions = request.instructions.len();
        if self.wrap_up {
            request.tools.clear();
            request.max_output_tokens = Some(WRAP_UP_TOKENS);
            request.instructions.push_str(WRAP_UP);
        } else if self.provider.supports_commentary_phase() && !request.tools.is_empty() {
            request.instructions.push_str(PREAMBLE);
        }
        self.session.capture_prompt(&request, "system")?;

        self.show_waiting();
        let started = crate::now();
        let start = Instant::now();
        let response = self.complete(&request);
        let elapsed = start.elapsed();
        self.usage.add(match &response {
            Ok(response) => response.usage,
            Err(error) => error.usage(),
        });
        self.session
            .finish_thinking(self.cancelled() || response.is_err())?;
        // tools that follow do not wait for the model.
        self.session.activity("");
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                request.instructions.truncate(instructions);
                return self.recover(&error, &request, records);
            }
        };
        self.refused = false;

        let message = response.message;
        let reasoning = response_reasoning(&message, response.stats.first_output);
        let last = self.wrap_up;
        if !last && !self.cancelled() {
            self.wrap_up = self.session.limit_goal_tokens(*self.usage)?;
        }
        if message.text.trim().is_empty() && message.tool_calls.is_empty() {
            self.session.record_provider_response(None, reasoning)?;
            return self.after_silence(last);
        }
        self.empty = 0;
        self.answered = false;
        let mut recorded = serde_json::to_value(&message).expect("model message serializes");
        recorded["call"] = model_call(
            &started,
            elapsed,
            self.provider.model(),
            &response.stats,
            response.usage,
        );
        // the records the request was built from end here.
        recorded["call"]["record_end"] = json!(records.end);
        let seq = self
            .session
            .record_provider_response(Some(recorded), reasoning)?;

        let commentary = message.phase == "commentary";
        if self.wrap_up {
            self.refuse_calls(&message.tool_calls)?;
            let answer = message.tool_calls.is_empty() && !commentary;
            return if last || answer { DONE } else { AGAIN };
        }
        if !message.tool_calls.is_empty() {
            self.commentary = 0;
            self.call_tools(&message.tool_calls, &request, through)?;
            return AGAIN;
        }
        if commentary && self.commentary < MAX_COMMENTARY {
            self.commentary += 1;
            return AGAIN;
        }
        self.usage.add(self.session.repair_diagrams(
            self.provider,
            self.target,
            request.reasoning_base,
            seq,
            &message.text,
            self.cancel,
        )?);
        // input that arrived meanwhile needs an answer in this turn.
        if self.session.steer()? { AGAIN } else { DONE }
    }

    /// The next request, compacted first when the conversation is too large.
    fn request(&mut self) -> std::result::Result<Snapshot, Failure> {
        let mut snapshot = self.snapshot();
        if !self.wrap_up && compaction_due(self.compaction, &snapshot.request, self.threshold) {
            self.session
                .compact(
                    self.compaction,
                    &snapshot.request,
                    snapshot.records,
                    self.usage,
                    self.cancel,
                )
                .map_err(|error| Failure(format!("compaction failed: {error}")))?;
            self.session.prepare_context(self.cancel)?;
            self.reasoning_base = None;
            snapshot = self.snapshot();
        }
        Ok(snapshot)
    }

    fn snapshot(&mut self) -> Snapshot {
        let mut snapshot = self.session.request_snapshot(
            self.target,
            Offer::Tools(self.tools),
            Some(&mut self.decoded),
        );
        snapshot.request.reasoning_base = self.reasoning_base;
        snapshot
    }

    fn show_waiting(&self) {
        self.session
            .activity(&format!("waiting for {}", self.provider.model()));
    }

    fn complete(&self, request: &Request) -> std::result::Result<Response, ev_provider::Error> {
        let _regime = timing::enter(Regime::Model);
        // a retry's status lasts until the attempt after it answers.
        let mut retrying = false;
        self.provider
            .complete(request, self.cancel, &mut |progress| {
                let retry = matches!(progress, Progress::Retry { .. });
                if std::mem::replace(&mut retrying, retry) && !retry {
                    self.show_waiting();
                }
                self.session.progress(progress);
            })
    }

    /// Compact a request that the model refused for its size, once.
    fn recover(
        &mut self,
        error: &ev_provider::Error,
        request: &Request,
        records: std::ops::Range<usize>,
    ) -> Next {
        match error.cause() {
            ev_provider::Error::Cancelled => DONE,
            ev_provider::Error::ContextLimit(_) if !self.refused && !self.wrap_up => {
                self.session
                    .compact(self.compaction, request, records, self.usage, self.cancel)
                    .map_err(|compact| {
                        Failure(format!(
                            "compaction failed: {compact}; original request: {error}"
                        ))
                    })?;
                self.reasoning_base = None;
                self.refused = true;
                AGAIN
            }
            _ => Err(error.into()),
        }
    }

    /// What follows a response without text or calls; `last` is whether it
    /// answered a wrap-up.
    fn after_silence(&mut self, last: bool) -> Next {
        if self.wrap_up {
            return if last { DONE } else { AGAIN };
        }
        // silence after the user's answer is the end the prompt asked
        // for, as in "ask me ... and stop"; a retry only repeats it.
        if self.answered || self.session.is_goal_continuation() {
            return DONE;
        }
        self.empty += 1;
        if self.empty > MAX_EMPTY {
            return Err(Failure("the model returned empty responses".into()));
        }
        AGAIN
    }

    fn refuse_calls(&self, calls: &[ToolCall]) -> Result<()> {
        calls.iter().try_for_each(|call| {
            self.session.record_tool(
                call,
                ev_tools::ToolResult::failure(
                    "the goal token budget was reached; the tool did not run",
                ),
            )
        })
    }

    fn call_tools(&mut self, calls: &[ToolCall], request: &Request, through: u64) -> Result<()> {
        let _regime = timing::enter(Regime::Tools);
        let answered = &self.session.ask_answered;
        answered.store(false, Ordering::Relaxed);
        self.session.calls(
            self.tools,
            calls,
            (&request.tools, through),
            &self.settings,
            self.cancel,
        )?;
        // a skipped, refused or failed ask is no reply
        self.answered = answered.swap(false, Ordering::Relaxed);
        Ok(())
    }
}

fn response_reasoning(message: &Message, first: Duration) -> Option<ev_protocol::Reasoning> {
    let replay = message.replay.as_ref()?;
    if !matches!(replay.provider.as_str(), "codex" | "codex-output") {
        return None;
    }
    let mut items = replay
        .items
        .iter()
        .filter(|item| item["type"] == "reasoning")
        .peekable();
    items.peek()?;
    // project only summary text, never the opaque replay item or raw reasoning.
    let mut summary = String::new();
    for part in items.flat_map(|item| item["summary"].as_array().into_iter().flatten()) {
        if part["type"] == "summary_text"
            && let Some(text) = part["text"].as_str().filter(|text| !text.trim().is_empty())
        {
            let room = ev_protocol::THINKING_BYTES - summary.len();
            let separator = if summary.is_empty() { "" } else { "\n\n" };
            let end = text.floor_char_boundary(room.saturating_sub(separator.len()));
            if end == 0 {
                break;
            }
            summary.push_str(separator);
            summary.push_str(&text[..end]);
            if end < text.len() {
                break;
            }
        }
    }
    Some(ev_protocol::Reasoning {
        turn: String::new(),
        duration_ms: u64::try_from(first.as_millis()).unwrap_or(u64::MAX),
        text: (!summary.is_empty()).then_some(summary),
    })
}
