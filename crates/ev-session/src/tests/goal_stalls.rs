use super::*;

#[test]
fn goal_blocks_on_three_failed_commands_without_a_successful_tool() {
    let mut replies = Vec::new();
    for _ in 0..3 {
        replies.push(goal_call("shell", json!({"command":"exit 7"})));
        replies.push(Message {
            role: "assistant".into(),
            text: "The check did not pass".into(),
            ..Default::default()
        });
    }
    let script = Script::new(replies);
    let (root, manager, session) = fixture(&script);
    session
        .goal(
            "client",
            json!({"id":new_id(),"action":"set","objective":"Run the check"}),
        )
        .unwrap();
    wait(|| session.info()["goal"]["status"] == "blocked");
    assert_eq!(session.info()["goal"]["used"], 3);
    assert_eq!(
        session.info()["goal"]["reason"],
        "Three consecutive goal turns had a failed command and no successful tool"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
