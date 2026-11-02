//! synthetic visual fixtures; these events never execute tools.
use ev_protocol::{Entry, Event, Item, Transcript};
use serde_json::{Value, json};
use std::fmt::Write as _;

fn event(mut value: Value, seq: usize) -> Event {
    value["seq"] = seq.into();
    value["time"] = "2026-10-25T12:01:00Z".into();
    serde_json::from_value(value).expect("synthetic activity event")
}

fn call(
    events: &mut Vec<Event>,
    id: &str,
    name: &str,
    arguments: Value,
    text: String,
    ms: i64,
    facts: Value,
) {
    let mut request = json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":id,"name":name}]}});
    request["message"]["tool_calls"][0]["arguments"] = arguments;
    let mut result = json!({"type":"message","message":{"role":"tool","tool_call_id":id,"run":{"start":"2026-10-25T12:00:00Z","duration_ms":ms}}});
    result["message"]["text"] = text.into();
    result["message"]["facts"] = facts;
    for value in [request, result] {
        events.push(event(value, events.len() + 1));
    }
}
fn prose(events: &mut Vec<Event>, text: &str) {
    events.push(event(
        json!({"type":"message","message":{"role":"assistant","text":text}}),
        events.len() + 1,
    ));
}

/// Mixed activity headers shared by the native demo and rendered feed tests.
pub(crate) fn headers(long: bool, grouped: bool) -> Vec<Event> {
    let mut events = vec![
        event(
            json!({"type":"session","session":{"id":"header-study","cwd":"/work/ev"}}),
            1,
        ),
        event(
            json!({"type":"turn.start","turn_start":{"id":"headers"}}),
            2,
        ),
    ];
    let directory = if long {
        "long-directory/".repeat(12)
    } else {
        "src/".into()
    };
    for (i, name) in [
        "read_file",
        "edit_file",
        "write_file",
        "shell",
        "subagent",
        "read_file",
        "edit_file",
        "shell",
    ]
    .into_iter()
    .enumerate()
    {
        if !grouped {
            prose(&mut events, "Inspect the next activity.");
        }
        let path = format!("/work/ev/{directory}file{i}.rs");
        let mut facts = if matches!(name, "edit_file" | "write_file") {
            json!({"edit":{"path":path,"added":1,"removed":1},"diff":{"path":path,"hunks":[{"old_start":1,"old_lines":1,"new_start":1,"new_lines":1,"lines":["-old", "+new"]}]}})
        } else if name == "shell" {
            json!({"shell":{"id":format!("sh{i}"),"exit_code":if i == 7 {101} else {0},"background":false}})
        } else {
            Value::Null
        };
        if i == 7 {
            facts["tests"] = json!({"runner":"cargo","files":[{"file":"src/header_tests.rs","tests":3,"cases":[{"name":"aligned","status":"pass"},{"name":"nested","status":"fail","message":"synthetic assertion"},{"name":"optional","status":"skip"}]}],"totals":{"tests":3,"passed":1,"failed":1,"skipped":1}});
        }
        call(
            &mut events,
            &format!("header-{i}"),
            name,
            json!({"path":path,"old_string":"old","new_string":"new","content":"new","command":"printf synthetic","task":"Review synthetic layout","machine":"offline-study","session":"synthetic-child"}),
            if name == "shell" {
                json!({"id":format!("sh{i}"),"running":false,"exit_code":if i == 7 {101} else {0},"output":"Synthetic output\n"}).to_string()
            } else {
                "Synthetic result".into()
            },
            12,
            facts,
        );
    }
    for value in [
        json!({"type":"thinking","thinking":{"op":"delta","turn":"headers","segment":"reasoning","delta":"Compare the activity headers."}}),
        json!({"type":"thinking","thinking":{"op":"end","turn":"headers","segment":"reasoning","duration_ms":1200,"truncated":false,"interrupted":false}}),
        json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"pending","name":"read_file","arguments":{"path":"/work/ev/pending.rs"}}]}}),
    ] {
        events.push(event(value, events.len() + 1));
    }
    let plan = json!({"title":"Inspect shared nesting", "goal":"Group children share one semantic level.", "steps":[{"text":"Compare activity children and plan steps", "status":"in_progress"}]});
    call(
        &mut events,
        "header-plan",
        "plan",
        plan.clone(),
        "Plan recorded".into(),
        1,
        json!({"plan":plan}),
    );
    events
}

fn jira_events(events: &mut Vec<Event>) {
    prose(
        events,
        "Known Jira read and edit operations retain friendly targets even with different response formats.",
    );
    for (id, name, text) in [
        (
            "jira-read",
            "mcp__atlassian__getJiraIssue",
            r#"{"key":"DEMO-42","fields":{"summary":"Synthetic Jira issue","description":"Offline read preview"}}"#,
        ),
        (
            "jira-edit",
            "mcp__atlassian__editJiraIssue",
            "Synthetic update completed",
        ),
    ] {
        call(
            events,
            id,
            name,
            json!({"issueIdOrKey":"DEMO-42"}),
            text.into(),
            24,
            Value::Null,
        );
    }
}

pub(super) fn events() -> Vec<Event> {
    let mut events = vec![
        event(
            json!({"type":"session","session":{"id":"synthetic-activity","cwd":"/work/ev","settings":{"model":"synthetic","permissions":"ask"}}}),
            1,
        ),
        event(json!({"type":"turn.start","turn_start":{"id":"study"}}), 2),
        event(
            json!({"type":"message","message":{"role":"user","text":"Review the feed interactions. Keep progress compact and make the details available when I need them."}}),
            3,
        ),
    ];
    prose(
        &mut events,
        "I checked the layout and interaction paths. Successful commands stay together; failures and running processes remain visible.",
    );
    for (i, (command, ms)) in [
        ("git status --short", 323),
        ("git diff --check", 148),
        ("cargo fmt --all --check", 821),
        ("cargo test -p ev-view -- --nocapture", 1234),
        ("git diff --stat", 92),
        ("cargo clippy -p ev-view", 2340),
    ]
    .iter()
    .enumerate()
    {
        let id = format!("command-{i}");
        call(&mut events, &id, "shell", json!({"command":command,"cwd":"/work/ev"}),
            json!({"id":id,"running":false,"exit_code":0,"output":"Synthetic command completed successfully.\n"}).to_string(), *ms,
            json!({"shell":{"id":id,"background":false,"exit_code":0}}));
    }
    prose(
        &mut events,
        "The batch is complete. These exceptions are deliberately separate from successful work.",
    );
    call(&mut events,"failure","shell",json!({"command":"cargo test -p ui-study -- --nocapture"}),
        json!({"id":"failure","running":false,"exit_code":101,"output":"Synthetic assertion failed: expected the disclosure inside the reading column.\n"}).to_string(),675,
        json!({"shell":{"id":"failure","background":false,"exit_code":101}}));
    call(&mut events,"background","shell",json!({"command":"cargo watch -x check"}),
        json!({"id":"background","running":true,"exit_code":null,"output":"Synthetic watcher is waiting for a change.\n"}).to_string(),10,
        json!({"shell":{"id":"background","background":true}}));
    jira_events(&mut events);
    prose(
        &mut events,
        "Session tools expose readable facts, with the exact response behind Raw output.",
    );
    call(&mut events,"identity","session_self",json!({}),json!({
        "session":{"machine":"mac-studio","session":"0123456789abcdef0123456789abcdef"},
        "cwd":"/work/ev","workspace":{"path":"/work/ev","branch":"ev/tool-activity-groups","repository":"cirocosta/ev"},
        "provider":"synthetic","model":"preview-model","permissions":"ask","active_children":1,"max_active_children":20,
        "tools":["read_file","shell","session_list","subagent"],"parent":null
    }).to_string(),18,Value::Null);
    let sessions: Vec<_> = ["Review feed layout", "Check keyboard navigation", "Inspect annotation contrast", "Verify bounded replies", "Review shell grouping", "Check narrow layouts", "Validate original output"]
        .iter().enumerate().map(|(i,title)|json!({"session":format!("{i:032x}"),"title":title,"status":if i==0 {"running"}else{"idle"},"machine":"mac-studio","cwd":"/work/ev"})).collect();
    call(
        &mut events,
        "sessions",
        "session_list",
        json!({"scope":"machine","limit":20}),
        json!({"scope":"machine","sessions":sessions,"has_more":false,"next_after":7}).to_string(),
        41,
        Value::Null,
    );
    prose(
        &mut events,
        "The delegated review is available below. Its long reply shares the same bounded preview as ordinary messages.",
    );
    call(
        &mut events,
        "review",
        "subagent",
        json!({"machine":"offline-study","session":"synthetic-child","task":"Review the interaction changes"}),
        "Synthetic review complete. Open the child reply for details.".into(),
        1234,
        Value::Null,
    );
    prose(
        &mut events,
        "The feed is ready for review. Expand a group, inspect a result, or open the synthetic image preview from the study controls.",
    );
    events.push(event(
        json!({"type":"turn.end","turn_end":{"id":"study","status":"done"}}),
        events.len() + 1,
    ));
    let mut mixed = headers(true, true);
    mixed.push(event(
        json!({"type":"turn.end","turn_end":{"id":"headers","status":"done"}}),
        mixed.len() + 1,
    ));
    mixed.extend(events.into_iter().skip(1));
    for (i, event) in mixed.iter_mut().enumerate() {
        event.seq = (i + 1) as u64;
    }
    mixed
}

pub(super) fn location(id: &str) -> (usize, usize) {
    let transcript = Transcript::from_events(&events());
    transcript
        .entries
        .iter()
        .enumerate()
        .find_map(|(e, entry)| {
            let Entry::Turn(turn) = entry else {
                return None;
            };
            turn.items.iter().enumerate().find_map(|(i, item)| {
                matches!(item,Item::Tool(tool) if tool.call.id==id).then_some((e, i))
            })
        })
        .expect("study call exists")
}

pub(super) fn child() -> Vec<Event> {
    let mut text = String::from(
        "## Recommendation\n\nKeep the feed quiet by default, with explicit expansion for detailed evidence.\n\n",
    );
    for title in [
        "Activity groups",
        "Keyboard navigation",
        "Selection and copying",
        "Session results",
        "Image preview",
        "Annotation controls",
        "Narrow layouts",
        "Follow behavior",
    ] {
        write!(text, "### {title}\n\nThe compact presentation preserves the original content. Expand the preview to inspect the full explanation, then collapse it to return to scanning the conversation.\n\n- Keep controls aligned with the reading column.\n- Preserve status and exact original output.\n- Verify the same interaction at narrow and wide widths.\n\n").expect("write synthetic reply");
    }
    let mut events: Vec<Event> = [
        json!({"type":"session","session":{"id":"synthetic-child","cwd":"/work/ev"}}),
        json!({"type":"turn.start","turn_start":{"id":"review"}}),
        json!({"type":"message","message":{"role":"assistant","text":text}}),
        json!({"type":"turn.end","turn_end":{"id":"review","status":"done"}}),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, v)| event(v, i + 1))
    .collect();
    let tail = events.split_off(2);
    call(
        &mut events,
        "child-read",
        "read_file",
        json!({"path":"/work/ev/src/layout.rs"}),
        "Synthetic source".into(),
        3,
        Value::Null,
    );
    call(
        &mut events,
        "child-edit",
        "edit_file",
        json!({"path":"/work/ev/src/layout.rs","old_string":"old","new_string":"new"}),
        "Synthetic edit".into(),
        4,
        json!({"edit":{"path":"/work/ev/src/layout.rs","added":1,"removed":1},"diff":{"path":"/work/ev/src/layout.rs","hunks":[{"old_start":1,"old_lines":1,"new_start":1,"new_lines":1,"lines":["-old", "+new"]}]}}),
    );
    events.extend(tail);
    for (i, event) in events.iter_mut().enumerate() {
        event.seq = (i + 1) as u64;
    }
    events
}

pub(super) fn image() -> Vec<u8> {
    let pixels = image::RgbaImage::from_fn(1440, 800, |x, y| {
        let rgb = if y < 80 {
            [36, 42, 54]
        } else if x > 80 && x < 1360 && y > 140 && y < 230 {
            [224, 229, 237]
        } else if x > 80 && x < 1360 && y > 270 && y < 650 {
            if x < 700 {
                [219, 230, 243]
            } else {
                [228, 222, 241]
            }
        } else {
            [247, 248, 251]
        };
        image::Rgba([rgb[0], rgb[1], rgb[2], 255])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(pixels)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .expect("synthetic PNG");
    bytes.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn study_has_groupable_successes_exceptions_and_a_real_child() {
        let events = events();
        assert!(
            events
                .windows(2)
                .all(|w| w[0].seq < w[1].seq && w[0].time <= w[1].time)
        );
        let t = Transcript::from_events(&events);
        assert_eq!(t.shells.observed_backgrounds().count(), 1);
        assert!(
            matches!(&t.entries[0],Entry::Turn(turn) if turn.items.iter().any(|i|matches!(i,Item::Tool(tool) if tool.child.is_some())))
        );
        assert_ne!(location("identity"), location("sessions"));
        assert!(
            child()
                .iter()
                .any(|e| e.message.as_ref().is_some_and(|m| m.text.len() > 2000))
        );
        assert_eq!(image::load_from_memory(&image()).unwrap().width(), 1440);
    }
}
