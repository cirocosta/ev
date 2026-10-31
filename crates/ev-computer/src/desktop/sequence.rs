//! Parent-owned input bookkeeping survives termination of a stalled native helper.
use super::{Context, Failure, Result};
use crate::Input;
use serde_json::{Value, json};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
pub(super) fn deliver(
    events: Vec<Input>,
    cx: &Context<'_>,
    mut post: impl FnMut(&Input, bool, &Context<'_>) -> Result<()>,
) -> Result<Value> {
    let mut held = Vec::<Input>::new();
    let mut delivered = 0;
    let result = (|| {
        for input in events {
            cx.check()?;
            let down = input.release().is_some();
            if down {
                held.push(input.clone());
            }
            if let Err(error) = post(&input, false, cx) {
                if down && error.delivery == "not_delivered" {
                    held.pop();
                }
                return Err(error);
            }
            delivered += 1;
            if held.last().and_then(Input::release).is_some_and(|r| {
                r.kind == input.kind && r.key == input.key && r.button == input.button
            }) {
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
    for (index, input) in held.iter().enumerate().rev() {
        if let Some(mut release) = input.release() {
            release.flags = if index > 0 { held[index - 1].flags } else { 0 };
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
        });
    }
    result.map_err(|mut e| {
        if delivered > 0 {
            e.delivery = "uncertain";
        }
        e
    })?;
    Ok(
        json!({"delivery":"delivered_unverified","retry_safe":false,"posts_delivered":delivered,"cleanup":"complete"}),
    )
}
