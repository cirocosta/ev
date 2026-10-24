//! Pure machine lifecycle authority, separate from session events.
//!
//! A prospective fold authorizes nothing until its event has been durably synced.
//! Recorded readiness and process identity are history, not proof of live ownership.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

// serde's derived structs also accept positional arrays. Durable authority uses
// named objects only, including nested payloads and process/storage identities.
macro_rules! object {
    ($(#[$meta:meta])* pub struct $name:ident {
        $($(#[$field_meta:meta])* pub $field:ident: $ty:ty,)*
    }) => {
        $(#[$meta])*
        pub struct $name {
            $($(#[$field_meta])* pub $field: $ty,)*
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    $($field: $ty,)*
                }
                struct Object;
                impl<'de> serde::de::Visitor<'de> for Object {
                    type Value = $name;
                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str("a named machine object")
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        map: A,
                    ) -> Result<Self::Value, A::Error> {
                        let fields = Fields::deserialize(
                            serde::de::value::MapAccessDeserializer::new(map),
                        )?;
                        Ok($name { $($field: fields.$field,)* })
                    }
                }
                deserializer.deserialize_map(Object)
            }
        }
    };
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Event {
        pub seq: u64,
        /// Nonzero Unix time in milliseconds, assigned by the journal writer.
        pub time_ms: u64,
        pub transition: Transition,
}
}

// externally tagged variants keep duplicate tags visible to serde's typed decoder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Transition {
    Create(Create),
    Storage(Storage),
    Start(Start),
    Started(Started),
    Ready(Ready),
    Stop(Stop),
    Stopped(Stopped),
    Failure(Failure),
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Create {
        pub operation: String,
        pub id: String,
        pub store_id: String,
        pub name: String,
        /// Lowercase SHA-256 of the entire image recipe, never a mutable tag.
        pub image: String,
        pub root_disk: String,
        pub data_disk: String,
        pub cpus: u32,
        pub memory_mib: u32,
        pub build: String,
        pub api: u32,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct FileIdentity {
        pub device: u64,
        pub inode: u64,
        pub size: u64,
}
}

impl FileIdentity {
    fn valid(&self) -> bool {
        self.inode != 0 && self.size != 0
    }

    fn same_inode(&self, other: &Self) -> bool {
        self.device == other.device && self.inode == other.inode
    }
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Storage {
        pub machine: String,
        pub operation: String,
        pub root: FileIdentity,
        pub data: FileIdentity,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Run {
        pub generation: u64,
        pub id: String,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Start {
        pub run: Run,
        pub operation: String,
        pub directory: String,
        pub config: String,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct ProcessIdentity {
        pub pid: u32,
        pub boot_id: String,
        pub start_ticks: u64,
        pub executable: FileIdentity,
}
}

impl ProcessIdentity {
    fn valid(&self) -> bool {
        let boot = self.boot_id.as_bytes();
        self.pid != 0
            && i32::try_from(self.pid).is_ok()
            && self.start_ticks != 0
            && self.executable.valid()
            && boot.len() == 36
            && boot.iter().enumerate().all(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    *b == b'-'
                } else {
                    b.is_ascii_digit() || (b'a'..=b'f').contains(b)
                }
            })
    }
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Started {
        pub run: Run,
        pub operation: String,
        pub supervisor: ProcessIdentity,
        pub vmm: ProcessIdentity,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Ready {
        pub run: Run,
        pub operation: String,
        pub machine: String,
        pub store: String,
        pub build: String,
        pub api: u32,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Stop {
        pub run: Run,
        pub operation: String,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Stopped {
        pub run: Run,
        pub operation: String,
        pub clean: bool,
}
}

object! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Failure {
        /// None only during preparation, before the first runtime intent.
        pub run: Option<Run>,
        pub operation: String,
        /// Bounded safe diagnostic, not raw guest or subprocess output.
        pub message: String,
}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Prepared,
    Starting,
    Running,
    LocalReady,
    Stopping,
    Stopped,
}

/// Only the fold can construct authority. Borrowed accessors cannot mutate it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    seq: u64,
    time_ms: u64,
    phase: Option<Phase>,
    create: Option<Create>,
    storage: Option<Storage>,
    start: Option<Start>,
    started: Option<Started>,
    ready: Option<Ready>,
    stop: Option<Stop>,
    stopped: Option<Stopped>,
    failure: Option<Failure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldError(pub &'static str);

impl fmt::Display for FoldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for FoldError {}

/// Stable domain-separated SHA-256 identity, truncated to 128 bits, hex encoded.
/// The byte contract is independent of JSON formatting and Rust's randomized hash.
pub fn runtime_id(machine: &str, generation: u64) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hash = Sha256::new();
    hash.update(b"ev-machine-runtime-v1\0");
    hash.update(machine.as_bytes());
    hash.update(b"\0");
    hash.update(generation.to_be_bytes());
    let mut id = String::with_capacity(32);
    for byte in &hash.finalize()[..16] {
        id.push(char::from(HEX[usize::from(byte >> 4)]));
        id.push(char::from(HEX[usize::from(byte & 15)]));
    }
    id
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}
fn path(value: &str) -> bool {
    // Linux paths are validated lexically on every host; platform normalization
    // must not silently change the bytes recorded by the portable contract.
    value.starts_with('/')
        && !value.contains('\0')
        && (value == "/"
            || value[1..]
                .split('/')
                .all(|c| !c.is_empty() && c != "." && c != ".."))
}
fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl State {
    pub fn seq(&self) -> u64 {
        self.seq
    }
    pub fn time_ms(&self) -> u64 {
        self.time_ms
    }
    pub fn phase(&self) -> Option<Phase> {
        self.phase
    }
    pub fn creation(&self) -> Option<&Create> {
        self.create.as_ref()
    }
    pub fn storage(&self) -> Option<&Storage> {
        self.storage.as_ref()
    }
    pub fn start(&self) -> Option<&Start> {
        self.start.as_ref()
    }
    pub fn started(&self) -> Option<&Started> {
        self.started.as_ref()
    }
    pub fn ready(&self) -> Option<&Ready> {
        self.ready.as_ref()
    }
    pub fn stop(&self) -> Option<&Stop> {
        self.stop.as_ref()
    }
    pub fn stopped(&self) -> Option<&Stopped> {
        self.stopped.as_ref()
    }
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub fn runtime_unresolved(&self) -> bool {
        matches!(
            self.phase,
            Some(Phase::Starting | Phase::Running | Phase::LocalReady | Phase::Stopping)
        )
    }

    fn operation(&self) -> Option<&str> {
        if self.phase == Some(Phase::Stopping) {
            self.stop.as_ref().map(|s| s.operation.as_str())
        } else if let Some(start) = &self.start {
            Some(&start.operation)
        } else {
            self.create.as_ref().map(|c| c.operation.as_str())
        }
    }

    /// Validate on a clone; neither rejection nor caller payload mutation can
    /// alter retained authority. The caller must persist before publishing it.
    pub fn apply(&self, event: &Event) -> Result<Self, FoldError> {
        if self.seq.checked_add(1) != Some(event.seq) || event.time_ms == 0 {
            return Err(FoldError(
                "event requires next sequence and nonzero timestamp",
            ));
        }
        let mut next = self.clone();
        next.transition(&event.transition)?;
        next.seq = event.seq;
        next.time_ms = event.time_ms;
        Ok(next)
    }

    fn transition(&mut self, transition: &Transition) -> Result<(), FoldError> {
        match transition {
            Transition::Create(c) => self.create_machine(c),
            Transition::Storage(p) => self.prepare_storage(p),
            Transition::Start(s) => self.start_machine(s),
            Transition::Started(p) => self.record_started(p),
            Transition::Ready(r) => self.record_ready(r),
            Transition::Stop(p) => self.stop_machine(p),
            Transition::Stopped(p) => self.record_stopped(p),
            Transition::Failure(p) => self.record_failure(p),
        }
    }

    fn create_machine(&mut self, c: &Create) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid create phase, identity or operation");
        if self.seq != 0
            || !hex(&c.id, 32)
            || !hex(&c.store_id, 32)
            || c.id == c.store_id
            || !hex(&c.operation, 32)
            || !name(&c.name)
            || !hex(&c.image, 64)
            || !path(&c.root_disk)
            || !path(&c.data_disk)
            || c.root_disk == c.data_disk
            || !(1..=32).contains(&c.cpus)
            || !(128..=65536).contains(&c.memory_mib)
            || !text(&c.build, 128)
            || c.api == 0
        {
            return Err(invalid());
        }
        self.create = Some(c.clone());
        self.phase = Some(Phase::Preparing);
        Ok(())
    }

    fn prepare_storage(&mut self, p: &Storage) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid storage phase, identity or operation");
        let c = self.create.as_ref().ok_or_else(invalid)?;
        if self.phase != Some(Phase::Preparing)
            || p.machine != c.id
            || p.operation != c.operation
            || !p.root.valid()
            || !p.data.valid()
            || p.root.same_inode(&p.data)
        {
            return Err(invalid());
        }
        self.storage = Some(p.clone());
        self.phase = Some(Phase::Prepared);
        self.failure = None;
        Ok(())
    }

    fn start_machine(&mut self, s: &Start) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid start phase, identity or operation");
        let c = self.create.as_ref().ok_or_else(invalid)?;
        let generation = self
            .start
            .as_ref()
            .map_or(Some(1), |s| s.run.generation.checked_add(1));
        if !matches!(self.phase, Some(Phase::Prepared | Phase::Stopped))
            || generation != Some(s.run.generation)
            || s.run.id != runtime_id(&c.id, s.run.generation)
            || !hex(&s.operation, 32)
            || !path(&s.directory)
            || s.directory.rsplit('/').next() != Some(s.run.id.as_str())
            || !hex(&s.config, 64)
        {
            return Err(invalid());
        }
        self.start = Some(s.clone());
        self.phase = Some(Phase::Starting);
        self.started = None;
        self.ready = None;
        self.stop = None;
        self.stopped = None;
        self.failure = None;
        Ok(())
    }

    fn record_started(&mut self, p: &Started) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid started phase, identity or operation");
        let s = self.start.as_ref().ok_or_else(invalid)?;
        if !matches!(self.phase, Some(Phase::Starting | Phase::Stopping))
            || self.started.is_some()
            || p.run != s.run
            || p.operation != s.operation
            || !p.supervisor.valid()
            || !p.vmm.valid()
            || p.supervisor.boot_id != p.vmm.boot_id
            || p.supervisor.pid == p.vmm.pid
        {
            return Err(invalid());
        }
        self.started = Some(p.clone());
        // a late launch completion retains evidence without undoing stop.
        if self.phase == Some(Phase::Starting) {
            self.phase = Some(Phase::Running);
            self.failure = None;
        }
        Ok(())
    }

    fn record_ready(&mut self, r: &Ready) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid ready phase, identity or operation");
        let c = self.create.as_ref().ok_or_else(invalid)?;
        let s = self.start.as_ref().ok_or_else(invalid)?;
        if self.phase != Some(Phase::Running)
            || r.run != s.run
            || r.operation != s.operation
            || r.machine != c.id
            || r.store != c.store_id
            || r.build != c.build
            || r.api != c.api
        {
            return Err(invalid());
        }
        self.ready = Some(r.clone());
        self.phase = Some(Phase::LocalReady);
        self.failure = None;
        Ok(())
    }

    fn stop_machine(&mut self, p: &Stop) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid stop phase, identity or operation");
        let s = self.start.as_ref().ok_or_else(invalid)?;
        if !self.runtime_unresolved()
            || self.phase == Some(Phase::Stopping)
            || p.run != s.run
            || !hex(&p.operation, 32)
            || p.operation == s.operation
        {
            return Err(invalid());
        }
        self.stop = Some(p.clone());
        self.phase = Some(Phase::Stopping);
        self.ready = None;
        self.failure = None;
        Ok(())
    }

    fn record_stopped(&mut self, p: &Stopped) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid stopped phase, identity or operation");
        let s = self.start.as_ref().ok_or_else(invalid)?;
        if !self.runtime_unresolved()
            || p.run != s.run
            || Some(p.operation.as_str()) != self.operation()
            || (p.clean && self.phase != Some(Phase::Stopping))
        {
            return Err(invalid());
        }
        self.stopped = Some(p.clone());
        self.phase = Some(Phase::Stopped);
        self.ready = None;
        Ok(())
    }

    fn record_failure(&mut self, p: &Failure) -> Result<(), FoldError> {
        let invalid = || FoldError("invalid failure phase, identity or operation");
        if self.phase.is_none()
            || self.phase == Some(Phase::Stopped)
            || p.run.as_ref() != self.start.as_ref().map(|s| &s.run)
            || Some(p.operation.as_str()) != self.operation()
            || !text(&p.message, 1024)
        {
            return Err(invalid());
        }
        self.failure = Some(p.clone());
        if self.phase == Some(Phase::LocalReady) {
            self.phase = Some(Phase::Running);
            self.ready = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
