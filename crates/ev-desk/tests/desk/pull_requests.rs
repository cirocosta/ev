use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit, code};

use std::sync::Arc;
use std::time::Duration;

use ev_client::Endpoint;
use ev_desk::app::{Desk, Setup};
use ev_desk::keys::{Action, PaneAction};
use ev_desk::panes::Resource;
use ev_desk::views::Body;
use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey, Source, Status};
use serde_json::json;

use crate::common::views::tree_node;
use crate::common::{Rig, calm, journal};
use crate::fake_server::{FakeServer, machine, session};

mod act;

const ID: &str = "0123456789abcdef0123456789abcdef";
const CREATE: &str = "/v1/volume-sessions";

fn repo(server: &FakeServer, name: &str) -> String {
    let path = format!("/v1/github/repos/example/{name}/pulls");
    server.set_route(
        "POST",
        "/v1/git/review",
        200,
        json!({"kind":"repository","value":{"root":format!("/{name}"),"refs":[]}}),
    );
    // the fixture routes the two git-review operations by their request body
    server.set_git_hub_repository(json!({"kind":"git_hub_repository","value":{"web_url":"https://github.com","owner":"example","name":name}}));
    let item =
        json!({"number":42,"title":format!("Fix {name}"),"state":"open","author":{"login":"maya"}});
    server.set_route(
        "GET",
        &path,
        200,
        json!({"repository":format!("example/{name}"),"items":[item],"next":null}),
    );
    let mut detail = item;
    detail["body"] = json!(format!("Discussion on {name}"));
    server.set_route("GET", &format!("{path}/42"), 200, json!({"repository":format!("example/{name}"),"item":detail,"comments":[],"reviews":[],"threads":[],"complete":true}));
    server.set_route(
        "POST",
        CREATE,
        403,
        json!({"code":"forbidden","error":"Fixture records the create without creating a volume"}),
    );
    server.set_sessions(&[session(ID, name, "idle", "2026-10-18T10:00:03Z")]);
    server.set_journal(
        ID,
        journal(&[("hello", "hi")])
            .replace("\"/w\"", &format!("\"/{name}\""))
            .lines()
            .map(str::to_owned)
            .collect(),
    );
    path
}

fn wait_label(rig: &mut Rig, label: &str) {
    for _ in 0..250 {
        rig.nudge();
        if rig.center_of(label).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("missing {label}");
}

/// Waits until a session can start from the pull request. The button that
/// cannot yet shows the same words under another name, so the words alone
/// do not say it takes a click.
fn wait_ready(rig: &mut Rig) {
    for _ in 0..250 {
        rig.nudge();
        if rig.center_of("Session not ready").is_none() && rig.center_of("Start session").is_some()
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the session never became ready to start");
}

/// Clicks a row below the tab strip, never the pull tab that may carry the
/// same words.
fn click_row(rig: &mut Rig, label: &str) {
    let rect = tree_node(rig, label).unwrap_or_else(|| panic!("no row labelled {label:?}"));
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

/// Stop on the release frame before a second draw can hide stale controls.
fn release_frame(rig: &mut Rig, label: &str) {
    let rect = tree_node(rig, label).unwrap();
    let point = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let button = |kind| {
        Event::Pointer(
            Pointer::new(kind, point)
                .with_button(ev_host::Button::Left)
                .with_clicks(1),
        )
    };
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, point)));
    rig.pump();
    rig.send(button(PointerKind::Down));
    rig.pump();
    rig.send(button(PointerKind::Up));
    assert!(rig.script.frame(rig.window));
}

fn selected(rig: &Rig, label: &str) -> bool {
    use ev_desk::chrome::controls::{Kind, State, look};
    use ev_draw::color::Paint;

    let rect = tree_node(rig, label).unwrap();
    let fill = Paint::indexed(look(Kind::Ghost, State::Pressed).fill.unwrap());
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .any(|(i, slot)| {
            i.fill_paint() == fill
                && (i.rect[0] + slot.offset[0] - rect.x).abs() < 0.5
                && (i.rect[1] + slot.offset[1] - rect.y).abs() < 0.5
        })
}

fn shown(rig: &mut Rig) -> u64 {
    rig.desk().views().shown.expect("a view is on screen")
}

fn show_view(rig: &mut Rig, serial: u64) {
    rig.desk().show_view(serial);
    rig.nudge();
}

fn pull_serials(rig: &mut Rig) -> Vec<(u64, String)> {
    rig.desk()
        .views()
        .iter()
        .filter(|view| view.label().starts_with('#'))
        .map(|view| (view.serial, view.label().to_owned()))
        .collect()
}

#[allow(clippy::too_many_lines)] // the cross-worktree case keeps its reply ordering visible
#[test]
fn late_same_number_detail_does_not_cross_worktrees() {
    let a = FakeServer::start("alpha");
    let b = FakeServer::start("ssh:beta");
    a.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(b.path())),
    ]);
    let pulls_a = repo(&a, "alpha-only");
    let pulls_b = repo(&b, "beta-only");
    let detail_a = format!("{pulls_a}/42");
    let detail_b = format!("{pulls_b}/42");
    let held = a.hold_next_route(&detail_a);
    let local = SessionKey::new("alpha", ID);
    let remote = SessionKey::new("ssh:beta", ID);
    let mut config = ClientConfig::new("pull-requests-fixture");
    config.local = Endpoint::Socket(a.path().to_path_buf());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![local.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    for (key, server, title, detail) in [
        (&local, &a, "#42 Fix alpha-only", &detail_a),
        (&remote, &b, "#42 Fix beta-only", &detail_b),
    ] {
        rig.desk().open_session(key);
        rig.settle("selected session is live", |desk| {
            desk.active_key() == Some(key)
                && desk.feed().is_some_and(|feed| {
                    feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
                })
        });
        rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
        rig.click_label("Pull Requests");
        wait_label(&mut rig, title);
        assert!(server.seen_where("GET", detail).is_empty());
        click_row(&mut rig, title);
        if key == &local {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while a.seen_where("GET", &detail_a).is_empty() {
                assert!(std::time::Instant::now() < deadline);
                rig.nudge();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    wait_ready(&mut rig);
    a.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), held.entered)
            .await
            .unwrap()
            .unwrap();
    });
    let inbox = Arc::clone(rig.desk().inbox());
    let waker = ev_host::Waker::new(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(|| {}),
    );
    held.release.send(()).unwrap();
    let mut mail = a.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut mail = Vec::new();
            loop {
                inbox.wait_for_mail().await;
                while let Some(reply) = inbox.pop() {
                    let late = match &reply {
                        ev_desk::wiring::Mail::Pulls(_, _, answer) => matches!(
                            &answer.reply,
                            Ok(shared) if matches!(
                                &**shared,
                                ev_live::github_pulls::Reply::Conversation(detail)
                                    if detail.repository == "example/alpha-only"
                            )
                        ),
                        _ => false,
                    };
                    mail.push(reply);
                    if late {
                        return mail;
                    }
                }
            }
        })
        .await
        .expect("A's late conversation arrived")
    });
    for reply in mail.drain(..) {
        inbox.push(reply, &waker);
    }
    wait_label(&mut rig, "Discussion on beta-only");
    assert!(rig.center_of("Discussion on alpha-only").is_none());
    assert_eq!(a.seen_where("GET", &detail_a).len(), 1);
    assert_eq!(b.seen_where("GET", &detail_b).len(), 1);
    assert!(a.seen_where("POST", CREATE).is_empty());
    assert!(b.seen_where("POST", CREATE).is_empty());
    rig.click_label("Start session");
    assert!(b.seen_where("POST", CREATE).is_empty());
    // the pinned pull request is a pill at the box's start
    assert!(
        rig.desk()
            .start_message()
            .is_some_and(|m| m.starts_with("beta-only#42 ")),
        "{:?}",
        rig.desk().start_message()
    );
    rig.type_text("Address the review");
    rig.enter(false);
    rig.settle("preparation reached B", |_| {
        !b.seen_where("POST", CREATE).is_empty()
    });
    assert!(a.seen_where("POST", CREATE).is_empty());
    let attempts = b.seen_where("POST", CREATE);
    assert_eq!(attempts.len(), 1);
    assert!(
        attempts[0]
            .body
            .to_string()
            .contains("https://github.com/example/beta-only/pull/42")
    );
}

#[test]
fn staged_start_cannot_cross_a_replaced_endpoint() {
    let local = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let replacement = FakeServer::start("ssh:beta");
    let advertise = |endpoint: &FakeServer| {
        local.set_machines(vec![
            machine("alpha", true, None),
            machine("ssh:beta", false, Some(endpoint.path())),
        ]);
    };
    advertise(&old);
    let pulls = repo(&old, "old-endpoint");
    repo(&replacement, "replacement");
    let key = SessionKey::new("ssh:beta", ID);
    let mut config = ClientConfig::new("pull-replacement-fixture").socket(local.path());
    config.discover_interval = Duration::from_millis(50);
    let source = Arc::new(ClientSource::new(config));
    let mut setup = Setup::new(source.clone());
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("old endpoint is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix old-endpoint");
    assert_eq!(
        old.seen_where("GET", &pulls)[0].path,
        format!("{pulls}?page=1&warm=1")
    );
    click_row(&mut rig, "#42 Fix old-endpoint");
    wait_ready(&mut rig);
    rig.click_label("Start session");
    let route = source.directory_route("ssh:beta").unwrap();
    assert!(route.is_current());
    advertise(&replacement);
    rig.settle("old route retired and replacement listed", |_| {
        !route.is_current() && !replacement.seen_where("GET", "/v1/sessions").is_empty()
    });
    rig.type_text("Address the review");
    rig.enter(false);
    wait_label(
        &mut rig,
        "The pull request target changed. Open it again in Changes.",
    );
    assert!(old.seen_where("POST", CREATE).is_empty());
    assert!(replacement.seen_where("POST", CREATE).is_empty());
}

#[test]
fn a_warm_page_without_a_hint_offers_explicit_revalidation() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "warm");
    server.set_route(
        "GET",
        &pulls,
        200,
        json!({
            "repository":"example/warm","source":"warm","next":null,
            "items":[{"number":42,"title":"Fix warm","state":"open","author":{"login":"maya"}}],
        }),
    );
    let key = SessionKey::new("alpha", ID);
    let config = ClientConfig::new("pull-no-hint").socket(server.path());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("fixture is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix warm");
    assert_eq!(server.seen_where("GET", &pulls).len(), 1);
    rig.click_label("Load More");
    rig.settle("Load More revalidates page one", |_| {
        server.seen_where("GET", &pulls).len() == 2
    });
    assert_eq!(
        server.seen_where("GET", &pulls)[1].path,
        format!("{pulls}?page=1&warm=1&refresh=1")
    );
}

fn open_pulls(server: &FakeServer) -> Rig {
    let key = SessionKey::new("alpha", ID);
    let mut setup = Setup::new(Arc::new(ClientSource::new(
        ClientConfig::new("pull-paging").socket(server.path()),
    )));
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("fixture is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    rig
}

#[test]
fn a_narrow_pull_tab_keeps_refresh_and_session_action_on_one_row() {
    let server = FakeServer::start("alpha");
    let path = repo(&server, "narrow");
    let detail = format!("{path}/42");
    server.set_route("GET", &detail, 200, json!({
        "repository": "example/narrow", "item": {"number": 42, "title": "Fix narrow", "state": "open", "author": {"login": "maya"}, "body": "## Discussion on narrow\n\n- A readable list item.\n\n| Name | Count |\n| --- | --- |\n| Test | 1 |\n\n![](https://example.com/capture.png)"},
        "comments": [{"author": {"login": "maya"}, "body": "## Follow-up comment"}],
        "reviews": [], "threads": [], "complete": true,
    }));
    let mut rig = open_pulls(&server);
    rig.resize(640.0, 720.0);
    wait_label(&mut rig, "#42 Fix narrow");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix narrow");
    wait_label(&mut rig, "Discussion on narrow");
    wait_label(&mut rig, "A readable list item.");
    wait_label(&mut rig, "Test | 1");
    wait_label(&mut rig, "Image: https://example.com/capture.png");
    wait_label(&mut rig, "Follow-up comment");
    let pull = shown(&mut rig);
    assert_ne!(pull, inbox);
    let (rx, ry, rw, rh) = rig.rect_of("Refresh").expect("refresh");
    let (sx, sy, sw, sh) = rig.rect_of("Start session").expect("start");
    assert!(rx >= 0.0 && rx + rw <= 640.0);
    assert!(sx + sw <= 640.0);
    assert!(ry < sy + sh && sy < ry + rh, "actions share a row");
    assert!(rx + rw <= sx, "refresh stays left of start");
    assert!(rig.rect_of("Back to pull requests").is_none());
    assert_eq!(server.seen_where("GET", &detail).len(), 1);
    show_view(&mut rig, inbox);
    click_row(&mut rig, "#42 Fix narrow");
    wait_label(&mut rig, "Follow-up comment");
    assert_eq!(
        shown(&mut rig),
        pull,
        "the existing tab focuses instead of a second one"
    );
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        1,
        "refocusing a pull tab reads nothing again"
    );
    assert_eq!(pull_serials(&mut rig).len(), 1);
}

#[test]
fn pull_summary_disclosure_and_native_changes_keep_one_tab() {
    let server = FakeServer::start("alpha");
    let path = repo(&server, "paint");
    let detail = format!("{path}/42");
    let files = format!("{detail}/files");
    let mut summary = conversation("paint", 42, "Fix paint", "Discussion on paint", &[]);
    summary["head_sha"] = json!("1".repeat(40));
    summary["base_sha"] = json!("2".repeat(40));
    server.set_route("GET", &detail, 200, summary);
    server.set_route(
        "GET",
        &files,
        200,
        json!({
            "repository": "example/paint", "number": 42, "page": 1,
            "head_sha": "1".repeat(40), "base_sha": "2".repeat(40),
            "additions": 1, "deletions": 1, "items": [
                {"path": "src/diff.rs", "status": "modified", "additions": 1, "deletions": 1,
                 "patch_state": "available", "patch": "@@ -1 +1 @@\n-old line\n+new line"},
                {"path": "draw.png", "status": "modified", "additions": 0, "deletions": 0,
                 "patch_state": "unavailable", "patch": null}
            ]
        }),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix paint");
    click_row(&mut rig, "#42 Fix paint");
    wait_label(&mut rig, "Discussion on paint");
    let tab = shown(&mut rig);
    assert!(server.seen_where("GET", &files).is_empty());
    release_frame(&mut rig, "Hide description");
    assert!(rig.center_of("Hide description").is_some());
    assert!(rig.center_of("Discussion on paint").is_some());
    assert!(rig.script.frame(rig.window));
    assert!(rig.center_of("Show description").is_some());
    assert!(rig.center_of("Discussion on paint").is_none());
    let mut held = server.hold_next_route(&files);
    click_row(&mut rig, "Changes");
    rig.settle("file page requested", |_| held.entered.try_recv().is_ok());
    click_row(&mut rig, "Summary");
    wait_label(&mut rig, "Show description");
    click_row(&mut rig, "Changes");
    held.release.send(()).unwrap();
    rig.settle("the new line is presented", |desk| {
        painted_patch(desk, "new line")
    });
    assert_eq!(
        server.seen_where("GET", &files)[0].path,
        format!("{files}?page=1")
    );
    click_row(&mut rig, "draw.png");
    wait_label(
        &mut rig,
        "Patch unavailable here. Open Files on GitHub for the full change.",
    );
    release_frame(&mut rig, "Summary");
    assert!(selected(&rig, "Changes"));
    assert!(!selected(&rig, "Summary"));
    assert!(rig.center_of("draw.png").is_some());
    assert!(rig.script.frame(rig.window));
    assert!(selected(&rig, "Summary"));
    assert!(!selected(&rig, "Changes"));
    assert!(rig.center_of("Show description").is_some());
    release_frame(&mut rig, "Show description");
    assert!(rig.center_of("Show description").is_some());
    assert!(rig.center_of("Discussion on paint").is_none());
    assert!(rig.script.frame(rig.window));
    assert!(rig.center_of("Discussion on paint").is_some());
    assert_eq!(shown(&mut rig), tab);
    assert_eq!(server.seen_where("GET", &files).len(), 1);
}

#[test]
fn both_summary_pins_are_required_before_a_held_file_page_can_render() {
    for missing in ["head_sha", "base_sha"] {
        let server = FakeServer::start("alpha");
        let path = repo(&server, "paint");
        let detail = format!("{path}/42");
        let files = format!("{detail}/files");
        let mut summary = conversation("paint", 42, "Fix paint", "Older server summary", &[]);
        summary["head_sha"] = json!("1".repeat(40));
        summary["base_sha"] = json!("2".repeat(40));
        summary.as_object_mut().unwrap().remove(missing);
        server.set_route("GET", &detail, 200, summary);
        server.set_route(
            "GET",
            &files,
            200,
            json!({
                "repository": "example/paint", "number": 42, "page": 1,
                "head_sha": "1".repeat(40), "base_sha": "2".repeat(40), "items": [
                    {"path":"src/diff.rs", "status":"modified", "additions":1, "deletions":0,
                     "patch_state":"available", "patch":"@@ -1,0 +1 @@\n+unverified change"}
                ]
            }),
        );
        let mut rig = open_pulls(&server);
        wait_label(&mut rig, "#42 Fix paint");
        click_row(&mut rig, "#42 Fix paint");
        wait_label(&mut rig, "Older server summary");
        let mut held = server.hold_next_route(&files);
        click_row(&mut rig, "Changes");
        rig.settle("file page requested", |_| held.entered.try_recv().is_ok());
        held.release.send(()).unwrap();
        wait_label(&mut rig, "Could not verify the pull request revision.");
        assert!(
            !painted_patch(rig.desk(), "unverified change"),
            "missing {missing}"
        );
        assert!(rig.center_of("Reload changes").is_some());
        assert!(rig.center_of("Files on GitHub").is_some());
        click_row(&mut rig, "Summary");
        wait_label(&mut rig, "Older server summary");
    }
}

#[test]
fn a_changed_pull_revision_does_not_display_the_new_patch_under_an_old_summary() {
    let server = FakeServer::start("alpha");
    let path = repo(&server, "paint");
    let detail = format!("{path}/42");
    let files = format!("{detail}/files");
    let mut summary = conversation("paint", 42, "Fix paint", "Original summary", &[]);
    summary["head_sha"] = json!("1".repeat(40));
    summary["base_sha"] = json!("2".repeat(40));
    server.set_route("GET", &detail, 200, summary.clone());
    server.set_route(
        "GET",
        &files,
        200,
        json!({
            "repository": "example/paint", "number": 42, "page": 1,
            "head_sha": "3".repeat(40), "base_sha": "2".repeat(40), "items": [
                {"path":"src/diff.rs", "status":"modified", "additions":1, "deletions":0,
                 "patch_state":"available", "patch":"@@ -1,0 +1 @@\n+new revision"}
            ]
        }),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix paint");
    click_row(&mut rig, "#42 Fix paint");
    wait_label(&mut rig, "Original summary");
    click_row(&mut rig, "Changes");
    wait_label(
        &mut rig,
        "The pull request changed. Refresh to read the latest revision.",
    );
    assert!(!painted_patch(rig.desk(), "new revision"));
    summary["head_sha"] = json!("3".repeat(40));
    server.set_route("GET", &detail, 200, summary);
    click_row(&mut rig, "Reload changes");
    rig.settle("the refreshed revision is presented", |desk| {
        painted_patch(desk, "new revision")
    });
    assert_eq!(server.seen_where("GET", &files).len(), 2);
}

#[test]
fn refreshing_changes_keeps_the_selected_file_by_path() {
    let server = FakeServer::start("alpha");
    let detail = format!("{}/42", repo(&server, "paint"));
    let files = format!("{detail}/files");
    let mut summary = conversation("paint", 42, "Fix paint", "Original summary", &[]);
    let page = |head: &str, names: &[&str]| {
        json!({
            "repository": "example/paint", "number": 42, "page": 1,
            "head_sha": head.repeat(40), "base_sha": "2".repeat(40),
            "items": names.iter().map(|name| json!({
                "path": format!("src/{name}.rs"), "status": "modified",
                "additions": 1, "deletions": 0, "patch_state": "available",
                "patch": format!("@@ -1,0 +1 @@\n+{name} at {head}")
            })).collect::<Vec<_>>()
        })
    };
    summary["head_sha"] = json!("1".repeat(40));
    summary["base_sha"] = json!("2".repeat(40));
    server.set_route("GET", &detail, 200, summary.clone());
    server.set_route("GET", &files, 200, page("1", &["a", "b"]));
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix paint");
    click_row(&mut rig, "#42 Fix paint");
    wait_label(&mut rig, "Original summary");
    click_row(&mut rig, "Changes");
    wait_label(&mut rig, "src/b.rs");
    click_row(&mut rig, "src/b.rs");
    rig.settle("the selected patch is painted", |desk| {
        painted_patch(desk, "b at 1")
    });

    summary["head_sha"] = json!("3".repeat(40));
    server.set_route("GET", &detail, 200, summary);
    server.set_route("GET", &files, 200, page("3", &["new", "a", "b"]));
    click_row(&mut rig, "Refresh");
    wait_label(&mut rig, "src/new.rs");
    assert!(selected(&rig, "src/b.rs"), "the same file stays selected");
    rig.settle("the refreshed selected patch is painted", |desk| {
        painted_patch(desk, "b at 3")
    });
}

fn painted_patch(desk: &Desk, needle: &str) -> bool {
    let views = desk.views();
    let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
        panic!("expected a pull request tab");
    };
    review.patch_rows().any(|row| {
        row.chunk
            .into_iter()
            .flat_map(ev_draw::chunk::Chunk::texts)
            .any(|text| text.shaped.source() == Some(needle))
    })
}

#[test]
fn narrow_pull_patch_presents_only_the_viewport_and_resets_for_another_file() {
    use std::fmt::Write;

    let server = FakeServer::start("alpha");
    let detail = format!("{}/42", repo(&server, "paint"));
    let mut summary = conversation("paint", 42, "Fix paint", "Discussion on paint", &[]);
    summary["head_sha"] = json!("1".repeat(40));
    summary["base_sha"] = json!("2".repeat(40));
    server.set_route("GET", &detail, 200, summary);
    let mut patch = String::from("@@ -1,0 +1,239 @@\n+fixture start\n");
    let repeated = "near-limit ".repeat(12);
    for n in 1..238 {
        writeln!(patch, "+{n:03} {repeated}").unwrap();
    }
    patch.push_str("+fixture tail");
    assert!((30_000..=32_768).contains(&patch.len()));
    server.set_route(
        "GET",
        &format!("{detail}/files"),
        200,
        json!({
            "repository": "example/paint", "number": 42, "page": 1,
            "head_sha": "1".repeat(40), "base_sha": "2".repeat(40), "items": [
                {"path":"src/large.rs", "status":"modified", "additions":239, "deletions":0,
                 "patch_state":"available", "patch":patch},
                {"path":"src/short.rs", "status":"modified", "additions":1, "deletions":0,
                 "patch_state":"available", "patch":"@@ -1,0 +1 @@\n+short fixture"}
            ]
        }),
    );
    let mut rig = open_pulls(&server);
    rig.resize(640.0, 520.0);
    wait_label(&mut rig, "#42 Fix paint");
    click_row(&mut rig, "#42 Fix paint");
    wait_label(&mut rig, "Discussion on paint");
    click_row(&mut rig, "Changes");
    wait_label(&mut rig, "src/large.rs");
    rig.settle("patch is painted in the shared virtual surface", |desk| {
        painted_patch(desk, "fixture start")
    });
    assert!(!painted_patch(rig.desk(), "fixture tail"));
    let (count, clip) = {
        let views = rig.desk().views();
        let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
            panic!("expected a pull request tab");
        };
        (review.patch_rows().count(), review.patch_clip())
    };
    assert!((1..80).contains(&count), "{count} patch rows present");
    rig.send(Event::Scroll(
        Scroll::new((0.0, -100_000.0), ScrollUnit::Pixels)
            .with_position((clip.x + clip.w * 0.5, clip.y + clip.h * 0.5)),
    ));
    rig.settle("the patch tail is painted", |desk| {
        painted_patch(desk, "fixture tail")
    });
    assert!(!painted_patch(rig.desk(), "fixture start"));
    release_frame(&mut rig, "src/short.rs");
    assert!(selected(&rig, "src/large.rs"));
    assert!(!selected(&rig, "src/short.rs"));
    assert!(painted_patch(rig.desk(), "fixture tail"));
    assert!(rig.script.frame(rig.window));
    assert!(selected(&rig, "src/short.rs"));
    assert!(!selected(&rig, "src/large.rs"));
    // rows past the frame's time for text are painted a frame later
    rig.settle("the short patch is painted", |desk| {
        painted_patch(desk, "short fixture")
    });
    assert!(!painted_patch(rig.desk(), "fixture tail"));
    release_frame(&mut rig, "src/large.rs");
    assert!(selected(&rig, "src/short.rs"));
    assert!(!selected(&rig, "src/large.rs"));
    assert!(painted_patch(rig.desk(), "short fixture"));
    assert!(rig.script.frame(rig.window));
    assert!(selected(&rig, "src/large.rs"));
    assert!(!selected(&rig, "src/short.rs"));
    rig.settle("the large patch is painted from its top", |desk| {
        painted_patch(desk, "fixture start")
    });
    assert!(!painted_patch(rig.desk(), "fixture tail"));
    assert_eq!(
        server.seen_where("GET", &format!("{detail}/files")).len(),
        1
    );
}

/// A fixture with every shape the reader groups: written comments with and
/// without a time, a review batch GitHub wraps around inline comments, a
/// substantive review event, and a file thread with a reply.
fn grouped_conversation(number: u64, title: &str) -> serde_json::Value {
    json!({
        "repository": "example/groups",
        "item": {
            "number": number,
            "title": title,
            "state": "open",
            "author": {"login": "maya"},
            "body": "Body of the groups pull.",
        },
        "comments": [
            {"author": {"login": "eli"}, "body": "A note with a time.", "created_at": "2026-10-18T14:03:00Z"},
            {"author": {"login": "old"}, "body": "A note from an older payload."},
        ],
        "reviews": [
            {"author": {"login": "ghost"}, "state": "COMMENTED", "body": "", "submitted_at": "2026-10-18T16:00:00Z"},
            {"author": {"login": "ada"}, "state": "APPROVED", "body": "", "submitted_at": "2026-10-19T09:12:00Z"},
            {"author": {"login": "sam"}, "state": "CHANGES_REQUESTED", "body": "Please cover the narrow layout.", "submitted_at": "2026-10-19T10:04:00Z"},
        ],
        "threads": [{
            "path": "src/review.rs",
            "line": 42,
            "resolved": false,
            "outdated": false,
            "html_url": "https://github.com/example/groups/pull/42#discussion_r1",
            "comments": [
                {"author": {"login": "riley"}, "body": "Keep this check tied to the selected route.", "created_at": "2026-10-18T16:00:00Z"},
                {"author": {"login": "maya"}, "body": "Covered by the route fence.", "created_at": "2026-10-18T17:05:00Z"},
            ],
        }],
        "complete": true,
    })
}

#[test]
fn activity_reads_in_time_order_and_skips_bodyless_comment_wrappers() {
    let server = FakeServer::start("alpha");
    repo(&server, "groups");
    let (detail, _other) = two_pulls(&server, "groups");
    server.set_route("GET", &detail, 200, grouped_conversation(42, "Fix groups"));
    let mut rig = open_pulls(&server);
    rig.resize(1280.0, 1600.0);
    wait_label(&mut rig, "#42 Fix groups");
    click_row(&mut rig, "#42 Fix groups");
    wait_label(&mut rig, "A note with a time.");
    // the full date is the accessible name of the short age, in the reader's zone
    let at = |raw: &str| {
        ev_desk::zone::local(
            chrono::DateTime::parse_from_rfc3339(raw).expect("a time"),
            "%b %-d, %Y at %H:%M",
        )
    };
    wait_label(&mut rig, &at("2026-10-18T14:03:00Z"));
    wait_label(&mut rig, &at("2026-10-19T09:12:00Z"));
    wait_label(&mut rig, &at("2026-10-18T17:05:00Z"));
    // the review GitHub writes for inline comments alone says nothing the
    // threads do not say, and is left out; its author is seen nowhere else
    assert!(
        rig.center_of("ghost").is_none() && rig.center_of("ghost commented").is_none(),
        "a bodyless COMMENTED wrapper is not an entry"
    );
    // an approval and a request for changes are events of their own
    wait_label(&mut rig, "ada approved these changes");
    wait_label(&mut rig, "sam requested changes");
    wait_label(&mut rig, "Please cover the narrow layout.");
    // an entry with no time still reads
    wait_label(&mut rig, "A note from an older payload.");
    wait_label(&mut rig, "Covered by the route fence.");
    let note = rig.rect_of("A note with a time.").expect("first note");
    let root = rig
        .rect_of("Keep this check tied to the selected route.")
        .expect("thread root");
    let reply = rig.rect_of("Covered by the route fence.").expect("reply");
    let approval = rig.rect_of("ada approved these changes").expect("approval");
    assert!(
        note.1 < root.1 && root.1 < reply.1 && reply.1 < approval.1,
        "the note, the thread with its reply and the approval read by time"
    );
    assert!(
        root.0 < reply.0,
        "a reply is indented under the comment it answers"
    );
    click_row(&mut rig, "Hide activity");
    wait_label(&mut rig, "Show activity");
    assert!(rig.center_of("A note with a time.").is_none());
}

#[test]
fn the_card_says_only_what_the_server_told_and_long_text_folds() {
    let server = FakeServer::start("alpha");
    repo(&server, "facts");
    let (detail, other) = two_pulls(&server, "facts");
    let long: String = (0..30).fold(String::new(), |all, n| all + &format!("Paragraph {n}.\n\n"));
    server.set_route(
        "GET",
        &detail,
        200,
        json!({
            "repository": "example/facts",
            "item": {"number": 42, "title": "Fix facts", "state": "open",
                     "author": {"login": "maya"}, "body": long,
                     "head_sha": "1".repeat(40), "labels": ["desk"], "requested_reviewers": []},
            "comments": [], "reviews": [], "threads": [], "complete": true,
            "checks": {"total": 2, "items": [
                {"name": "unit", "outcome": "passed"},
                {"name": "lint", "outcome": "failed"},
            ]},
        }),
    );
    // an older server answers with none of the new fields
    server.set_route(
        "GET",
        &other,
        200,
        conversation("facts", 41, "Other facts", "Older words", &[]),
    );
    let mut rig = open_pulls(&server);
    rig.resize(1280.0, 900.0);
    wait_label(&mut rig, "#42 Fix facts");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix facts");
    wait_label(&mut rig, "1 of 2 checks failed");
    wait_label(&mut rig, "No reviews");
    wait_label(&mut rig, "desk");
    assert!(rig.center_of("lint: Failed").is_none());
    click_row(&mut rig, "1 of 2 checks failed");
    wait_label(&mut rig, "lint: Failed");
    wait_label(&mut rig, "unit: Passed");
    wait_label(&mut rig, "View more");
    click_row(&mut rig, "View more");
    wait_label(&mut rig, "View less");
    show_view(&mut rig, inbox);
    click_row(&mut rig, "#41 Other facts");
    wait_label(&mut rig, "Older words");
    for absent in ["No checks", "No reviews", "No labels", "View more"] {
        assert!(rig.center_of(absent).is_none(), "{absent}");
    }
}

#[test]
fn a_cold_page_checks_again_without_a_click() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "cold");
    server.set_route(
        "GET",
        &pulls,
        200,
        json!({"repository":"example/cold","page":1,"source":"loading","items":[]}),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "GitHub is loading pull requests…");
    assert_eq!(server.seen_where("GET", &pulls).len(), 1);
    repo(&server, "cold");
    rig.script.advance(Duration::from_secs(1));
    wait_label(&mut rig, "#42 Fix cold");
    assert_eq!(server.seen_where("GET", &pulls).len(), 2);
}

#[test]
fn retrying_a_failed_refresh_reads_page_one_again() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "retry-first");
    server.set_route("GET", &pulls, 200, json!({"repository":"example/retry-first","page":1,"source":"live","paging":"run","next":2,"items":[{"number":42,"title":"Fix retry-first","state":"open","author":{"login":"maya"}}]}));
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix retry-first");
    server.set_route(
        "GET",
        &pulls,
        502,
        json!({"code":"unavailable","error":"First page read failed"}),
    );
    rig.click_label("Refresh repository");
    wait_label(&mut rig, "First page read failed");
    assert!(
        rig.center_of("#42 Fix retry-first").is_some(),
        "the old rows stay readable while the refresh is refused"
    );
    repo(&server, "retry-first");
    rig.click_label("Retry list");
    rig.settle("retry reached the server", |_| {
        server.seen_where("GET", &pulls).len() == 3
    });
    let calls = server.seen_where("GET", &pulls);
    assert_eq!(
        calls[1].path,
        format!("{pulls}?page=1&warm=1&refresh=1"),
        "the explicit refresh read its first page"
    );
    assert_eq!(
        calls[2].path,
        format!("{pulls}?page=1&warm=1&refresh=1"),
        "the retry reads that first page, not the old list's next page"
    );
    assert!(
        calls.iter().all(|seen| !seen.path.contains("page=2")),
        "no page of the retired list is read"
    );
}

#[test]
fn opening_a_pull_does_not_retire_the_inflight_tail() {
    check_parallel_replies(false, false);
}

#[test]
fn failure_in_one_lane_keeps_the_other_result() {
    check_parallel_replies(true, false);
    check_parallel_replies(false, true);
}

fn check_parallel_replies(page_fails: bool, detail_fails: bool) {
    for page_first in [false, true] {
        let server = FakeServer::start("alpha");
        let pulls = repo(&server, "paging");
        let detail = format!("{pulls}/42");
        server.set_route("GET", &pulls, 200, json!({"repository":"example/paging","page":1,"source":"live","paging":"run","next":2,"items":[{"number":42,"title":"Fix paging","state":"open","author":{"login":"maya"}}]}));
        let mut rig = open_pulls(&server);
        wait_label(&mut rig, "#42 Fix paging");
        let inbox = shown(&mut rig);
        server.set_route("GET", &pulls, 200, json!({"repository":"example/paging","page":2,"source":"live","items":[{"number":41,"title":"From the tail","state":"open","author":{"login":"eli"}}]}));
        let page_label = if page_fails {
            server.set_route(
                "GET",
                &pulls,
                502,
                json!({"code":"unavailable","error":"Tail read failed"}),
            );
            "Tail read failed"
        } else {
            "#41 From the tail"
        };
        let detail_label = if detail_fails {
            server.set_route(
                "GET",
                &detail,
                502,
                json!({"code":"unavailable","error":"Conversation read failed"}),
            );
            "Conversation read failed"
        } else {
            "Discussion on paging"
        };
        let mut tail = server.hold_next_route(&pulls);
        let mut conversation = server.hold_next_route(&detail);
        rig.click_label("Load More");
        rig.settle("tail held", |_| tail.entered.try_recv().is_ok());
        click_row(&mut rig, "#42 Fix paging");
        rig.settle("conversation held", |_| {
            conversation.entered.try_recv().is_ok()
        });
        let pull = shown(&mut rig);
        assert_ne!(pull, inbox);
        if page_first {
            tail.release.send(()).unwrap();
            show_view(&mut rig, inbox);
            wait_label(&mut rig, page_label);
            conversation.release.send(()).unwrap();
            show_view(&mut rig, pull);
            wait_label(&mut rig, detail_label);
        } else {
            conversation.release.send(()).unwrap();
            wait_label(&mut rig, detail_label);
            tail.release.send(()).unwrap();
            show_view(&mut rig, inbox);
            wait_label(&mut rig, page_label);
        }
        show_view(&mut rig, inbox);
        assert!(rig.center_of("#42 Fix paging").is_some());
        assert!(rig.center_of(page_label).is_some());
        show_view(&mut rig, pull);
        assert!(rig.center_of(detail_label).is_some());
    }
}

#[test]
fn changing_checkouts_retires_the_old_cold_page_timer() {
    let server = FakeServer::start("alpha");
    let old = repo(&server, "cold");
    server.set_route(
        "GET",
        &old,
        200,
        json!({"repository":"example/cold","page":1,"source":"loading","items":[]}),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "GitHub is loading pull requests…");
    let new = repo(&server, "new-checkout");
    rig.click_label("cold");
    rig.type_text("/new-checkout");
    rig.enter(false);
    wait_label(&mut rig, "#42 Fix new-checkout");
    rig.script.advance(Duration::from_secs(5));
    rig.pump();
    assert_eq!(server.seen_where("GET", &old).len(), 1);
    assert_eq!(server.seen_where("GET", &new).len(), 1);
}

#[test]
fn retry_revalidates_after_a_paging_conflict() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "paging");
    server.set_route("GET", &pulls, 200, json!({"repository":"example/paging","page":1,"source":"live","paging":"old-run","next":2,"items":[{"number":42,"title":"Fix paging","state":"open","author":{"login":"maya"}}]}));
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix paging");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix paging");
    wait_label(&mut rig, "Discussion on paging");
    let pull = shown(&mut rig);
    assert_ne!(pull, inbox);
    show_view(&mut rig, inbox);
    server.set_route(
        "GET",
        &pulls,
        409,
        json!({"code":"conflict","error":"Paging snapshot moved"}),
    );
    rig.click_label("Load More");
    wait_label(&mut rig, "Retry list");
    show_view(&mut rig, pull);
    assert!(rig.center_of("Discussion on paging").is_some());
    show_view(&mut rig, inbox);
    repo(&server, "paging");
    rig.click_label("Retry list");
    rig.settle("retry reached server", |_| {
        server
            .seen_where("GET", &pulls)
            .iter()
            .filter(|seen| !seen.path.starts_with(&format!("{pulls}/")))
            .count()
            == 3
    });
    let calls = server.seen_where("GET", &pulls);
    assert_eq!(
        calls.last().unwrap().path,
        format!("{pulls}?page=1&warm=1&refresh=1")
    );
    show_view(&mut rig, pull);
    assert!(rig.center_of("Discussion on paging").is_some());
    assert_eq!(
        server.seen_where("GET", &format!("{pulls}/42")).len(),
        1,
        "showing the pull tab again does not read it"
    );
}

/// A page of two pulls: a revisit needs no narrow layout's Back row.
fn two_pulls(server: &FakeServer, name: &str) -> (String, String) {
    let pulls = format!("/v1/github/repos/example/{name}/pulls");
    server.set_route(
        "GET",
        &pulls,
        200,
        json!({
            "repository": format!("example/{name}"),
            "source": "live",
            "items": [
                {"number":42,"title":format!("Fix {name}"),"state":"open","author":{"login":"maya"}},
                {"number":41,"title":format!("Other {name}"),"state":"open","author":{"login":"eli"}},
            ],
        }),
    );
    let first = format!("{pulls}/42");
    let second = format!("{pulls}/41");
    (first, second)
}

fn conversation(
    name: &str,
    number: u64,
    title: &str,
    body: &str,
    comments: &[&str],
) -> serde_json::Value {
    json!({
        "repository": format!("example/{name}"),
        "item": {
            "number": number,
            "title": title,
            "state": "open",
            "author": {"login": "maya"},
            "body": body,
        },
        "comments": comments
            .iter()
            .map(|body| json!({"author":{"login":"maya"},"body":body}))
            .collect::<Vec<_>>(),
        "reviews": [],
        "threads": [],
        "complete": true,
    })
}

#[test]
fn reopening_a_pull_focuses_its_tab_without_reading_again() {
    let server = FakeServer::start("alpha");
    repo(&server, "revisit");
    let (detail, other) = two_pulls(&server, "revisit");
    server.set_route(
        "GET",
        &detail,
        200,
        conversation(
            "revisit",
            42,
            "Fix revisit",
            "Discussion on revisit",
            &["First note"],
        ),
    );
    server.set_route(
        "GET",
        &other,
        200,
        conversation(
            "revisit",
            41,
            "Other revisit",
            "Discussion on the other pull",
            &[],
        ),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix revisit");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix revisit");
    wait_label(&mut rig, "First note");
    let first = shown(&mut rig);
    show_view(&mut rig, inbox);
    click_row(&mut rig, "#41 Other revisit");
    wait_label(&mut rig, "Discussion on the other pull");
    let second = shown(&mut rig);
    assert_ne!(first, second);
    assert_eq!(pull_serials(&mut rig).len(), 2);
    assert_eq!(server.seen_where("GET", &detail).len(), 1);
    assert_eq!(server.seen_where("GET", &other).len(), 1);
    show_view(&mut rig, inbox);
    let count = rig.desk().views().len();
    click_row(&mut rig, "#42 Fix revisit");
    wait_label(&mut rig, "First note");
    assert_eq!(
        shown(&mut rig),
        first,
        "the existing tab receives the focus"
    );
    assert_eq!(rig.desk().views().len(), count, "no duplicate tab");
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        1,
        "focusing an open pull tab reads nothing"
    );
    show_view(&mut rig, second);
    wait_label(&mut rig, "Discussion on the other pull");
    show_view(&mut rig, first);
    wait_label(&mut rig, "First note");
    rig.pump();
    assert_eq!(server.seen_where("GET", &detail).len(), 1);
    assert_eq!(server.seen_where("GET", &other).len(), 1);
}

#[test]
fn explicit_refresh_keeps_the_conversation_and_its_scroll() {
    let server = FakeServer::start("alpha");
    repo(&server, "refresh");
    let (detail, other) = two_pulls(&server, "refresh");
    let comments: Vec<String> = (0..40).map(|index| format!("Note {index}")).collect();
    let comments: Vec<&str> = comments.iter().map(String::as_str).collect();
    server.set_route(
        "GET",
        &detail,
        200,
        conversation(
            "refresh",
            42,
            "Fix refresh",
            "Discussion on refresh",
            &comments,
        ),
    );
    server.set_route(
        "GET",
        &other,
        200,
        conversation("refresh", 41, "Other refresh", "Other conversation", &[]),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix refresh");
    click_row(&mut rig, "#42 Fix refresh");
    wait_label(&mut rig, "Note 0");
    let pull = shown(&mut rig);
    let before = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("later note is laid out");
    let anchor = rig
        .rect_of("Discussion on refresh")
        .map(|(x, y, w, h)| (x + w / 2.0, y + h / 2.0))
        .expect("body text is laid out");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (anchor.0, anchor.1),
    )));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4000.0), ScrollUnit::Pixels).with_position(anchor),
    ));
    rig.pump();
    let scrolled = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("later note is still laid out");
    assert!(scrolled < before, "the conversation scrolled");
    let comments = comments
        .iter()
        .map(|body| json!({"author":{"login":"maya"},"body":body}))
        .chain(std::iter::once(
            json!({"author":{"login":"maya"},"body":"Second note"}),
        ))
        .collect::<Vec<_>>();
    let mut refreshed = conversation("refresh", 42, "Fix refresh", "Discussion on refresh", &[]);
    refreshed["comments"] = json!(comments);
    server.set_route("GET", &detail, 200, refreshed);
    let mut aged = server.hold_next_route(&detail);
    rig.click_label("Refresh");
    rig.settle("refresh entered", |_| aged.entered.try_recv().is_ok());
    assert!(
        rig.center_of("Note 30").is_some(),
        "the conversation stays readable while it refreshes"
    );
    assert!(
        rig.center_of("Loading conversation…").is_none(),
        "a refresh does not replace the content with a loading row"
    );
    let held = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("the note keeps its place while held");
    assert!(
        (held - scrolled).abs() < 1.0,
        "the reading position stays while the refresh is held"
    );
    aged.release.send(()).unwrap();
    wait_label(&mut rig, "Second note");
    let after = rig
        .rect_of("Note 30")
        .map(|(_, y, _, _)| y)
        .expect("the note keeps its place after the refresh");
    assert!(
        (after - scrolled).abs() < 1.0,
        "refresh keeps the reading position"
    );
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        2,
        "only the explicit refresh read the conversation again"
    );
    show_view(&mut rig, pull);
    rig.pump();
    assert_eq!(server.seen_where("GET", &detail).len(), 2);
}

#[test]
fn a_transient_refresh_failure_keeps_the_discussion_and_retry_recovers() {
    let server = FakeServer::start("alpha");
    repo(&server, "transient");
    let (detail, other) = two_pulls(&server, "transient");
    server.set_route(
        "GET",
        &other,
        200,
        conversation("transient", 41, "Other transient", "Other discussion", &[]),
    );
    let comments: Vec<String> = (0..40).map(|index| format!("Note {index}")).collect();
    let comments: Vec<&str> = comments.iter().map(String::as_str).collect();
    server.set_route(
        "GET",
        &detail,
        200,
        conversation(
            "transient",
            42,
            "Fix transient",
            "Discussion on transient",
            &comments,
        ),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix transient");
    click_row(&mut rig, "#42 Fix transient");
    wait_label(&mut rig, "Note 0");
    let pull = shown(&mut rig);
    let anchor = rig
        .rect_of("Discussion on transient")
        .map(|(x, y, w, h)| (x + w / 2.0, y + h / 2.0))
        .expect("body text is laid out");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (anchor.0, anchor.1),
    )));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4000.0), ScrollUnit::Pixels).with_position(anchor),
    ));
    rig.pump();
    assert!(
        rig.rect_of("Discussion on transient")
            .is_some_and(|(_, y, _, _)| y < 0.0),
        "the conversation is scrolled away from its top"
    );

    server.set_route(
        "GET",
        &detail,
        503,
        json!({"code":"unavailable","error":"Rate limit spent"}),
    );
    rig.click_label("Refresh");
    wait_label(&mut rig, "Stale: showing the last read. Rate limit spent");
    assert!(rig.center_of("Note 30").is_some(), "the rows stay readable");
    assert!(
        rig.rect_of("Discussion on transient")
            .is_some_and(|(_, y, _, _)| y < 0.0),
        "the last read keeps its scroll"
    );
    assert!(
        rig.center_of("Start session").is_some(),
        "a transient failure keeps the action"
    );

    let mut recovered = conversation(
        "transient",
        42,
        "Fix transient",
        "Discussion on transient",
        &comments,
    );
    recovered["comments"]
        .as_array_mut()
        .expect("comments")
        .push(json!({"author":{"login":"eli"},"body":"Recovered note"}));
    server.set_route("GET", &detail, 200, recovered);
    rig.click_label("Retry");
    wait_label(&mut rig, "Recovered note");
    assert!(
        rig.center_of("Stale: showing the last read. Rate limit spent")
            .is_none(),
        "a successful retry removes the stale hint"
    );
    assert!(
        rig.center_of("Start session").is_some(),
        "the retry keeps the action"
    );
    show_view(&mut rig, pull);
    assert!(rig.center_of("Recovered note").is_some());
}

#[test]
fn a_confirmed_denial_clears_the_discussion_and_session_action() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "denied");
    let detail = format!("{pulls}/42");
    server.set_route(
        "GET",
        &detail,
        200,
        conversation(
            "denied",
            42,
            "Fix denied",
            "Body before the denial",
            &["A readable note"],
        ),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix denied");
    click_row(&mut rig, "#42 Fix denied");
    wait_label(&mut rig, "Body before the denial");
    assert!(rig.center_of("Start session").is_some());

    server.set_route(
        "GET",
        &detail,
        404,
        json!({"code":"not_found","error":"GitHub no longer has this pull request"}),
    );
    rig.click_label("Refresh");
    wait_label(&mut rig, "GitHub no longer has this pull request");
    assert!(
        rig.center_of("Body before the denial").is_none(),
        "a confirmed miss clears the matching detail"
    );
    assert!(
        rig.center_of("A readable note").is_none(),
        "its discussion rows are gone too"
    );
    assert!(
        rig.center_of("Start session").is_none(),
        "a confirmed miss clears the session action"
    );
    assert!(rig.center_of("Retry").is_some(), "the reader offers Retry");

    server.set_route(
        "GET",
        &detail,
        403,
        json!({"code":"forbidden","error":"The server's GitHub credential may not read this pull request"}),
    );
    rig.click_label("Retry");
    wait_label(
        &mut rig,
        "The server's GitHub credential may not read this pull request",
    );
    assert!(rig.center_of("Body before the denial").is_none());
    assert!(rig.center_of("Start session").is_none());
    assert!(rig.center_of("Retry").is_some());
}

#[test]
fn independent_pull_tabs_keep_their_own_replies() {
    let server = FakeServer::start("alpha");
    repo(&server, "held");
    let (held_detail, newer_detail) = two_pulls(&server, "held");
    server.set_route(
        "GET",
        &held_detail,
        200,
        conversation("held", 42, "Fix held", "Body of the held pull", &[]),
    );
    server.set_route(
        "GET",
        &newer_detail,
        200,
        conversation("held", 41, "Other held", "Body of the newer pull", &[]),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix held");
    let inbox = shown(&mut rig);
    let mut held = server.hold_next_route(&held_detail);
    click_row(&mut rig, "#42 Fix held");
    rig.settle("held conversation entered", |_| {
        held.entered.try_recv().is_ok()
    });
    let first = shown(&mut rig);
    show_view(&mut rig, inbox);
    click_row(&mut rig, "#41 Other held");
    wait_label(&mut rig, "Body of the newer pull");
    let second = shown(&mut rig);
    held.release.send(()).unwrap();
    show_view(&mut rig, first);
    wait_label(&mut rig, "Body of the held pull");
    show_view(&mut rig, second);
    wait_label(&mut rig, "Body of the newer pull");
    assert_eq!(server.seen_where("GET", &held_detail).len(), 1);
    assert_eq!(server.seen_where("GET", &newer_detail).len(), 1);

    // a late confirmed refusal for A must not clear B or change B's action,
    // even though B is the tab on screen when the refusal arrives.
    show_view(&mut rig, first);
    wait_label(&mut rig, "Body of the held pull");
    server.set_route(
        "GET",
        &held_detail,
        404,
        json!({"code":"not_found","error":"GitHub no longer has this pull request"}),
    );
    let mut late = server.hold_next_route(&held_detail);
    rig.click_label("Refresh");
    rig.settle("A's refusal is held", |_| late.entered.try_recv().is_ok());
    show_view(&mut rig, second);
    wait_label(&mut rig, "Body of the newer pull");
    late.release.send(()).unwrap();
    for _ in 0..50 {
        rig.nudge();
        if server.seen_where("GET", &held_detail).len() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    wait_label(&mut rig, "Body of the newer pull");
    assert!(
        rig.center_of("Start session").is_some(),
        "B keeps its session action"
    );

    // A clears only its own readable detail and action.
    show_view(&mut rig, first);
    wait_label(&mut rig, "GitHub no longer has this pull request");
    assert!(
        rig.center_of("Body of the held pull").is_none(),
        "A's stale detail is cleared"
    );
    assert!(
        rig.center_of("Start session").is_none(),
        "A's session action is cleared"
    );
    show_view(&mut rig, second);
    wait_label(&mut rig, "Body of the newer pull");
    assert!(
        rig.center_of("Start session").is_some(),
        "the late refusal did not change B"
    );
}

#[test]
fn a_reply_for_a_closed_pull_is_dropped() {
    let server = FakeServer::start("alpha");
    repo(&server, "closed");
    let (detail, _other) = two_pulls(&server, "closed");
    server.set_route(
        "GET",
        &detail,
        200,
        conversation("closed", 42, "Fix closed", "Body of the closed pull", &[]),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix closed");
    let mut held = server.hold_next_route(&detail);
    click_row(&mut rig, "#42 Fix closed");
    rig.settle("held conversation entered", |_| {
        held.entered.try_recv().is_ok()
    });
    let pull = shown(&mut rig);
    rig.desk().close_view(pull);
    rig.nudge();
    held.release.send(()).unwrap();
    for _ in 0..20 {
        rig.nudge();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        rig.center_of("Body of the closed pull").is_none(),
        "a reply for a closed tab is not adopted"
    );
    assert_eq!(pull_serials(&mut rig).len(), 0);
    assert_eq!(server.seen_where("GET", &detail).len(), 1);
}

#[test]
fn a_refresh_refuses_a_checkout_that_now_points_elsewhere() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "old-scope");
    let detail = format!("{pulls}/42");
    let other = "/v1/github/repos/example/new-scope/pulls/42";
    server.set_route(
        "GET",
        other,
        200,
        conversation("new-scope", 42, "Another pull", "Body of another pull", &[]),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix old-scope");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix old-scope");
    wait_label(&mut rig, "Discussion on old-scope");
    // the checkout now resolves its origin to another repository
    server.set_git_hub_repository(json!({
        "kind":"git_hub_repository",
        "value":{"web_url":"https://github.com","owner":"example","name":"new-scope"}
    }));
    rig.click_label("Refresh");
    wait_label(
        &mut rig,
        "This checkout now resolves to a different GitHub repository. Open the pull request again in Changes.",
    );
    assert!(
        rig.center_of("Discussion on old-scope").is_some(),
        "the readable conversation is kept"
    );
    assert!(
        rig.center_of("Start session").is_none(),
        "a refused target cannot start a session"
    );
    assert!(
        server.seen_where("GET", other).is_empty(),
        "another repository's pull request is never read"
    );
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        1,
        "the old repository is not read again either"
    );

    // the inbox follows the changed origin: the same number in the new
    // repository opens its own tab instead of focusing the refused one
    let pull = shown(&mut rig);
    let new_pulls = "/v1/github/repos/example/new-scope/pulls";
    server.set_route(
        "GET",
        new_pulls,
        200,
        json!({
            "repository":"example/new-scope","items":[
                {"number":42,"title":"Another pull","state":"open","author":{"login":"maya"}}
            ],"next":null
        }),
    );
    show_view(&mut rig, inbox);
    rig.click_label("Refresh repository");
    wait_label(&mut rig, "#42 Another pull");
    click_row(&mut rig, "#42 Another pull");
    wait_label(&mut rig, "Body of another pull");
    assert_ne!(shown(&mut rig), pull, "the changed origin opens a new tab");
    assert_eq!(pull_serials(&mut rig).len(), 2);
    assert_eq!(server.seen_where("GET", other).len(), 1);
    show_view(&mut rig, pull);
    wait_label(
        &mut rig,
        "This checkout now resolves to a different GitHub repository. Open the pull request again in Changes.",
    );
    assert!(rig.center_of("Body of another pull").is_none());
}

#[test]
fn a_restored_pull_tab_keeps_the_repository_it_was_saved_with() {
    let server = FakeServer::start("alpha");
    repo(&server, "saved-scope");
    let dir = tempfile::tempdir().unwrap();
    let key = SessionKey::new("alpha", ID);
    let open = |server: &FakeServer, dir: &std::path::Path| {
        let mut config = ClientConfig::new("pull-restore-origin").socket(server.path());
        config.discover_interval = Duration::from_millis(50);
        let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
        let (persist, restored) =
            ev_desk::persist::Persist::open(ev_desk::record::Records::new(dir)).expect("records");
        setup.persist = Some(persist);
        setup.restored = restored;
        setup.open = vec![key.clone()];
        Rig::with_setup(setup, Arc::new(Firehose::new(calm())))
    };

    let mut rig = open(&server, dir.path());
    rig.resize(1280.0, 720.0);
    rig.settle("fixture is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix saved-scope");
    click_row(&mut rig, "#42 Fix saved-scope");
    wait_label(&mut rig, "Discussion on saved-scope");
    rig.desk().shutdown();
    drop(rig);

    // the record carries the repository the row came from
    let path = dir.path().join("view-workbench/workbench.json");
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let saved = value["content"]["state"]["workbench"]["columns"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|column| column["tabs"].as_array().unwrap())
        .find_map(|tab| tab.get("view").and_then(|view| view.get("pull")))
        .expect("a pull tab record");
    assert_eq!(
        saved,
        &json!({
            "number": 42,
            "repository": {"web_url":"https://github.com","owner":"example","name":"saved-scope"}
        })
    );

    // the checkout now resolves elsewhere: the restored tab refuses instead
    // of reading another repository's pull request
    server.set_git_hub_repository(json!({
        "kind":"git_hub_repository",
        "value":{"web_url":"https://github.com","owner":"example","name":"elsewhere"}
    }));
    let mut rig = open(&server, dir.path());
    rig.resize(1280.0, 720.0);
    rig.desk().open_session(&key);
    rig.settle("fixture is live again", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    let restored = rig
        .desk()
        .views()
        .iter()
        .find(|view| view.label().starts_with('#'))
        .map(|view| view.serial)
        .expect("the restored pull tab");
    rig.desk().show_view(restored);
    rig.nudge();
    let refusal = "This checkout now resolves to a different GitHub repository. \
                   Open the pull request again in Changes.";
    rig.until_shown(refusal);
    assert!(
        server
            .seen_where("GET", "/v1/github/repos/example/elsewhere/pulls/42")
            .is_empty(),
        "another repository's pull request is never read"
    );
    assert_eq!(
        server
            .seen_where("GET", "/v1/github/repos/example/saved-scope/pulls/42")
            .len(),
        1,
        "the saved repository is not read again"
    );
    rig.desk().shutdown();
}

#[test]
fn a_pull_tab_moves_beside_the_inbox() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "beside");
    let detail = format!("{pulls}/42");
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix beside");
    let inbox = shown(&mut rig);
    click_row(&mut rig, "#42 Fix beside");
    wait_label(&mut rig, "Discussion on beside");
    let pull = shown(&mut rig);
    assert_ne!(pull, inbox);
    let views = rig.desk().views();
    assert_eq!(
        views.get(inbox).map(|view| view.owner.clone()),
        views.get(pull).map(|view| view.owner.clone()),
        "the pull tab belongs to the same machine workspace as the inbox"
    );
    assert_eq!(
        rig.desk().panes().placement(Resource::View(inbox)),
        rig.desk().panes().placement(Resource::View(pull))
    );
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    let left = rig.desk().panes().placement(Resource::View(inbox));
    let right = rig.desk().panes().placement(Resource::View(pull));
    assert!(left.is_some() && right.is_some());
    assert_ne!(left, right, "the pull tab moves to its own pane");
    show_view(&mut rig, pull);
    wait_label(&mut rig, "Discussion on beside");
    show_view(&mut rig, inbox);
    assert!(rig.center_of("#42 Fix beside").is_some());
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        1,
        "moving and refocusing the tab reads nothing"
    );
}

/// The inbox and one pull tab on ssh:beta, beside a local alpha.
fn pull_on_beta() -> (FakeServer, FakeServer, Rig) {
    pull_on_beta_with(None)
}

fn pull_on_beta_with(records: Option<ev_desk::record::Records>) -> (FakeServer, FakeServer, Rig) {
    let local = FakeServer::start("alpha");
    let beta = FakeServer::start("ssh:beta");
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(beta.path())),
    ]);
    repo(&local, "local-only");
    repo(&beta, "beta-only");
    let key = SessionKey::new("ssh:beta", ID);
    let mut config = ClientConfig::new("pull-start-fixture");
    config.local = Endpoint::Socket(local.path().to_path_buf());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    if let Some(records) = records {
        let (persist, restored) = ev_desk::persist::Persist::open(records).unwrap();
        setup.persist = Some(persist);
        setup.restored = restored;
    }
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("beta is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix beta-only");
    click_row(&mut rig, "#42 Fix beta-only");
    wait_ready(&mut rig);
    (local, beta, rig)
}

#[test]
fn held_plain_home_cannot_be_replaced_by_start_session_on_a_pull() {
    let (local, beta, mut rig) = pull_on_beta();
    let pull = shown(&mut rig);
    let path = "/v1/sessions";
    local.set_route("POST", path, 403, json!({"error":"held fixture refusal"}));
    let mut held = local.hold_next_route(path);
    rig.cmd('n', code::N);
    rig.type_text("original plain draft");
    rig.enter(false);
    rig.settle("alpha received the plain create", |_| {
        held.entered.try_recv().is_ok()
    });
    show_view(&mut rig, pull);
    wait_ready(&mut rig);
    rig.click_label("Start session");
    assert_eq!(rig.desk().start_message(), Some("original plain draft"));
    assert_eq!(rig.desk().start_page(), Some("starting"));
    held.release.send(()).unwrap();
    rig.click_label("Continue setup");
    rig.settle("original refusal reaches Home", |desk| {
        desk.start_failure().is_some()
    });
    let first = local.seen_where("POST", path);
    assert_eq!(first.len(), 1);
    rig.click_label("Retry");
    rig.settle("explicit retry reaches alpha", |_| {
        local.seen_where("POST", path).len() == 2
    });
    assert_eq!(first[0].body, local.seen_where("POST", path)[1].body);
    assert!(beta.seen_where("POST", path).is_empty());
    assert!(local.seen_where("POST", CREATE).is_empty());
    assert!(beta.seen_where("POST", CREATE).is_empty());
}

#[test]
fn durable_pull_requires_current_route_confirmation_after_relaunch() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (local, beta, mut rig) = pull_on_beta_with(Some(records.clone()));
    rig.click_label("Start session");
    let words = rig.desk().start_message().unwrap().to_owned();
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("Quit", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
    drop(rig);
    let mut config = ClientConfig::new("pull-relaunch-fixture");
    config.local = Endpoint::Socket(local.path().to_path_buf());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    let (persist, restored) = ev_desk::persist::Persist::open(records).unwrap();
    setup.persist = Some(persist);
    setup.restored = restored;
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_message(), Some(words.as_str()));
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on ssh:beta");
    rig.click_label("Start");
    assert!(
        rig.desk()
            .notice()
            .is_some_and(|n| n.contains("confirm its current route"))
    );
    assert!(local.seen_where("POST", CREATE).is_empty());
    assert!(beta.seen_where("POST", CREATE).is_empty());
}

#[test]
fn a_pull_session_keeps_its_machine_while_home_is_away() {
    let (local, beta, mut rig) = pull_on_beta();
    rig.click_label("Start session");
    let staged = rig.desk().start_message().unwrap().to_owned();
    rig.cmd('w', code::W);
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_message(), Some(&*staged));
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on ssh:beta");
    rig.type_text("Address the review");
    rig.enter(false);
    rig.settle("a machine is asked", |_| {
        [&local, &beta]
            .iter()
            .any(|machine| !machine.seen_where("POST", CREATE).is_empty())
    });
    assert!(local.seen_where("POST", CREATE).is_empty());
}

#[test]
fn home_starts_elsewhere_once_the_pull_pill_is_removed() {
    let (local, beta, mut rig) = pull_on_beta();
    rig.click_label("Start session");
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on ssh:beta");
    rig.cmd('a', code::A);
    rig.type_text("Never mind the review, fix the build");
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on alpha");
    rig.enter(false);
    rig.settle("alpha is asked", |_| {
        !local.seen_where("POST", "/v1/sessions").is_empty()
    });
    assert!(beta.seen_where("POST", "/v1/sessions").is_empty());
}

#[test]
fn starting_from_a_pull_twice_puts_one_pill() {
    let (_local, _beta, mut rig) = pull_on_beta();
    let pull = shown(&mut rig);
    rig.click_label("Start session");
    show_view(&mut rig, pull);
    wait_ready(&mut rig);
    rig.click_label("Start session");
    let message = rig.desk().start_message().unwrap().to_owned();
    assert_eq!(message.matches("beta-only#42").count(), 1, "{message:?}");
}
