//! Bounding what a tool returns to [`MAX_OUTPUT`].
use crate::{MAX_OUTPUT, ToolResult};
use serde_json::{Value, json};

/// Keep every status row intact, even when JSON escaping expands its output.
pub(crate) fn shell_wait(
    rows: &[crate::shell::Observation],
    requested: u64,
    alias: bool,
    returns: crate::Returns,
) -> crate::Result<ToolResult> {
    let complete = rows
        .iter()
        .all(|row| !row.running && row.output_end != crate::shell::OutputEnd::Pending);
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        let mut value = json!({"id":row.id,"running":row.running,"exit_code":row.exit_code,
               "output":"","output_end":row.output_end,"output_encoding":row.output_encoding,
               "output_bytes":row.facts().output_bytes,"truncated":row.truncated});
        crate::shell_warning(row, &mut value);
        results.push(value);
    }
    let mut envelope = json!({"complete":complete});
    envelope["results"] = Value::Array(results);
    if requested > crate::MAX_YIELD_MS {
        envelope["requested_yield_ms"] = json!(requested);
        envelope["effective_yield_ms"] = json!(crate::MAX_YIELD_MS);
    }
    if alias {
        envelope["notice"] = json!("yield_time_ms was read as yield_ms; the field is yield_ms");
    }

    // Reserve metadata once. Fit small siblings first, then share the
    // remaining bytes among noisy commands. A clipped row only shortens
    // the reserved boolean from false to true.
    let overhead = serde_json::to_string(&envelope)?.len();
    let structured = returns == crate::Returns::Data;
    let limit = if structured {
        crate::codemode::MAX_DATA
    } else {
        MAX_OUTPUT
    };
    let mut sizes = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let size = if row.output.len() > limit {
            usize::MAX
        } else {
            serde_json::to_string(&row.output)?.len() - 2
        };
        sizes.push((size, index));
    }
    sizes.sort_unstable();
    let fit = |limit: usize| -> crate::Result<Value> {
        let mut reply = envelope.clone();
        let mut free = limit.saturating_sub(overhead);
        for (i, &(size, index)) in sizes.iter().enumerate() {
            let row = &rows[index];
            let result = &mut reply["results"][index];
            let share = free / (rows.len() - i);
            if size <= share {
                result["output"] = Value::String(row.output.clone());
                free -= size;
                continue;
            }
            let mut budget = share.min(row.output.len());
            loop {
                let text = cap_output(&row.output, budget, row.facts().output_bytes);
                let encoded = serde_json::to_string(&text)?.len() - 2;
                if encoded <= share {
                    result["output"] = Value::String(text);
                    result["truncated"] = json!(true);
                    free -= encoded;
                    break;
                }
                budget /= 2;
            }
        }
        Ok(reply)
    };
    let mut result = ToolResult::text(serde_json::to_string(&fit(MAX_OUTPUT)?)?);
    if structured
        && sizes
            .iter()
            .fold(overhead, |total, (size, _)| total.saturating_add(*size))
            > MAX_OUTPUT
    {
        result.data = Some(fit(limit)?);
    }
    Ok(result)
}

/// A shell observation within [`MAX_OUTPUT`], its output cut rather than its
/// JSON, so that viewers still read it as an observation; `None` when `text`
/// is not one. `written` is the bytes the command wrote.
fn cap_observation(text: &str, written: u64) -> Option<String> {
    let mut observation: serde_json::Map<String, Value> = serde_json::from_str(text).ok()?;
    let output = observation.get_mut("output")?.take();
    let output = output.as_str()?;
    observation.insert("truncated".into(), Value::Bool(true));
    // escaping lengthens the output by an amount known only once written:
    // up to six times, so scale rather than subtract the excess. Each pass
    // must cut more, so a budget starts no larger than the output.
    let mut budget = MAX_OUTPUT.min(output.len());
    loop {
        let capped = cap_output(output, budget, written);
        observation.insert("output".into(), Value::String(capped));
        let capped = serde_json::to_string(&observation).ok()?;
        if capped.len() <= MAX_OUTPUT {
            return Some(capped);
        }
        if budget == 0 {
            return None;
        }
        budget = (budget * MAX_OUTPUT / capped.len()).saturating_sub(64);
    }
}

/// Only a shell observation carries shell facts: `shell list` has none and is
/// not one.
pub(crate) fn cap(mut result: ToolResult) -> ToolResult {
    if result.text.len() <= MAX_OUTPUT {
        return result;
    }
    let shell = result.facts.as_mut().and_then(|f| f.shell.as_mut());
    result.text = shell
        .as_ref()
        .and_then(|s| cap_observation(&result.text, s.output_bytes))
        .unwrap_or_else(|| cap_at(&result.text, MAX_OUTPUT));
    if let Some(s) = shell {
        s.truncated = true;
    }
    result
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
/// Whether `capped`, a result of [`cap_at`] with `limit`, may be less than
/// the text it was made from. A cut text keeps all of the limit but 64
/// bytes, less a character at each cut, and gains the line that counts
/// the omission, so a shorter result is the whole text.
pub fn may_be_capped(capped: &str, limit: usize) -> bool {
    capped.len() + 64 > limit
}
/// [`cap_at`] for a shell's output, cut at line boundaries where that
/// keeps at least half of each end. The shell may already have dropped
/// output; the omission counts against `written`, the bytes the command
/// wrote, as both kept ends lie within what the shell kept of each end.
/// Replacing invalid bytes can make `text` the longer one.
fn cap_output(text: &str, limit: usize, written: u64) -> String {
    if text.len() <= limit || limit < 64 {
        return cap_at(text, limit);
    }
    // A second cut must straddle the gap already marked by the shell.
    // A structured wait can retain much more than the display preview.
    let retained = limit.min(crate::shell::MAX_BUFFERED) - 64;
    let prefix = if written > crate::shell::MAX_BUFFERED as u64 {
        (retained / 2).min(crate::shell::HEAD)
    } else {
        retained / 2
    };
    let mut head = cut(text, prefix);
    if let Some(end) = head.rfind('\n').filter(|end| *end >= head.len() / 2) {
        head = &head[..=end];
    }
    let mut tail = &text[text.ceil_char_boundary(text.len() - (retained - prefix))..];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_text_is_never_taken_for_a_whole_one() {
        for limit in [0, 1, 63, 64, 65, 200, 64 << 10] {
            for unit in ["x", "é", "😀"] {
                for extra in [0, 1, 2, 3, 64, 65, 500] {
                    let whole = unit.repeat((limit + extra) / unit.len() + 1);
                    let capped = cap_at(&whole, limit);
                    assert!(capped != whole, "{limit} {unit} {extra}");
                    assert!(may_be_capped(&capped, limit), "{limit} {unit} {extra}");
                }
            }
        }
        // a text with 64 bytes of the limit to spare is known whole.
        for limit in [64, 65, 200, 64 << 10] {
            assert!(!may_be_capped(&"x".repeat(limit - 64), limit));
        }
    }
}
