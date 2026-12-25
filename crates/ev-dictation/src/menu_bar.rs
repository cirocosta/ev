//! ev's native status menu: assistants, viewer commands, live voice, and
//! computer-wide dictation.
#![allow(unsafe_code)]

use crate::status::Status;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, sel,
};
use objc2_app_kit::{
    NSCellImagePosition, NSColor, NSEventMask, NSImage, NSMenu, NSMenuItem, NSSound, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSRect, NSRunLoop, NSString, ns_string};
use std::{
    cell::{OnceCell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};

/// The viewer supplies the title and a ticket for the displayed session or call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VoiceMenu {
    #[default]
    Hidden,
    Available {
        ticket: u64,
        target: String,
    },
    Call {
        ticket: u64,
        target: String,
        status: String,
        /// Some while the microphone can be muted or unmuted.
        muted: Option<bool>,
        can_end: bool,
        can_rejoin: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceMenuAction {
    Start,
    Show,
    Mute,
    Unmute,
    End,
    Rejoin,
}

impl VoiceMenu {
    fn actions(&self) -> Vec<(u64, VoiceMenuAction, String)> {
        use VoiceMenuAction::{End, Mute, Rejoin, Show, Start, Unmute};
        match self {
            Self::Hidden => vec![],
            Self::Available { ticket, target } => {
                vec![(*ticket, Start, format!("Start Live Voice in {target}"))]
            }
            Self::Call {
                ticket,
                muted,
                can_end,
                can_rejoin,
                ..
            } => {
                let mut rows = vec![(*ticket, Show, "Show Session".into())];
                if let Some(muted) = muted {
                    let (action, label) = if *muted {
                        (Unmute, "Unmute")
                    } else {
                        (Mute, "Mute")
                    };
                    rows.push((*ticket, action, label.into()));
                }
                if *can_rejoin {
                    rows.push((*ticket, Rejoin, "Rejoin".into()));
                }
                if *can_end {
                    rows.push((*ticket, End, "End Live Voice".into()));
                }
                rows
            }
        }
    }
}

/// A session the menu lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub machine: Arc<str>,
    pub id: Arc<str>,
    pub title: String,
}

/// An assistant's identity on its machine, not its display name or chapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssistantMenuId {
    Default,
    /// The opaque ID supplied by Desk's catalog.
    Named(Arc<str>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantTarget {
    pub machine: Arc<str>,
    pub id: AssistantMenuId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantEntry {
    pub target: AssistantTarget,
    pub name: Arc<str>,
}

/// What the item shows of the viewer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusMenu {
    pub voice: VoiceMenu,
    pub assistants: Arc<[AssistantEntry]>,
    /// The first sessions with an approval or a question, and how many
    /// there are.
    pub waiting: Vec<Entry>,
    pub waits: usize,
    /// The first sessions at work, and how many there are.
    pub working: Vec<Entry>,
    pub works: usize,
}

/// Where the item is on the screen, in the screen's own coordinates, whose
/// y axis points up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub item: NSRect,
    /// The part of its screen no menu bar or Dock covers.
    pub screen: NSRect,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StatusAction {
    Open,
    Assistant(AssistantTarget),
    NewSession,
    Session(Arc<str>, Arc<str>),
    Voice(u64, VoiceMenuAction),
    Settings,
    Quit,
}

#[derive(Debug, PartialEq)]
enum Row {
    Line,
    Heading(&'static str),
    Item(String, StatusAction),
    /// What dictation is doing.
    Dictation,
    /// The voice room.
    Call,
}

impl StatusMenu {
    fn rows(&self, dictation: bool) -> Vec<Row> {
        let item = |title: &str, action| Row::Item(title.to_owned(), action);
        let mut rows = vec![
            item("Open ev", StatusAction::Open),
            item("New Session", StatusAction::NewSession),
        ];
        if !self.assistants.is_empty() {
            rows.extend([Row::Line, Row::Heading("Assistants")]);
            let mut labels = BTreeMap::new();
            for entry in &*self.assistants {
                *labels
                    .entry((&*entry.name, &*entry.target.machine))
                    .or_insert(0) += 1;
            }
            rows.extend(self.assistants.iter().map(|entry| {
                let key = (&*entry.name, &*entry.target.machine);
                let (name, machine) = key;
                let mut title = format!("{name} · {machine}");
                if labels[&key] > 1
                    && let AssistantMenuId::Named(id) = &entry.target.id
                {
                    title.push_str(" · ");
                    title.push_str(id);
                }
                Row::Item(title, StatusAction::Assistant(entry.target.clone()))
            }));
        }
        for (heading, entries, count) in [
            ("Needs You", &self.waiting, self.waits),
            ("Working", &self.working, self.works),
        ] {
            if entries.is_empty() {
                continue;
            }
            rows.extend([Row::Line, Row::Heading(heading)]);
            for entry in entries {
                let to = StatusAction::Session(entry.machine.clone(), entry.id.clone());
                rows.push(item(&entry.title, to));
            }
            if let Some(more) = count.checked_sub(entries.len()).filter(|n| *n > 0) {
                rows.push(item(&format!("{more} more in ev"), StatusAction::Open));
            }
        }
        if self.voice != VoiceMenu::Hidden || dictation {
            rows.push(Row::Line);
        }
        if matches!(self.voice, VoiceMenu::Call { .. }) {
            rows.push(Row::Call);
        }
        for (ticket, action, title) in self.voice.actions() {
            rows.push(Row::Item(title, StatusAction::Voice(ticket, action)));
        }
        if dictation {
            rows.push(Row::Dictation);
        }
        rows.extend([
            Row::Line,
            item("Settings\u{2026}", StatusAction::Settings),
            item("Quit ev", StatusAction::Quit),
        ]);
        rows
    }
}

type Handler = Rc<dyn Fn(StatusAction)>;

struct Chosen {
    /// None on the status button itself, whose click opens the menu.
    action: Option<StatusAction>,
    handle: Option<Handler>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; AppKit sends both
    // actions on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Chosen]
    struct Target;
    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, _sender: &NSObject) {
            let chosen = self.ivars();
            match (&chosen.action, &chosen.handle) {
                (Some(action), Some(handle)) => handle(action.clone()),
                (None, _) => open_menu(self.mtm()),
                (Some(_), None) => {},
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, chosen: Chosen) -> Retained<Self> {
        let target = Self::alloc(mtm).set_ivars(chosen);
        // SAFETY: NSObject.init initializes the target.
        unsafe { msg_send![super(target), init] }
    }
}

fn item(mtm: MainThreadMarker, title: &str, chosen: Chosen) -> Retained<NSMenuItem> {
    let target = Target::new(mtm, chosen);
    // SAFETY: the menu item retains the target through representedObject
    // for the lifetime of its action.
    unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(sel!(choose:)),
            ns_string!(""),
        );
        item.setRepresentedObject(Some(&target));
        item.setTarget(Some(&target));
        item
    }
}

/// Opens the menu under the item. The bar is not borrowed while `AppKit`
/// tracks the menu in its own run loop, where voice and dictation go on.
fn open_menu(mtm: MainThreadMarker) {
    let mut bar = None;
    with_bar(|b| {
        b.rebuild(mtm);
        bar = Some((b.status_item.clone(), b.menu.clone()));
    });
    if let Some((status_item, menu)) = bar {
        status_item.setMenu(Some(&menu));
        if let Some(button) = status_item.button(mtm) {
            // SAFETY: performClick takes any sender, and none is given.
            unsafe { button.performClick(None) };
        }
        // let the next click rebuild from the latest model before tracking
        status_item.setMenu(None);
        with_bar(|bar| bar.light(mtm));
    }
}

/// Opens it after the running callback: it tracks in a run loop of its own.
pub fn open_menu_soon() {
    soon(open_menu);
}

/// Runs `then` once the main thread is back in its own run loop, not in one
/// that tracks a click or a menu. The main queue will not do: it runs in
/// those too, and a menu opened from it holds up all that waits behind it.
fn soon(then: impl Fn(MainThreadMarker) + 'static) {
    let block = block2::RcBlock::new(move || {
        then(MainThreadMarker::new().expect("the main run loop"));
    });
    // SAFETY: both callers are on the main thread, where the block also runs.
    unsafe { NSRunLoop::mainRunLoop().performBlock(&block) };
}

struct MenuBar {
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    status_line: Retained<NSMenuItem>,
    voice_line: Retained<NSMenuItem>,
    mark: Retained<NSImage>,
    dictation: bool,
    /// The assistant panel is open.
    lit: bool,
    status: Status,
    shown: StatusMenu,
    handle: Option<Handler>,
    start_cue: Retained<NSSound>,
    stop_cue: Retained<NSSound>,
    error_cue: Retained<NSSound>,
    // the button holds its target weakly
    _target: Retained<Target>,
}

thread_local! {
    static MENU_BAR: OnceCell<RefCell<MenuBar>> = const { OnceCell::new() };
}

pub fn install(mtm: MainThreadMarker) {
    MENU_BAR.with(|slot| {
        slot.get_or_init(|| RefCell::new(MenuBar::new(mtm)));
    });
}

/// Shows the item for a viewer and gives it the menu selections. It needs
/// neither dictation nor its permissions.
pub fn install_status_menu(mtm: MainThreadMarker, action: impl Fn(StatusAction) + 'static) {
    install(mtm);
    with_bar(|bar| {
        bar.handle = Some(Rc::new(action));
        bar.render(mtm);
    });
}

/// Where the item is, while there is one on a screen.
pub fn item_place(mtm: MainThreadMarker) -> Option<Place> {
    let mut place = None;
    with_bar(|bar| place = bar.place(mtm));
    place
}

/// Updates what the item says, also while the window is hidden. The menu
/// takes it when it opens.
pub fn set_status_menu(mtm: MainThreadMarker, state: StatusMenu) {
    with_bar(|bar| {
        if bar.shown != state {
            bar.shown = state;
            bar.render(mtm);
        }
    });
}

/// Keeps the item lit while its panel is open. The click that opened the
/// panel puts the light out when it ends, so this comes after it.
pub fn highlight(on: bool) {
    with_bar(|bar| bar.lit = on);
    soon(|mtm| with_bar(|bar| bar.light(mtm)));
}

fn with_bar(f: impl FnOnce(&mut MenuBar)) {
    MENU_BAR.with(|slot| {
        if let Some(bar) = slot.get() {
            f(&mut bar.borrow_mut());
        }
    });
}

pub fn show(status: Status) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue runs on the main thread");
        with_bar(|bar| {
            if bar.dictation {
                match status {
                    Status::Idle | Status::Starting => {}
                    Status::Listening => play(&bar.start_cue),
                    Status::Transcribing => play(&bar.stop_cue),
                    Status::Error(_) => play(&bar.error_cue),
                }
            }
            bar.status = status;
            bar.render(mtm);
        });
    });
}

pub fn set_visible(visible: bool) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue runs on the main thread");
        with_bar(|bar| {
            if bar.dictation != visible {
                bar.dictation = visible;
                bar.render(mtm);
            }
        });
    });
}

impl MenuBar {
    fn new(mtm: MainThreadMarker) -> Self {
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        status_item.setVisible(false);
        let target = Target::new(
            mtm,
            Chosen {
                action: None,
                handle: None,
            },
        );
        if let Some(button) = status_item.button(mtm) {
            // SAFETY: the target implements the selector and outlives the
            // button, which the status item owns.
            unsafe {
                button.setTarget(Some(&target));
                button.setAction(Some(sel!(choose:)));
            }
            // on the press, as menus open
            button.sendActionOn(NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown);
            button.setImagePosition(NSCellImagePosition::ImageLeft);
        }
        Self {
            status_item,
            menu: NSMenu::new(mtm),
            status_line: NSMenuItem::new(mtm),
            voice_line: NSMenuItem::new(mtm),
            mark: crate::mark::image(),
            status: Status::Idle,
            shown: StatusMenu::default(),
            dictation: false,
            lit: false,
            handle: None,
            start_cue: cue(include_bytes!("../assets/dictation-start.wav")),
            stop_cue: cue(include_bytes!("../assets/dictation-stop.wav")),
            error_cue: cue(include_bytes!("../assets/error.wav")),
            _target: target,
        }
    }

    fn light(&self, mtm: MainThreadMarker) {
        if let Some(button) = self.status_item.button(mtm) {
            button.highlight(self.lit);
        }
    }

    fn place(&self, mtm: MainThreadMarker) -> Option<Place> {
        let window = self.status_item.button(mtm)?.window()?;
        Some(Place {
            item: window.frame(),
            screen: window.screen()?.visibleFrame(),
        })
    }

    fn rebuild(&self, mtm: MainThreadMarker) {
        self.menu.removeAllItems();
        for row in self.shown.rows(self.dictation) {
            match row {
                Row::Line => self.menu.addItem(&NSMenuItem::separatorItem(mtm)),
                Row::Heading(title) => self.menu.addItem(&NSMenuItem::sectionHeaderWithTitle(
                    &NSString::from_str(title),
                    mtm,
                )),
                Row::Item(title, action) => {
                    let handle = self.handle.clone();
                    let action = Some(action);
                    self.menu
                        .addItem(&item(mtm, &title, Chosen { action, handle }));
                }
                Row::Dictation => self.menu.addItem(&self.status_line),
                Row::Call => self.menu.addItem(&self.voice_line),
            }
        }
    }

    fn render(&self, mtm: MainThreadMarker) {
        self.status_item
            .setVisible(self.dictation || self.handle.is_some());
        let busy = matches!(
            self.shown.voice,
            VoiceMenu::Call {
                can_end: true,
                can_rejoin: false,
                ..
            }
        );
        let line = if busy {
            "End Live Voice to use dictation"
        } else {
            self.status.line()
        };
        self.status_line.setTitle(&NSString::from_str(line));
        let (symbol_name, tint, tooltip) = match &self.shown.voice {
            VoiceMenu::Call {
                status,
                target,
                muted,
                ..
            } => {
                let text = NSString::from_str(&format!("Live Voice in {target} · {status}"));
                self.voice_line.setTitle(&text);
                let symbol = if *muted == Some(true) {
                    "mic.slash.fill"
                } else {
                    "waveform"
                };
                (Some(symbol), None, text)
            }
            _ => match self.status {
                Status::Idle | Status::Starting => (None, None, self.said()),
                Status::Listening => (
                    Some("mic.fill"),
                    Some(NSColor::systemRedColor()),
                    NSString::from_str(line),
                ),
                Status::Transcribing => (Some("waveform"), None, NSString::from_str(line)),
                Status::Error(_) => (
                    Some("exclamationmark.triangle"),
                    None,
                    NSString::from_str(line),
                ),
            },
        };
        if let Some(button) = self.status_item.button(mtm) {
            let symbol = symbol_name.and_then(symbol);
            button.setImage(Some(symbol.as_deref().unwrap_or(&self.mark)));
            // how many sessions wait for the reader, beside the mark
            let count = match self.shown.waits {
                0 => String::new(),
                count => format!(" {count}"),
            };
            button.setTitle(&NSString::from_str(&count));
            button.setContentTintColor(tint.as_deref());
            button.setToolTip(Some(&tooltip));
        }
    }

    fn said(&self) -> Retained<NSString> {
        NSString::from_str(&match (self.shown.waits, self.shown.works) {
            (0, 0) => "ev".to_owned(),
            (1, _) => "ev: 1 session needs you".to_owned(),
            (0, 1) => "ev: 1 session at work".to_owned(),
            (0, works) => format!("ev: {works} sessions at work"),
            (waits, _) => format!("ev: {waits} sessions need you"),
        })
    }
}

fn cue(wav: &'static [u8]) -> Retained<NSSound> {
    NSSound::initWithData(NSSound::alloc(), &NSData::with_bytes(wav))
        .expect("bundled cue is a valid wav")
}

fn play(cue: &NSSound) {
    cue.stop();
    cue.play();
}

fn symbol(name: &str) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(ns_string!("ev voice")),
    )?;
    image.setTemplate(true);
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(menu: &StatusMenu, dictation: bool) -> Vec<String> {
        let rows = menu.rows(dictation).into_iter();
        rows.map(|row| match row {
            Row::Line => "-".to_owned(),
            Row::Heading(title) => format!("# {title}"),
            Row::Item(title, _) => title,
            Row::Dictation => "(dictation)".to_owned(),
            Row::Call => "(call)".to_owned(),
        })
        .collect()
    }

    #[test]
    fn the_menu_lists_what_there_is_and_no_empty_section() {
        let bare = ["Open ev", "New Session", "-", "Settings\u{2026}", "Quit ev"];
        assert_eq!(titles(&StatusMenu::default(), false), bare);
        let entry = |title: &str| Entry {
            machine: "local".into(),
            id: title.into(),
            title: title.into(),
        };
        let full = StatusMenu {
            voice: VoiceMenu::Available {
                ticket: 1,
                target: "A".into(),
            },
            assistants: [AssistantEntry {
                target: AssistantTarget {
                    machine: "local".into(),
                    id: AssistantMenuId::Default,
                },
                name: "Default".into(),
            }]
            .into(),
            waiting: vec![entry("fix ci")],
            waits: 3,
            working: vec![entry("docs")],
            works: 1,
        };
        assert_eq!(
            titles(&full, true),
            [
                "Open ev",
                "New Session",
                "-",
                "# Assistants",
                "Default · local",
                "-",
                "# Needs You",
                "fix ci",
                "2 more in ev",
                "-",
                "# Working",
                "docs",
                "-",
                "Start Live Voice in A",
                "(dictation)",
                "-",
                "Settings\u{2026}",
                "Quit ev",
            ]
        );
        assert!(full.rows(false).contains(&Row::Item(
            "fix ci".into(),
            StatusAction::Session("local".into(), "fix ci".into())
        )));
    }

    #[test]
    fn assistant_rows_bind_exact_machine_and_id_not_the_name() {
        let default = AssistantTarget {
            machine: "local".into(),
            id: AssistantMenuId::Default,
        };
        let named = |machine: &str, id: &str| AssistantTarget {
            machine: machine.into(),
            id: AssistantMenuId::Named(id.into()),
        };
        let first = named("local", "first-id");
        let second = named("remote", "second-id");
        let third = named("local", "third-id");
        let entry = |target, name: &str| AssistantEntry {
            target,
            name: name.into(),
        };
        let menu = StatusMenu {
            assistants: [
                entry(default.clone(), "Default"),
                entry(first.clone(), "Review"),
                entry(second.clone(), "Review"),
                entry(third.clone(), "Review"),
            ]
            .into(),
            ..StatusMenu::default()
        };
        let rows = menu.rows(false);
        assert_eq!(
            &rows[2..8],
            &[
                Row::Line,
                Row::Heading("Assistants"),
                Row::Item("Default · local".into(), StatusAction::Assistant(default)),
                Row::Item(
                    "Review · local · first-id".into(),
                    StatusAction::Assistant(first)
                ),
                Row::Item("Review · remote".into(), StatusAction::Assistant(second)),
                Row::Item(
                    "Review · local · third-id".into(),
                    StatusAction::Assistant(third)
                ),
            ]
        );
    }

    #[test]
    fn menu_actions_keep_the_ticket_of_the_displayed_target() {
        let available = VoiceMenu::Available {
            ticket: 11,
            target: "A".into(),
        };
        assert_eq!(
            available.actions(),
            [(11, VoiceMenuAction::Start, "Start Live Voice in A".into())]
        );
        let call = VoiceMenu::Call {
            ticket: 12,
            target: "A".into(),
            status: "Muted".into(),
            muted: Some(true),
            can_end: true,
            can_rejoin: false,
        };
        assert_eq!(
            call.actions(),
            [
                (12, VoiceMenuAction::Show, "Show Session".into()),
                (12, VoiceMenuAction::Unmute, "Unmute".into()),
                (12, VoiceMenuAction::End, "End Live Voice".into())
            ]
        );
        let mut interrupted = call;
        if let VoiceMenu::Call {
            muted,
            can_end,
            can_rejoin,
            ..
        } = &mut interrupted
        {
            *muted = None;
            *can_end = false;
            *can_rejoin = true;
        }
        assert_eq!(
            interrupted.actions(),
            [
                (12, VoiceMenuAction::Show, "Show Session".into()),
                (12, VoiceMenuAction::Rejoin, "Rejoin".into())
            ]
        );
    }
}
