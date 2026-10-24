//! Synthetic event logs for the developer-only native feed preview.

use ev_protocol::Event;
use serde_json::{Value, json};

pub(super) fn events(busy: bool) -> Vec<Event> {
    let mut log = vec![json!({"type":"session","session":{"id":"feed-preview",
        "cwd":"/synthetic/feed-preview","settings":{"model":"synthetic","permissions":"ask"}}})];
    plan(&mut log);
    reads(&mut log);
    memory_detail(&mut log);
    if busy {
        memory_cleanup(&mut log);
    }
    failure(&mut log);
    computer(&mut log);
    delegation(&mut log);
    log.into_iter()
        .enumerate()
        .map(|(i, mut value)| {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(value).expect("valid synthetic preview event")
        })
        .collect()
}

fn plan(log: &mut Vec<Value>) {
    turn(log, "plan", "Plan · three steps", |log| {
        let plan = json!({"title":"Refine the session feed",
            "goal":"Keep prose readable and tool activity easy to scan", "steps":[
            {"text":"Inspect the existing feed","status":"done"},
            {"text":"Compare sparse and busy examples","status":"in_progress"},
            {"text":"Review readability at native size","status":"pending"}]});
        call(
            log,
            "plan",
            "plan",
            plan.clone(),
            "Plan recorded: 1 of 3 done.",
            Some(json!({"plan":plan})),
            false,
        );
        prose(
            log,
            "This is synthetic preview content, rendered by the real session view. The goal is a calm feed: prose stays readable while tool activity remains easy to scan.",
        );
    });
}

fn reads(log: &mut Vec<Value>) {
    turn(
        log,
        "reads",
        "Reads · three calls followed by prose",
        |log| {
            for (i, path) in ["README.md", "src/session.rs", "src/theme.rs"]
                .iter()
                .enumerate()
            {
                call(
                    log,
                    &format!("read-{i}"),
                    "read_file",
                    json!({"path":path}),
                    "1: // synthetic source excerpt\n2: // keep the feed compact and readable",
                    None,
                    false,
                );
            }
            prose(
                log,
                "The three files agree on the same approach: keep the conversation central, group routine reads, and reveal details only when they help explain the result.",
            );
        },
    );
}

fn memory_detail(log: &mut Vec<Value>) {
    turn(
        log,
        "memory-detail",
        "Memory · readable expanded detail",
        |log| {
            call(
                log,
                "memory-detail",
                "memory",
                json!({"action":"forget", "id":"m8f4cb6201f", "reason":"Consolidated into the testing guide"}),
                "Forgot m8f4cb6201f: CLI tests must use the subprocess harness. Calling Run directly can recursively re-execute the test binary.",
                Some(
                    json!({"memory":{"action":"forget","facts":[{"id":"m8f4cb6201f","level":"project","text":"CLI tests must use the subprocess harness. Calling Run directly can recursively re-execute the test binary."}]}}),
                ),
                false,
            );
            prose(
                log,
                "Memory details use the reading face, with the original result available separately.",
            );
        },
    );
}

fn memory_cleanup(log: &mut Vec<Value>) {
    turn(
        log,
        "memory",
        "Memory · twenty successful forget calls",
        |log| {
            for i in 0..20 {
                let id = format!("m{i:010x}");
                let text = format!(
                    "Synthetic fact {}: the demo workspace used port {} for its retired preview server. This note is obsolete because the preview now runs entirely offline.",
                    i + 1,
                    4100 + i
                );
                call(
                    log,
                    &format!("forget-{i}"),
                    "memory",
                    json!({"action":"forget","id":id,"reason":"Retired synthetic setup"}),
                    &format!("Forgot {id}: {text}"),
                    Some(
                        json!({"memory":{"action":"forget","facts":[{"id":id,"level":"project","text":text}]}}),
                    ),
                    false,
                );
            }
            prose(
                log,
                "Removed twenty obsolete synthetic setup notes. Expand a memory call to inspect its full fact text; no real memory store was touched.",
            );
        },
    );
}

fn failure(log: &mut Vec<Value>) {
    turn(log, "failure", "Memory · one separate failed call", |log| {
        call(
            log,
            "forget-failed",
            "memory",
            json!({"action":"forget","id":"missing-demo-fact","reason":"Synthetic error example"}),
            "Memory fact missing-demo-fact was not found. Search for the current fact id before retrying.",
            None,
            true,
        );
    });
}

fn computer(log: &mut Vec<Value>) {
    turn(
        log,
        "computer",
        "Computer · native window activity",
        |log| {
            call(
                log,
                "windows",
                "computer",
                json!({"action":"windows"}),
                "Synthetic windows: demo-editor — Preview notes",
                None,
                false,
            );
            call(
                log,
                "focus",
                "computer",
                json!({"action":"focus","window":"demo-editor"}),
                "Focused synthetic Preview notes window.",
                None,
                false,
            );
            call(
                log,
                "press",
                "computer",
                json!({"action":"press","window":"demo-editor","key":"Cmd+f"}),
                "Opened find in the synthetic editor.",
                None,
                false,
            );
            prose(
                log,
                "These computer results are fabricated event data. The preview does not focus windows or send keyboard input.",
            );
        },
    );
}

fn delegation(log: &mut Vec<Value>) {
    turn(
        log,
        "delegation",
        "Delegation · long task with child link",
        |log| {
            let task = "Review the synthetic session feed at narrow and wide window sizes. Compare prose, grouped reads, successful memory cleanup, a failed memory action, and native computer activity. Check that long task descriptions wrap naturally, the child-session link remains discoverable, and expanded output does not overpower the conversation. Report readability concerns and propose a small, focused follow-up without changing production settings or contacting a real server.";
            call(
                log,
                "delegate",
                "subagent",
                json!({"task":task}),
                "Synthetic child completed its readability review.",
                Some(
                    json!({"delegation":{"action":"spawn","child":"synthetic-child","call":"delegate","task":task,"cwd":"/synthetic/feed-preview","status":"done","text":"Synthetic review complete."}}),
                ),
                false,
            );
            prose(
                log,
                "Preview complete. Sparse keeps the short examples; Busy adds the twenty-call memory cleanup. All events are local fixtures.",
            );
        },
    );
}

fn turn(log: &mut Vec<Value>, id: &str, label: &str, body: impl FnOnce(&mut Vec<Value>)) {
    log.push(json!({"type":"turn.start","turn_start":{"id":id}}));
    log.push(json!({"type":"message","message":{"role":"user","text":format!("Synthetic example: {label}")}}));
    body(log);
    log.push(json!({"type":"turn.end","turn_end":{"id":id,"status":"done"}}));
}

fn prose(log: &mut Vec<Value>, text: &str) {
    log.push(json!({"type":"message","message":{"role":"assistant","text":text}}));
}

fn call(
    log: &mut Vec<Value>,
    id: &str,
    name: &str,
    arguments: Value,
    text: &str,
    facts: Option<Value>,
    failed: bool,
) {
    let mut request = json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":id,"name":name}]}});
    request["message"]["tool_calls"][0]["arguments"] = arguments;
    log.push(request);
    let mut result = json!({"type":"message","message":{"role":"tool","tool_call_id":id,"text":text,"failed":failed}});
    result["message"]["facts"] = facts.unwrap_or(Value::Null);
    log.push(result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixtures_decode_and_never_go_live() {
        for busy in [false, true] {
            let events = events(busy);
            assert!(events.iter().all(|event| event.kind != "live"));
            assert!(events.windows(2).all(|pair| pair[1].seq == pair[0].seq + 1));
            let transcript = ev_protocol::Transcript::from_events(events.iter());
            let turns: Vec<_> = transcript
                .entries
                .iter()
                .filter_map(|entry| {
                    if let ev_protocol::Entry::Turn(turn) = entry {
                        Some(turn)
                    } else {
                        None
                    }
                })
                .collect();
            let plan = turns
                .iter()
                .find_map(|turn| turn.plan())
                .expect("visible plan facts");
            assert_eq!(plan.title, "Refine the session feed");
            assert_eq!(
                plan.goal,
                "Keep prose readable and tool activity easy to scan"
            );
            assert_eq!(plan.steps.len(), 3);
            assert_eq!(plan.done(), 1);
            let cleanup_calls = turns
                .iter()
                .flat_map(|turn| &turn.items)
                .filter(|item| {
                    matches!(item, ev_protocol::Item::Tool(tool)
                    if tool.call.name == "memory" && tool.call.id.starts_with("forget-")
                    && tool.result.as_ref().is_some_and(|result| !result.failed))
                })
                .count();
            assert_eq!(cleanup_calls, if busy { 20 } else { 0 });
        }
    }
}
