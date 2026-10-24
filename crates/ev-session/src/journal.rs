//! Locked append-only JSON journals and crash-tail recovery.
use crate::ErrorCode;
use crate::{Result, SessionError};
use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    path::Path,
};

pub const MAX_LOG_BYTES: u64 = 64 << 20;
pub const ENDING_HEADROOM: u64 = (1 << 20) + (256 << 10);

#[derive(Clone, Copy)]
pub(crate) enum AppendClass {
    Normal,
    Finalization,
}

impl AppendClass {
    fn limit(self) -> u64 {
        match self {
            Self::Normal => MAX_LOG_BYTES,
            Self::Finalization => MAX_LOG_BYTES + ENDING_HEADROOM,
        }
    }
}

trait Storage: Write + Send {
    fn truncate(&mut self, size: u64) -> std::io::Result<()>;
    fn sync(&mut self) -> std::io::Result<()>;
    fn unlock(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Storage for File {
    fn truncate(&mut self, size: u64) -> std::io::Result<()> {
        self.set_len(size)?;
        self.seek(SeekFrom::Start(size))?;
        Ok(())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        self.sync_all()
    }
    fn unlock(&mut self) -> std::io::Result<()> {
        File::unlock(self)
    }
}

pub(crate) struct Journal {
    storage: Box<dyn Storage>,
    pub size: u64,
    pub records: Vec<Value>,
    pending: Option<Vec<u8>>,
    #[cfg(test)]
    fail_sync: bool,
}
impl Drop for Journal {
    fn drop(&mut self) {
        // release the shared open-file lock explicitly. A concurrently forked
        // child can still hold a descriptor until exec closes it.
        let _ = self.storage.unlock();
    }
}
impl Journal {
    pub fn create(path: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).append(true).create_new(true);
        private_options(&mut options);
        let file = options.open(path)?;
        if let Some(parent) = path.parent() {
            File::open(parent)?.sync_all()?;
        }
        file.try_lock().map_err(|e| {
            SessionError::new(
                ErrorCode::Conflict,
                format!("session journal already has a writer: {e}"),
            )
        })?;
        Ok(Self {
            storage: Box::new(file),
            size: 0,
            records: Vec::new(),
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        })
    }
    pub fn snapshot(path: &Path) -> Result<Vec<Value>> {
        let mut options = OpenOptions::new();
        options.read(true);
        private_options(&mut options);
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_LOG_BYTES + ENDING_HEADROOM {
            return Err(SessionError::invalid(
                "session journal must be a bounded regular file",
            ));
        }
        read_records(&file).map(|(records, _)| records)
    }
    pub fn open(path: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).append(true);
        private_options(&mut options);
        let file = options.open(path)?;
        file.try_lock().map_err(|e| {
            SessionError::new(
                ErrorCode::Conflict,
                format!("session journal already has a writer: {e}"),
            )
        })?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_LOG_BYTES + ENDING_HEADROOM {
            return Err(SessionError::invalid(
                "session journal must be a bounded regular file",
            ));
        }
        let (records, size) = read_records(&file)?;
        file.set_len(size)?;
        file.sync_all()?;
        Ok(Self {
            storage: Box::new(file),
            size,
            records,
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        })
    }
    pub fn fits(&self, event: &Value, class: AppendClass) -> Result<()> {
        let size = serde_json::to_vec(event)?.len() as u64 + 1;
        let limit = class.limit();
        if self.size + size > limit {
            return Err(SessionError::conflict(
                "the session log reached its size limit; start a new session",
            ));
        }
        Ok(())
    }
    pub fn append(&mut self, event: Value, class: AppendClass) -> Result<()> {
        if self.pending.is_some() {
            return Err(SessionError::unavailable(
                "session journal needs recovery before another write",
            ));
        }
        let mut bytes = serde_json::to_vec(&event)?;
        bytes.push(b'\n');
        let limit = class.limit();
        if self.size + bytes.len() as u64 > limit {
            return Err(SessionError::new(
                ErrorCode::Conflict,
                "the session log reached its size limit; start a new session",
            ));
        }
        self.pending = Some(bytes);
        self.write_pending()?;
        self.records.push(event);
        Ok(())
    }
    fn write_pending(&mut self) -> Result<()> {
        let bytes = self.pending.as_ref().expect("pending record");
        self.storage.write_all(bytes)?;
        // every admitted command is durable before execution or publication.
        #[cfg(test)]
        if std::mem::take(&mut self.fail_sync) {
            return Err(std::io::Error::other("injected sync failure").into());
        }
        self.storage.sync()?;
        self.size += bytes.len() as u64;
        self.pending = None;
        Ok(())
    }
    #[cfg(test)]
    pub fn fail_next_sync(&mut self) {
        self.fail_sync = true;
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn retry(&mut self) -> Result<Option<Value>> {
        let Some(bytes) = self.pending.as_ref() else {
            return Ok(None);
        };
        let event: Value = serde_json::from_slice(bytes)?;
        self.storage.truncate(self.size)?;
        self.write_pending()?;
        self.records.push(event.clone());
        Ok(Some(event))
    }
    pub fn close(&mut self) -> Result<()> {
        let synced = self.storage.sync();
        let unlocked = self.storage.unlock();
        synced.and(unlocked).map_err(Into::into)
    }
    pub fn sync(&mut self) -> Result<()> {
        self.storage.sync().map_err(Into::into)
    }
}

fn private_options(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
}

fn read_records(file: &File) -> Result<(Vec<Value>, u64)> {
    let mut reader = BufReader::new(file);
    let mut records = Vec::new();
    let mut size = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 || line.last() != Some(&b'\n') {
            break;
        }
        match serde_json::from_slice(&line) {
            Ok(event) => {
                records.push(event);
                size += line.len() as u64;
            }
            Err(error) => {
                if reader.fill_buf()?.is_empty() {
                    break;
                }
                return Err(SessionError::invalid(format!(
                    "line {}: {error}",
                    records.len() + 1
                )));
            }
        }
    }
    Ok((records, size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io,
        sync::{Arc, Mutex},
    };
    struct FaultFile {
        bytes: Arc<Mutex<Vec<u8>>>,
        fail_sync: bool,
    }
    impl Write for FaultFile {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.bytes.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Storage for FaultFile {
        fn truncate(&mut self, size: u64) -> io::Result<()> {
            self.bytes
                .lock()
                .unwrap()
                .truncate(usize::try_from(size).expect("bounded fixture size"));
            Ok(())
        }
        fn sync(&mut self) -> io::Result<()> {
            if self.fail_sync {
                self.fail_sync = false;
                Err(io::Error::other("injected sync failure"))
            } else {
                Ok(())
            }
        }
    }
    #[test]
    fn finalization_can_spend_only_the_reserved_headroom() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let event = serde_json::json!({"seq":1,"type":"close"});
        let record_size = u64::try_from(serde_json::to_vec(&event).unwrap().len()).unwrap() + 1;
        let mut journal = Journal {
            storage: Box::new(FaultFile {
                bytes: bytes.clone(),
                fail_sync: false,
            }),
            size: MAX_LOG_BYTES - record_size,
            records: Vec::new(),
            pending: None,
            fail_sync: false,
        };
        journal.fits(&event, AppendClass::Normal).unwrap();
        journal.append(event.clone(), AppendClass::Normal).unwrap();
        assert_eq!(journal.size, MAX_LOG_BYTES);
        let written = bytes.lock().unwrap().len();
        assert!(journal.fits(&event, AppendClass::Normal).is_err());
        assert!(journal.append(event.clone(), AppendClass::Normal).is_err());
        assert_eq!(bytes.lock().unwrap().len(), written);
        assert!(!journal.pending());
        journal.fits(&event, AppendClass::Finalization).unwrap();
        journal
            .append(event.clone(), AppendClass::Finalization)
            .unwrap();
        assert_eq!(journal.size, MAX_LOG_BYTES + record_size);

        journal.size = MAX_LOG_BYTES + ENDING_HEADROOM - record_size;
        journal.fits(&event, AppendClass::Finalization).unwrap();
        journal
            .append(event.clone(), AppendClass::Finalization)
            .unwrap();
        assert_eq!(journal.size, MAX_LOG_BYTES + ENDING_HEADROOM);
        let written = bytes.lock().unwrap().len();
        for class in [AppendClass::Normal, AppendClass::Finalization] {
            assert!(journal.fits(&event, class).is_err());
            assert!(journal.append(event.clone(), class).is_err());
        }
        assert_eq!(journal.size, MAX_LOG_BYTES + ENDING_HEADROOM);
        assert_eq!(bytes.lock().unwrap().len(), written);
        assert_eq!(journal.records.len(), 3);
        assert!(!journal.pending());
    }
    #[test]
    fn uncertain_complete_write_is_replaced_before_retry() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let mut journal = Journal {
            storage: Box::new(FaultFile {
                bytes: bytes.clone(),
                fail_sync: true,
            }),
            size: 0,
            records: vec![],
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        };
        let event = serde_json::json!({"seq":1,"type":"session","future":{"secret":"preserved"}});
        assert!(journal.append(event.clone(), AppendClass::Normal).is_err());
        assert_eq!(journal.records.len(), 0);
        assert!(journal.pending());
        assert!(journal.append(event.clone(), AppendClass::Normal).is_err());
        assert_eq!(journal.retry().unwrap(), Some(event));
        assert_eq!(
            bytes
                .lock()
                .unwrap()
                .iter()
                .fold(0usize, |count, byte| count + usize::from(*byte == b'\n')),
            1
        );
        assert_eq!(journal.records.len(), 1);
    }
    #[test]
    fn torn_terminal_record_is_truncated_but_interior_damage_is_rejected() {
        let dir = std::env::temp_dir().join(format!(
            "ev-journal-test-{}-{}",
            std::process::id(),
            crate::new_id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("log");
        std::fs::write(&path, b"{\"seq\":1}\n{\"seq\":2").unwrap();
        {
            let j = Journal::open(&path).unwrap();
            assert_eq!(j.records.len(), 1);
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"seq\":1}\n");
        std::fs::write(&path, b"{\"seq\":1}\ninvalid\n{\"seq\":3}\n").unwrap();
        assert!(Journal::open(&path).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn writer_lock_excludes_another_session() {
        let path = std::env::temp_dir().join(format!("ev-journal-lock-{}", crate::new_id()));
        let j = Journal::create(&path).unwrap();
        assert!(Journal::open(&path).is_err());
        drop(j);
        assert!(Journal::open(&path).is_ok());
        std::fs::remove_file(path).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn symlink_journals_are_rejected() {
        let dir = std::env::temp_dir().join(format!("ev-journal-link-{}", crate::new_id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("target"), b"{}").unwrap();
        std::os::unix::fs::symlink(dir.join("target"), dir.join("link")).unwrap();
        assert!(Journal::open(&dir.join("link")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(test, unix))]
mod ownership_tests {
    use super::*;

    #[test]
    fn dropping_writer_releases_lock_even_with_an_inherited_descriptor() {
        let path = std::env::temp_dir().join(format!("ev-journal-inherited-{}", crate::new_id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.try_lock().unwrap();
        // a duplicate models the open-file description inherited by a child
        // between fork and exec, before its close-on-exec descriptor closes.
        let inherited = file.try_clone().unwrap();
        let journal = Journal {
            storage: Box::new(file),
            size: 0,
            records: Vec::new(),
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        };
        assert!(Journal::open(&path).is_err());
        drop(journal);
        let reopened = Journal::open(&path);
        drop(inherited);
        assert!(
            reopened.is_ok(),
            "writer retained lock through inherited descriptor: {:?}",
            reopened.err()
        );
        std::fs::remove_file(path).unwrap();
    }
}
