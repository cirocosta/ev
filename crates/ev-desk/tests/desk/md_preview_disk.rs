//! A held read or build cannot overtake a newer editor base or connection.

use std::sync::Arc;
use std::time::Duration;

use crate::common::{self, Rig};
use crate::fake_server::{self, FakeServer, HeldResponse};
use crate::md_preview::{painted, preview_text, type_in_editor};
use ev_desk::app::{Desk, Setup};
use ev_desk::keys::{Action, PaneAction};
use ev_desk::md_preview::MdPreview;
use ev_desk::staged_feed::ID;
use ev_host::code;
use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey};

const PATH: &str = "notes.md";

fn seed(server: &FakeServer, text: &str, version: &str) {
    server.set_sessions(&[fake_server::session(
        ID,
        "Docs",
        "idle",
        "2026-10-18T10:00:03Z",
    )]);
    let journal = common::journal_titled("Docs", &[("hi", "there")]);
    server.set_journal(ID, journal.lines().map(str::to_owned).collect());
    server.set_file(ID, PATH, text, version);
}

fn open(server: &FakeServer, machine: &str) -> (Rig, u64, u64) {
    let mut config = ClientConfig::new("desk-disk-test").socket(server.path());
    config.discover_interval = Duration::from_millis(40);
    config.list_interval = Duration::from_millis(40);
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    let session = SessionKey::new(machine, ID);
    setup.open = vec![session.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
    rig.resize(1440.0, 900.0);
    rig.ready();
    assert_eq!(rig.desk().active_key(), Some(&session));
    rig.desk().open_file_as(PATH, 0, true);
    let preview = rig.desk().views().shown.unwrap();
    let editor = rig.desk().preview_source(preview).unwrap();
    (rig, editor, preview)
}

fn shows(desk: &Desk, serial: u64, text: &str) -> bool {
    desk.views()
        .preview(serial)
        .is_some_and(|preview| preview.drawn() && preview_text(preview).iter().any(|s| s == text))
}

fn at_check(rig: &mut Rig, gate: &mut HeldResponse) {
    rig.settle("the conditional read is held", |_| {
        gate.entered.try_recv().is_ok()
    });
}

#[test]
fn an_old_server_keeps_the_preview_and_requires_an_update() {
    let server = FakeServer::start("home");
    server.set_route(
        "GET",
        "/v1/info",
        200,
        serde_json::json!({"api": ev_protocol::API, "name": "home"}),
    );
    seed(&server, "Original\n", "a");
    let (mut rig, _, preview) = open(&server, "home");
    rig.settle("old server status retains the preview", |desk| {
        shows(desk, preview, "Original") && desk.preview_file_is_stale(preview)
    });
    assert!(
        server
            .seen_where("GET", &format!("/v1/sessions/{ID}/file"))
            .iter()
            .all(|request| !request.path.contains("known_version="))
    );
}

#[test]
fn a_moved_route_keeps_painted_rows_and_rejects_its_pending_build() {
    let home = FakeServer::start("home");
    let old = FakeServer::start("ssh:remote");
    let new = FakeServer::start("ssh:remote");
    seed(&old, "Original\n", "a");
    // the replacement has the same saved bytes and version as the old route's last check
    seed(&new, "Pending\n", "b2");
    let advertise = |server: &FakeServer| {
        home.set_machines(vec![
            fake_server::machine("home", true, None),
            fake_server::machine("ssh:remote", false, Some(server.path())),
        ]);
    };
    advertise(&old);
    let (mut rig, editor, preview) = open(&home, "ssh:remote");
    rig.settle("original preview", |desk| shows(desk, preview, "Original"));
    old.set_file(ID, PATH, "Painted\n", "b1");
    rig.settle("saved disk preview", |desk| shows(desk, preview, "Painted"));
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    old.set_file(ID, PATH, "Pending\n", "b2");
    rig.settle("new disk build is queued", |desk| {
        desk.shown_preview().is_some_and(MdPreview::asking)
    });
    rig.desk().close_view(editor);
    rig.nudge();
    assert!(rig.desk().views().get(editor).is_none());
    assert_eq!(
        painted(&mut rig),
        ["Painted"],
        "detach keeps the installed disk rows"
    );

    let mut switched = new.hold_next_file_check(ID, PATH);
    advertise(&new);
    at_check(&mut rig, &mut switched);
    assert!(rig.desk().preview_file_is_stale(preview));
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    rig.settle("the old candidate was rejected", |desk| {
        desk.shown_preview().is_some_and(|p| !p.asking())
    });
    assert_eq!(painted(&mut rig), ["Painted"]);

    // cancellation on hide must not lose the old route stamp or require a new version.
    let owner = rig
        .desk()
        .tabs()
        .find(&SessionKey::new("ssh:remote", ID))
        .unwrap();
    rig.desk().activate_tab(owner);
    rig.nudge();
    let mut reopened = new.hold_next_file_check(ID, PATH);
    rig.desk().show_view(preview);
    rig.nudge();
    at_check(&mut rig, &mut reopened);
    assert_eq!(painted(&mut rig), ["Painted"]);
    assert!(rig.desk().preview_file_is_stale(preview));
    let _ = switched.release.send(());
    gate.hold(false);
    reopened.release.send(()).unwrap();
    rig.settle("same version confirmed on the new route", |desk| {
        !desk.preview_file_is_stale(preview) && shows(desk, preview, "Pending")
    });
    let reads = new.seen_where("GET", &format!("/v1/sessions/{ID}/file?"));
    assert!(
        reads
            .iter()
            .take(2)
            .all(|request| request.path.ends_with("&known_version="))
    );
}

#[test]
fn a_failed_check_keeps_the_painted_document_instead_of_a_pending_empty_build() {
    let server = FakeServer::start("local");
    seed(&server, "Original\n", "a");
    let (mut rig, _, preview) = open(&server, "local");
    rig.settle("original preview", |desk| shows(desk, preview, "Original"));
    server.set_file(ID, PATH, "Painted\n", "b1");
    rig.settle("saved disk preview", |desk| shows(desk, preview, "Painted"));
    let installed = rig.desk().shown_preview().unwrap().shown();
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    server.set_file(ID, PATH, "", "b2");
    rig.settle("empty disk build is queued", |desk| {
        desk.shown_preview().is_some_and(MdPreview::asking)
    });
    server.refuse_file(ID, PATH, 404, "not_found", "file is missing");
    rig.settle("missing file is reported", |desk| {
        desk.preview_file_is_stale(preview)
    });
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    rig.settle("the empty candidate was consumed", |desk| {
        desk.shown_preview().is_some_and(|p| !p.asking())
    });
    assert_eq!(rig.desk().shown_preview().unwrap().shown(), installed);
    assert_eq!(painted(&mut rig), ["Painted"]);
    gate.hold(false);
}

#[test]
fn an_editor_load_and_save_fence_older_disk_observations() {
    for (loaded, version) in [("External", "b"), ("Original", "a")] {
        let server = FakeServer::start("local");
        seed(&server, "Original\n", "a");
        let (mut rig, editor, preview) = open(&server, "local");
        rig.settle("original preview", |desk| shows(desk, preview, "Original"));
        rig.desk().run(Action::Pane(PaneAction::Beside));
        rig.nudge();
        rig.desk().show_file(editor);
        rig.nudge();

        server.set_file(ID, PATH, "External\n", "b");
        rig.settle("the preview follows the external version", |desk| {
            shows(desk, preview, "External")
        });
        let mut old = server.hold_next_file_check(ID, PATH);
        at_check(&mut rig, &mut old);
        server.set_file(ID, PATH, &format!("{loaded}\n"), version);
        let current_generation = rig
            .desk()
            .shown_file_tab_mut()
            .unwrap()
            .host
            .editor()
            .files
            .generation;
        let mut after_reload = server.hold_next_file_check(ID, PATH);
        rig.desk().shown_file_tab_mut().unwrap().host.start();
        rig.nudge();
        rig.settle("the editor adopts the reload", |desk| {
            desk.file_tabs()
                .get(editor)
                .unwrap()
                .host
                .editor()
                .files
                .generation
                > current_generation
        });
        at_check(&mut rig, &mut after_reload);
        rig.settle(
            "the reloaded editor drives the preview without a disk check",
            |desk| {
                shows(desk, preview, loaded)
                    && desk.views().preview(preview).unwrap().shown() == Some(0)
            },
        );
        let _ = old.release.send(());

        type_in_editor(&mut rig, "Saved ");
        rig.cmd('s', code::S);
        let mut after_save = server.hold_next_file_check(ID, PATH);
        rig.settle("the save is acknowledged", |desk| {
            let files = desk.file_tabs();
            let tab = files.get(editor).unwrap();
            !tab.dirty()
                && tab.host.editor().files.version.as_deref() == Some(&format!("{version}+"))
        });
        at_check(&mut rig, &mut after_save);
        let _ = after_reload.release.send(());
        rig.settle(
            "the saved editor text paints while the new check is held",
            |desk| shows(desk, preview, &format!("Saved {loaded}")),
        );
    }
}

#[test]
fn a_disk_preview_does_not_adopt_the_editors_draft_line() {
    use std::fmt::Write as _;

    let server = FakeServer::start("local");
    let original = (0..240).fold(String::new(), |mut text, n| {
        writeln!(text, "Paragraph {n}.\n").unwrap();
        text
    });
    seed(&server, &original, "a");
    let (mut rig, editor, preview) = open(&server, "local");
    rig.settle("original preview", |desk| {
        shows(desk, preview, "Paragraph 0.")
    });
    rig.desk().show_file(editor);
    type_in_editor(&mut rig, "# Abandoned draft\n\n");
    let draft_revision = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .document()
        .buffer()
        .revision();
    rig.desk().show_view(preview);
    rig.settle("dirty editor preview installed", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && !p.asking() && p.shown() == Some(draft_revision))
    });
    let draft = Arc::clone(rig.desk().shown_preview().unwrap().document());
    let disk = format!("# Disk version\n\n{original}");
    server.set_file(ID, PATH, &disk, "b1");
    rig.settle("different disk content is displayed", |desk| {
        desk.preview_file_checked_version(preview).as_deref() == Some("b1")
            && desk
                .shown_preview()
                .is_some_and(|p| p.drawn() && !p.asking() && !Arc::ptr_eq(p.document(), &draft))
    });
    rig.desk().shown_preview_mut().unwrap().show_line(200);
    rig.nudge();
    let top = rig.desk().shown_preview().unwrap().top_line();
    assert_eq!(top, Some(200));

    rig.desk().show_file(editor);
    rig.nudge();
    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .scroll_to_line(360);
    rig.nudge();
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .visible_lines()
            .start,
        360
    );
    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(preview));
    rig.nudge();
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), top);
}

#[test]
fn identical_saved_bytes_keep_a_dirty_preview_until_content_changes() {
    let server = FakeServer::start("local");
    seed(&server, "# Original\n", "a");
    let (mut rig, editor, preview) = open(&server, "local");
    rig.settle("original preview", |desk| shows(desk, preview, "Original"));
    rig.desk().show_file(editor);
    type_in_editor(&mut rig, "# Draft\n\n");
    rig.desk().show_view(preview);
    rig.settle("dirty preview", |desk| shows(desk, preview, "Draft"));
    let mut first = server.hold_next_file_check(ID, PATH);
    at_check(&mut rig, &mut first);
    server.set_file(ID, PATH, "# Original\n", "a2");
    let mut next = server.hold_next_file_check(ID, PATH);
    let _ = first.release.send(());
    at_check(&mut rig, &mut next);
    let mut after = server.hold_next_file_check(ID, PATH);
    let _ = next.release.send(());
    at_check(&mut rig, &mut after);
    assert!(
        server
            .seen_where("GET", &format!("/v1/sessions/{ID}/file?"))
            .last()
            .unwrap()
            .path
            .ends_with("&known_version=a2")
    );
    assert!(
        shows(rig.desk(), preview, "Draft"),
        "identical saved bytes must not select the disk preview"
    );
    let _ = after.release.send(());
    server.set_file(ID, PATH, "# Changed\n", "b");
    rig.settle("real content change", |desk| {
        shows(desk, preview, "Changed")
    });
    let revision = rig.desk().views().preview(preview).unwrap().shown();
    let mut first = server.hold_next_file_check(ID, PATH);
    at_check(&mut rig, &mut first);
    server.set_file(ID, PATH, "# Changed\n", "b2");
    let mut next = server.hold_next_file_check(ID, PATH);
    let _ = first.release.send(());
    at_check(&mut rig, &mut next);
    let mut after = server.hold_next_file_check(ID, PATH);
    let _ = next.release.send(());
    at_check(&mut rig, &mut after);
    assert!(
        server
            .seen_where("GET", &format!("/v1/sessions/{ID}/file?"))
            .last()
            .unwrap()
            .path
            .ends_with("&known_version=b2")
    );
    assert_eq!(
        rig.desk().views().preview(preview).unwrap().shown(),
        revision
    );
    assert!(!rig.desk().views().preview(preview).unwrap().asking());
    let _ = after.release.send(());
    server.set_file(ID, PATH, "# Original\n", "a");
    rig.settle("real revert", |desk| shows(desk, preview, "Original"));
}
