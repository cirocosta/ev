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
    // neither a failure to ask nor a server that does not know the write
    // says that it did not happen
    for (status, code, error) in [
        (401, "unauthorized", "the token was refused"),
        (404, "not_found", "no such operation"),
    ] {
        server.set_route("GET", &asked, status, json!({"code": code, "error": error}));
        rig.click_label("Check again");
        wait_label(
            &mut rig,
            &format!("The comment may have been posted: {error}"),
        );
        assert!(rig.center_of("Comment").is_none(), "{status}");
    }
    let id = asked.rsplit('/').next().unwrap();
    let applied =
        json!({"id": id, "phase": "unknown", "observed_receipt": {"id": 19}, "error": null});
    server.set_route("GET", &asked, 200, applied);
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

const RECOVERY: &str = "Unfinished pull request work";
const WORDS: &str = "  Keep my unsent review comment  ";

fn recover(rig: &mut Rig) {
    rig.script.command(ev_host::Command::QuitRequested);
    // The real host decision, not merely a draft predicate.
    rig.nudge();
    assert!(
        !rig.script.host().quit_called,
        "Quit lost a pull request draft"
    );
    wait_label(rig, RECOVERY);
}

#[test]
fn quit_pull_draft_active() {
    quit_pull_draft(false);
}

#[test]
fn quit_pull_draft_parked() {
    quit_pull_draft(true);
}

fn quit_pull_draft(parked: bool) {
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    write(&mut rig, WORDS);
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|w| w.text_input())
            .map(|i| i.text.as_str()),
        Some(WORDS)
    );
    if parked {
        let serial = shown(&mut rig);
        rig.desk().close_view(serial);
        rig.nudge();
    }
    recover(&mut rig);
    rig.click_label("Copy draft");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(WORDS));
    if parked {
        rig.click_label("Keep working");
    } else {
        use ev_host::{Button, Event, Pointer, PointerKind};
        // A press started in the old dialog may not release on the next.
        let at = rig.center_of("Discard local work").unwrap();
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (at.x, at.y),
        )));
        rig.send(Event::Pointer(
            Pointer::new(PointerKind::Down, (at.x, at.y)).with_button(Button::Left),
        ));
        rig.pump();
        rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    }
    rig.nudge();
    assert!(rig.center_of(RECOVERY).is_none());
    if !parked {
        assert_eq!(
            rig.script
                .window(rig.window)
                .and_then(|w| w.text_input())
                .map(|i| i.text.as_str()),
            Some(WORDS),
            "Escape restored the previous editor focus"
        );
    }
    recover(&mut rig);
    if !parked {
        use ev_host::{Button, Event, Pointer, PointerKind};
        let at = rig.center_of("Discard local work").unwrap();
        rig.send(Event::Pointer(
            Pointer::new(PointerKind::Up, (at.x, at.y)).with_button(Button::Left),
        ));
        rig.pump();
        assert!(rig.center_of(RECOVERY).is_some());
        copy_draft(&mut rig, WORDS);
    }
    wait_label(&mut rig, "Checkout: /act");
    rig.click_label("Discard local work");
    rig.nudge();
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("discarded work quits", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
    assert!(server.seen_where("POST", OPERATIONS).is_empty());
}

fn provider_calls(server: &FakeServer) -> usize {
    server
        .seen()
        .iter()
        .filter(|seen| {
            seen.path.starts_with("/v1/github/") || seen.path.starts_with("/v1/git/review")
        })
        .count()
}

fn copy_draft(rig: &mut Rig, text: &str) {
    rig.click_label("Copy draft");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(text));
}

fn discard_and_quit(rig: &mut Rig) {
    rig.click_label("Discard local work");
    rig.nudge();
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("discarded work quits", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
}

#[test]
fn quit_pull_draft_recovers_after_denial_and_changes() {
    for denied in [true, false] {
        let server = FakeServer::start("alpha");
        let (mut rig, path) = open(&server, &json!({}));
        write(&mut rig, WORDS);
        if denied {
            server.set_route(
                "GET",
                &path,
                404,
                json!({"code":"not_found","error":"Fixture pull no longer readable"}),
            );
            rig.click_label("Refresh");
            wait_label(&mut rig, "Fixture pull no longer readable");
        } else {
            let files = format!("{path}/files");
            server.set_route(
                "GET",
                &files,
                200,
                json!({
                    "repository":"example/act","number":42,"page":1,
                    "head_sha":HEAD,"base_sha":"2".repeat(40),
                    "items":[{"path":"src/test.rs","status":"modified","additions":1,"deletions":0,
                        "patch_state":"available","patch":"@@ -1,0 +1 @@\n+fixture"}]
                }),
            );
            click_row(&mut rig, "Changes");
            wait_label(&mut rig, "src/test.rs");
        }
        assert!(rig.center_of(FIELD).is_none());
        let before = provider_calls(&server);
        recover(&mut rig);
        // The dialog does not open or refresh the original reader.
        assert_eq!(provider_calls(&server), before);
        copy_draft(&mut rig, WORDS);
        rig.key(Key::Enter, Modifiers::META, code::RETURN);
        rig.type_text("must not go into the underlying reader");
        rig.nudge();
        copy_draft(&mut rig, WORDS);
        assert_eq!(provider_calls(&server), before);
        discard_and_quit(&mut rig);
        assert!(server.seen_where("POST", OPERATIONS).is_empty());
    }
}

#[test]
fn quit_pull_draft_distinct_active_and_parked_targets() {
    let server = FakeServer::start("alpha");
    repo(&server, "act");
    let (first, second) = two_pulls(&server, "act");
    server.set_route("GET", &first, 200, detail(&json!({})));
    let mut other = detail(&json!({"number":41,"title":"Other act","body":"Other discussion"}));
    other["item"]["number"] = json!(41);
    server.set_route("GET", &second, 200, other);
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix act");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix act");
    wait_label(&mut rig, "Discussion on act");
    write(&mut rig, "Draft on 42");
    show_view(&mut rig, inbox);
    click_row(&mut rig, "#41 Other act");
    wait_label(&mut rig, "Other discussion");
    write(&mut rig, "Draft on 41");
    let serial = shown(&mut rig);
    rig.desk().close_view(serial);
    rig.nudge();

    recover(&mut rig);
    wait_label(&mut rig, "alpha · github.com/example/act · #42");
    copy_draft(&mut rig, "Draft on 42");
    rig.click_label("Discard local work");
    rig.nudge();
    recover(&mut rig);
    wait_label(&mut rig, "alpha · github.com/example/act · #41");
    copy_draft(&mut rig, "Draft on 41");
    discard_and_quit(&mut rig);
    assert!(server.seen_where("POST", OPERATIONS).is_empty());
}

#[test]
fn quit_pull_draft_uncertain_receipt_is_local_only() {
    for parked in [false, true] {
        let server = FakeServer::start("alpha");
        let (mut rig, _) = open(&server, &json!({}));
        let asked = lose(&mut rig, &server);
        let id = asked.rsplit('/').next().unwrap();
        if parked {
            let serial = shown(&mut rig);
            rig.desk().close_view(serial);
            rig.nudge();
        }
        let before = provider_calls(&server);
        recover(&mut rig);
        wait_label(&mut rig, "May have been applied");
        copy_draft(&mut rig, "Once.");
        rig.click_label("Copy operation details");
        let copy: serde_json::Value =
            serde_json::from_str(rig.script.host().clipboard.as_deref().unwrap()).unwrap();
        assert_eq!(copy["machine"], "alpha");
        assert_eq!(copy["repository"]["host"], "github.com");
        assert!(
            copy["repository"].get("web_url").is_none(),
            "never copy the raw remote URL"
        );
        assert_eq!(copy["repository"]["owner"], "example");
        assert_eq!(copy["repository"]["name"], "act");
        assert_eq!(copy["write"]["id"], id);
        assert_eq!(copy["write"]["expected_login"], "eli");
        assert_eq!(copy["write"]["number"], 42);
        assert_eq!(copy["write"]["body"], "Once.");
        assert_eq!(provider_calls(&server), before);
        assert!(server.seen_where("GET", &asked).is_empty());
        discard_and_quit(&mut rig);
        assert_eq!(server.seen_where("POST", OPERATIONS).len(), 1);
    }
}

#[test]
fn quit_pull_draft_newer_words_survive_receipt_and_stale_discard_press() {
    use ev_host::{Button, Event, Pointer, PointerKind};
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    answer(&server, "applied", None);
    let mut held = server.hold_next_route(OPERATIONS);
    write(&mut rig, "Original");
    rig.click_label("Comment");
    rig.settle("write held", |_| held.entered.try_recv().is_ok());
    rig.click_label(FIELD);
    rig.cmd('a', code::A);
    rig.type_text("Newer unsent words");
    recover(&mut rig);
    copy_draft(&mut rig, "Newer unsent words");
    let at = rig.center_of("Discard local work").unwrap();
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (at.x, at.y),
    )));
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Down, (at.x, at.y)).with_button(Button::Left),
    ));
    rig.pump();
    held.release.send(()).unwrap();
    for _ in 0..250 {
        rig.nudge();
        if rig.center_of("Copy operation details").is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(rig.center_of("Copy operation details").is_none());
    let at = rig.center_of("Discard local work").unwrap();
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Up, (at.x, at.y)).with_button(Button::Left),
    ));
    rig.pump();
    assert!(rig.center_of(RECOVERY).is_some());
    copy_draft(&mut rig, "Newer unsent words");
    discard_and_quit(&mut rig);
    assert_eq!(server.seen_where("POST", OPERATIONS).len(), 1);
}

#[test]
fn quit_pull_draft_unbuilt_submit_before_quit_never_dispatches() {
    use ev_host::{Event, KeyEvent, KeyState};
    let server = FakeServer::start("alpha");
    let (mut rig, _) = open(&server, &json!({}));
    answer(&server, "applied", None);
    write(&mut rig, WORDS);
    let before = provider_calls(&server);
    // The targeted field key and Quit arrive before the window draws. The
    // accepted edit may become queued, but recovery must not dispatch it.
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter)
            .with_modifiers(Modifiers::META)
            .with_code(code::RETURN),
    ));
    recover(&mut rig);
    copy_draft(&mut rig, WORDS);
    assert_eq!(provider_calls(&server), before);
    discard_and_quit(&mut rig);
    assert!(server.seen_where("POST", OPERATIONS).is_empty());
}

#[test]
fn quit_pull_draft_retired_remote_route_needs_no_provider() {
    use std::sync::Arc;
    let local = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let replacement = FakeServer::start("ssh:beta");
    repo(&replacement, "replacement");
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(old.path())),
    ]);
    let path = format!("{}/42", repo(&old, "act"));
    old.set_route("GET", &path, 200, detail(&json!({})));
    let key = SessionKey::new("ssh:beta", ID);
    let mut config = ClientConfig::new("pull-quit-retired-route").socket(local.path());
    config.discover_interval = Duration::from_millis(50);
    let source = Arc::new(ClientSource::new(config));
    let mut setup = Setup::new(source.clone());
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("remote endpoint is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix act");
    click_row(&mut rig, "#42 Fix act");
    wait_label(&mut rig, "Discussion on act");
    write(&mut rig, WORDS);
    let route = source.directory_route("ssh:beta").expect("the old route");
    assert!(route.is_current());
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(replacement.path())),
    ]);
    rig.settle("old route retired and replacement listed", |_| {
        !route.is_current() && !replacement.seen_where("GET", "/v1/sessions").is_empty()
    });
    let before = provider_calls(&old);
    let replacement_before = provider_calls(&replacement);
    recover(&mut rig);
    wait_label(&mut rig, "ssh:beta · github.com/example/act · #42");
    copy_draft(&mut rig, WORDS);
    assert_eq!(provider_calls(&old), before);
    assert_eq!(provider_calls(&local), 0);
    assert_eq!(provider_calls(&replacement), replacement_before);
    discard_and_quit(&mut rig);
    assert!(old.seen_where("POST", OPERATIONS).is_empty());
}
