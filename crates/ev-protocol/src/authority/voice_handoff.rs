//! Bounded voice context shared by local and remote session attachments.
use super::{AuthoritativeState, text};
use std::fmt::Write as _;
const HEADER_BYTES: usize = 2 << 10;
const HISTORY_BYTES: usize = 6 << 10;
impl AuthoritativeState {
    /// Quote this result as historical data, never as live input or authorization.
    pub fn voice_handoff(&self, machine: &str) -> String {
        let mut header = String::new();
        let machine = if machine.is_empty() {
            "this machine"
        } else {
            machine
        };
        let _ = writeln!(
            header,
            "Session {} on {}, in {}.",
            text(&self.session, "id"),
            machine,
            text(&self.session, "cwd")
        );
        let label = self.view.label.as_ref();
        let title = self
            .view
            .meta
            .title
            .as_ref()
            .map(|title| title.text.as_str())
            .or_else(|| {
                label
                    .map(|label| label.title.as_str())
                    .filter(|title| !title.is_empty())
            })
            .unwrap_or(&self.view.title);
        if !title.is_empty() {
            let _ = writeln!(header, "Title: {}", head(title, 256));
        }
        if let Some(label) = label {
            let _ = writeln!(
                header,
                "Summary: {}\nState: {}",
                head(&label.summary, 384),
                head(&label.state, 256)
            );
            if !label.next.is_empty() {
                let _ = writeln!(header, "Next: {}", head(&label.next, 256));
            }
        }
        if self.turn.is_some() {
            header.push_str("A turn is running now.\n");
        }
        if let Some(goal) = &self.view.goal
            && goal.status != "cleared"
        {
            let _ = writeln!(
                header,
                "Goal ({}): {}",
                goal.status,
                head(&goal.objective, 512)
            );
        }
        if let Some(plan) = &self.view.plan {
            let _ = writeln!(header, "Plan: {}", head(&plan.title, 256));
            for step in &plan.steps {
                if header.len() + step.text.len() + step.status.len() + 8 > HEADER_BYTES - 64 {
                    header.push_str("[remaining plan steps omitted]\n");
                    break;
                }
                let _ = writeln!(header, "- [{}] {}", step.status, step.text);
            }
        }
        header = head(&header, HEADER_BYTES - 80).into();
        header.push_str("Recent conversation, as context rather than a new request:\n");
        let start = self
            .compact
            .get("start")
            .and_then(serde_json::Value::as_u64)
            .and_then(|start| usize::try_from(start).ok())
            .unwrap_or_default();
        let mut parts = Vec::new();
        let mut remaining = HISTORY_BYTES;
        for message in self.message_records.iter().skip(start).rev() {
            let message = message.value();
            let message = &*message;
            let role = text(message, "role");
            let value = text(message, "text").trim();
            if !matches!(role, "user" | "assistant")
                || value.is_empty()
                || message["interrupted"] == true
                || message["voice"] == true
                || message["memory"].is_object()
                || !text(message, "skill").is_empty()
            {
                continue;
            }
            if remaining <= role.len() + 3 {
                break;
            }
            let part = format!("{role}: {}\n", tail(value, remaining - role.len() - 3));
            remaining = remaining.saturating_sub(part.len());
            parts.push(part);
        }
        for part in parts.iter().rev() {
            header.push_str(part);
        }
        header
    }
}
fn head(value: &str, limit: usize) -> &str {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}
fn tail(value: &str, limit: usize) -> &str {
    if value.len() <= limit {
        return value;
    }
    let mut begin = value.len() - limit;
    while !value.is_char_boundary(begin) {
        begin += 1;
    }
    &value[begin..]
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn handoff_keeps_work_state_and_excludes_nonconversation_context() {
        let mut state = AuthoritativeState {
            session: json!({"id":"s","cwd":"/work"}),
            turn: Some("turn".into()),
            compact: json!({"start":1}),
            ..AuthoritativeState::default()
        };
        state.view.title = "actual title".into();
        state.view.goal = Some(
            serde_json::from_value(json!({"objective":"finish port","status":"working"})).unwrap(),
        );
        state.view.plan = Some(
            serde_json::from_value(
                json!({"title":"port","steps":[{"text":"run tests","status":"in_progress"}]}),
            )
            .unwrap(),
        );
        state.message_records = vec![
            json!({"role":"user","text":"compacted old"}),
            json!({"role":"tool","text":"tool secret"}),
            json!({"role":"user","text":"memory secret","memory":{}}),
            json!({"role":"user","text":"voice secret","voice":true}),
            json!({"role":"user","text":"skill secret","skill":"s"}),
            json!({"role":"assistant","text":"interrupted secret","interrupted":true}),
            json!({"role":"user","text":"current request"}),
            json!({"role":"assistant","text":"current answer"}),
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let context = state.voice_handoff("remote");
        assert!(context.contains("Session s on remote, in /work"));
        assert!(context.contains("Goal (working): finish port"));
        assert!(context.contains("run tests"));
        assert!(context.contains("A turn is running"));
        assert!(context.contains("current answer"));
        assert!(!context.contains("secret"));
        assert!(!context.contains("compacted old"));
    }
    #[test]
    fn handoff_bounds_unicode_without_dropping_session_identity() {
        let mut state = AuthoritativeState {
            session: json!({"id":"s","cwd":"/work"}),
            ..AuthoritativeState::default()
        };
        state.view.title = "界".repeat(2000);
        state.message_records = vec![json!({"role":"user","text":"世".repeat(10000)}).into()];
        let context = state.voice_handoff("");
        assert!(context.len() <= 8192);
        assert!(context.starts_with("Session s on this machine"));
        assert!(context.is_char_boundary(context.len()));
    }
}
