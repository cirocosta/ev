//! Bounded visual repair uses the viewer validator and tool-free provider calls.
use crate::journal::AppendClass;
use crate::{Result, Session, Settings, clip, json, lock, text};
use ev_protocol::model::{ReasoningEffort, Usage};
use sha2::{Digest as _, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Session {
    /// Repair at most two visual blocks per turn, preserving every outcome in the journal.
    #[expect(
        clippy::too_many_lines,
        reason = "one bounded repair transaction keeps outcome and usage accounting together"
    )]
    pub(crate) fn repair_diagrams(
        self: &Arc<Self>,
        provider: &dyn ev_provider::Provider,
        settings: &Settings,
        reasoning_base: Option<ReasoningEffort>,
        message_seq: u64,
        markdown: &str,
        cancel: &AtomicBool,
    ) -> Result<Usage> {
        let mut usage = Usage::default();
        let outcome = (|| -> Result<()> {
            if self.repair_interrupted(cancel) {
                return Ok(());
            }
            let validation = ev_validate::check(&ev_validate::Request {
                version: ev_validate::VERSION,
                markdown: markdown.into(),
            });
            if validation
                .as_ref()
                .is_ok_and(|result| result.blocks.iter().all(|block| block.error.is_empty()))
            {
                return Ok(());
            }
            let (turn, mut attempt) = {
                let owner = lock(&self.inner);
                let Some(turn) = owner.state.turn.clone() else {
                    return Ok(());
                };
                let mut attempts = 0;
                let mut stopped = None;
                for event in owner
                    .journal
                    .records(0)
                    .rev()
                    .take_while(|event| text(event, "type") != "turn.start")
                    .filter(|event| {
                        text(event, "type") == "diagram.repair"
                            && text(&event["diagram_repair"], "turn") == turn
                    })
                {
                    let status = text(&event["diagram_repair"], "status");
                    stopped.get_or_insert(matches!(status, "stopped" | "unavailable"));
                    attempts += usize::from(status == "requested");
                }
                if stopped == Some(true) {
                    return Ok(());
                }
                (turn, attempts)
            };
            let target = format!("{:x}", Sha256::digest(markdown.as_bytes()));
            let blocks = match validation {
                Ok(result) => result.blocks,
                Err(error) => {
                    let repair = json!({"turn":turn,"target":target,"message_seq":message_seq,"block":1,"language":"mermaid","attempt":(attempt+1).min(2),"status":"unavailable","diagnostic":clip(&error,4096)});
                    self.repair_event(repair)?;
                    return Ok(());
                }
            };
            for block in blocks.into_iter().filter(|block| !block.error.is_empty()) {
                if block.source.len() > 2 << 20 {
                    self.repair_event(json!({"turn":turn,"target":target,"message_seq":message_seq,"block":block.index,"language":block.language,"attempt":(attempt+1).min(2),"status":"unavailable","diagnostic":"diagram source exceeds the 2 MiB repair limit"}))?;
                    return Ok(());
                }
                let mut source = block.source;
                let mut diagnostic = block.error;
                loop {
                    if attempt >= 2 || self.repair_interrupted(cancel) {
                        return Ok(());
                    }
                    attempt += 1;
                    let mut repair = json!({"turn":turn,"target":target,"message_seq":message_seq,"block":block.index,"language":block.language,"attempt":attempt,"status":"requested","source":source,"diagnostic":clip(&diagnostic,4096)});
                    self.repair_event(repair.clone())?;
                    // a repair offers no tool, and its prompt instructs about none.
                    let (mut request, record_end) =
                        self.request_without_tools(&settings.provider, provider.model());
                    request.reasoning_base = reasoning_base;
                    request.single_attempt = true;
                    request.max_output_tokens = Some(4096);
                    self.capture_prompt(&request, "diagram")?;
                    if self.repair_interrupted(cancel) {
                        repair["status"] = json!("stopped");
                        repair["diagnostic"] =
                            json!("diagram repair interrupted before provider dispatch");
                        self.repair_event(repair)?;
                        return Ok(());
                    }
                    self.activity("repairing diagram");
                    let started = crate::now();
                    let start = std::time::Instant::now();
                    let response = self.complete_repair(provider, &request, cancel);
                    let response = match response {
                        Ok(response) => response,
                        Err(error) => {
                            usage.add(error.usage());
                            repair["status"] = json!(if self.repair_interrupted(cancel) {
                                "stopped"
                            } else {
                                "unavailable"
                            });
                            repair["diagnostic"] =
                                json!("diagram repair provider request failed or was interrupted");
                            self.repair_event(repair)?;
                            return Ok(());
                        }
                    };
                    usage.add(response.usage);
                    if self.repair_interrupted(cancel) {
                        repair["status"] = json!("stopped");
                        repair["diagnostic"] =
                            json!("diagram repair interrupted by cancellation or steering");
                        self.repair_event(repair)?;
                        return Ok(());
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
                        provider.model(),
                        &response.stats,
                        response.usage,
                    );
                    recorded["call"]["record_end"] = json!(record_end);
                    let replacement = self.record_with_sequence(recorded)?;
                    let checked = ev_validate::check(&ev_validate::Request {
                        version: ev_validate::VERSION,
                        markdown: message.text,
                    });
                    let checked = checked
                        .ok()
                        .filter(|result| result.blocks.len() == 1)
                        .and_then(|result| result.blocks.into_iter().next())
                        .filter(|candidate| candidate.language == block.language);
                    let corrected = !rejected
                        && checked
                            .as_ref()
                            .is_some_and(|candidate| candidate.error.is_empty());
                    repair["status"] = json!(if corrected { "corrected" } else { "stopped" });
                    if corrected {
                        repair["replacement_seq"] = json!(replacement);
                    } else {
                        repair["diagnostic"] = json!(
                            "repair must return one valid closed fence in the original language without tools"
                        );
                    }
                    self.repair_event(repair)?;
                    if corrected {
                        break;
                    }
                    let Some(next) = checked.filter(|candidate| {
                        !rejected && !candidate.error.is_empty() && candidate.source != source
                    }) else {
                        return Ok(());
                    };
                    source = next.source;
                    diagnostic = next.error;
                }
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => Ok(usage),
            Err(error) => {
                lock(&self.inner).recovery_usage.add(usage);
                Err(error)
            }
        }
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
    fn repair_event(&self, repair: serde_json::Value) -> Result<()> {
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
