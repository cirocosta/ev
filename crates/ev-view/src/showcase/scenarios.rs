//! Fixed synthetic histories, not executable tool scripts.

use ev_protocol::Event;
use serde_json::{Value, json};

pub(super) const NAMES: &[&str] = &[
    "Files & search",
    "Lifecycle",
    "Structured tools",
    "Conversation & plan",
    "Approvals",
    "Coordination",
    "Tests & compaction",
    "Large goal",
    "Paused goal",
    "Mode transitions",
];

struct History(Vec<Value>);
impl History {
    fn new(title: &str) -> Self {
        Self(vec![
            json!({"type":"session","session":{"id":"synthetic-feed","cwd":"/synthetic/project","title":title,"settings":{"model":"fixture","permissions":"ask"}}}),
            json!({"type":"turn.start","turn_start":{"id":"showcase-turn"}}),
            json!({"type":"message","message":{"role":"user","text":format!("Synthetic reference: {title}. No tools execute.")}}),
        ])
    }
    fn push(&mut self, value: Value) {
        self.0.push(value);
    }
    fn say(&mut self, text: &str) {
        self.push(json!({"type":"message","message":{"role":"assistant","text":text}}));
    }
    fn call(&mut self, name: &str, args: Value, result: Option<Value>) {
        let id = format!("call-{}", self.0.len());
        let mut call = json!({"id":id,"name":name});
        call["arguments"] = args;
        self.push(json!({"type":"message","message":{"role":"assistant","tool_calls":[call]}}));
        if let Some(mut result) = result {
            result["role"] = json!("tool");
            result["tool_call_id"] = json!(id);
            self.push(json!({"type":"message","message":result}));
        }
    }
    fn finish(mut self, ended: bool) -> Vec<Event> {
        if ended {
            self.push(json!({"type":"turn.end","turn_end":{"id":"showcase-turn","status":"done"}}));
        }
        self.0
            .into_iter()
            .enumerate()
            .map(|(i, mut value)| {
                value["seq"] = json!(i + 1);
                value["time"] = json!(format!("2026-10-25T12:00:{:02}Z", i % 60));
                serde_json::from_value(value).expect("valid showcase event")
            })
            .collect()
    }
}

pub(super) fn events(index: usize) -> Vec<Event> {
    let mut h = History::new(NAMES[index]);
    match index {
        0 => {
            h.say("Compare directory and filename contrast with command and search targets. Expand rows to inspect the original output.");
            for path in [
                "src/main.rs",
                "crates/application/src/a/very/long/directory/with/repeated/components/session_renderer.rs",
            ] {
                h.call("read_file", json!({"path":format!("/synthetic/project/{path}"),"start_line":12}), Some(json!({"text":"12: fn render() {\n13:     draw();\n14: }","facts":{"read":{"path":format!("/synthetic/project/{path}"),"start":12,"end":14,"total":80}}})));
            }
            h.call("grep_files", json!({"query":"render|draw","path":"/synthetic/project/src"}), Some(json!({"text":"src/main.rs:12: fn render() {","facts":{"search":{"matches":3,"files":2}}})));
            h.call(
                "glob_files",
                json!({"pattern":"**/*.rs","path":"/synthetic/project"}),
                Some(json!({"text":"src/main.rs\nsrc/theme.rs"})),
            );
            for created in [false, true] {
                h.call(if created {"write_file"} else {"edit_file"}, json!({"path":"/synthetic/project/src/theme.rs","old_string":"quiet","new_string":"readable","content":"readable"}), Some(json!({"text":"Synthetic change","facts":{"edit":{"path":"/synthetic/project/src/theme.rs","added":1,"removed":u8::from(!created),"created":created},"diff":{"path":"/synthetic/project/src/theme.rs","hunks":[{"old_start":1,"old_lines":2,"new_start":1,"new_lines":2,"lines":[" fn palette() {","-    quiet();","+    readable();"]}]}}})));
            }
        }
        1 => {
            h.say("Success, failure, interruption, skipped execution, and an active call. Labels and icons must remain understandable without color.");
            for state in ["success", "failed", "interrupted", "skipped", "running"] {
                let result = (state != "running").then(|| json!({"text":format!("Synthetic {state} output"),"failed":state == "failed","interrupted":state == "interrupted","skipped":state == "skipped"}));
                h.call(
                    "read_file",
                    json!({"path":format!("/synthetic/project/states/{state}.rs")}),
                    result,
                );
            }
            // shell facts drive the same terminal renderer as a real session.
            for (id, exit, background) in [
                ("sh1", Some(0), false),
                ("sh2", Some(1), false),
                ("sh3", None, true),
            ] {
                h.call("shell", json!({"command":format!("cargo test --example {id}")}), Some(json!({"text":json!({"id":id,"running":background,"exit_code":exit,"output":"test sample ... ok\n"}).to_string(),"facts":{"shell":{"id":id,"exit_code":exit,"background":background,"duration_ms":240,"output_lines":1,"output_bytes":19}}})));
            }
            // multiline scripts preview operations, not their first physical line.
            h.call(
                "shell",
                json!({"command":"set -euo pipefail\ncargo fmt --check\ncargo test -p ev-view --bin ev-view\ncargo clippy --all-targets"}),
                Some(json!({"text":json!({"id":"sh4","running":false,"exit_code":0,"output":"Synthetic checks passed\n"}).to_string(),"facts":{"shell":{"id":"sh4","exit_code":0,"duration_ms":1250}}})),
            );
            h.call(
                "shell",
                json!({"command":"python3 - <<'PY'\nprint('synthetic heredoc')\nPY"}),
                Some(json!({"text":json!({"id":"sh5","running":false,"exit_code":0,"output":"synthetic heredoc\n"}).to_string(),"facts":{"shell":{"id":"sh5","exit_code":0}}})),
            );
            h.call(
                "shell",
                json!({"command":"BUILD_PROFILE=synthetic-release FEATURE_SET='viewer terminal' cargo test -p ev-view --bin ev-view"}),
                Some(json!({"text":json!({"id":"sh6","running":false,"exit_code":0,"output":"Synthetic environment check passed\n"}).to_string(),"facts":{"shell":{"id":"sh6","exit_code":0}}})),
            );
            h.call("experiment", json!({"command":"cargo test --lib","hypothesis":"the target stays readable","expected":"all cases pass"}), Some(json!({"text":"Synthetic launch failure","failed":true})));
            for (state, skipped) in [("failed", false), ("skipped", true)] {
                h.call("ask", json!({"questions":[{"question":format!("Synthetic {state} question?")}]}), Some(json!({"text":format!("Synthetic {state} question result"),"failed":!skipped,"skipped":skipped})));
            }
            h.push(json!({"type":"thinking","thinking":{"op":"delta","turn":"showcase-turn","segment":"running","delta":"Synthetic reasoning still in progress."}}));
        }
        2 => {
            h.say("Program source/value, browser snapshot/raw output, MCP result, desktop request, and session helpers. Row targets share muted ink; expanded bodies keep their reading colors.");
            h.call(
                "codemode",
                json!({"source":"(let sizes [2 4 7] (sum n sizes n))"}),
                Some(json!({"text":"13"})),
            );
            h.call(
                "codemode",
                json!({"source":"(error \"synthetic failure\")"}),
                Some(json!({"text":"Synthetic program failure","failed":true})),
            );
            h.call("browser", json!({"action":"snapshot"}), Some(json!({"text":"Page: Synthetic settings\n- RootWebArea \"Synthetic settings\"\n- button \"Save\" [ref=e1]\n- checkbox \"Dark appearance\" [ref=e2]"})));
            h.call(
                "computer",
                json!({"action":"find","name":"Save","role":"button"}),
                Some(json!({"text":"{\"ok\":true,\"data\":{\"complete\":true,\"nodes\":[]}}"})),
            );
            h.call("computer", json!({"action":"click","ref":"@synthetic:1"}), Some(json!({"text":"{\"ok\":true,\"data\":{\"delivery\":\"delivered_unverified\"}}"})));
            h.call("mcp__atlassian__getJiraIssue", json!({"key":"DEMO-42"}), Some(json!({"text":json!({"key":"DEMO-42","fields":{"summary":"Synthetic issue","status":{"name":"Open"},"assignee":null,"priority":{"name":"Medium"},"description":"Compare the synthetic feed colors."}}).to_string()})));
            h.call(
                "mcp__atlassian__getJiraIssue",
                json!({"key":"DEMO-43"}),
                Some(json!({"text":"Synthetic issue lookup failed","failed":true})),
            );
            h.call(
                "mcp__demo__lookup",
                json!({"record":"synthetic"}),
                Some(json!({"text":"{\"items\":[{\"name\":\"sample\",\"count\":3}]}"})),
            );
            h.call(
                "session_read",
                json!({"session":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
                Some(json!({"text":"Synthetic session record"})),
            );
            h.call(
                "memory",
                json!({"action":"search","query":"feed colors"}),
                Some(json!({"text":"No synthetic facts matched"})),
            );
            h.call(
                "codemode",
                json!({"source":"(synthetic-pending-operation)"}),
                None,
            );
        }
        3 => {
            h.say("## A readable feed\n\nPrimary content uses the text color. Supporting context recedes. **Outcomes remain explicit.**\n\n- Keep labels action-first.\n- Keep targets readable.\n\n```rust\nlet target = palette.text;\n```\n\n| Role | Meaning |\n| --- | --- |\n| Target | What the action concerns |\n| Status | What is known about its outcome |");
            h.push(json!({"type":"thinking","thinking":{"op":"delta","turn":"showcase-turn","segment":"s1","delta":"Synthetic captured reasoning for a visual reference."}}));
            h.push(json!({"type":"thinking","thinking":{"op":"end","turn":"showcase-turn","segment":"s1","duration_ms":3200,"truncated":false,"interrupted":false}}));
            for (segment, truncated, interrupted) in
                [("interrupted", false, true), ("truncated", true, false)]
            {
                h.push(json!({"type":"thinking","thinking":{"op":"delta","turn":"showcase-turn","segment":segment,"delta":format!("Synthetic {segment} reasoning.")}}));
                h.push(json!({"type":"thinking","thinking":{"op":"end","turn":"showcase-turn","segment":segment,"duration_ms":if interrupted {None} else {Some(1500)},"truncated":truncated,"interrupted":interrupted}}));
            }
            let plan = json!({"title":"Review feed colors","goal":"One visual vocabulary","steps":[{"text":"Collect representative events","status":"done"},{"text":"Check light and dark appearances","status":"in_progress"},{"text":"Choose production changes","status":"pending"}]});
            h.call(
                "plan",
                plan.clone(),
                Some(json!({"text":"Plan recorded","facts":{"plan":plan}})),
            );
            h.say(
                "This is a synthetic answer, not a live model response.\n\n"
                    .repeat(12)
                    .as_str(),
            );
        }
        4 => {
            h.say("Approval buttons are visible for comparison but inert. Pending questions are feed summaries; the answer composer is outside this showcase.");
            for (id, approved) in [
                ("approved", Some(true)),
                ("denied", Some(false)),
                ("pending", None),
            ] {
                h.push(json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":id,"name":"shell","arguments":{"command":"echo synthetic"}}]}}));
                h.push(json!({"type":"approval","approval":{"id":id,"call_id":id,"tool":"shell","effect":"Run a synthetic command"}}));
                if let Some(approved) = approved {
                    h.push(
                        json!({"type":"decision","decision":{"approval":id,"approved":approved}}),
                    );
                    h.push(json!({"type":"message","message":{"role":"tool","tool_call_id":id,"text":"Synthetic decision","skipped":!approved}}));
                }
            }
            let questions = json!([{"question":"Which task should run next?","options":[{"title":"Review"},{"title":"Test"}]}]);
            h.push(json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"ask","name":"ask","arguments":{"questions":questions}}]}}));
            h.push(json!({"type":"question","question":{"id":"question","call_id":"ask","questions":questions}}));
        }
        5 => {
            h.say("Coordination is synthetic. Session links do not navigate to a real session; expanding an agent never follows a server.");
            h.call(
                "subagent",
                json!({"task":"Review the color vocabulary","session":"cccccccccccccccccccccccccccccccc"}),
                Some(json!({"text":"Scheduled synthetic review"})),
            );
            h.call("session_send", json!({"recipients":[{"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}],"text":"Compare these two target styles.","key":"synthetic-note"}), Some(json!({"text":"{\"receipts\":[{\"status\":\"accepted\"}]}"})));
            h.call("session_send", json!({"recipients":[{"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}],"text":"Synthetic failed delivery.","key":"synthetic-failed-note"}), Some(json!({"text":"Synthetic delivery failed","failed":true})));
            h.call("session_send", json!({"recipients":[{"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},{"session":"cccccccccccccccccccccccccccccccc"}],"text":"Synthetic group note.","key":"synthetic-group-note"}), Some(json!({"text":"{\"receipts\":[{\"status\":\"accepted\"},{\"status\":\"accepted\"}]}"})));
            h.call(
                "skill",
                json!({"location":"/synthetic/skills/review/SKILL.md"}),
                Some(json!({"text":"Synthetic skill loaded"})),
            );
            h.call("session_send", json!({"recipients":[{"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}],"text":"Synthetic rejected delivery.","key":"synthetic-rejected-note"}), Some(json!({"text":"{\"receipts\":[{\"status\":\"rejected\"}]}","failed":true})));
            for (id, delivered) in [("waiting-note", false), ("delivered-note", true)] {
                h.push(json!({"type":"mail","mail":{"id":id,"key":id,"from":{"machine":"showcase","session":"dddddddddddddddddddddddddddddddd"},"to":{"session":"synthetic-feed"},"text":"Synthetic peer note for reviewing compact sender attribution."}}));
                if delivered {
                    h.push(json!({"type":"message","message":{"role":"user","mail":id,"text":"Synthetic attributed note"}}));
                }
            }
        }
        6 => {
            h.say("Test outcomes keep their existing green/red/neutral semantics. Expand the failing file and case; compaction is a separate system note.");
            h.call("shell", json!({"command":"cargo test --verbose"}), Some(json!({"text":json!({"id":"sh-tests","running":false,"exit_code":101,"output":"test aligned ... ok\ntest narrow ... FAILED\ntest optional ... ignored\n"}).to_string(),"facts":{"shell":{"id":"sh-tests","exit_code":101,"duration_ms":180},"tests":{"runner":"cargo","files":[{"file":"/synthetic/project/src/feed_tests.rs","tests":3,"cases":[{"name":"aligned","status":"pass"},{"name":"narrow","status":"fail","message":"Synthetic assertion: target exceeded row bounds","location":"src/feed_tests.rs:42"},{"name":"optional","status":"skip"}]}],"totals":{"tests":3,"passed":1,"failed":1,"skipped":1}}}})));
            h.call("shell", json!({"command":"cargo test passing_file"}), Some(json!({"text":json!({"id":"sh-pass","running":false,"exit_code":0,"output":"test readable ... ok\n"}).to_string(),"facts":{"shell":{"id":"sh-pass","exit_code":0,"duration_ms":90},"tests":{"runner":"cargo","files":[{"file":"/synthetic/project/src/passing_tests.rs","tests":1,"cases":[{"name":"readable","status":"pass"}]}],"totals":{"tests":1,"passed":1,"failed":0,"skipped":0}}}})));
            h.push(json!({"type":"compact","compact":{"summary":"Synthetic earlier context retained for the visual reference.","start":0,"before_tokens":12000,"after_tokens":2000}}));
            // a turn that /compact started, which reads as the command.
            h.push(json!({"type":"turn.end","turn_end":{"id":"showcase-turn","status":"done"}}));
            h.push(json!({"type":"input","input":{"id":"compact-request","mode":"queue","compact":true}}));
            h.push(json!({"type":"turn.start","turn_start":{"id":"compact-turn"}}));
            h.push(json!({"type":"discard","discard":{"input":"compact-request","reason":ev_protocol::COMPACT_REQUESTED}}));
            h.push(json!({"type":"compact","compact":{"summary":"Synthetic summary of the conversation so far.","start":1,"before_tokens":2400,"after_tokens":600}}));
            h.push(json!({"type":"turn.end","turn_end":{"id":"compact-turn","status":"done"}}));
            // and one whose compaction failed.
            h.push(json!({"type":"input","input":{"id":"failed-compact","mode":"queue","compact":true}}));
            h.push(json!({"type":"turn.start","turn_start":{"id":"failed-compact-turn"}}));
            h.push(json!({"type":"discard","discard":{"input":"failed-compact","reason":ev_protocol::COMPACT_REQUESTED}}));
            h.push(json!({"type":"turn.end","turn_end":{"id":"failed-compact-turn","status":"error","error":"compaction failed: the latest tool exchange is too large to compact safely"}}));
        }
        7 | 8 => {
            let content = format!("# Fix the terminal insertion cursor\n\n## Objective\nKeep the cursor aligned with the active cell.\n\n{}\n## Final verification\nThe entire accepted scope stays reachable.", "## Scope and approach\n\n- Preserve requested cursor shapes and verify offset panels.\n- Add a failing regression before changing rendering.\n\n".repeat(70));
            h.push(json!({"type":"planning","planning":{"enabled":true}}));
            h.push(json!({"type":"input","input":{"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":true,"version":"synthetic-v1","content":content}}}));
            h.push(json!({"type":"message","message":{"role":"user","input":"accepted","text":ev_protocol::IMPLEMENT_PLAN_TEXT}}));
            h.say("I will trace cursor geometry and add a regression before changing it.");
            h.call(
                "read_file",
                json!({"path":"/synthetic/project/terminal.rs"}),
                Some(json!({"text":"Synthetic cursor rendering source"})),
            );
            h.call(
                "shell",
                json!({"command":"cargo test cursor_alignment"}),
                Some(json!({"text":"Synthetic regression output"})),
            );
            if index == 8 {
                for _ in 0..4 {
                    h.push(json!({"type":"goal","goal":{"id":"accepted","action":"audit","verdict":{"verdict":"not_done","reason":"Verify the native cursor after resizing. ".repeat(20)}}}));
                }
                h.push(json!({"type":"goal","goal":{"id":"accepted","action":"pause","reason":"Native verification is pending. ".repeat(20)}}));
            }
        }
        9 => {
            h.say("Mode separators come from recorded transitions, not draft commands.");
            h.push(json!({"type":"planning","planning":{"enabled":true}}));
            h.say("The plan is ready to implement.");
            h.push(json!({"type":"input","input":{"id":"mode-goal","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":true,"version":"synthetic-v1","content":"# Add mode separators"}}}));
            h.push(json!({"type":"message","message":{"role":"user","input":"mode-goal","text":ev_protocol::IMPLEMENT_PLAN_TEXT}}));
            h.say("Implementation started with the accepted scope.");
            h.call(
                "read_file",
                json!({"path":"/synthetic/project/modes.rs"}),
                Some(json!({"text":"Synthetic transition projection"})),
            );
            h.call(
                "shell",
                json!({"command":"cargo test mode_transitions"}),
                Some(json!({"text":"Synthetic regression output"})),
            );
            h.push(json!({"type":"goal","goal":{"id":"mode-goal","action":"pause"}}));
            h.say("The goal is paused while waiting for evidence.");
            h.push(json!({"type":"goal","goal":{"id":"mode-goal","action":"resume"}}));
            h.say("The work resumed and verification passed.");
            h.push(json!({"type":"goal","goal":{"id":"mode-goal","action":"audit","verdict":{"verdict":"verified","reason":"Synthetic checks passed."}}}));
        }
        _ => unreachable!(),
    }
    h.finish(!matches!(index, 1 | 2 | 4 | 6 | 7))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{Entry, Note, Transcript};

    #[test]
    fn catalog_folds_without_rejected_events() {
        for (index, name) in NAMES.iter().enumerate() {
            let transcript = Transcript::from_events(&events(index));
            for entry in &transcript.entries {
                assert!(
                    !matches!(entry, Entry::Note(Note::Error(_))),
                    "{name}: {entry:?}"
                );
            }
            assert!(
                transcript
                    .entries
                    .iter()
                    .any(|entry| matches!(entry, Entry::Turn(turn) if turn.items.len() >= 4)),
                "{}",
                name
            );
        }
    }
    #[test]
    fn structured_scenario_uses_the_browser_snapshot_renderer() {
        let transcript = Transcript::from_events(&events(2));
        let browser = transcript
            .entries
            .iter()
            .find_map(|entry| {
                let Entry::Turn(turn) = entry else {
                    return None;
                };
                turn.items.iter().find_map(|item| match item {
                    ev_protocol::Item::Tool(tool) if tool.call.name == "browser" => Some(tool),
                    _ => None,
                })
            })
            .unwrap();
        assert!(crate::tools::browser_snapshot(&browser.call, browser.result.as_ref()).is_some());
    }
    #[test]
    fn structured_scenario_uses_the_jira_issue_renderer() {
        let transcript = Transcript::from_events(&events(2));
        let issue = transcript
            .entries
            .iter()
            .find_map(|entry| {
                let Entry::Turn(turn) = entry else {
                    return None;
                };
                turn.items.iter().find_map(|item| match item {
                    ev_protocol::Item::Tool(tool)
                        if tool.call.name == "mcp__atlassian__getJiraIssue" =>
                    {
                        Some(tool)
                    }
                    _ => None,
                })
            })
            .unwrap();
        assert!(
            matches!(crate::tools::mcp::preview(&issue.call, issue.result.as_ref()),
            Some(crate::tools::mcp::Preview::Issue { key, title, metadata, description })
                if key == "DEMO-42" && title == "Synthetic issue"
                    && metadata == ["Open", "Unassigned", "Medium"]
                    && description.as_deref() == Some("Compare the synthetic feed colors."))
        );
    }
}
