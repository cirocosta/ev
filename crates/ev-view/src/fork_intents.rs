//! A pending fork owns its retry identity independently of window restoration.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const PUBLISH: u8 = 1;
const ESTABLISH: u8 = 2;
const CLEANUP: u8 = 4;

#[cfg(test)]
thread_local! { static SYNC_FAULTS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }

fn sync_directory(path: &Path, stage: u8) -> io::Result<()> {
    let _ = stage;
    #[cfg(test)]
    if SYNC_FAULTS.get() & stage != 0 {
        return Err(io::Error::other("injected directory sync failure"));
    }
    File::open(path)?.sync_all()
}

// establish each new ancestor before creating its child, so retries can repair
// the last failed parent sync without assuming create_dir_all was durable.
fn durable_directory(path: &Path) -> io::Result<()> {
    if !path.is_dir() {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            durable_directory(parent)?;
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => (),
            Err(error) => return Err(error),
        }
    }
    sync_directory(path, ESTABLISH)?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        sync_directory(parent, ESTABLISH)?;
    }
    Ok(())
}

fn write_intent(path: &Path, intent: &Intent) -> io::Result<()> {
    crate::workbench_store::atomic_json_with_sync(path, intent, Some(4 << 20), &|parent| {
        sync_directory(parent, PUBLISH)
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Intent {
    version: u32,
    pub machine: String,
    pub source: String,
    pub seq: u64,
    pub target: String,
    pub input: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ev_protocol::Attachment>,
}

impl Intent {
    pub fn new(
        machine: String,
        source: String,
        seq: u64,
        target: String,
        input: Option<String>,
        prompt: String,
    ) -> Self {
        Self {
            version: 1,
            machine,
            source,
            seq,
            target,
            input,
            prompt,
            attachments: Vec::new(),
        }
    }

    fn validate(&self) -> io::Result<()> {
        let id = |s: &str| {
            s.len() == 32
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if self.version != 1
            || self.source.is_empty()
            || self.seq == 0
            || !id(&self.target)
            || self.input.as_deref().is_some_and(|input| !id(input))
            || (self.input.is_none() && (!self.prompt.is_empty() || !self.attachments.is_empty()))
        {
            return Err(io::Error::other(
                "invalid pending fork record; preserve it for recovery",
            ));
        }
        Ok(())
    }
}

pub(crate) struct Attempt {
    directory: PathBuf,
    path: PathBuf,
    intent: Intent,
    _lease: File,
}

impl Attempt {
    /// The descriptor keeps another viewer from retrying or clearing this operation.
    pub fn begin(directory: &Path, intent: &Intent) -> io::Result<Self> {
        Self::open(directory, intent, false)
    }

    pub fn resume(directory: &Path, intent: &Intent) -> io::Result<Self> {
        Self::open(directory, intent, true)
    }

    fn open(directory: &Path, intent: &Intent, recovery: bool) -> io::Result<Self> {
        intent.validate()?;
        durable_directory(directory)?;
        crate::workbench_store::private_dir(directory)?;
        sync_directory(directory, ESTABLISH)?;
        let lease = crate::workbench_store::private_options()
            .create(true)
            .truncate(false)
            .open(directory.join(format!("{}.lock", intent.target)))?;
        lease.try_lock().map_err(|error| {
            io::Error::other(format!(
                "This fork is being handled by another viewer, or its lock is unavailable: {error}"
            ))
        })?;
        let path = directory.join(format!("{}.json", intent.target));
        match read(&path) {
            Ok(saved) if saved != *intent => {
                return Err(io::Error::other(
                    "A different fork request already uses this retry identity; preserve the recovery record.",
                ));
            }
            Ok(_) => {
                // a prior write may have renamed successfully but failed to sync.
                File::open(&path)?.sync_all()?;
                sync_directory(directory, PUBLISH)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && !recovery => {
                write_intent(&path, intent)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "This pending fork was completed or removed in another viewer. Refresh Recovery Drafts before continuing.",
                ));
            }
            Err(error) => return Err(error),
        }
        Ok(Self {
            directory: directory.to_path_buf(),
            path,
            intent: intent.clone(),
            _lease: lease,
        })
    }

    pub fn finish(self) -> io::Result<()> {
        fs::remove_file(&self.path)?;
        if let Err(error) = sync_directory(&self.directory, CLEANUP) {
            // retain the same identity when cleanup durability cannot be confirmed.
            return match write_intent(&self.path, &self.intent) {
                Ok(()) => Err(error),
                Err(restore) => Err(io::Error::other(format!(
                    "Recovery cleanup could not be synced: {error}; the record could not be restored: {restore}. Keep this viewer open and preserve the draft."
                ))),
            };
        }
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Intent> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((4 << 20) + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4 << 20 {
        return Err(io::Error::other("pending fork record exceeds 4 MiB"));
    }
    let intent: Intent = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    intent.validate()?;
    Ok(intent)
}

/// Invalid records stay on disk and do not hide other pending forks.
pub(crate) fn discover(directory: &Path) -> io::Result<(Vec<Intent>, Vec<String>)> {
    let mut intents = Vec::new();
    let mut errors = Vec::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((intents, errors)),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        match read(&path) {
            Ok(intent)
                if path
                    .file_stem()
                    .is_some_and(|stem| stem == intent.target.as_str()) =>
            {
                intents.push(intent);
            }
            Ok(_) => errors.push(format!(
                "{}: fork identity does not match its filename",
                path.display()
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    intents.sort_by(|a, b| a.target.cmp(&b.target));
    Ok((intents, errors))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn directory() -> PathBuf {
        std::env::temp_dir().join(format!("ev-fork-intent-{}", ev_client::new_input_id()))
    }
    fn intent() -> Intent {
        Intent::new(
            "local".into(),
            "source".into(),
            4,
            ev_client::new_input_id(),
            Some(ev_client::new_input_id()),
            "frozen prompt".into(),
        )
    }

    struct FaultGuard(u8);
    impl Drop for FaultGuard {
        fn drop(&mut self) {
            SYNC_FAULTS.set(self.0);
        }
    }
    fn fault(mask: u8) -> FaultGuard {
        let old = SYNC_FAULTS.replace(mask);
        FaultGuard(old)
    }

    #[test]
    fn failed_publish_sync_is_retried_before_an_existing_intent_can_run() {
        let dir = directory();
        let saved = intent();
        let guard = fault(PUBLISH);
        assert!(Attempt::begin(&dir, &saved).is_err());
        assert!(
            dir.join(format!("{}.json", saved.target)).exists(),
            "rename preceded failed directory sync"
        );
        assert!(
            Attempt::begin(&dir, &saved).is_err(),
            "matching bytes must not bypass failed durability"
        );
        drop(guard);
        Attempt::begin(&dir, &saved).unwrap().finish().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_intent_directory_needs_parent_durability_before_any_attempt() {
        let base = directory();
        let dir = base.join("new/intents");
        let guard = fault(ESTABLISH);
        assert!(
            Attempt::begin(&dir, &intent()).is_err(),
            "a first directory must be durably established before networking"
        );
        drop(guard);
        if base.exists() {
            fs::remove_dir_all(base).unwrap();
        }
    }

    #[test]
    fn failed_cleanup_retains_the_exact_request_for_reconciliation() {
        let dir = directory();
        let saved = intent();
        let attempt = Attempt::begin(&dir, &saved).unwrap();
        let guard = fault(CLEANUP);
        assert!(attempt.finish().is_err());
        assert_eq!(discover(&dir).unwrap().0, vec![saved.clone()]);
        drop(guard);
        Attempt::resume(&dir, &saved).unwrap().finish().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cleanup_and_restore_failures_report_both_without_changing_the_payload() {
        let dir = directory();
        let saved = intent();
        let attempt = Attempt::begin(&dir, &saved).unwrap();
        let guard = fault(CLEANUP | PUBLISH);
        let error = attempt.finish().err().unwrap().to_string();
        assert!(error.contains("cleanup could not be synced"));
        assert!(error.contains("could not be restored"));
        assert_eq!(discover(&dir).unwrap().0, vec![saved.clone()]);
        drop(guard);
        Attempt::resume(&dir, &saved).unwrap().finish().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn durable_intent_survives_interruption_and_reuses_exact_payload() {
        let dir = directory();
        let mut saved = intent();
        let legacy = serde_json::to_value(&saved).unwrap();
        assert!(legacy.get("attachments").is_none());
        assert_eq!(serde_json::from_value::<Intent>(legacy).unwrap(), saved);
        saved.attachments.push(ev_protocol::Attachment {
            reference: "a".repeat(64),
            name: "Screenshot 1".into(),
            mime: "image/png".into(),
            size: 11,
            width: 1,
            height: 1,
        });
        drop(Attempt::begin(&dir, &saved).unwrap());
        let mut changed = saved.clone();
        changed.attachments[0].name = "Different payload".into();
        assert!(Attempt::begin(&dir, &changed).is_err());
        assert_eq!(discover(&dir).unwrap().0, vec![saved.clone()]);
        let retry = Attempt::begin(&dir, &saved).unwrap();
        assert!(
            Attempt::begin(&dir, &saved).is_err(),
            "another viewer must not race the retry"
        );
        retry.finish().unwrap();
        assert_eq!(discover(&dir).unwrap().0, [] as [Intent; 0]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn conflicting_payload_never_overwrites_the_original() {
        let dir = directory();
        let saved = intent();
        drop(Attempt::begin(&dir, &saved).unwrap());
        let mut changed = saved.clone();
        changed.prompt = "edited".into();
        assert!(Attempt::begin(&dir, &changed).is_err());
        assert_eq!(discover(&dir).unwrap().0, vec![saved]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn independent_records_do_not_require_a_workbench_or_shared_lease() {
        let dir = directory();
        let first = intent();
        let second = intent();
        let a = Attempt::begin(&dir, &first).unwrap();
        let b = Attempt::begin(&dir, &second).unwrap();
        assert_eq!(discover(&dir).unwrap().0.len(), 2);
        fs::write(dir.join("broken.json"), b"not json").unwrap();
        let (valid, errors) = discover(&dir).unwrap();
        assert_eq!(valid.len(), 2);
        assert_eq!(errors.len(), 1);
        a.finish().unwrap();
        b.finish().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stale_recovery_never_recreates_a_completed_record() {
        let dir = directory();
        let saved = intent();
        Attempt::begin(&dir, &saved).unwrap().finish().unwrap();
        assert_eq!(
            Attempt::resume(&dir, &saved).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(discover(&dir).unwrap().0, [] as [Intent; 0]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unavailable_storage_retains_no_half_record() {
        let dir = directory();
        fs::write(&dir, b"not a directory").unwrap();
        assert!(Attempt::begin(&dir, &intent()).is_err());
        assert_eq!(fs::read(&dir).unwrap(), b"not a directory");
        fs::remove_file(dir).unwrap();
    }
}
