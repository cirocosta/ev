//! Pinned offline event data; no live marker or executable requests.

use ev_protocol::Event;
use serde_json::{Value, json};

pub(super) const SCENES: &[&str] = &[
    "hierarchy",
    "thinking",
    "evidence",
    "diff-tests",
    "agent",
    "decisions",
    "split-question",
    "fork-typed",
    "plan-typed",
    "goal-typed",
    "peer-note",
];

pub(super) const CHILD_ID: &str = "11112222333344445555666677778888";

pub(super) const MARKDOWN: &str = "# Reasoning heading\n\nA **strong** claim, an *emphasis*, and `inline code`.\n\n## Compare alternatives\n\n- Preserve the reading position\n  - Keep nested evidence aligned\n- Inspect the result\n\n> A quoted constraint is not an instruction to the fixture.\n\n```rust\nfn inspect() {\n    assert!(true);\n}\n```\n\n| Choice | Result |\n| --- | --- |\n| Local | Deterministic |\n| Remote | Not used |\n\n[Reference](https://example.invalid/reference)\n";

pub(super) fn events(scene: &str) -> Vec<Event> {
    if scene == "diff-tests" {
        let mut events = super::super::fixture::diff_session(1, 1);
        events.pop();
        let mut extra = Vec::new();
        call(
            &mut extra,
            "tests",
            "shell",
            json!({"command":"cargo test --verbose"}),
            "test passes ... ok\ntest fails ... FAILED\ntest skipped ... ignored",
            Some(
                json!({"shell":{"id":"synthetic-shell","exit_code":1},"tests":{"runner":"cargo","files":[{"file":"src/fixture.rs","tests":3,"cases":[{"name":"passes","status":"pass"},{"name":"fails","status":"fail","message":"expected synthetic value"},{"name":"skipped","status":"skip"}]}],"totals":{"tests":3,"passed":1,"failed":1,"skipped":1}}}),
            ),
        );
        extra.push(json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}));
        let offset = events.len() as u64;
        for mut event in decode(extra) {
            event.seq += offset;
            events.push(event);
        }
        return events;
    }
    let mut log = vec![
        json!({"type":"session","session":{"id":"style-preview","cwd":"/synthetic/style-preview","settings":{"model":"synthetic","permissions":"ask"}}}),
        json!({"type":"turn.start","turn_start":{"id":"fixture-turn"}}),
        json!({"type":"message","message":{"role":"user","text":"Review this synthetic offline example."}}),
    ];
    match scene {
        "peer-note" => {
            log.push(json!({"type":"mail","mail":{"id":"synthetic-mail","key":"example","from":{"session":CHILD_ID},"to":{"session":"style-preview"},"text":"I am updating the session card. Are you touching any hover code?"}}));
            call(
                &mut log,
                "send-note",
                "session_send",
                json!({"recipients":[{"session":CHILD_ID}],"key":"example-reply","text":"Only settings/providers.rs; no overlap."}),
                r#"{"receipts":[{"status":"accepted"}]}"#,
                None,
            );
        }
        "thinking" | "hierarchy" => {
            if scene == "hierarchy" {
                let plan = json!({"title":"Inspect the feed","steps":[{"text":"Read evidence","status":"done"},{"text":"Review hierarchy","status":"in_progress"},{"text":"Compare results","status":"pending"}]});
                call(
                    &mut log,
                    "plan",
                    "plan",
                    plan.clone(),
                    "Plan recorded",
                    Some(json!({"plan":plan})),
                );
            }
            log.push(json!({"type":"thinking","thinking":{"op":"delta","turn":"fixture-turn","segment":"reasoning","delta":MARKDOWN}}));
            log.push(json!({"type":"thinking","thinking":{"op":"end","turn":"fixture-turn","segment":"reasoning","duration_ms":1500,"truncated":false,"interrupted":false}}));
            if scene == "hierarchy" {
                read(&mut log);
                call(
                    &mut log,
                    "shell",
                    "shell",
                    json!({"command":"printf 'synthetic check'"}),
                    "synthetic check",
                    Some(json!({"shell":{"id":"synthetic-shell","exit_code":0}})),
                );
            }
        }
        "evidence" | "child" => read(&mut log),
        "agent" => call(
            &mut log,
            "delegate",
            "subagent",
            json!({"machine":"synthetic","session":CHILD_ID,"task":"Inspect the synthetic reading hierarchy. Compare long child tasks, expanded tool evidence, Markdown prose and narrow panes. Keep all work offline and report only the deterministic fixture result. ".repeat(3)}),
            "Synthetic child completed",
            Some(
                json!({"delegation":{"action":"spawn","child":CHILD_ID,"call":"delegate","task":"Inspect synthetic evidence","status":"done","text":"Offline review complete"}}),
            ),
        ),
        "decisions" | "split-question" => {
            log.push(json!({"type":"question","question":{"id":"fixture-question","call_id":"ask-fixture","questions":[{"question":"Where should the saved draft go when the matching composer already contains a long message? Preserve the existing text and make the recovery choice explicit.","hint":"This is pinned synthetic content. No answer is sent by the draft buttons.","options":[{"title":"Keep both for review","description":"Preserve the active message and retain the saved draft separately.","recommended":true},{"title":"Only restore into an empty composer","description":"Leave the saved draft untouched until the composer is empty."}]},{"question":"Which details should remain visible?","multiple":true,"options":[{"title":"Session and machine"},{"title":"Saved text preview"},{"title":"Recovery time"}]}]}}));
        }
        _ => {}
    }
    let answer = if scene == "child" {
        MARKDOWN
    } else {
        "Synthetic evidence stays local. **No server or provider is connected.** The production session renderer owns all spacing and disclosure behavior."
    };
    log.push(json!({"type":"message","message":{"role":"assistant","text":answer}}));
    if !matches!(scene, "decisions" | "split-question") {
        log.push(json!({"type":"turn.end","turn_end":{"id":"fixture-turn","status":"done"}}));
    }
    decode(log)
}

fn read(log: &mut Vec<Value>) {
    call(
        log,
        "read",
        "read_file",
        json!({"path":"src/synthetic.rs","start_line":1020,"line_count":8}),
        "1020: pub fn example() {\n1021:     let values = [1, 2, 3];\n1022:     for value in values {\n1023:         println!(\"{value}\");\n1024:     }\n1025: }",
        Some(json!({"read":{"start":1020,"end":1025,"total":4000}})),
    );
}
fn call(
    log: &mut Vec<Value>,
    id: &str,
    name: &str,
    arguments: Value,
    text: &str,
    facts: Option<Value>,
) {
    let mut request = json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":id,"name":name}]}});
    request["message"]["tool_calls"][0]["arguments"] = arguments;
    let mut result =
        json!({"type":"message","message":{"role":"tool","tool_call_id":id,"text":text}});
    result["message"]["facts"] = facts.unwrap_or(Value::Null);
    log.extend([request, result]);
}
fn decode(log: Vec<Value>) -> Vec<Event> {
    log.into_iter()
        .enumerate()
        .map(|(i, mut value)| {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(value).expect("valid style preview fixture")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scenes_are_pinned_and_offline() {
        for scene in SCENES {
            let events = events(scene);
            assert_ne!(events, [] as [Event; 0]);
            assert!(events.iter().all(|event| event.kind != "live"));
            assert!(events.windows(2).all(|pair| pair[1].seq == pair[0].seq + 1));
            let transcript = ev_protocol::Transcript::from_events(events.iter());
            assert!(!transcript.entries.is_empty(), "{scene}");
            if *scene == "split-question" || *scene == "decisions" {
                assert_eq!(
                    transcript.state.question.as_ref().unwrap().questions.len(),
                    2
                );
            }
            if *scene == "thinking" {
                assert!(transcript.entries.iter().any(|entry| match entry {
                    ev_protocol::Entry::Turn(turn) => turn.items.iter().any(|item| matches!(item, ev_protocol::Item::Thinking { text, ended: true, .. } if text == MARKDOWN)),
                    _ => false,
                }));
            }
        }
    }
}
