//! Durable session ownership, execution, recovery, and cursor subscriptions.
mod assistant;
pub use assistant::{
    CatalogEntry as AssistantCatalogEntry, legacy_visible as legacy_session_discoverable,
};
mod background;
mod blobs;
pub mod bugs;
mod context;
mod coordination;
mod delegation;
mod diagrams;
mod remote_children;
mod root_ledger;
pub use remote_children::{PreparedLaunch, RemoteChildren, RemoteHandle, RemotePool};
mod attach;
pub use attach::{Attached, Dormant};
pub use blobs::MAX_BLOB;
mod async_questions;
mod error;
mod files;
pub mod github;
mod goals;
mod input;
mod interval_admission;
mod interval_history;
pub mod interval_runner;
mod interval_target;
pub mod jira;
mod journal;
mod labels;
mod lifecycle;
mod transcript_read;
use lifecycle::CreateIdentity;
mod operations;
mod origins;
mod peers;
#[cfg(feature = "perf")]
#[doc(hidden)]
pub mod perf;
mod planning;
mod pods;
mod prompts;
mod questions;
mod read_budget;
mod runtime;
mod save_attachment;
pub mod schedules;
mod session_update;
pub(crate) use read_budget::ReadBudget;
mod summaries;
pub mod timing;
mod unload;
mod voice;
mod volumes;
pub(crate) use background::AuditBudget;
pub use background::{Background, BackgroundConfig};
pub(crate) use unload::UNLOAD_AFTER;

pub use error::{ErrorCode, Result, SessionError};
use ev_protocol::authority::{AuthoritativeState, text};
use ev_protocol::command::{MetaExpect, SessionGuard, TitleEdit};
pub use ev_protocol::{Change, Decision, Input, MetaChange, Parent, Settings};
use ev_protocol::{TYPE_LIVE, TYPE_TEXT};
pub use files::{SkillRoot, file_version, read_file};
use flume::{Receiver, Sender as SyncSender};
pub use input::Admission;
use interval_admission::IntervalDispatchError;
use journal::{AppendClass, Journal};
use manager_state::ManagerState;
pub(crate) use pods::{Compute, Pods};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Tests and embedded hosts can supply a provider without process-global state.
pub trait RuntimeFactory: Send + Sync {
    fn provider(
        &self,
        settings: &Settings,
    ) -> std::result::Result<Box<dyn ev_provider::Provider>, ev_provider::Error>;
}
impl RuntimeFactory for ev_provider::Factory {
    fn provider(
        &self,
        settings: &Settings,
    ) -> std::result::Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
        self.provider(&settings.provider, &settings.model, &settings.effort)
    }
}
pub type Changed = Arc<dyn Fn(&str, &str) + Send + Sync>;
pub type ArchiveTerminalIdle = Arc<dyn Fn(&Arc<Session>) -> bool + Send + Sync>;
pub type ToolExtensions =
    Arc<dyn Fn(&Session) -> Vec<Arc<dyn ev_tools::ToolExtension>> + Send + Sync>;
#[derive(Clone)]
pub struct Config {
    pub directory: PathBuf,
    pub provider: Arc<ev_provider::Factory>,
    pub runtime: Option<Arc<dyn RuntimeFactory>>,
    pub config_directory: PathBuf,
    pub user_home: PathBuf,
    pub build: String,
    /// The server's `EV_PROMPT_LAB` directory, whose files replace built-in
    /// prompt text; read from the environment once, here.
    pub(crate) prompt_lab: Option<PathBuf>,
    pub(crate) claude_executable: Option<PathBuf>,
    pub(crate) bugs: Option<Arc<bugs::BugService>>,
    #[cfg(test)]
    pub(crate) background_auditor: Option<Arc<background::TestAuditor>>,
    pub changed: Option<Changed>,
    pub(crate) audit_budget: Arc<AuditBudget>,
    pub(crate) read_budget: Arc<ReadBudget>,
    pub tool_extensions: Option<ToolExtensions>,
    pub github: Option<Arc<github::Service>>,
    pub remote_children: Option<Arc<dyn RemoteChildren>>,
    pub schedules: Option<Arc<dyn schedules::Schedules>>,
    pub machine: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// The authoritative owner domain, when configured by the server.
    pub owner_domain: Option<ev_protocol::OwnerDomain>,
    /// Must be nonblocking: called under the session owner to verify no terminal is reserved.
    pub archive_terminal_idle: Option<ArchiveTerminalIdle>,
    /// Where pod sessions' pods run.
    pub(crate) pods: Arc<dyn Pods>,
    /// How long a loaded session stays idle before the background sweep
    /// unloads it.
    pub(crate) unload_after: Duration,
}
impl Config {
    /// Enable administrator-configured named `microvm` pools on a Linux x86-64 server.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub fn configure_microvm_pools(&mut self, state: &Path, compute: Option<&Value>) {
        self.pods = Arc::new(Compute::with_microvm(state, compute));
    }

    pub fn new(directory: PathBuf) -> Self {
        let user_home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let config_directory =
            std::env::var_os("EV_HOME").map_or_else(|| user_home.join(".ev"), PathBuf::from);
        let codex_home =
            std::env::var_os("CODEX_HOME").map_or_else(|| user_home.join(".codex"), PathBuf::from);
        Self {
            directory,
            provider: Arc::new(ev_provider::Factory {
                home: config_directory.clone(),
                codex_home,
                version: env!("CARGO_PKG_VERSION").into(),
                environment: std::env::vars().collect(),
            }),
            runtime: None,
            #[cfg(test)]
            background_auditor: None,
            changed: None,
            audit_budget: Arc::new(AuditBudget::default()),
            read_budget: Arc::new(ReadBudget::default()),
            tool_extensions: None,
            github: None,
            remote_children: None,
            schedules: None,
            machine: None,
            owner_domain: None,
            archive_terminal_idle: None,
            pods: Arc::new(Compute::installed()),
            unload_after: UNLOAD_AFTER,
            config_directory,
            user_home,
            build: env!("CARGO_PKG_VERSION").into(),
            prompt_lab: std::env::var_os("EV_PROMPT_LAB").map(PathBuf::from),
            claude_executable: None,
            bugs: None,
        }
    }
}

/// How many loaded sessions run, wait for a person, or idle, and how
/// many shells those run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loaded {
    pub running: u64,
    pub waiting: u64,
    pub idle: u64,
    pub shells: u64,
}

#[derive(Clone)]
pub struct Manager(Arc<ManagerState>);
impl std::ops::Deref for Manager {
    type Target = ManagerState;
    fn deref(&self) -> &ManagerState {
        &self.0
    }
}
mod manager_state {
    use super::{
        Arc, AtomicBool, AtomicU64, Config, Environment, HashMap, Marks, Mutex, Session, Shared,
        Stamped, attach, delegation, operations, origins, peers, pods, summaries,
    };

    /// What every clone of a [`Manager`](super::Manager) shares.
    pub struct ManagerState {
        pub(crate) config: Arc<Config>,
        pub(super) jira: super::jira::Service,
        pub(crate) sessions: Mutex<HashMap<String, Arc<Session>>>,
        pub(crate) operations: operations::Operations,
        pub(crate) fork_staging: Mutex<()>,
        /// Serializes catalog reads and writes. Holds why each unreadable
        /// assistant could not be read, as last logged.
        pub(crate) assistant_catalog:
            Mutex<HashMap<ev_protocol::assistants::NamedAssistantId, String>>,
        pub(crate) assistant_open: Mutex<()>,
        pub(crate) blob_proofs: Mutex<crate::blobs::Proofs>,
        pub(crate) stopped: AtomicBool,
        /// Summaries of unloaded sessions, kept across restarts.
        pub(crate) summaries: Mutex<summaries::KeptSummaries>,
        /// One listing at a time fills `summaries`; a concurrent one, such as the
        /// background tick at startup, then reads them instead of decoding the
        /// same journals again. It holds the summaries the last listing
        /// shared, which the next shares again while their sources stand.
        pub(crate) listing: Mutex<Shared>,
        /// The sessions whose rows a listing must describe again, noted
        /// where the manager changes what an unloaded session's row is
        /// made from, or whether a session is loaded.
        pub(crate) marks: Arc<Mutex<Marks>>,
        /// When a listing last read the metadata of every journal it kept a
        /// summary for, and the sessions loaded since, whose journals this
        /// manager may have written. Until the next pass, the other kept
        /// summaries stand without a `stat` each: over tens of thousands of
        /// journals those took most of a listing.
        pub(crate) stamped: Mutex<Stamped>,
        /// The directory's journal ids as last read, with its modification
        /// time then and when they were read, and the changes in flight.
        pub(crate) ids: Mutex<super::JournalIds>,
        /// The last `ev compute` listing, and the checks it runs.
        pub(crate) compute: Arc<pods::Listing>,
        /// The environments of sessions unloaded while idle: a session's
        /// journal does not keep its environment, which can hold secrets, so a
        /// reload takes it from here. A restart loses it, as before.
        pub(crate) environments: Mutex<HashMap<String, Arc<Environment>>>,
        /// The environments sessions hold, by a hash of their content.
        /// Sessions with equal ones, as most on one server have, hold the
        /// same copy: a few kilobytes each, loaded or waiting above.
        pub(crate) environment_copies: Mutex<HashMap<u64, Vec<std::sync::Weak<Environment>>>>,
        /// Bumped after anything a listing shows may have changed: a loaded
        /// session's summary or shells, or which sessions are loaded.
        pub(crate) generation: Arc<AtomicU64>,
        /// When a session's summary was last read, in seconds of
        /// [`uptime`]; zero before any read. Shared with every session.
        pub(crate) summaries_read: Arc<AtomicU64>,
        /// What unloaded sessions' viewers and next loads need.
        pub(crate) dormancy: Arc<attach::Dormancy>,
        /// The local children parents follow, on threads they share.
        pub(crate) followers: Arc<delegation::Followers>,
        pub(crate) launches: Arc<delegation::launch::Launches>,
        /// What passive peer reads folded from unloaded journals.
        pub(crate) passive: peers::Passive,
        /// Repository origins `git` reported for session directories.
        pub(crate) origins: origins::Origins,
    }

    impl Drop for ManagerState {
        fn drop(&mut self) {
            self.launches.stop();
        }
    }
}
impl Manager {
    pub fn jira(&self) -> &jira::Service {
        &self.0.jira
    }

    pub fn open(mut config: Config) -> Result<Self> {
        if config.bugs.is_none() {
            config.bugs = Some(bugs::default_service(&config));
        }
        fs::create_dir_all(&config.directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&config.directory, fs::Permissions::from_mode(0o700))?;
        }
        let manager = Self(Arc::new(ManagerState {
            jira: jira::Service::new(&config.config_directory),
            config: Arc::new(config),
            sessions: Mutex::default(),
            operations: operations::Operations::default(),
            fork_staging: Mutex::new(()),
            assistant_catalog: Mutex::default(),
            assistant_open: Mutex::new(()),
            blob_proofs: Mutex::default(),
            stopped: AtomicBool::new(false),
            summaries: Mutex::new(summaries::KeptSummaries {
                pending: true,
                ..summaries::KeptSummaries::default()
            }),
            listing: Mutex::default(),
            marks: Arc::default(),
            stamped: Mutex::default(),
            ids: Mutex::default(),
            compute: Arc::default(),
            environments: Mutex::default(),
            environment_copies: Mutex::default(),
            generation: Arc::default(),
            summaries_read: Arc::default(),
            dormancy: Arc::default(),
            followers: Arc::default(),
            launches: Arc::default(),
            passive: peers::Passive::default(),
            origins: origins::Origins::default(),
        }));
        if manager.config.remote_children.is_some() {
            manager.start_remote_launches()?;
        }
        manager.recover_lifecycle()?;
        // finish volume creations and removals a crash interrupted; later
        // opens of the store skip this so they never race live work.
        manager
            .volume_store()?
            .recover()
            .map_err(error::dirty_as_conflict)?;
        Ok(manager)
    }
    pub fn create(
        &self,
        id: &str,
        cwd: &str,
        environment: Vec<String>,
        settings: Settings,
        parent: Option<Parent>,
    ) -> Result<Arc<Session>> {
        self.create_with_labels(id, cwd, environment, settings, parent, None)
    }

    pub fn create_with_labels(
        &self,
        id: &str,
        cwd: &str,
        environment: Vec<String>,
        settings: Settings,
        parent: Option<Parent>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        let mut description = json!({"id": id, "cwd": cwd, "parent": parent});
        description["settings"] = serde_json::to_value(settings)?;
        if let Some(labels) = labels {
            description["labels"] = json!(labels);
        }
        let session = self.create_raw(description, environment)?;
        self.check_create_identity(&session, &CreateIdentity::Directory { cwd, parent }, labels)?;
        Ok(session)
    }
    /// Create a session, or return the one `id` already names. Discovery,
    /// `git config`, and the journal's creation and first record run
    /// outside the operation lock, under a reservation of `id`.
    #[doc(hidden)]
    pub fn create_raw(&self, description: Value, environment: Vec<String>) -> Result<Arc<Session>> {
        let id = self.check_new(&description)?;
        self.create_with_admission(&id, description, environment, |_| Ok(()))
    }

    /// Prepare a new journal only after reserving its ID. Retries return
    /// the existing journal without running preparation again.
    fn create_with_admission(
        &self,
        id: &str,
        mut description: Value,
        environment: Vec<String>,
        prepare: impl FnOnce(&mut Value) -> Result<()>,
    ) -> Result<Arc<Session>> {
        let parent_id = self.local_parent(&description);
        let (reservation, mut running, parent) = loop {
            let operation = self.admit(id);
            if self.stopped.load(Ordering::Acquire) {
                return Err(SessionError::closed());
            }
            if let Some(session) = self.loaded(id) {
                return Ok(session);
            }
            let reservation = self.operations.reserve(operation, id);
            // file work stays outside the lock. A fence (fork, volumes) may
            // create `id` while this waits for a slot, so check after it;
            // while this runs, no other create, load, or fence adds the
            // journal of `id`.
            let running = reservation.run();
            if self.stopped.load(Ordering::Acquire) {
                return Err(SessionError::closed());
            }
            if let Some(session) = self.loaded(id) {
                return Ok(session);
            }
            if self.path(id).exists() {
                drop(running);
                drop(reservation);
                match self.get(id) {
                    Ok(session) => return Ok(session),
                    // an empty journal a crash left behind was removed.
                    Err(error) if error.code == ErrorCode::NotFound && !self.path(id).exists() => {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            // read the parent on each pass: the one a previous pass loaded
            // may have been archived or unloaded since.
            let mut parent = None;
            if let Some(parent_id) = parent_id {
                parent = self.loaded(parent_id);
                if parent.is_none() {
                    // the load needs a slot of its own; holding this one
                    // could exhaust the bound and deadlock.
                    drop(running);
                    drop(reservation);
                    self.get(parent_id)?;
                    continue;
                }
            }
            break (reservation, running, parent);
        };
        // Preparation and discovery do filesystem work under the slot.
        // The journal needs no bound: each loaded session keeps it open.
        prepare(&mut description)?;
        self.discover(&mut description)?;
        running.leave_slot();
        // the parent's state lock can be held across a sync, so check it
        // while running, as late as possible: archive closes the parent
        // after it releases the fence.
        if let Some(parent) = &parent {
            self.admit_child(parent, &mut description)?;
        }
        let session = self.write_new(id, description, environment)?;
        self.insert_loaded(id, &session);
        drop(running);
        drop(reservation);
        Ok(session)
    }
    /// `create_raw` for a caller that holds the operation fence.
    fn create_raw_locked(
        &self,
        mut description: Value,
        environment: Vec<String>,
    ) -> Result<Arc<Session>> {
        let id = self.check_new(&description)?;
        if let Some(session) = self.loaded(&id) {
            return Ok(session);
        }
        let path = self.path(&id);
        if path.exists() {
            match self.load_locked(&id) {
                Ok(session) => return Ok(session),
                Err(error) if error.code == ErrorCode::NotFound && !path.exists() => {}
                Err(error) => return Err(error),
            }
        }
        let mut parent = None;
        if let Some(parent_id) = self.local_parent(&description) {
            let loaded = self.loaded(parent_id);
            parent = Some(match loaded {
                Some(parent) => parent,
                None => self.load_locked(parent_id)?,
            });
        }
        self.discover(&mut description)?;
        if let Some(parent) = &parent {
            self.admit_child(parent, &mut description)?;
        }
        let session = self.write_new(&id, description, environment)?;
        self.insert_loaded(&id, &session);
        Ok(session)
    }
    /// Refuse a child while its parent is closing or closed.
    fn admit_child(&self, parent: &Session, child: &mut Value) -> Result<()> {
        let (mut labels, explicit) = {
            let parent = lock(&parent.inner);
            if parent.ending() {
                return Err(SessionError::closed());
            }
            // a child with more access would be the way around the parent's mode.
            if parent.state.view.session.settings.permissions == ev_protocol::PERMISSIONS_READ_ONLY
                && text(&child["settings"], "permissions") != ev_protocol::PERMISSIONS_READ_ONLY
            {
                return Err(SessionError::invalid(
                    "a child of a read-only session must be read-only",
                ));
            }
            (
                parent.state.view.effective_labels().into_owned(),
                parent.state.view.explicit_labels().is_some(),
            )
        };
        if child.get("labels").is_none() && (!labels.is_empty() || explicit) {
            // the catalog is read outside the parent's lock.
            self.name_projects(&mut labels);
            child["labels"] = json!(labels);
            child["labels_inherited"] = json!(true);
        }
        Ok(())
    }
    /// The parent session on this server that a new session's description
    /// names, if any: one with no machine, or with this server's own name.
    /// A parent on another machine cannot be read here, so its child is
    /// admitted on the caller's word.
    fn local_parent<'a>(&self, description: &'a Value) -> Option<&'a str> {
        let parent = &description["parent"];
        let machine = text(parent, "machine");
        (parent.is_object()
            && (machine.is_empty()
                || machine.eq_ignore_ascii_case(&peers::machine_name(&self.config))))
        .then(|| text(parent, "session"))
    }
    /// Check a new session's description; returns its id.
    fn check_new(&self, description: &Value) -> Result<String> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let id = text(description, "id").to_owned();
        validate_id(&id)?;
        let cwd = text(description, "cwd");
        if !Path::new(cwd).is_absolute() {
            return Err(SessionError::invalid(
                "session directory must be an existing absolute directory",
            ));
        }
        if !ev_protocol::valid_permissions(text(&description["settings"], "permissions")) {
            return Err(SessionError::invalid(
                "permissions must be ask, full-access or read-only",
            ));
        }
        if description["parent"].is_object() {
            validate_id(text(&description["parent"], "session"))?;
            if text(&description["parent"], "call").is_empty() {
                return Err(SessionError::invalid("parent needs a call id"));
            }
        }
        Ok(id)
    }
    /// Only a new journal needs its workspace to still exist. A retry
    /// can recover the original session after the directory has gone.
    fn discover(&self, description: &mut Value) -> Result<()> {
        if !managed(description) && !Path::new(text(description, "cwd")).is_dir() {
            return Err(SessionError::invalid(
                "session directory must be an existing absolute directory",
            ));
        }
        self.discover_with(description, |cwd| self.origins.origin(cwd))
    }
    /// `discover`, with `origin` answering for the repository.
    fn discover_with(
        &self,
        description: &mut Value,
        origin: impl FnOnce(&str) -> Option<String>,
    ) -> Result<()> {
        if managed(description) {
            return Ok(());
        }
        let cwd = text(description, "cwd").to_owned();
        if description.get("instructions").is_none() {
            let discovery = ev_store::instructions::discover(
                Path::new(&cwd),
                &self.config.user_home,
                &self.config.config_directory,
            )
            .map_err(crate::error::dirty_as_invalid)?;
            description["instructions"] = json!(discovery.instructions);
            description["instruction_sources"] = json!(discovery.instruction_sources);
            let skills = ev_tools::skills::discover(
                Path::new(&cwd),
                &self.config.user_home,
                &self.config.config_directory,
                false,
            );
            description["skills"] = json!(skills.catalog);
            for warning in skills.warnings {
                let instructions = text(description, "instructions").to_owned();
                description["instructions"] = json!(format!(
                    "{instructions}\nSkill discovery warning (skipped): {warning}"
                ));
            }
        }
        if description.get("repository").is_none()
            && let Some(origin) = origin(&cwd)
        {
            description["repository"] = json!(ev_store::project::normalize_repository(&origin));
        }
        Ok(())
    }
    /// Create the journal of `id` and record its session; the caller holds
    /// the fence or a reservation of `id`.
    fn write_new(
        &self,
        id: &str,
        mut description: Value,
        environment: Vec<String>,
    ) -> Result<Arc<Session>> {
        description["incarnation"] = json!(new_id());
        // noted after the first record, which lands before the generation
        // moves: until then a listing reads the directory, and its test
        // check knows the journal may still fold differently.
        let change = self.journal_change();
        let journal = Journal::create(&self.path(id))?;
        let session = Session::new(self, journal, environment);
        {
            let mut owner = lock(&session.inner);
            session.append(
                &mut owner,
                "session",
                "session",
                description,
                AppendClass::Normal,
            )?;
        }
        change.note(id, true);
        Ok(session)
    }
    /// The loaded session `id`, loading it if needed. The journal is read,
    /// replayed, and recovered outside the operation lock, under a
    /// reservation of `id`.
    pub fn get(&self, id: &str) -> Result<Arc<Session>> {
        validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            return Ok(session);
        }
        let operation = self.admit(id);
        if let Some(session) = self.loaded(id) {
            return Ok(session);
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let reservation = self.operations.reserve(operation, id);
        let running = reservation.run();
        // a fence (fork, delete) may have loaded `id` while this waited for
        // a slot.
        if let Some(session) = self.loaded(id) {
            return Ok(session);
        }
        let session = self.open_and_publish(id);
        drop(running);
        drop(reservation);
        session
    }

    /// Load under a running reservation or the exclusive operation fence.
    fn open_and_publish(&self, id: &str) -> Result<Arc<Session>> {
        let session = self.open_session(id)?;
        self.publish_loaded(id, &session)?;
        Ok(session)
    }
    /// The operation fence for lifecycle work: no create or load runs
    /// while it is held. The `perf` feature counts the wait.
    fn operation(&self) -> operations::Operation<'_> {
        #[cfg(feature = "perf")]
        let started = std::time::Instant::now();
        let operation = self.operations.fence();
        #[cfg(feature = "perf")]
        perf::counters::operation(started.elapsed());
        operation
    }
    /// The operation lock for a create or load of `id`. The `perf`
    /// feature counts the wait.
    fn admit(&self, id: &str) -> operations::Operation<'_> {
        #[cfg(feature = "perf")]
        let started = std::time::Instant::now();
        let operation = self.operations.admit(id);
        #[cfg(feature = "perf")]
        perf::counters::operation(started.elapsed());
        operation
    }
    /// `get` for a caller that holds the operation fence.
    fn load_locked(&self, id: &str) -> Result<Arc<Session>> {
        let session = self.open_session(id)?;
        self.publish_loaded(id, &session)?;
        Ok(session)
    }
    /// Open, replay, and recover the journal of `id`.
    fn open_session(&self, id: &str) -> Result<Arc<Session>> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let path = self.path(id);
        let (journal, state) = match self.open_managed_journal(id) {
            Ok(opened) => opened,
            Err(_) if matches!(path.try_exists(), Ok(false)) => {
                return Err(SessionError::not_found());
            }
            Err(error) => return Err(error),
        };
        if journal.is_empty() {
            drop(journal);
            let change = self.journal_change();
            fs::remove_file(self.path(id))?;
            change.note(id, false);
            return Err(SessionError::not_found());
        }
        // a session unloaded while idle keeps its environment.
        let kept = lock(&self.environments).get(id).cloned();
        let environment =
            kept.unwrap_or_else(|| self.share_environment(std::env::vars().collect()));
        let session = Session::with_environment(self, journal, environment);
        {
            let mut owner = lock(&session.inner);
            owner.state = state;
            self.refresh_assistant(&mut owner.state.session);
            // a session unloaded while idle keeps its controller.
            owner.controller = self.dormancy.controller(id);
            if text(&owner.state.session, "id") != id {
                return Err(SessionError::invalid(
                    "journal session id does not match its filename",
                ));
            }
            if owner.state.session["companion"].is_object() {
                return Err(SessionError::not_found());
            }
            if owner.state.delete.is_some() {
                return Err(SessionError::closed());
            }
            session.recover(&mut owner)?;
            // A recovered pod can contain writes from before the server stopped.
            // Copy its workspace before a read-only turn can leave it idle again.
            if owner.state.workspace_ready() && pods::session_pod(&owner.state.session).is_some() {
                session.pod_pending.store(true, Ordering::Release);
            }
        }
        Ok(session)
    }
    /// Make a recovered session visible, then resume its children and
    /// bug reports.
    fn publish_loaded(&self, id: &str, session: &Arc<Session>) -> Result<()> {
        if lock(&session.inner)
            .state
            .view
            .delegations()
            .iter()
            .any(|child| !child.machine.is_empty() && !child.terminal())
        {
            self.start_remote_launches()?;
        }
        session.capture_recovered_stops();
        self.insert_loaded(id, session);
        lock(&self.environments).remove(id);
        session.resume_delegations();
        if let Some(service) = &self.config.bugs {
            service.resume(session)?;
        }
        // a terminal result can survive a crash before its follower opens
        // the delivery turn; reload does not start followers for those children.
        session.start_turn();
        self.resume_preparation(session);
        Ok(())
    }
    /// The loaded session `id`. The map's lock is released before this
    /// returns: looked up in an `if let`, the guard would live through the
    /// block, and every other lookup would wait for whatever the block
    /// waits for, such as that session's lock during a sync.
    pub(crate) fn loaded(&self, id: &str) -> Option<Arc<Session>> {
        lock(&self.sessions).get(id).cloned()
    }
    /// Read a durable event without loading a dormant session or folding its journal.
    pub fn loaded_event(&self, id: &str, seq: u64) -> Result<Option<Value>> {
        validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            return Ok(session.event(seq));
        }
        if self.path(id).try_exists()? {
            return Err(SessionError::unavailable("the session is not loaded"));
        }
        Err(SessionError::not_found())
    }
    /// The copy of `environment` that sessions with an equal one hold, or
    /// `environment` as the first of them.
    fn share_environment(&self, environment: Environment) -> Arc<Environment> {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(&environment);
        let mut copies = lock(&self.environment_copies);
        if let Some(copy) = copies
            .get(&hash)
            .into_iter()
            .flatten()
            .filter_map(std::sync::Weak::upgrade)
            .find(|copy| **copy == environment)
        {
            return copy;
        }
        // a weak reference holds its allocation: those no session holds go.
        copies.retain(|_, held| {
            held.retain(|copy| copy.strong_count() > 0);
            !held.is_empty()
        });
        let environment = Arc::new(environment);
        copies
            .entry(hash)
            .or_default()
            .push(Arc::downgrade(&environment));
        environment
    }
    /// Note that the listing row of `id` may have changed in a way the
    /// row itself does not show: call it before moving the generation.
    pub(crate) fn mark(&self, id: &str) {
        lock(&self.marks).note(id);
    }
    fn insert_loaded(&self, id: &str, session: &Arc<Session>) {
        // pin plain local directories before the session can run a turn.
        // managed roots may not exist yet; pin those after workspace verification.
        let cwd = {
            let owner = lock(&session.inner);
            let description = &owner.state.session;
            (!managed(description)
                && !description["discovery"].is_object()
                && !description["pod"].is_object()
                && !owner.state.closed)
                .then(|| PathBuf::from(text(description, "cwd")))
        };
        if let Some(cwd) = cwd {
            let _ = save_attachment::WorkspaceRoot::pinned(&session.attachment_root, &cwd);
        }
        lock(&self.stamped).loaded.insert(id.to_owned());
        lock(&self.sessions).insert(id.to_owned(), session.clone());
        // a listing between the two lines above stamps anew and lists the
        // session unloaded; one after a delete and a create of this id may
        // still hold the session that went. either row is described again.
        self.mark(id);
        self.generation.fetch_add(1, Ordering::Release);
        self.release_parked(id);
    }
    /// A number that changes after anything `list` shows of a loaded
    /// session, or which sessions are loaded, may have changed. Changes
    /// to journal files made outside this manager do not move it.
    pub fn listing_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub fn describe(&self, id: &str) -> Result<Value> {
        self.describe_kept(id)
            .unwrap_or_else(|| self.describe_folded(id))
    }
    /// Session `id`'s entry of the listing, without listing the others.
    /// Unlike [`Self::describe`], a damaged journal answers the row the
    /// listing keeps for it.
    pub fn listed(&self, id: &str) -> Result<Arc<Value>> {
        match self.describe_kept_as(id, false, None) {
            Some(summary) => summary.map(|(summary, _)| summary),
            None => self.describe_cold(id).map(|(_, summary)| summary),
        }
    }
    /// A loaded session's summary, or what is kept for the journal as it
    /// is now. `None` when only a fold can tell, without reading the
    /// journal's metadata when nothing is kept for it.
    fn describe_kept(&self, id: &str) -> Option<Result<Value>> {
        let summary = self.describe_kept_as(id, false, None)?;
        Some(summary.and_then(|(summary, _)| {
            // a damaged journal's row answers as its fold did.
            match summary.get("damaged").and_then(Value::as_str) {
                Some(damage) => Err(SessionError::invalid(damage)),
                None => Ok(Arc::unwrap_or_clone(summary)),
            }
        }))
    }
    /// [`Self::describe_kept`], taking the kept summary as it stands when
    /// `trusted`, without reading the journal's metadata, and sharing the
    /// summary `shared` holds while what it was made from stands.
    fn describe_kept_as(
        &self,
        id: &str,
        trusted: bool,
        mut shared: Option<&mut Shared>,
    ) -> Option<Result<(Arc<Value>, Head)>> {
        if let Err(error) = validate_id(id) {
            return Some(Err(error));
        }
        if let Some(session) = self.loaded(id) {
            // read before the summary: a change between them re-describes
            // the session next time rather than going unseen.
            let version = session.summary_version.load(Ordering::Acquire);
            let shells = session.running_shells();
            let source = Source::Loaded {
                session: Arc::downgrade(&session),
                version,
                shells,
            };
            if let Some(shared) = shared.as_mut().and_then(|s| s.get(id, &source)) {
                return Some(Ok(shared));
            }
            // The row and its reuse key must carry the same observation.
            let summary = Arc::new(session.info_with_shells(shells));
            let head = match shared {
                Some(shared) => shared.put(id, source, &summary),
                None => head(&summary),
            };
            return Some(Ok((summary, head)));
        }
        if !self.summaries().map.contains_key(id) {
            return None;
        }
        let stamp = if trusted {
            None
        } else {
            match journal_stamp(&self.path(id)) {
                Ok(stamp) => Some(stamp),
                Err(error) => return Some(Err(error)),
            }
        };
        // the viewers following it without keeping it loaded.
        let watchers = self.dormancy.watchers(id);
        let summaries = self.summaries();
        let (kept, summary) = summaries
            .map
            .get(id)
            .filter(|(previous, _)| stamp.as_ref().is_none_or(|stamp| previous == stamp))?;
        let source = Source::Kept {
            stamp: kept.clone(),
            watchers: watchers as u64,
        };
        if let Some(shared) = shared.as_mut().and_then(|s| s.get(id, &source)) {
            return Some(Ok(shared));
        }
        let summary = summary.clone();
        drop(summaries);
        let summary = watched(summary, watchers);
        let head = match shared {
            Some(shared) => shared.put(id, source, &summary),
            None => head(&summary),
        };
        Some(Ok((summary, head)))
    }
    /// Fold the journal of `id` into its summary, and keep it.
    fn describe_folded(&self, id: &str) -> Result<Value> {
        self.fold_summary(id)
            .map(|(_, summary)| Arc::unwrap_or_clone(summary))
    }
    /// [`Self::describe_folded`], with the stamp of the journal it folded.
    fn fold_summary(&self, id: &str) -> Result<(String, Arc<Value>)> {
        let stamp = journal_stamp(&self.path(id))?;
        let mut state = AuthoritativeState::default();
        // retained records keep their lines, as a load's do, rather than
        // copies of the decoded messages.
        Journal::fold(&self.path(id), |text, line| {
            state.apply_text(text, &line).map_err(SessionError::from)
        })?;
        if text(&state.session, "id") != id
            || state.session["companion"].is_object()
            || state.delete.is_some()
        {
            return Err(SessionError::not_found());
        }
        let summary = Arc::new(summarize_durable(&state));
        let mut summaries = self.summaries();
        summaries
            .map
            .insert(id.to_owned(), (stamp.clone(), summary.clone()));
        summaries.changed = true;
        drop(summaries);
        self.mark(id);
        Ok((stamp, watched(summary, self.dormancy.watchers(id))))
    }
    /// A session's durable records.
    #[cfg(test)]
    pub fn raw_events(&self, id: &str) -> Result<Vec<Value>> {
        validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            return Ok(session.events());
        }
        Journal::snapshot(&self.path(id))
    }
    pub fn list(&self) -> Result<Vec<Value>> {
        Ok(self
            .list_shared()?
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect())
    }
    /// The listing as `list` gives it, with each summary shared: one that
    /// did not change since the last listing is the same allocation.
    pub fn list_shared(&self) -> Result<Vec<Arc<Value>>> {
        self.list_with(false, false)
    }
    /// Legacy discovery keeps its pre-catalog visibility and ordering.
    pub fn list_legacy_shared(&self) -> Result<Vec<Arc<Value>>> {
        self.list_with(false, true)
    }
    /// The listing as `list` gives it, built without the summaries the
    /// last one shared: what a shared listing must equal, for checks.
    pub fn list_fresh(&self) -> Result<Vec<Value>> {
        Ok(self
            .list_with(true, false)?
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect())
    }
    fn list_with(&self, fresh: bool, legacy: bool) -> Result<Vec<Arc<Value>>> {
        let mut list = Vec::new();
        let mut heads = Vec::new();
        for described in self.describe_journals_with(fresh)?.1 {
            match described {
                Ok((summary, head)) => {
                    if legacy && !assistant::legacy_visible(&summary) {
                        continue;
                    }
                    list.push(summary);
                    heads.push(head);
                }
                // an invalid entry here is no regular file, so not a journal.
                Err(e)
                    if e.code == ErrorCode::NotFound
                        || e.code == ErrorCode::Closed
                        || e.code == ErrorCode::Invalid => {}
                Err(e) => return Err(e),
            }
        }
        // newest first, by the head of each time: reading a time out of
        // its summary is a cache miss or two per session, a quarter of a
        // listing of thousands.
        let mut order: Vec<usize> = (0..list.len()).collect();
        order.sort_by(|a, b| {
            heads[*b].cmp(&heads[*a]).then_with(|| {
                if heads[*a].1 < LONGER {
                    return std::cmp::Ordering::Equal;
                }
                text(&list[*b], "updated").cmp(text(&list[*a], "updated"))
            })
        });
        Ok(order.into_iter().map(|at| list[at].clone()).collect())
    }
    /// Describe every journal in the directory, by id, and keep the
    /// summaries for the next start.
    fn describe_journals(&self) -> Result<(Arc<Vec<String>>, Summaries)> {
        let (ids, described) = self.describe_journals_with(false)?;
        let described = described.into_iter().map(|d| d.map(|(summary, _)| summary));
        Ok((ids, described.collect()))
    }
    /// [`Self::describe_journals`], sharing nothing from the last listing
    /// when `fresh`.
    fn describe_journals_with(&self, fresh: bool) -> Result<(Arc<Vec<String>>, Described)> {
        let ids = self.journal_ids()?;
        let mut listing = lock(&self.listing);
        // a change noted before this is marked before it: the marks and
        // loads taken below hold it.
        #[cfg(test)]
        let generation = self.generation.load(Ordering::Acquire);
        #[cfg(test)]
        let changing = lock(&self.ids).changing;
        let started = Instant::now();
        let mut stamped = lock(&self.stamped);
        let trusted = stamped.at.is_some_and(|at| at.elapsed() < RESTAMP_EVERY);
        let loaded = if trusted {
            std::mem::take(&mut stamped.loaded)
        } else {
            stamped.loaded.clear();
            HashSet::new()
        };
        drop(stamped);
        let mut unshared = Shared::default();
        let shared = if fresh { &mut unshared } else { &mut *listing };
        // taken before any row is described: a change after this is noted
        // again, for the next listing.
        let marks = (!fresh).then(|| std::mem::take(&mut *lock(&self.marks)));
        let last = marks
            .as_ref()
            .filter(|marks| trusted && !marks.all)
            .and_then(|_| shared.last.take())
            .filter(|last| last.stamped == lock(&self.stamped).at);
        let changed = last.is_some();
        let untrusted = |id: &str| !trusted || loaded.contains(id);
        // the sessions noted, and those whose kept summaries are read
        // again until the next stamp, each in order.
        let mut noted: Vec<&str> = marks
            .iter()
            .flat_map(|marks| &marks.ids)
            .map(String::as_str)
            .collect();
        noted.sort_unstable();
        let mut restamped: Vec<&str> = loaded.iter().map(String::as_str).collect();
        restamped.sort_unstable();
        let last = last.map(|last| (last, &noted[..], &restamped[..]));
        let (described, rows) = self.describe_all(&ids, |id| !untrusted(id), shared, last);
        let mut stamped = lock(&self.stamped);
        if trusted {
            stamped.loaded.extend(loaded.iter().cloned());
        } else {
            stamped.at = Some(started);
        }
        if !fresh {
            // the rows stand for the stamp they were described under.
            shared.last = Some(Last::of(&ids, &described, rows, shared, stamped.at));
        }
        drop(stamped);
        // in tests, a listing that described only what changed is held to
        // one that describes everything, unless something moved meanwhile:
        // the generation, or a journal being created, whose records land
        // before its first move.
        #[cfg(test)]
        if changed {
            let (full, _) =
                self.describe_all(&ids, |id| !untrusted(id), &mut Shared::default(), None);
            if self.generation.load(Ordering::Acquire) == generation
                && changing == 0
                && lock(&self.ids).changing == 0
            {
                for ((id, part), full) in ids.iter().zip(&described).zip(&full) {
                    let same = match (part, full) {
                        (Ok((part, _)), Ok((full, _))) => part == full,
                        (Err(part), Err(full)) => part.code == full.code,
                        _ => false,
                    };
                    assert!(same, "session {id} lists differently described anew");
                }
            }
        }
        #[cfg(not(test))]
        let _ = changed;
        let snapshot = summaries::snapshot(&mut self.summaries(), &ids);
        drop(listing);
        // written unlocked: an unload takes the summaries under the map
        // and its session's locks.
        if let Some(snapshot) = snapshot {
            snapshot.write(&self.config.directory);
            // the write renames a file in the sessions directory.
            self.directory_changed();
        }
        Ok((ids, described))
    }
    /// The ids of the directory's journals, in order. Reading tens of
    /// thousands of entries takes milliseconds, and a directory's
    /// modification time moves when an entry is added, removed, or
    /// renamed, not when a journal grows: the ids last read stand while
    /// it does. Ids read from a directory at rest stand as long as kept
    /// summaries stand unstamped. Ids read soon after a change, or
    /// changed since by a [`JournalChange`], stand two seconds past their
    /// read: a coarse file clock gives a change within a tick of the last
    /// one the same time, so a journal another process wrote in that tick
    /// shows at the next read. While this manager changes a journal, the
    /// directory is read every time: its time may not show the change.
    pub(crate) fn journal_ids(&self) -> Result<Arc<Vec<String>>> {
        let modified = fs::metadata(&self.config.directory)?.modified()?;
        let mut held = lock(&self.ids);
        if held.changing == 0
            && let Some(kept) = &held.kept
            && kept.modified == modified
            && kept.read.elapsed() < if kept.settled { RESTAMP_EVERY } else { RACY }
        {
            #[cfg(test)]
            assert_eq!(
                *kept.ids,
                self.read_journal_ids()?,
                "the kept journal ids differ from the directory"
            );
            return Ok(kept.ids.clone());
        }
        let began = std::time::SystemTime::now();
        let ids = Arc::new(self.read_journal_ids()?);
        held.kept = Some(KeptIds {
            modified,
            read: Instant::now(),
            settled: began.duration_since(modified).is_ok_and(|age| age >= RACY),
            ids: ids.clone(),
        });
        Ok(ids)
    }
    fn read_journal_ids(&self) -> Result<Vec<String>> {
        let mut ids: Vec<_> = fs::read_dir(&self.config.directory)?
            .filter_map(std::result::Result::ok)
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .strip_suffix(".jsonl")
                    .filter(|id| valid_id(id))
                    .map(str::to_owned)
            })
            .collect();
        ids.sort();
        Ok(ids)
    }
    /// Note that this manager changed the sessions directory without
    /// adding or removing a journal, as when it writes the kept summaries:
    /// the kept ids stand for the directory as it is now, rather than be
    /// read again at the next listing.
    pub(crate) fn directory_changed(&self) {
        let mut held = lock(&self.ids);
        let modified = fs::metadata(&self.config.directory).and_then(|m| m.modified());
        match (held.kept.as_mut(), modified) {
            (Some(kept), Ok(modified)) => {
                kept.modified = modified;
                kept.settled = false;
            }
            _ => held.kept = None,
        }
    }
    /// Begin a change to a journal of the sessions directory: call it
    /// before the directory gains or loses the journal, and note the
    /// change on what this returns once the directory holds it.
    pub(crate) fn journal_change(&self) -> JournalChange<'_> {
        lock(&self.ids).changing += 1;
        JournalChange {
            manager: self,
            noted: false,
        }
    }
    /// Describe sessions in `ids` order. Kept summaries are served on this
    /// thread; the rest fold their journals on a few threads, since a fold
    /// decodes the whole journal and is CPU bound (1000 cold journals:
    /// 242 ms on one thread, 84 on 4, 61 on 8). A warm listing starts no
    /// threads, and a cold one reads no metadata before its workers do.
    fn describe_all(
        &self,
        ids: &[String],
        trusted: impl Fn(&str) -> bool,
        shared: &mut Shared,
        last: Option<(Last, &[&str], &[&str])>,
    ) -> (Described, Vec<Option<Row>>) {
        // a pass over every session notes which it saw, to forget the
        // rest; one that takes rows from the last listing sees only some.
        let whole = last.is_none();
        if whole {
            shared.pass += 1;
        }
        let (last, noted, restamped) = last.unwrap_or_default();
        let mut stands = last.rows(noted, restamped);
        let mut described = Vec::with_capacity(ids.len());
        // the rows taken from the last listing, for the next one.
        let mut rows = Vec::with_capacity(ids.len());
        let mut cold = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let row = stands(id);
            let kept = match &row {
                Some(row) => Some(Ok((row.summary.clone(), row.head))),
                None => self.describe_kept_as(id, trusted(id), Some(shared)),
            };
            if kept.is_none() {
                cold.push(index);
            }
            described.push(kept);
            rows.push(row);
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(8)
            .min(cold.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let fold = || {
            let mut folded = Vec::new();
            while let Some(&index) = cold.get(next.fetch_add(1, Ordering::Relaxed)) {
                folded.push((index, self.describe_cold(&ids[index])));
            }
            folded
        };
        let folded = std::thread::scope(|scope| {
            // this thread folds too, so one cold journal starts no thread.
            let helpers: Vec<_> = (1..workers).map(|_| scope.spawn(fold)).collect();
            let mut folded = fold();
            for helper in helpers {
                folded.extend(helper.join().expect("describe worker"));
            }
            folded
        });
        for (index, result) in folded {
            let result = result.map(|(source, summary)| {
                // a fold shares its summary as kept from the stamp it read.
                let head = match source {
                    Some(source) => shared.put(&ids[index], source, &summary),
                    None => head(&summary),
                };
                (summary, head)
            });
            described[index] = Some(result);
        }
        // a journal gone from the directory leaves no summary behind.
        if whole {
            let pass = shared.pass;
            shared.summaries.retain(|_, (seen, ..)| *seen == pass);
        }
        let described = described
            .into_iter()
            .map(|result| result.expect("every journal described"))
            .collect();
        (described, rows)
    }
    /// A journal nothing is kept for: the loaded session's summary, which
    /// is not shared, or a fold of it, shared as kept at the stamp it
    /// read rather than at whatever another thread kept since.
    fn describe_cold(&self, id: &str) -> Result<(Option<Source>, Arc<Value>)> {
        if let Some(session) = self.loaded(id) {
            return Ok((None, Arc::new(session.info())));
        }
        let (stamp, summary) = match self.fold_summary(id) {
            Err(error) if error.code == ErrorCode::Invalid => self.keep_damaged(id, &error)?,
            folded => folded?,
        };
        let source = Source::Kept {
            stamp,
            watchers: summary["watchers"].as_u64().unwrap_or(0),
        };
        Ok((Some(source), summary))
    }
    /// Keep a row for a journal that does not fold, so that one damaged
    /// session does not fail every listing. Until the journal changes,
    /// listings neither fold it again nor repeat the log line. The row
    /// closes the session to whatever acts on listed sessions.
    fn keep_damaged(&self, id: &str, error: &SessionError) -> Result<(String, Arc<Value>)> {
        let path = self.path(id);
        let stamp = journal_stamp(&path)?;
        let updated: chrono::DateTime<chrono::Utc> =
            fs::symlink_metadata(&path)?.modified()?.into();
        eprintln!("ev: session {id} has a damaged journal: {error}");
        // with its watchers, as every later description of the row shows.
        let mut row = json!({"id":id,"cwd":"","status":"closed","title":"Damaged journal",
            "updated":updated,"damaged":error.to_string(),
            "watchers":self.dormancy.watchers(id)});
        if let Some((header, _)) = volumes::passive_volume_header(&path)
            && let Some(description) = header["session"].as_object()
        {
            if let Some(assistant) = description.get("assistant") {
                row["assistant"] = assistant.clone();
            }
        } else {
            row["assistant_discovery_unknown"] = json!(true);
        }
        let row = Arc::new(row);
        self.summaries()
            .map
            .insert(id.to_owned(), (stamp.clone(), row.clone()));
        self.mark(id);
        Ok((stamp, row))
    }
    /// The kept summaries, read from their file on first use rather than
    /// at open: parsing them there delayed startup by about 6 ms per
    /// thousand sessions before the server served anything.
    pub(crate) fn summaries(&self) -> MutexGuard<'_, summaries::KeptSummaries> {
        let mut summaries = lock(&self.summaries);
        if summaries.pending {
            *summaries = summaries::load(&self.config.directory);
        }
        summaries
    }
    /// Keep the listing summary of loaded session `id` for when it is
    /// not loaded: `state` is folded from the journal as it is now, so
    /// the summary is the one `describe` would fold. Call it once the
    /// journal takes no more appends.
    fn cache_summary(&self, id: &str, state: &AuthoritativeState) {
        let Ok(metadata) = fs::symlink_metadata(self.path(id)) else {
            return;
        };
        let summary = Arc::new(summarize_durable(state));
        let mut summaries = self.summaries();
        summaries
            .map
            .insert(id.to_owned(), (stamp(&metadata), summary));
        summaries.changed = true;
    }
    /// Counts the loaded sessions by what they are doing, with the shells
    /// they run, without copying their summaries.
    pub fn loaded_counts(&self) -> Loaded {
        let loaded: Vec<_> = lock(&self.sessions).values().cloned().collect();
        let mut counts = Loaded::default();
        for session in loaded {
            let counted = session.with_summary(|summary| match text(summary, "status") {
                "running" => Some(&mut counts.running),
                "approval" | "question" => Some(&mut counts.waiting),
                "idle" => Some(&mut counts.idle),
                _ => None,
            });
            if let Some(count) = counted {
                *count += 1;
                counts.shells += session.running_shells() as u64;
            }
        }
        counts
    }
    /// The timing histograms, process totals and each loaded session's
    /// turn-thread time by regime and subscriber counts. Under the session
    /// map's lock it briefly takes each session's subscriber list, never
    /// the session's state.
    pub fn timing(&self) -> ev_protocol::timing::Timing {
        let mut timing = timing::snapshot();
        // an id is cloned only for a session that has charged time, counted
        // for a subscriber, or has one.
        timing.sessions = lock(&self.sessions)
            .iter()
            .filter_map(|(id, session)| {
                let turn = session.timing.read();
                let fanout = session.fanout.read();
                let subscribers: Vec<_> = lock(&session.subscribers)
                    .diagnostics
                    .values()
                    .map(|lag| lag.read())
                    .collect();
                (turn != ev_protocol::timing::Regimes::default()
                    || fanout != ev_protocol::timing::Fanout::default()
                    || !subscribers.is_empty())
                .then(|| ev_protocol::timing::SessionTiming {
                    id: id.clone(),
                    turn,
                    worst_sync_ns: Some(session.worst_sync.load(Ordering::Relaxed)),
                    fanout,
                    subscribers,
                })
            })
            .collect();
        timing.sessions.sort_by(|a, b| a.id.cmp(&b.id));
        timing
    }
    pub fn loaded_infos(&self) -> Vec<Value> {
        let loaded: Vec<_> = lock(&self.sessions).values().cloned().collect();
        loaded.into_iter().map(|session| session.info()).collect()
    }
    pub fn loaded_shells(&self) -> BTreeMap<String, Vec<ev_tools::shell::Info>> {
        let loaded: Vec<_> = lock(&self.sessions)
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect();
        loaded
            .into_iter()
            .filter_map(|(id, session)| {
                let shells = session.shells();
                (!shells.is_empty()).then_some((id, shells))
            })
            .collect()
    }
    pub fn shutdown(&self) -> Result<()> {
        self.stopped.store(true, Ordering::Release);
        // launches still waiting resume when their parents load again.
        self.launches.stop();
        self.followers.stop();
        // Let private fork staging clean up before another manager can open this directory.
        #[cfg(test)]
        if let Some(hook) = lifecycle::BEFORE_FORK_STAGING_DRAIN.take() {
            hook();
        }
        drop(lock(&self.fork_staging));
        let operation = self.operation();
        let sessions: Vec<_> = lock(&self.sessions)
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect();
        drop(operation);
        let mut failure = None;
        if let Some(service) = &self.config.bugs
            && let Err(error) = service.shutdown()
        {
            failure = Some(error);
        }
        // Let every session start winding down before waiting on any of them.
        for (_, session) in &sessions {
            session.signal_shutdown(&mut lock(&session.inner));
        }
        for (id, session) in sessions {
            match session.finish_shutdown(lock(&session.inner)) {
                // the next start lists this session without folding it.
                Ok(()) => self.cache_summary(&id, &lock(&session.inner).state),
                Err(error) => failure = Some(error),
            }
        }
        let snapshot = {
            let mut summaries = self.summaries();
            let ids: Vec<_> = summaries.map.keys().cloned().collect();
            summaries::snapshot(&mut summaries, &ids)
        };
        if let Some(snapshot) = snapshot {
            snapshot.write(&self.config.directory);
        }
        if let Some(error) = failure {
            Err(error)
        } else {
            Ok(())
        }
    }
    fn path(&self, id: &str) -> PathBuf {
        self.config.directory.join(format!("{id}.jsonl"))
    }
}

#[derive(PartialEq, Eq)]
enum ResourceCleanup {
    Pending,
    Running,
    Complete,
}

/// The thinking segment a turn has open, which the journal does not keep.
struct OpenThinking {
    segment: String,
    started: std::time::Instant,
    truncated: bool,
    /// Text captured but not journaled yet; the next delta record, or the
    /// segment's end, journals it.
    pending: String,
    /// When the pending text was last due for its record, if it was.
    flushed: Option<std::time::Instant>,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent transient gates for shutdown, saves and delegated replies"
)]
struct Inner {
    state: AuthoritativeState,
    journal: Journal,
    controller: String,
    /// Changes on each control transfer, even if the old client returns.
    controller_revision: u64,
    next_subscriber: u64,
    cancel: Option<Arc<AtomicBool>>,
    turn_goal: Option<String>,
    observed_goal: Option<(String, u64)>,
    forwarding: bool,
    remote_stop_generations: std::collections::HashMap<String, u64>,
    stopping: bool,
    closing: bool,
    // client whose refreshed fence repaired this close on the loaded session
    refreshed_archive_client: Option<String>,
    cascading: bool,
    resource_cleanup: ResourceCleanup,
    saving: bool,
    /// Stops the workspace preparation in progress, which holds `saving`.
    preparing: Option<tokio_util::sync::CancellationToken>,
    broken: Option<SessionError>,
    /// A refused opening has no worker, even if its prefix needs repair.
    opening_refusal: Option<SessionError>,
    partial: String,
    thinking: Option<OpenThinking>,
    recovery_usage: ev_protocol::model::Usage,
    compaction_failed: bool,
    /// The connection whose missing API key failed the running turn: its
    /// worker notes it, and the turn's end records it.
    missing_key: Option<String>,
    /// The open turn carries out a compaction request, so its worker
    /// compacts once and asks the model nothing. It lasts until the turn
    /// ends, so a second request meanwhile is refused.
    compact_turn: bool,
    named_turn_sources: Option<assistant::TurnSources>,
    activity: String,
    decision: Option<bool>,
    answer: Option<Value>,
    environment: Arc<Environment>,
    requests: context::TurnRequests,
    /// The manager dropped this session, so a load may own its journal
    /// again; it appends, publishes, and subscribes nothing.
    unloaded: bool,
}
impl Inner {
    /// Whether the session is closing, stopping or closed, and so refuses new work.
    fn ending(&self) -> bool {
        self.closing || self.stopping || self.state.closed
    }
    /// A close or shutdown waits for `saving`, and a fetch can take minutes.
    fn cancel_preparation(&self) {
        if let Some(preparing) = &self.preparing {
            preparing.cancel();
        }
    }
    /// The session was recorded before its sources, and what was queued for
    /// it has not started: neither a restart nor a failed source drops it.
    fn awaits_first_turn(&self) -> bool {
        self.state.prepares_sources() && self.state.turn.is_none() && self.state.ended.is_none()
    }
}
pub struct Session {
    inner: Mutex<Inner>,
    changed: Condvar,
    /// The turn thread's time by regime, readable without `inner`.
    timing: Arc<timing::Slots>,
    /// The journal's longest sync of written records, in nanoseconds.
    worst_sync: Arc<std::sync::atomic::AtomicU64>,
    /// Subscriber counts, readable without `inner`.
    fanout: Arc<timing::Fanout>,
    /// Keeps them in the process total; each subscription holds it too.
    counted: Arc<timing::Counted>,
    /// Take `inner` first when both locks are needed. Never hold this across
    /// journal I/O: stream teardown takes only this lock.
    subscribers: Mutex<SubscriberRegistry>,
    #[cfg(all(test, feature = "perf"))]
    subscriber_walk: session_perf::SubscriberWalk,
    config: Arc<Config>,
    tools: OnceLock<Arc<ev_tools::ToolSet>>,
    attachment_root: OnceLock<save_attachment::WorkspaceRoot>,
    /// Optional decoder help, used only after releasing the owner lock.
    skill_matches: Mutex<ev_protocol::authority::SkillMatches>,
    blob_lock: Mutex<()>,
    lifecycle: Mutex<()>,
    /// Held while a pod session's workspace is copied into its volume.
    checkpoint: Mutex<()>,
    /// Whether the pod may hold work its volume lacks: a tool ran there, or
    /// a command kept running, since the last copy.
    pod_pending: AtomicBool,
    /// An `ask` of the turn's last tool calls came back with the user's
    /// reply: set where the reply is recorded, taken by the run loop.
    ask_answered: AtomicBool,
    /// Whether an idle pod was deleted after its last copy, so starting it
    /// again loses nothing.
    pod_freed: AtomicBool,
    /// Held to free an idle pod; each pod tool call holds it shared.
    pod_freeing: std::sync::RwLock<()>,
    manager: Mutex<Option<std::sync::Weak<ManagerState>>>,
    /// The followers of the parent that follows this child, and its id.
    follower: Mutex<Option<(std::sync::Weak<delegation::Followers>, String)>>,
    observer_cancel: Arc<Signal>,
    recovered_remote_stops: Mutex<std::collections::HashSet<String>>,
    remote_refill: AtomicBool,
    remote_retry: Mutex<Option<Instant>>,
    /// Listing row version, including watcher membership changes.
    summary_version: AtomicU64,
    /// Version of the cached state, independent of watcher membership.
    state_version: AtomicU64,
    #[cfg(feature = "test-support")]
    skill_root_resolutions: AtomicU64,
    /// The last summary, derived from `inner` at the version it names, so
    /// a listing need not take `inner` while nothing it shows changed.
    summary: Mutex<Option<(u64, Value)>>,
    /// The manager's time of the last read of any session's summary.
    summaries_read: Arc<AtomicU64>,
    /// The manager's listing generation, bumped with `summary_version`.
    generation: Arc<AtomicU64>,
    /// This session, for work a repair starts on a borrowed one.
    me: std::sync::Weak<Session>,
}
struct SubscriberRegistry {
    senders: HashMap<u64, Subscriber>,
    /// Keep reporting lag while a stream drains after sender removal.
    diagnostics: HashMap<u64, Arc<Lag>>,
    /// Last append, claim, active subscribe or active disconnect.
    active: std::time::Instant,
}
/// Count a full queue's loss and decide whether the subscriber stays. A
/// follower needs a fresh snapshot after a missed text delta, live reset,
/// or actual controller change,
/// even if the model stops streaming. Off the path of a frame queued.
#[cold]
fn full(fanout: &timing::Fanout, lag: &Lag, frame: &Published, control_changed: bool) -> bool {
    let kind = text(frame, "type");
    if frame["seq"].as_u64().unwrap_or(0) == 0 && kind != TYPE_LIVE {
        timing::bump(&lag.missed, 1);
        timing::bump(&fanout.dropped, 1);
        if !lag.passive || !(kind == TYPE_TEXT || control_changed) {
            return true;
        }
    }
    // publish the loss count before marking the subscription slow.
    lag.slow.swap(true, Ordering::AcqRel);
    timing::bump(&fanout.removed, 1);
    false
}
/// A durable record or live frame as subscribers receive it.
#[derive(Debug, Clone)]
pub struct Published {
    /// Shared with the journal's retained record and every subscriber.
    pub event: Arc<Value>,
    /// `event` as one NDJSON line, encoded once for all subscribers. For a
    /// durable record these are the journal's own bytes, so live and
    /// replayed copies of a record are the same bytes.
    pub line: bytes::Bytes,
}
impl std::ops::Deref for Published {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.event
    }
}

/// A subscription's queue and its counts, which say whether it lets the
/// session unload: a passive subscriber, such as a viewer, follows the
/// session without keeping it loaded. As small as a queue and a flag, so
/// `publish` walks no more memory per subscriber.
struct Subscriber {
    sender: SyncSender<Published>,
    lag: Arc<Lag>,
}
#[cfg(test)]
impl Subscriber {
    /// A subscriber that keeps its session loaded, with a queue no one reads.
    fn active() -> Self {
        Self {
            sender: flume::bounded(1).0,
            lag: Arc::default(),
        }
    }
}
/// One subscription's own counts, kept for it after the session removes
/// it. `publish` writes them only when its queue is full; its stream
/// writes the attaches again.
#[derive(Default)]
struct Lag {
    id: u64,
    passive: bool,
    /// Transient frames the queue could not take; written under `inner`.
    missed: AtomicU64,
    /// Set before the session removes the subscriber for a full queue,
    /// and read, by read-modify-writes only.
    slow: AtomicBool,
    /// The stream's attaches again before this subscription.
    reattached: AtomicU64,
}
impl Lag {
    /// Each count as it stands; none derives from another.
    fn read(&self) -> ev_protocol::timing::SubscriberTiming {
        ev_protocol::timing::SubscriberTiming {
            id: self.id,
            passive: self.passive,
            fanout: ev_protocol::timing::Fanout {
                dropped: self.missed.load(Ordering::Relaxed),
                removed: u64::from(self.slow.load(Ordering::Relaxed)),
                reattached: self.reattached.load(Ordering::Relaxed),
            },
        }
    }
}
pub struct Subscription {
    /// Durable records after the cursor as journaled, one JSON line each.
    /// The lines share the journal's buffers, so nothing is copied until a
    /// piece is sent; streams forward them without decoding them.
    pub replay: Vec<bytes::Bytes>,
    /// The cursor after `replay`: the number of durable records then.
    pub next: u64,
    pub live: Value,
    /// Live frames cross independent queues without copying their JSON
    /// payloads or encoding them again.
    pub receiver: Receiver<Published>,
    id: u64,
    passive: bool,
    session: std::sync::Weak<Session>,
    lag: Arc<Lag>,
    counted: Arc<timing::Counted>,
}
impl Subscription {
    /// Decode and take the replayed records.
    pub fn take_replay(&mut self) -> Result<Vec<Value>> {
        std::mem::take(&mut self.replay)
            .iter()
            .map(|line| serde_json::from_slice(line).map_err(Into::into))
            .collect()
    }
    /// If the session removed this subscription because its queue was
    /// full, the transient frames the queue could not take. Call it once
    /// the queue has ended: the frames it held arrive first.
    pub fn behind(&self) -> Option<u64> {
        // flume marks the end with a relaxed store, which orders nothing.
        // read-modify-writes of one atomic are ordered, though: had this
        // one come before the removal's, the removal's would read from it,
        // and the end this subscription saw would happen after its own
        // reading of it. So it reads the flag set, and the drops counted
        // before it, without the session, which may be gone.
        self.lag
            .slow
            .fetch_or(false, Ordering::AcqRel)
            .then(|| self.lag.missed.load(Ordering::Relaxed))
    }
    /// Count this subscription as its stream's attach again after the
    /// previous one ended, the stream's `count`th.
    pub fn note_reattach(&self, count: u64) {
        self.lag.reattached.store(count, Ordering::Relaxed);
        self.counted
            .fanout()
            .reattached
            .fetch_add(1, Ordering::Relaxed);
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade() {
            let mut subscribers = lock(&session.subscribers);
            subscribers.diagnostics.remove(&self.id);
            if !self.passive {
                subscribers.active = std::time::Instant::now();
            }
            // Fanout or unload may have removed the sender already.
            if subscribers.senders.remove(&self.id).is_some() {
                session.listing_changed();
            }
        }
    }
}
impl Session {
    /// A session of `manager` on `journal`, with no state yet.
    fn new(manager: &Manager, journal: Journal, environment: Vec<String>) -> Arc<Self> {
        let environment = environment
            .into_iter()
            .filter_map(|s| s.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
            .collect();
        Self::with_environment(manager, journal, manager.share_environment(environment))
    }
    fn with_environment(
        manager: &Manager,
        journal: Journal,
        environment: Arc<Environment>,
    ) -> Arc<Self> {
        let fanout = Arc::new(timing::Fanout::default());
        let worst_sync = journal.worst_sync();
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            inner: Mutex::new(Inner {
                state: AuthoritativeState::default(),
                journal,
                controller: String::new(),
                controller_revision: 0,
                next_subscriber: 0,
                cancel: None,
                turn_goal: None,
                observed_goal: None,
                forwarding: false,
                remote_stop_generations: HashMap::default(),
                stopping: false,
                closing: false,
                refreshed_archive_client: None,
                cascading: false,
                resource_cleanup: ResourceCleanup::Pending,
                saving: false,
                preparing: None,
                broken: None,
                opening_refusal: None,
                partial: String::new(),
                thinking: None,
                recovery_usage: ev_protocol::model::Usage::default(),
                compaction_failed: false,
                missing_key: None,
                compact_turn: false,
                named_turn_sources: None,
                activity: String::new(),
                decision: None,
                answer: None,
                environment,
                requests: context::TurnRequests::default(),
                unloaded: false,
            }),
            changed: Condvar::new(),
            timing: Arc::default(),
            worst_sync,
            fanout: fanout.clone(),
            counted: Arc::new(timing::Counted::new(fanout)),
            subscribers: Mutex::new(SubscriberRegistry {
                senders: HashMap::new(),
                diagnostics: HashMap::new(),
                active: std::time::Instant::now(),
            }),
            #[cfg(all(test, feature = "perf"))]
            subscriber_walk: session_perf::SubscriberWalk::default(),
            config: manager.config.clone(),
            tools: OnceLock::new(),
            attachment_root: OnceLock::new(),
            skill_matches: Mutex::default(),
            blob_lock: Mutex::new(()),
            checkpoint: Mutex::new(()),
            pod_pending: AtomicBool::new(false),
            ask_answered: AtomicBool::new(false),
            pod_freed: AtomicBool::new(false),
            pod_freeing: std::sync::RwLock::new(()),
            lifecycle: Mutex::new(()),
            manager: Mutex::new(Some(Arc::downgrade(&manager.0))),
            follower: Mutex::default(),
            observer_cancel: Arc::default(),
            recovered_remote_stops: Mutex::default(),
            remote_refill: AtomicBool::new(false),
            remote_retry: Mutex::default(),
            summary_version: AtomicU64::new(0),
            state_version: AtomicU64::new(0),
            #[cfg(feature = "test-support")]
            skill_root_resolutions: AtomicU64::new(0),
            summary: Mutex::new(None),
            summaries_read: manager.summaries_read.clone(),
            generation: manager.generation.clone(),
        })
    }
    /// Inject a one-shot journal sync failure in cross-crate tests.
    #[cfg(feature = "test-support")]
    pub fn fail_next_journal_sync(&self) {
        lock(&self.inner).journal.fail_next_sync();
    }
    /// Inject a one-shot journal sync failure for the specified record type.
    #[cfg(feature = "test-support")]
    pub fn fail_journal_sync_for(&self, kind: &'static str) {
        lock(&self.inner).journal.fail_sync_for(kind);
    }
    /// Run a one-shot test hook after the next journal write and before its sync.
    #[cfg(feature = "test-support")]
    pub fn before_next_journal_sync(&self, hook: impl FnOnce() + Send + 'static) {
        lock(&self.inner).journal.before_next_sync(hook);
    }
    /// The log's length, which only grows.
    pub fn last_seq(&self) -> u64 {
        lock(&self.inner).state.last_seq
    }
    pub fn cwd(&self) -> String {
        text(&lock(&self.inner).state.session, "cwd").to_owned()
    }
    /// One durable record, decoded outside the session's lock.
    pub fn event(&self, seq: u64) -> Option<Value> {
        let index = usize::try_from(seq.checked_sub(1)?).ok()?;
        let line = lock(&self.inner).journal.lines().get(index)?.clone();
        Some(journal::decode(&line))
    }
    /// The durable records, decoded outside the session's lock.
    pub fn events(&self) -> Vec<Value> {
        let lines = lock(&self.inner).journal.lines().to_vec();
        lines.iter().map(|line| journal::decode(line)).collect()
    }
    /// The durable records whose lines contain `needle`, as with
    /// `Journal::mentioning`, decoded outside the session's lock.
    pub(crate) fn events_mentioning(&self, needle: &str) -> Vec<Value> {
        let lines = lock(&self.inner).journal.lines().to_vec();
        let finder = memchr::memmem::Finder::new(needle.as_bytes());
        lines
            .iter()
            .filter(|line| finder.find(line).is_some())
            .map(|line| journal::decode(line))
            .collect()
    }
    pub fn shells(&self) -> Vec<ev_tools::shell::Info> {
        let tools = self.tools.get().cloned();
        tools.map_or_else(Vec::new, |tools| tools.shells())
    }
    /// How many of [`Self::shells`] still run.
    pub fn running_shells(&self) -> usize {
        self.tools.get().map_or(0, |tools| tools.running_shells())
    }
    /// The row of this session for a create request that asked for
    /// `permissions` and made or found it. An existing id answers with the
    /// session it names and the mode that one started in, so a caller that
    /// asked for read-only must not be handed a session that can write.
    pub fn created(&self, permissions: &str) -> Result<Value> {
        let info = self.info();
        if permissions == ev_protocol::PERMISSIONS_READ_ONLY && info["permissions"] != permissions {
            return Err(SessionError::conflict(
                "session id belongs to a session that is not read-only",
            ));
        }
        Ok(info)
    }
    /// Whether the session has durably closed and takes no new resources.
    pub fn is_closed(&self) -> bool {
        lock(&self.inner).state.closed
    }

    pub fn info(&self) -> Value {
        self.info_with_shells(self.running_shells())
    }
    fn info_with_shells(&self, shells: usize) -> Value {
        // a listing or a client reads it: keep the summary current for
        // the next one.
        self.summaries_read.store(uptime(), Ordering::Relaxed);
        let mut info = self.summary();
        info["shells"] = json!(shells);
        info
    }
    /// This session's id, without a copy of its summary.
    pub(crate) fn id(&self) -> String {
        self.with_summary(|summary| text(summary, "id").to_owned())
    }
    /// The summary of `info` without its running `shells`.
    fn summary(&self) -> Value {
        loop {
            let version = self.state_version.load(Ordering::Acquire);
            let mut summary = self.with_summary(Value::clone);
            // Sample watchers separately so membership changes do not send
            // readers back to `inner` during journal sync. Retry only if
            // the underlying state changed while building the row.
            let watchers = lock(&self.subscribers).senders.len();
            if self.state_version.load(Ordering::Acquire) == version {
                summary["watchers"] = json!(watchers);
                return summary;
            }
        }
    }
    /// Reads the summary, which is reused while its version stands, so a
    /// reader that needs one field copies none of it.
    fn with_summary<T>(&self, read: impl FnOnce(&Value) -> T) -> T {
        let current = self.state_version.load(Ordering::Acquire);
        {
            let kept = lock(&self.summary);
            if let Some((version, summary)) = &*kept
                && *version == current
            {
                return read(summary);
            }
        }
        let owner = lock(&self.inner);
        // changes bump the version under `inner`, so this one is exact.
        let version = self.state_version.load(Ordering::Acquire);
        let summary = summarize(&owner.state, &owner.controller, 0, &owner.activity);
        drop(owner);
        let answer = read(&summary);
        let mut kept = lock(&self.summary);
        if kept.as_ref().is_none_or(|(kept, _)| *kept < version) {
            *kept = Some((version, summary));
        }
        answer
    }
    /// Keeps the summary of `owner` as it stands, unless it is kept
    /// already, so that a reader finds it without `inner`. A journal write
    /// holds `inner` through its sync: called before one and after the
    /// change it makes, this spares a listing a wait of one sync for every
    /// session that is writing. While no summary was read for a while,
    /// as on a server nobody lists, none is kept: the next reader may wait.
    fn keep_summary(&self, owner: &Inner) {
        let read = self.summaries_read.load(Ordering::Relaxed);
        if read == 0 || uptime() - read > SUMMARY_READERS {
            return;
        }
        let version = self.state_version.load(Ordering::Acquire);
        if lock(&self.summary)
            .as_ref()
            .is_some_and(|(kept, _)| *kept == version)
        {
            return;
        }
        let summary = summarize(&owner.state, &owner.controller, 0, &owner.activity);
        *lock(&self.summary) = Some((version, summary));
    }
    /// End delivery; the draining streams remove their diagnostics on drop.
    fn end_subscriptions(&self, _owner: &Inner) {
        let mut subscribers = lock(&self.subscribers);
        subscribers.senders.clear();
        self.listing_changed();
    }
    /// Note a state change under `inner`, after the change.
    fn summary_changed(&self) {
        self.state_version.fetch_add(1, Ordering::Release);
        self.listing_changed();
    }
    /// Invalidate listing rows for state or watcher membership changes.
    fn listing_changed(&self) {
        self.summary_version.fetch_add(1, Ordering::Release);
        self.generation.fetch_add(1, Ordering::Release);
    }
    /// Check before any fallible setup. Recheck under the operation lock.
    pub fn check_incarnation(&self, expected: &str) -> Result<()> {
        input::check_incarnation(
            &lock(&self.inner),
            Some(expected),
            "session_incarnation_mismatch",
        )
    }
    pub fn claim(&self, client: &str) -> Result<()> {
        self.claim_guarded(client, None)
    }
    pub fn claim_guarded(&self, client: &str, expected: Option<&str>) -> Result<()> {
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        refuse_disabled_reclaim(&owner.state)?;
        if owner.cascading {
            return Err(SessionError::conflict("a child stop is in progress"));
        }
        if !claimable(&owner) {
            return Err(SessionError::closed());
        }
        self.claim_locked(&mut owner, client);
        Ok(())
    }
    /// Gives control back, so the next client needs no takeover. Nothing
    /// changes unless `client` holds it: another may have taken it since.
    pub fn release(&self, client: &str, guard: &SessionGuard) -> Result<()> {
        let expected = guard.expected_incarnation.as_deref();
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        if !client.is_empty() && owner.controller == client {
            self.claim_locked(&mut owner, "");
        }
        Ok(())
    }
    fn claim_locked(&self, owner: &mut Inner, client: &str) {
        let changed = owner.controller != client;
        if changed {
            owner.controller_revision += 1;
        }
        client.clone_into(&mut owner.controller);
        lock(&self.subscribers).active = std::time::Instant::now();
        self.summary_changed();
        self.broadcast_live(
            owner,
            frame("control", "control", json!({"client":client})),
            changed,
        );
    }
    pub fn subscribe(self: &Arc<Self>, after: u64) -> Result<Subscription> {
        self.subscribe_as(after, false)
    }
    /// Subscribe without keeping the session loaded or counting as
    /// activity: an unload ends the subscription, after its queued frames.
    pub fn subscribe_passive(self: &Arc<Self>, after: u64) -> Result<Subscription> {
        self.subscribe_as(after, true)
    }
    fn subscribe_as(self: &Arc<Self>, after: u64, passive: bool) -> Result<Subscription> {
        let mut owner = lock(&self.inner);
        // a passive subscriber of a stopping session attaches again once
        // it unloads; a closed session still replays.
        if owner.unloaded || (passive && owner.stopping && !owner.state.closed) {
            return Err(SessionError::closed());
        }
        if !passive {
            lock(&self.subscribers).active = std::time::Instant::now();
        }
        if after > owner.journal.len() as u64 {
            return Err(SessionError::new(
                ErrorCode::Cursor,
                "the session log is shorter than the client's; attach again",
            ));
        }
        // the retained lines share their buffers, so cloning them is cheap.
        let replay = owner.journal.lines()
            [usize::try_from(after).expect("validated replay cursor")..]
            .to_vec();
        let (sender, receiver) = flume::bounded(1024);
        owner.next_subscriber += 1;
        let id = owner.next_subscriber;
        let lag = Arc::new(Lag {
            id,
            passive,
            ..Lag::default()
        });
        // Keep `inner` from the replay snapshot through registration so no
        // publish can slip between them.
        {
            let mut subscribers = lock(&self.subscribers);
            subscribers.diagnostics.insert(id, lag.clone());
            subscribers.senders.insert(
                id,
                Subscriber {
                    sender,
                    lag: lag.clone(),
                },
            );
            self.listing_changed();
        }
        let live = frame(
            "live",
            "live",
            json!({"lineage":owner.journal.lineage,"controller":owner.controller,"status":{"activity":owner.activity},"text":owner.partial}),
        );
        let next = owner.journal.len() as u64;
        drop(owner);
        Ok(Subscription {
            replay,
            next,
            live,
            receiver,
            id,
            passive,
            session: Arc::downgrade(self),
            lag,
            counted: self.counted.clone(),
        })
    }
    pub fn configure(&self, client: &str, change: Change) -> Result<()> {
        self.configure_checked(client, None, |_| Ok(change))
    }
    /// Resolves the change against the current settings under the journal lock.
    /// The resolver must not do I/O or call back into the session.
    pub fn configure_checked(
        &self,
        client: &str,
        expected: Option<&str>,
        resolve: impl FnOnce(&Settings) -> Result<Change>,
    ) -> Result<()> {
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        self.action(&owner, client)?;
        let change = resolve(&owner.state.view.session.settings)?;
        self.append(
            &mut owner,
            "settings",
            "settings",
            serde_json::to_value(change)?,
            AppendClass::Normal,
        )
    }
    pub fn set_meta(&self, client: &str, change: MetaChange) -> Result<()> {
        self.set_meta_if_title(client, change, None).map(drop)
    }
    /// Changes the metadata unless `expected` saw an older edit of a field
    /// it guards, and answers the log's length with any title receipt. A
    /// change under a recorded request answers that record's seq and
    /// receipt, even after a newer edit, so a retry never writes twice.
    pub fn set_meta_if_title(
        &self,
        client: &str,
        mut change: MetaChange,
        expected: Option<&MetaExpect>,
    ) -> Result<(u64, Option<TitleEdit>)> {
        if change.session_authored || change.delegated.is_some() || !change.proposal.is_empty() {
            return Err(SessionError::invalid(
                "metadata authorship is set by the owner",
            ));
        }
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        if !change.request.is_empty() && !ev_protocol::is_lower_hex(&change.request, 32) {
            return Err(SessionError::invalid(
                "request_id needs 32 lowercase hexadecimal characters",
            ));
        }
        if let Some(done) = owner.state.view.meta_requests.get(&change.request) {
            if !done.same_content(&change) {
                return Err(SessionError::conflict(
                    "meta request identity belongs to different content",
                ));
            }
            return Ok((done.seq, done.title_edit.clone()));
        }
        if let Some(expected) = expected {
            let meta = &owner.state.view.meta;
            if expected == &MetaExpect::default() {
                return Err(SessionError::invalid("expect needs a title or a revision"));
            }
            let stale = |revision: Option<u64>, current: u64, changes: bool| {
                changes && revision.is_some_and(|revision| revision != current)
            };
            if expected
                .title
                .as_ref()
                .is_some_and(|title| &meta.title != title)
                || stale(
                    expected.title_revision,
                    meta.title_revision,
                    change.title.is_some(),
                )
            {
                return Err(SessionError {
                    reason: Some("title_revision_mismatch"),
                    ..SessionError::conflict("session title changed; reload before saving")
                });
            }
            if stale(
                expected.description_revision,
                meta.description_revision,
                change.description.is_some(),
            ) {
                return Err(SessionError::conflict(
                    "session description changed; reload before saving",
                ));
            }
        }
        if change
            .title
            .as_ref()
            .is_some_and(|s| s.chars().count() > 200)
            || change
                .description
                .as_ref()
                .is_some_and(|s| s.len() > 16 << 10)
        {
            return Err(SessionError::invalid("session metadata is too long"));
        }
        client.clone_into(&mut change.client);
        let receipt = expected.is_some() || !change.request.is_empty();
        self.append(
            &mut owner,
            "meta",
            "meta",
            serde_json::to_value(&change)?,
            AppendClass::Normal,
        )?;
        let seq = owner.state.last_seq;
        let title = owner.state.view.meta.title.clone();
        Ok((
            seq,
            (receipt && change.title.is_some()).then_some(TitleEdit { seq, title }),
        ))
    }
    pub fn discard(&self, client: &str, input_id: &str) -> Result<()> {
        self.discard_for(client, input_id, "discarded by user")
    }
    pub(crate) fn discard_for(&self, client: &str, input_id: &str, reason: &str) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        // delivered or already discarded input makes a retry succeed.
        if !owner.state.queue().iter().any(|input| input.id == input_id) {
            if owner.state.seen(input_id) {
                return Ok(());
            }
            // the recorded http contract's message.
            return Err(SessionError::invalid("no such input"));
        }
        self.append(
            &mut owner,
            "discard",
            "discard",
            json!({"input":input_id,"reason":reason}),
            AppendClass::Normal,
        )
    }
    /// Validate the whole request before selecting a single-turn or cascade stop.
    pub fn interrupt_command(
        self: &Arc<Self>,
        client: &str,
        command: &ev_protocol::command::Interrupt,
    ) -> Result<()> {
        let turn = command.expect.as_ref().map(|expect| expect.turn.as_str());
        let last_input = command
            .expect
            .as_ref()
            .and_then(|expect| expect.last_input.as_deref());
        if let Some(id) = last_input
            && (id.trim().is_empty()
                || command.expected_incarnation.is_none()
                || command.take_control
                || command.stop_children.is_some())
        {
            return Err(SessionError::invalid(
                "expect.last_input requires a session guard without takeover or child cancellation",
            ));
        }
        if let Some(confirmation) = &command.stop_children {
            if command.expected_incarnation.is_some() {
                return Err(SessionError::invalid(
                    "expected_incarnation cannot be combined with stop_children",
                ));
            }
            if command.take_control {
                return Err(SessionError::invalid(
                    "take_control cannot be combined with stop_children",
                ));
            }
            return self.interrupt_with_children(client, turn, confirmation);
        }
        if turn == Some("") {
            return Err(SessionError::invalid(
                "expect.turn names a turn; omit expect to interrupt whichever runs",
            ));
        }
        self.interrupt_turn(
            client,
            turn.unwrap_or_default(),
            command.take_control,
            command.expected_incarnation.as_deref(),
            last_input,
        )
    }

    pub fn interrupt(&self, client: &str, turn: &str) -> Result<()> {
        self.interrupt_with_control(client, turn, false)
    }

    pub fn interrupt_with_control(
        &self,
        client: &str,
        turn: &str,
        take_control: bool,
    ) -> Result<()> {
        self.interrupt_turn(client, turn, take_control, None, None)
    }

    fn interrupt_turn(
        &self,
        client: &str,
        turn: &str,
        take_control: bool,
        expected_incarnation: Option<&str>,
        last_input: Option<&str>,
    ) -> Result<()> {
        if expected_incarnation.is_some() && turn.trim().is_empty() {
            return Err(SessionError::invalid(
                "expected_incarnation requires expect.turn",
            ));
        }
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected_incarnation, "session_incarnation_mismatch")?;
        if last_input.is_some_and(|id| {
            owner.state.human_shell_turn || !owner.state.view.is_last_delivered_input(id)
        }) {
            return Err(SessionError {
                reason: Some("interrupt_input_changed"),
                ..SessionError::conflict(
                    "the last delivered input changed; reload before interrupting",
                )
            });
        }
        if take_control {
            if turn.is_empty() {
                return Err(SessionError::invalid("take_control requires expect.turn"));
            }
        } else {
            self.action(&owner, client)?;
        }
        if !turn.is_empty() && owner.state.turn.as_deref() != Some(turn) {
            return Err(SessionError::conflict(
                "the turn changed; reload before interrupting",
            ));
        }
        if take_control {
            check_loaded(&owner)?;
            Self::admit_action(&owner, client)?;
            let cancel = owner.cancel.as_ref().ok_or_else(|| {
                SessionError::conflict("the named turn can no longer be interrupted")
            })?;
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if owner.controller != client {
                self.claim_locked(&mut owner, client);
            }
        }
        if owner.cancel.is_some() {
            self.cancel_work(&owner);
        }
        Ok(())
    }
    /// Cancel the turn and wake whatever waits on it.
    fn cancel_work(&self, owner: &Inner) {
        if let Some(cancel) = &owner.cancel {
            cancel.store(true, Ordering::Release);
        }
        self.changed.notify_all();
        self.wake_tools();
    }
    /// Wait until no turn, save or forwarded decision is running.
    fn wait_work_settled<'a>(&'a self, mut owner: MutexGuard<'a, Inner>) -> MutexGuard<'a, Inner> {
        while owner.cancel.is_some() || owner.saving || owner.forwarding {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        owner
    }
    /// Wake tool waits, such as shell observations, and provider calls
    /// to see a cancel flag just set.
    fn wake_tools(&self) {
        if let Some(tools) = self.tools.get() {
            tools.wake();
        }
        ev_provider::wake_cancelled();
    }
    pub fn decide(&self, client: &str, decision: Decision) -> Result<()> {
        self.decide_with_control(client, decision, false)
    }
    pub fn decide_with_control(
        &self,
        client: &str,
        decision: Decision,
        take_control: bool,
    ) -> Result<()> {
        self.decide_with_review(client, decision, take_control, None)
    }
    /// Exact-review approvals require the controller to confirm the full effect.
    /// Old clients can still deny without approving anything unseen.
    pub fn decide_with_review(
        &self,
        client: &str,
        decision: Decision,
        take_control: bool,
        reviewed_effect: Option<&str>,
    ) -> Result<()> {
        let mut owner = lock(&self.inner);
        let transfer = self.admit_with_control(&owner, client, take_control)?;
        let is_pending = |approval: &&Value| text(approval, "id") == decision.approval;
        if !take_control && owner.broken.is_some() {
            // an unreviewed request must not settle an uncertain decision.
            if let Some(approval) = owner.state.approval.as_ref().filter(is_pending) {
                Self::check_decision_review(approval, decision.approved, false, reviewed_effect)?;
            }
            self.repair_storage(&mut owner)?;
        }
        let matches = |e: &Value| {
            text(e, "type") == "decision"
                && text(&e["decision"], "approval") == decision.approval
                && e["decision"]["approved"].as_bool() == Some(decision.approved)
        };
        let Some(approval) = owner.state.approval.as_ref().filter(is_pending) else {
            if owner
                .journal
                .mentioning("\"decision\"")
                .any(|e| matches(&e))
            {
                return Ok(());
            }
            return Err(SessionError::conflict(
                "decision for an approval that does not wait",
            ));
        };
        Self::check_decision_review(approval, decision.approved, take_control, reviewed_effect)?;
        if take_control && owner.broken.is_some() {
            let other_pending = owner.state.question.is_some();
            return self.repair_decision(&mut owner, other_pending, matches);
        }
        let delegated = text(approval, "delegation").to_owned();
        if transfer && !delegated.is_empty() {
            return Err(SessionError::conflict(
                "take control explicitly before deciding a delegated approval",
            ));
        }
        let machine = owner
            .state
            .view
            .delegations()
            .iter()
            .find(|d| d.child == delegated)
            .map(|d| d.machine.clone())
            .unwrap_or_default();
        if !delegated.is_empty() {
            owner.forwarding = true;
            drop(owner);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if machine.is_empty() {
                    self.manager()?
                        .get(&delegated)?
                        .decide("parent", decision.clone())
                } else {
                    let remote =
                        self.config.remote_children.as_ref().ok_or_else(|| {
                            SessionError::unavailable("remote transport unavailable")
                        })?;
                    let handle = RemoteHandle {
                        machine,
                        session: delegated.clone(),
                        client: remote_children::parent_client(&delegated),
                    };
                    remote.decide(&handle, decision.clone(), self.observer_cancel.flag())
                }
            }))
            .map_err(|_| SessionError::unavailable("delegated decision failed internally"))
            .and_then(|result| result);
            owner = lock(&self.inner);
            owner.forwarding = false;
            self.changed.notify_all();
            result?;
            if owner
                .state
                .approval
                .as_ref()
                .is_none_or(|approval| text(approval, "id") != decision.approval)
            {
                return Ok(());
            }
        }
        let approved = decision.approved;
        self.append(
            &mut owner,
            "decision",
            "decision",
            serde_json::to_value(decision)?,
            AppendClass::Normal,
        )?;
        if delegated.is_empty() {
            owner.decision = Some(approved);
        }
        if transfer {
            self.claim_locked(&mut owner, client);
        }
        self.changed.notify_all();
        Ok(())
    }
    fn check_decision_review(
        approval: &Value,
        approved: bool,
        take_control: bool,
        reviewed_effect: Option<&str>,
    ) -> Result<()> {
        if matches!(
            text(approval, "tool"),
            ev_protocol::REQUEST_GOAL_TOOL | ev_protocol::REQUEST_PLAN_MODE_TOOL
        ) {
            if take_control {
                return Err(SessionError::conflict("this approval cannot take control"));
            }
            let effect = text(approval, "effect");
            if approved && (effect.is_empty() || reviewed_effect != Some(effect)) {
                return Err(SessionError::conflict(
                    "confirm the full proposal before approving",
                ));
            }
        }
        Ok(())
    }
    pub fn answer(&self, client: &str, answer: ev_protocol::Answer) -> Result<()> {
        self.answer_with_control(client, answer, false)
    }
    pub fn answer_with_control(
        &self,
        client: &str,
        answer: ev_protocol::Answer,
        take_control: bool,
    ) -> Result<()> {
        self.answer_raw(client, serde_json::to_value(answer)?, take_control)
    }
    fn answer_raw(&self, client: &str, answer: Value, take_control: bool) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.answer_locked(&mut owner, client, answer, take_control)
    }

    pub fn answer_guarded(
        &self,
        client: &str,
        answer: ev_protocol::Answer,
        guard: &ev_protocol::command::AnswerGuard,
    ) -> Result<()> {
        self.answer_blocking_locked(
            &mut lock(&self.inner),
            client,
            &guard.expected_incarnation,
            &guard.turn,
            serde_json::to_value(answer)?,
        )
    }

    /// Answer only the blocking question observed on the named turn and incarnation.
    fn answer_blocking_locked(
        &self,
        owner: &mut Inner,
        client: &str,
        expected_incarnation: &str,
        turn: &str,
        answer: Value,
    ) -> Result<()> {
        input::check_incarnation(
            owner,
            Some(expected_incarnation),
            "session_incarnation_mismatch",
        )?;
        if turn.is_empty() || owner.state.turn.as_deref() != Some(turn) {
            return Err(SessionError::conflict(
                "the turn changed; reload before answering",
            ));
        }
        let question = text(&answer, "question");
        if question.is_empty()
            || owner.state.question.as_ref().map(|q| text(q, "id")) != Some(question)
        {
            return Err(SessionError::conflict(
                "answer for a question that does not wait",
            ));
        }
        self.answer_locked(owner, client, answer, false)
    }

    fn answer_locked(
        &self,
        owner: &mut Inner,
        client: &str,
        answer: Value,
        take_control: bool,
    ) -> Result<()> {
        let transfer = self.admit_with_control(owner, client, take_control)?;
        let question = text(&answer, "question");
        let matches = |e: &Value| {
            text(e, "type") == "answer"
                && text(&e["answer"], "question") == question
                && e["answer"]["answers"] == answer["answers"]
        };
        if owner.state.question.as_ref().map(|q| text(q, "id")) != Some(question) {
            // a retry of a recorded answer succeeds; question ids are random,
            // so few records mention one.
            if !question.is_empty() && owner.journal.mentioning(question).any(|e| matches(&e)) {
                return Ok(());
            }
            return Err(SessionError::conflict(
                "answer for a question that does not wait",
            ));
        }
        if take_control && owner.broken.is_some() {
            let other_pending = owner.state.approval.is_some();
            return self.repair_decision(owner, other_pending, matches);
        }
        let queries: Vec<ev_protocol::Query> = serde_json::from_value(
            owner
                .state
                .question
                .as_ref()
                .expect("checked pending question")["questions"]
                .clone(),
        )?;
        let typed: ev_protocol::Answer = serde_json::from_value(answer.clone())?;
        questions::validate_answer(&queries, &typed)?;
        self.append(
            owner,
            "answer",
            "answer",
            answer.clone(),
            AppendClass::Normal,
        )?;
        owner.answer = Some(answer);
        if transfer {
            self.claim_locked(owner, client);
        }
        self.changed.notify_all();
        Ok(())
    }
    // recovery can end the turn and discard pending work. only a retry of
    // the uncertain decision may trigger it, and never for a takeover.
    fn repair_decision(
        &self,
        owner: &mut Inner,
        other_pending: bool,
        matches: impl FnOnce(&Value) -> bool,
    ) -> Result<()> {
        if !other_pending && owner.journal.pending_first().as_ref().is_some_and(matches) {
            return self.repair_storage(owner);
        }
        check_loaded(owner)
    }
    /// Authorize an action without changing control. Apply the transfer
    /// only after a fresh durable append, still under the owner lock.
    fn admit_with_control(&self, owner: &Inner, client: &str, take_control: bool) -> Result<bool> {
        if !take_control {
            self.action(owner, client)?;
            return Ok(false);
        }
        Self::admit_action(owner, client)?;
        if owner.unloaded {
            return Err(SessionError::closed());
        }
        Ok(owner.controller != client)
    }
    pub fn planning(&self, client: &str, enabled: bool) -> Result<()> {
        self.planning_receipt(client, enabled, None).map(drop)
    }

    pub fn planning_receipt(
        &self,
        client: &str,
        enabled: bool,
        expected: Option<&str>,
    ) -> Result<(u64, String)> {
        if let Some(expected) = expected {
            self.check_incarnation(expected)?;
        }
        // the mode only shapes the first turn, which waits for the sources.
        let preparing =
            |owner: &Inner| owner.state.prepares_sources() && owner.state.workspace_pending();
        if !preparing(&lock(&self.inner)) {
            self.verify_workspace()?;
        }
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        self.action(&owner, client)?;
        check_loaded(&owner)?;
        if let Some(why) = owner.state.view.planning_selection_blocker() {
            return Err(SessionError::conflict(why));
        }
        // An accepted implementation must open before a mode change can affect it.
        if owner
            .state
            .queue()
            .iter()
            .any(|input| input.implementation.is_some())
        {
            return Err(SessionError::conflict(
                "wait for the accepted implementation to start",
            ));
        }
        if owner.saving && !preparing(&owner) {
            return Err(SessionError::conflict(
                "wait for the file save before changing Plan mode",
            ));
        }
        if owner.state.view.planning_selected() == enabled {
            return Ok((owner.state.last_seq, owner.journal.lineage.clone()));
        }
        self.append(
            &mut owner,
            "planning",
            "planning",
            json!({"enabled":enabled,"client":client}),
            AppendClass::Normal,
        )?;
        Ok((owner.state.last_seq, owner.journal.lineage.clone()))
    }
    fn shutdown(&self) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.signal_shutdown(&mut owner);
        self.finish_shutdown(owner)
    }
    fn signal_shutdown(&self, owner: &mut Inner) {
        owner.stopping = true;
        self.observer_cancel.set();
        owner.cancel_preparation();
        self.cancel_work(owner);
    }
    fn finish_shutdown<'a>(&'a self, owner: MutexGuard<'a, Inner>) -> Result<()> {
        let owner = self.wait_work_settled(owner);
        self.end_subscriptions(&owner);
        // cleanup joins autonomous lifecycle publishers, which need the inner lock
        // and a writable journal even after logical close.
        let cleanup = self.close_resources(owner);
        let journal = lock(&self.inner).journal.close();
        cleanup.and(journal)
    }
    #[expect(
        clippy::unused_self,
        reason = "command admission is kept on the owning session interface"
    )]
    fn action(&self, owner: &Inner, client: &str) -> Result<()> {
        check_controller(owner, client)?;
        Self::admit_action(owner, client)
    }
    fn admit_action(owner: &Inner, client: &str) -> Result<()> {
        if owner.cascading {
            return Err(SessionError::conflict("a child stop is in progress"));
        }
        if owner.state.closed || owner.stopping {
            return Err(SessionError::closed());
        }
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        // a volume session's input waits for readiness in the authority;
        // closing an unready one must stay possible.
        if owner.state.session["workspace"].is_object() && !owner.state.workspace_ready() {
            return Err(SessionError::unavailable(
                "the managed workspace is not ready",
            ));
        }
        Ok(())
    }
    /// Refuse a write to a broken or unloaded session, and mark it active.
    fn admit_append(&self, owner: &mut Inner) -> Result<()> {
        refuse_disabled_reclaim(&owner.state)?;
        check_loaded(owner)?;
        lock(&self.subscribers).active = std::time::Instant::now();
        Ok(())
    }
    /// The record after the state's last: a `kind` event carrying `value`
    /// under `payload`, unless `payload` is empty.
    fn next_event(owner: &Inner, kind: &str, payload: &str, value: Value) -> Arc<Value> {
        let mut event = json!({"seq":owner.state.last_seq+1,"time":now(),"type":kind});
        if !payload.is_empty() {
            event[payload] = value;
        }
        Arc::new(event)
    }
    fn append(
        &self,
        owner: &mut Inner,
        kind: &str,
        payload: &str,
        value: Value,
        class: AppendClass,
    ) -> Result<()> {
        self.admit_append(owner)?;
        self.keep_summary(owner);
        // the journal, the retained messages, and subscribers share one value.
        let event = Self::next_event(owner, kind, payload, value);
        let encoded = owner.journal.encode_checked(&event, class)?;
        let line = encoded.line().clone();
        let prepared = owner.state.prepare_text(&event, &line)?;
        let line = match owner.journal.append_encoded(encoded) {
            Ok(line) => line,
            Err(error) => {
                self.write_failed(owner, &error);
                return Err(error);
            }
        };
        owner.state.apply_prepared(prepared)?;
        self.summary_changed();
        self.publish(owner, event, line);
        self.keep_summary(owner);
        self.changed.notify_all();
        self.touch_follower();
        self.notify_changed(owner, kind);
        Ok(())
    }
    /// Append the records one step admits back to back, with one write and
    /// one sync, as `append` would one by one: each is admitted against the
    /// state the ones before it leave, and nothing is published or acted
    /// on before the whole group is durable. A record that is refused ends
    /// the group: the ones before it are still written, and its error is
    /// returned. If the write fails, the session holds the whole group as
    /// its uncertain write and its state is that of the durable records.
    pub(crate) fn append_group(
        &self,
        owner: &mut Inner,
        records: Vec<(&str, &str, Value)>,
        class: AppendClass,
    ) -> Result<()> {
        self.append_group_with_policy(owner, records, class, true)
    }
    fn append_group_with_policy(
        &self,
        owner: &mut Inner,
        records: Vec<(&str, &str, Value)>,
        class: AppendClass,
        keep_prefix: bool,
    ) -> Result<()> {
        if records.len() < 2 {
            for (kind, payload, value) in records {
                self.append(owner, kind, payload, value, class)?;
            }
            return Ok(());
        }
        self.admit_append(owner)?;
        // before the group applies: the state stays hidden until it is
        // durable.
        self.keep_summary(owner);
        let mut admitted = Vec::with_capacity(records.len());
        let mut encoded = Vec::with_capacity(records.len());
        let mut before = 0;
        let mut refused = None;
        // a transition that failed after admission may have changed state.
        let mut damaged = false;
        for (kind, payload, value) in records {
            let event = Self::next_event(owner, kind, payload, value);
            // the group's own bytes count against the size limit.
            let line = match journal::encode(&event) {
                Ok(line) => line,
                Err(error) => {
                    refused = Some(error);
                    break;
                }
            };
            if let Err(error) = owner
                .journal
                .check_capacity_after(before, line.len(), class)
            {
                refused = Some(error);
                break;
            }
            let prepared = match owner.state.prepare_text(&event, &line) {
                Ok(prepared) => prepared,
                Err(error) => {
                    refused = Some(error.into());
                    break;
                }
            };
            // later records are admitted against this one's transition, which
            // the owner's mutex hides until the group is durable.
            if let Err(error) = owner.state.apply_prepared(prepared) {
                refused = Some(error.into());
                damaged = true;
                break;
            }
            before += line.len() as u64;
            encoded.push(line);
            admitted.push((kind, event));
        }
        if !keep_prefix && let Some(error) = refused.take() {
            if damaged || !admitted.is_empty() {
                Self::restore_durable(owner, &error);
            }
            return Err(error);
        }
        if admitted.is_empty() {
            let refused = refused.expect("a refused record");
            if damaged {
                Self::restore_durable(owner, &refused);
            }
            return Err(refused);
        }
        let lines = match owner.journal.append_lines(encoded, class) {
            Ok(lines) => lines,
            Err(error) => {
                self.write_failed(owner, &error);
                if owner.journal.pending()
                    && admitted
                        .first()
                        .is_some_and(|(kind, _)| *kind == "turn.start")
                    && refused.is_some()
                {
                    owner.opening_refusal = refused;
                }
                // the state again holds only durable records; repair applies
                // the group once it is.
                Self::restore_durable(owner, &error);
                return Err(error);
            }
        };
        self.summary_changed();
        for ((_, event), line) in admitted.iter().zip(lines) {
            self.publish(owner, Arc::clone(event), line);
        }
        self.changed.notify_all();
        self.touch_follower();
        for (kind, _) in &admitted {
            self.notify_changed(owner, kind);
        }
        let refused = refused.map_or(Ok(()), Err);
        if damaged && let Err(error) = &refused {
            Self::restore_durable(owner, error);
        }
        // after any restore: the summary kept is of the state that stands.
        self.keep_summary(owner);
        refused
    }
    /// Return the state to the journal's durable records. If they do not
    /// fold, the state stays ahead of them, so the session stays fenced
    /// with `cause`.
    fn restore_durable(owner: &mut Inner, cause: &SessionError) {
        match durable_state(&owner.journal) {
            Ok(state) => owner.state = state,
            Err(error) => {
                eprintln!("ev: rebuilding a session's state after a failed write: {error}");
                owner.broken.get_or_insert_with(|| cause.clone());
            }
        }
    }
    /// Fence the session after a write that may have reached the file.
    fn write_failed(&self, owner: &mut Inner, error: &SessionError) {
        if owner.journal.pending() {
            owner.broken = Some(error.clone());
            if let Some(cancel) = &owner.cancel {
                cancel.store(true, Ordering::Release);
            }
            // waits for a decision or an answer end on a break.
            self.changed.notify_all();
            self.wake_tools();
        }
    }
    fn notify_changed(&self, owner: &Inner, kind: &str) {
        if let Some(callback) = &self.config.changed {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(text(&owner.state.session, "id"), kind);
            }));
        }
    }
    /// Publish a transient frame, encoded once for every subscriber.
    fn broadcast(&self, owner: &mut Inner, frame: Value) {
        self.broadcast_live(owner, frame, false);
    }
    fn broadcast_live(&self, owner: &mut Inner, frame: Value, control_changed: bool) {
        if lock(&self.subscribers).senders.is_empty() {
            return;
        }
        // a JSON value always encodes: its keys are strings and its numbers
        // finite.
        let Ok(line) = journal::encode(&frame) else {
            return;
        };
        self.publish_frame(owner, Arc::new(frame), line, control_changed);
    }
    /// Hand `event` and its encoded `line` to every subscriber. A durable
    /// record is only published after its append succeeded.
    fn publish(&self, owner: &mut Inner, event: Arc<Value>, line: bytes::Bytes) {
        self.publish_frame(owner, event, line, false);
    }
    fn publish_frame(
        &self,
        _owner: &Inner,
        event: Arc<Value>,
        line: bytes::Bytes,
        control_changed: bool,
    ) {
        let mut registry = lock(&self.subscribers);
        if registry.senders.is_empty() {
            return;
        }
        let published = Published { event, line };
        let subscribers = registry.senders.len();
        let fanout = &*self.fanout;
        #[cfg(all(test, feature = "perf"))]
        let observed = self.subscriber_walk.start();
        registry.senders.retain(|_, subscriber| {
            match subscriber.sender.try_send(published.clone()) {
                Ok(()) => true,
                Err(flume::TrySendError::Full(frame)) => {
                    full(fanout, &subscriber.lag, &frame, control_changed)
                }
                Err(flume::TrySendError::Disconnected(_)) => false,
            }
        });
        #[cfg(all(test, feature = "perf"))]
        if observed {
            self.subscriber_walk.finish();
        }
        if registry.senders.len() != subscribers {
            self.listing_changed();
        }
    }
    pub(crate) fn repair_storage(&self, owner: &mut Inner) -> Result<()> {
        // only an exact async question retry may settle its uncertain receipt.
        if owner
            .journal
            .pending_first()
            .is_some_and(|event| async_questions::as_operation(&event).is_some())
        {
            return check_loaded(owner);
        }
        self.repair_storage_pending(owner)
    }

    fn repair_storage_pending(&self, owner: &mut Inner) -> Result<()> {
        self.replay_storage(owner, false)
    }

    // archive admission is rechecked after replay. Until then, do not end a
    // live turn, discard inputs, refill launches, or start a worker.
    fn replay_storage(&self, owner: &mut Inner, archive_only: bool) -> Result<()> {
        if owner.unloaded {
            return Err(SessionError::closed());
        }
        if owner.cancel.is_some() || owner.saving || (archive_only && owner.forwarding) {
            return Err(SessionError::conflict(
                "the session is stopping after a storage failure; retry once it settles",
            ));
        }
        let cause = owner.broken.clone();
        let interrupted_turn = owner.state.turn.is_some();
        // a group repairs as a unit: all of its records, then each applied
        // and published in order.
        if owner.journal.pending() {
            // HTTP followers must reconnect before receiving the repaired suffix.
            lock(&self.subscribers)
                .senders
                .retain(|_, subscriber| !subscriber.lag.passive);
            self.listing_changed();
        }
        let retried = owner.journal.retry()?;
        // a shell receipt is not model work, even when it is the only
        // admitted record of a refused opening.
        let queued_input = match retried.as_slice() {
            [(event, _)]
                if text(event, "type") == "input"
                    && text(&event["input"], "from") != ev_protocol::INPUT_FROM_HUMAN_SHELL =>
            {
                Some(text(&event["input"], "id").to_owned())
            }
            [(event, _)] => async_questions::as_operation(event).and_then(|op| op.input),
            _ => None,
        };
        let mut kinds = Vec::with_capacity(retried.len());
        for (event, line) in retried {
            owner.state.apply_line(&event, &line)?;
            if text(&event, "type") == "message" && text(&event["message"], "role") == "assistant" {
                owner.partial.clear();
            }
            kinds.push(text(&event, "type").to_owned());
            self.publish(owner, event, line);
        }
        if !kinds.is_empty() {
            self.summary_changed();
            self.changed.notify_all();
            self.touch_follower();
            for kind in &kinds {
                self.notify_changed(owner, kind);
            }
        }
        owner.broken = None;
        if archive_only {
            if owner.state.turn.is_none() {
                owner.recovery_usage = ev_protocol::model::Usage::default();
            }
            return Ok(());
        }
        if cause.is_some() || kinds.iter().any(|kind| kind == "delegation") {
            self.enable_remote_refill();
        }
        if let Some(refusal) = &owner.opening_refusal {
            // retain the refusal if finalizing also fails. On the next repair
            // this still isn't an interrupted worker, so leave its queue alone.
            let refusal = refusal.clone();
            self.end_turn(
                owner,
                ev_protocol::model::Usage::default(),
                Some(&refusal.message),
                false,
            )?;
            owner.opening_refusal = None;
            return Ok(());
        }
        // a fully admitted opening never ran before repair: run it now.
        if !interrupted_turn
            && kinds.first().is_some_and(|kind| kind == "turn.start")
            && let Some(id) = owner.state.turn.clone()
            && !owner.ending()
            && !owner.cascading
            && !owner.saving
            && let Some(session) = self.me.upgrade()
        {
            session.run_turn(owner, id);
            return Ok(());
        }
        let usage = std::mem::take(&mut owner.recovery_usage);
        if owner.state.turn.is_some() {
            self.end_turn(
                owner,
                usage,
                Some(
                    cause
                        .as_ref()
                        .map_or("session storage failed", |error| error.message.as_str()),
                ),
                false,
            )?;
        }
        if interrupted_turn {
            self.discard_interrupted(owner, "the session stopped after a storage failure")?;
        } else if let Some(input) = queued_input
            && owner.state.queue().iter().any(|queued| queued.id == input)
            && let Some(session) = self.me.upgrade()
        {
            session.start_turn_locked(owner);
        }
        Ok(())
    }
    fn recover(&self, owner: &mut Inner) -> Result<()> {
        let unfinished: Vec<_> = owner
            .state
            .view
            .shell_processes
            .values()
            .filter(|process| process.end.is_none())
            .map(|process| process.id.clone())
            .collect();
        for id in unfinished {
            self.append(
                owner,
                ev_protocol::TYPE_SHELL_LIFECYCLE,
                "shell_lifecycle",
                json!(ev_protocol::ShellLifecycle {
                    id,
                    time: chrono::Utc::now().into(),
                    phase: ev_protocol::ShellPhase::TrackingLost {
                        reason: "the server restarted; process exit is unknown".into()
                    }
                }),
                AppendClass::Finalization,
            )?;
        }
        if owner.state.turn.is_some() {
            let usage = recorded_usage(owner);
            self.end_turn(
                owner,
                usage,
                Some("the server restarted during this turn"),
                true,
            )?;
        }
        self.recover_voice(owner)?;
        if owner.awaits_first_turn() {
            return Ok(());
        }
        if !owner.state.closed {
            self.discard_interrupted(owner, "the server restarted before this input ran")?;
        }
        self.pause_goal_after_restart(owner)
    }
    fn discard_pending(&self, owner: &mut Inner, reason: &str) -> Result<()> {
        self.discard_queue(owner, reason, false)
    }
    fn discard_interrupted(&self, owner: &mut Inner, reason: &str) -> Result<()> {
        self.discard_queue(owner, reason, true)
    }
    fn discard_queue(&self, owner: &mut Inner, reason: &str, interrupted: bool) -> Result<()> {
        for input in owner.state.queue().to_vec() {
            if interrupted && owner.state.view.async_attempt(&input.id).is_some() {
                use ev_protocol::async_question::{EVENT, Record};
                self.append(
                    owner,
                    EVENT,
                    async_questions::KEY,
                    json!(Record::Interrupted {
                        input: input.id,
                        reason: reason.into(),
                    }),
                    AppendClass::Finalization,
                )?;
                continue;
            }
            let reason = if input.from == ev_protocol::INPUT_FROM_HUMAN_SHELL {
                ev_protocol::HUMAN_SHELL_UNSTARTED
            } else {
                reason
            };
            self.append(
                owner,
                "discard",
                "discard",
                json!({"input":input.id,"reason":reason}),
                AppendClass::ArchiveReplayableFinalization,
            )?;
        }
        Ok(())
    }
}

/// What the open turn's records say it spent: a lower bound, since a call
/// in flight when the server stopped recorded nothing.
fn recorded_usage(owner: &Inner) -> ev_protocol::model::Usage {
    let mut spent = ev_protocol::model::Usage::default();
    for event in owner
        .journal
        .records(0)
        .rev()
        .take_while(|event| text(event, "type") != "turn.start")
    {
        let call = match text(&event, "type") {
            "message" => &event["message"]["call"],
            "compact.attempt" => &event["compact_attempt"]["call"],
            _ => continue,
        };
        if let Ok(usage) = serde_json::from_value(call["usage"].clone()) {
            spent.add(usage);
        }
    }
    spent
}

/// How often a wait the session signals checks again for a cancel flag
/// set without a signal; interrupts, closes, and storage failures signal.
const RECHECK: Duration = Duration::from_millis(250);

/// A cancel flag a worker can sleep on: setting it wakes every wait.
#[derive(Default)]
pub(crate) struct Signal {
    flag: AtomicBool,
    lock: Mutex<()>,
    woken: Condvar,
}
impl Signal {
    pub(crate) fn set(&self) {
        self.flag.store(true, Ordering::Release);
        // a wait holds the lock from its check until it sleeps.
        let _waits = lock(&self.lock);
        self.woken.notify_all();
    }
    pub(crate) fn is_set(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
    /// The flag, for calls that check it as they go.
    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.flag
    }
    /// Wait up to `timeout` for the flag; whether it is set.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        let until = std::time::Instant::now() + timeout;
        let mut waits = lock(&self.lock);
        while !self.is_set() {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            waits = self
                .woken
                .wait_timeout(waits, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }
}

pub fn new_id() -> String {
    ev_store::random_id(16).expect("operating system random source")
}

/// Whether `id` has the form of a session, input, or report id, which
/// all share the session id's 32 lowercase hexadecimal characters.
pub fn valid_id(id: &str) -> bool {
    ev_protocol::peer::valid_session(id)
}
fn validate_id(id: &str) -> Result<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(SessionError::invalid(
            "session and input ids need 32 lowercase hex characters",
        ))
    }
}
/// Seconds since this process first asked, from one: zero means never.
fn uptime() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() + 1
}
/// How long after the last read of a summary, in seconds, sessions keep
/// theirs current for the next reader: as long as a listing may stand.
const SUMMARY_READERS: u64 = 60;
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    lock_into(mutex, &timing::LOCK_WAIT)
}
/// Take `mutex`, recording into `waits` only the time a contended lock
/// blocked. A free lock reads no clock.
fn lock_into<'a, T>(mutex: &'a Mutex<T>, waits: &timing::Histogram) -> MutexGuard<'a, T> {
    match mutex.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => lock_slow(mutex, waits),
    }
}
#[cold]
#[inline(never)]
fn lock_slow<'a, T>(mutex: &'a Mutex<T>, waits: &timing::Histogram) -> MutexGuard<'a, T> {
    let _regime = timing::enter(timing::Regime::Lock);
    let start = Instant::now();
    let guard = mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    waits.record(start.elapsed());
    guard
}
fn clip(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}
fn frame(kind: &str, key: &str, value: Value) -> Value {
    let mut frame = json!({"time":now(),"type":kind});
    frame[key] = value;
    frame
}

/// The authority `journal`'s durable records fold into, as a load builds
/// it: a failed group write leaves state ahead of them.
fn durable_state(journal: &Journal) -> Result<AuthoritativeState> {
    let mut state = AuthoritativeState::default();
    for line in journal.lines() {
        state.apply_line(&journal::decode(line), line)?;
    }
    Ok(state)
}

/// Refuse a client other than the one controlling the session, if one does.
fn check_controller(owner: &Inner, client: &str) -> Result<()> {
    if !owner.controller.is_empty() && owner.controller != client {
        return Err(SessionError::new(
            ErrorCode::NotController,
            "another client controls this session",
        ));
    }
    Ok(())
}

/// Refuse a session whose journal failed or that has unloaded.
fn check_loaded(owner: &Inner) -> Result<()> {
    if let Some(error) = &owner.broken {
        return Err(error.clone());
    }
    if owner.unloaded {
        return Err(SessionError::closed());
    }
    Ok(())
}
/// Whether a client may claim the session.
fn claimable(owner: &Inner) -> bool {
    // a closed pod session whose workspace has not come back is claimed
    // to close it again; nothing else runs in it. closing left it
    // stopping, so that alone does not refuse.
    let unfinished = owner.state.closed
        && owner.state.delete.is_none()
        && owner.state.has_pod()
        && !owner.state.archive_complete();
    !owner.unloaded && (unfinished || !(owner.stopping || owner.state.closed))
}

/// Open the journal at `path` and fold its records into a new authority,
/// which keeps message records as the journal's lines. Each record folds
/// from its line's text, which most records need not decode as a value.
fn open_journal(path: &Path, on_trim: impl FnOnce()) -> Result<(Journal, AuthoritativeState)> {
    let mut state = AuthoritativeState::default();
    let journal = Journal::open_with_lines(
        path,
        |text, line| {
            state.apply_text(text, line)?;
            // Runs under the writer lock, before tail repair or sync.
            refuse_disabled_reclaim(&state)
        },
        on_trim,
    )?;
    Ok((journal, state))
}

fn refuse_disabled_reclaim(state: &AuthoritativeState) -> Result<()> {
    if state.archive_reclaim.is_some() {
        return Err(SessionError {
            reason: Some("archive_reclaim_disabled"),
            ..SessionError::conflict("archive reclamation is disabled")
        });
    }
    Ok(())
}

/// What a shared summary was made from: a loaded session at a version
/// with some shells running, or a kept summary of a journal as stamped,
/// with some viewers watching it. A loaded session is held weakly, so a
/// session loaded again later cannot take its address.
enum Source {
    Loaded {
        session: std::sync::Weak<Session>,
        version: u64,
        shells: usize,
    },
    Kept {
        stamp: String,
        watchers: u64,
    },
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Loaded {
                    session: a,
                    version: av,
                    shells: ash,
                },
                Self::Loaded {
                    session: b,
                    version: bv,
                    shells: bsh,
                },
            ) => std::sync::Weak::ptr_eq(a, b) && av == bv && ash == bsh,
            (
                Self::Kept {
                    stamp: a,
                    watchers: aw,
                },
                Self::Kept {
                    stamp: b,
                    watchers: bw,
                },
            ) => a == b && aw == bw,
            _ => false,
        }
    }
}

/// Each journal's shared summary, in the order of its id, or why not.
/// A session's environment variables.
type Environment = BTreeMap<String, String>;
type Described = Vec<Result<(Arc<Value>, Head)>>;
/// The summaries alone.
type Summaries = Vec<Result<Arc<Value>>>;

/// The first bytes of a summary's `updated` time, zero padded, and its
/// length, or one more than the bytes held for a longer time. Heads
/// order as their times do, and equal heads of times held whole are of
/// equal times: only longer times with equal heads need comparing
/// themselves, so listings order without reading the summaries.
type Head = ([u8; 32], u8);
/// The length a head gives a time it does not hold whole.
const LONGER: u8 = 33;
fn head(summary: &Value) -> Head {
    let updated = text(summary, "updated").as_bytes();
    let mut head = [0; 32];
    let length = updated.len().min(head.len());
    head[..length].copy_from_slice(&updated[..length]);
    let length = u8::try_from(updated.len()).map_or(LONGER, |length| length.min(LONGER));
    (head, length)
}

/// The summaries the last listing shared, by session id, each with the
/// pass that last listed it and what it was made from.
#[derive(Default)]
pub(crate) struct Shared {
    pass: u64,
    summaries: HashMap<String, (u64, Source, Arc<Value>, Head)>,
    /// The last listing's rows, which the next takes where nothing says
    /// they changed.
    last: Option<Last>,
}

/// The sessions a listing must describe again; all of them once more are
/// noted than is worth telling apart.
#[derive(Default)]
pub(crate) struct Marks {
    all: bool,
    ids: Vec<String>,
}

impl Marks {
    const MOST: usize = 4096;
    pub(crate) fn note(&mut self, id: &str) {
        if self.ids.len() >= Self::MOST {
            self.all = true;
            self.ids.clear();
        }
        if !self.all {
            self.ids.push(id.to_owned());
        }
    }
}

/// A listing's rows by session, in id order, for the next listing: it
/// reads a summary again only where the manager noted a change, or where
/// a loaded session's version or shells moved, rather than look every
/// session up, which was over a third of a listing of thousands.
#[derive(Default)]
struct Last {
    ids: Arc<Vec<String>>,
    /// When kept summaries were stamped, as the listing found it.
    stamped: Option<Instant>,
    /// `None` where the session did not describe: it is described again.
    rows: Vec<Option<Row>>,
}

struct Row {
    summary: Arc<Value>,
    head: Head,
    /// A loaded session, with the version and running shells it listed.
    loaded: Option<(std::sync::Weak<Session>, u64, usize)>,
}

impl Last {
    /// The rows of a listing: those `taken` from the one before, and for
    /// the others what was just described and shared.
    fn of(
        ids: &Arc<Vec<String>>,
        described: &Described,
        taken: Vec<Option<Row>>,
        shared: &Shared,
        stamped: Option<Instant>,
    ) -> Self {
        let rows = ids
            .iter()
            .zip(described)
            .zip(taken)
            .map(|((id, described), taken)| {
                if taken.is_some() {
                    return taken;
                }
                let (summary, head) = described.as_ref().ok()?;
                let loaded = match shared.summaries.get(id) {
                    // a row another pass replaced is described again.
                    Some((_, _, shared, _)) if !Arc::ptr_eq(shared, summary) => return None,
                    Some((
                        _,
                        Source::Loaded {
                            session,
                            version,
                            shells,
                        },
                        ..,
                    )) => Some((session.clone(), *version, *shells)),
                    Some((_, Source::Kept { .. }, ..)) => None,
                    // not shared, as a loaded session described cold.
                    None => return None,
                };
                Some(Row {
                    summary: summary.clone(),
                    head: *head,
                    loaded,
                })
            })
            .collect();
        Self {
            ids: ids.clone(),
            stamped,
            rows,
        }
    }

    /// For each id of the next listing, asked in order: its row here, if
    /// it stands. One `noted` does not; nor a kept summary `restamped`,
    /// which is read again; nor a loaded session's once its version or
    /// its running shells moved. The two lists are in order.
    fn rows<'a>(
        self,
        noted: &'a [&'a str],
        restamped: &'a [&'a str],
    ) -> impl FnMut(&str) -> Option<Row> + 'a {
        /// Whether `list`, read in step from `at`, holds `id`.
        fn holds(list: &[&str], at: &mut usize, id: &str) -> bool {
            while list.get(*at).is_some_and(|listed| *listed < id) {
                *at += 1;
            }
            list.get(*at).is_some_and(|listed| *listed == id)
        }
        let (ids, mut rows, mut at) = (self.ids, self.rows, 0);
        let (mut noted_at, mut restamped_at) = (0, 0);
        move |id| {
            while ids.get(at).is_some_and(|last| last.as_str() < id) {
                at += 1;
            }
            let row = ids
                .get(at)
                .filter(|last| *last == id)
                .and_then(|_| rows[at].take())?;
            if holds(noted, &mut noted_at, id) {
                return None;
            }
            match &row.loaded {
                None if holds(restamped, &mut restamped_at, id) => return None,
                None => {}
                Some((session, version, shells)) => {
                    let session = session.upgrade()?;
                    if session.summary_version.load(Ordering::Acquire) != *version
                        || session.running_shells() != *shells
                    {
                        return None;
                    }
                }
            }
            Some(row)
        }
    }
}

impl Shared {
    /// The summary of `id` while `source` stands, noted as listed now.
    fn get(&mut self, id: &str, source: &Source) -> Option<(Arc<Value>, Head)> {
        let pass = self.pass;
        let (seen, kept, summary, head) = self.summaries.get_mut(id)?;
        if kept != source {
            return None;
        }
        *seen = pass;
        Some((summary.clone(), *head))
    }

    /// Shares `summary`; returns its head.
    fn put(&mut self, id: &str, source: Source, summary: &Arc<Value>) -> Head {
        let head = head(summary);
        self.summaries
            .insert(id.to_owned(), (self.pass, source, summary.clone(), head));
        head
    }
}

/// A kept `summary` showing `watchers`: still shared unless that changes
/// it, as kept summaries show none.
fn watched(mut summary: Arc<Value>, watchers: usize) -> Arc<Value> {
    if summary.get("watchers").and_then(Value::as_u64) != Some(watchers as u64) {
        Arc::make_mut(&mut summary)["watchers"] = json!(watchers);
    }
    summary
}

/// How long kept summaries stand without a `stat` of their journals.
/// It bounds how long a journal another process wrote goes unlisted, as
/// the server's listing cache already does.
const RESTAMP_EVERY: Duration = Duration::from_secs(60);
/// A directory's journal ids, with its modification time when they were
/// read and when that was.
struct KeptIds {
    /// The directory's modification time the ids stand for.
    modified: std::time::SystemTime,
    /// When the directory was last read.
    read: Instant,
    /// Whether the directory had stood [`RACY`] when it was read and no
    /// change was applied since.
    settled: bool,
    ids: Arc<Vec<String>>,
}
/// How long a directory must have stood before its entries are kept by
/// its modification time.
const RACY: Duration = Duration::from_secs(2);

/// The directory's journal ids as last read, and the changes to its
/// journals this manager has begun and not noted yet.
#[derive(Default)]
pub(crate) struct JournalIds {
    kept: Option<KeptIds>,
    changing: usize,
}

/// A change to a journal of the sessions directory, begun by
/// [`Manager::journal_change`]. Dropped without [`Self::note`], as when
/// the change failed midway, it leaves the directory to be read again.
#[must_use]
pub(crate) struct JournalChange<'a> {
    manager: &'a Manager,
    noted: bool,
}

impl JournalChange<'_> {
    /// Note that the directory now holds the journal of `id` (`exists`)
    /// or no longer does, so the kept ids follow without another read of
    /// the directory: while sessions come and go, every listing read all
    /// of it, 40% of a listing of thousands.
    pub(crate) fn note(mut self, id: &str, exists: bool) {
        #[cfg(test)]
        if let Some(mut hook) = BEFORE_NOTE.take() {
            hook(id);
            BEFORE_NOTE.set(Some(hook));
        }
        let directory = &self.manager.config.directory;
        let mut held = lock(&self.manager.ids);
        held.changing -= 1;
        self.noted = true;
        let Some(kept) = held.kept.as_mut() else {
            return;
        };
        let Ok(modified) = fs::metadata(directory).and_then(|m| m.modified()) else {
            held.kept = None;
            return;
        };
        let ids = Arc::make_mut(&mut kept.ids);
        match (ids.binary_search_by(|kept| kept.as_str().cmp(id)), exists) {
            (Err(at), true) => ids.insert(at, id.to_owned()),
            (Ok(at), false) => {
                ids.remove(at);
            }
            _ => {}
        }
        // whatever else changed the directory since shows at the next
        // read, at most two seconds after the last.
        kept.modified = modified;
        kept.settled = false;
    }
}

impl Drop for JournalChange<'_> {
    fn drop(&mut self) {
        if !self.noted {
            let mut held = lock(&self.manager.ids);
            held.changing -= 1;
            held.kept = None;
        }
    }
}

/// What a test runs where the manager notes a change of the journal it
/// names, which the directory already holds.
#[cfg(test)]
type NoteHook = Box<dyn FnMut(&str)>;
#[cfg(test)]
thread_local! {
    /// The hook of this thread.
    static BEFORE_NOTE: std::cell::Cell<Option<NoteHook>> = const { std::cell::Cell::new(None) };
}

/// When a listing last stamped every kept journal, and the sessions
/// loaded or sent mail since, whose kept summaries it cannot trust.
#[derive(Default)]
struct Stamped {
    at: Option<Instant>,
    loaded: HashSet<String>,
}

/// The stamp of the journal at `path`, which must be a regular file.
fn journal_stamp(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            SessionError::not_found()
        } else {
            e.into()
        }
    })?;
    if !metadata.is_file() {
        return Err(SessionError::invalid(
            "session journal must be a regular file",
        ));
    }
    Ok(stamp(&metadata))
}

/// What identifies a journal's contents for the summary cache: a write
/// changes its size or modification time.
fn stamp(metadata: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec()
        )
    }
    #[cfg(not(unix))]
    format!("{}:{:?}", metadata.len(), metadata.modified())
}

/// Whether the server prepares this session's directory after recording it:
/// a managed project workspace or a session volume.
fn managed(description: &Value) -> bool {
    description["workspace"].is_object() || description["volume"].is_object()
}

#[cfg(test)]
mod tests;

// manual performance tests count allocations in their own test executable,
// around the allocator the ev binary installs.
#[cfg(all(test, feature = "perf"))]
#[global_allocator]
static ALLOCATOR: perf::alloc::Counting<mimalloc::MiMalloc> =
    perf::alloc::Counting(mimalloc::MiMalloc);
#[cfg(all(test, feature = "perf"))]
mod scale_perf;
#[cfg(all(test, feature = "perf"))]
mod session_perf;

/// The summary from durable state alone, without a live owner's fields.
fn summarize_durable(state: &AuthoritativeState) -> Value {
    summarize(state, "", 0, "")
}

/// Lists the presented plan, which waits for review only while no turn
/// runs.
fn list_proposal(state: &AuthoritativeState, object: &mut serde_json::Map<String, Value>) {
    if let Some(planning) = &state.view.planning
        && let Some(proposal) = &planning.proposal
        && planning.enabled
        && state.turn.is_none()
    {
        object.insert("proposal".into(), json!(proposal));
    }
}

/// Copies what the listing takes from the header as it is.
fn list_header(state: &AuthoritativeState, object: &mut serde_json::Map<String, Value>) {
    for field in [
        "general",
        "assistant",
        "fork",
        "workspace",
        "volume",
        "pod",
        "discovery",
        "parent",
        "incarnation",
    ] {
        if let Some(value) = state.session.get(field)
            && !value.is_null()
        {
            object.insert(field.into(), value.clone());
        }
    }
}

/// Lists the labels, and marks a migrated one for the listing to name.
fn list_labels(state: &AuthoritativeState, object: &mut serde_json::Map<String, Value>) {
    object.insert("labels".into(), json!(state.view.effective_labels()));
    object.insert("label_revision".into(), json!(state.view.label_revision()));
    if state.view.explicit_labels().is_none()
        && let Some(project) = state.view.effective_project_id()
    {
        object.insert("legacy_label_project".into(), json!(project));
    }
}

fn summarize(
    state: &AuthoritativeState,
    controller: &str,
    watchers: usize,
    activity: &str,
) -> Value {
    let mut result = json!({"id":state.session["id"],"cwd":state.session["cwd"]});
    let object = result.as_object_mut().expect("session description");
    list_labels(state, object);
    list_header(state, object);
    let status = if state.closed {
        "closed"
    } else if state.workspace_pending() {
        // preparing, or failed to prepare: provisioning.error says which.
        "provisioning"
    } else if state.approval.is_some() {
        "approval"
    } else if state.question.is_some() {
        "question"
    } else if state.turn.is_some() {
        "running"
    } else {
        "idle"
    };
    object.insert("status".into(), json!(status));
    if let Some(repository) = state.session.get("repository") {
        object.insert("repo".into(), repository.clone());
    }
    object.insert("title".into(), json!(state.view.title));
    object.insert("meta".into(), state.meta());
    object.insert("updated".into(), json!(state.updated));
    object.insert("created".into(), json!(state.created));
    object.insert("controller".into(), json!(controller));
    object.insert("watchers".into(), json!(watchers));
    // only a loaded session runs shells; `info` counts its own.
    object.insert("shells".into(), json!(0));
    object.insert("source_seq".into(), json!(state.view.source_seq()));
    object.insert("last_seq".into(), json!(state.last_seq));
    object.insert("turn".into(), json!(state.turn.as_deref().unwrap_or("")));
    object.insert("queued".into(), json!(state.queue().len()));
    object.insert("pending_bug_reports".into(), json!(bugs::pending(state)));
    object.insert("settled".into(), json!(unload::settled(state)));
    object.insert("activity".into(), json!(activity));
    // an omitted provider selects the codex connection.
    let provider = state.session["settings"]["provider"]
        .as_str()
        .filter(|p| !p.is_empty())
        .unwrap_or("codex");
    object.insert("provider".into(), json!(provider));
    for field in ["model", "effort", "permissions"] {
        object.insert(field.into(), state.session["settings"][field].clone());
    }
    if let Some(ended) = &state.ended {
        let mut summary = ended.clone();
        summary["turn"] = ended["id"].clone();
        summary["time"] = json!(state.ended_time);
        if let Some(object) = summary.as_object_mut() {
            object.remove("id");
        }
        object.insert("ended".into(), summary);
    }
    if let Some(approval) = &state.approval {
        object.insert("approval".into(), approval.clone());
    }
    if let Some(question) = &state.question {
        object.insert("question".into(), question.clone());
    }
    let waiting = state.view.waiting_questions();
    if !state.closed
        && let Some(first) = waiting.first().and_then(|card| card.post.questions.first())
    {
        object.insert(
            "waiting_question".into(),
            json!({"count": waiting.len(), "text": first.question}),
        );
    }
    if let Some(plan) = state.plan() {
        object.insert("plan".into(), plan);
    }
    list_proposal(state, object);
    if let Some(workspace) = &state.workspace {
        object.insert("provisioning".into(), workspace.clone());
    }
    if let Some(archive) = &state.archive {
        object.insert("archive".into(), archive.clone());
    }
    if let Some(goal) = &state.view.goal {
        object.insert("goal".into(), json!(goal));
        if let Some(state) = goals::notification_state(state) {
            object.insert("goal_notification_state".into(), json!(state));
        }
    }
    if let Some(label) = &state.view.label {
        object.insert("label".into(), json!(label));
    }
    // apart from the session's usage, and absent until a label records
    // its call.
    if !state.view.companion_usage.is_empty() {
        object.insert("companion_usage".into(), json!(state.view.companion_usage));
    }
    if let Some(review) = &state.review {
        object.insert("review".into(), review.clone());
    }
    result
}
