//! The panel under the menu bar item, drawn offscreen: what it does, and
//! pictures of it over a page of some other application, since the window
//! around the card is clear.
use super::offscreen::Window;
use crate::app::Setup;
use crate::keys::Action;
use crate::panel::Act;
use crate::staged_feed::Journal;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Pointer, PointerKind};
use ev_live::{Batch, BoxFuture, DirectoryUpdate, RequestError, SessionKey, Signal, Source};
use serde_json::json;
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

const ASK: &str = "we just merged some prs, please take a look at the recent commits and see \
if you find opportunities to make our rust code better";
const REPLY: &str = "Absolutely. I'll concentrate on the newly landed changes, looking for \
concrete correctness and latency improvements rather than speculative refactors.";
const LONG: &str = "Two fresh issues caught my attention in the merge card:\n\n\
1. A refresh can change the selected merge method without closing the confirmation.\n\
2. A lost write can be retried against a replacement server.\n\n\
I tested the first against `act.rs`:\n\n```sh\ncargo test -p ev-desk pull_requests\n```\n\n\
Both have a failing test now. The fix for the first is small; the second needs the write's id \
to be asked about and never sent again.";

#[derive(Clone, Copy, PartialEq)]
enum Talk {
    Nothing,
    Short,
    Working,
    Long,
    /// The server has no assistant.
    Without,
    /// The conversation went on in a second session.
    Later,
}

struct Fixture(Talk, Option<Arc<tokio::sync::Notify>>);

impl Fixture {
    fn new(talk: Talk) -> Self {
        Self(talk, None)
    }
}

fn journal(talk: Talk) -> Journal {
    let mut log = Journal::new(json!({"incarnation": "life"}));
    let ends = json!({"id": "t1", "status": "done"});
    if !matches!(talk, Talk::Nothing | Talk::Later) {
        log.push(1, "turn.start", json!({"id": "t1"})).push(
            2,
            "message",
            json!({"role": "user", "text": ASK}),
        );
    }
    match talk {
        Talk::Nothing | Talk::Without | Talk::Later => {}
        Talk::Working => {
            log.push(3, "message", json!({"role": "assistant", "phase": "commentary",
                "text": "I'll read the recent commits.", "tool_calls": [
                    {"id": "log", "name": "shell", "arguments": {"command": "git log --oneline -20"}}]}));
        }
        Talk::Short | Talk::Long => {
            log.push(
                3,
                "message",
                json!({"role": "assistant", "phase": "final_answer", "text": REPLY}),
            )
            .push(4, "turn.end", ends);
        }
    }
    if talk == Talk::Long {
        log.push(5, "turn.start", json!({"id": "t2"}))
            .push(
                6,
                "message",
                json!({"role": "user", "text": "ok, what did you find?"}),
            )
            .push(
                7,
                "message",
                json!({"role": "assistant", "phase": "final_answer", "text": LONG}),
            )
            .push(8, "turn.end", json!({"id": "t2", "status": "done"}));
    }
    log
}

impl Source for Fixture {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let mut journal = journal(self.0);
        let advance = self.1.clone();
        let initial = journal.text();
        let live = json!({"seq": 0, "time": "2026-10-18T12:00:00Z", "type": "live",
            "live": {"status": {"activity": ""}, "controller": "", "text": ""}})
        .to_string();
        Box::pin(async move {
            let events = initial.lines().chain([&*live]);
            let events =
                events.map(|line| Signal::Event(serde_json::from_str(line).expect("event")));
            let origin = Signal::FollowOrigin(Arc::new(ev_live::DirectoryRoute::staged().0));
            let first = [Signal::Connected, origin, Signal::Lineage("fixture".into())];
            let _ = out
                .send(Batch::now(first.into_iter().chain(events).collect()))
                .await;
            if let Some(advance) = advance {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = advance.notified() => {}
                }
                // Long enough to require a catch-up worker, ending in a
                // much shorter last exchange than the initial conversation.
                for n in 3..503 {
                    journal.turn(n, (n + 10, n + 11), "Hi", "Hello", json!({"status":"done"}));
                }
                let text = journal.text();
                let events = text
                    .lines()
                    .skip(initial.lines().count())
                    .map(|line| Signal::Event(serde_json::from_str(line).expect("event")));
                let _ = out.send(Batch::now(events.collect())).await;
            }
            cancel.cancelled().await;
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let chapter = |id: &str, earlier: Option<&str>, status| ev_live::Summary {
            key: SessionKey::new("local", id),
            title: "Assistant".into(),
            status,
            updated_ms: 1,
            parent: None,
            depth: 0,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
            extra: Some(Arc::new(ev_live::Extra {
                assistant: true,
                earlier: earlier.map(Into::into),
                ..ev_live::Extra::default()
            })),
        };
        let sessions = if self.0 == Talk::Later {
            vec![
                chapter("assistant", None, ev_live::SessionStatus::Closed),
                chapter("later", Some("assistant"), ev_live::SessionStatus::Idle),
            ]
        } else {
            vec![chapter("assistant", None, ev_live::SessionStatus::Idle)]
        };
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "local".into(),
                    sessions,
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn has_assistant(&self, _: Arc<str>) -> BoxFuture<'static, Result<bool, RequestError>> {
        let has = self.0 != Talk::Without;
        Box::pin(async move { Ok(has) })
    }

    fn assistant(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        Box::pin(async move {
            Ok(ev_live::CreatedSession {
                key: SessionKey::new(&machine, "assistant"),
                incarnation: Some("life".into()),
            })
        })
    }
}

fn settle(window: &mut Window) {
    for _ in 0..40 {
        window.draw();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The window over a page with stripes, as the screen shows it.
fn save(window: &mut Window, output: &Path, name: &str, dark: bool) {
    let mut pixels = window.pixels();
    let page = if dark {
        [40_u8, 36, 34]
    } else {
        [236, 242, 246]
    };
    for (at, pixel) in pixels.bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let row = at / pixels.width as usize;
        let clear = u16::from(255 - pixel[3]);
        for (to, under) in pixel.iter_mut().zip(page) {
            let under = if (row / 40).is_multiple_of(2) {
                under
            } else {
                under.saturating_sub(14)
            };
            // the renderer's colors are already multiplied by their alpha
            *to = to.saturating_add(u8::try_from(u16::from(under) * clear / 255).unwrap());
        }
        pixel[3] = 255;
    }
    crate::window::write_png(&output.join(format!("{name}.png")), &pixels).expect("PNG");
}

fn open(talk: Talk, dark: bool) -> Window {
    open_under(talk, dark, crate::panel::SIZE.1)
}

/// The panel in a window of height `height`: a low screen cuts it.
fn open_under(talk: Talk, dark: bool, height: f32) -> Window {
    let mut setup = Setup::new(Arc::new(Fixture::new(talk)));
    setup.panel = true;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // whole points
    let (width, height) = (crate::panel::SIZE.0 as u16, height as u16);
    let mut window = Window::new(setup, width, height, dark);
    window.desk().panel_shown(true);
    settle(&mut window);
    window
}

fn key(window: &mut Window, key: Key) {
    window.send(Event::Key(KeyEvent::new(KeyState::Down, key)));
    window.draw();
}

fn press(window: &mut Window, x: f32, y: f32) {
    let press = Pointer::new(PointerKind::Down, (x, y)).with_button(Button::Left);
    window.send(Event::Pointer(press));
    window.draw();
}

/// Where the card ends.
fn card(window: &mut Window) -> f32 {
    let page = crate::pane_ops::pane_node(window.desk().panes.command());
    let geometry = window.script.handler().geometry();
    let page = geometry.get(page).expect("the conversation").rect();
    page.y + page.h
}

/// What the panel asked for, without how.
fn asked(window: &mut Window) -> Vec<String> {
    let own = SessionKey::new("local", "assistant");
    window
        .desk()
        .panel_acts()
        .iter()
        .map(|act| match act {
            Act::Hide => "hide".to_owned(),
            Act::Menu => "menu".to_owned(),
            Act::Seen(key, _) => format!("seen {}", key.id),
            Act::Main(Some(key), _) if *key == own => "main, here".to_owned(),
            Act::Main(Some(key), _) => format!("main, {}", key.id),
            Act::Main(None, _) => "main".to_owned(),
        })
        .collect()
}

#[test]
fn escape_hides_the_panel_and_leaves_the_turn_running() {
    let mut window = open(Talk::Working, false);
    window.desk().panel_acts();
    key(&mut window, Key::Escape);
    assert_eq!(asked(&mut window), ["hide"]);
}

#[test]
fn a_press_beside_the_card_is_a_click_elsewhere() {
    let mut window = open(Talk::Short, false);
    let end = card(&mut window);
    window.desk().panel_acts();
    press(&mut window, 200.0, end - 20.0);
    assert!(asked(&mut window).is_empty(), "the card stays");
    press(&mut window, 200.0, 20.0);
    assert!(asked(&mut window).is_empty(), "its header too");
    press(&mut window, 200.0, end + 100.0);
    assert_eq!(asked(&mut window), ["hide"]);
}

/// Nobody reads a hidden panel, and its conversation can go on in another
/// session.
#[test]
fn a_hidden_panel_has_seen_nothing() {
    let mut window = open(Talk::Short, false);
    assert_eq!(asked(&mut window), ["seen assistant"]);
    window.desk().panel_shown(false);
    let own = SessionKey::new("local", "assistant");
    let at = window.desk().tabs.find(&own).unwrap();
    window.desk().tabs.get_mut(at).unwrap().data.seen_at = None;
    settle(&mut window);
    assert_eq!(asked(&mut window), [""; 0]);
    let serial = window.desk().tabs.get(at).unwrap().serial;
    let page = crate::panes::Resource::Session(serial);
    assert!(!window.desk().resource_visible(page));
    window.desk().panel_shown(true);
    settle(&mut window);
    assert!(window.desk().resource_visible(page));
    assert_eq!(asked(&mut window), ["seen assistant"]);
}

/// The words that are not sent belong to the conversation: they go with the
/// reader, and are never in two boxes.
#[test]
fn unsent_words_are_in_one_window_at_a_time() {
    let own = SessionKey::new("local", "assistant");
    let mut panel = open(Talk::Short, false);
    let setup = Setup::new(Arc::new(Fixture::new(Talk::Short)));
    let mut main = Window::new(setup, 900, 700, false);
    settle(&mut main);
    let words = |window: &mut Window| {
        let desk = window.desk();
        match desk.tabs.find(&own) {
            Some(at) => (desk.tabs.get(at).unwrap().data.composer.field.text()).to_owned(),
            None => desk.restored.session_for_tab(&own).draft,
        }
    };
    let write = |window: &mut Window, text: &str| {
        let at = window.desk().tabs.find(&own).unwrap();
        let tab = window.desk().tabs.get_mut(at).unwrap();
        tab.data.composer.field.set_text(text);
    };
    write(&mut panel, "look at");
    // the main window has no tab of it, and keeps them as a closed tab's
    crate::panel::move_words(panel.desk(), main.desk(), &own);
    assert_eq!([words(&mut panel), words(&mut main)], ["", "look at"]);
    main.desk().open_session(&own);
    settle(&mut main);
    assert_eq!(words(&mut main), "look at");
    crate::panel::move_words(main.desk(), panel.desk(), &own);
    assert_eq!([words(&mut panel), words(&mut main)], ["look at", ""]);
    // a box in use there keeps its own, and nothing is lost
    write(&mut main, "another");
    crate::panel::move_words(panel.desk(), main.desk(), &own);
    assert_eq!(
        [words(&mut panel), words(&mut main)],
        ["look at", "another"]
    );
}

/// The main window, with `text` in the box of the panel's session.
fn main_with(text: &str) -> Window {
    let setup = Setup::new(Arc::new(Fixture::new(Talk::Short)));
    let mut main = Window::new(setup, 900, 700, false);
    settle(&mut main);
    main.desk()
        .open_session(&SessionKey::new("local", "assistant"));
    settle(&mut main);
    composer(&mut main).field.set_text(text);
    main
}

fn composer(window: &mut Window) -> &mut crate::chrome::composer::Composer {
    let own = SessionKey::new("local", "assistant");
    let at = window.desk().tabs.find(&own).expect("its tab");
    &mut window.desk().tabs.get_mut(at).unwrap().data.composer
}

/// Does in `main` what the panel left to it.
fn hand_over(panel: &mut Window, main: &mut Window) {
    for act in panel.desk().panel_acts() {
        if let Act::Main(key, job) = act {
            main.desk().take_panel_job(key, job);
        }
    }
    settle(main);
}

/// The whole card takes a picture, its header too: there is one box.
#[test]
fn a_picture_dropped_on_the_card_is_in_its_box() {
    let dir = tempfile::tempdir().unwrap();
    let picture = dir.path().join("shot.png");
    let mut window = open(Talk::Short, false);
    crate::window::write_png(&picture, &window.pixels()).unwrap();
    let end = card(&mut window);
    for (at, y) in [20.0, 120.0, end - 20.0].into_iter().enumerate() {
        window.send(Event::FilesDropped {
            position: (200.0, y),
            paths: vec![picture.clone()],
        });
        settle(&mut window);
        let chips = composer(&mut window).attach.chips().len();
        assert_eq!(chips, at + 1, "dropped at {y}");
    }
}

/// Only the main window saves, and its box can hold a draft that keeps the
/// panel's words out.
#[test]
fn a_quit_saves_what_only_the_panel_holds() {
    use crate::persist::Persist;
    use crate::record::Records;
    let dir = tempfile::tempdir().unwrap();
    let own = SessionKey::new("local", "assistant");
    let mut panel = open(Talk::Short, false);
    let picture = dir.path().join("shot.png");
    crate::window::write_png(&picture, &panel.pixels()).unwrap();
    panel.send(Event::FilesDropped {
        position: (200.0, 120.0),
        paths: vec![picture],
    });
    settle(&mut panel);
    composer(&mut panel).field.set_text("from the panel");
    let mut main = main_with("a draft of its own");
    let (persist, _) = Persist::open(Records::new(dir.path())).unwrap();
    main.desk().persist = Some(persist);
    // asked at each step of the quit
    for _ in 0..2 {
        main.desk().remember_draft();
        crate::panel::save_for_quit(panel.desk(), main.desk());
    }
    main.desk().persist.as_ref().unwrap().flush().unwrap();
    main.desk().persist = None;
    let (_, restored) = Persist::open(Records::new(dir.path())).unwrap();
    let kept = restored.session(&own);
    assert!(kept.draft.contains("a draft of its own"), "{}", kept.draft);
    assert_eq!(kept.draft.matches("from the panel").count(), 1);
    assert_eq!(kept.attachments.len(), 1);
    assert_eq!(composer(&mut panel).field.text(), "from the panel");
}

/// After a relaunch the main window has the words in a file, and no tab.
#[test]
fn words_saved_before_a_relaunch_are_in_the_panel() {
    use crate::persist::Persist;
    use crate::record::Records;
    let dir = tempfile::tempdir().unwrap();
    let own = SessionKey::new("local", "assistant");
    let (persist, _) = Persist::open(Records::new(dir.path())).unwrap();
    persist.draft(&own, "from before");
    persist.flush().unwrap();
    drop(persist);
    let mut setup = Setup::new(Arc::new(Fixture::new(Talk::Short)));
    let (persist, restored) = Persist::open(Records::new(dir.path())).unwrap();
    (setup.persist, setup.restored) = (Some(persist), restored);
    let mut main = Window::new(setup, 900, 700, false);
    settle(&mut main);
    let mut panel = open(Talk::Short, false);
    crate::panel::move_words(main.desk(), panel.desk(), &own);
    assert_eq!(composer(&mut panel).field.text(), "from before");
    // back in the main window, and nowhere twice
    crate::panel::move_words(panel.desk(), main.desk(), &own);
    assert_eq!(composer(&mut panel).field.text(), "");
    assert_eq!(main.desk().restored.session(&own).draft, "from before");
}

/// A command given in the panel is not in the main window's box, which can
/// hold a draft of its own.
#[test]
fn a_command_of_the_panel_leaves_the_draft_in_the_main_window() {
    use crate::slash::Command;
    let mut panel = open(Talk::Short, false);
    let own = SessionKey::new("local", "assistant");
    let at = panel.desk().tabs.find(&own).unwrap();
    for command in [Command::Files, Command::Changes, Command::Timeline] {
        let mut main = main_with("a draft of its own");
        panel.desk().panel_acts();
        panel.desk().run_slash_at(at, command, None);
        hand_over(&mut panel, &mut main);
        let text = composer(&mut main).field.text();
        assert_eq!(text, "a draft of its own", "{command:?}");
        assert_eq!(main.desk().views().iter().count(), 1, "{command:?}");
    }
}

/// The fork's first message is what the panel says, or there is no fork.
#[test]
fn a_fork_of_the_panel_does_not_take_another_draft() {
    let mut panel = open(Talk::Short, false);
    let own = SessionKey::new("local", "assistant");
    let at = panel.desk().tabs.find(&own).unwrap();
    let mut main = main_with("a draft of its own");
    panel.desk().panel_acts();
    panel.desk().start_fork(at, "/fork do this", 0);
    hand_over(&mut panel, &mut main);
    let box_there = composer(&mut main);
    assert_eq!(box_there.field.text(), "a draft of its own");
    let said = box_there.notice().unwrap_or_default();
    assert!(said.contains("not sent"), "{said:?}");
}

/// A saved draft that is not read yet looks like an empty box.
#[test]
fn words_do_not_replace_a_draft_that_is_still_read() {
    let own = SessionKey::new("local", "assistant");
    let mut main = main_with("");
    composer(&mut main).draft_unavailable = true;
    let back = main.desk().give_words(&own, "from the panel".into());
    assert_eq!(back.as_deref(), Some("from the panel"));
    assert_eq!(composer(&mut main).field.text(), "");
}

/// A job waits for its session. If the reader goes elsewhere meanwhile, it
/// must not be done to what they look at then.
#[test]
fn a_job_is_dropped_when_its_session_left_the_screen() {
    let own = SessionKey::new("local", "assistant");
    let mut main = main_with("");
    main.desk().open_home();
    main.desk().panel_job = Some((Some(own), Box::new(|desk| desk.run(Action::ToggleChanges))));
    main.desk().run_panel_job();
    settle(&mut main);
    assert_eq!(main.desk().views().iter().count(), 0);
}

/// The words were left in a session that closed since: they are the
/// conversation's, and go on where it does.
#[test]
fn unsent_words_follow_the_conversation_to_its_next_session() {
    let (old, new) = (
        SessionKey::new("local", "assistant"),
        SessionKey::new("local", "later"),
    );
    let setup = Setup::new(Arc::new(Fixture::new(Talk::Later)));
    let mut main = Window::new(setup, 900, 700, false);
    settle(&mut main);
    assert_eq!(main.desk().own_assistant().as_ref(), Some(&new));
    assert!(main.desk().give_words(&old, "look at".into()).is_none());
    // the panel opens for the first time: it knows no sessions yet
    let mut setup = Setup::new(Arc::new(Fixture::new(Talk::Later)));
    setup.panel = true;
    let mut panel = Window::new(setup, 464, 694, false);
    crate::panel::move_words(main.desk(), panel.desk(), &new);
    assert_eq!(main.desk().restored.session_for_tab(&old).draft, "");
    let kept = panel.desk().restored.session_for_tab(&new).draft;
    assert_eq!(kept, "look at");
}

#[test]
fn the_card_is_as_high_as_the_last_exchange() {
    let (mut empty, mut short, mut long) = (
        open(Talk::Nothing, false),
        open(Talk::Short, false),
        open(Talk::Long, false),
    );
    let (empty, short, tall) = (card(&mut empty), card(&mut short), card(&mut long));
    assert!(empty < short && short < tall, "{empty} {short} {tall}");
    // the exchange before the last is out of view, not in the height
    assert!(tall < crate::panel::SIZE.1 - 100.0, "{tall}");
    // it comes back on screen at that height, not at the one it had
    long.desk().panel_shown(false);
    long.desk().panel_shown(true);
    settle(&mut long);
    assert!((card(&mut long) - tall).abs() < 1.0);
}

fn draw_until(window: &mut Window, mut ready: impl FnMut(&mut Window) -> bool) -> bool {
    wait_until(|| {
        window.draw();
        ready(window)
    })
}

fn wait_until(mut ready: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn reopening_waits_for_the_current_exchange_before_retaining_its_height() {
    use crate::feed::view::CatchGate;

    struct Held(CatchGate);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let placed = |w: &mut Window| {
        w.desk()
            .panel
            .as_ref()
            .is_some_and(crate::panel::Panel::is_placed)
    };
    let advance = Arc::new(tokio::sync::Notify::new());
    let mut setup = Setup::new(Arc::new(Fixture(Talk::Long, Some(Arc::clone(&advance)))));
    setup.panel = true;
    let mut window = Window::new(setup, 464, 694, false);
    window.desk().panel_shown(true);
    assert!(draw_until(&mut window, placed), "initial panel not placed");
    let tall = card(&mut window);
    let gate = window.desk().feed().expect("feed").catch_gate();
    gate.hold();
    let held = Held(gate);
    window.desk().panel_shown(false);
    window.draw();
    let slot = window.desk().feed().unwrap().slot().clone();
    advance.notify_one();
    let newest = 9 + 500 * 5;
    // Wait for the slot, not another UI frame which could adopt one
    // of the intermediate publications while the journal is replaying.
    assert!(
        wait_until(|| slot.load().seq == newest),
        "new journal did not publish"
    );
    window.desk().panel_shown(true);
    assert!(
        draw_until(&mut window, |w| w
            .desk()
            .feed()
            .is_some_and(|f| f.catching())),
        "no catch-up worker"
    );
    // Drive paint while the worker cannot supply its result. The old
    // layout is settled and Live, but it is not the new exchange.
    for _ in 0..20 {
        window.draw();
    }
    let still_provisional = !placed(&mut window);
    let shown_seq = window.desk().feed().unwrap().snapshot().seq;
    drop(held);
    assert_eq!(shown_seq, 9, "the gate must hold the old feed");
    assert!(
        still_provisional,
        "retained the height of a retired exchange"
    );
    assert!(
        draw_until(&mut window, |w| placed(w)
            && w.desk().feed().is_some_and(|f| f.snapshot().seq == newest)),
        "new exchange not placed"
    );
    let short = card(&mut window);
    assert!(short + 100.0 < tall, "old={tall} new={short}");
    window.desk().panel_shown(false);
    window.desk().panel_shown(true);
    assert!(draw_until(&mut window, placed));
    assert!((card(&mut window) - short).abs() < 1.0);
}

/// The composer is the last thing on the card: it stays on a low screen.
#[test]
fn a_low_screen_cuts_the_messages_and_not_the_composer() {
    let mut window = open_under(Talk::Long, false, 420.0);
    let end = card(&mut window);
    assert!((300.0..=420.0).contains(&end), "{end}");
}

/// The panel has no room for a view: what opens one opens it in the main
/// window, on the conversation the panel shows.
#[test]
fn what_needs_a_real_window_goes_to_the_main_one() {
    use crate::slash::Command;
    let mut window = open(Talk::Short, false);
    window.desk().panel_acts();
    let own = SessionKey::new("local", "assistant");
    let at = window.desk().tabs.find(&own).unwrap();
    let views = window.desk().views().iter().count();
    window
        .desk()
        .open_session(&SessionKey::new("local", "other"));
    assert_eq!(asked(&mut window), ["main, other"]);
    window.desk().run(Action::Settings);
    assert_eq!(asked(&mut window), ["main"]);
    window.desk().run(Action::CloseTab);
    assert_eq!(asked(&mut window), ["hide"]);
    window.desk().run(Action::Minimize);
    assert_eq!(asked(&mut window), ["hide"]);
    window.desk().open_file("src/lib.rs", 3);
    window.desk().open_transcript(&own, Some(1));
    window.desk().run(Action::ToggleChanges);
    window.desk().run(Action::Voice);
    window.desk().run(Action::EditDraft);
    window.desk().fork_message(at, 1);
    window.desk().open_draft_at(at);
    let start = crate::voice_ops::Act::Start;
    window.desk().voice_action(&own, start, None);
    assert_eq!(asked(&mut window), ["main, here"; 8]);
    let commands = [
        Command::Rename,
        Command::Draw,
        Command::Files,
        Command::Changes,
        Command::Timeline,
        Command::Voice,
    ];
    for command in commands {
        window.desk().run_slash_at(at, command, None);
        assert_eq!(asked(&mut window), ["main, here"], "{command:?}");
    }
    assert_eq!(window.desk().views().iter().count(), views);
    assert_eq!(window.desk().active_key(), Some(&own));
}

fn capture(ink: &str, dark: bool) {
    let output = std::env::var_os("EV_PANEL_CAPTURE").expect("capture directory");
    let output = Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    for (name, talk) in [
        ("empty", Talk::Nothing),
        ("short", Talk::Short),
        ("working", Talk::Working),
        ("long", Talk::Long),
        ("without", Talk::Without),
    ] {
        let mut window = open(talk, dark);
        save(&mut window, output, &format!("{name}-{ink}"), dark);
        if talk == Talk::Short {
            window.send(Event::Text(
                ev_host::TextEvent::Commit(
                    "a longer question that takes more than the one line the box starts with"
                        .into(),
                ),
                ev_host::Time::default(),
            ));
            settle(&mut window);
            save(&mut window, output, &format!("typed-{ink}"), dark);
        }
    }
}

#[test]
#[ignore = "offscreen appearance capture; EV_PANEL_CAPTURE names the output directory"]
fn panel_captures_light() {
    capture("light", false);
}

#[test]
#[ignore = "offscreen appearance capture; EV_PANEL_CAPTURE names the output directory"]
fn panel_captures_dark() {
    capture("dark", true);
}
