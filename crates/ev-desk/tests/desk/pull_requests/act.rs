//! Commenting on, approving and merging from the pull request's own tab.
use super::*;

const HEAD: &str = "1111111111111111111111111111111111111111";
const OPERATIONS: &str = "/v1/github/repos/example/act/operations";
const FIELD: &str = "Write a comment…";

/// What the account may do, and how the pull request stands.
fn detail(change: &serde_json::Value) -> serde_json::Value {
    let mut read = json!({
        "repository": "example/act",
        "item": {
            "number": 42, "title": "Fix act", "state": "open",
            "author": {"login": "maya"}, "body": "Discussion on act",
            "base": {"ref": "main"}, "mergeable_state": "clean",
            "actions": {"comment": true, "approve": true, "merge": true},
        },
        "viewer": {"login": "eli"},
        "merge_methods": ["squash", "rebase"],
        "head_sha": HEAD, "base_sha": "2".repeat(40),
        "comments": [], "reviews": [], "threads": [], "complete": true,
    });
    for (key, value) in change.as_object().into_iter().flatten() {
        match key.as_str() {
            "head_sha" | "merge_methods" | "comments" => read[key] = value.clone(),
            _ => read["item"][key] = value.clone(),
        }
    }
    read
}

fn open(server: &FakeServer, change: &serde_json::Value) -> (Rig, String) {
    let path = format!("{}/42", repo(server, "act"));
    server.set_route("GET", &path, 200, detail(change));
    let mut rig = open_pulls(server);
    wait_label(&mut rig, "#42 Fix act");
    click_row(&mut rig, "#42 Fix act");
    wait_label(&mut rig, "Discussion on act");
    (rig, path)
}

fn answer(server: &FakeServer, phase: &str, error: Option<&str>) {
    let error = error.map(|message| json!({"code": "conflict", "message": message}));
    server.set_route(
        "POST",
        OPERATIONS,
        200,
        json!({"id": "<asked>", "phase": phase, "error": error}),
    );
}

/// The writes the server has been sent, once there are `count`.
fn sent(rig: &mut Rig, server: &FakeServer, count: usize) -> Vec<serde_json::Value> {
    for _ in 0..250 {
        rig.nudge();
        let seen = server.seen_where("POST", OPERATIONS);
        if seen.len() >= count {
            assert_eq!(seen.len(), count, "a write goes out once");
            return seen.into_iter().map(|seen| seen.body).collect();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no write {count} was sent");
}

/// Asks for the merge, then waits until the confirmation takes a click.
fn confirm(rig: &mut Rig, label: &str) {
    rig.script.advance(Duration::from_millis(600));
    rig.nudge();
    rig.click_label(label);
}

fn write(rig: &mut Rig, words: &str) {
    rig.click_label(FIELD);
    rig.type_text(words);
    rig.nudge();
}

#[test]
fn a_comment_is_posted_and_the_conversation_read_again() {
    let server = FakeServer::start("alpha");
    let (mut rig, path) = open(&server, &json!({}));
    answer(&server, "applied", None);
    write(&mut rig, "Looks good.");
    let posted = json!({"comments": [{"author": {"login": "eli"}, "body": "Looks good."}]});
    server.set_route("GET", &path, 200, detail(&posted));
    // Enter breaks the line; Cmd-Enter posts
    rig.enter(false);
    rig.type_text("Thanks.");
    assert!(server.seen_where("POST", OPERATIONS).is_empty());
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    let write = sent(&mut rig, &server, 1).remove(0);
    assert_eq!(write["kind"], "comment.create");
    assert_eq!(write["number"], 42);
    assert_eq!(write["body"], "Looks good.\nThanks.");
    wait_label(&mut rig, "Comment posted");
    wait_label(&mut rig, "Looks good.");
    assert!(server.seen_where("GET", &path).len() >= 2);
    // the box is empty again, so there is nothing to post
    rig.click_label("Comment");
    rig.nudge();
    assert_eq!(server.seen_where("POST", OPERATIONS).len(), 1);
}

#[test]
fn an_approval_names_the_commit_that_was_read() {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    answer(&server, "applied", None);
    write(&mut rig, "Ship it.");
    rig.click_label("Approve");
    let write = sent(&mut rig, &server, 1).remove(0);
    assert_eq!(write["kind"], "review.create");
    assert_eq!(write["event"], "APPROVE");
    assert_eq!(write["commit_id"], HEAD);
    assert_eq!(write["review_login"], "eli");
    assert_eq!(write["body"], "Ship it.");
    wait_label(&mut rig, "Approved");
}

#[test]
fn a_merge_is_confirmed_before_it_is_sent() {
    let server = FakeServer::start("alpha");
    let (mut rig, path) = open(&server, &json!({}));
    answer(&server, "applied", None);
    wait_label(&mut rig, "Ready to merge");
    rig.click_label("Squash and merge");
    // the second click of a double click lands on the confirmation
    rig.click_label("Squash and merge");
    rig.nudge();
    assert!(server.seen_where("POST", OPERATIONS).is_empty());
    wait_label(
        &mut rig,
        "Merge #42 at 1111111 into main? This can't be undone.",
    );
    // Cancel holds the keyboard
    rig.enter(false);
    wait_label(&mut rig, "Ready to merge");
    assert!(server.seen_where("POST", OPERATIONS).is_empty());

    rig.click_label("Squash and merge");
    rig.click_label("Rebase");
    server.set_route(
        "GET",
        &path,
        200,
        detail(&json!({"state": "merged", "actions": {"comment": true}})),
    );
    confirm(&mut rig, "Rebase and merge");
    let write = sent(&mut rig, &server, 1).remove(0);
    assert_eq!(write["kind"], "pull.merge");
    assert_eq!(write["commit_id"], HEAD);
    assert_eq!(write["base"], "main");
    assert_eq!(write["merge_method"], "rebase");
    wait_label(&mut rig, "Merged");
    for _ in 0..50 {
        rig.nudge();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(rig.center_of("Rebase and merge").is_none());
    assert!(rig.center_of("Comment").is_some());
}

#[test]
fn a_refusal_gives_the_reason_and_keeps_the_words() {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    answer(
        &server,
        "rejected",
        Some("the pull request is locked; nothing was sent"),
    );
    write(&mut rig, "Kept.");
    rig.click_label("Comment");
    wait_label(&mut rig, "The pull request is locked; nothing was sent");
    rig.click_label("Comment");
    let writes = sent(&mut rig, &server, 2);
    assert_eq!(writes[1]["body"], "Kept.");
    assert_ne!(writes[0]["id"], writes[1]["id"], "a new try is a new write");
}

/// Posts a comment whose answer never comes, and gives its id.
fn lose(rig: &mut Rig, server: &FakeServer) -> String {
    server.set_route("POST", OPERATIONS, 0, json!({}));
    write(rig, "Once.");
    rig.click_label("Comment");
    wait_label(
        rig,
        "The comment may have been posted: GitHub's answer was lost",
    );
    // the same words cannot be posted again beside it
    assert!(rig.center_of("Comment").is_none());
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    let write = sent(rig, server, 1).remove(0);
    format!("{OPERATIONS}/{}", write["id"].as_str().unwrap())
}

#[test]
fn a_lost_answer_is_asked_about_and_never_sent_again() {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    let asked = lose(&mut rig, &server);
    // a failure to ask says nothing of what happened
    let refusal = json!({"code": "unauthorized", "error": "the token was refused"});
    server.set_route("GET", &asked, 401, refusal);
    rig.click_label("Check again");
    wait_label(
        &mut rig,
        "The comment may have been posted: the token was refused",
    );
    let id = asked.rsplit('/').next().unwrap();
    let applied =
        json!({"id": id, "phase": "unknown", "observed_receipt": {"id": 19}, "error": null});
    server.set_route("GET", &asked, 200, applied);
    rig.click_label("Check again");
    wait_label(&mut rig, "Comment posted");
    assert_eq!(server.seen_where("POST", OPERATIONS).len(), 1);
}

#[test]
fn a_server_that_does_not_know_a_write_is_not_given_it() {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    let asked = lose(&mut rig, &server);
    let refusal = json!({"code": "not_found", "error": "no such operation"});
    server.set_route("GET", &asked, 404, refusal);
    rig.click_label("Check again");
    wait_label(
        &mut rig,
        "The comment may have been posted: no such operation",
    );
    assert_eq!(server.seen_where("POST", OPERATIONS).len(), 1);
    assert!(
        rig.center_of("Comment").is_none(),
        "a miss is not a refusal"
    );
    let id = asked.rsplit('/').next().unwrap();
    server.set_route(
        "GET",
        &asked,
        200,
        json!({"id":id,"phase":"unknown","observed_receipt":{"id":19}}),
    );
    rig.click_label("Check again");
    wait_label(&mut rig, "Comment posted");
    assert_eq!(server.seen_where("POST", OPERATIONS).len(), 1);
}

#[test]
fn a_closed_tab_keeps_the_comment_it_was_given() {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    write(&mut rig, "Not posted yet.");
    let pull = shown(&mut rig);
    rig.desk().close_view(pull);
    rig.nudge();
    wait_label(&mut rig, "#42 Fix act");
    click_row(&mut rig, "#42 Fix act");
    wait_label(&mut rig, "Discussion on act");
    assert_ne!(shown(&mut rig), pull);
    answer(&server, "applied", None);
    rig.click_label("Comment");
    let write = sent(&mut rig, &server, 1).remove(0);
    assert_eq!(write["body"], "Not posted yet.");
}

/// The question names a commit, a branch and the ways to merge. When one
/// of them changes it is asked again, not reworded under the pointer.
#[test]
fn a_question_that_no_longer_holds_is_closed() {
    for change in [
        json!({"head_sha": "3".repeat(40)}),
        json!({"base": {"ref": "next"}}),
        json!({"merge_methods": ["rebase"]}),
    ] {
        let server = FakeServer::start("alpha");
        let (mut rig, path) = open(&server, &json!({}));
        rig.click_label("Squash and merge");
        wait_label(&mut rig, "Cancel");
        server.set_route("GET", &path, 200, detail(&change));
        rig.click_label("Refresh");
        for _ in 0..250 {
            rig.nudge();
            if rig.center_of("Cancel").is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rig.center_of("Cancel").is_none(), "{change}");
        assert!(server.seen_where("POST", OPERATIONS).is_empty());
    }
}

#[test]
fn a_comment_from_the_keyboard_leaves_the_question() {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    answer(&server, "applied", None);
    write(&mut rig, "First this.");
    rig.click_label("Squash and merge");
    wait_label(&mut rig, "Cancel");
    rig.click_label(FIELD);
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    assert_eq!(sent(&mut rig, &server, 1)[0]["kind"], "comment.create");
    wait_label(&mut rig, "Comment posted");
    assert!(rig.center_of("Cancel").is_none());
}

/// A read that was out when the write landed may be from before it.
#[test]
fn a_write_is_followed_by_a_read_even_when_one_was_out() {
    let server = FakeServer::start("alpha");
    let (mut rig, path) = open(&server, &json!({}));
    answer(&server, "applied", None);
    write(&mut rig, "Posted.");
    let held = server.hold_next_route(&path);
    rig.click_label("Refresh");
    for _ in 0..20 {
        rig.nudge();
        std::thread::sleep(Duration::from_millis(10));
    }
    rig.click_label("Comment");
    wait_label(&mut rig, "Comment posted");
    let reads = server.seen_where("GET", &path).len();
    drop(held);
    for _ in 0..250 {
        rig.nudge();
        if server.seen_where("GET", &path).len() > reads {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the conversation was not read after the write");
}

#[test]
fn only_what_the_account_may_do_is_offered() {
    for (change, there, gone) in [
        (
            json!({"actions": {"comment": true, "merge": true}}),
            vec!["Comment", "Squash and merge"],
            vec!["Approve"],
        ),
        (
            json!({"actions": {"comment": true, "approve": true}}),
            vec!["Comment", "Approve"],
            vec!["Squash and merge", "Ready to merge"],
        ),
        // a server from before these writes says nothing about them
        (
            json!({"actions": null}),
            vec![],
            vec!["Comment", "Approve", "Squash and merge"],
        ),
    ] {
        let server = FakeServer::start("alpha");
        let mut change = change;
        if change["actions"].is_null() {
            change["actions"] = json!({});
        }
        let (mut rig, _) = open(&server, &change);
        rig.nudge();
        for label in there {
            assert!(rig.center_of(label).is_some(), "{change}: {label}");
        }
        for label in gone {
            assert!(rig.center_of(label).is_none(), "{change}: {label}");
        }
    }
}

#[test]
fn what_is_in_the_way_of_a_merge_is_said() {
    for (state, words) in [
        ("dirty", "Conflicts with main"),
        ("behind", "Behind main: update the branch first"),
        (
            "blocked",
            "Reviews or checks required by the branch are missing",
        ),
    ] {
        let server = FakeServer::start("alpha");
        let (mut rig, _) = open(&server, &json!({"mergeable_state": state}));
        wait_label(&mut rig, words);
        rig.click_label("Squash and merge");
        rig.nudge();
        assert!(rig.center_of("Cancel").is_none(), "{state}");
    }
}
