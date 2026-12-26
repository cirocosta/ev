//! The status item remains an input surface while the viewer's window is hidden.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use ev_dictation::{
    AssistantEntry, AssistantMenuId, AssistantTarget, Entry, Place, StatusAction, StatusMenu,
    VoiceMenu, VoiceMenuAction,
};
use ev_live::{DirectorySnap, MachineStatus, SessionKey, SessionSnap, SessionStatus, Summary};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSWindow};

use crate::app::Desk;
use crate::assistant_ops::LOCAL;
use crate::voice::Phase;
use crate::voice_ops::{Act, label};

pub(crate) enum PanelRequest {
    /// A shortcut press toggles the local Default panel.
    Toggle(Place),
    /// A menu selection asks to see it, even if it was already open.
    Show(Place),
}

#[derive(Default)]
pub(super) struct Menu {
    receiver: Option<Receiver<StatusAction>>,
    /// What the item says, and the list it was read from.
    status: StatusMenu,
    directory: Option<u64>,
    window: Option<Retained<NSWindow>>,
    panel: Option<PanelRequest>,
    target: Option<SessionKey>,
    shown: Option<Arc<SessionSnap>>,
    title: String,
    phase: Option<Phase>,
    attempt: u64,
    ticket: u64,
    muted: bool,
    message: String,
}

impl Menu {
    fn update(
        &mut self,
        state: &crate::voice::State,
        target: Option<SessionKey>,
        title: &str,
        shown: Option<&Arc<SessionSnap>>,
    ) -> Option<VoiceMenu> {
        let same_origin = shown.and_then(|s| s.voice_origin())
            == self.shown.as_ref().and_then(|s| s.voice_origin());
        if same_origin
            && self.phase == Some(state.phase)
            && self.target == target
            && self.title == title
            && self.attempt == state.attempt
            && self.muted == state.muted
            && self.message == state.message
        {
            return None;
        }
        if !same_origin
            || self.target != target
            || self.attempt != state.attempt
            || (self.phase == Some(Phase::Off)) != (state.phase == Phase::Off)
        {
            self.ticket += 1;
        }
        self.shown = shown.cloned();
        self.title.clear();
        self.title.push_str(title);
        self.phase = Some(state.phase);
        self.target = target;
        self.attempt = state.attempt;
        self.muted = state.muted;
        self.message.clone_from(&state.message);
        let ticket = self.ticket;
        let model = if let Some(key) = &self.target {
            let target = format!(
                "{} on {}",
                if title.is_empty() { &key.id } else { title },
                key.machine
            );
            if state.phase == Phase::Off {
                VoiceMenu::Available { ticket, target }
            } else {
                VoiceMenu::Call {
                    ticket,
                    target,
                    status: if state.message.is_empty() {
                        label(state.phase).to_string()
                    } else {
                        state.message.clone()
                    },
                    muted: matches!(
                        state.phase,
                        Phase::Listening | Phase::Speaking | Phase::Muted
                    )
                    .then_some(state.muted),
                    can_end: state.phase != Phase::Ending || !state.message.is_empty(),
                    can_rejoin: matches!(state.phase, Phase::Interrupted | Phase::Error),
                }
            }
        } else {
            VoiceMenu::Hidden
        };
        Some(model)
    }

    /// The next click that still means what it said. A voice command is for
    /// the session or call its item named, which another can have replaced.
    fn next(&self) -> Option<StatusAction> {
        let rx = self.receiver.as_ref()?;
        while let Ok(action) = rx.try_recv() {
            if !matches!(action, StatusAction::Voice(ticket, _) if ticket != self.ticket) {
                return Some(action);
            }
        }
        None
    }

    fn item_place(&self) -> Option<Place> {
        self.receiver.as_ref()?;
        ev_dictation::item_place(MainThreadMarker::new().expect("viewer main thread"))
    }

    pub(super) fn show(&self) {
        let mtm = MainThreadMarker::new().expect("viewer main thread");
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        if let Some(window) = &self.window {
            if window.isMiniaturized() {
                window.deminiaturize(None);
            }
            window.makeKeyAndOrderFront(None);
        }
    }
}

/// How many sessions a section of the menu names.
const NAMED: usize = 5;
/// The longest title the menu shows, in characters.
const TITLE: usize = 48;

/// What the menu says of the sessions: those that need the reader and those
/// at work, newest first. A lost machine's say nothing of now.
fn listed(snap: &DirectorySnap, menu: &mut StatusMenu) {
    let lost = |key: &SessionKey| {
        snap.machines.iter().any(|machine| {
            machine.name == key.machine && matches!(machine.status, MachineStatus::Lost(_))
        })
    };
    let mut waiting: Vec<&Arc<Summary>> = Vec::new();
    let mut working: Vec<&Arc<Summary>> = Vec::new();
    for summary in &snap.rows {
        match summary.status {
            SessionStatus::Approval | SessionStatus::Question if !lost(&summary.key) => {
                waiting.push(summary);
            }
            // a session's own helpers are part of its work
            SessionStatus::Running if summary.depth == 0 && !lost(&summary.key) => {
                working.push(summary);
            }
            _ => {}
        }
    }
    let several = snap.machines.len() > 1;
    let name = |mut sessions: Vec<&Arc<Summary>>| {
        sessions.sort_by_key(|summary| std::cmp::Reverse(summary.updated_ms));
        let count = sessions.len();
        let named = sessions.into_iter().take(NAMED).map(|summary| {
            let title = crate::sidebar::display_title(&summary.title);
            let mut title: String = if title.chars().count() > TITLE {
                title.chars().take(TITLE - 1).chain(['\u{2026}']).collect()
            } else {
                title.to_owned()
            };
            if several {
                title.push_str(" \u{b7} ");
                title.push_str(&summary.key.machine);
            }
            Entry {
                machine: Arc::clone(&summary.key.machine),
                id: Arc::clone(&summary.key.id),
                title,
            }
        });
        (named.collect(), count)
    };
    (menu.waiting, menu.waits) = name(waiting);
    (menu.working, menu.works) = name(working);
}

fn connected(snap: &DirectorySnap, name: &str) -> bool {
    snap.machines
        .iter()
        .any(|machine| &*machine.name == name && machine.status == MachineStatus::Connected)
}

/// Compare borrowed catalog rows first. Only a change to a menu-visible field
/// warrants allocating a new slice; voice/status updates share that slice.
type AssistantRow<'a> = (&'a Arc<str>, Option<&'a str>, &'a str);

fn updated_assistants<'a, I>(
    current: &'a [AssistantEntry],
    rows: impl Fn() -> I,
) -> Option<Arc<[AssistantEntry]>>
where
    I: Iterator<Item = AssistantRow<'a>>,
{
    let shown = current.iter().map(|entry| {
        let id = match &entry.target.id {
            AssistantMenuId::Default => None,
            AssistantMenuId::Named(id) => Some(&**id),
        };
        (&entry.target.machine, id, &*entry.name)
    });
    if rows().eq(shown) {
        return None;
    }
    Some(
        rows()
            .map(|(machine, id, name)| AssistantEntry {
                target: AssistantTarget {
                    machine: Arc::clone(machine),
                    id: id.map_or(AssistantMenuId::Default, |id| {
                        AssistantMenuId::Named(id.into())
                    }),
                },
                name: name.into(),
            })
            .collect(),
    )
}

impl Desk {
    fn assistant_menu_rows<'a>(
        &'a self,
        snap: &'a DirectorySnap,
    ) -> impl Iterator<Item = AssistantRow<'a>> {
        // The legacy sidebar projection lists the machines that advertised
        // Default. Its display title can be a chapter's title; don't use it.
        let defaults = self
            .assistants
            .rows
            .iter()
            .filter(|(row, _)| row.id.is_none())
            .map(|(row, _)| (&row.machine, None, "Default"));
        let named = self
            .named_assistants
            .menu_rows()
            .map(|(machine, id, name)| (machine, Some(id.as_str()), &**name));
        defaults
            .chain(named)
            .filter(|(machine, _, _)| connected(snap, machine))
    }

    pub(crate) fn install_voice_menu(&mut self) {
        if !self
            .dictation
            .as_ref()
            .is_some_and(crate::dictation::Host::native_menu)
        {
            return;
        }
        let mtm = MainThreadMarker::new().expect("viewer main thread");
        let app = NSApplication::sharedApplication(mtm);
        let (sender, receiver) = sync_channel(16);
        let wake = self.cx.waker.clone();
        self.voice_ui.menu.receiver = Some(receiver);
        // one ordinary viewer window; dictation's panels have yet to be installed.
        self.voice_ui.menu.window = app
            .mainWindow()
            .or_else(|| app.windows().iter().find(|w| w.canBecomeMainWindow()));
        ev_dictation::install_status_menu(mtm, move |action| {
            if sender.try_send(action).is_ok() {
                wake.wake();
            }
        });
        self.sync_voice_menu();
    }

    pub(crate) fn sync_voice_menu(&mut self) {
        if self.voice_ui.menu.receiver.is_none() {
            return;
        }
        let state = self.voice.state();
        let target = if state.phase == Phase::Off {
            self.voice_target()
        } else {
            state.key.as_ref()
        }
        .cloned();
        let tab = target
            .as_ref()
            .and_then(|key| self.tabs.find(key))
            .and_then(|at| self.tabs.get(at));
        let title = tab.map_or("", |tab| tab.data.facts().display_title());
        let shown = tab.map(|tab| tab.data.snapshot());
        let voice = self.voice_ui.menu.update(&state, target, title, shown);
        let generation = self.wiring.directory().generation();
        let snap = self.wiring.directory().load();
        let assistants = updated_assistants(&self.voice_ui.menu.status.assistants, || {
            self.assistant_menu_rows(&snap)
        });
        let menu = &mut self.voice_ui.menu;
        if voice.is_none() && menu.directory == Some(generation) && assistants.is_none() {
            return;
        }
        let mut status = menu.status.clone();
        if let Some(assistants) = assistants {
            status.assistants = assistants;
        }
        if let Some(voice) = voice {
            status.voice = voice;
        }
        if menu.directory != Some(generation) {
            menu.directory = Some(generation);
            listed(&snap, &mut status);
        }
        if status != menu.status {
            menu.status.clone_from(&status);
            let mtm = MainThreadMarker::new().expect("viewer main thread");
            ev_dictation::set_status_menu(mtm, status);
        }
    }

    pub(crate) fn handle_voice_menu(&mut self) {
        self.sync_voice_menu();
        while let Some(action) = self.voice_ui.menu.next() {
            use VoiceMenuAction::{End, Mute, Rejoin, Show, Start, Unmute};
            let StatusAction::Voice(_, action) = action else {
                self.menu_action(action);
                continue;
            };
            let Some(key) = self.voice_ui.menu.target.clone() else {
                continue;
            };
            if action == Show || (action == Start && !self.voice_ui.explained) {
                if let Some(at) = self.tabs.find(&key) {
                    self.activate_tab(at);
                } else {
                    self.open_session(&key);
                }
                self.voice_ui.menu.show();
                self.again = true;
                if action == Show {
                    continue;
                }
            }
            let act = match action {
                Start | Rejoin => Act::Start,
                Mute => Act::Mute,
                Unmute => Act::Unmute,
                End => Act::End,
                Show => unreachable!(),
            };
            if act == Act::End && self.voice.state().key.as_ref() == Some(&key) {
                // a closed tab can still own a release that needs a retry.
                self.voice.end();
            } else if let Some(shown) = self.voice_ui.menu.shown.clone() {
                self.voice_action_shown(&key, act, None, shown);
            }
            self.sync_voice_menu();
        }
    }

    /// The configured shortcut still toggles the local Default panel.
    pub(crate) fn ask_for_panel(&mut self) {
        if let Some(place) = self.voice_ui.menu.item_place() {
            self.voice_ui.menu.panel = Some(PanelRequest::Toggle(place));
        } else {
            self.notify("The menu bar has no room for ev's item".into());
        }
    }

    pub(crate) fn take_panel_request(&mut self) -> Option<PanelRequest> {
        self.voice_ui.menu.panel.take()
    }

    pub(crate) fn open_local_default_in_window(&mut self) {
        self.open_assistant_on(&LOCAL.into());
        self.voice_ui.menu.show();
        self.again = true;
    }

    /// Does in this window what the panel left to it, and shows the window.
    pub(crate) fn panel_act(&mut self, act: crate::panel::Act) {
        use crate::panel::Act as Asked;
        match act {
            Asked::Hide | Asked::Menu => return,
            Asked::Seen(key, at) => {
                self.saw(&key, at);
                self.again = true;
                return;
            }
            Asked::Main(key, job) => self.take_panel_job(key, job),
        }
        self.voice_ui.menu.show();
        self.again = true;
    }

    fn choose_assistant(&mut self, target: AssistantTarget) {
        let snap = self.wiring.directory().load();
        if !connected(&snap, &target.machine) {
            return;
        }
        match target.id {
            AssistantMenuId::Default => {
                if !self
                    .assistants
                    .rows
                    .iter()
                    .any(|(row, _)| row.machine == target.machine)
                {
                    return;
                }
                self.named_assistants.new_intent();
                if &*target.machine == LOCAL
                    && let Some(place) = self.voice_ui.menu.item_place()
                {
                    self.voice_ui.menu.panel = Some(PanelRequest::Show(place));
                    return;
                }
                self.voice_ui.menu.panel = None;
                self.open_assistant_on(&target.machine);
            }
            AssistantMenuId::Named(id) => {
                // Resolve the ID against the current catalog, not the label,
                // row position, or whatever conversation is already open.
                let id = self
                    .named_assistants
                    .menu_rows()
                    .find_map(|(machine, current, _)| {
                        (*machine == target.machine && current.as_str() == &*id)
                            .then(|| current.clone())
                    });
                let Some(id) = id else { return };
                self.voice_ui.menu.panel = None;
                self.open_named_row(target.machine, id);
            }
        }
        self.voice_ui.menu.show();
        self.again = true;
    }

    /// Most menu commands show the ordinary window, even when it was hidden.
    fn menu_action(&mut self, action: StatusAction) {
        match action {
            StatusAction::Voice(..) | StatusAction::Open => {}
            StatusAction::Assistant(target) => return self.choose_assistant(target),
            StatusAction::NewSession => self.open_home(),
            StatusAction::Session(machine, id) => {
                self.open_session(&SessionKey::new(&machine, &id));
            }
            StatusAction::Settings => self.set_settings_open(true),
            StatusAction::Quit => {
                self.quit();
                // what stops it asks in the window
                if self.local_quit {
                    return;
                }
            }
        }
        self.voice_ui.menu.show();
        self.again = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::State;

    #[test]
    fn picker_rows_change_on_identity_changes_even_with_the_same_label() {
        let machine: Arc<str> = "local".into();
        let rows = |id| [(&machine, None, "Default"), (&machine, Some(id), "Review")].into_iter();
        let first = updated_assistants(&[], || rows("first-id")).unwrap();
        assert!(updated_assistants(&first, || rows("first-id")).is_none());
        let second = updated_assistants(&first, || rows("second-id")).unwrap();
        assert_eq!(first[1].name, second[1].name);
        assert_ne!(first[1].target, second[1].target);
        let empty = updated_assistants(&second, std::iter::empty).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn the_menu_names_who_needs_the_reader_and_who_works() {
        use SessionStatus::{Approval, Idle, Question, Running};
        let session = |machine: &str, id: &str, status, at, depth| Summary {
            incarnation: None,
            key: SessionKey::new(machine, id),
            title: id.into(),
            status,
            updated_ms: at,
            parent: (depth > 0).then(|| SessionKey::new(machine, "s1")),
            depth,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
            extra: None,
        };
        let (local, xps): (Arc<str>, Arc<str>) = ("local".into(), "xps".into());
        let mut directory = ev_live::Directory::new();
        directory.machine(&local, MachineStatus::Connected);
        let long = "a title that goes on well past what a menu can show of it";
        let mut rows = vec![
            session("local", "s1", Running, 9, 0),
            session("local", "helper", Running, 10, 1),
            session("local", "idle", Idle, 11, 0),
            session("local", "asks", Question, 2, 0),
            session("local", long, Approval, 3, 0),
        ];
        rows.sort_by(|a, b| a.key.id.cmp(&b.key.id));
        directory.relist(&local, &rows);
        let mut menu = StatusMenu::default();
        listed(&directory.snapshot(), &mut menu);
        let titles = |entries: &[Entry]| -> Vec<String> {
            entries.iter().map(|entry| entry.title.clone()).collect()
        };
        assert_eq!(
            titles(&menu.waiting),
            [
                "a title that goes on well past what a menu can \u{2026}",
                "asks"
            ]
        );
        assert_eq!((menu.waits, menu.works), (2, 1));
        assert_eq!(titles(&menu.working), ["s1"]);

        // with a second machine each says where it is, and one that is lost
        // says nothing of now
        directory.machine(&xps, MachineStatus::Connected);
        let many: Vec<_> = (0..7)
            .map(|n| session("xps", &format!("x{n}"), Running, 20 + n, 0))
            .collect();
        directory.relist(&xps, &many);
        listed(&directory.snapshot(), &mut menu);
        assert_eq!((menu.working.len(), menu.works), (NAMED, 8));
        assert_eq!(menu.working[0].title, "x6 \u{b7} xps");
        directory.machine(&xps, MachineStatus::Lost("gone".into()));
        listed(&directory.snapshot(), &mut menu);
        assert_eq!(titles(&menu.working), ["s1 \u{b7} local"]);
    }

    #[test]
    fn end_queued_for_a_replaced_call_only_routes_with_the_current_ticket() {
        let (tx, receiver) = sync_channel(4);
        let mut menu = Menu {
            receiver: Some(receiver),
            ..Menu::default()
        };
        let state = State {
            phase: Phase::Listening,
            attempt: 1,
            ..State::default()
        };
        let session_a = SessionKey::new("host A", "session");
        let session_b = SessionKey::new("host B", "session");
        menu.update(&state, Some(session_a), "A", None);
        let old_ticket = menu.ticket;
        let end = |ticket| StatusAction::Voice(ticket, VoiceMenuAction::End);
        tx.try_send(end(old_ticket)).unwrap();
        menu.update(
            &State {
                attempt: 2,
                ..state
            },
            Some(session_b.clone()),
            "B",
            None,
        );
        assert!(
            menu.next().is_none(),
            "the delayed End for A must not reach B"
        );
        tx.try_send(end(menu.ticket)).unwrap();
        assert_eq!(menu.next(), Some(end(menu.ticket)));
        assert_eq!(menu.target, Some(session_b));
    }
}
