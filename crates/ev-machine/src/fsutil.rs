//! Descriptor-relative operations inside operator-controlled private trees.

use std::fs::File;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
#[cfg(target_arch = "x86_64")]
use std::path::PathBuf;

#[cfg(target_arch = "x86_64")]
use ev_protocol::machine::FileIdentity;
use rustix::fs::{Mode, OFlags};

pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
pub(crate) fn clean_absolute(path: &Path) -> bool {
    path.to_str().is_some_and(|s| {
        s.starts_with('/')
            && !s.contains('\0')
            && (s == "/"
                || s[1..]
                    .split('/')
                    .all(|c| !c.is_empty() && c != "." && c != ".."))
    })
}
#[cfg(target_arch = "x86_64")]
pub(crate) fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
#[cfg(target_arch = "x86_64")]
pub(crate) fn identity(file: &File) -> io::Result<FileIdentity> {
    let m = file.metadata()?;
    if !m.is_file() || m.len() == 0 {
        return Err(invalid("expected a nonempty regular file"));
    }
    Ok(FileIdentity {
        device: m.dev(),
        inode: m.ino(),
        size: m.len(),
    })
}
pub(crate) fn private_file(file: &File) -> io::Result<()> {
    let m = file.metadata()?;
    if !m.is_file()
        || m.uid() != rustix::process::geteuid().as_raw()
        || m.mode() & 0o077 != 0
        || m.nlink() != 1
    {
        return Err(invalid(
            "expected a private owned regular file with one link",
        ));
    }
    Ok(())
}
pub(crate) fn open(path: &Path, flags: OFlags) -> io::Result<File> {
    Ok(rustix::fs::open(
        path,
        flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}
pub(crate) fn openat(dir: &File, name: &str, flags: OFlags, mode: Mode) -> io::Result<File> {
    Ok(rustix::fs::openat(
        dir,
        name,
        flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        mode,
    )?
    .into())
}

pub(crate) struct Directory {
    pub file: File,
    #[cfg(target_arch = "x86_64")]
    pub path: PathBuf,
}
impl Directory {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !clean_absolute(path) {
            return Err(invalid("directory path must be absolute and clean"));
        }
        let dir = Self {
            file: open(path, OFlags::RDONLY | OFlags::DIRECTORY)?,
            #[cfg(target_arch = "x86_64")]
            path: path.to_owned(),
        };
        dir.check_private()?;
        Ok(dir)
    }
    #[cfg(target_arch = "x86_64")]
    pub fn child(&self, name: &str) -> io::Result<Self> {
        let dir = Self {
            file: openat(
                &self.file,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY,
                Mode::empty(),
            )?,
            path: self.path.join(name),
        };
        dir.check_private()?;
        Ok(dir)
    }
    pub fn check_private(&self) -> io::Result<()> {
        let m = self.file.metadata()?;
        if !m.is_dir()
            || m.uid() != rustix::process::geteuid().as_raw()
            || m.permissions().mode() & 0o077 != 0
        {
            return Err(invalid("directory must be private and owned by this user"));
        }
        Ok(())
    }
    #[cfg(target_arch = "x86_64")]
    pub fn check_path(&self) -> io::Result<()> {
        self.check_private()?;
        let actual = Self::open(&self.path)?;
        let a = self.file.metadata()?;
        let b = actual.file.metadata()?;
        if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
            return Err(invalid(
                "private directory was replaced; restore the retained allocation",
            ));
        }
        Ok(())
    }
}
