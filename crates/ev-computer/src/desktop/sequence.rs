//! Parent-owned input bookkeeping survives termination of a stalled native helper.
use super::{Context, Failure, Result};
use crate::Input;
use serde_json::{Value, json};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// one held input and where its cleanup release goes. the anchor is the down
/// point; the cleanup point advances as later pointer positions land so a
/// cancelled gesture releases the button where the gesture actually is.
struct Held {
    event: Input,
    anchor: crate::Point,
    cleanup_point: crate::Point,
    /// a waypoint moved while this button was down. only a drag's rejected
    /// release is a guarded drop: a plain click's rejected up is not one,
    /// so the anchor-snap message must not fire for it.
    drag: bool,
}

/// pointer-position events move the release point while a button is held.
fn advances(input: &Input) -> bool {
    matches!(input.kind.as_str(), "move" | "drag")
}

#[allow(clippy::too_many_lines)] // keep the complete advance/reject classification together.
pub(super) fn deliver(
    events: Vec<Input>,
    cx: &Context<'_>,
    mut post: impl FnMut(&Input, bool, &Context<'_>) -> Result<()>,
) -> Result<Value> {
    let mut held = Vec::<Held>::new();
    let mut delivered = 0;
    let mut rejected_drop = false;
    // waypoints that never landed but did not stop the gesture; the envelope
    // reports the gap so a caller can weigh what the drop actually traversed.
    let mut skipped = 0usize;
    let result = (|| {
        for input in events {
            // deadline/cancellation between events says nothing about any event;
            // keep the last confirmed release point.
            cx.check()?;
            let down = input.release().is_some();
            if down {
                held.push(Held {
                    event: input.clone(),
                    anchor: input.point,
                    cleanup_point: input.point,
                    drag: false,
                });
            }
            if let Err(error) = post(&input, false, cx) {
                // a timeout or cancellation before a send proves nothing about the event.
                let interrupted = matches!(error.code, "TIMEOUT" | "CANCELLED");
                let in_stream = held
                    .last()
                    .and_then(|h| h.event.release())
                    .is_some_and(|r| {
                        r.kind == input.kind && r.key == input.key && r.button == input.button
                    });
                if error.delivery == "not_delivered" && !interrupted && in_stream {
                    let drag = held.last().is_some_and(|h| h.drag);
                    if drag {
                        // the guarded drop was rejected: the button is still down, so
                        // cancel the drag at the anchor instead of the last waypoint.
                        rejected_drop = true;
                        if let Some(entry) = held.last_mut() {
                            entry.cleanup_point = entry.anchor;
                        }
                    }
                    return Err(error);
                }
                if error.delivery == "not_delivered" {
                    if down {
                        held.pop();
                    } else if !interrupted && !held.is_empty() && advances(&input) {
                        // a waypoint that never landed: keep dispatching the gesture
                        // and leave the release point at the last confirmed position.
                        skipped += 1;
                        if let Some(entry) = held.last_mut() {
                            entry.drag = true;
                        }
                        continue;
                    }
                    return Err(error);
                }
                // possibly landed: the release point follows the furthest known position.
                if !held.is_empty()
                    && advances(&input)
                    && let Some(entry) = held.last_mut()
                {
                    entry.cleanup_point = input.point;
                    entry.drag = true;
                }
                return Err(error);
            }
            delivered += 1;
            if !held.is_empty()
                && advances(&input)
                && let Some(entry) = held.last_mut()
            {
                entry.cleanup_point = input.point;
                entry.drag = true;
            }
            if held
                .last()
                .and_then(|h| h.event.release())
                .is_some_and(|r| {
                    r.kind == input.kind && r.key == input.key && r.button == input.button
                })
            {
                held.pop();
            }
        }
        Ok(())
    })();
    let cancel = AtomicBool::new(false);
    let cleanup_end = Instant::now() + Duration::from_secs(2);
    let slots = u32::try_from(held.len()).unwrap_or(u32::MAX).max(1);
    // reserve transport reaping time so a stalled release cannot consume every later key's chance.
    let release_budget =
        (Duration::from_secs(2) / slots).saturating_sub(Duration::from_millis(250));
    let mut cleanup_failures = 0;
    for (index, entry) in held.iter().enumerate().rev() {
        if let Some(mut release) = entry.event.release() {
            release.flags = if index > 0 {
                held[index - 1].event.flags
            } else {
                0
            };
            release.point = entry.cleanup_point;
            let cleanup = Context {
                cancelled: &cancel,
                deadline: (Instant::now() + release_budget).min(cleanup_end),
            };
            if post(&release, true, &cleanup).is_err() {
                cleanup_failures += 1;
            }
        }
    }
    if cleanup_failures > 0 {
        return Err(Failure {
            code: "ACTION_FAILED",
            message: format!(
                "{}; {cleanup_failures} input releases failed after {delivered} confirmed posts; held state uncertain",
                result.as_ref().err().map_or("input completed", |e| e.code)
            ),
            delivery: "uncertain",
            reset: true,
            details: None,
            posts: Some(delivered),
        });
    }
    result.map_err(|mut e| {
        if rejected_drop {
            e.message = format!(
                "{}; guarded drop rejected after {delivered} confirmed posts; button released at the drag anchor",
                e.message
            );
        }
        if delivered > 0 {
            e.delivery = "uncertain";
            e.posts = Some(delivered);
        }
        e
    })?;
    let mut envelope = json!({"delivery":"delivered_unverified","retry_safe":false,"posts_delivered":delivered,"cleanup":"complete"});
    if skipped > 0 {
        envelope["skipped_waypoints"] = skipped.into();
    }
    Ok(envelope)
}
