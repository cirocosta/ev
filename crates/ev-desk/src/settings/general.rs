//! The General tab's form: the edits on screen over the file as it was
//! read (`144c5067:crates/ev-view/src/settings.rs:92`, `workers.rs`).
//!
//! The form is what the reader sees; the snapshot is what is on disk.
//! `dirty` says they differ, worked out when something changed and kept,
//! so a steady frame compares nothing.

use ev_ui::TextFieldState;

use super::store::{Form, SshWorker};

/// The most workers the file may hold.
pub const MOST_WORKERS: usize = 32;

/// One SSH worker's four fields: name, SSH alias, SSH config, socket.
#[derive(Default)]
pub struct WorkerRow {
    /// The fields, in the order of the file's keys.
    pub fields: [TextFieldState; 4],
}

impl WorkerRow {
    fn of(worker: &SshWorker) -> Self {
        let mut row = Self::default();
        for (field, text) in
            row.fields
                .iter_mut()
                .zip([&worker.name, &worker.host, &worker.config, &worker.socket])
        {
            field.set_text(text);
        }
        row
    }

    fn worker(&self) -> SshWorker {
        let [name, host, config, socket] = &self.fields;
        SshWorker {
            name: name.text().to_owned(),
            host: host.text().to_owned(),
            config: config.text().to_owned(),
            socket: socket.text().to_owned(),
        }
    }

    fn is(&self, worker: &SshWorker) -> bool {
        let [name, host, config, socket] = &self.fields;
        name.text() == worker.name
            && host.text() == worker.host
            && config.text() == worker.config
            && socket.text() == worker.socket
    }
}

/// The tab's edits.
// independent switches the reader and the saves set, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
pub struct General {
    /// Notification sounds are off.
    pub sounds_off: bool,
    /// Computer-wide dictation is on.
    pub dictation_on: bool,
    /// The SSH workers.
    pub workers: Vec<WorkerRow>,
    /// The SSH workers section is open.
    pub workers_open: bool,
    /// Why the file's `ssh_workers` cannot be shown; adding a worker
    /// replaces it.
    pub ssh_invalid: Option<String>,
    /// The page asked whether to discard unsaved edits to close.
    pub confirming: bool,
    /// Reload asked for a second click.
    pub reload_confirm: bool,
    /// The last save found the file changed.
    pub conflict: bool,
    /// The form differs from the file.
    pub dirty: bool,
    /// A worker just added: its first field takes the keyboard.
    pub focus_worker: Option<usize>,
}

impl General {
    /// Puts the form back as the file says: what a read, a save and
    /// Discard do.
    pub fn reset(&mut self, saved: &Form) {
        self.sounds_off = saved.sounds_off;
        self.dictation_on = saved.dictation_on;
        self.ssh_invalid.clone_from(&saved.ssh_invalid);
        self.workers = saved.ssh_workers.iter().map(WorkerRow::of).collect();
        self.dirty = false;
    }

    /// Works out whether the form differs from `saved`.
    pub fn recompute(&mut self, saved: Option<&Form>) {
        self.dirty = saved.is_some_and(|saved| {
            self.sounds_off != saved.sounds_off
                || self.dictation_on != saved.dictation_on
                || self.ssh_invalid != saved.ssh_invalid
                || self.workers.len() != saved.ssh_workers.len()
                || self
                    .workers
                    .iter()
                    .zip(&saved.ssh_workers)
                    .any(|(row, worker)| !row.is(worker))
        });
    }

    /// `saved` with the edits applied.
    pub fn form(&self, saved: &Form) -> Form {
        let mut form = saved.clone();
        form.sounds_off = self.sounds_off;
        form.dictation_on = self.dictation_on;
        form.ssh_workers = self.workers.iter().map(WorkerRow::worker).collect();
        form.ssh_invalid.clone_from(&self.ssh_invalid);
        form
    }

    /// Adds an empty worker, when the file may hold one more. Adding
    /// replaces an invalid `ssh_workers` value.
    pub fn add_worker(&mut self) {
        self.ssh_invalid = None;
        if self.workers.len() < MOST_WORKERS {
            self.workers.push(WorkerRow::default());
            self.focus_worker = Some(self.workers.len() - 1);
        }
    }

    /// Removes worker `at`.
    pub fn remove_worker(&mut self, at: usize) {
        self.ssh_invalid = None;
        if at < self.workers.len() {
            self.workers.remove(at);
        }
    }
}
