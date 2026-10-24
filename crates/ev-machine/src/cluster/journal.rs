//! One exclusive writer; append validates, syncs, then publishes its fold.
//!
//! Callers supply a private, caller-controlled parent directory. Publication is
//! exclusive: file sync, hard link, staging unlink, directory sync. A publication
//! error may leave a complete intent at the target; inspect/recover, never retry
//! effects based on a failed acknowledgement. Go journal adoption is unsupported.
//! Read-only status ignores a bounded torn tail without locking or repairing it.
//! Writable recovery validates the entire complete prefix before truncation and
//! syncs both file and directory before returning authority.

use crate::Error;
#[cfg(unix)]
use ev_protocol::machine::Event;
use ev_protocol::machine::{State, Transition};
use std::path::Path;
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_RECORD_BYTES: u64 = 16 << 10;
pub const MAX_LOG_BYTES: u64 = 8 << 20;
pub const SHUTDOWN_HEADROOM: u64 = 64 << 10;
#[cfg(unix)]
const MAX_TOTAL_BYTES: u64 = MAX_LOG_BYTES + SHUTDOWN_HEADROOM;

/// Owns the writer lock until close or drop. Methods require exclusive access.
/// Failure to persist fences all further writes; only explicit reopen recovers.
pub struct Journal {
    #[cfg(unix)]
    writer: Box<dyn platform::Persistence + Send>,
    state: State,
    #[cfg(unix)]
    size: u64,
    poisoned: bool,
}

impl Journal {
    /// Publishes one synced creation intent without replacing any existing path.
    pub fn create(path: &Path, creation: ev_protocol::machine::Create) -> Result<Self, Error> {
        #[cfg(unix)]
        {
            platform::create(path, creation)
        }
        #[cfg(not(unix))]
        {
            let _ = (path, creation);
            Err(Error::Unsupported)
        }
    }

    /// Exclusive, explicit writable recovery. Does not execute replayed intents.
    pub fn recover(path: &Path) -> Result<Self, Error> {
        #[cfg(unix)]
        {
            platform::recover(path)
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Err(Error::Unsupported)
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// On uncertainty the prior state remains published, even if bytes reached
    /// disk. The returned I/O error is diagnostic, not proof of no mutation.
    #[cfg(unix)]
    pub fn append(&mut self, transition: Transition) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let time_ms = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::Invalid("clock precedes Unix epoch"))?
                .as_millis(),
        )
        .map_err(|_| Error::Invalid("timestamp overflow"))?;
        let event = Event {
            seq: self
                .state
                .seq()
                .checked_add(1)
                .ok_or(Error::Invalid("sequence overflow"))?,
            time_ms,
            transition,
        };
        let next = self.state.apply(&event)?;
        let data = encode(&event)?;
        let size = self
            .size
            .checked_add(data.len() as u64)
            .ok_or(Error::Full)?;
        if size > append_limit(&event.transition) {
            return Err(Error::Full);
        }
        if let Err(error) = self.persist(&data) {
            self.poisoned = true;
            return Err(error.into());
        }
        self.state = next;
        self.size = size;
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn append(&mut self, _transition: Transition) -> Result<(), Error> {
        Err(Error::Unsupported)
    }

    #[cfg(unix)]
    fn persist(&mut self, data: &[u8]) -> std::io::Result<()> {
        // a short write is uncertain, not an invitation to loop and retry.
        if self.writer.write(data)? != data.len() {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        self.writer.sync()?;
        self.writer.sync_directory()
    }

    /// Consumes ownership and releases the lock. Drop also closes descriptors;
    /// this explicit path reports a previously uncertain outcome.
    pub fn close(self) -> Result<(), Error> {
        #[cfg(unix)]
        let unlocked = self.writer.unlock().map_err(Error::Io);
        #[cfg(not(unix))]
        let unlocked = Ok(());
        if self.poisoned {
            Err(Error::Poisoned)
        } else {
            unlocked
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        // CLOEXEC does not close a concurrent fork's descriptor until exec.
        // journal ownership ends here, unlike disk locks retained by a VMM.
        #[cfg(unix)]
        let _ = self.writer.unlock();
    }
}

/// No creation, writer lock, truncation, sync, or execution. Readiness is history.
pub fn read_state(path: &Path) -> Result<State, Error> {
    #[cfg(unix)]
    {
        let mut file = platform::open(path, false)?;
        Ok(platform::replay(&mut file)?.0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(Error::Unsupported)
    }
}

#[cfg(unix)]
fn append_limit(transition: &Transition) -> u64 {
    match transition {
        Transition::Stopped(_) => MAX_TOTAL_BYTES,
        Transition::Stop(_) => MAX_TOTAL_BYTES - MAX_RECORD_BYTES,
        Transition::Failure(_) => MAX_TOTAL_BYTES - 2 * MAX_RECORD_BYTES,
        _ => MAX_LOG_BYTES,
    }
}

#[cfg(unix)]
fn encode(event: &Event) -> Result<Vec<u8>, Error> {
    let mut data = serde_json::to_vec(event)?;
    if data.len() as u64 + 1 > MAX_RECORD_BYTES {
        return Err(Error::Invalid("record too large"));
    }
    data.push(b'\n');
    Ok(data)
}

#[cfg(unix)]
fn fold(data: &[u8]) -> Result<(State, u64), Error> {
    if data.len() as u64 > MAX_TOTAL_BYTES {
        return Err(Error::Invalid("log too large"));
    }
    let mut state = State::default();
    let mut end = 0;
    for line in data.split_inclusive(|b| *b == b'\n') {
        if line.len() as u64 > MAX_RECORD_BYTES {
            return Err(Error::Invalid("record too large"));
        }
        if line.last() != Some(&b'\n') {
            break;
        }
        // typed decoding rejects duplicate/unknown fields at every depth and
        // from_slice requires the entire record, not merely a valid first value.
        let event: Event = serde_json::from_slice(line)?;
        state = state.apply(&event)?;
        end += line.len() as u64;
    }
    if state.seq() == 0 {
        return Err(Error::Invalid("no complete creation intent"));
    }
    Ok((state, end))
}

#[cfg(unix)]
mod platform {
    use super::{Error, Journal, MAX_TOTAL_BYTES, Path, State, Transition, fold};
    use rustix::fs::{FlockOperation, Mode, OFlags, flock};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // the sole physical persistence boundary, also used for deterministic faults.
    pub(super) trait Persistence {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize>;
        fn sync(&mut self) -> std::io::Result<()>;
        fn sync_directory(&mut self) -> std::io::Result<()>;
        fn unlock(&self) -> std::io::Result<()>;
    }
    struct Disk {
        file: File,
        directory: File,
    }
    impl Persistence for Disk {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.file.write(data)
        }
        fn sync(&mut self) -> std::io::Result<()> {
            self.file.sync_all()
        }
        fn sync_directory(&mut self) -> std::io::Result<()> {
            self.directory.sync_all()
        }
        fn unlock(&self) -> std::io::Result<()> {
            Ok(flock(&self.file, FlockOperation::Unlock)?)
        }
    }

    fn directory(path: &Path) -> Result<File, Error> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = File::from(
            rustix::fs::open(
                parent,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        let meta = dir.metadata()?;
        if meta.uid() != rustix::process::geteuid().as_raw()
            || meta.permissions().mode() & 0o077 != 0
        {
            return Err(Error::Invalid("parent directory must be private and owned"));
        }
        Ok(dir)
    }

    pub(super) fn open(path: &Path, writable: bool) -> Result<File, Error> {
        let access = if writable {
            OFlags::RDWR | OFlags::APPEND
        } else {
            OFlags::RDONLY
        };
        let file = File::from(
            rustix::fs::open(
                path,
                access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.len() > MAX_TOTAL_BYTES
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.permissions().mode() & 0o077 != 0
        {
            return Err(Error::Invalid(
                "log must be a bounded private owned regular file",
            ));
        }
        Ok(file)
    }

    fn lock(file: &File) -> Result<(), Error> {
        flock(file, FlockOperation::NonBlockingLockExclusive).map_err(|e| {
            if e == rustix::io::Errno::WOULDBLOCK {
                Error::Locked
            } else {
                Error::Io(e.into())
            }
        })
    }

    pub(super) fn create(
        path: &Path,
        creation: ev_protocol::machine::Create,
    ) -> Result<Journal, Error> {
        let dir = directory(path)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let staging = tempfile::Builder::new()
            .prefix(".machine-journal-")
            .tempfile_in(parent)?;
        lock(staging.as_file())?;
        let mut journal = Journal {
            writer: Box::new(Disk {
                file: staging.as_file().try_clone()?,
                directory: dir,
            }),
            state: State::default(),
            size: 0,
            poisoned: false,
        };
        journal.append(Transition::Create(creation))?;
        // hard_link fails if any creator (or unrelated entry) already won.
        std::fs::hard_link(staging.path(), path)?;
        staging.close()?;
        journal.writer.sync_directory()?;
        Ok(journal)
    }

    pub(super) fn replay(file: &mut File) -> Result<(State, u64), Error> {
        let len = file.metadata()?.len();
        if len > MAX_TOTAL_BYTES {
            return Err(Error::Invalid("log too large"));
        }
        let mut bytes = Vec::new();
        // cap observation to entry size even while a writer is appending.
        file.take(len).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(Error::Invalid("log changed during read"));
        }
        fold(&bytes)
    }

    #[test]
    fn close_releases_journal_lock_even_with_a_retained_description() {
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = dir.path().join("journal");
        let retained = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        lock(&retained).unwrap();
        // models a concurrent fork's transient copy before CLOEXEC runs. A
        // journal lock, unlike a VMM disk lock, must end with its owner.
        let journal = Journal {
            writer: Box::new(Disk {
                file: retained.try_clone().unwrap(),
                directory: File::open(dir.path()).unwrap(),
            }),
            state: State::default(),
            size: 0,
            poisoned: false,
        };
        journal.close().unwrap();
        let contender = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        lock(&contender).unwrap();
    }

    pub(super) fn recover(path: &Path) -> Result<Journal, Error> {
        let dir = directory(path)?;
        let mut file = open(path, true)?;
        lock(&file)?;
        let (state, end) = replay(&mut file)?;
        file.set_len(end)?;
        file.sync_all()?;
        dir.sync_all()?;
        Ok(Journal {
            writer: Box::new(Disk {
                file,
                directory: dir,
            }),
            state,
            size: end,
            poisoned: false,
        })
    }
}

#[cfg(all(test, unix))]
mod tests;
