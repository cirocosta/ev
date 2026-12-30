//! A daemon can die before its Git processes. Record what was already
//! present under the endpoint lock, before Git can touch the cache, and have
//! those processes hold the record's lock while they run. Only this host's
//! provisioners write a private acquisition cache.

use super::ref_hash;
use crate::{Error, Result, fs, invalid, valid_hex};
use rustix::{fs as rf, io::Errno, process};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{File, TryLockError},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
};
use tokio::process::Command;

const LIMIT: u64 = 256 << 10;

pub(super) struct Start<'a> {
    pub cache: &'a Path,
    pub selections: &'a [(&'a str, &'a str)],
}

impl Start<'_> {
    /// Pass the locked record to Git and its pack writers on fd 9. A writer
    /// can outlive this server, and a process group number can be reused.
    pub(super) fn command(self) -> Result<Command> {
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"umask 077; exec git "$@" 9<&0 </dev/null"#,
                "ev-fetch",
            ])
            .stdin(self.record()?);
        Ok(command)
    }

    /// Write the record of this fetch and lock it.
    pub(super) fn record(self) -> Result<File> {
        let dirs = Dirs::open(self.cache, true)?;
        let mut refs = Vec::new();
        for (_, branch) in self.selections {
            let hash = ref_hash(branch);
            match rf::statat(
                &dirs.refs,
                format!("{hash}.lock"),
                rf::AtFlags::SYMLINK_NOFOLLOW,
            ) {
                Ok(_) => {
                    return Err(Error::Conflict(
                        "unclaimed Git ref lock; inspect the cache manually".into(),
                    ));
                }
                Err(Errno::NOENT) => refs.push(hash),
                Err(e) => return Err(io::Error::from(e).into()),
            }
        }
        let bytes = serde_json::to_vec(&Pending {
            writer_lock: true,
            group: None,
            dirs: dirs.ids,
            refs,
            existing: packs(&dirs.pack)?,
        })?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid("too many temporary Git packs"));
        }
        let path = self.cache.with_extension("fetch");
        fs::replace(&path, &bytes)?;
        let file = fs::open_file(&path, fs::OpenMode::ReadOnly)?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(file)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending {
    /// Only a writer started under this contract can be ruled out by `try_lock`.
    #[serde(default)]
    writer_lock: bool,
    /// Set by an earlier version, whose Git processes hold no lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<u32>,
    dirs: [(u64, u64); 3],
    refs: Vec<String>,
    existing: BTreeSet<String>,
}

pub(super) fn pending(cache: &Path) -> Result<Option<Pending>> {
    let path = cache.with_extension("fetch");
    let file = match fs::open_file(&path, fs::OpenMode::ReadOnly) {
        Ok(file) => file,
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match file.try_lock() {
        Ok(()) => (),
        Err(TryLockError::WouldBlock) => {
            return Err(Error::Conflict(
                "a previous Git fetch is still running; retry later".into(),
            ));
        }
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let saved: Pending = serde_json::from_slice(&fs::read_from_file(file, LIMIT)?)?;
    // Require exactly one ownership scheme before removing any files.
    if saved.writer_lock == saved.group.is_some() {
        return Err(invalid("missing or conflicting Git fetch ownership"));
    }
    if !(1..=2).contains(&saved.refs.len()) || saved.refs.iter().any(|hash| !valid_hex(hash, 64)) {
        return Err(invalid("invalid pending Git fetch"));
    }
    if let Some(group) = saved.group {
        let group = i32::try_from(group)
            .ok()
            .filter(|&id| id > 1)
            .and_then(process::Pid::from_raw)
            .ok_or_else(|| invalid("invalid Git group"))?;
        // The free lock says nothing here, and the group's id may have been
        // reused. Only its absence shows that no Git still writes.
        if process::test_kill_process_group(group) != Err(Errno::SRCH) {
            return Err(Error::Conflict(format!(
                "an earlier Git fetch may still be running in {}. Keep {} until you verify all writers have stopped",
                cache.display(),
                path.display()
            )));
        }
    }
    fs::check_private_dir(cache)?;
    Ok(Some(saved))
}

impl Pending {
    pub(super) fn clean(self, cache: &Path) -> Result<()> {
        let dirs = Dirs::open(cache, false)?;
        if self.dirs != dirs.ids {
            return Err(Error::Conflict(
                "Git cache changed since interrupted fetch".into(),
            ));
        }
        for hash in self.refs {
            remove(&dirs.refs, &format!("{hash}.lock"))?;
        }
        for name in packs(&dirs.pack)?.difference(&self.existing) {
            remove(&dirs.pack, name)?;
        }
        forget(cache)
    }
}

pub(super) fn forget(cache: &Path) -> Result<()> {
    std::fs::remove_file(cache.with_extension("fetch"))?;
    Ok(())
}

struct Dirs {
    ids: [(u64, u64); 3],
    refs: File,
    pack: File,
}

impl Dirs {
    fn open(cache: &Path, create: bool) -> io::Result<Self> {
        fn id(dir: &File) -> io::Result<(u64, u64)> {
            let meta = dir.metadata()?;
            if meta.uid() != process::getuid().as_raw() {
                return Err(io::Error::other("unowned Git directory"));
            }
            Ok((meta.dev(), meta.ino()))
        }
        let root = File::from(rf::open(
            cache,
            rf::OFlags::RDONLY | rf::OFlags::NOFOLLOW | rf::OFlags::CLOEXEC | rf::OFlags::DIRECTORY,
            rf::Mode::empty(),
        )?);
        let refs = fs::child_directory(&root, "refs".as_ref())?;
        if create
            && let Err(e) = rf::mkdirat(&refs, "ev", rf::Mode::RWXU)
            && e != Errno::EXIST
        {
            return Err(e.into());
        }
        let refs = File::from(fs::child_directory(&refs, "ev".as_ref())?);
        let objects = fs::child_directory(&root, "objects".as_ref())?;
        let pack = File::from(fs::child_directory(&objects, "pack".as_ref())?);
        Ok(Self {
            ids: [id(&root)?, id(&refs)?, id(&pack)?],
            refs,
            pack,
        })
    }
}

fn packs(dir: &File) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in rf::Dir::read_from(dir)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().to_str()
            && let Some(suffix) = name.strip_prefix("tmp_pack_")
            && suffix.len() == 6
            && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            if names.len() as u64 >= LIMIT / 15 {
                return Err(io::Error::other("too many temporary Git packs"));
            }
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

fn remove(dir: &File, name: &str) -> Result<()> {
    let flags =
        rf::OFlags::RDONLY | rf::OFlags::NOFOLLOW | rf::OFlags::NONBLOCK | rf::OFlags::CLOEXEC;
    let file = match rf::openat(dir, name, flags, rf::Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => return Err(io::Error::from(e).into()),
    };
    fs::check_file(&file, Path::new(name))?;
    rf::unlinkat(dir, name, rf::AtFlags::empty()).map_err(io::Error::from)?;
    Ok(())
}
