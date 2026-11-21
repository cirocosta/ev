//! Home's context and its `@` mentions (`docs/ev-view/composer.md`,
//! "Mentions in a new session"; `docs/ev-view/workspace.md`, "Open and
//! create sessions"), through the window over a source with two machines
//! and a project catalog, which records the sessions it is asked for.

use crate::common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::mention::{NO_MATCH, ONE_PROJECT, PINNED};
use ev_host::{Key, Modifiers, code};
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source,
};
use ev_protocol::WorkProject;

/// What the source was asked, and how it answers.
#[derive(Default)]
struct Ledger {
    created: Mutex<Vec<(String, Create)>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
    refusals: Mutex<VecDeque<String>>,
    folders: Mutex<Vec<(String, String)>>,
    hold_folders: AtomicBool,
    /// The catalog is not answered while this holds.
    hold_projects: AtomicBool,
    /// The machines whose catalog is not answered while they are listed.
    held: Mutex<Vec<&'static str>>,
    /// The machines whose catalog fails while they are listed.
    failing: Mutex<Vec<&'static str>>,
    /// The machines asked for their catalogs, in order.
    asked: Mutex<Vec<String>>,
}

impl Ledger {
    fn holds(&self, machine: &str) -> bool {
        self.hold_projects.load(Ordering::SeqCst)
            || self.held.lock().expect("held").contains(&machine)
    }
}

struct Server(Arc<Ledger>);

fn project(id: &str, name: &str) -> WorkProject {
    WorkProject {
        archived: false,
        id: id.into(),
        name: name.into(),
        description: None,
    }
}

impl Source for Server {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move {
            for machine in ["alpha", "beta"] {
                let _ = out
                    .send(DirectoryUpdate::Listing {
                        machine: machine.into(),
                        sessions: Vec::new(),
                    })
                    .await;
            }
            cancel.cancelled().await;
        })
    }

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        self.0.sent.lock().expect("sent").push((session, command));
        Box::pin(async { Ok(()) })
    }

    fn work_projects(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Vec<WorkProject>, RequestError>> {
        let ledger = Arc::clone(&self.0);
        ledger
            .asked
            .lock()
            .expect("asked")
            .push(machine.to_string());
        Box::pin(async move {
            while ledger.holds(&machine) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            if ledger.failing.lock().expect("failing").contains(&&*machine) {
                return Err(RequestError::new("the server is down"));
            }
            Ok(vec![project("p1", "Research"), project("p2", "Website")])
        })
    }

    fn host_directories(
        &self,
        machine: Arc<str>,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::HostDirectoryReply, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            ledger
                .folders
                .lock()
                .unwrap()
                .push((machine.to_string(), path.clone()));
            while ledger.hold_folders.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let names: &[&str] = match (&*machine, path.as_str()) {
                ("alpha", "~/") => &[".private", "Documents", "workspace"],
                ("alpha", "~/workspace/") => &["ev", "ev site"],
                ("alpha", "~/workspace/ev/") => &["crates", "docs"],
                ("beta", "~/") => &["beta-only"],
                _ => return Err(RequestError::new("Folder not found")),
            };
            Ok(ev_protocol::HostDirectories {
                names: names.iter().map(ToString::to_string).collect(),
                truncated: false,
            }
            .into())
        })
    }

    fn create_session(
        &self,
        machine: Arc<str>,
        create: Create,
    ) -> ev_live::BoxFuture<'static, Result<SessionKey, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            let id = create.id.clone();
            ledger
                .created
                .lock()
                .expect("created")
                .push((machine.to_string(), create));
            match ledger.refusals.lock().expect("refusals").pop_front() {
                Some(why) => Err(RequestError::new(&why)),
                None => Ok(SessionKey {
                    machine,
                    id: id.as_str().into(),
                }),
            }
        })
    }
}

fn rig_with(ledger: &Arc<Ledger>) -> Rig {
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(ledger))));
    setup.restored.sidebar_open = true;
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("both machines are known", |desk| {
        desk.sidebar().snapshot().machines.len() == 2
    });
    rig
}

/// Waits until `machines` machines answered for their catalogs, each
/// answer one publish, and the window took the last. Both machines list
/// the same projects, so the menu is whole after the first answer; while
/// the other is still being asked the picker says `LOADING`, not
/// `NO_MATCH`, as more could match.
fn catalogs_answered(rig: &mut Rig, machines: u64) {
    rig.settle("the machines answered for their catalogs", |desk| {
        desk.hub().projects().generation() == machines && desk.project_choices().len() == 3
    });
    // the frame that takes the last publish
    rig.pump();
}

/// Waits until the catalog was published `publishes` times, an answer or
/// a failure each, and the window took the last.
fn catalog_published(rig: &mut Rig, publishes: u64) {
    rig.settle("the catalog was published", |desk| {
        desk.hub().projects().generation() == publishes && !desk.hub().projects_asking()
    });
    rig.pump();
}

fn asked_of(ledger: &Ledger, machine: &str) -> usize {
    ledger
        .asked
        .lock()
        .expect("asked")
        .iter()
        .filter(|m| *m == machine)
        .count()
}

/// A window on Home with the catalog in.
fn rig() -> (Rig, Arc<Ledger>) {
    let ledger = Arc::new(Ledger::default());
    let mut rig = rig_with(&ledger);
    catalogs_answered(&mut rig, 2);
    assert_eq!(rig.desk().start_page(), Some("home"));
    (rig, ledger)
}

fn created(ledger: &Ledger) -> Vec<(String, Create)> {
    ledger.created.lock().expect("created").clone()
}

fn line(rig: &mut Rig) -> [String; 3] {
    rig.pump();
    rig.desk()
        .start_line()
        .expect("Home's line")
        .map(str::to_owned)
}

fn rows(rig: &mut Rig) -> Vec<String> {
    rig.desk()
        .start_picker()
        .map(|(rows, _)| rows)
        .unwrap_or_default()
}

fn key(rig: &mut Rig, key: Key, hardware: u16) {
    rig.key(key, Modifiers::NONE, hardware);
}

/// Opens a General session from the directory page, so that a page put
/// away shows a conversation instead of Home again; back on Home after.
fn open_a_session(rig: &mut Rig, ledger: &Ledger) {
    rig.click_label("More");
    rig.click_label("New in directory\u{2026}");
    rig.click_label("Start without a project");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    ledger.created.lock().expect("created").clear();
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_page(), Some("home"));
}

/// Sends the box and waits for the session it asks for.
fn send(rig: &mut Rig, ledger: &Ledger) -> (String, Create) {
    let before = created(ledger).len();
    rig.enter(false);
    rig.settle("the session is asked for", |_| {
        created(ledger).len() > before
    });
    created(ledger).pop().expect("a session")
}

#[test]
fn the_line_says_where_a_session_runs_and_new_carries_the_sidebar_filters() {
    let (mut rig, ledger) = rig();
    assert_eq!(
        line(&mut rig),
        ["Runs on alpha", "+ project", "+ directory"],
        "no filter: the first machine, no project, a General session"
    );
    // the sidebar filters to beta and to a project: the line follows
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.click_label("All machines");
    rig.click_label("beta");
    rig.click_label("All projects");
    rig.click_label("Website");
    rig.click_label("New");
    assert_eq!(rig.desk().start_page(), Some("home"));
    assert_eq!(line(&mut rig), ["Runs on beta", "Website", "+ directory"]);
    rig.type_text("ship it");
    let (machine, create) = send(&mut rig, &ledger);
    assert_eq!(machine, "beta");
    assert_eq!(create.project_id.as_deref(), Some("p2"));
    assert!(create.general && create.cwd.is_empty());
}

#[test]
fn at_opens_a_picker_that_filters_moves_and_takes_a_mention_as_a_chip() {
    let (mut rig, ledger) = rig();
    rig.type_text("fix the tests @");
    assert_eq!(
        rows(&mut rig),
        [
            "Research",
            "Website",
            "alpha",
            "beta",
            "Use existing directory\u{2026}"
        ]
    );
    rig.type_text("w");
    assert_eq!(rows(&mut rig), ["Website"]);
    // backspace widens the query again; Down and Up move the keyboard's
    // row, round the ends
    key(&mut rig, Key::Backspace, code::BACKSPACE);
    rig.type_text("s");
    assert_eq!(rows(&mut rig), ["Research", "Website"]);
    assert_eq!(rig.desk().start_picker().map(|(_, at)| at), Some(0));
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Up, code::ARROW_UP);
    assert_eq!(rig.desk().start_picker().map(|(_, at)| at), Some(1));
    // Tab takes it: a chip, and the query leaves the text
    key(&mut rig, Key::Tab, code::TAB);
    assert_eq!(rig.desk().start_mentions(), ["Website"]);
    assert_eq!(rig.desk().start_picker(), None);
    assert_eq!(line(&mut rig)[1], "Website");
    assert!(rig.center_of("Website").is_some(), "the chip is drawn");
    rig.type_text("first");
    let (_, create) = send(&mut rig, &ledger);
    assert_eq!(create.project_id.as_deref(), Some("p2"));
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let sent = ledger.sent.lock().expect("sent").clone();
    assert!(
        matches!(&sent[0].1, Command::Submit { text, .. } if text == "fix the tests first"),
        "a mention is context, not words of the message: {sent:?}"
    );
}

#[test]
fn escape_closes_the_picker_and_keeps_the_text_and_the_page() {
    let (mut rig, ledger) = rig();
    open_a_session(&mut rig, &ledger);
    rig.type_text("hello @re");
    assert!(rig.desk().start_picker().is_some());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_picker(), None);
    assert_eq!(rig.desk().start_page(), Some("home"), "the page stays");
    // the text is kept: typing on reopens the picker on the same query
    rig.type_text("s");
    assert_eq!(rows(&mut rig), ["Research"]);
    // a second Escape closes it, a third leaves the page
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_page(), None);
}

#[test]
fn backspace_at_the_start_of_the_box_removes_a_chip_as_one_unit() {
    let (mut rig, _ledger) = rig();
    rig.type_text("@beta");
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["beta"]);
    assert_eq!(line(&mut rig)[0], "Runs on beta");
    // with words after the chip, Backspace deletes the words first
    rig.type_text("ab");
    key(&mut rig, Key::Backspace, code::BACKSPACE);
    assert_eq!(rig.desk().start_mentions(), ["beta"]);
    key(&mut rig, Key::Backspace, code::BACKSPACE);
    assert_eq!(rig.desk().start_mentions(), ["beta"]);
    // at the start, the chip goes whole
    key(&mut rig, Key::Backspace, code::BACKSPACE);
    assert!(rig.desk().start_mentions().is_empty(), "the chip is gone");
    assert_eq!(line(&mut rig)[0], "Runs on alpha");
}

#[test]
fn a_second_project_is_refused_in_the_old_words_and_the_prompt_stays() {
    let (mut rig, ledger) = rig();
    let field = rig.rect_of("New session message").expect("Home field");
    rig.type_text("@res");
    let (_, y, _, h) = rig.rect_of("Research").expect("project result");
    assert!(y + h <= field.1, "picker opens above the field");
    rig.enter(false);
    rig.type_text("go @web");
    rig.enter(false);
    assert_eq!(rig.desk().start_notice(), Some(ONE_PROJECT));
    rig.pump();
    assert_eq!(rig.rect_of("New session message"), Some(field));
    for name in ["Remove project", ONE_PROJECT] {
        let (_, y, _, h) = rig.rect_of(name).expect("context or its refusal");
        assert!(y + h <= field.1, "{name} above the field");
    }
    assert_eq!(rig.desk().start_mentions(), ["Research"]);
    assert!(
        created(&ledger).is_empty(),
        "Enter took no row and sent nothing"
    );
    // the picker is still on the query; Escape keeps the words
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_page(), Some("home"));
}

#[test]
fn a_typed_directory_runs_in_place_on_the_machine_it_was_named_on() {
    let (mut rig, ledger) = rig();
    // the action puts `@dir:` in the box and the path is typed after it
    rig.type_text("@dir");
    assert_eq!(rows(&mut rig), ["Use existing directory\u{2026}"]);
    rig.enter(false);
    assert!(rows(&mut rig).contains(&"~/".to_owned()));
    rig.type_text("src");
    rig.enter(false);
    assert_eq!(
        rig.desk().start_notice(),
        Some(ev_desk::start_words::BAD_PATH),
        "a relative path is refused"
    );
    for _ in 0..3 {
        key(&mut rig, Key::Backspace, code::BACKSPACE);
    }
    rig.type_text("~/src/app");
    assert_eq!(rows(&mut rig), ["~/src/app"]);
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["~/src/app"]);
    assert_eq!(line(&mut rig), ["Runs on alpha", "+ project", "~/src/app"]);
    // the directory is alpha's: another machine is refused while it is named
    rig.type_text("@beta");
    rig.enter(false);
    assert_eq!(rig.desk().start_notice(), Some(PINNED));
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    for _ in 0.."@beta".len() {
        key(&mut rig, Key::Backspace, code::BACKSPACE);
    }
    rig.type_text("look around");
    let (machine, create) = send(&mut rig, &ledger);
    assert_eq!(machine, "alpha");
    assert_eq!(create.cwd, "~/src/app");
    assert!(!create.general);
}

#[test]
fn accepting_with_no_match_sends_nothing_and_a_slash_is_text() {
    let (mut rig, ledger) = rig();
    rig.type_text("@zzz");
    assert!(rows(&mut rig).is_empty(), "no row answers @zzz");
    rig.pump();
    assert!(rig.center_of(NO_MATCH).is_some());
    rig.enter(false);
    assert!(
        created(&ledger).is_empty(),
        "Enter with no row sent nothing"
    );
    assert_eq!(rig.desk().start_page(), Some("home"));
    // Home has no slash commands: a first message with `/` is words
    for _ in 0.."@zzz".len() {
        key(&mut rig, Key::Backspace, code::BACKSPACE);
    }
    rig.type_text("/new later");
    send(&mut rig, &ledger);
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let sent = ledger.sent.lock().expect("sent").clone();
    assert!(
        matches!(&sent[0].1, Command::Submit { text, .. } if text == "/new later"),
        "{sent:?}"
    );
}

#[test]
fn a_word_of_the_line_opens_the_picker_for_its_kind_and_a_pick_replaces() {
    let (mut rig, ledger) = rig();
    rig.type_text("plan the release");
    rig.click_label("Change project");
    assert_eq!(rows(&mut rig), ["Research", "Website"]);
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["Research"]);
    // the project's word changes it: a pick replaces, it is not refused
    rig.click_label("Change project");
    rig.type_text("web");
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["Website"]);
    assert_eq!(rig.desk().start_notice(), None);
    // opened from the line and left untouched, Escape takes the query away
    rig.click_label("Change machine");
    assert_eq!(rows(&mut rig), ["alpha", "beta"]);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_picker(), None);
    let (_, create) = send(&mut rig, &ledger);
    assert_eq!(create.project_id.as_deref(), Some("p2"));
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let sent = ledger.sent.lock().expect("sent").clone();
    assert!(
        matches!(&sent[0].1, Command::Submit { text, .. } if text == "plan the release"),
        "{sent:?}"
    );
}

#[test]
fn mentions_survive_leaving_and_reopening_the_page() {
    let (mut rig, ledger) = rig();
    open_a_session(&mut rig, &ledger);
    rig.type_text("@res");
    rig.enter(false);
    rig.type_text("half a thought");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_page(), None);
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_mentions(), ["Research"]);
    assert_eq!(line(&mut rig)[1], "Research");
}

#[test]
fn a_catalog_that_is_still_being_asked_for_says_so() {
    let ledger = Arc::new(Ledger::default());
    ledger.hold_projects.store(true, Ordering::SeqCst);
    let mut rig = rig_with(&ledger);
    rig.type_text("@");
    rig.pump();
    assert!(rig.center_of(ev_desk::mention::LOADING).is_some());
    ledger.hold_projects.store(false, Ordering::SeqCst);
    catalogs_answered(&mut rig, 2);
    assert_eq!(rows(&mut rig)[..2], ["Research", "Website"]);
    assert!(rig.center_of(ev_desk::mention::LOADING).is_none());
}

#[test]
fn nothing_matches_reads_loading_while_another_machine_is_still_asked() {
    // the old viewer's picker said it was loading over its no-match line
    // too: a catalog still on its way may hold a match
    let ledger = Arc::new(Ledger::default());
    ledger.held.lock().expect("held").push("beta");
    let mut rig = rig_with(&ledger);
    catalogs_answered(&mut rig, 1);
    assert!(rig.desk().hub().projects_asking(), "beta is still asked");
    rig.type_text("@zzz");
    assert!(rows(&mut rig).is_empty(), "no row answers @zzz");
    rig.pump();
    assert!(rig.center_of(ev_desk::mention::LOADING).is_some());
    assert!(rig.center_of(NO_MATCH).is_none());
    ledger.held.lock().expect("held").clear();
    catalogs_answered(&mut rig, 2);
    assert!(rig.center_of(NO_MATCH).is_some());
    assert!(rig.center_of(ev_desk::mention::LOADING).is_none());
}

const BETA_FAILED: &str = "Could not list projects on beta: the server is down";

#[test]
fn a_failed_catalog_says_so_instead_of_loading_and_retry_asks_again() {
    let ledger = Arc::new(Ledger::default());
    ledger.held.lock().expect("held").push("beta");
    ledger.failing.lock().expect("failing").push("beta");
    let mut rig = rig_with(&ledger);
    catalogs_answered(&mut rig, 1);
    // the picker is open while beta is still asked
    rig.type_text("@zzz");
    rig.pump();
    assert!(rig.center_of(ev_desk::mention::LOADING).is_some());
    ledger.held.lock().expect("held").clear();
    catalog_published(&mut rig, 2);
    assert!(
        rig.center_of(ev_desk::mention::LOADING).is_none(),
        "the asking ended"
    );
    assert!(
        rig.center_of(NO_MATCH).is_some(),
        "alpha's projects are listed"
    );
    assert!(
        rig.center_of(BETA_FAILED).is_some(),
        "beta's failure is said"
    );
    // a failure leaves the window at rest
    let frames = rig.frames();
    rig.pump();
    assert_eq!(rig.frames(), frames, "nothing asked for a frame");
    // Retry asks again, and an answer clears the failure
    ledger.failing.lock().expect("failing").clear();
    rig.click_label("Retry");
    catalog_published(&mut rig, 3);
    assert_eq!(asked_of(&ledger, "beta"), 2, "beta was asked again");
    assert!(rig.center_of(BETA_FAILED).is_none());
    assert!(rig.center_of(NO_MATCH).is_some());
}

#[test]
fn with_no_catalog_at_all_the_failures_are_all_the_picker_says() {
    let ledger = Arc::new(Ledger::default());
    ledger
        .failing
        .lock()
        .expect("failing")
        .extend(["alpha", "beta"]);
    let mut rig = rig_with(&ledger);
    catalog_published(&mut rig, 2);
    rig.type_text("@zzz");
    rig.pump();
    assert!(rig.center_of(BETA_FAILED).is_some());
    assert!(
        rig.center_of("Could not list projects on alpha: the server is down")
            .is_some()
    );
    assert!(rig.center_of(NO_MATCH).is_none(), "nothing was listed");
    assert!(rig.center_of(ev_desk::mention::LOADING).is_none());
}

/// A window whose beta failed to list its catalog, alpha's projects in.
fn beta_failed() -> (Rig, Arc<Ledger>) {
    let ledger = Arc::new(Ledger::default());
    ledger.failing.lock().expect("failing").push("beta");
    let mut rig = rig_with(&ledger);
    catalog_published(&mut rig, 2);
    (rig, ledger)
}

#[test]
fn a_failed_catalog_is_the_last_row_under_matches_and_the_keys_skip_it() {
    let (mut rig, ledger) = beta_failed();
    rig.type_text("@");
    let shown = rows(&mut rig);
    assert!(shown.len() >= 2, "rows match: {shown:?}");
    rig.pump();
    let failed = rig
        .center_of(BETA_FAILED)
        .expect("the failure shows under matches");
    let last = rig
        .center_of(&shown[shown.len() - 1])
        .expect("the last match");
    assert!(failed.y > last.y, "after the matches");
    // Up and Down move among the matches only
    for _ in 0..shown.len() {
        key(&mut rig, Key::Down, code::ARROW_DOWN);
        let at = rig.desk().start_picker().expect("the picker").1;
        assert!(at < shown.len(), "the cursor stays on a match");
    }
    key(&mut rig, Key::Up, code::ARROW_UP);
    assert!(rig.desk().start_picker().expect("the picker").1 < shown.len());
    // the link asks again
    ledger.failing.lock().expect("failing").clear();
    rig.click_label("Retry");
    catalog_published(&mut rig, 3);
    assert_eq!(asked_of(&ledger, "beta"), 2, "beta was asked again");
    assert!(rig.center_of(BETA_FAILED).is_none());
}

#[test]
fn with_nothing_to_take_tab_reaches_retry() {
    let (mut rig, ledger) = beta_failed();
    rig.type_text("@zzz");
    rig.pump();
    assert!(rig.center_of(BETA_FAILED).is_some());
    // no row to take: Tab moves on to the link, and Return presses it
    key(&mut rig, Key::Tab, code::TAB);
    key(&mut rig, Key::Enter, code::RETURN);
    rig.settle("Retry asked beta again", |_| asked_of(&ledger, "beta") == 2);
    assert!(created(&ledger).is_empty(), "nothing was sent");
}

#[test]
fn browse_complete_open_go_up_and_take_context() {
    let (mut rig, _) = rig();
    rig.type_text("fix the picker @dir:~/work");
    rig.settle("home folders", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "workspace"))
    });
    assert_eq!(rows(&mut rig), ["workspace", "~/work"]);
    key(&mut rig, Key::Tab, code::TAB);
    assert_eq!(
        rig.desk().start_message(),
        Some("fix the picker @dir:~/workspace")
    );
    rig.type_text("/");
    rig.settle("workspace folders", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "ev"))
    });
    assert_eq!(rows(&mut rig), ["ev", "ev site", "~/workspace/"]);
    key(&mut rig, Key::Right, code::ARROW_RIGHT);
    rig.settle("child folders", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "crates"))
    });
    assert_eq!(
        rig.desk().start_message(),
        Some("fix the picker @dir:~/workspace/ev/")
    );
    key(&mut rig, Key::Left, code::ARROW_LEFT);
    assert_eq!(
        rig.desk().start_message(),
        Some("fix the picker @dir:~/workspace/")
    );
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("fix the picker "));
    assert_eq!(line(&mut rig)[2], "~/workspace/ev site");
    rig.click_label("Remove directory");
    assert_eq!(line(&mut rig)[2], "+ directory");
}

#[test]
fn a_slow_listing_does_not_gate_the_typed_path() {
    let (mut rig, ledger) = rig();
    ledger.hold_folders.store(true, Ordering::SeqCst);
    rig.type_text("check @dir:~/waiting");
    assert_eq!(rows(&mut rig), ["~/waiting"]);
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("check "));
    assert_eq!(line(&mut rig)[2], "~/waiting");
}

#[test]
fn a_reply_cannot_turn_a_press_into_a_different_choice() {
    use ev_host::{Button, Event, Pointer, PointerKind, Time};

    let (mut rig, ledger) = rig();
    ledger.hold_folders.store(true, Ordering::SeqCst);
    rig.type_text("@dir:~/work");
    let typed = rig.center_of("~/work").expect("typed path while loading");
    let at = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: (typed.x, typed.y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        })
    };
    rig.send(at(PointerKind::Down));
    rig.pump();

    ledger.hold_folders.store(false, Ordering::SeqCst);
    rig.settle("home folders arrived during the press", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "workspace"))
    });
    rig.send(at(PointerKind::Up));
    rig.pump();
    let selected = rig.desk().start_mentions();
    assert!(
        selected.is_empty() || selected == ["~/work"],
        "the pressed typed-path row selected a different folder: {selected:?}"
    );
}

#[test]
fn a_buffered_edit_before_slash_preserves_both_characters() {
    let (mut rig, _) = rig();
    rig.type_text("@dir:~/work");
    rig.settle("home folders", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "workspace"))
    });
    for text in ["q", "/"] {
        rig.send(ev_host::Event::Text(
            ev_host::TextEvent::Commit(text.into()),
            ev_host::Time::default(),
        ));
    }
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("@dir:~/workq/"));
}

#[test]
fn a_prefetched_child_is_painted_in_the_right_key_frame() {
    use std::time::Duration;

    let (mut rig, ledger) = rig();
    rig.type_text("@dir:~/workspace/e");
    rig.settle("workspace loaded", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "ev"))
    });
    rig.script.advance(Duration::from_millis(81));
    rig.settle("prefetched child is in the window's cache", |desk| {
        desk.home_has_cached_folders("~/workspace/ev/")
    });

    rig.send(ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Right).with_code(code::ARROW_RIGHT),
    ));
    assert!(rig.script.frame(rig.window));
    assert!(
        rig.center_of("crates").is_some(),
        "the first frame must show the child"
    );
    assert_eq!(
        ledger
            .folders
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, path)| path == "~/workspace/ev/")
            .count(),
        1
    );
}

#[test]
fn buffered_enter_cuts_the_token_before_later_text() {
    let (mut rig, _) = rig();
    rig.type_text("review @dir:~/work");
    rig.settle("workspace suggestion", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "workspace"))
    });
    rig.send(ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    rig.send(ev_host::Event::Text(
        ev_host::TextEvent::Commit("today".into()),
        ev_host::Time::default(),
    ));
    rig.pump();
    assert_eq!(rig.desk().start_mentions(), ["~/workspace"]);
    assert_eq!(rig.desk().start_message(), Some("review today"));
}

#[test]
fn buffered_edit_before_tab_does_not_insert_a_tab() {
    let (mut rig, _) = rig();
    rig.type_text("@dir:~/work");
    rig.settle("workspace suggestion", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "workspace"))
    });
    rig.send(ev_host::Event::Text(
        ev_host::TextEvent::Commit("q".into()),
        ev_host::Time::default(),
    ));
    rig.send(ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Tab).with_code(code::TAB),
    ));
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("@dir:~/workq"));
}
