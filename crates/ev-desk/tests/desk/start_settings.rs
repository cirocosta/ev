//! Home's settings and the wait for the server (`docs/desk.md`,
//! "Open and create sessions"; the composer's "Model and effort"): the
//! model and effort pickers rest on the server's defaults, a
//! provider that cannot run is shown and not offered, Start sends what
//! was picked, and while the server prepares the session the box keeps
//! taking keys, through the window over a recording source.

use crate::common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_host::Event;
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Models, Params, Provider, ProviderError,
    ProviderRequest, Providers, RequestError, SessionKey, Source,
};
use ev_protocol::providers::{ProviderInfo, Snapshot};

/// What the source was asked, and how it answers.
#[derive(Default)]
struct Ledger {
    created: Mutex<Vec<(String, Create)>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
    /// How the next creates answer, in turn; then they succeed.
    answers: Mutex<VecDeque<RequestError>>,
    hold: AtomicBool,
    /// Holds the models reply while set.
    hold_models: Arc<AtomicBool>,
    provider_settings: Option<Providers>,
    shared_default_model: bool,
}

struct Server(Arc<Ledger>);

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
        common::listed::watch_listings([("alpha", Vec::new())], cancel, out)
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

    fn info(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Info, RequestError>> {
        let (provider, model) = if self.0.shared_default_model {
            ("claude", "claude-sonnet-5-5")
        } else {
            ("codex", "gpt-a")
        };
        let info = serde_json::from_value(serde_json::json!({
            "api": 4,
            "name": &*machine,
            "defaults": {"provider": provider, "model": model, "effort": "high",
                },
        }))
        .map_err(|e| RequestError::new(&e.to_string()));
        Box::pin(async move { info })
    }

    fn models(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Models, RequestError>> {
        let provider = |name: &str, models: &[&str]| Provider {
            name: name.into(),
            models: models.iter().map(|m| (*m).to_owned()).collect(),
            efforts: ["low", "medium", "high"].map(String::from).to_vec(),
            ..Default::default()
        };
        let providers = if self.0.shared_default_model {
            let model = &["claude-sonnet-5-5"];
            vec![
                Provider {
                    efforts: vec!["minimal".into()],
                    ..provider("chat", model)
                },
                provider("claude", model),
            ]
        } else {
            vec![
                provider("codex", &["gpt-a", "gpt-b"]),
                provider("claude", &["opus"]),
            ]
        };
        let models = Models { providers };
        let hold = Arc::clone(&self.0.hold_models);
        Box::pin(async move {
            while hold.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            Ok(models)
        })
    }

    fn providers(
        &self,
        _machine: Arc<str>,
        _request: ProviderRequest,
    ) -> ev_live::BoxFuture<'static, Result<Providers, ProviderError>> {
        if let Some(providers) = self.0.provider_settings.clone() {
            return Box::pin(async move { Ok(providers) });
        }
        let info = |id: &str, signed_in: bool| ProviderInfo {
            id: id.into(),
            name: id.into(),
            auth_configured: signed_in,
            ..ProviderInfo::default()
        };
        let providers = Providers {
            snapshot: Snapshot {
                providers: vec![info("codex", true), info("claude", false)],
                ..Snapshot::default()
            },
            local: true,
        };
        Box::pin(async move { Ok(providers) })
    }

    fn create_session(
        &self,
        machine: Arc<str>,
        _route: Option<ev_live::DirectoryRoute>,
        create: Create,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            while ledger.hold.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let id = create.id.clone();
            ledger
                .created
                .lock()
                .expect("created")
                .push((machine.to_string(), create));
            match ledger.answers.lock().expect("answers").pop_front() {
                Some(error) => Err(error),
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

/// A window on Home whose pickers rest on the server's defaults.
fn rig() -> (Rig, Arc<Ledger>) {
    rig_with(Ledger::default())
}

fn rig_with(ledger: Ledger) -> (Rig, Arc<Ledger>) {
    let ledger = Arc::new(ledger);
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(&ledger))));
    setup.restored.sidebar_open = true;
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    (rig, ledger)
}

fn created(ledger: &Ledger) -> Vec<(String, Create)> {
    ledger.created.lock().expect("created").clone()
}

fn first_message(rig: &mut Rig, ledger: &Ledger) -> String {
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let sent = ledger.sent.lock().expect("sent").clone();
    match &sent[0].1 {
        Command::PlanQueue {
            text,
            expected_planning: false,
            ..
        } => text.clone(),
        other => panic!("not a message: {other:?}"),
    }
}

#[test]
fn the_pickers_rest_on_the_servers_defaults_and_start_sends_the_picks() {
    let (mut rig, ledger) = rig();
    rig.type_text("fix the build");
    // the resting labels are the server's
    assert!(rig.center_of("gpt-a").is_some(), "the default model");
    assert!(rig.center_of("high").is_some(), "the default effort");
    // a provider that is not signed in is listed with why, and not taken
    rig.click_label("gpt-a");
    assert!(rig.center_of("Not signed in").is_some(), "the reason shows");
    rig.click_label("opus");
    assert!(
        rig.center_of("gpt-a").is_some(),
        "a model that cannot run is not picked"
    );
    rig.click_label("gpt-b");
    assert!(rig.center_of("gpt-b").is_some(), "the model picked shows");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!((&*create.provider, &*create.model), ("codex", "gpt-b"));
    assert_eq!(create.effort, "", "an effort not picked is the server's");
}

#[test]
fn home_efforts_follow_the_default_provider_when_models_share_a_name() {
    let (mut rig, ledger) = rig_with(Ledger {
        shared_default_model: true,
        ..Ledger::default()
    });
    rig.click_label("high");
    assert!(rig.center_of("minimal").is_none(), "a chat-only effort");
    rig.click_label("medium");
    rig.type_text("fix the build");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!(
        (&*create.provider, &*create.model, &*create.effort),
        ("", "", "medium")
    );
}

#[test]
fn homes_picks_come_back_on_the_next_launch_for_the_same_machine() {
    let picks = {
        let (mut rig, _ledger) = rig();
        rig.click_label("gpt-a");
        rig.click_label("gpt-b");
        rig.desk()
            .home_picks()
            .cloned()
            .expect("the picks are kept")
    };
    assert_eq!(picks.model, "gpt-b");
    // the next launch reads them from the records
    let ledger = Arc::new(Ledger::default());
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(&ledger))));
    setup.restored.home = Some(picks.clone());
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    assert!(
        rig.center_of("gpt-b").is_some(),
        "the model picked last time"
    );
    rig.type_text("fix the build");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!(create.model, "gpt-b");

    // picks made on another machine are that machine's
    let ledger = Arc::new(Ledger::default());
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(&ledger))));
    setup.restored.home = Some(ev_desk::record::workbench::HomePicks {
        machine: "elsewhere".into(),
        ..picks.clone()
    });
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    assert!(rig.center_of("gpt-a").is_some(), "the server's default");

    // a model the machine no longer lists is dropped when its list comes
    let ledger = Arc::new(Ledger::default());
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(&ledger))));
    let machine = picks.machine.clone();
    setup.restored.home = Some(ev_desk::record::workbench::HomePicks {
        machine,
        model: "gpt-gone".into(),
        effort: "high".into(),
        ..picks
    });
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    assert!(rig.center_of("gpt-gone").is_none(), "a stale pick");
    rig.type_text("fix the build");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!((&*create.model, &*create.effort), ("", ""));
}

#[test]
fn start_uses_defaults_while_restored_picks_wait_for_the_models() {
    let picks = {
        let (mut rig, _ledger) = rig();
        rig.click_label("gpt-a");
        rig.click_label("gpt-b");
        rig.desk()
            .home_picks()
            .cloned()
            .expect("the picks are kept")
    };
    let ledger = Arc::new(Ledger::default());
    ledger.hold_models.store(true, Ordering::SeqCst);
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(&ledger))));
    setup.restored.home = Some(picks);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    for _ in 0..20 {
        rig.pump();
    }
    // Home shows what Start would send: the server's default model
    rig.until_shown("gpt-a");
    assert!(!rig.desk().start_lists_in(), "the models are held");
    assert!(rig.center_of("gpt-b").is_none(), "not the unchecked pick");
    rig.type_text("fix the build");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!(
        (&*create.model, &*create.effort),
        ("", ""),
        "an unchecked model is not sent"
    );
}

#[test]
fn a_restored_model_shows_once_the_models_confirm_it() {
    let picks = {
        let (mut rig, _ledger) = rig();
        rig.click_label("gpt-a");
        rig.click_label("gpt-b");
        rig.desk()
            .home_picks()
            .cloned()
            .expect("the picks are kept")
    };
    let ledger = Arc::new(Ledger::default());
    ledger.hold_models.store(true, Ordering::SeqCst);
    let mut setup = Setup::new(Arc::new(Server(Arc::clone(&ledger))));
    setup.restored.home = Some(picks);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    // the default while checking
    rig.until_shown("gpt-a");
    ledger.hold_models.store(false, Ordering::SeqCst);
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    assert!(rig.center_of("gpt-b").is_some(), "the confirmed pick");
    rig.type_text("fix the build");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!(&*create.model, "gpt-b");
}

#[test]
fn after_a_pick_and_on_cmd_l_the_keyboard_is_in_homes_message_box() {
    let (mut rig, _ledger) = rig();
    rig.type_text("fix");
    rig.click_label("gpt-a");
    rig.click_label("gpt-b");
    // before, the menu kept the keyboard and these words went nowhere
    rig.type_text(" it");
    assert_eq!(rig.desk().start_message(), Some("fix it"));
    // a menu that is open has the keyboard; Cmd-L takes it to the box
    rig.click_label("gpt-b");
    rig.cmd('l', ev_host::code::L);
    rig.type_text(" now");
    assert_eq!(rig.desk().start_message(), Some("fix it now"));
}

#[test]
fn a_reason_a_provider_cannot_run_is_said_once_above_its_models() {
    const WHY: &str = "connection claude has no API key; save one in the viewer's \
                       settings or with PUT /v1/providers/claude/credentials, or set \
                       CLAUDE_KEY in the server's environment";
    let ledger = Ledger {
        provider_settings: Some(Providers {
            snapshot: Snapshot {
                providers: vec![
                    ProviderInfo {
                        id: "codex".into(),
                        name: "codex".into(),
                        auth_configured: true,
                        ..ProviderInfo::default()
                    },
                    ProviderInfo {
                        id: "claude".into(),
                        name: "claude".into(),
                        problem: WHY.into(),
                        ..ProviderInfo::default()
                    },
                ],
                ..Snapshot::default()
            },
            local: true,
        }),
        ..Ledger::default()
    };
    let (mut rig, _ledger) = rig_with(ledger);
    rig.settle("the reasons arrived", |desk| desk.start_lists_in());
    rig.click_label("gpt-a");
    // the server's words name routes and variables; the menu's do not
    let says = "No API key. Add one in Settings.";
    rig.until_shown(says);
    assert!(rig.center_of("save one in the viewer").is_none());
    let (x, y, w, h) = rig.rect_of(says).expect("the reason");
    assert!(x + w < Rig::window_size().0, "inside the window: {x} + {w}");
    // under the provider's name, above its models, in the way of neither
    let (_, model, ..) = rig.rect_of("opus").expect("the model");
    let (_, name, _, tall) = rig.rect_of("Claude").expect("the provider");
    assert!(name + tall <= y && y + h <= model, "{name} {y} {model}");
}

#[test]
fn an_unconfirmed_claude_login_is_said_on_one_line() {
    let ledger = Ledger {
        provider_settings: Some(Providers {
            snapshot: Snapshot {
                providers: vec![ProviderInfo {
                    id: "claude".into(),
                    name: "claude".into(),
                    problem: "use claude auth status to check the external CLI login".into(),
                    ..ProviderInfo::default()
                }],
                ..Snapshot::default()
            },
            local: true,
        }),
        ..Ledger::default()
    };
    let (mut rig, _ledger) = rig_with(ledger);
    rig.settle("the reasons arrived", |desk| desk.start_lists_in());
    rig.click_label("gpt-a");
    let says = "Login not confirmed. Run claude auth status.";
    rig.until_shown(says);
    let (.., tall) = rig.rect_of(says).expect("the reason");
    let line = ev_desk::theme::SMALL_LINE;
    assert!(tall <= line + 0.5, "{tall} is more than one line of {line}");
}

#[test]
fn defaults_show_the_inherited_models_efforts_and_saved_selection() {
    let snapshot = serde_json::from_value(serde_json::json!({
        "revision":"fixture",
        "can_manage":true,
        "can_set_defaults":true,
        "config":{
            "connections":[{"id":"codex","name":"Codex","adapter":"codex","models":[]}],
            "defaults":{"work":{"connection":"codex","model":"","effort":"max"}}
        },
        "providers":[{
            "id":"codex","name":"Codex","adapter":"codex","capabilities":["session"],
            "models":[],"default_model":"gpt-6.1-terra",
            "model_efforts":{"gpt-6.1-terra":["low","medium","high","xhigh","max"]}
        }]
    }))
    .unwrap();
    let (mut rig, _) = rig_with(Ledger {
        provider_settings: Some(Providers {
            snapshot,
            local: true,
        }),
        ..Ledger::default()
    });
    rig.cmd(',', ev_host::code::COMMA);
    let before = rig.desk().settings_consumed();
    rig.click_label("Defaults");
    rig.settle("the provider settings arrived", |d| {
        d.settings_consumed() > before
    });
    assert!(rig.center_of("Use default").is_some());
    assert!(rig.center_of("xhigh").is_some());
    assert!(rig.center_of("minimal").is_none());
    let wide = rig.rect_of("max").expect("the saved effort");
    let default = rig.rect_of("Default").expect("the first effort");
    assert!((wide.1 - default.1).abs() < 0.5, "one row when it fits");

    rig.desk().set_sidebar_open(true);
    rig.resize(867.0, Rig::window_size().1);
    let default = rig.rect_of("Default").expect("the first effort");
    let high = rig.rect_of("high").expect("the second row");
    let max = rig.rect_of("max").expect("the saved effort");
    let field = rig.rect_of("Use default").expect("the model field");
    assert!(
        high.1 >= default.1 + default.3,
        "the second row starts below the first"
    );
    assert!((high.0 - default.0).abs() < 0.5, "both rows align");
    assert!(
        (max.1 - high.1).abs() < 0.5,
        "max is with the higher efforts"
    );
    assert!((max.2 - wide.2).abs() < 0.5 && max.0 + max.2 <= field.0 + field.2);
    rig.click_label("max");
    assert!(!rig.desk().providers_dirty(), "the saved selection is max");
    rig.click_label("xhigh");
    assert!(rig.desk().providers_dirty());
    rig.click_label("max");
    assert!(
        !rig.desk().providers_dirty(),
        "max stays clickable when wrapped"
    );

    rig.desk().set_sidebar_width(480.0);
    rig.resize(640.0, 1000.0);
    let field = rig.rect_of("Use default").expect("the model field");
    let choices = ["Default", "low", "medium", "high", "xhigh", "max"].map(|name| {
        rig.rect_of(name)
            .unwrap_or_else(|| panic!("missing {name}"))
    });
    for pair in choices.windows(2) {
        assert!(pair[1].1 >= pair[0].1 + pair[0].3, "each chip has a row");
        assert!((pair[1].0 - pair[0].0).abs() < 0.5, "the chips align");
    }
    let max = choices[5];
    assert!((max.2 - wide.2).abs() < 0.5 && max.0 + max.2 <= field.0 + field.2);
    rig.click_label("low");
    assert!(rig.desk().providers_dirty());
    rig.click_label("max");
    assert!(!rig.desk().providers_dirty());
}

#[test]
fn nothing_picked_leaves_every_setting_to_the_server() {
    let (mut rig, ledger) = rig();
    rig.type_text("hello");
    rig.enter(false);
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let (_, create) = created(&ledger).remove(0);
    assert_eq!(
        (&*create.provider, &*create.model, &*create.effort),
        ("", "", ""),
        "empty takes the server's defaults"
    );
}

#[test]
fn words_typed_while_the_server_prepares_are_not_part_of_the_first_message() {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("fix the build");
    rig.enter(false);
    assert_eq!(rig.desk().start_page(), Some("starting"));
    rig.pump();
    assert!(
        rig.center_of("Starting a General session on alpha\u{2026}")
            .is_some(),
        "the page says where it is being made"
    );
    assert!(rig.center_of("Starting\u{2026}").is_some(), "Start waits");
    // Enter again sends nothing while it waits; the box takes more words
    rig.enter(false);
    rig.type_text(" and run the tests");
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    assert_eq!(created(&ledger).len(), 1, "one request");
    assert_eq!(first_message(&mut rig, &ledger), "fix the build");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text().trim(),
        "and run the tests"
    );
}

#[test]
fn a_refusal_keeps_the_words_and_the_chips_and_says_what_failed() {
    let (mut rig, ledger) = rig();
    ledger
        .answers
        .lock()
        .expect("answers")
        .push_back(RequestError::new("the disk is full"));
    rig.type_text("@dir:/srv/app");
    rig.enter(false);
    rig.type_text("look around");
    rig.enter(false);
    rig.settle("the refusal is the page's state", |desk| {
        desk.start_failure().is_some()
    });
    rig.pump();
    let words = "Could not start the session: the disk is full";
    assert!(rig.center_of(words).is_some(), "one line says what failed");
    assert_eq!(rig.desk().start_mentions(), ["/srv/app"], "the chip stays");
    // one button: Start reads Retry until something changes
    assert!(rig.center_of("Start").is_none(), "no second button");
    rig.type_text("!");
    rig.pump();
    assert!(
        rig.center_of("Start").is_some(),
        "an edit makes it Start again"
    );
    rig.key(
        ev_host::Key::Backspace,
        ev_host::Modifiers::NONE,
        ev_host::code::BACKSPACE,
    );
    // the same session asked again keeps its id
    rig.click_label("Start");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let made = created(&ledger);
    assert_eq!(made.len(), 2);
    assert_eq!(made[0].1.id, made[1].1.id, "the same session, asked again");
    assert_eq!(made[1].1.cwd, "/srv/app");
    assert_eq!(first_message(&mut rig, &ledger), "look around");
}

#[test]
fn a_lost_answer_is_not_a_refusal_and_retry_opens_one_session() {
    let (mut rig, ledger) = rig();
    ledger
        .answers
        .lock()
        .expect("answers")
        .push_back(RequestError::Uncertain("the connection closed".into()));
    rig.type_text("hello");
    rig.enter(false);
    rig.settle("the failure is the page's state", |desk| {
        desk.start_failure().is_some()
    });
    let failure = rig.desk().start_failure().expect("a failure").to_owned();
    assert!(
        failure.starts_with(ev_desk::start_words::LOST),
        "not a refusal: {failure}"
    );
    assert!(!failure.contains("Could not start"), "{failure}");
    rig.pump();
    rig.click_label("Retry");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let made = created(&ledger);
    assert_eq!(made.len(), 2, "asked twice");
    assert_eq!(made[0].1.id, made[1].1.id, "under one id: one session");
    assert_eq!(rig.desk().tabs().len(), 1, "one tab");
}

#[test]
fn a_narrow_window_puts_start_on_a_row_of_its_own_before_cutting_anything() {
    let (mut rig, _ledger) = rig();
    let start = rig.rect_of("Start").expect("Start");
    let effort = rig.rect_of("high").expect("the effort picker");
    assert!(
        (start.1 - effort.1).abs() < 8.0,
        "one row at the default width: {start:?} {effort:?}"
    );
    rig.send(Event::Resized {
        size: (640.0, 800.0),
        scale: 2.0,
    });
    rig.pump();
    rig.nudge();
    let start = rig.rect_of("Start").expect("Start");
    let effort = rig.rect_of("high").expect("the effort picker");
    assert!(
        start.1 + start.3 >= effort.1,
        "Start is not above the pickers"
    );
    // in the card the chips are above the box, the controls under it
    let line = rig.rect_of("Change machine").expect("the machine chip");
    let field = rig.rect_of("New session message").expect("the box");
    assert!(
        line.1 + line.3 <= field.1 && effort.1 >= field.1 + field.3,
        "the line above the box, the controls under it: {line:?} {field:?} {effort:?}"
    );
}

#[test]
fn escape_closes_the_model_menu_before_home() {
    use ev_host::{Key, Modifiers, code};
    let (mut rig, _) = rig();
    rig.click_label("gpt-a");
    rig.cmd('n', code::N);
    assert!(rig.center_of("gpt-b").is_some());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("gpt-b").is_none());
    assert!(rig.center_of("New session message").is_some());
}
