//! Journals a model's reasoning as it streams, in records of bounded size.
use crate::{
    Duration, Inner, OpenThinking, Ordering, Result, Session, SessionError, frame,
    journal::AppendClass, json, lock, new_id,
};
use ev_provider::Progress;
use std::time::Instant;

/// How long buffered reasoning text waits before a later delta journals
/// it. Clients read thinking only from the journal, and each record is a
/// write and a sync, so one record per provider delta made thinking most
/// of a journal (`session.thinking` in `make server-perf`). Five records
/// a second still read as a stream.
const THINKING_WINDOW: Duration = Duration::from_millis(200);

impl Session {
    pub(super) fn progress(&self, progress: Progress) {
        match progress {
            Progress::Retry {
                attempt,
                delay,
                error,
                limit,
                reason,
            } => {
                let mut owner = lock(&self.inner);
                if let Err(error) = self.finish_thinking_locked(&mut owner, true) {
                    self.latch_thinking_error(&mut owner, error);
                    return;
                }
                owner.partial.clear();
                owner.activity = format!(
                    "Retrying (attempt {attempt}, {:.1}s backoff): {error}",
                    delay.as_secs_f64()
                );
                let retry = ev_protocol::ProviderRetry {
                    id: Some(new_id()),
                    attempt,
                    limit,
                    delay_ms: delay.as_millis().try_into().unwrap_or(u64::MAX),
                    reason,
                };
                owner.provider_retry = Some((retry.clone(), Instant::now()));
                let live = frame(
                    "live",
                    "live",
                    json!({"lineage":owner.journal.lineage,"controller":owner.controller,"status":{"activity":owner.activity,"provider_retry":retry},"text":""}),
                );
                self.broadcast(&mut owner, live);
                self.summary_changed();
                self.changed.notify_all();
            }
            Progress::Thinking => self.activity("thinking"),
            Progress::Reasoning(delta) => self.reasoning(&delta, Instant::now()),
            Progress::Text(delta) => {
                let mut owner = lock(&self.inner);
                if let Err(error) = self.finish_thinking_locked(&mut owner, false) {
                    self.latch_thinking_error(&mut owner, error);
                    return;
                }
                owner.provider_retry = None;
                let offset = owner.partial.len();
                owner.partial.push_str(&delta);
                if lock(&self.subscribers).senders.is_empty() {
                    return;
                }
                // moved in: `json!` would copy both strings.
                let mut text = json!({"offset":offset});
                text["turn"] = owner.state.turn.clone().unwrap_or_default().into();
                text["delta"] = delta.into();
                self.broadcast(&mut owner, frame("text", "text", text));
            }
        }
    }

    fn latch_thinking_error(&self, owner: &mut Inner, error: SessionError) {
        owner.broken.get_or_insert(error);
        if let Some(cancel) = &owner.cancel {
            cancel.store(true, Ordering::Release);
        }
        self.changed.notify_all();
    }

    /// Capture a reasoning delta that arrived at `now`.
    pub(crate) fn reasoning(&self, delta: &str, now: Instant) {
        let mut owner = lock(&self.inner);
        if let Err(error) = self.capture_thinking(&mut owner, delta, now) {
            self.latch_thinking_error(&mut owner, error);
        }
    }

    fn capture_thinking(&self, owner: &mut Inner, delta: &str, now: Instant) -> Result<()> {
        self.admit_append(owner)?;
        if delta.is_empty() || owner.state.turn.is_none() {
            return Ok(());
        }
        if owner.state.view.thinking.is_none() && owner.state.view.thinking_budget.exhausted() {
            return Ok(());
        }
        let open = owner.thinking.get_or_insert_with(|| OpenThinking {
            segment: new_id(),
            started: now,
            truncated: false,
            pending: String::new(),
            flushed: None,
        });
        if open.truncated {
            return Ok(());
        }
        open.pending.push_str(delta);
        // the first text of a burst is journaled at once; what follows
        // waits for the window or a full record.
        let due = open.pending.len() >= ev_protocol::THINKING_DELTA_BYTES
            || open
                .flushed
                .is_none_or(|at| now.saturating_duration_since(at) >= THINKING_WINDOW);
        if !due {
            return Ok(());
        }
        open.flushed = Some(now);
        self.flush_thinking(owner)
    }

    /// Journal the open segment's pending text, in records within the
    /// record limit and the byte budgets, cut on a character boundary.
    /// Text that a spent budget cuts is dropped and the segment marked.
    /// Text that a failed or refused write leaves unwritten stays pending.
    fn flush_thinking(&self, owner: &mut Inner) -> Result<()> {
        let Some(open) = owner
            .thinking
            .as_mut()
            .filter(|open| !open.pending.is_empty())
        else {
            return Ok(());
        };
        let segment = open.segment.clone();
        let mut text = std::mem::take(&mut open.pending);
        let mut rest = text.as_str();
        let mut result = Ok(());
        while !rest.is_empty() {
            let view = &owner.state.view;
            let state = view.thinking.as_ref();
            let room = (ev_protocol::THINKING_BYTES - state.map_or(0, |s| s.bytes))
                .min(ev_protocol::THINKING_TURN_BYTES - view.thinking_budget.bytes);
            if state.is_some_and(|s| s.events >= ev_protocol::THINKING_EVENTS)
                || view.thinking_budget.events >= ev_protocol::THINKING_TURN_EVENTS
            {
                break;
            }
            let end = rest.floor_char_boundary(ev_protocol::THINKING_DELTA_BYTES.min(room));
            if end == 0 {
                break;
            }
            let record = json!({"op":"delta","turn":owner.state.turn,"segment":segment,"delta":&rest[..end]});
            if let Err(error) =
                self.append(owner, "thinking", "thinking", record, AppendClass::Normal)
            {
                // a record whose write is uncertain is the journal's to repair.
                if owner.journal.pending() {
                    rest = &rest[end..];
                }
                result = Err(error);
                break;
            }
            rest = &rest[end..];
        }
        let left = rest.len();
        if let Some(open) = owner.thinking.as_mut() {
            if result.is_ok() {
                // a spent budget cut the rest.
                open.truncated |= left > 0;
                text.clear();
            } else {
                // text from earlier deltas must outlive a failed write: the
                // segment's end journals what was not written.
                text.drain(..text.len() - left);
            }
            open.pending = text;
        }
        result
    }

    pub(crate) fn finish_thinking_locked(
        &self,
        owner: &mut Inner,
        interrupted: bool,
    ) -> Result<()> {
        self.admit_append(owner)?;
        let Some(open) = owner.state.view.thinking.as_ref() else {
            owner.thinking = None;
            return Ok(());
        };
        let segment = open.segment.clone();
        // the pending text is journaled before the record that ends it, and
        // within the normal size limit: the headroom past it belongs to the
        // records that close the segment and the turn.
        if owner
            .thinking
            .as_ref()
            .is_some_and(|thinking| thinking.segment == segment)
            && let Err(error) = self.flush_thinking(owner)
        {
            // an uncertain write is repaired before the segment can end; the
            // text after it stays pending for the end that follows.
            if owner.journal.pending() {
                return Err(error);
            }
            // an end must not fail for its text: what was refused is cut.
            if let Some(thinking) = owner.thinking.as_mut() {
                thinking.truncated = true;
                thinking.pending.clear();
            }
        }
        let runtime = owner
            .thinking
            .as_ref()
            .filter(|thinking| thinking.segment == segment);
        let truncated = runtime.is_some_and(|thinking| thinking.truncated)
            || owner.state.view.thinking_budget.exhausted();
        let turn = owner.state.turn.clone().unwrap_or_default();
        let interrupted = interrupted
            || runtime.is_none()
            || owner
                .cancel
                .as_ref()
                .is_some_and(|cancel| cancel.load(Ordering::Acquire));
        let duration = runtime.filter(|_| !interrupted).map(|thinking| {
            u64::try_from(thinking.started.elapsed().as_millis()).unwrap_or(u64::MAX)
        });
        self.append(owner, "thinking", "thinking", json!({"op":"end","turn":turn,"segment":segment,"duration_ms":duration,"truncated":truncated,"interrupted":interrupted}), AppendClass::Finalization)?;
        owner.thinking = None;
        Ok(())
    }

    pub(super) fn finish_thinking(&self, interrupted: bool) -> Result<()> {
        let mut owner = lock(&self.inner);
        match self.finish_thinking_locked(&mut owner, interrupted) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.latch_thinking_error(&mut owner, error.clone());
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests;
