//! Replaces the older part of a long conversation with a checkpoint or a
//! summary, so that its next requests fit the model.
use super::{
    Failure, model_call,
    request::{Offer, Snapshot},
    summary,
};
use crate::{
    Arc, AtomicBool, Duration, Ordering, Result, Session, SessionError, Value,
    journal::AppendClass,
    json, lock, text,
    timing::{self, Regime},
};
use ev_protocol::{
    authority::ReplayTarget,
    model::{Message, Usage},
};
use ev_provider::{Progress, Provider, Request};
use std::{ops::Range, thread, time::Instant};

/// Keep the fallback budget tied to the same provider as the native attempt.
#[derive(Clone, Copy)]
pub(super) struct Compaction<'a> {
    pub(super) provider: &'a dyn Provider,
    pub(super) window: usize,
    // keep at least this many messages intact, plus any matching tool calls.
    pub(super) minimum_suffix: usize,
    // Bound the whole operation, including retries and the fallback request.
    pub(super) deadline: Duration,
    // Claude Code can only write the summary. It never sees the native prompt.
    pub(super) summary_only: bool,
}

impl<'a> Compaction<'a> {
    pub(super) fn new(provider: &'a dyn Provider, window: usize) -> Self {
        Self {
            provider,
            window,
            minimum_suffix: 2,
            deadline: Duration::from_mins(30),
            summary_only: false,
        }
    }
}

fn json_len(value: &Value) -> usize {
    ev_provider::json_len(value).expect("JSON values serialize to a counting writer")
}

pub(crate) fn estimate(provider: &dyn Provider, request: &Request) -> usize {
    request.instructions.len() / 3
        + request
            .tools
            .iter()
            .map(|t| t.description.len() + json_len(&t.parameters))
            .sum::<usize>()
            / 3
        + messages_estimate(provider, &request.messages)
}

fn messages_estimate(provider: &dyn Provider, messages: &[Arc<Message>]) -> usize {
    messages
        .iter()
        .map(|m| {
            m.text.len() / 3
                + m.tool_calls
                    .iter()
                    .map(|c| json_len(&c.arguments) / 3 + 20)
                    .sum::<usize>()
                + provider.replay_size(m) / 3
                + m.attachments.len() * 1024
                + 4
        })
        .sum::<usize>()
}

/// The size, in estimated tokens, from which a conversation is compacted.
pub(super) fn compaction_threshold(window: usize, requested: usize) -> usize {
    if requested > 0 {
        requested
    } else {
        window.saturating_sub(8192.min(window / 4)) * 80 / 100
    }
}

/// Whether `request` has outgrown `threshold` and compacting it would help.
pub(super) fn compaction_due(
    compaction: Compaction<'_>,
    request: &Request,
    threshold: usize,
) -> bool {
    threshold > 0
        && estimate(compaction.provider, request) >= threshold
        && request.messages.len() > 4
        && compaction_frees(compaction, request, threshold)
}

/// Whether compacting `request` would free a useful share of `threshold`.
/// A checkpoint is replaced rather than freed, so when it and the fixed
/// context alone reach the threshold, this spaces compactions by the
/// messages they can summarize, rather than running one per exchange.
fn compaction_frees(compaction: Compaction<'_>, request: &Request, threshold: usize) -> bool {
    let boundary = keep_boundary(&request.messages, compaction.minimum_suffix);
    // only a checkpoint puts an assistant message first.
    let first = usize::from(
        request
            .messages
            .first()
            .is_some_and(|message| message.role == "assistant"),
    );
    let summarized = request.messages.get(first..boundary).unwrap_or_default();
    messages_estimate(compaction.provider, summarized) >= threshold / 10
}

/// Cancel `operation` when the turn is cancelled or at `deadline`, unless
/// `running` disconnects first. Returns whether the deadline did it.
fn cancel_at(
    deadline: Instant,
    running: &std::sync::mpsc::Receiver<()>,
    turn: &AtomicBool,
    operation: &AtomicBool,
) -> bool {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        // the deadline, or a recheck for an interrupt: this flag has no
        // signal of its own.
        let left = deadline.saturating_duration_since(Instant::now());
        if running.recv_timeout(left.min(crate::RECHECK)) != Err(RecvTimeoutError::Timeout) {
            return false;
        }
        let interrupted = turn.load(Ordering::Acquire);
        if interrupted || Instant::now() >= deadline {
            operation.store(true, Ordering::Release);
            ev_provider::wake_cancelled();
            return !interrupted;
        }
    }
}

fn keep_boundary(messages: &[Arc<Message>], minimum: usize) -> usize {
    let mut start = messages.len().saturating_sub(minimum);
    loop {
        let mut expanded = start;
        for result in messages[start..]
            .iter()
            .filter(|message| message.role == "tool")
        {
            if let Some(index) = messages[..start].iter().rposition(|message| {
                message
                    .tool_calls
                    .iter()
                    .any(|call| call.id == result.tool_call_id)
            }) {
                expanded = expanded.min(index);
            }
        }
        if expanded == start {
            return start;
        }
        start = expanded;
    }
}

impl Session {
    /// Compact once, whatever the estimate, and end the turn without a
    /// model request. The hard refusals of `compact_prefix` still apply.
    pub(super) fn compact_on_request(
        self: &Arc<Self>,
        compaction: Compaction<'_>,
        connection: &str,
        target: ReplayTarget<'_>,
        offer: Offer<'_>,
        usage: &mut Usage,
        cancel: &AtomicBool,
    ) -> std::result::Result<(), Failure> {
        let provider = compaction.provider;
        let model = provider.model();
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let Snapshot {
            mut request,
            records,
            ..
        } = self.request_snapshot(target, offer, None);
        if request.messages.len() < 4 {
            return Err(Failure("the conversation is too short to compact".into()));
        }
        // compaction uses the current generation without changing its pin
        // or adding a reasoning update to the truncated prefix.
        request.reasoning_base = provider.history_effort().map(|selected| {
            lock(&self.inner)
                .state
                .reasoning_pin_for(connection, model)
                .map_or(selected, |(base, _)| base)
        });
        let result = self.compact(compaction, &request, records, usage, cancel);
        // the reader asked for this one; a failure is the turn's error, not
        // a pause that waits for new input.
        lock(&self.inner).compaction_failed = false;
        if let Err(error) = result {
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            return Err(Failure(format!("compaction failed: {error}")));
        }
        // re-deliver context for the next turn after compaction.
        Ok(self.prepare_context(cancel)?)
    }

    pub(super) fn compact(
        &self,
        compaction: Compaction<'_>,
        request: &Request,
        records: Range<usize>,
        usage: &mut Usage,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let _regime = timing::enter(Regime::Model);
        let Compaction {
            provider, deadline, ..
        } = compaction;
        let started = crate::now();
        let timeout_ms = deadline.as_millis();
        let (turn, attempt) = {
            let mut owner = lock(&self.inner);
            let turn = owner
                .state
                .turn
                .clone()
                .ok_or_else(|| SessionError::conflict("compaction needs an active turn"))?;
            let attempt = owner
                .journal
                .turn_mentioning("\"compact.attempt\"")
                .filter(|event| {
                    text(event, "type") == "compact.attempt"
                        && text(&event["compact_attempt"], "phase") == "started"
                })
                .count()
                + 1;
            self.append(&mut owner, "compact.attempt", "compact_attempt", json!({"turn":turn,"started":started,"attempt":attempt,"phase":"started","timeout_ms":timeout_ms,"call":{"start":started}}), AppendClass::Normal)?;
            (turn, attempt)
        };
        let clock = Instant::now();
        let operation_cancel = AtomicBool::new(cancel.load(Ordering::Acquire));
        let mut spent = Usage::default();
        let (result, timed_out) = thread::scope(|scope| {
            let (finished, running) = std::sync::mpsc::channel::<()>();
            let operation = &operation_cancel;
            let watcher =
                scope.spawn(move || cancel_at(clock + deadline, &running, cancel, operation));
            let result = self.compact_prefix(
                compaction,
                request,
                records,
                &mut spent,
                &operation_cancel,
                cancel,
            );
            drop(finished);
            (result, watcher.join().expect("compaction watcher panicked"))
        });
        let result = if result.is_err() && timed_out && !cancel.load(Ordering::Acquire) {
            Err(SessionError::unavailable(format!(
                "compaction exceeded overall deadline of {timeout_ms} ms"
            )))
        } else {
            result
        };
        usage.add(spent);
        let stats = result.as_ref().ok().cloned().unwrap_or_default();
        let call = model_call(&started, clock.elapsed(), provider.model(), &stats, spent);
        let mut owner = lock(&self.inner);
        owner.compaction_failed = result.is_err() && !cancel.load(Ordering::Acquire);
        self.append(&mut owner, "compact.attempt", "compact_attempt", json!({"turn":turn,"started":started,"attempt":attempt,"phase":"finished","timeout_ms":timeout_ms,"call":call,"error":result.as_ref().err().map(ToString::to_string).unwrap_or_default()}), AppendClass::Normal)?;
        result.map(drop)
    }

    /// How many messages of `request` an assistant's earlier session gave.
    /// They are ordinary conversation for summarization, but no journal
    /// offset can restore them in the retained suffix.
    pub(super) fn inherited(&self, request: &Request) -> usize {
        self.assistant_history
            .get()
            .filter(|history| {
                history
                    .first()
                    .zip(request.messages.first())
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
            })
            .map_or(0, Vec::len)
    }

    fn compact_prefix(
        &self,
        Compaction {
            provider,
            window,
            minimum_suffix,
            summary_only,
            ..
        }: Compaction<'_>,
        request: &Request,
        records: Range<usize>,
        usage: &mut Usage,
        cancel: &AtomicBool,
        turn_cancel: &AtomicBool,
    ) -> Result<ev_provider::Stats> {
        let too_long = || SessionError::conflict("the conversation is too long to compact further");
        if request.messages.len() < 4 {
            return Err(too_long());
        }
        self.activity("compacting");
        let inherited = self.inherited(request);
        let suffix_start = keep_boundary(&request.messages, minimum_suffix).max(inherited);
        if suffix_start == 0 {
            return Err(SessionError::conflict(
                "the latest tool exchange is too large to compact safely",
            ));
        }
        // a larger suffix can leave only an earlier summary to summarize.
        let earlier = request.messages.len() - inherited;
        if summary_only && suffix_start + records.len() <= earlier {
            return Err(too_long());
        }
        let keep = request.messages.len() - suffix_start;
        let mut prefix = request.clone();
        prefix.messages.truncate(suffix_start);
        // checkpoints and summaries precede the raw records, so count back
        // from the end to map the tool-safe split to the journal.
        let start = records.end.saturating_sub(keep);
        // its own text and reasoning are not the turn's. a retry's status
        // lasts until the attempt after it answers.
        let mut retrying = false;
        let mut shown = |progress| {
            if matches!(progress, Progress::Retry { .. }) {
                retrying = true;
                self.progress(progress);
            } else if std::mem::take(&mut retrying) {
                self.activity("compacting");
            }
        };
        let stopped = || cancel.load(Ordering::Acquire) || turn_cancel.load(Ordering::Acquire);
        let cancelled = || SessionError::conflict("compaction cancelled");
        let named = lock(&self.inner).named_turn_sources.is_some();
        let native = if summary_only {
            Err(ev_provider::Error::CompactionUnsupported)
        } else {
            if named {
                self.verify_named_project()?;
                self.capture_prompt(&prefix, "system")?;
            }
            provider.compact(&prefix, cancel, &mut shown)
        };
        let response = match native {
            Ok(response) => response,
            Err(error) if matches!(error.cause(), ev_provider::Error::CompactionUnsupported) => {
                usage.add(error.usage());
                if stopped() {
                    return Err(cancelled());
                }
                let checkpoints = request.messages.len() - records.len() - inherited;
                let latest_input = lock(&self.inner)
                    .state
                    .last_input_in(records.start..start)
                    .map(|index| inherited + index - records.start);
                let summary = summary::request(&prefix, checkpoints, latest_input, window)?;
                if named {
                    self.verify_named_project()?;
                    self.capture_prompt(&summary, "compaction-summary")?;
                }
                let mut response =
                    provider
                        .complete(&summary, cancel, &mut shown)
                        .map_err(|e| {
                            usage.add(e.usage());
                            SessionError::unavailable(e.to_string())
                        })?;
                // fallback compaction persists only the textual summary.
                response.message.replay = None;
                response
            }
            Err(error) => {
                usage.add(error.usage());
                return Err(match error.cause() {
                    ev_provider::Error::Cancelled => cancelled(),
                    _ => SessionError::unavailable(error.to_string()),
                });
            }
        };
        usage.add(response.usage);
        if response.message.replay.is_none() && response.message.text.trim().is_empty() {
            return Err(SessionError::unavailable(
                "compaction returned an empty checkpoint",
            ));
        }
        let mut owner = lock(&self.inner);
        if stopped() {
            return Err(cancelled());
        }
        // records appended while the provider compacted were not summarized.
        self.append(
            &mut owner,
            "compact",
            "compact",
            json!({"start":start,"summary":response.message.text,"replay":response.message.replay}),
            AppendClass::Normal,
        )?;
        Ok(response.stats)
    }
}

#[cfg(test)]
mod tests;
