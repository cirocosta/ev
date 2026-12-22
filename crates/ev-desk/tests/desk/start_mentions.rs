//! Home's context and its `@` mentions (`docs/desk.md`,
//! "Mentions in a new session"; `docs/desk.md`, "Open and
//! create sessions"), through the window over a source with two machines
//! and a project catalog, which records the sessions it is asked for.

use crate::common;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    hold_start: AtomicBool,
    folders: Mutex<Vec<(String, String)>>,
    hold_folders: AtomicBool,
    /// How many folder listings were answered.
    folders_answered: AtomicUsize,
    /// The folders of alpha's paths that a test names itself.
    own_folders: Mutex<HashMap<String, Vec<&'static str>>>,
    /// The route folder listings of alpha run on.
    route: Mutex<Option<ev_live::DirectoryRoute>>,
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
        session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out
                .send(common::started_session(&session.id, "fixture-incarnation"))
                .await;
            cancel.cancelled().await;
        })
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

    common::record_bound_commands!();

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

    fn directory_route(&self, machine: &str) -> Option<ev_live::DirectoryRoute> {
        (machine == "alpha")
            .then(|| self.0.route.lock().unwrap().clone())
            .flatten()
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
            ledger.folders_answered.fetch_add(1, Ordering::SeqCst);
            let route = ledger.route.lock().unwrap().clone();
            if let Some(names) = ledger.own_folders.lock().unwrap().get(&path) {
                let names = names.iter().map(ToString::to_string).collect();
                return Ok(ev_live::HostDirectoryReply {
                    listing: Ok(ev_protocol::HostDirectories {
                        names,
                        truncated: false,
                    }),
                    route,
                });
            }
            let names: &[&str] = match (&*machine, path.as_str()) {
                ("alpha", "~/") => &[".private", "Documents", "workspace"],
                ("alpha", "~/workspace/") => &["ev", "ev site"],
                ("alpha", "~/workspace/ev/") => &["crates", "docs"],
                ("alpha", "~/workspace/ev/crates/") => &["desk"],
                ("alpha", "~/case/") => &["Project", "project"],
                ("alpha", "~/fold/") => &["Workspace"],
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
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            let id = create.id.clone();
            ledger
                .created
                .lock()
                .expect("created")
                .push((machine.to_string(), create));
            while ledger.hold_start.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            match ledger.refusals.lock().expect("refusals").pop_front() {
                Some(why) => Err(RequestError::new(&why)),
                None => Ok(ev_live::CreatedSession {
                    key: SessionKey {
                        machine,
                        id: id.as_str().into(),
                    },
                    incarnation: Some("fixture-incarnation".into()),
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
    rig.click_label("Filter sessions");
    rig.click_label("beta");
    rig.click_label("Filter sessions");
    rig.click_label("Website");
    rig.click_label("New session");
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
    // the kinds of source first, then the places
    assert_eq!(
        rows(&mut rig),
        [
            "GitHub repository",
            "Pull request",
            "Jira ticket",
            "Git URL",
            "Research",
            "Website",
            "alpha",
            "beta",
            "Existing directory"
        ]
    );
    rig.type_text("w");
    assert_eq!(rows(&mut rig), ["Website"]);
    // backspace widens the query again; Down and Up move the keyboard's
    // row, round the ends
    key(&mut rig, Key::Backspace, code::BACKSPACE);
    rig.type_text("s");
    // "s" begins ssh, a word of git:
    assert_eq!(rows(&mut rig), ["Git URL", "Research", "Website"]);
    assert_eq!(rig.desk().start_picker().map(|(_, at)| at), Some(0));
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Up, code::ARROW_UP);
    assert_eq!(rig.desk().start_picker().map(|(_, at)| at), Some(2));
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
        matches!(&sent[0].1, Command::PlanQueue { expected_planning: false, text, .. } if text == "fix the tests first"),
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
    assert_eq!(rows(&mut rig), ["Existing directory"]);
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
        matches!(&sent[0].1, Command::PlanQueue { expected_planning: false, text, .. } if text == "/new later"),
        "{sent:?}"
    );
}

#[test]
fn a_word_of_the_line_opens_the_picker_for_its_kind_and_a_pick_replaces() {
    let (mut rig, ledger) = rig();
    rig.type_text("plan the release");
    // no project yet: the + starts a token, and its picker has the projects
    rig.click_label("Add context");
    rig.type_text("project:");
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
        matches!(&sent[0].1, Command::PlanQueue { expected_planning: false, text, .. } if text == "plan the release"),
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
    let shown = rows(&mut rig);
    assert!(
        shown.windows(2).any(|w| w == ["Research", "Website"]),
        "{shown:?}"
    );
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
    // no row to take: Tab moves on, past the card's controls, to the link,
    // and Return presses it
    for _ in 0..12 {
        let focused = {
            let driver = rig.script.handler();
            driver.focused_node_id().and_then(|id| {
                driver
                    .geometry()
                    .iter()
                    .find(|n| n.id() == id)
                    .map(|n| n.label().to_owned())
            })
        };
        if focused.as_deref() == Some("Retry") {
            break;
        }
        key(&mut rig, Key::Tab, code::TAB);
    }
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
fn a_path_browses_folders_without_naming_its_kind() {
    let (mut rig, _) = rig();
    rig.type_text("fix the picker @~/work");
    rig.settle("home folders", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "workspace"))
    });
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("fix the picker "));
    assert_eq!(line(&mut rig)[2], "~/workspace");
}

#[test]
fn a_footer_menu_puts_the_mention_picker_away() {
    let (mut rig, _) = rig();
    rig.type_text("fix @");
    assert!(rig.desk().start_picker().is_some());
    rig.click_label("Default permissions");
    rig.pump();
    assert!(rig.center_of("Read-only").is_some(), "the menu is open");
    assert!(rows(&mut rig).is_empty(), "one menu at a time");
    assert_eq!(rig.desk().start_message(), Some("fix @"), "the text stays");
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
    // only an explicit choice prefetches
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Up, code::ARROW_UP);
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

fn commit(text: &str) -> ev_host::Event {
    ev_host::Event::Text(
        ev_host::TextEvent::Commit(text.into()),
        ev_host::Time::default(),
    )
}

fn press(key: Key, hardware: u16) -> ev_host::Event {
    ev_host::Event::Key(ev_host::KeyEvent::new(ev_host::KeyState::Down, key).with_code(hardware))
}

fn enter() -> ev_host::Event {
    press(Key::Enter, code::RETURN)
}

fn right() -> ev_host::Event {
    press(Key::Right, code::ARROW_RIGHT)
}

fn down() -> ev_host::Event {
    press(Key::Down, code::ARROW_DOWN)
}

fn first_row(rig: &mut Rig, row: &str) {
    rig.settle(row, |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == row))
    });
}

/// What `events` leave: the chips, the text, and the sessions asked for.
fn outcome(rig: &mut Rig, ledger: &Ledger) -> (Vec<String>, Option<String>, usize) {
    let mentions = rig.desk().start_mentions();
    let text = rig.desk().start_message().map(str::to_owned);
    (mentions, text, created(ledger).len())
}

/// Waits for the reply without drawing it, then delivers the next input frame.
fn keys_with_reply(rig: &mut Rig, release: &AtomicBool, events: &[ev_host::Event]) {
    assert!(!rig.desk().inbox().waiting());
    release.store(false, Ordering::SeqCst);
    let started = std::time::Instant::now();
    while !rig.desk().inbox().waiting() {
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    rig.script.wake_pending();
    key_frame(rig, events);
}

fn key_frame(rig: &mut Rig, events: &[ev_host::Event]) {
    for event in events {
        rig.send(event.clone());
    }
    assert!(rig.script.frame(rig.window));
}

fn staged_folders(ledger: &Ledger, names: &[&'static str]) {
    ledger
        .own_folders
        .lock()
        .unwrap()
        .insert("~/".into(), names.to_vec());
}

#[test]
fn escape_closes_only_the_picker_even_when_its_route_retired() {
    for stale in [false, true] {
        let (mut rig, ledger) = rig();
        let (route, retire) = ev_live::DirectoryRoute::staged();
        *ledger.route.lock().unwrap() = Some(route);
        staged_folders(&ledger, &["workspace"]);
        let draft = "  review   @dir:~/work";
        rig.type_text(draft);
        first_row(&mut rig, "workspace");
        if stale {
            retire();
        }
        key_frame(&mut rig, &[press(Key::Escape, code::ESCAPE)]);
        assert_eq!(rig.desk().start_page(), Some("home"), "stale={stale}");
        assert_eq!(outcome(&mut rig, &ledger), (vec![], Some(draft.into()), 0));
        assert!(rig.desk().start_picker().is_none());
    }
}

fn tab_with_refreshed_folders(names: &[&'static str], expected: &str) {
    let (mut rig, ledger) = rig();
    let (route, _keep) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(route);
    staged_folders(&ledger, &["workspace", "workshop"]);
    rig.type_text("review @dir:~/work");
    first_row(&mut rig, "workspace");
    assert!(
        rig.center_of("s").is_some(),
        "the painted shared prefix is works"
    );
    ledger.hold_folders.store(true, Ordering::SeqCst);
    staged_folders(&ledger, names);
    // The cache uses real time. Request a refresh without retiring the route
    // or changing the query, and keep painting the old listing until it answers.
    std::thread::sleep(std::time::Duration::from_secs(10));
    rig.nudge();
    rig.settle("the same parent was asked again", |_| {
        ledger.folders.lock().unwrap().len() == 2
    });
    assert!(rig.center_of("s").is_some());
    keys_with_reply(
        &mut rig,
        &ledger.hold_folders,
        &[press(Key::Tab, code::TAB)],
    );
    assert_eq!(
        outcome(&mut rig, &ledger),
        (vec![], Some(expected.into()), 0)
    );
    assert_eq!(ledger.folders_answered.load(Ordering::SeqCst), 2);
    // A claimed Tab must not move focus even if the completion vanished.
    rig.type_text("x");
    assert_eq!(
        rig.desk().start_message(),
        Some(format!("{expected}x").as_str())
    );
}

#[test]
fn tab_does_not_insert_a_changed_shared_prefix() {
    // Keep the highlighted folder. Its continued presence cannot validate Tab.
    tab_with_refreshed_folders(&["workspace", "workbench"], "review @dir:~/work");
}

#[test]
fn tab_does_not_insert_an_unseen_shared_prefix() {
    tab_with_refreshed_folders(&["workbench", "workboard"], "review @dir:~/work");
}

#[test]
fn tab_still_takes_an_unchanged_shared_prefix() {
    tab_with_refreshed_folders(&["workshop", "workstation"], "review @dir:~/works");
}

#[test]
fn first_enter_after_a_locked_start_fails_does_not_take_the_old_highlight() {
    let (mut rig, ledger) = rig();
    staged_folders(&ledger, &["documents", "workshop"]);
    rig.type_text("review @dir:~/");
    first_row(&mut rig, "documents");
    key_frame(&mut rig, &[down()]);
    assert_eq!(
        rig.desk().start_picker(),
        Some((vec!["documents".into(), "workshop".into(), "~/".into()], 1))
    );
    ledger.hold_start.store(true, Ordering::SeqCst);
    ledger
        .refusals
        .lock()
        .unwrap()
        .push_back("no session".into());
    // Start is in the card the picker hangs from: pressing it is not an
    // outside click, so the picker is still there when it starts
    assert!(rig.desk().start_picker().is_some());
    rig.click_label("Start");
    rig.settle("Start is locked with its picker hidden", |desk| {
        created(&ledger).len() == 1 && desk.start_picker().is_none()
    });
    assert!(rig.center_of("Starting…").is_some());
    // Put the caret back in the still-editable draft while Start is locked.
    let (x, y, w, h) = rig.rect_of("New session message").unwrap();
    rig.click(x + w - 24.0, y + h / 2.0);
    keys_with_reply(&mut rig, &ledger.hold_start, &[enter()]);
    assert_eq!(
        outcome(&mut rig, &ledger),
        (vec!["~/".into()], Some("review ".into()), 1)
    );
    assert!(rig.desk().start_failure().is_some());
}

/// Plays `events` in frames of their own and in one frame, from `text` with
/// its first row `row` and `warm` (a child of it) in the cache.
fn split_and_batched(
    text: &str,
    row: &str,
    warm: Option<&str>,
    events: &[ev_host::Event],
) -> [(Vec<String>, Option<String>, usize); 2] {
    [true, false].map(|split| {
        let (mut rig, ledger) = rig();
        rig.type_text(text);
        first_row(&mut rig, row);
        if let Some(warm) = warm {
            key(&mut rig, Key::Down, code::ARROW_DOWN);
            key(&mut rig, Key::Up, code::ARROW_UP);
            rig.script.advance(std::time::Duration::from_millis(81));
            rig.settle("the child is cached", |desk| {
                desk.home_has_cached_folders(warm)
            });
        }
        for event in events {
            rig.send(event.clone());
            if split {
                rig.pump();
            }
        }
        rig.pump();
        outcome(&mut rig, &ledger)
    })
}

#[test]
fn an_exact_spelling_beats_a_sibling_of_another_case() {
    let (mut rig, ledger) = rig();
    rig.type_text("fix @dir:~/case/project");
    first_row(&mut rig, "project");
    assert_eq!(rows(&mut rig), ["project", "Project", "~/case/project"]);
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["~/case/project"]);
    assert_eq!(line(&mut rig)[2], "~/case/project");
    let (_, create) = send(&mut rig, &ledger);
    assert_eq!(create.cwd, "~/case/project");
}

#[test]
fn enter_takes_the_row_on_screen_not_one_a_queued_reply_put_there() {
    let (mut rig, ledger) = rig();
    ledger.hold_folders.store(true, Ordering::SeqCst);
    rig.type_text("review @dir:~/work");
    assert_eq!(rows(&mut rig), ["~/work"]);
    // the reply ranks `workspace` first in the frame that reads this Enter
    keys_with_reply(&mut rig, &ledger.hold_folders, &[enter()]);
    assert_eq!(ledger.folders_answered.load(Ordering::SeqCst), 1);
    assert_eq!(
        outcome(&mut rig, &ledger),
        (vec!["~/work".into()], Some("review ".into()), 0)
    );
}

#[test]
fn enter_on_a_row_whose_endpoint_moved_takes_nothing() {
    let (mut rig, ledger) = rig();
    let (first, retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(first);
    let own = |names: &[&'static str]| {
        ledger
            .own_folders
            .lock()
            .unwrap()
            .insert("~/".into(), names.to_vec());
    };
    own(&["workspace"]);
    rig.type_text("review @dir:~/work");
    first_row(&mut rig, "workspace");
    own(&["workbench"]);
    let (second, _keep) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(second);
    retire();
    rig.send(enter());
    assert!(rig.script.frame(rig.window));
    assert_eq!(
        outcome(&mut rig, &ledger),
        (vec![], Some("review @dir:~/work".into()), 0)
    );
    // the replacement's rows then come, and Enter means those
    first_row(&mut rig, "workbench");
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["~/workbench"]);
}

/// A failure at the deadline belongs to the endpoint it was asked of. The
/// replacement comes only after it, and nothing else happens in the window.
#[test]
fn a_timeout_before_a_same_name_replacement_asks_the_replacement() {
    let (mut rig, ledger) = rig();
    let (old, retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(old);
    ledger.hold_folders.store(true, Ordering::SeqCst);
    rig.type_text("review @dir:~/");
    let started = std::time::Instant::now();
    while rig.center_of("Retry").is_none() {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(ledger.folders_answered.load(Ordering::SeqCst), 0);
    let asked = ledger.folders.lock().unwrap().len();
    let (new, _keep) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(new);
    ledger.hold_folders.store(false, Ordering::SeqCst);
    retire();
    rig.settle("the replacement's folders, with no key", |d| {
        d.start_picker()
            .is_some_and(|(rows, _)| rows.iter().any(|r| r == "workspace"))
    });
    assert!(rig.center_of("Retry").is_none());
    assert_eq!(ledger.folders.lock().unwrap().len(), asked + 1);
}

#[test]
fn keys_in_one_frame_do_what_they_do_in_their_own() {
    type Start = (&'static str, &'static str, Option<&'static str>);

    let left = || press(Key::Left, code::ARROW_LEFT);
    let escape = || press(Key::Escape, code::ESCAPE);
    let tab = || press(Key::Tab, code::TAB);
    let home = ("review @dir:~/work", "workspace", None);
    let nested = ("review @dir:~/workspace/e", "ev", Some("~/workspace/ev/"));
    let chip = |path: &str, text: &str| (vec![path.to_owned()], Some(text.to_owned()), 0);
    let text = |text: &str| (vec![], Some(text.to_owned()), 0);
    let cases: Vec<(&str, Start, Vec<ev_host::Event>, _)> = vec![
        (
            "an edit, then Enter",
            home,
            vec![commit("q"), enter()],
            chip("~/workq", "review "),
        ),
        (
            "an edit that still matches, then Enter",
            home,
            vec![commit("s"), enter()],
            chip("~/workspace", "review "),
        ),
        (
            "Right, Right",
            nested,
            vec![right(), right()],
            text("review @dir:~/workspace/ev/crates/"),
        ),
        (
            "Right, Enter",
            nested,
            vec![right(), enter()],
            chip("~/workspace/ev/crates", "review "),
        ),
        (
            "Right, Left",
            nested,
            vec![right(), left()],
            text("review @dir:~/workspace/"),
        ),
        (
            "Down, Enter",
            nested,
            vec![down(), enter()],
            chip("~/workspace/ev site", "review "),
        ),
        (
            "Down, an edit, Enter",
            nested,
            vec![down(), commit("v"), enter()],
            chip("~/workspace/ev", "review "),
        ),
        (
            "Tab, Enter, text",
            home,
            vec![tab(), enter(), commit("today")],
            chip("~/workspace", "review today"),
        ),
        (
            "an edit, then /",
            home,
            vec![commit("q"), commit("/")],
            text("review @dir:~/workq/"),
        ),
        (
            "Escape, an edit that reopens the picker, Enter",
            home,
            vec![escape(), commit("s"), enter()],
            chip("~/workspace", "review "),
        ),
    ];
    for (what, (start, row, warm), events, expected) in cases {
        let got = split_and_batched(start, row, warm, &events);
        assert_eq!(got[0], expected, "{what}, in frames of their own");
        assert_eq!(got[1], expected, "{what}, in one frame");
    }
}

#[test]
fn enter_after_the_query_ended_in_the_same_frame_sends() {
    for split in [true, false] {
        let (mut rig, ledger) = rig();
        rig.type_text("review @dir:~/work");
        first_row(&mut rig, "workspace");
        for event in [commit(" now"), enter()] {
            rig.send(event);
            if split {
                rig.pump();
            }
        }
        rig.settle("the session is asked for", |_| created(&ledger).len() == 1);
    }
}

#[test]
fn a_change_elsewhere_keeps_the_highlight_and_asks_nothing() {
    let (mut rig, ledger) = rig();
    rig.type_text("@dir:~/workspace/");
    first_row(&mut rig, "ev");
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    let at = |rig: &mut Rig| rig.desk().start_picker().map(|(_, at)| at);
    assert_eq!(at(&mut rig), Some(2));
    let asked = ledger.folders.lock().unwrap().len();
    // a catalog that fails is published: the generation moves
    ledger.failing.lock().unwrap().push("beta");
    let before = rig.desk().hub().projects().generation();
    rig.desk().hub().refresh_projects("beta");
    rig.settle("the catalog was published", |desk| {
        desk.hub().projects().generation() > before
    });
    rig.pump();
    assert_eq!(at(&mut rig), Some(2));
    assert_eq!(ledger.folders.lock().unwrap().len(), asked);
}

#[test]
fn typing_prefetches_nothing_and_choosing_a_row_prefetches_it_once() {
    use std::time::Duration;

    let (mut rig, ledger) = rig();
    let asked = |path: &str| {
        ledger
            .folders
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p == path)
            .count()
    };
    rig.type_text("@dir:~/");
    first_row(&mut rig, "Documents");
    for text in ["w", "o", "r", "k"] {
        rig.type_text(text);
        rig.script.advance(Duration::from_millis(200));
        rig.pump();
        std::thread::sleep(Duration::from_millis(20));
        rig.pump();
    }
    assert_eq!(
        ledger.folders.lock().unwrap().len(),
        1,
        "four keystrokes asked for no child"
    );
    key(&mut rig, Key::Down, code::ARROW_DOWN);
    key(&mut rig, Key::Up, code::ARROW_UP);
    for _ in 0..3 {
        rig.script.advance(Duration::from_millis(200));
        rig.pump();
    }
    rig.settle("the chosen child", |desk| {
        desk.home_has_cached_folders("~/workspace/")
    });
    assert_eq!(asked("~/workspace/"), 1);
}

#[test]
fn tab_after_the_edit_frame_takes_the_completion_it_painted() {
    let (mut rig, _) = rig();
    rig.type_text("@dir:~/");
    first_row(&mut rig, "Documents");
    rig.send(commit("work"));
    assert!(rig.script.frame(rig.window));
    // no other frame: the preview is on screen now
    rig.send(press(Key::Tab, code::TAB));
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("@dir:~/workspace"));
}

#[test]
fn a_completion_that_cannot_be_shown_leaves_tab_to_focus() {
    let (mut rig, _) = rig();
    rig.type_text("@dir:~/fold/work");
    first_row(&mut rig, "Workspace");
    key(&mut rig, Key::Tab, code::TAB);
    rig.type_text("x");
    assert_eq!(
        rig.desk().start_message(),
        Some("@dir:~/fold/work"),
        "Tab moved the focus and changed nothing"
    );
}

#[test]
fn a_warm_edit_paints_its_rows_in_its_own_frame_and_no_other() {
    let (mut rig, _) = rig();
    rig.type_text("@dir:~/");
    first_row(&mut rig, "Documents");
    rig.send(commit("work"));
    assert!(rig.script.frame(rig.window));
    assert!(rig.center_of("workspace").is_some(), "in the edit's frame");
    assert!(rig.center_of("Documents").is_none());
    assert!(!rig.script.frame(rig.window), "no repaint follows");
}

#[test]
fn tab_takes_a_picker_row_while_a_repository_mention_hides_directories() {
    let (mut rig, _ledger) = rig();
    // a repository mention leaves no directory browsing: the field takes
    // its keys without the directory hook
    rig.desk().stage_home(
        &[("p9", "Platform")],
        vec![ev_desk::mention::Mention::Repository("acme/app".into())],
        "",
    );
    rig.nudge();
    rig.type_text("@plat");
    assert_eq!(rows(&mut rig).first().map(String::as_str), Some("Platform"));
    key(&mut rig, Key::Tab, code::TAB);
    assert!(
        rig.desk().start_mentions().contains(&"Platform".to_owned()),
        "{:?}",
        rig.desk().start_mentions()
    );
    // the picker is gone: in a later frame, Tab leaves the message box
    rig.pump();
    assert_eq!(rig.desk().start_picker(), None);
    let focused = |rig: &Rig| {
        let driver = rig.script.handler();
        driver.focused_node_id().and_then(|id| {
            driver
                .geometry()
                .iter()
                .find(|n| n.id() == id)
                .map(|n| n.label().to_owned())
        })
    };
    let before = focused(&rig);
    assert_eq!(
        before.as_deref(),
        Some("Describe a task or ask a question"),
        "the message box kept the keyboard"
    );
    key(&mut rig, Key::Tab, code::TAB);
    rig.pump();
    assert_ne!(focused(&rig), before, "the next Tab moves focus on");
    assert_eq!(
        rig.desk().start_mentions().len(),
        2,
        "and takes nothing more"
    );
}
