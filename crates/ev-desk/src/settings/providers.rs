//! The Providers and Defaults tabs' state: a machine's
//! provider configuration as its server last said it, the edits on
//! screen over it, and what the last call said.
//!
//! The configuration belongs to a machine and applies to new work. On the
//! machine this viewer's own server runs on, connections and logins can
//! be managed; on any other machine they are read-only and only the
//! defaults can be changed. The calls are the hub's
//! (`provider_settings`, `put_provider_settings`, `put_provider_defaults`,
//! `set_provider_auth`); each answer carries the ticket of its ask, so a
//! late answer of a machine the reader left is dropped.
//!
//! An API key is typed in a masked field (`key`). The page keeps no copy
//! of it: when Set key is clicked, the key is copied into the request
//! and into the closure that removes it from an error's words, and both
//! end with the call. The field keeps what was typed until the server
//! says it was saved (then the field and its undo history are cleared)
//! or the reader leaves (a tab, a connection, a machine, the page). A
//! failed or uncertain write keeps it and never sends it again by
//! itself. No message the page shows holds it (see [`redact`]).

use std::sync::Arc;

use ev_live::{ProviderError, Providers as Reply};
use ev_protocol::providers::{AuthSource, CODEX_REALTIME_MODEL, Config, Connection, Defaults};
use ev_ui::TextFieldState;

#[cfg(test)]
mod recovery_duplicate_tests;
#[cfg(test)]
mod recovery_tests;

#[cfg(test)]
#[test]
fn selecting_realtime_keeps_the_servers_model_and_selected_voice() {
    use ev_protocol::providers::{Assignment, CODEX_REALTIME_MODEL, Snapshot};

    {
        let model = CODEX_REALTIME_MODEL;
        let mut snapshot = Snapshot::default();
        snapshot.config.defaults.realtime = Assignment {
            connection: "codex".into(),
            model: model.into(),
            voice: "cove".into(),
            enabled: true,
            ..Assignment::default()
        };
        let expected = snapshot.config.defaults.realtime.clone();
        let mut providers = Providers::default();
        providers.accept(Arc::new(Reply {
            local: true,
            snapshot,
        }));
        providers.choose(3, "codex");
        assert_eq!(providers.form().defaults.realtime, expected);
        assert_eq!(providers.realtime_model, format!("Model: {model}"));
    }
}

#[cfg(test)]
#[test]
fn selecting_unassigned_realtime_uses_the_servers_model() {
    use ev_protocol::providers::{CODEX_REALTIME_MODEL, Snapshot};

    for advertised in [CODEX_REALTIME_MODEL, ""] {
        let mut providers = Providers::default();
        providers.accept(Arc::new(Reply {
            local: true,
            snapshot: Snapshot {
                codex_realtime_model: advertised.into(),
                ..Snapshot::default()
            },
        }));
        providers.choose(3, "codex");
        let realtime = providers.form().defaults.realtime;
        assert_eq!(realtime.connection, "codex");
        assert_eq!(realtime.model, CODEX_REALTIME_MODEL);
        assert!(!realtime.enabled);
    }
}

/// The roles of the Defaults tab: the name shown and the capability a
/// connection needs to serve it.
pub const ROLES: [(&str, &str); 5] = [
    ("Work", "session"),
    ("Background", "text"),
    ("Decisions", "completion-audit"),
    ("Realtime", "realtime"),
    ("Dictation", "transcription"),
];

/// The voices of the Realtime role.
pub const VOICES: [&str; 10] = [
    "", "arbor", "breeze", "cove", "ember", "juniper", "maple", "sol", "spruce", "vale",
];

/// What the words after a save say.
pub const SAVED: &str = "Saved. Applies to new work; running tasks keep their selection.";
/// What a conflict says: the edit stays.
pub const CONFLICT: &str = "Configuration changed on this machine. Your edits are kept. Reload explicitly to discard them, then try again.";

/// What the words say when a key was saved while another was being typed.
pub const KEY_SAVED_EARLIER: &str = "The earlier key was saved. What you typed since is still in the field; click Set key to save that one too.";

/// What the words after a key was saved say.
pub const KEY_SAVED: &str = "Key saved. Applies to new work; running tasks keep their selection.";

/// What an answer is for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A read: the edits are replaced.
    Load,
    /// A write of the edits.
    Save,
    /// A login change.
    Auth,
    /// A key was sent.
    Key,
}

/// What the reader did in either tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// A machine chip.
    Machine(usize),
    /// A connection card.
    Select(usize),
    /// "Add <adapter>", by the catalog's index.
    Add(usize),
    /// "Remove connection".
    Remove,
    /// Automatic or Log out.
    Auth(AuthSource),
    /// "Clear": empties the key field, sending nothing.
    ClearKey,
    /// "Reveal" or "Hide": shows the typed key, or masks it again.
    Reveal,
    /// "Set key": sends what the masked field holds.
    SetKey,
    /// A connection chip of a role.
    Choose(usize, String),
    /// A role's Enabled or Disabled.
    Toggle(usize),
    /// An option or a model chip: sets a role's field.
    Set(usize, usize, String),
    /// Save.
    Save,
    /// Discard edits.
    Discard,
    /// Reload.
    Reload,
}

/// What the cards show, made once for the configuration on screen.
#[derive(Default)]
pub struct Card {
    /// The connection's name.
    pub name: String,
    /// "Configured" or "Not configured".
    pub configured: bool,
    /// Capabilities and login, or the adapter.
    pub detail: String,
    /// What the server says is wrong with it.
    pub problem: String,
}

/// The tabs' state.
// independent facts of the tab, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
pub struct Providers {
    /// The machine whose configuration shows.
    pub machine: Option<String>,
    /// What its server said last.
    pub reply: Option<Arc<Reply>>,
    /// The configuration with the structure edits; the text fields hold
    /// the rest.
    pub draft: Config,
    /// The selected connection's fields: name, URL, models, ID.
    pub conn: [TextFieldState; 4],
    /// The API key being typed: a masked field, cleared when it is saved
    /// and whenever the reader leaves what it was typed for.
    pub key: TextFieldState,
    /// The key field shows what was typed. Reading the key on screen is
    /// the reader's choice for one sitting: it goes with the key.
    pub reveal: bool,
    /// The revision of the field when Set key sent it: the answer clears
    /// the field only if no edit came since.
    pub key_sent: Option<u64>,
    /// The ID of the connection the key was being typed for, noted at
    /// its first edit: the key is dropped when another connection takes
    /// the selection, and a key goes only to this one.
    pub key_for: Option<String>,
    /// The next frame scrolls the page to this offset (a pose).
    pub scroll_to: Option<f32>,
    /// The next frame puts the keyboard in the key field.
    pub focus_key: bool,
    /// Each role's fields: model, effort, budget, voice.
    pub roles: [[TextFieldState; 4]; 5],
    /// The selected connection.
    pub connection: Option<usize>,
    /// A call is out.
    pub busy: bool,
    /// What the last call said, or the page says of the edits.
    pub status: String,
    /// Reload asked for a second click.
    pub confirm_reload: bool,
    /// The edits differ from the server's.
    pub dirty: bool,
    /// A budget is not a whole number.
    pub invalid_budget: bool,
    /// The cards, the add buttons and the audit line, as text.
    pub cards: Vec<Card>,
    /// "Add <adapter>" per adapter of the catalog.
    pub adds: Vec<String>,
    /// "Audit model: ...".
    pub audit: String,
    /// "Model: ..." for the realtime role.
    pub realtime_model: String,
    /// "Environment overrides: ...".
    pub overrides: String,
    asked: bool,
    ticket: u64,
    recovery: Option<Recovery>,
    recovery_notice: Option<&'static str>,
}

pub(crate) struct Recovery {
    pub(crate) machine: Arc<str>,
    pub(crate) connection: Arc<str>,
    ticket: u64,
}

impl Providers {
    pub(crate) fn cancel_recovery(&mut self) {
        self.recovery = None;
    }

    pub(crate) fn recovery_notice(&self) -> Option<&str> {
        self.recovery_notice
    }

    pub(crate) fn set_recovery_notice(&mut self, notice: Option<&'static str>) {
        self.recovery_notice = notice;
    }

    pub(crate) fn recovery_pending(&self) -> bool {
        self.recovery.is_some()
    }

    pub(crate) fn recovery_ticket(&self, machine: &str) -> Option<u64> {
        self.recovery
            .as_ref()
            .filter(|r| {
                self.busy
                    && self.ticket == r.ticket
                    && self.machine.as_deref() == Some(machine)
                    && &*r.machine == machine
            })
            .map(|r| r.ticket)
    }

    pub(crate) fn recover_after_load(
        &mut self,
        machine: Arc<str>,
        connection: Arc<str>,
        ticket: u64,
    ) {
        self.recovery = Some(Recovery {
            machine,
            connection,
            ticket,
        });
    }

    pub(crate) fn take_recovery_load(&mut self, ticket: u64, kind: Kind) -> Option<Recovery> {
        if kind == Kind::Load
            && self.busy
            && self.ticket == ticket
            && self
                .recovery
                .as_ref()
                .is_some_and(|r| r.ticket == ticket && self.machine.as_deref() == Some(&*r.machine))
        {
            self.recovery.take()
        } else {
            None
        }
    }

    fn current_id(&self, index: usize) -> Option<&str> {
        if self.connection == Some(index) {
            Some(self.conn[3].text().trim())
        } else {
            self.draft.connections.get(index).map(|c| c.id.as_str())
        }
    }

    pub(crate) fn guard_recovery(
        &mut self,
        machine: &str,
        connection: &str,
    ) -> Result<(), &'static str> {
        if self.reply.is_some() {
            self.recompute();
        }
        if self.invalid_budget {
            return Err("Correct the invalid Defaults budget before opening connection settings.");
        }
        if self.dirty && self.machine.as_deref() != Some(machine) {
            return Err("Save or discard provider changes before switching machines.");
        }
        if !self.key.is_empty()
            && (self.machine.as_deref() != Some(machine)
                || self.connection.and_then(|i| self.current_id(i)) != Some(connection)
                || self.key_for.as_deref().is_some_and(|id| id != connection))
        {
            return Err("Keep or clear the typed key before selecting another connection.");
        }
        Ok(())
    }

    pub(crate) fn select_recovery(&mut self, connection: &str) -> Result<(), &'static str> {
        if self
            .connection
            .is_some_and(|i| self.current_id(i) == Some(connection))
        {
            return Ok(());
        }
        let mut matching =
            (0..self.draft.connections.len()).filter(|&i| self.current_id(i) == Some(connection));
        let index = matching
            .next()
            .ok_or("That connection is not in this machine's current settings.")?;
        if matching.next().is_some() {
            return Err(
                "More than one connection uses that ID. Choose the intended connection before opening its settings.",
            );
        }
        self.select(index);
        Ok(())
    }
    /// Whether a machine was never asked.
    pub fn needs_load(&self) -> bool {
        !self.asked
    }

    /// Connections and logins can be changed: the machine is the one this
    /// viewer's own server runs on and its server allows it.
    pub fn manage(&self) -> bool {
        self.reply
            .as_ref()
            .is_some_and(|r| r.local && r.snapshot.can_manage)
    }

    /// The defaults can be changed.
    pub fn can_set_defaults(&self) -> bool {
        self.reply
            .as_ref()
            .is_some_and(|r| r.snapshot.can_set_defaults)
    }

    /// Whether leaving would lose an edit or a call is out.
    pub fn blocks_close(&self) -> bool {
        self.busy || self.dirty
    }

    /// Starts a read of `machine`: the ticket the answer must carry.
    /// Switching away from edits is refused.
    pub fn begin_load(&mut self, machine: &str) -> Option<u64> {
        self.asked = true;
        if self.busy {
            return None;
        }
        // no read lands over a draft: Reload asks its own question first
        // and clears the draft when the reader confirmed
        if self.dirty {
            self.status = if self.machine.as_deref() == Some(machine) {
                "Save or discard changes before reloading.".into()
            } else {
                "Save or discard changes before switching machines.".into()
            };
            return None;
        }
        if self.machine.as_deref() != Some(machine) {
            self.dismiss_key();
            // the first machine keeps a connection chosen before it was read
            if self.machine.is_some() {
                self.connection = None;
            }
            self.machine = Some(machine.to_owned());
            self.reply = None;
            self.cards.clear();
        }
        self.busy = true;
        self.ticket += 1;
        Some(self.ticket)
    }

    /// Starts a call that changes the machine's configuration: the ticket.
    pub fn begin_call(&mut self) -> Option<u64> {
        if self.busy {
            return None;
        }
        self.busy = true;
        self.ticket += 1;
        Some(self.ticket)
    }

    /// Empties the key field and its undo history, and hides it again.
    pub fn dismiss_key(&mut self) {
        self.key.clear();
        self.reveal = false;
        self.key_sent = None;
        self.key_for = None;
    }

    /// Takes the answer of a call.
    pub fn answered(&mut self, ticket: u64, kind: Kind, result: Result<Arc<Reply>, ProviderError>) {
        if ticket != self.ticket {
            return;
        }
        self.busy = false;
        if kind == Kind::Load && result.is_err() {
            // a confirmed reload gave up edits that are still on screen
            self.confirm_reload = false;
            if self.reply.is_some() {
                self.recompute();
            }
        }
        match result {
            Ok(reply) => {
                self.accept(reply);
                match kind {
                    Kind::Save => SAVED.clone_into(&mut self.status),
                    // the server has the key that was sent: nothing of it
                    // stays here, unless an edit since made another key
                    Kind::Key => {
                        let edited =
                            !self.key.is_empty() && self.key_sent != Some(self.key.revision());
                        if edited {
                            KEY_SAVED_EARLIER.clone_into(&mut self.status);
                        } else {
                            self.dismiss_key();
                            KEY_SAVED.clone_into(&mut self.status);
                        }
                    }
                    Kind::Load | Kind::Auth => {}
                }
            }
            Err(error) if error.conflict => CONFLICT.clone_into(&mut self.status),
            // the server may have acted: a plain failure would be a lie,
            // and the next Save would conflict with what it did
            // a key's failure never shows the server's own words: they
            // could echo the key in a form no replacement finds
            Err(error) if error.uncertain && kind == Kind::Key => {
                self.status = "The answer was lost. The key may have been saved; Reload to see whether this connection is configured. It is not sent again unless you click Set key.".into();
            }
            Err(error) if kind == Kind::Key => {
                let code = &*error.code;
                let plain = code.len() <= 40
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
                self.status = if code.is_empty() || !plain {
                    "The server refused the key.".into()
                } else {
                    format!("The server refused the key ({code}).")
                };
            }
            Err(error) if error.uncertain => {
                self.status = format!(
                    "{}. The change may have been saved; Reload to see what this machine holds. Your edits stay until you do.",
                    error.message
                );
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    /// Puts the server's configuration on screen, over the edits.
    pub fn accept(&mut self, reply: Arc<Reply>) {
        let connections = &reply.snapshot.config.connections;
        self.connection = self.connection.and_then(|index| {
            self.draft
                .connections
                .get(index)
                .and_then(|old| connections.iter().position(|new| new.id == old.id))
                .or_else(|| (index < connections.len()).then_some(index))
        });
        self.draft = reply.snapshot.config.clone();
        self.reply = Some(reply);
        self.status.clear();
        self.confirm_reload = false;
        self.fill();
        self.fill_connection();
        // the connection at the same place may be another one now
        let selected = self
            .connection
            .and_then(|i| self.draft.connections.get(i))
            .map(|c| c.id.as_str());
        if self
            .key_for
            .as_deref()
            .is_some_and(|id| Some(id) != selected)
        {
            self.dismiss_key();
        }
        self.dirty = false;
        self.invalid_budget = false;
        self.relabel();
    }

    /// The role fields from the draft.
    fn fill(&mut self) {
        let work = &self.draft.defaults.work;
        self.roles[0][0].set_text(&work.model);
        self.roles[0][1].set_text(&work.effort);
        for (fields, a) in self.roles[1..].iter_mut().zip(self.draft.defaults.roles()) {
            fields[0].set_text(&a.model);
            fields[1].set_text(&a.effort);
            fields[2].set_text(&a.budget.to_string());
            fields[3].set_text(&a.voice);
        }
    }

    /// The connection fields from the draft.
    fn fill_connection(&mut self) {
        let c = self.connection.and_then(|i| self.draft.connections.get(i));
        let values = c.map_or_else(Default::default, |c| {
            [
                c.name.clone(),
                c.base_url.clone(),
                c.models.join(", "),
                c.id.clone(),
            ]
        });
        for (field, text) in self.conn.iter_mut().zip(&values) {
            field.set_text(text);
        }
    }

    /// The configuration the screen holds: the draft with the fields
    /// applied.
    pub fn form(&self) -> Config {
        let mut draft = self.draft.clone();
        self.roles[0][0]
            .text()
            .trim()
            .clone_into(&mut draft.defaults.work.model);
        self.roles[0][1]
            .text()
            .trim()
            .clone_into(&mut draft.defaults.work.effort);
        for (fields, a) in self.roles[1..].iter().zip(draft.defaults.roles_mut()) {
            fields[0].text().trim().clone_into(&mut a.model);
            fields[1].text().trim().clone_into(&mut a.effort);
            a.budget = fields[2].text().trim().parse().unwrap_or(0);
            fields[3].text().trim().clone_into(&mut a.voice);
        }
        if let Some(c) = self.connection.and_then(|i| draft.connections.get_mut(i)) {
            self.conn[0].text().trim().clone_into(&mut c.name);
            self.conn[1].text().trim().clone_into(&mut c.base_url);
            c.models = self.conn[2]
                .text()
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect();
            self.conn[3].text().trim().clone_into(&mut c.id);
        }
        draft
    }

    /// Works out whether the screen differs from the server's
    /// configuration, and whether a budget is not a number.
    pub fn recompute(&mut self) {
        self.invalid_budget = self.roles[1..]
            .iter()
            .any(|f| f[2].text().trim().parse::<i64>().is_err());
        self.dirty = self.invalid_budget
            || self
                .reply
                .as_ref()
                .is_some_and(|r| r.snapshot.config != self.form());
        if self.dirty && self.status == SAVED {
            self.status.clear();
        }
    }

    /// Makes the text of the cards and lines for the configuration on
    /// screen. Done when it changes, not every frame.
    pub fn relabel(&mut self) {
        let Some(reply) = self.reply.clone() else {
            return;
        };
        let snap = &reply.snapshot;
        self.cards = self
            .draft
            .connections
            .iter()
            .map(|c| {
                let meta = snap.providers.iter().find(|p| p.id == c.id);
                Card {
                    name: c.name.clone(),
                    configured: meta.is_some_and(|p| p.auth_configured),
                    detail: meta.map_or_else(
                        || c.adapter.clone(),
                        |p| {
                            let caps = p.capabilities.join(", ");
                            if p.auth_source.is_empty() {
                                caps
                            } else {
                                format!("{caps} \u{b7} {}", p.auth_source)
                            }
                        },
                    ),
                    problem: meta.map(|p| p.problem.clone()).unwrap_or_default(),
                }
            })
            .collect();
        self.adds = snap
            .adapters
            .iter()
            .map(|a| format!("Add {}", a.name))
            .collect();
        let decisions = &self.draft.defaults.decisions;
        self.audit = format!(
            "Audit model: {}",
            if decisions.model.is_empty() {
                "Provider default"
            } else {
                &decisions.model
            }
        );
        let model = &self.draft.defaults.realtime.model;
        self.realtime_model = if model.is_empty() {
            String::new()
        } else {
            format!("Model: {model}")
        };
        self.overrides = if snap.overrides.is_empty() {
            String::new()
        } else {
            format!(
                "Environment overrides: {}. Saved defaults below may differ from effective settings.",
                snap.overrides.join(", ")
            )
        };
    }

    /// Selects connection `i`, putting its fields on screen.
    pub fn select(&mut self, i: usize) {
        self.dismiss_key();
        self.draft = self.form();
        self.connection = Some(i);
        self.fill_connection();
    }

    /// Adds a connection of the catalog's adapter `at`, and selects it.
    pub fn add(&mut self, at: usize) {
        let Some(adapter) = self
            .reply
            .as_ref()
            .and_then(|r| r.snapshot.adapters.get(at))
        else {
            return;
        };
        let adapter = adapter.clone();
        self.dismiss_key();
        self.draft = self.form();
        let fixed = matches!(adapter.id.as_str(), "codex" | "claude");
        let mut id = adapter.id.clone();
        if !fixed {
            let mut n = 1;
            while self.draft.connections.iter().any(|c| c.id == id) {
                id = format!("{}-{n}", adapter.id);
                n += 1;
            }
        }
        self.draft.connections.push(Connection {
            id,
            name: adapter.name.clone(),
            adapter: adapter.id.clone(),
            models: adapter.models.clone(),
            ..Connection::default()
        });
        self.connection = Some(self.draft.connections.len() - 1);
        self.fill_connection();
        self.relabel();
    }

    /// Removes the selected connection from the draft; it goes when saved.
    pub fn remove(&mut self) {
        self.dismiss_key();
        self.draft = self.form();
        if let Some(i) = self.connection.take() {
            self.draft.connections.remove(i);
        }
        self.fill_connection();
        self.relabel();
    }

    /// A connection chip of role `role`: the role takes the connection and
    /// the model and effort that go with it.
    pub fn choose(&mut self, role: usize, id: &str) {
        self.draft = self.form();
        let Some(reply) = self.reply.clone() else {
            return;
        };
        let meta = reply.snapshot.providers.iter().find(|p| p.id == id);
        let model = meta
            .and_then(|p| p.models.first())
            .cloned()
            .unwrap_or_default();
        let claude = meta.is_some_and(|p| p.adapter == "claude");
        if role == 0 {
            let work = &mut self.draft.defaults.work;
            id.clone_into(&mut work.connection);
            work.model = model;
            work.effort = if claude { "low".into() } else { String::new() };
            self.fill();
            self.relabel();
            return;
        }
        let a = &mut *self.draft.defaults.roles_mut()[role - 1];
        id.clone_into(&mut a.connection);
        match role {
            3 if a.model.is_empty() => {
                let advertised = &reply.snapshot.codex_realtime_model;
                let model = if advertised.is_empty() {
                    CODEX_REALTIME_MODEL
                } else {
                    advertised
                };
                model.clone_into(&mut a.model);
            }
            3 => {}
            4 => a.model.clear(),
            _ => a.model = model,
        }
        a.effort = if claude && role == 1 {
            "low".into()
        } else {
            String::new()
        };
        if role != 3 {
            a.voice.clear();
        }
        self.fill();
        self.relabel();
    }

    /// Enabled or Disabled of role `role`.
    pub fn toggle(&mut self, role: usize) {
        self.draft = self.form();
        if let Some(a) = role
            .checked_sub(1)
            .and_then(|index| self.draft.defaults.roles_mut().into_iter().nth(index))
        {
            a.enabled = !a.enabled;
        }
        self.relabel();
    }

    /// Discards the edits: the server's configuration again.
    pub fn discard(&mut self) {
        self.dismiss_key();
        if let Some(reply) = self.reply.clone() {
            self.accept(reply);
        }
    }

    /// The defaults to write.
    pub fn defaults(&self) -> Defaults {
        self.form().defaults
    }
}

/// `result` with every place `secret` appears in an error's message
/// replaced by `<key>`: a server may echo what it was given, and the page
/// shows the message. The page calls it with the key it sent; nothing of
/// the secret outlives the call that made the request.
pub fn redact(
    result: Result<Arc<Reply>, ProviderError>,
    secret: &str,
) -> Result<Arc<Reply>, ProviderError> {
    match result {
        Err(error) if !secret.is_empty() && error.message.contains(secret) => Err(ProviderError {
            message: error.message.replace(secret, "<key>").into(),
            ..error
        }),
        other => other,
    }
}
