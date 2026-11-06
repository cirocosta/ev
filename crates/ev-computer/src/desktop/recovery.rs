//! Probe-based strand recovery for `release_input`: read the OS-wide
//! held-input state, release what it reports, and re-probe once. The probe
//! reads global state, so recovery works when the parent's ledger knowledge
//! is gone (ev restart, subagent boundary).

use super::{Context, Failure, Result};
use serde_json::{Value, json};

/// releases per call: beyond this the pass stops and the re-probe reports
/// what remains, so a wedged device cannot pin the request to its deadline.
const MAX_RELEASES: usize = 40;

/// one held control with the synthesized release that clears it.
pub(super) struct HeldControl {
    /// envelope label: a modifier name, `button N`, or `key N`.
    pub name: String,
    pub release: crate::Input,
}

/// the probe's report: controls this call releases, plus held input it
/// deliberately does not release and reports to the caller instead, and
/// stranded state no release can clear.
pub(super) struct HeldProbe {
    pub controls: Vec<HeldControl>,
    pub reported: Vec<String>,
    /// unmatched held state (Linux pointer-mask bits with no known control):
    /// never releasable, so its presence must read as still-held, never as a
    /// clean desktop.
    pub stranded: Vec<String>,
}

/// strand recovery: probe, release at most [`MAX_RELEASES`] controls in one
/// pass, then re-probe exactly once. A clean entry probe is a verified no-op;
/// input still held after the pass fails the call with `uncertain` and
/// `reset`, because the desktop is not back to a known state. Held state no
/// release can clear (unmatched probe bits) fails the same way, entry probe
/// or re-probe.
pub(super) fn recover(
    cx: &Context<'_>,
    mut call: impl FnMut(&str, Value, bool) -> Result<Value>,
    parse: impl Fn(&Value) -> Result<HeldProbe>,
) -> Result<Value> {
    let held = probe(&mut call, &parse)?;
    if held.controls.is_empty() {
        if !held.stranded.is_empty() {
            // unmatched state no release can clear: still-held semantics even
            // though this call posted nothing and no re-probe can change the
            // answer.
            return Err(Failure {
                code: "ACTION_FAILED",
                message: format!("input still held: {}", held.stranded.join(", ")),
                delivery: "uncertain",
                reset: true,
                details: None,
                posts: None,
            });
        }
        if held.reported.is_empty() {
            // mirror of check/uncheck's already_satisfied: a clean probe is a
            // verified no-op, not a dispatch to retry.
            return Ok(
                json!({"delivery":"not_delivered","retry_safe":true,"already_released":true}),
            );
        }
        // nothing this call may release; no post happened, so no re-probe is
        // needed to describe the state the probe just read.
        return Ok(
            json!({"delivery":"not_delivered","retry_safe":true,"unreleased":held.reported}),
        );
    }
    let mut released = Vec::<String>::new();
    let mut posts = 0usize;
    let pass = (|| -> Result<()> {
        for control in held.controls.iter().take(MAX_RELEASES) {
            // deadline/cancellation before a send proves nothing about it.
            cx.check()?;
            call("release_event", json!({"input": control.release}), true)?;
            posts += 1;
            released.push(control.name.clone());
        }
        Ok(())
    })();
    if let Err(mut error) = pass {
        // confirmed releases already landed: the failure describes state.
        if posts > 0 {
            error.delivery = "uncertain";
            error.posts = Some(posts);
        }
        return Err(error);
    }
    let remaining = match probe(&mut call, &parse) {
        Ok(remaining) => remaining,
        Err(mut error) => {
            // the releases were confirmed; losing their verification is still
            // a failure after confirmed posts.
            error.delivery = "uncertain";
            error.posts = Some(posts);
            return Err(error);
        }
    };
    if !remaining.controls.is_empty() || !remaining.stranded.is_empty() {
        let names = remaining
            .controls
            .iter()
            .map(|control| control.name.clone())
            .chain(remaining.reported.iter().cloned())
            .chain(remaining.stranded.iter().cloned())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Failure {
            code: "ACTION_FAILED",
            message: format!("input still held after {posts} releases: {names}"),
            delivery: "uncertain",
            reset: true,
            details: None,
            posts: Some(posts),
        });
    }
    let mut data = json!({"delivery":"delivered_unverified","retry_safe":false,"released":released,"posts_delivered":posts,"cleanup":"complete"});
    if !remaining.reported.is_empty() {
        // held input the pass intentionally left alone stays visible; the
        // re-probe's report, not the entry one, describes the desktop now.
        data["unreleased"] = json!(remaining.reported);
    }
    Ok(data)
}

fn probe(
    call: &mut impl FnMut(&str, Value, bool) -> Result<Value>,
    parse: &impl Fn(&Value) -> Result<HeldProbe>,
) -> Result<HeldProbe> {
    parse(&call("held", json!({}), false)?)
}

/// macos virtual keycodes for the modifiers the helper reports by name;
/// `input::modifier` owns the same press-chord codes. fn is release-only:
/// no press chord maps it, but a stuck fn key is reportable and clearable.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // the macos backend's parse
fn macos_modifier_code(name: &str) -> Option<u16> {
    match crate::input::modifier(name) {
        Some((code, _)) => Some(code),
        None if name == "fn" => Some(63),
        None => None,
    }
}
/// parses the macOS helper's `held` reply: `{modifiers:[names],
/// buttons:[indices], keys:[codes], pointer:{x,y}}`. Reported keys are
/// released; reported buttons beyond left/right are not (ev cannot strand
/// them), so they come back as `reported`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // the macos backend's parse
pub(super) fn macos_probe(reply: &Value) -> Result<HeldProbe> {
    let pointer = probe_point(reply)?;
    let mut controls = Vec::new();
    let mut reported = Vec::new();
    for name in string_list(&reply["modifiers"], "modifiers")? {
        let Some(code) = macos_modifier_code(&name) else {
            return Err(Failure::new("INTERNAL", "unknown held modifier name"));
        };
        controls.push(HeldControl {
            name,
            release: crate::Input {
                kind: "key_up".into(),
                // flags 0: recovery cannot know the original chord, and a bare
                // release is what clears the held state.
                flags: 0,
                key: code,
                point: pointer,
                ..Default::default()
            },
        });
    }
    for index in number_list(&reply["buttons"], "buttons")? {
        let name = format!("button {index}");
        if index <= 1 {
            controls.push(HeldControl {
                name,
                release: crate::Input {
                    kind: "up".into(),
                    button: u32::try_from(index)
                        .map_err(|_| Failure::new("INTERNAL", "invalid held button"))?,
                    // a normal single click's state; the original count is unknowable.
                    count: 1,
                    point: pointer,
                    ..Default::default()
                },
            });
        } else {
            reported.push(name);
        }
    }
    for code in number_list(&reply["keys"], "keys")? {
        controls.push(HeldControl {
            name: format!("key {code}"),
            release: crate::Input {
                kind: "key_up".into(),
                flags: 0,
                key: u16::try_from(code)
                    .map_err(|_| Failure::new("INTERNAL", "invalid held key code"))?,
                point: pointer,
                ..Default::default()
            },
        });
    }
    Ok(HeldProbe {
        controls,
        reported,
        stranded: Vec::new(),
    })
}

/// parses the Linux worker's `held` reply: `{modifiers:[names],
/// modifier_keys:[keycodes in the same order], buttons:[X button indices],
/// keys:[pressed non-modifier keycodes], unmatched_bits:[pointer-mask bits
/// no control accounts for], pointer:{x,y}}`. Buttons and modifiers are
/// released; other held keys are conservative v1: reported only, never
/// released. Unmatched bits cannot be released at all, so they strand: they
/// fail with the still-held semantics instead of a clean desktop.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // the linux backend's parse
pub(super) fn linux_probe(reply: &Value) -> Result<HeldProbe> {
    let pointer = probe_point(reply)?;
    let modifiers = string_list(&reply["modifiers"], "modifiers")?;
    let modifier_keys = number_list(&reply["modifier_keys"], "modifier_keys")?;
    if modifiers.len() != modifier_keys.len() {
        return Err(Failure::new(
            "INTERNAL",
            "held probe reply pairs modifiers with keycodes inconsistently",
        ));
    }
    let mut controls = Vec::new();
    for (name, code) in modifiers.into_iter().zip(modifier_keys) {
        controls.push(HeldControl {
            release: crate::Input {
                kind: "key_up".into(),
                flags: 0,
                key: u16::try_from(code)
                    .map_err(|_| Failure::new("INTERNAL", "invalid held modifier keycode"))?,
                point: pointer,
                ..Default::default()
            },
            name,
        });
    }
    for index in number_list(&reply["buttons"], "buttons")? {
        controls.push(HeldControl {
            name: format!("button {index}"),
            release: crate::Input {
                kind: "up".into(),
                button: u32::try_from(index)
                    .map_err(|_| Failure::new("INTERNAL", "invalid held button"))?,
                point: pointer,
                ..Default::default()
            },
        });
    }
    let reported = number_list(&reply["keys"], "keys")?
        .into_iter()
        .map(|code| format!("key {code}"))
        .collect();
    let stranded = number_list(&reply["unmatched_bits"], "unmatched_bits")?
        .into_iter()
        .map(|bit| format!("mask bit {bit}"))
        .collect();
    Ok(HeldProbe {
        controls,
        reported,
        stranded,
    })
}

fn probe_point(reply: &Value) -> Result<crate::Point> {
    let (x, y) = (
        reply["pointer"]["x"].as_f64(),
        reply["pointer"]["y"].as_f64(),
    );
    match (x, y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok(crate::Point { x, y }),
        // releases land at the current pointer position; a fabricated point
        // would deliver the release somewhere the gesture never was.
        _ => Err(Failure::new("INTERNAL", "held probe reply lacks pointer")),
    }
}

fn string_list(value: &Value, what: &str) -> Result<Vec<String>> {
    let rows = value
        .as_array()
        .ok_or_else(|| Failure::new("INTERNAL", format!("held probe reply lacks {what}")))?;
    rows.iter()
        .map(|row| {
            row.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Failure::new("INTERNAL", format!("held probe {what} is malformed")))
        })
        .collect()
}

fn number_list(value: &Value, what: &str) -> Result<Vec<u64>> {
    let rows = value
        .as_array()
        .ok_or_else(|| Failure::new("INTERNAL", format!("held probe reply lacks {what}")))?;
    rows.iter()
        .map(|row| {
            row.as_u64()
                .ok_or_else(|| Failure::new("INTERNAL", format!("held probe {what} is malformed")))
        })
        .collect()
}
