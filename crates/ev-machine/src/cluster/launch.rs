//! Launch only an already recorded private allocation. No storage recreation.

use super::assets::Assets;
use super::image::{Recipe, Recipes, hash};
use crate::Error;
use crate::fsutil::{self, Directory};
use crate::runtime::{Config, LaunchPrepared, Runtime, check_disk};
use ev_protocol::machine::{Phase, Run, Start, State, runtime_id};
use rustix::fs::{Mode, OFlags};
use serde::Serialize;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Retains private directories for the supervisor lifetime. Ancestors must be
/// operator-controlled, with no concurrent same-UID renames. Same-UID hostile
/// mutation is not an isolation boundary.
pub struct Launch {
    machine: String,
    parents: Vec<Directory>,
    recipes: Recipes,
    assets: Assets,
    disks: Directory,
    logs: Directory,
    runs: Directory,
}
impl Launch {
    /// Opens existing trees only: state/{images,assets,machines/ID/logs} and
    /// runtime/machines. The caller prepares and records both ext4 disks first.
    pub fn open(state: &Path, runtime: &Path, machine: &str) -> Result<Self, Error> {
        if !fsutil::hex(machine, 32) {
            return Err(Error::Invalid("launch requires machine identity"));
        }
        let state = Directory::open(state)?;
        let runtime = Directory::open(runtime)?;
        let recipes = Recipes::from_directory(state.child("images")?);
        let assets = Assets::from_directory(state.child("assets")?)?;
        let machines = state.child("machines")?;
        let disks = machines.child(machine)?;
        let logs = disks.child("logs")?;
        let runs = runtime.child("machines")?;
        Ok(Self {
            machine: machine.into(),
            parents: vec![state, runtime, machines],
            recipes,
            assets,
            disks,
            logs,
            runs,
        })
    }
    fn disk_paths(&self) -> (PathBuf, PathBuf) {
        (
            self.disks.path.join("root.ext4"),
            self.disks.path.join("data.ext4"),
        )
    }
    fn run_directory(&self, run: &Run) -> PathBuf {
        self.runs.path.join(&run.id)
    }
    fn check_directories(&self) -> Result<(), Error> {
        for dir in self
            .parents
            .iter()
            .chain([&self.disks, &self.logs, &self.runs])
        {
            dir.check_path()?;
        }
        self.recipes.check_path()?;
        self.assets.check_path()?;
        Ok(())
    }
    fn check_state(&self, state: &State) -> Result<(), Error> {
        let c = state.creation().ok_or(Error::Invalid("missing creation"))?;
        let storage = state.storage().ok_or(Error::Invalid("missing storage"))?;
        let (root, data) = self.disk_paths();
        if c.id != self.machine
            || Path::new(&c.root_disk) != root
            || Path::new(&c.data_disk) != data
            || storage.machine != c.id
        {
            return Err(Error::Invalid(
                "storage paths do not match private allocation",
            ));
        }
        Ok(())
    }
    fn check_disks(&self, state: &State, cancel: &CancellationToken) -> Result<(), Error> {
        let storage = state.storage().ok_or(Error::Invalid("missing storage"))?;
        let mut locked = Vec::new();
        for (name, expected) in [("root.ext4", &storage.root), ("data.ext4", &storage.data)] {
            if cancel.is_cancelled() {
                return Err(Error::Canceled);
            }
            let file = fsutil::openat(&self.disks.file, name, OFlags::RDWR, Mode::empty())?;
            fsutil::private_file(&file)?;
            check_disk(&file, Some(expected))?;
            locked.push(file);
        }
        Ok(())
    }
    fn recipe(&self, state: &State) -> Result<Recipe, Error> {
        let c = state.creation().ok_or(Error::Invalid("missing creation"))?;
        let recipe = self.recipes.read(&c.image)?;
        if recipe.guest_build != c.build || recipe.guest_api != c.api {
            return Err(Error::Invalid(
                "recipe guest build/API differs from recorded machine",
            ));
        }
        Ok(recipe)
    }
    fn config_hash(&self, state: &State, run: &Run) -> Result<String, Error> {
        #[derive(Serialize)]
        struct Binding<'a> {
            schema: u32,
            machine: &'a str,
            store: &'a str,
            image: &'a str,
            run: &'a Run,
            cpus: u32,
            memory_mib: u32,
            build: &'a str,
            api: u32,
            root: &'a ev_protocol::machine::FileIdentity,
            data: &'a ev_protocol::machine::FileIdentity,
            root_path: PathBuf,
            data_path: PathBuf,
            directory: PathBuf,
            log: PathBuf,
        }
        let c = state.creation().ok_or(Error::Invalid("missing creation"))?;
        let s = state.storage().ok_or(Error::Invalid("missing storage"))?;
        let (root_path, data_path) = self.disk_paths();
        let binding = Binding {
            schema: 1,
            machine: &c.id,
            store: &c.store_id,
            image: &c.image,
            run,
            cpus: c.cpus,
            memory_mib: c.memory_mib,
            build: &c.build,
            api: c.api,
            root: &s.root,
            data: &s.data,
            root_path,
            data_path,
            directory: self.run_directory(run),
            log: self.logs.path.join(format!("{}.log", run.id)),
        };
        let mut data = serde_json::to_vec(&binding)?;
        data.push(b'\n');
        Ok(hash(&data))
    }
    async fn assets(
        &self,
        recipe: &Recipe,
        cancel: &CancellationToken,
    ) -> Result<(File, File), Error> {
        let executable = self.assets.read(&recipe.vmm, cancel).await?;
        let kernel = self.assets.read(&recipe.kernel, cancel).await?;
        Ok((executable, kernel))
    }
    pub(crate) async fn prepare(
        self: &Arc<Self>,
        state: State,
        operation: String,
        cancel: CancellationToken,
    ) -> Result<Start, Error> {
        if !matches!(state.phase(), Some(Phase::Prepared | Phase::Stopped))
            || !fsutil::hex(&operation, 32)
        {
            return Err(Error::Invalid(
                "start requires stopped machine and operation",
            ));
        }
        self.check_state(&state)?;
        self.check_directories()?;
        let recipe = self.recipe(&state)?;
        let _assets = self.assets(&recipe, &cancel).await?;
        self.check_disks(&state, &cancel)?;
        let generation = state
            .start()
            .map_or(Some(1), |s| s.run.generation.checked_add(1))
            .ok_or(Error::Invalid("generation exhausted"))?;
        let run = Run {
            generation,
            id: runtime_id(&self.machine, generation),
        };
        let directory = self.run_directory(&run);
        if directory.join("vsock_4294967295").as_os_str().len() >= 108 {
            return Err(Error::Invalid("runtime socket path exceeds Linux budget"));
        }
        match rustix::fs::statat(
            &self.runs.file,
            run.id.as_str(),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Err(rustix::io::Errno::NOENT) => {}
            _ => {
                return Err(Error::Invalid(
                    "runtime exists or cannot be inspected; reconcile before starting",
                ));
            }
        }
        self.check_directories()?;
        Ok(Start {
            config: self.config_hash(&state, &run)?,
            run,
            operation,
            directory: directory
                .to_str()
                .ok_or(Error::Invalid("runtime path is not UTF-8"))?
                .into(),
        })
    }
    pub(crate) async fn start(
        self: &Arc<Self>,
        state: State,
        cancel: CancellationToken,
    ) -> Result<Runtime, Error> {
        self.check_state(&state)?;
        self.check_directories()?;
        let c = state.creation().ok_or(Error::Invalid("missing creation"))?;
        let s = state.storage().ok_or(Error::Invalid("missing storage"))?;
        let start = state.start().ok_or(Error::Invalid("missing start"))?;
        if state.phase() != Some(Phase::Starting)
            || start.directory != self.run_directory(&start.run).to_str().unwrap_or("")
            || start.config != self.config_hash(&state, &start.run)?
        {
            return Err(Error::Invalid(
                "launch does not match durable start configuration",
            ));
        }
        let recipe = self.recipe(&state)?;
        let (executable, kernel) = self.assets(&recipe, &cancel).await?;
        self.check_disks(&state, &cancel)?;
        self.check_directories()?;
        if cancel.is_cancelled() {
            return Err(Error::Canceled);
        }
        let log = fsutil::openat(
            &self.logs.file,
            &format!("{}.log", start.run.id),
            OFlags::WRONLY | OFlags::APPEND | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )?;
        fsutil::private_file(&log)?;
        let (root_disk, data_disk) = self.disk_paths();
        Runtime::start_prepared(
            Config {
                id: start.run.id.clone(),
                executable: self.assets.path().join(&recipe.vmm.sha256),
                kernel: self.assets.path().join(&recipe.kernel.sha256),
                root_disk,
                data_disk,
                directory: start.directory.clone().into(),
                cpus: c.cpus,
                memory_mib: c.memory_mib,
                log: Some(log),
            },
            LaunchPrepared {
                executable,
                kernel,
                executable_size: recipe.vmm.bytes,
                kernel_size: recipe.kernel.bytes,
                root: s.root.clone(),
                data: s.data.clone(),
            },
            cancel,
        )
        .await
        .map_err(Error::from)
    }
    pub(crate) fn verify_stopped(
        &self,
        state: &State,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        self.check_state(state)?;
        // recovery of stopped storage must not depend on asset-cache availability.
        self.disks.check_path()?;
        self.check_disks(state, cancel)
    }
}

#[cfg(test)]
pub(crate) mod tests;
