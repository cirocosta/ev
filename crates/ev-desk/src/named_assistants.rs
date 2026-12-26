//! Named identity belongs to a machine; a tab follows just one chapter.

mod form;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ev_host::Time;

use ev_client::SessionInfo;
use ev_live::{
    AssistantCatalog, AssistantReply, DirectoryRoute, MachineStatus, RequestError, SessionKey,
    Wakes,
};
use ev_protocol::assistants::{AssistantConfig, AssistantId, NamedAssistantId};
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::side;
use crate::pane_ops::Origin;
use crate::panes::Resource;
use crate::theme::role;
use crate::wiring::Mail;

const REFRESH: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    machine: Arc<str>,
    id: NamedAssistantId,
}

#[derive(Default)]
pub(crate) struct NamedAssistants {
    machines: BTreeMap<Arc<str>, Machine>,
    serial: u64,
    intent: u64,
    selection: Option<Origin>,
    completed: Vec<OpenAnswer>,
    form: Option<form::Form>,
}

#[allow(clippy::struct_excessive_bools)] // independent connection and catalog facts
struct Machine {
    registration: u64,
    route: Option<DirectoryRoute>,
    connected: bool,
    supported: bool,
    catalog: Option<u64>,
    next: Time,
    unsupported: bool,
    catalog_invalidated: bool,
    entries: BTreeMap<NamedAssistantId, Entry>,
}

struct Entry {
    config: AssistantConfig,
    title: Arc<str>,
    current: Option<SessionInfo>,
    opening: Option<Opening>,
    read: bool,
    chapters: BTreeMap<String, Option<String>>,
}

#[derive(Clone)]
struct Opening {
    ticket: u64,
    foreground: Option<Foreground>,
    from: Option<SessionKey>,
}

#[derive(Clone, Copy)]
struct Foreground {
    origin: Origin,
    intent: u64,
}

pub struct OpenAnswer {
    who: Identity,
    registration: u64,
    ticket: u64,
    result: Result<SessionInfo, RequestError>,
}

#[allow(clippy::large_enum_variant)] // the mailbox boxes every reply
pub enum Reply {
    Catalog(Arc<str>, u64, u64, Result<AssistantCatalog, RequestError>),
    Open(OpenAnswer),
    Config(Identity, u64, u64, Result<AssistantConfig, RequestError>),
}

impl Entry {
    fn new(config: AssistantConfig) -> Self {
        Self {
            title: config.name.as_str().into(),
            config,
            current: None,
            opening: None,
            read: false,
            chapters: BTreeMap::new(),
        }
    }

    fn config(&mut self, config: AssistantConfig) {
        if self.config.name != config.name {
            self.title = config.name.as_str().into();
        }
        self.config = config;
    }

    fn key(&self, machine: &str) -> Option<SessionKey> {
        Some(SessionKey::new(machine, &self.current.as_ref()?.id))
    }

    fn adopt(&mut self, info: SessionInfo) -> bool {
        let chapter = |info: &SessionInfo| info.assistant.as_ref().map_or(0, |a| a.chapter);
        if self.current.as_ref().is_some_and(|old| {
            chapter(old) > chapter(&info) || (chapter(old) == chapter(&info) && old.id != info.id)
        }) {
            return false;
        }
        if self.current.as_ref().is_none_or(|old| old.id != info.id) {
            self.read = false;
        }
        let previous = info.assistant.as_ref().and_then(|a| a.previous.clone());
        if let Some(previous) = &previous {
            self.chapters.entry(previous.clone()).or_insert(None);
        }
        self.chapters.insert(info.id.clone(), previous);
        self.current = Some(info);
        true
    }
}

impl NamedAssistants {
    pub(crate) fn reset(&mut self) {
        // A mailbox receipt from the retired Hub must not match a new ticket.
        *self = Self {
            serial: self.serial,
            ..Self::default()
        };
    }

    fn ticket(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    pub(crate) fn can_create(&self) -> bool {
        self.machines.values().any(|m| m.connected && m.supported)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn menu_rows(
        &self,
    ) -> impl Iterator<Item = (&Arc<str>, &NamedAssistantId, &Arc<str>)> {
        self.machines
            .iter()
            .filter(|(_, m)| m.connected && m.supported)
            .flat_map(|(machine, m)| {
                m.entries
                    .iter()
                    .map(move |(id, entry)| (machine, id, &entry.title))
            })
    }

    pub(crate) fn selection(&mut self, origin: Origin) {
        if self.selection != Some(origin) {
            self.selection = Some(origin);
            self.intent += 1;
        }
    }

    pub(crate) fn new_intent(&mut self) {
        self.intent += 1;
    }

    pub(crate) fn dialog_open(&self) -> bool {
        self.form.is_some()
    }

    fn entry(&self, who: &Identity) -> Option<&Entry> {
        self.machines.get(&who.machine)?.entries.get(&who.id)
    }

    fn entry_mut(&mut self, who: &Identity) -> Option<&mut Entry> {
        self.machines
            .get_mut(&who.machine)?
            .entries
            .get_mut(&who.id)
    }

    fn registration(&self, who: &Identity) -> Option<u64> {
        let m = self.machines.get(&who.machine)?;
        (m.connected && m.supported).then_some(m.registration)
    }

    fn owns_registration(
        &self,
        machine: &str,
        registration: u64,
        route: Option<&DirectoryRoute>,
    ) -> bool {
        self.machines.get(machine).is_some_and(|m| {
            m.connected && m.registration == registration && m.route.as_ref() == route
        })
    }

    fn for_chapter(&self, key: &SessionKey) -> Option<Identity> {
        let machine = self.machines.get(&key.machine)?;
        let (id, _) = machine
            .entries
            .iter()
            .find(|(_, e)| e.chapters.contains_key(&*key.id))?;
        Some(Identity {
            machine: Arc::clone(&key.machine),
            id: id.clone(),
        })
    }
}

fn owner_matches(info: &SessionInfo, id: &NamedAssistantId) -> bool {
    matches!(info.assistant.as_ref().map(|a| &a.owner), Some(AssistantId::Named(owner)) if owner == id)
}

impl Desk {
    fn named_request<T: Send + 'static>(
        &self,
        receiver: AssistantReply<T>,
        reply: impl FnOnce(Result<T, RequestError>) -> Reply + Send + 'static,
    ) {
        let (inbox, waker) = (self.inbox.clone(), self.cx.waker.clone());
        // Use Desk's mailbox for the receipt, rather than requesting a frame
        // from both the receiver and the mailbox.
        self.wiring.hub().spawn_owned(move |_stop| async move {
            let result = receiver.await.unwrap_or_else(|_| {
                Err(RequestError::new(
                    "the assistant request ended without a reply",
                ))
            });
            inbox.push(Mail::NamedAssistant(Box::new(reply(result))), &waker);
        });
    }

    pub(crate) fn sync_named_assistants(&mut self, ui: &mut Ui) {
        let now = ui.frame_time().now;
        let snap = self.wiring.directory().load();
        let named = &mut self.named_assistants;
        named
            .machines
            .retain(|name, _| snap.machines.iter().any(|m| m.name == *name));
        for machine in &*snap.machines {
            let connected = machine.status == MachineStatus::Connected;
            let name = &machine.name;
            let route = self.wiring.hub().registered_route(name);
            let registration_changed = named
                .machines
                .get(name)
                .is_none_or(|m| m.route != route || m.connected != connected);
            if registration_changed {
                if !connected && let Some(m) = named.machines.get_mut(name) {
                    m.connected = false;
                    continue;
                }
                if !connected {
                    continue;
                }
                let registration = named.ticket();
                let entries = named
                    .machines
                    .remove(name)
                    .filter(|m| m.route == route)
                    .map_or_else(BTreeMap::new, |mut m| {
                        for entry in m.entries.values_mut() {
                            entry.opening = None;
                        }
                        m.entries
                    });
                named.machines.insert(
                    Arc::clone(name),
                    Machine {
                        registration,
                        route,
                        connected,
                        supported: false,
                        unsupported: false,
                        catalog: None,
                        catalog_invalidated: false,
                        next: now,
                        entries,
                    },
                );
            }
        }
        let due: Vec<_> = named
            .machines
            .iter()
            .filter(|(_, m)| m.connected && !m.unsupported && m.catalog.is_none() && m.next <= now)
            .map(|(name, _)| Arc::clone(name))
            .collect();
        for name in due {
            self.ask_named_catalog(name);
        }
        for machine in self.named_assistants.machines.values() {
            if machine.connected && !machine.unsupported && machine.catalog.is_none() {
                ui.request_frame_at(machine.next);
            }
        }
        self.observe_named_chapters();
    }

    fn ask_named_catalog(&mut self, machine: Arc<str>) {
        let ticket = self.named_assistants.ticket();
        let Some(m) = self.named_assistants.machines.get_mut(&machine) else {
            return;
        };
        if !m.connected || m.catalog.is_some() {
            return;
        }
        let registration = m.registration;
        m.catalog = Some(ticket);
        let reply = self
            .wiring
            .hub()
            .assistant_catalog(&machine, Wakes::new(|| {}));
        self.named_request(reply, move |result| {
            Reply::Catalog(machine, registration, ticket, result)
        });
    }

    pub(crate) fn named_assistant_reply(&mut self, now: Time, reply: Reply) {
        match reply {
            Reply::Open(answer) => self.named_assistants.completed.push(answer),
            Reply::Config(who, registration, ticket, answer) => {
                self.named_config_reply(now, who, registration, ticket, answer);
            }
            Reply::Catalog(machine, registration, ticket, answer) => {
                self.collect_named_catalog(now, &machine, registration, ticket, answer);
            }
        }
    }

    fn collect_named_catalog(
        &mut self,
        now: Time,
        machine: &str,
        registration: u64,
        ticket: u64,
        answer: Result<AssistantCatalog, RequestError>,
    ) {
        if !self.named_reply_live(machine, registration) {
            return;
        }
        let Some(m) = self.named_assistants.machines.get_mut(machine) else {
            return;
        };
        if m.catalog != Some(ticket) {
            return;
        }
        m.catalog = None;
        if std::mem::take(&mut m.catalog_invalidated) {
            m.next = now;
            return;
        }
        m.next = now + REFRESH;
        let Ok(rows) = answer else {
            return;
        };
        m.supported = rows.is_some();
        m.unsupported = rows.is_none();
        let rows = rows.unwrap_or_default();
        m.entries
            .retain(|id, _| rows.iter().any(|row| row.config.id == *id));
        for row in rows {
            let id = row.config.id.clone();
            let e = m
                .entries
                .entry(id.clone())
                .or_insert_with(|| Entry::new(row.config.clone()));
            e.config(row.config);
            if let Some(info) = row.current.filter(|info| owner_matches(info, &id)) {
                e.adopt(info);
            }
        }
        self.again = true;
    }

    fn named_reply_live(&self, machine: &str, registration: u64) -> bool {
        let live = self
            .wiring
            .directory()
            .load()
            .machines
            .iter()
            .any(|m| *m.name == *machine && m.status == MachineStatus::Connected);
        live && self.named_assistants.owns_registration(
            machine,
            registration,
            self.wiring.hub().registered_route(machine).as_ref(),
        )
    }

    fn foreground(&self) -> Foreground {
        Foreground {
            origin: (self.panes.command(), self.command_resource()),
            intent: self.named_assistants.intent,
        }
    }

    fn foreground_live(&self, request: Foreground) -> bool {
        self.named_assistants.intent == request.intent
            && self.panes.command() == request.origin.0
            && self.origin_live(request.origin)
            && !self.covered()
            && !self.named_assistants.dialog_open()
    }

    pub(crate) fn open_named_row(&mut self, machine: Arc<str>, id: NamedAssistantId) {
        let who = Identity { machine, id };
        if self.named_assistants.entry(&who).is_none() {
            return;
        }
        self.named_assistants.new_intent();
        let known = self.named_assistants.entry(&who).and_then(|e| {
            let info = e.current.as_ref()?;
            (info.status != "closed")
                .then(|| e.key(&who.machine))
                .flatten()
        });
        if let Some(key) = &known {
            if self.activate_named_move(key) {
                return;
            }
            let read = self.named_assistants.entry(&who).is_some_and(|e| e.read);
            let on = self.assistant_on_screen(key);
            let old = self.tabs.find(key).and_then(|at| self.tabs.get(at));
            if !old.is_some_and(|tab| tab.data.snapshot().closed) && (!read || on) {
                self.show_session(key);
                return;
            }
        }
        self.ask_named_open(who, Some(self.foreground()), None);
    }

    pub(crate) fn continue_named_chapter(&mut self, key: &SessionKey) -> bool {
        let Some(who) = self.named_assistants.for_chapter(key) else {
            return false;
        };
        self.named_assistants.new_intent();
        self.ask_named_open(who, Some(self.foreground()), Some(key.clone()));
        true
    }

    fn ask_named_open(
        &mut self,
        who: Identity,
        foreground: Option<Foreground>,
        from: Option<SessionKey>,
    ) {
        let Some(registration) = self.named_assistants.registration(&who) else {
            if foreground.is_some() {
                self.notify("This assistant's machine is offline".to_owned());
            }
            return;
        };
        let ticket = self.named_assistants.ticket();
        let Some(e) = self.named_assistants.entry_mut(&who) else {
            return;
        };
        if let Some(waiting) = &mut e.opening {
            if foreground.is_some() {
                waiting.foreground = foreground;
                if from.is_some() {
                    waiting.from = from;
                }
            }
            return;
        }
        e.opening = Some(Opening {
            ticket,
            foreground,
            from: from.or_else(|| e.key(&who.machine)),
        });
        let reply =
            self.wiring
                .hub()
                .open_assistant(&who.machine, who.id.clone(), Wakes::new(|| {}));
        self.named_request(reply, move |result| {
            Reply::Open(OpenAnswer {
                who,
                registration,
                ticket,
                result,
            })
        });
        self.again = true;
    }

    pub(crate) fn settle_named_opens(&mut self) {
        for answer in std::mem::take(&mut self.named_assistants.completed) {
            self.settle_named_open(answer);
        }
    }

    fn settle_named_open(
        &mut self,
        OpenAnswer {
            who,
            registration,
            ticket,
            result,
        }: OpenAnswer,
    ) {
        if !self.named_reply_live(&who.machine, registration) {
            return;
        }
        let Some(e) = self.named_assistants.entry_mut(&who) else {
            return;
        };
        let Some(opening) = e.opening.take_if(|opening| opening.ticket == ticket) else {
            return;
        };
        let show = opening.foreground.is_some_and(|f| self.foreground_live(f));
        self.again = true;
        let info = match result {
            Ok(info) if owner_matches(&info, &who.id) => info,
            Ok(_) => {
                if show {
                    self.notify("The server returned a different assistant".to_owned());
                }
                return;
            }
            Err(error) => {
                if show {
                    self.notify(format!("Could not open assistant: {error}"));
                }
                return;
            }
        };
        let to = SessionKey::new(&who.machine, &info.id);
        let incarnation = info.incarnation.clone();
        let previous = info.assistant.as_ref().and_then(|a| a.previous.as_ref());
        let from = opening
            .from
            .filter(|from| {
                *from != to
                    && (self
                        .tabs
                        .find(from)
                        .and_then(|at| self.tabs.get(at))
                        .is_some_and(|tab| {
                            tab.data.facts().facts.assistant.as_ref().is_some_and(
                                |a| matches!(&a.owner,AssistantId::Named(id) if id == &who.id),
                            )
                        })
                        || self.named_assistants.for_chapter(from).as_ref() == Some(&who)
                        || previous.is_some_and(|id| *from.id == *id))
            })
            .or_else(|| previous.map(|id| SessionKey::new(&who.machine, id)));
        if !self
            .named_assistants
            .entry_mut(&who)
            .is_some_and(|e| e.adopt(info))
        {
            return;
        }
        if let Some(m) = self.named_assistants.machines.get_mut(&who.machine) {
            m.catalog_invalidated |= m.catalog.is_some();
        }
        if let Some(from) = from.filter(|from| *from != to && self.tabs.find(from).is_some()) {
            self.queue_named_move(from, to.clone(), incarnation);
            if show && self.tabs.find(&to).is_some() {
                self.show_session(&to);
            }
        } else if show {
            self.show_session(&to);
        }
    }

    fn reconcile_named_tabs(&mut self) -> Vec<(Identity, SessionKey)> {
        let mut moves = Vec::new();
        let mut opens = Vec::new();
        for tab in self.tabs.iter_mut() {
            let Some(machine) = self.named_assistants.machines.get(&tab.key.machine) else {
                continue;
            };
            let snap = Arc::clone(tab.data.facts());
            // older named sessions are absent from the ordinary directory.
            // a replayed header can identify a tab left several sessions behind.
            let header = snap.facts.assistant.as_deref();
            let entry = match header.map(|a| &a.owner) {
                Some(AssistantId::Named(id)) => machine.entries.get(id),
                Some(AssistantId::Default) => None,
                None => machine
                    .entries
                    .values()
                    .find(|e| e.chapters.contains_key(&*tab.key.id)),
            };
            let Some(entry) = entry else { continue };
            tab.data.named_assistant_title = Some(Arc::clone(&entry.title));
            tab.data.assistant = true;
            tab.data.composer.follows_chapters();
            if !machine.connected
                || !machine.supported
                || self
                    .panes
                    .placement(Resource::Session(tab.serial))
                    .is_none()
            {
                continue;
            }
            if entry
                .current
                .as_ref()
                .is_none_or(|info| *tab.key.id == info.id)
                && snap.closed
                && entry.opening.is_none()
                && !tab.data.recovered_assistant
            {
                opens.push((
                    Identity {
                        machine: Arc::clone(&tab.key.machine),
                        id: entry.config.id.clone(),
                    },
                    tab.key.clone(),
                ));
                tab.data.recovered_assistant = true;
            }
            if let Some(info) = &entry.current
                && *tab.key.id != info.id
                && info.status != "closed"
                && info.assistant.as_ref().is_some_and(|a| {
                    a.previous.as_deref() == Some(&*tab.key.id)
                        || (snap.closed && header.is_some_and(|old| old.chapter < a.chapter))
                        || entry.chapters.contains_key(&*tab.key.id)
                })
            {
                moves.push((
                    tab.key.clone(),
                    SessionKey::new(&tab.key.machine, &info.id),
                    info.incarnation.clone(),
                ));
            }
        }
        for (from, to, incarnation) in moves {
            self.queue_named_move(from, to, incarnation);
        }
        opens
    }

    fn observe_named_chapters(&mut self) {
        let mut opens = self.reconcile_named_tabs();
        let workbench = &self.workbench;
        let covered = self.covered();
        for (machine, m) in &mut self.named_assistants.machines {
            for (id, e) in &mut m.entries {
                let Some(key) = e.key(machine) else {
                    continue;
                };
                let Some(tab) = self.tabs.find(&key).and_then(|at| self.tabs.get_mut(at)) else {
                    continue;
                };
                let on = !covered && workbench.is_visible(Resource::Session(tab.serial));
                let snap = tab.data.snapshot();
                let now_read = on
                    && !snap.running
                    && snap.approval.is_none()
                    && snap.question.is_none()
                    && snap.status == ev_live::Status::Live;
                if m.connected
                    && m.supported
                    && e.opening.is_none()
                    && ((e.read && !on) || (now_read && tab.data.check_chapter()))
                {
                    opens.push((
                        Identity {
                            machine: Arc::clone(machine),
                            id: id.clone(),
                        },
                        key,
                    ));
                }
                e.read = now_read;
            }
        }
        // A read/leave probe is best effort. Closed offscreen chapters are
        // reconciled by the passive catalog; don't spin on a refused open.
        for (who, from) in opens {
            self.ask_named_open(who, None, Some(from));
        }
    }

    pub(crate) fn named_identity(&self, key: &SessionKey) -> Option<Identity> {
        self.named_assistants.for_chapter(key)
    }

    pub(crate) fn named_chapter_before(&self, key: &SessionKey) -> Option<SessionKey> {
        let who = self.named_identity(key)?;
        let previous = self
            .named_assistants
            .entry(&who)?
            .chapters
            .get(&*key.id)?
            .as_ref()?;
        Some(SessionKey::new(&key.machine, previous))
    }

    pub(crate) fn named_rows<'a>(
        &'a self,
        active: Option<&'a SessionKey>,
    ) -> impl Iterator<Item = side::Assistant> + Clone + 'a {
        let seen = self.sidebar.seen_index();
        self.named_assistants
            .machines
            .iter()
            .flat_map(move |(machine, m)| {
                m.entries.iter().map(move |(id, e)| {
                    let key = e.key(machine);
                    let on = active.is_some() && active == key.as_ref();
                    let snapshot = key
                        .as_ref()
                        .and_then(|key| self.tabs.find(key))
                        .and_then(|at| self.tabs.get(at))
                        .map(|tab| tab.data.snapshot())
                        .filter(|snap| snap.status == ev_live::Status::Live);
                    let status = if !m.connected {
                        Some(("Offline", role::TEXT_3))
                    } else if e
                        .opening
                        .as_ref()
                        .is_some_and(|open| open.foreground.is_some())
                    {
                        Some(("Opening", role::TEXT_2))
                    } else if let Some(snap) = snapshot {
                        if snap.approval.is_some() {
                            Some(("Approval", role::ACCENT))
                        } else if snap.question.is_some() {
                            Some(("Question", role::QUESTION))
                        } else if snap.running {
                            Some(("Working", role::TEXT_2))
                        } else {
                            None
                        }
                    } else {
                        match e.current.as_ref().map(|info| info.status.as_str()) {
                            Some("approval") => Some(("Approval", role::ACCENT)),
                            Some("question") => Some(("Question", role::QUESTION)),
                            Some("running") => Some(("Working", role::TEXT_2)),
                            _ => None,
                        }
                    };
                    let turn = snapshot
                        .and_then(|snap| {
                            snap.facts
                                .ended
                                .as_ref()
                                .map(|end| end.time.timestamp_millis())
                        })
                        .or_else(|| {
                            e.current
                                .as_ref()?
                                .ended
                                .as_ref()
                                .map(|end| end.time.timestamp_millis())
                        });
                    side::Assistant {
                        id: Some(id.clone()),
                        machine: Arc::clone(machine),
                        title: Arc::clone(&e.title),
                        state: status,
                        active: on,
                        unread: !on
                            && status.is_none()
                            && key
                                .as_ref()
                                .zip(turn)
                                .is_some_and(|(key, ended)| seen.unread_turn(key, ended)),
                    }
                })
            })
    }
}
