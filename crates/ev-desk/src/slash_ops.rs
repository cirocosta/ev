//! Carries out the slash command the reader took from the chips of the
//! message box (`docs/desk.md`, "Slash commands"): the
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
use crate::chrome::composer::{self, Aim};
use crate::panes::Resource;
use crate::slash::Command;

// the places of a session's views in its menu
const FILES: usize = 0;
const CHANGES: usize = 2;
const TIMELINE: usize = 3;

/// What a command asks of the window once the composer is done with it.
enum Then {
    Nothing,
    Search,
    /// Opens the view of the session at this place of its menu.
    View(usize),
    Archive(SessionKey),
}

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
) -> bool {
    if let Some(why) = busy {
        composer.say(why);
    } else if composer.sending() || composer.planning_request_waiting() || saving {
        composer.say("Wait for pending saves and messages before changing Plan mode");
    } else {
        let binding = hub.submit_binding(key);
        composer.claim_if_needed_bound(hub, key, &binding);
        let id = hub.request_submit(key, Cmd::Planning { enabled }, binding);
        composer.planning_request(id, enabled);
        return true;
    }
    false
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
    pub(crate) fn run_slash_at(&mut self, tab_index: usize, command: Command, value: Option<&str>) {
        self.run_slash(tab_index, command, value, false);
    }

    pub(crate) fn run_slash_staging_plan_at(&mut self, tab_index: usize) {
        self.run_slash(tab_index, Command::Plan, None, true);
    }

    #[allow(clippy::too_many_lines)] // one arm for every command
    fn run_slash(
        &mut self,
        tab_index: usize,
        command: Command,
        value: Option<&str>,
        stage_plan: bool,
    ) {
        if command == Command::Voice {
            self.slash_voice(tab_index, value);
            return;
        }
        if matches!(
            command,
            Command::Rename | Command::Draw | Command::Files | Command::Changes | Command::Timeline
        ) {
            let words = value.map(str::to_owned);
            // the command was in this box: the one there keeps its text
            if self.tab_leaves(tab_index, move |desk, at| match command {
                Command::Files => desk.show_view_at(at, FILES),
                Command::Changes => desk.show_view_at(at, CHANGES),
                Command::Timeline => desk.show_view_at(at, TIMELINE),
                _ => desk.run_slash_at(at, command, words.as_deref()),
            }) {
                if let Some(tab) = self.tabs.get_mut(tab_index) {
                    tab.data.composer.clear_box();
                }
                return;
            }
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
        let saving = self.file_tabs().any_saving();
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let hub = self.wiring.hub();
        let key = tab.key.clone();
        let stop_binding = (command == Command::Stop)
            .then(|| {
                tab.data
                    .presented_binding(hub, crate::feed::view::PresentedAction::Turn)
            })
            .flatten();
        let goal_target = (command == Command::Goal && value.is_some())
            .then(|| tab.data.presented_goal(hub))
            .flatten();
        let (running, busy, turn) = {
            let snap = tab.data.facts();
            (
                snap.running,
                snap.facts.planning_selection_blocker,
                snap.open_turn.clone(),
            )
        };
        let composer = &mut tab.data.composer;
        if command == Command::Stop && stop_binding.is_none() {
            composer.clear_stop_confirmation();
            if composer.field.text().is_empty() {
                composer.set_box("/stop");
            }
            composer.say("Wait for the displayed session to catch up before stopping.");
            self.again = true;
            return;
        }
        if command == Command::Goal && value.is_some() && goal_target.is_none() {
            composer.clear_goal_confirmation();
            composer
                .say("Wait for the displayed session and goal to catch up. Your draft is kept.");
            self.again = true;
            return;
        }
        if command == Command::Goal && value.is_some() && !composer.attach.is_empty() {
            composer.say(composer::GOAL_ATTACHMENTS);
            self.again = true;
            return;
        }
        if command == Command::Goal && composer.planning_request_waiting() {
            composer.say("Wait for Plan mode confirmation before changing the goal");
            self.again = true;
            return;
        }
        let turn = turn.as_deref().unwrap_or_default();
        if command == Command::Stop && running && turn.trim().is_empty() {
            composer.say("The running turn is unavailable; nothing was stopped.");
            self.again = true;
            return;
        }
        // A second Enter confirms the same action on the same turn.
        let target = if command == Command::Stop {
            Some(turn)
        } else {
            value
        };
        // another client's control: the first Enter arms, the second runs;
        // typing `/plan` is the ask itself, and takes control at once
        if command.needs_control()
            && command != Command::Plan
            && let Some(client) = composer.other_controller().map(str::to_owned)
            && !composer.armed_for(command, target)
        {
            if command != Command::Goal || composer.aim() != Some(Aim::Goal) {
                let again = match value {
                    Some(value) => format!("{} {value}", command.name()),
                    None => command.name().to_owned(),
                };
                composer.set_box(&again);
            }
            // a sentence names the key; symbols are for keys and legends
            composer.say(format!(
                "{} has control. Press Enter again to take control and {}.",
                capitalized(composer::who(&client)),
                what(command),
            ));
            self.again = true;
            return;
        }
        // a local command consumes the slash text at once; a request
        // keeps it until the server accepts. Plan mode took its command
        // out of the box already, and keeps what follows it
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
                    let binding = stop_binding.expect("checked displayed stop target");
                    let id = composer.request_stop(hub, &key, turn, binding);
                    if composer.planning_request_waiting() {
                        composer.stop_sent(id);
                    } else {
                        composer.slash_request(id, "stop the turn");
                    }
                }
                (Command::Goal, Some(objective)) => {
                    let (binding, expect) = goal_target.expect("checked displayed goal");
                    let take_control = composer.other_controller().is_some();
                    let id = hub.request_submit(
                        &key,
                        Cmd::Goal(GoalCommand::set(objective, expect, take_control)),
                        binding,
                    );
                    composer.aim_request(id, "change the goal", Aim::Goal);
                }
                // `/plan` enters Plan mode; the Plan line's Leave sends "off"
                (Command::Plan, value) => {
                    let enabled = value != Some("off");
                    if change_planning(composer, hub, &key, busy, saving, enabled) {
                        if stage_plan {
                            composer.stage_planning_send();
                        }
                    } else {
                        composer.set_aim(None);
                    }
                }
                (Command::Search, _) => then = Then::Search,
                (Command::Files, _) => then = Then::View(FILES),
                (Command::Archive, _) => then = Then::Archive(key.clone()),
                (Command::Changes, _) => then = Then::View(CHANGES),
                (Command::Timeline, _) => then = Then::View(TIMELINE),
                // `Choose` and `Help` never reach here: the box handles them
                _ => {}
            }
        }
        self.again = true;
        match then {
            Then::Nothing => {}
            Then::Search => {
                if let Some(tab) = self.tabs.get(tab_index)
                    && (self.panes)
                        .placement(crate::panes::Resource::Session(tab.serial))
                        .is_some()
                {
                    self.start_search_at(tab_index);
                }
            }
            Then::View(view) => self.show_view_at(tab_index, view),
            Then::Archive(key) => self.archive(&key),
        }
    }

    fn show_view_at(&mut self, tab_index: usize, view: usize) {
        if let Some(tab) = self.tabs.get(tab_index)
            && let Some(origin) = self
                .panes
                .placement(crate::panes::Resource::Session(tab.serial))
        {
            let key = tab.key.clone();
            self.open_view_in(origin, &key, view);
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
