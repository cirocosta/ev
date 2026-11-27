//! Carries out the slash command the reader took from the chips of the
//! message box (`docs/ev-view/commands.md`, "Slash commands"): the
//! window's side of `slash`, which only decides what the box offers.
//!
//! A command that acts for the controller of the session asks first when
//! another client has it: the first Enter arms it and says so, and the
//! second takes control and runs it. A command that sends a request keeps
//! its text in the box until the server accepts it (the composer follows
//! the request through `Requests::fate`); a local one clears the box at
//! once. A command this viewer cannot perform yet says `... is not built
//! yet` where the old viewer's notices show, and keeps the box as it was
//! when the old one does.

use ev_live::{Command as Cmd, GoalCommand, SessionKey};

use crate::app::Desk;
use crate::chrome::composer;
use crate::keys::Action;
use crate::panes::Resource;
use crate::slash::Command;

/// What a command asks of the window once the composer is done with it.
enum Then {
    Nothing,
    Run(Action),
    ShowFiles,
    Archive(SessionKey),
}

/// The goal change a `/goal` choice means.
fn goal_change(value: &str) -> GoalCommand {
    match value.trim() {
        "pause" => GoalCommand::Pause,
        "resume" => GoalCommand::Resume,
        "clear" => GoalCommand::Clear,
        other => match other.strip_prefix("edit ") {
            Some(objective) => GoalCommand::Edit {
                objective: objective.trim().to_owned(),
                budget: 0,
            },
            None => GoalCommand::set(other, 0),
        },
    }
}

/// What `/plan` says to a word it does not know (`144c5067:crates/ev-view/src/session/composing.rs:722`).
const USAGE: &str = "Use /plan, /plan on, /plan off, or /plan implement";

/// What a switch of Plan mode says once the server accepts it
/// (`144c5067:crates/ev-view/src/session/composing.rs:733`).
const PLAN_ON: &str = "Plan mode is on. Send a prompt to create or revise the draft; \
                       entering mode does not create a file.";
const PLAN_OFF: &str = "Plan mode is off.";

/// Asks the server to turn Plan mode on or off. The rules the server
/// checks are checked first, in its words, so that the reader hears
/// them without a round trip; a refusal of the server's own is shown
/// all the same (`144c5067:crates/ev-view/src/session/composing.rs:723`).
fn change_planning(
    composer: &mut composer::Composer,
    hub: &ev_live::Hub,
    key: &ev_live::SessionKey,
    busy: Option<&str>,
    saving: bool,
    enabled: bool,
) {
    if let Some(why) = busy {
        composer.say(why);
    } else if composer.sending() || saving {
        composer.say("Wait for pending saves and messages before changing Plan mode");
    } else {
        composer.claim_if_needed(hub, key);
        let id = hub.request(key, Cmd::Planning { enabled });
        composer.slash_request_saying(
            id,
            "change Plan mode",
            if enabled { PLAN_ON } else { PLAN_OFF },
        );
    }
}

/// What a command that cannot run yet is called in its notice.
fn unbuilt(command: Command) -> Option<&'static str> {
    Some(match command {
        Command::New => "Starting a session in this directory",
        Command::Fold | Command::Unfold => "Folding every turn",

        Command::Fork => "The fork composer",
        Command::Compact => "Compacting a conversation",
        Command::Stop
        | Command::Model
        | Command::Effort
        | Command::Goal
        | Command::Plan
        | Command::Voice
        | Command::Help
        | Command::Files
        | Command::Archive
        | Command::Changes
        | Command::Timeline
        | Command::Rename
        | Command::Draw
        | Command::Search => return None,
    })
}

/// What a control-taking command asks to do, for the notice.
fn what(command: Command) -> &'static str {
    match command {
        Command::Goal => "change the goal",
        Command::Plan => "change Plan mode",
        Command::Voice => "start voice",
        Command::Compact => "compact earlier messages",
        _ => "stop the turn",
    }
}

impl Desk {
    /// Runs `command` (with `value`, the choice that came with its chip)
    /// for the open session.
    #[allow(clippy::too_many_lines)] // one arm for every command
    pub(crate) fn run_slash_at(&mut self, tab_index: usize, command: Command, value: Option<&str>) {
        if command == Command::Voice {
            self.slash_voice(tab_index, value);
            return;
        }
        if command == Command::Fork {
            if let Some(tab) = self.tabs.get_mut(tab_index) {
                tab.data.composer.set_box("/fork");
            }
            return;
        }
        if command == Command::Draw {
            if !self.begin_canvas(tab_index)
                && let Some(tab) = self.tabs.get_mut(tab_index)
                && tab.data.composer.field.text().is_empty()
            {
                tab.data.composer.set_box(command.name());
            }
            return;
        }
        if command == Command::Rename {
            if let Some(tab) = self.tabs.get(tab_index) {
                let key = tab.key.clone();
                let opened = self
                    .resource_origin(Resource::Session(tab.serial))
                    .is_some_and(|origin| self.begin_rename(origin, &key, value));
                if !opened
                    && let Some(tab) = self.tabs.get_mut(tab_index)
                    && tab.data.composer.field.text().is_empty()
                {
                    let command = command.name();
                    let again =
                        value.map_or_else(|| command.to_owned(), |v| format!("{command} {v}"));
                    tab.data.composer.set_box(&again);
                }
            }
            return;
        }
        let send_key = self.keys.key_of("composer.send");
        let saving = self.file_tabs().any_saving();
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let hub = self.wiring.hub();
        let key = tab.key.clone();
        let (running, busy) = {
            let snap = tab.data.facts();
            (snap.running, snap.facts.planning_busy)
        };
        let composer = &mut tab.data.composer;
        // handing a plan over checks the reader's own work before it asks
        // for control, and asks in its own words
        if command == Command::Plan
            && value.is_some_and(|v| matches!(v.trim(), "implement" | "implement goal"))
        {
            self.implement_plan_at(tab_index, false);
            self.again = true;
            return;
        }
        // another client's control: the first Enter arms, the second runs
        if command.needs_control()
            && let Some(client) = composer.other_controller().map(str::to_owned)
            && !composer.armed_for(command, value)
        {
            let again = match value {
                Some(value) => format!("{} {value}", command.name()),
                None => command.name().to_owned(),
            };
            composer.set_box(&again);
            let hint = send_key.map_or_else(
                || "Press Enter again".to_owned(),
                |k| format!("Press {k} again"),
            );
            composer.say(format!(
                "{} has control. {hint} to take control and {}.",
                capitalized(composer::who(&client)),
                what(command),
            ));
            self.again = true;
            return;
        }
        // a local command consumes the slash text at once; a request
        // keeps it until the server accepts
        if command.keeps_text() {
            composer.dismiss();
        } else {
            composer.clear_box();
        }
        let mut then = Then::Nothing;
        if let Some(what) = unbuilt(command) {
            composer.say(format!("{what} is not built yet"));
        } else {
            match (command, value) {
                (Command::Stop, _) if !running => composer.say("No turn is running"),
                (Command::Stop, _) => {
                    composer.claim_if_needed(hub, &key);
                    let id = hub.request(
                        &key,
                        Cmd::Interrupt {
                            turn: String::new(),
                        },
                    );
                    composer.slash_request(id, "stop the turn");
                }
                (Command::Goal, Some(value)) => {
                    composer.claim_if_needed(hub, &key);
                    let id = hub.request(&key, Cmd::Goal(goal_change(value)));
                    composer.slash_request(id, "change the goal");
                }
                (Command::Plan, value) => match value.map(str::trim) {
                    None | Some("" | "on") => {
                        change_planning(composer, hub, &key, busy, saving, true);
                    }
                    Some("off") => {
                        change_planning(composer, hub, &key, busy, saving, false);
                    }
                    Some(_) => composer.say(USAGE),
                },
                (Command::Search, _) => then = Then::Run(Action::Search),
                (Command::Files, _) => then = Then::ShowFiles,
                (Command::Archive, _) => then = Then::Archive(key.clone()),
                (Command::Changes, _) => then = Then::Run(Action::ToggleChanges),
                (Command::Timeline, _) => then = Then::Run(Action::ToggleTimeline),
                // `Choose` and `Help` never reach here: the box handles them
                _ => {}
            }
        }
        self.again = true;
        match then {
            Then::Nothing => {}
            Then::Run(action) => {
                if let Some(tab) = self.tabs.get(tab_index)
                    && let Some(origin) = self
                        .panes
                        .placement(crate::panes::Resource::Session(tab.serial))
                {
                    let key = tab.key.clone();
                    match action {
                        Action::Search => self.start_search_at(tab_index),
                        Action::ToggleChanges => self.open_view_in(origin, &key, 2),
                        Action::ToggleTimeline => self.open_view_in(origin, &key, 3),
                        _ => {}
                    }
                }
            }
            Then::ShowFiles => {
                if let Some(tab) = self.tabs.get(tab_index)
                    && let Some(origin) = self
                        .panes
                        .placement(crate::panes::Resource::Session(tab.serial))
                {
                    let key = tab.key.clone();
                    self.open_view_in(origin, &key, 0);
                }
            }
            Then::Archive(key) => self.archive(&key),
        }
    }
}

/// `text` with its first letter in capitals.
pub(crate) fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
