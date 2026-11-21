use super::*;
use crate::guest_share::{Approval, capture};

#[test]
fn approved_guest_snapshot_uses_the_real_owner_cut_and_keeps_the_next_durable_record() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        text: "Approved reply".into(),
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.claim("controller").unwrap();
    let approved = input("Approved prompt 👋");
    session.submit("controller", approved.clone()).unwrap();
    done(&session);
    let assistant = session
        .events()
        .into_iter()
        .find(|e| e["message"]["text"] == "Approved reply")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let approvals = Approval::new(
        session.info()["id"].as_str().unwrap().to_owned(),
        "generation-a".into(),
        [(approved.id, approved.text)].into(),
        [(assistant, "Approved reply".into())].into(),
    )
    .unwrap();

    let mut captured = capture(&manager, &approvals).unwrap();
    let cut = captured.test_cut();
    let visible: Value = serde_json::from_slice(&captured.snapshot).unwrap();
    assert_eq!(visible["cursor"], "2");
    assert_eq!(visible["rows"][0]["text"], "Approved prompt 👋");
    assert_eq!(visible["rows"][1]["text"], "Approved reply");
    assert_ne!(visible["rows"][1]["order"], assistant.to_string());
    assert!(visible.get("controller").is_none());
    assert!(visible.get("session").is_none());
    session
        .submit("controller", input("Private subsequent prompt"))
        .unwrap();
    assert!(captured.test_next_durable());
    assert_eq!(captured.test_cut(), cut + 1);
    drop(captured);
    wait(|| {
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "turn.end")
            .count()
            == 2
    });
    drop(session);
    manager.shutdown().unwrap();
    drop(manager);

    let restarted = Manager::open(private_config(root.join("sessions"))).unwrap();
    let dormant = capture(&restarted, &approvals).unwrap();
    assert!(dormant.test_cut() > cut);
    assert_eq!(
        serde_json::from_slice::<Value>(&dormant.snapshot).unwrap(),
        visible
    );
    let reacquired = restarted.get(approvals.session()).unwrap();
    assert!(dormant.test_dormant_wakes());
    drop(reacquired);
    drop(dormant);
    restarted.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
