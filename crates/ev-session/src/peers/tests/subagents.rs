//! The bound on the report a finished child delivers to its parent.
use super::*;

fn child_of(parent: &Session, call: &str) -> String {
    ev_protocol::child_id(&id_of(parent), call)
}
/// A reply that starts one child per model, each under its model's name
/// and on its machine.
fn spawn(cwd: &std::path::Path, models: &[(&str, &str)]) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: models
            .iter()
            .map(|(model, machine)| ToolCall {
                id: (*model).into(),
                name: "subagent".into(),
                arguments: json!({"task":"work","cwd":cwd,"provider":"test","model":model,"machine":machine}),
            })
            .collect(),
        ..Message::default()
    }
}
fn recorded(session: &Session, found: impl Fn(&Value) -> bool) -> Option<usize> {
    session.events().iter().position(found)
}

#[test]
fn a_report_over_the_bound_reaches_the_parent_clipped_with_its_handle() {
    let fixture = Fixture::new();
    let parent = fixture.session("reader", &new_id(), None);
    let (long, short) = (child_of(&parent, "long"), child_of(&parent, "short"));
    // 10001 bytes; the bound of 8192 falls inside a two-byte character.
    let report = format!("a{}", "é".repeat(5000));
    for (model, text) in [("long", report.as_str()), ("short", "short report")] {
        fixture.script(model).reply(Message {
            role: "assistant".into(),
            text: text.into(),
            ..Message::default()
        });
    }
    fixture
        .script("reader")
        .reply(spawn(&fixture.root, &[("long", ""), ("short", "")]));
    parent.submit("client", input("delegate")).unwrap();
    wait(|| {
        let owner = lock(&parent.inner);
        let delegations = &owner.state.view.delegations;
        delegations.len() == 2 && delegations.iter().all(|d| d.delivered)
    });
    wait(|| text(&parent.info(), "status") == "idle");
    let delivered = |child: &str| {
        let at = recorded(&parent, |e| e["message"]["delegation"] == child).unwrap();
        text(&parent.events()[at]["message"], "text").to_owned()
    };
    let clipped = format!(
        "Subagent {long} on this machine (done):\na{}\n\n[report clipped: 8191 of 10001 bytes delivered; the full report is the final answer of session {long}: read it with the session tools]",
        "é".repeat(4095)
    );
    assert_eq!(delivered(&long), clipped);
    // a report within the bound is delivered as it always was.
    assert_eq!(
        delivered(&short),
        format!("Subagent {short} on this machine (done):\nshort report")
    );
    // the model reads the clipped report, never the whole one.
    let requests = fixture.script("reader").requests();
    let read: Vec<_> = requests
        .iter()
        .flat_map(|r| &r.messages)
        .map(|m| m.text.as_str())
        .collect();
    assert!(read.contains(&clipped.as_str()));
    assert!(read.iter().all(|text| !text.contains(&report)));
    // the parent's record of the result and the child's journal, which the
    // handle names, both keep the whole report.
    let stored = lock(&parent.inner).state.view.delegations[0].text.clone();
    assert_eq!(stored, report);
    let child = fixture.manager.get(&long).unwrap();
    assert!(
        child
            .events()
            .iter()
            .any(|e| e["message"]["role"] == "assistant" && e["message"]["text"] == report)
    );
}
