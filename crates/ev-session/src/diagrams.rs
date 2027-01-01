//! Bounded visual repair uses the viewer validator and tool-free provider calls.
use crate::journal::AppendClass;
use crate::{Result, Session, Value, clip, json, lock, text};
use ev_protocol::authority::ReplayTarget;
use ev_protocol::model::{ReasoningEffort, Usage};
use ev_validate::Block;
use sha2::{Digest as _, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The most repairs a turn requests, over all its diagrams.
const MAX_ATTEMPTS: usize = 2;
const MAX_SOURCE: usize = 2 << 20;
const MAX_DIAGNOSTIC: usize = 4096;

/// The repairs of one message's diagrams.
struct Repairs<'a> {
    session: &'a Arc<Session>,
    provider: &'a dyn ev_provider::Provider,
    replay: ReplayTarget<'a>,
    reasoning_base: Option<ReasoningEffort>,
    cancel: &'a AtomicBool,
    turn: String,
    message_seq: u64,
    /// The message's text, by its digest.
    target: String,
    /// The repairs this turn has requested.
    attempts: usize,
    usage: Usage,
}

/// What came of asking for one repair.
enum Repair {
    Corrected,
    /// The replacement is a diagram too, with an error of its own.
    Invalid(Block),
    Stopped,
}

impl Repairs<'_> {
    fn interrupted(&self) -> bool {
        self.session.repair_interrupted(self.cancel)
    }

    fn run(&mut self, blocks: Vec<Block>) -> Result<()> {
        for block in blocks.into_iter().filter(|block| !block.error.is_empty()) {
            if !self.repair(block)? {
                break;
            }
        }
        Ok(())
    }

    /// Repair `block`; whether the next one may be tried.
    fn repair(&mut self, mut block: Block) -> Result<bool> {
        if block.source.len() > MAX_SOURCE {
            let diagnostic = "diagram source exceeds the 2 MiB repair limit";
            self.unavailable(block.index, &block.language, diagnostic)?;
            return Ok(false);
        }
        while self.attempts < MAX_ATTEMPTS && !self.interrupted() {
            self.attempts += 1;
            match self.request(&block)? {
                Repair::Corrected => return Ok(true),
                Repair::Invalid(next) if next.source != block.source => {
                    block.source = next.source;
                    block.error = next.error;
                }
                Repair::Invalid(_) | Repair::Stopped => break,
            }
        }
        Ok(false)
    }

    fn request(&mut self, block: &Block) -> Result<Repair> {
        let mut repair = self.event(block.index, &block.language, self.attempts);
        repair["status"] = json!("requested");
        repair["source"] = json!(block.source);
        repair["diagnostic"] = json!(clip(&block.error, MAX_DIAGNOSTIC));
        self.session.repair_event(repair.clone())?;
        // a repair offers no tool, and its prompt instructs about none.
        let (mut request, record_end) = self.session.request_without_tools(self.replay);
        request.reasoning_base = self.reasoning_base;
        request.single_attempt = true;
        request.max_output_tokens = Some(4096);
        self.session.capture_prompt(&request, "diagram")?;
        if self.interrupted() {
            let diagnostic = "diagram repair interrupted before provider dispatch";
            return self.end(repair, "stopped", diagnostic);
        }
        self.session.activity("repairing diagram");
        let started = crate::now();
        let start = std::time::Instant::now();
        let response = self
            .session
            .complete_repair(self.provider, &request, self.cancel);
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                self.usage.add(error.usage());
                let status = if self.interrupted() {
                    "stopped"
                } else {
                    "unavailable"
                };
                let diagnostic = "diagram repair provider request failed or was interrupted";
                return self.end(repair, status, diagnostic);
            }
        };
        self.usage.add(response.usage);
        if self.interrupted() {
            let diagnostic = "diagram repair interrupted by cancellation or steering";
            return self.end(repair, "stopped", diagnostic);
        }
        let mut message = response.message;
        let rejected = message.role != "assistant"
            || !message.tool_calls.is_empty()
            || !message.attachments.is_empty();
        // rejected calls and provider replay state must never enter later requests.
        message.tool_calls.clear();
        message.replay = None;
        message.attachments.clear();
        message.role = "assistant".into();
        message.phase.clear();
        if message.text.trim().is_empty() {
            message.text = "[harness: diagram repair returned no replacement]".into();
        }
        let mut recorded = serde_json::to_value(&message)?;
        recorded["call"] = crate::runtime::model_call(
            &started,
            start.elapsed(),
            self.provider.model(),
            &response.stats,
            response.usage,
        );
        recorded["call"]["record_end"] = json!(record_end);
        let replacement_seq = self.session.record_with_sequence(recorded)?;
        let replacement = validate(message.text)
            .ok()
            .and_then(|blocks| <[Block; 1]>::try_from(blocks).ok())
            .map(|[replacement]| replacement)
            .filter(|replacement| !rejected && replacement.language == block.language);
        if replacement
            .as_ref()
            .is_some_and(|replacement| replacement.error.is_empty())
        {
            repair["status"] = json!("corrected");
            repair["replacement_seq"] = json!(replacement_seq);
            self.session.repair_event(repair)?;
            return Ok(Repair::Corrected);
        }
        let stopped = self.end(
            repair,
            "stopped",
            "repair must return one valid closed fence in the original language without tools",
        )?;
        Ok(replacement.map_or(stopped, Repair::Invalid))
    }

    /// Record that `repair` ended without a correction.
    fn end(&self, mut repair: Value, status: &str, diagnostic: &str) -> Result<Repair> {
        repair["status"] = json!(status);
        repair["diagnostic"] = json!(diagnostic);
        self.session.repair_event(repair)?;
        Ok(Repair::Stopped)
    }

    /// Record a diagram that no repair can be requested for.
    fn unavailable(&self, index: usize, language: &str, diagnostic: &str) -> Result<()> {
        let attempt = (self.attempts + 1).min(MAX_ATTEMPTS);
        self.end(
            self.event(index, language, attempt),
            "unavailable",
            clip(diagnostic, MAX_DIAGNOSTIC),
        )?;
        Ok(())
    }

    fn event(&self, index: usize, language: &str, attempt: usize) -> Value {
        json!({
            "turn":self.turn, "target":self.target, "message_seq":self.message_seq,
            "block":index, "language":language, "attempt":attempt
        })
    }
}

fn validate(markdown: String) -> std::result::Result<Vec<Block>, String> {
    ev_validate::check(&ev_validate::Request {
        version: ev_validate::VERSION,
        markdown,
    })
    .map(|response| response.blocks)
}

impl Session {
    /// Repair at most two visual blocks per turn, preserving every outcome in the journal.
    pub(crate) fn repair_diagrams(
        self: &Arc<Self>,
        provider: &dyn ev_provider::Provider,
        replay: ReplayTarget<'_>,
        reasoning_base: Option<ReasoningEffort>,
        message_seq: u64,
        markdown: &str,
        cancel: &AtomicBool,
    ) -> Result<Usage> {
        if self.repair_interrupted(cancel) {
            return Ok(Usage::default());
        }
        let blocks = validate(markdown.into());
        if matches!(&blocks, Ok(blocks) if blocks.iter().all(|block| block.error.is_empty())) {
            return Ok(Usage::default());
        }
        let Some((turn, attempts)) = self.requested_repairs() else {
            return Ok(Usage::default());
        };
        let mut repairs = Repairs {
            session: self,
            provider,
            replay,
            reasoning_base,
            cancel,
            turn,
            message_seq,
            target: format!("{:x}", Sha256::digest(markdown.as_bytes())),
            attempts,
            usage: Usage::default(),
        };
        let result = match blocks {
            Ok(blocks) => repairs.run(blocks),
            Err(error) => repairs.unavailable(1, "mermaid", &error),
        };
        if let Err(error) = result {
            lock(&self.inner).recovery_usage.add(repairs.usage);
            return Err(error);
        }
        Ok(repairs.usage)
    }

    /// The open turn and how many repairs it requested, unless its last one
    /// ended them.
    fn requested_repairs(&self) -> Option<(String, usize)> {
        let owner = lock(&self.inner);
        let turn = owner.state.turn.clone()?;
        let mut attempts = 0;
        let mut last = None;
        for event in owner.journal.turn_mentioning("\"diagram.repair\"") {
            let repair = &event["diagram_repair"];
            if text(&event, "type") != "diagram.repair" || text(repair, "turn") != turn {
                continue;
            }
            let status = text(repair, "status");
            attempts += usize::from(status == "requested");
            last.get_or_insert_with(|| status.to_owned());
        }
        let ended = matches!(last.as_deref(), Some("stopped" | "unavailable"));
        (!ended).then_some((turn, attempts))
    }

    fn complete_repair(
        self: &Arc<Self>,
        provider: &dyn ev_provider::Provider,
        request: &ev_provider::Request,
        cancel: &AtomicBool,
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        let linked = AtomicBool::new(false);
        let finished = AtomicBool::new(false);
        std::thread::scope(|scope| {
            // interrupts and steering input signal `changed`; the recheck
            // covers a flag set without a signal.
            scope.spawn(|| {
                let mut owner = lock(&self.inner);
                while !finished.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire) || crate::runtime::steering(&owner) {
                        linked.store(true, Ordering::Release);
                        drop(owner);
                        ev_provider::wake_cancelled();
                        return;
                    }
                    owner = self
                        .changed
                        .wait_timeout(owner, crate::RECHECK)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0;
                }
            });
            // also ends the watcher while unwinding a provider panic.
            let _finish = Finish(self, &finished);
            if self.repair_interrupted(cancel) {
                linked.store(true, Ordering::Release);
            }
            let _regime = crate::timing::enter(crate::timing::Regime::Model);
            provider.complete(request, &linked, &mut |_| {})
        })
    }
    fn repair_interrupted(&self, cancel: &AtomicBool) -> bool {
        cancel.load(Ordering::Acquire) || self.pending_steer()
    }
    fn repair_event(&self, repair: Value) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.append(
            &mut owner,
            "diagram.repair",
            "diagram_repair",
            repair,
            AppendClass::Normal,
        )
    }
}
/// Ends a repair's watcher: it checks `finished` under the session's lock
/// before each wait.
struct Finish<'a>(&'a Session, &'a AtomicBool);
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.1.store(true, Ordering::Release);
        let _owner = lock(&self.0.inner);
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests;
