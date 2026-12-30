//! A daemon can die before its Git process group. Record the group and what
//! was already present under the endpoint lock, before Git can touch the
//! cache. Only this host's provisioners write a private acquisition cache.

use super::ref_hash;
use crate::{Error, Result, fs, invalid, valid_hex};
use rustix::{fs as rf, io::Errno, process};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet, fs::File, io, os::unix::fs::MetadataExt, path::Path, process::Stdio,
};
use tokio::{
    io::AsyncWriteExt as _,
    process::{Child, Command},
};

const LIMIT: u64 = 256 << 10;

pub(super) struct Start<'a> {
    pub cache: &'a Path,
    pub selections: &'a [(&'a str, &'a str)],
}

impl Start<'_> {
    pub(super) fn command() -> Command {
        // EOF before publication must not run a fetch. Pass every argument
        // verbatim and replace the gate so the group id stays the same.
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"read -r start && [ "$start" = go ] && umask 077 && exec git "$@" </dev/null"#,
                "ev-fetch",
            ])
            .stdin(Stdio::piped());
        command
    }

    pub(super) async fn release(self, child: &mut Child, pid: u32) -> Result<()> {
        self.record(pid)?;
        child
            .stdin
            .take()
            .ok_or_else(|| invalid("missing Git start pipe"))?
            .write_all(b"go\n")
            .await?;
        Ok(())
    }

    pub(super) fn record(self, pid: u32) -> Result<()> {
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
            group: pid,
            dirs: dirs.ids,
            refs,
            existing: packs(&dirs.pack)?,
        })?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid("too many temporary Git packs"));
        }
        fs::replace(&self.cache.with_extension("fetch"), &bytes)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending {
    group: u32,
    dirs: [(u64, u64); 3],
    refs: Vec<String>,
    existing: BTreeSet<String>,
}

pub(super) fn pending(cache: &Path) -> Result<Option<Pending>> {
    let bytes = match fs::read(&cache.with_extension("fetch"), LIMIT) {
        Ok(bytes) => bytes,
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let saved: Pending = serde_json::from_slice(&bytes)?;
    if !(2..=i32::MAX.cast_unsigned()).contains(&saved.group)
        || !(1..=2).contains(&saved.refs.len())
        || saved.refs.iter().any(|hash| !valid_hex(hash, 64))
    {
        return Err(invalid("invalid pending Git fetch"));
    }
    let group = process::Pid::from_raw(saved.group.cast_signed())
        .ok_or_else(|| invalid("invalid Git group"))?;
    // Never signal a stored id. Reuse or an uncertain result delays cleanup.
    if process::test_kill_process_group(group) != Err(Errno::SRCH) {
        return Err(Error::Conflict(
            "a previous Git fetch may still be running; retry later".into(),
        ));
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
