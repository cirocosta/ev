//! The local workspace's file operations, run on the hub's blocking pool.

use std::ffi::OsStr;
use std::fs::{File, Metadata, Permissions};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
#[cfg(target_os = "macos")]
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use ev_live::{
    Batch, BoxFuture, DirectoryUpdate, DocumentImageRequest, FileReadError, MAX_FILE_BYTES,
    RequestError, SaveError, SessionKey, Source, Unsupported,
};
use ev_protocol::{DirectoryListing, FileContent, FileEntry};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, fchown, open, openat, renameat, statat, unlinkat,
};
use rustix::process::{Gid, Uid};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

const IMAGE_BYTES: usize = 8 << 20;
const DIR_ENTRIES: usize = 4096;
static SAVE: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

pub(super) struct Files;

fn root_for(key: &SessionKey) -> PathBuf {
    if key.machine.as_ref() == "local-files" && Path::new(key.id.as_ref()).is_absolute() {
        PathBuf::from(key.id.as_ref())
    } else {
        PathBuf::new()
    }
}

impl Source for Files {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        _: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn list_dir(
        &self,
        key: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryListing, RequestError>> {
        let root = root_for(&key);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || listing(&root, path))
                .await
                .map_err(request_error)?
                .map_err(request_error)
        })
    }

    fn read_file(
        &self,
        key: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<FileContent, FileReadError>> {
        let root = root_for(&key);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let (parent, name) = parent_at(&root, &path).map_err(read_error)?;
                read_text(&parent, name, &path).map(|(file, ..)| file)
            })
            .await
            .map_err(request_error)?
        })
    }

    fn save_file(
        &self,
        key: SessionKey,
        file: FileContent,
    ) -> BoxFuture<'static, Result<FileContent, SaveError>> {
        let root = root_for(&key);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || save(&root, file))
                .await
                .map_err(request_error)?
        })
    }

    fn document_image(
        &self,
        request: DocumentImageRequest,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        let root = root_for(&request.session);
        Box::pin(async move {
            if root.as_os_str().is_empty() || root.as_os_str() != request.root.as_ref() {
                return Err(RequestError::new("The image workspace changed"));
            }
            tokio::task::spawn_blocking(move || {
                let (parent, name) = parent_at(&root, &request.path)?;
                let file = open_file(&parent, name, OFlags::RDONLY)?;
                if !file.metadata()?.is_file() {
                    return Err(io::Error::other("expected a regular image file"));
                }
                let bytes = read_bytes(&file, IMAGE_BYTES)?;
                if bytes.len() > IMAGE_BYTES {
                    return Err(io::Error::other("image must be at most 8 MB"));
                }
                Ok(Arc::from(bytes))
            })
            .await
            .map_err(request_error)?
            .map_err(request_error)
        })
    }
}

fn request_error(error: impl std::fmt::Display) -> RequestError {
    RequestError::new(&error.to_string())
}

fn read_error(error: io::Error) -> FileReadError {
    if error.kind() == io::ErrorKind::NotFound {
        FileReadError::Missing(error.to_string().into())
    } else {
        request_error(error).into()
    }
}

fn bad_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "path is outside the local workspace",
    )
}

fn search_flags() -> OFlags {
    #[cfg(target_os = "macos")]
    let access = OFlags::from_bits_retain(libc::O_SEARCH.cast_unsigned());
    #[cfg(target_os = "linux")]
    let access = OFlags::PATH;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let access = OFlags::RDONLY;
    access | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn dir_at(root: &Path, path: &Path) -> io::Result<File> {
    let root = root.strip_prefix("/").map_err(|_| bad_path())?;
    let flags = search_flags();
    let mut dir: File = open("/", flags, Mode::empty())?.into();
    for part in root.components().chain(path.components()) {
        let Component::Normal(name) = part else {
            return Err(bad_path());
        };
        dir = openat(&dir, name, flags, Mode::empty())?.into();
    }
    Ok(dir)
}

fn parent_at<'a>(root: &Path, path: &'a str) -> io::Result<(File, &'a OsStr)> {
    let path = Path::new(path);
    let parent = path.parent().ok_or_else(bad_path)?;
    let name = path.file_name().ok_or_else(bad_path)?;
    Ok((dir_at(root, parent)?, name))
}

fn readable_dir(dir: &File) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(dir, ".", flags, Mode::empty())?.into())
}

fn listing(root: &Path, path: String) -> io::Result<DirectoryListing> {
    let dir = readable_dir(&dir_at(root, Path::new(&path))?)?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | "..") || name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let mut kind = entry.file_type();
        if kind == FileType::Unknown {
            let stat = match statat(&dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            };
            kind = FileType::from_raw_mode(stat.st_mode);
        }
        if !matches!(kind, FileType::Directory | FileType::RegularFile) {
            continue;
        }
        if entries.len() == DIR_ENTRIES {
            truncated = true;
            break;
        }
        entries.push(FileEntry {
            name: name.to_owned(),
            directory: kind == FileType::Directory,
            git_status: String::new(),
        });
    }
    entries.sort_unstable_by(|a, b| {
        b.directory
            .cmp(&a.directory)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(DirectoryListing {
        path,
        entries,
        truncated,
        git_deferred: false,
    })
}

fn unsupported(kind: Unsupported, message: &'static str) -> FileReadError {
    FileReadError::Unsupported {
        kind,
        message: message.into(),
    }
}

fn open_file(parent: &File, name: &OsStr, access: OFlags) -> io::Result<File> {
    let flags = access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    Ok(openat(parent, name, flags, Mode::empty())?.into())
}

fn read_bytes(file: &File, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn read_text(
    parent: &File,
    name: &OsStr,
    path: &str,
) -> Result<(FileContent, File, Metadata), FileReadError> {
    let file = open_file(parent, name, OFlags::RDONLY).map_err(read_error)?;
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err(unsupported(Unsupported::Other, "expected a regular file"));
    }
    let bytes = read_bytes(&file, MAX_FILE_BYTES).map_err(read_error)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(unsupported(
            Unsupported::Oversized,
            "file must be at most 2.5 MiB",
        ));
    }
    let content = String::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
        .ok_or_else(|| unsupported(Unsupported::Binary, "file must contain UTF-8 text"))?;
    let version = version(&metadata, &content);
    Ok((
        FileContent {
            path: path.to_owned(),
            content,
            version,
            git_head: None,
        },
        file,
        metadata,
    ))
}

fn version(metadata: &Metadata, text: &str) -> String {
    format!(
        "{}:{}:{}:{}:{:x}",
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        Sha256::digest(text.as_bytes())
    )
}

fn check(parent: &File, name: &OsStr, file: &FileContent) -> Result<(File, Metadata), SaveError> {
    match read_text(parent, name, &file.path) {
        Ok((current, source, metadata)) if current.version == file.version => {
            Ok((source, metadata))
        }
        Ok((current, ..)) => Err(SaveError::Conflict {
            server: Some(Arc::new(current)),
        }),
        Err(FileReadError::Failed(error)) => Err(SaveError::Failed(error)),
        Err(_) => Err(SaveError::Conflict { server: None }),
    }
}

fn can_replace(metadata: &Metadata) -> io::Result<()> {
    if metadata.nlink() != 1 {
        return Err(io::Error::other(
            "cannot safely replace a file with multiple hard links",
        ));
    }
    if metadata.mode() & 0o6000 != 0 {
        return Err(io::Error::other(
            "cannot safely replace a file with set-ID permissions",
        ));
    }
    #[cfg(target_os = "macos")]
    if metadata.st_flags() & !(libc::UF_HIDDEN | libc::UF_NODUMP | libc::UF_OPAQUE) != 0 {
        return Err(io::Error::other(
            "cannot safely replace a file with these BSD flags",
        ));
    }
    Ok(())
}

fn copy_metadata(source: &File, staged: &File, metadata: &Metadata) -> io::Result<()> {
    let target = staged.metadata()?;
    let owner = (target.uid() != metadata.uid()).then(|| Uid::from_raw(metadata.uid()));
    let group = (target.gid() != metadata.gid()).then(|| Gid::from_raw(metadata.gid()));
    if owner.is_some() || group.is_some() {
        fchown(staged, owner, group)?;
    }
    // Apply the mode after changing ownership, which may clear mode bits.
    staged.set_permissions(Permissions::from_mode(metadata.mode() & 0o7777))?;
    #[cfg(target_os = "macos")]
    {
        super::mac_file::copy_file_attributes(source, staged)?;
        if metadata.st_flags() != target.st_flags() {
            super::mac_file::set_file_flags(staged, metadata.st_flags())?;
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = source;
    Ok(())
}

fn save(root: &Path, file: FileContent) -> Result<FileContent, SaveError> {
    save_with(root, file, || {})
}

fn save_with(
    root: &Path,
    mut file: FileContent,
    before_sync: impl FnOnce(),
) -> Result<FileContent, SaveError> {
    let refused = |error: io::Error| SaveError::Refused {
        code: "save failed".into(),
        message: error.to_string().into(),
    };
    if file.content.len() > MAX_FILE_BYTES || file.content.contains('\0') {
        return Err(refused(io::Error::other(
            "file must contain UTF-8 text of at most 2.5 MiB",
        )));
    }
    let (parent, name) = parent_at(root, &file.path).map_err(refused)?;
    let metadata = parent.metadata().map_err(refused)?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (metadata.dev(), metadata.ino(), name).hash(&mut hash);
    let stripe =
        usize::try_from(hash.finish() % SAVE.len() as u64).expect("save stripe fits usize");
    let _guard = SAVE[stripe]
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (source, metadata) = check(&parent, name, &file)?;
    can_replace(&metadata).map_err(refused)?;
    // Respect the file's write permissions even if its directory allows renaming it.
    open_file(&parent, name, OFlags::WRONLY).map_err(refused)?;

    let temporary = format!(".ev-save-{}", ev_client::new_input_id());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let mut staged: File = openat(&parent, temporary.as_str(), flags, Mode::RUSR | Mode::WUSR)
        .map_err(io::Error::from)
        .map_err(refused)?
        .into();
    let result = (|| -> Result<(), SaveError> {
        staged.write_all(file.content.as_bytes()).map_err(refused)?;
        copy_metadata(&source, &staged, &metadata).map_err(refused)?;
        before_sync();
        staged.sync_all().map_err(refused)?;
        // Reopen from the workspace root to notice a moved/replaced parent.
        let (live, _) = parent_at(root, &file.path).map_err(refused)?;
        let live = live.metadata().map_err(refused)?;
        let original = parent.metadata().map_err(refused)?;
        if (live.dev(), live.ino()) != (original.dev(), original.ino()) {
            return Err(SaveError::Conflict { server: None });
        }
        check(&parent, name, &file)?;
        renameat(&parent, temporary.as_str(), &parent, name)
            .map_err(io::Error::from)
            .map_err(refused)?;
        Ok(())
    })();
    if let Err(error) = result {
        if unlinkat(&parent, temporary.as_str(), AtFlags::empty()).is_err() {
            #[cfg(target_os = "macos")]
            {
                // The staged file may now deny unlink through its copied ACL.
                let _ = super::mac_file::clear_file_acl(&staged);
                let _ = unlinkat(&parent, temporary.as_str(), AtFlags::empty());
            }
        }
        return Err(error);
    }
    let unconfirmed = |error: io::Error| SaveError::Unconfirmed(error.to_string().into());
    file.version = version(&staged.metadata().map_err(unconfirmed)?, &file.content);
    readable_dir(&parent)
        .and_then(|directory| directory.sync_all())
        .map_err(unconfirmed)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn working(root: &Path, path: &str) -> FileContent {
        let (parent, name) = parent_at(root, path).unwrap();
        read_text(&parent, name, path).unwrap().0
    }

    #[test]
    fn size_limit_reports_the_actual_boundary_on_read_and_save() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join("file"), "start").unwrap();
        let mut draft = working(&root, "file");
        draft.content = "x".repeat(MAX_FILE_BYTES);
        let saved = save(&root, draft).unwrap();
        assert_eq!(working(&root, "file").content.len(), MAX_FILE_BYTES);
        let mut oversized = saved;
        oversized.content.push('x');
        assert!(
            matches!(save(&root, oversized), Err(SaveError::Refused { message, .. }) if message.contains("2.5 MiB"))
        );
        fs::write(root.join("file"), "x".repeat(MAX_FILE_BYTES + 1)).unwrap();
        let (parent, name) = parent_at(&root, "file").unwrap();
        assert!(
            matches!(read_text(&parent, name, "file"), Err(FileReadError::Unsupported { kind: Unsupported::Oversized, message }) if message.contains("2.5 MiB"))
        );
    }

    #[test]
    fn local_source_rejects_server_session_keys() {
        assert!(
            root_for(&SessionKey::new("server", "/tmp"))
                .as_os_str()
                .is_empty()
        );
        assert!(
            root_for(&SessionKey::new("local-files", "relative"))
                .as_os_str()
                .is_empty()
        );
    }

    #[test]
    fn held_save_does_not_block_an_unrelated_file_and_fences_aliases() {
        use std::hash::{Hash, Hasher};
        use std::sync::mpsc;
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        let parent = fs::metadata(root.join("nested")).unwrap();
        let index = |name: &str| {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            (parent.dev(), parent.ino(), OsStr::new(name)).hash(&mut hash);
            hash.finish() % 64
        };
        let other = (0..1000)
            .map(|n| format!("other-{n}"))
            .find(|name| index(name) != index("first"))
            .unwrap();
        fs::write(root.join("nested/first"), "old").unwrap();
        fs::write(root.join("nested").join(&other), "old").unwrap();
        let mut first = working(&root, "nested/first");
        let mut stale = working(&root.join("nested"), "first");
        let mut second = working(&root.join("nested"), &other);
        first.content = "first".into();
        stale.content = "stale".into();
        second.content = "second".into();
        let (entered, wait) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let (done, results) = mpsc::channel();
        std::thread::scope(|scope| {
            let first_root = root.clone();
            scope.spawn(move || {
                save_with(&first_root, first, || {
                    entered.send(()).unwrap();
                    hold.recv().unwrap();
                })
                .unwrap();
            });
            wait.recv().unwrap();
            let nested = root.join("nested");
            let alias = nested.clone();
            scope.spawn(move || {
                done.send(save(&nested, second)).unwrap();
            });
            scope.spawn(move || {
                assert!(matches!(
                    save(&alias, stale),
                    Err(SaveError::Conflict { .. })
                ));
            });
            let independent = results.recv_timeout(Duration::from_secs(2));
            release.send(()).unwrap();
            assert!(
                independent
                    .expect("unrelated save waited for first")
                    .is_ok()
            );
        });
    }

    #[test]
    fn saves_exact_bytes_and_rejects_a_stale_version() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = "file with spaces.txt";
        fs::write(root.join(path), b"old\r\n").unwrap();
        fs::set_permissions(root.join(path), Permissions::from_mode(0o640)).unwrap();

        let mut draft = working(&root, path);
        let stale = draft.clone();
        draft.content = "new\r\naccent é".to_owned();
        let saved = save(&root, draft).unwrap();
        assert_eq!(fs::read(root.join(path)).unwrap(), saved.content.as_bytes());
        assert_eq!(working(&root, path).version, saved.version);
        assert_eq!(fs::metadata(root.join(path)).unwrap().mode() & 0o777, 0o640);
        assert!(matches!(
            save(&root, stale),
            Err(SaveError::Conflict { server: Some(current) }) if current.content == saved.content
        ));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn a_replaced_folder_does_not_redirect_a_save() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("workspace");
        let outside = base.join("outside");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(root.join("nested/test.txt"), b"original").unwrap();
        fs::write(outside.join("test.txt"), b"untouched").unwrap();
        let mut draft = working(&root, "nested/test.txt");
        draft.content = "draft".to_owned();
        fs::rename(root.join("nested"), root.join("moved")).unwrap();
        symlink(&outside, root.join("nested")).unwrap();
        assert!(save(&root, draft).is_err());
        assert_eq!(fs::read(outside.join("test.txt")).unwrap(), b"untouched");
        assert_eq!(fs::read(root.join("moved/test.txt")).unwrap(), b"original");
    }

    #[test]
    fn save_refuses_to_break_a_hard_link() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join("file.txt"), "original").unwrap();
        fs::hard_link(root.join("file.txt"), root.join("second.txt")).unwrap();
        let mut draft = working(&root, "file.txt");
        draft.content = "draft".to_owned();

        assert!(matches!(
            save(&root, draft),
            Err(SaveError::Refused { message, .. }) if message.contains("hard links")
        ));
        assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"original");
        assert_eq!(fs::read(root.join("second.txt")).unwrap(), b"original");
        assert_eq!(fs::metadata(root.join("file.txt")).unwrap().nlink(), 2);
    }

    #[test]
    fn save_refuses_to_replace_a_set_id_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("file.txt");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o4700)).unwrap();
        let mut draft = working(&root, "file.txt");
        draft.content = "draft".to_owned();

        assert!(matches!(
            save(&root, draft),
            Err(SaveError::Refused { message, .. }) if message.contains("set-ID")
        ));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::metadata(path).unwrap().mode() & 0o7777, 0o4700);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replacement_preserves_acl_xattrs_ownership_and_hidden_flag() {
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("file.txt");
        fs::write(&path, b"original").unwrap();
        assert!(
            Command::new("/bin/chmod")
                .args(["+a", "everyone allow read"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let acl = || -> Vec<String> {
            let output = Command::new("/bin/ls")
                .arg("-lde")
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .skip(1)
                .map(str::to_owned)
                .collect()
        };
        let before = acl();
        assert_ne!(before.len(), 0);
        let original = File::open(&path).unwrap();
        super::super::mac_file::set_file_flags(&original, libc::UF_HIDDEN).unwrap();
        rustix::fs::fsetxattr(
            &original,
            "com.ev.local-test",
            b"keep this",
            rustix::fs::XattrFlags::empty(),
        )
        .unwrap();
        let meta = original.metadata().unwrap();
        let mut draft = working(&root, "file.txt");
        draft.content = "saved".to_owned();

        save(&root, draft).unwrap();

        let new = File::open(&path).unwrap();
        let new_meta = new.metadata().unwrap();
        let mut value = [0; 9];
        let bytes = rustix::fs::fgetxattr(&new, "com.ev.local-test", &mut value[..]).unwrap();
        assert_eq!(&value[..bytes], b"keep this");
        assert_eq!(new_meta.st_flags(), meta.st_flags());
        assert_eq!((new_meta.uid(), new_meta.gid()), (meta.uid(), meta.gid()));
        assert_eq!(acl(), before);
        assert_eq!(fs::read(path).unwrap(), b"saved");
    }
}
