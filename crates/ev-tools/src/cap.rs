//! Bounding what a tool returns to [`MAX_OUTPUT`].
use crate::{MAX_OUTPUT, ToolResult};
use serde_json::Value;

/// A shell observation within `limit`, its output cut rather than its JSON,
/// so that it still reads as an observation; `None` when `text` is not one.
/// `written` is what [`cap_output`] counts an omission against.
pub(crate) fn cap_observation(text: &str, written: u64, limit: usize) -> Option<String> {
    let mut observation: serde_json::Map<String, Value> = serde_json::from_str(text).ok()?;
    let output = observation.get_mut("output")?.take();
    let output = output.as_str()?;
    observation.insert("truncated".into(), Value::Bool(true));
    // escaping lengthens the output by an amount known only once written:
    // up to six times, so scale rather than subtract the excess. Each pass
    // must cut more, so a budget starts no larger than the output.
    let mut budget = limit.min(output.len());
    loop {
        let capped = cap_output(output, budget, written);
        observation.insert("output".into(), Value::String(capped));
        let capped = serde_json::to_string(&observation).ok()?;
        if capped.len() <= limit {
            return Some(capped);
        }
        if budget == 0 {
            return None;
        }
        budget = (budget * limit / capped.len()).saturating_sub(64);
    }
}

pub(crate) fn cap(mut result: ToolResult) -> ToolResult {
    if result.text.len() > MAX_OUTPUT {
        let full = std::mem::take(&mut result.text);
        cap_text(&mut result, &full);
    }
    result
}

/// Sets the result's text to `full` within [`MAX_OUTPUT`]. Only a shell
/// observation carries shell facts: `shell list` has none and is not one.
pub(crate) fn cap_text(result: &mut ToolResult, full: &str) {
    let shell = result.facts.as_mut().and_then(|f| f.shell.as_mut());
    result.text = shell
        .as_ref()
        .and_then(|s| cap_observation(full, s.output_bytes, MAX_OUTPUT))
        .unwrap_or_else(|| cap_at(full, MAX_OUTPUT));
    if let Some(s) = shell {
        s.truncated = true;
    }
}

pub fn cap_at(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    if limit < 64 {
        return cut(text, limit).into();
    }
    let half = (limit - 64) / 2;
    let head = cut(text, half);
    let tail = text.ceil_char_boundary(text.len() - half);
    format!(
        "{head}\n[{} bytes omitted]\n{}",
        tail - head.len(),
        &text[tail..]
    )
}
/// [`cap_at`] for a shell's output, cut at line boundaries where that
/// keeps at least half of each end. The shell may already have dropped
/// output; the omission counts against `written`, the bytes the command
/// wrote, when both kept ends lie within what the shell kept of each end.
/// A larger cut keeps the shell's marker, so it passes 0 to count only
/// what it drops from `text`, which replacing invalid bytes can lengthen.
fn cap_output(text: &str, limit: usize, written: u64) -> String {
    if text.len() <= limit || limit < 64 {
        return cap_at(text, limit);
    }
    let half = (limit - 64) / 2;
    let mut head = cut(text, half);
    if let Some(end) = head.rfind('\n').filter(|end| *end >= head.len() / 2) {
        head = &head[..=end];
    }
    let mut tail = &text[text.ceil_char_boundary(text.len() - half)..];
    if let Some(end) = tail.find('\n').filter(|end| *end < tail.len() / 2) {
        tail = &tail[end + 1..];
    }
    let kept = (head.len() + tail.len()) as u64;
    let omitted = written.max(text.len() as u64).saturating_sub(kept);
    let gap = if head.ends_with('\n') { "" } else { "\n" };
    format!("{head}{gap}[{omitted} bytes omitted]\n{tail}")
}
pub(crate) fn cut(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}
