//! Explicit workspace export of delivered human attachments.
use crate::files::io_error;
use crate::{
    Arc, AtomicBool, Ordering, Path, PathBuf, Result, Session, SessionError, json, lock, text,
};
use ev_protocol::model::{ToolCall, ToolSpec};
use ev_tools::{ToolError, ToolExtension, ToolResult};
use rustix::fs::{Mode, OFlags, fstat, open, openat};
use std::{
    fs::File,
    io::Write,
    os::fd::{AsFd, OwnedFd},
    sync::{OnceLock, Weak},
};

const NAME: &str = "save_attachment";
#[cfg(target_os = "linux")]
const DIRECTORY_ACCESS: OFlags = OFlags::PATH;
#[cfg(not(target_os = "linux"))]
const DIRECTORY_ACCESS: OFlags = OFlags::RDONLY;
const DIRECTORY: OFlags = DIRECTORY_ACCESS
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(crate) struct SaveAttachment {
    session: Weak<Session>,
}

pub(crate) struct WorkspaceRoot {
    configured: PathBuf,
    canonical: PathBuf,
    fd: OwnedFd,
}

impl WorkspaceRoot {
    pub(crate) fn pinned<'a>(slot: &'a OnceLock<Self>, path: &Path) -> Result<&'a Self> {
        if let Some(root) = slot.get() {
            return Ok(root);
        }
        // a failed open must not poison the slot; a successful pin is never replaced.
        let root = Self::pin(path)?;
        Ok(slot.get_or_init(|| root))
    }

    fn pin(path: &Path) -> Result<Self> {
        Self::open_admitted(path, path.canonicalize()?)
    }

    fn open_admitted(path: &Path, canonical: PathBuf) -> Result<Self> {
        let fd = Self::open_canonical(&canonical)?;
        Ok(Self {
            configured: path.to_owned(),
            canonical,
            fd,
        })
    }

    fn open_canonical(path: &Path) -> Result<OwnedFd> {
        let mut fd = open("/", DIRECTORY, Mode::empty()).map_err(io_error)?;
        for component in path.iter().skip(1) {
            fd = openat(&fd, component, DIRECTORY, Mode::empty()).map_err(io_error)?;
        }
        Ok(fd)
    }

    fn verify(&self) -> Result<()> {
        if self.configured.canonicalize()? != self.canonical {
            return Err(SessionError::conflict("attachment workspace root changed"));
        }
        same_directory(&self.fd, &Self::open_canonical(&self.canonical)?)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(rename = "ref")]
    reference: String,
    path: String,
}

impl SaveAttachment {
    pub(crate) fn new(session: &Arc<Session>) -> Self {
        Self {
            session: Arc::downgrade(session),
        }
    }

    fn resolve(&self, call: &ToolCall) -> Result<(Arc<Session>, Request, String, String)> {
        let request = Request::deserialize(&call.arguments)
            .map_err(|error| SessionError::invalid(error.to_string()))?;
        if !ev_protocol::is_lower_hex(&request.reference, 64) {
            return Err(SessionError::invalid(
                "attachment reference must be a SHA-256 hash",
            ));
        }
        components(&request.path)?;
        let session = self
            .session
            .upgrade()
            .ok_or_else(|| SessionError::unavailable("session closed"))?;
        let mime = {
            let owner = lock(&session.inner);
            owner
                .state
                .delivered_attachment_mime(&request.reference)
                .map(str::to_owned)
        }
        .ok_or_else(|| {
            SessionError::invalid(
                "ref is not an attachment from a delivered human input in this session",
            )
        })?;
        let extension = match mime.as_str() {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            _ => return Err(SessionError::invalid("unsupported attachment MIME type")),
        };
        let path = Path::new(&request.path).with_extension(extension);
        let path = path.to_str().expect("UTF-8 input and extension").to_owned();
        Ok((session, request, mime, path))
    }

    pub(crate) fn save(
        &self,
        call: &ToolCall,
        cancel: &AtomicBool,
        after_verify: impl FnOnce(),
    ) -> Result<ToolResult> {
        let (session, request, mime, path) = self.resolve(call)?;
        let bytes = session.blob(&request.reference)?;
        if text(&crate::blobs::describe(&bytes)?, "mime") != mime {
            return Err(SessionError::invalid(
                "attachment MIME type does not match the stored bytes",
            ));
        }
        // keep the same directory open across verification. a path alone does
        // not identify the directory if it is replaced before the first pin.
        let candidate = if session.attachment_root.get().is_none() {
            Some(WorkspaceRoot::pin(Path::new(&session.cwd()))?)
        } else {
            None
        };
        let admitted = session.verify_workspace_path()?;
        let root = session
            .attachment_root
            .get()
            .or(candidate.as_ref())
            .expect("an existing or candidate workspace root");
        if admitted
            .as_ref()
            .is_some_and(|path| path != &root.canonical)
        {
            return Err(SessionError::conflict("attachment workspace root changed"));
        }
        after_verify();
        // do not cache an invalid candidate; the next save may retry.
        root.verify()?;
        let workspace = match candidate {
            Some(root) => session.attachment_root.get_or_init(|| root),
            None => session
                .attachment_root
                .get()
                .expect("workspace root pinned"),
        };
        publish(
            workspace,
            &session.config.directory,
            &path,
            &bytes,
            cancel,
            || {},
        )?;
        Ok(ToolResult::text(
            json!({"path":path,"mime":mime,"size":bytes.len(),"ref":request.reference}).to_string(),
        ))
    }
}

impl ToolExtension for SaveAttachment {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: NAME.into(),
            description: "Save the exact stored bytes of an attachment from a delivered human input in this session. Use the ref shown alongside the human input, or look it up in session_context messages. A known ref also works after compaction. The path is workspace-relative with an existing parent on this server. The extension is set from the stored MIME (.png, .jpg, .gif). Does not follow symlinks or replace existing entries. Returns path, MIME, size and ref. This is a write effect; ordinary chat attachments do not create files.".into(),
            parameters: json!({"type":"object","properties":{
                "ref":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                "path":{"type":"string","description":"Workspace-relative destination; the file extension is set by MIME."}
            },"required":["ref","path"],"additionalProperties":false}).into(),
        }]
    }

    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        (call.name == NAME).then(|| {
            self.resolve(call)
                .map(|(_, request, _, path)| {
                    Some(format!(
                        "create workspace attachment {path:?} from {}",
                        request.reference
                    ))
                })
                .map_err(|error| ToolError(error.to_string()))
        })
    }

    fn execute(&self, call: &ToolCall, cancel: &AtomicBool) -> Option<ToolResult> {
        (call.name == NAME).then(|| {
            self.save(call, cancel, || {})
                .unwrap_or_else(ToolResult::failure)
        })
    }
}

use serde::Deserialize as _;

fn components(path: &str) -> Result<Vec<&str>> {
    if path.chars().any(char::is_control) {
        return Err(SessionError::invalid(
            "file path must not contain control characters",
        ));
    }
    crate::files::components(path)
}

fn open_parent(root: &OwnedFd, parts: &[&str]) -> Result<OwnedFd> {
    let mut parent = root.as_fd().try_clone_to_owned()?;
    for part in parts {
        parent = openat(&parent, *part, DIRECTORY, Mode::empty()).map_err(io_error)?;
    }
    Ok(parent)
}

fn same_directory(prior: &OwnedFd, current: &OwnedFd) -> Result<()> {
    let prior = fstat(prior).map_err(io_error)?;
    let current = fstat(current).map_err(io_error)?;
    if (prior.st_dev, prior.st_ino) != (current.st_dev, current.st_ino) {
        return Err(SessionError::conflict(
            "attachment destination directory changed",
        ));
    }
    Ok(())
}

fn publish(
    workspace: &WorkspaceRoot,
    server_state: &Path,
    path: &str,
    bytes: &[u8],
    cancel: &AtomicBool,
    before_publish: impl FnOnce(),
) -> Result<()> {
    let parts = components(path)?;
    let dirs = &parts[..parts.len() - 1];
    workspace.verify()?;
    let parent = open_parent(&workspace.fd, dirs)?;
    let check_cancelled = || {
        if cancel.load(Ordering::Acquire) {
            Err(SessionError::conflict(
                "attachment save interrupted before publication",
            ))
        } else {
            Ok(())
        }
    };
    check_cancelled()?;
    #[cfg(target_os = "macos")]
    let mut file = open_stage(&parent, server_state, || {})?;
    #[cfg(not(target_os = "macos"))]
    let mut file = {
        let _ = server_state;
        open_stage(&parent)?
    };
    file.write_all(bytes)
        .map_err(|error| operation_error("write attachment stage", error.into()))?;
    file.sync_all()
        .map_err(|error| operation_error("sync attachment stage", error.into()))?;
    before_publish();
    check_cancelled()?;
    workspace.verify()?;
    let current_parent = open_parent(&workspace.fd, dirs)?;
    same_directory(&parent, &current_parent)?;
    check_cancelled()?;
    // neither syscall pins the verified ancestry through publication.
    #[cfg(target_os = "macos")]
    return clone_stage(&file, &workspace.fd, path);
    #[cfg(target_os = "linux")]
    return link_stage(&file, &current_parent, parts[parts.len() - 1]);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(unsupported_publication())
}

const ATTACHMENT_MODE: Mode = Mode::RUSR.union(Mode::WUSR);

#[cfg(target_os = "macos")]
fn open_stage(parent: &OwnedFd, server_state: &Path, after_create: impl FnOnce()) -> Result<File> {
    use rustix::fs::{AtFlags, fchmod, unlinkat};

    // trust the same server-owned directory that contains journals and blobs.
    // never create or remove a stage name in the contested destination.
    let state = WorkspaceRoot::pin(server_state).map_err(|error| {
        operation_error("open attachment staging directory in server state", error)
    })?;
    let device = |fd: &OwnedFd| {
        fstat(fd).map(|stat| stat.st_dev).map_err(|error| {
            operation_error("check attachment staging filesystem", io_error(error))
        })
    };
    if device(&state.fd)? != device(parent)? {
        return Err(SessionError::unavailable(
            "attachment destination must be on the same volume as server state on macOS",
        ));
    }
    // unlink before writing so cancellation and later failures need no path cleanup.
    let name = format!(".ev-attachment-{}", crate::new_id());
    let file = openat(
        &state.fd,
        name.as_str(),
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| operation_error("create attachment stage in server state", io_error(error)))?;
    after_create();
    unlinkat(&state.fd, name.as_str(), AtFlags::empty()).map_err(|error| {
        operation_error("unlink attachment stage in server state", io_error(error))
    })?;
    if fstat(&file).map_err(io_error)?.st_nlink != 0 {
        return Err(SessionError::conflict("attachment stage is still linked"));
    }
    fchmod(&file, ATTACHMENT_MODE)
        .map_err(|error| operation_error("set attachment stage permissions", io_error(error)))?;
    Ok(file.into())
}

#[cfg(target_os = "macos")]
fn clone_flags(release: &std::ffi::CStr) -> rustix::fs::CloneFlags {
    use rustix::fs::CloneFlags;

    // Darwin <sys/clonefile.h>. Before Darwin 25 the kernel rejects
    // RESOLVE_BENEATH. The lookup still starts at the pinned root,
    // components() excludes absolute paths and "..", and NOFOLLOW_ANY
    // forbids redirecting any component. Never retry a rejected lookup.
    const NOFOLLOW_ANY: CloneFlags = CloneFlags::from_bits_retain(0x0008);
    const RESOLVE_BENEATH: CloneFlags = CloneFlags::from_bits_retain(0x0010);
    let flags = CloneFlags::NOOWNERCOPY | NOFOLLOW_ANY;
    let major = release
        .to_str()
        .ok()
        .and_then(|s| s.split_once('.'))
        .and_then(|(major, _)| major.parse::<u32>().ok());
    match major {
        Some(1..=24) => flags,
        _ => flags | RESOLVE_BENEATH,
    }
}

#[cfg(target_os = "macos")]
fn clone_stage(file: &File, root: &OwnedFd, path: &str) -> Result<()> {
    let flags = clone_flags(rustix::system::uname().release());
    rustix::fs::fclonefileat(file, root, path, flags)
        .map_err(|error| operation_error("publish attachment with fclonefileat", io_error(error)))
}

#[cfg(target_os = "linux")]
fn open_stage(parent: &OwnedFd) -> Result<File> {
    openat(
        parent,
        ".",
        OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
        ATTACHMENT_MODE,
    )
    .map(File::from)
    .map_err(|error| operation_error("create attachment stage with O_TMPFILE", io_error(error)))
}

#[cfg(target_os = "linux")]
fn link_stage(file: &File, parent: &OwnedFd, leaf: &str) -> Result<()> {
    use rustix::fs::{AtFlags, linkat};
    use rustix::io::Errno;

    match linkat(file, "", parent, leaf, AtFlags::EMPTY_PATH) {
        Ok(()) => return Ok(()),
        // Linux reports ENOENT when the caller lacks CAP_DAC_READ_SEARCH.
        Err(Errno::NOENT) => {}
        Err(error) => {
            return Err(operation_error(
                "publish attachment with linkat",
                io_error(error),
            ));
        }
    }
    link_stage_via_procfs(file, parent, leaf)
}

#[cfg(target_os = "linux")]
fn link_stage_via_procfs(file: &File, parent: &OwnedFd, leaf: &str) -> Result<()> {
    use rustix::fs::{AtFlags, PROC_SUPER_MAGIC, fstatfs, linkat};
    use std::os::fd::AsRawFd;

    // follow only the procfs magic link for the live stage descriptor.
    let proc_fds = open("/proc/self/fd", DIRECTORY, Mode::empty()).map_err(|error| {
        operation_error(
            "open /proc/self/fd for attachment publication",
            io_error(error),
        )
    })?;
    if fstatfs(&proc_fds)
        .map_err(|error| {
            operation_error("verify procfs for attachment publication", io_error(error))
        })?
        .f_type
        != PROC_SUPER_MAGIC
    {
        return Err(SessionError::unavailable(
            "attachment publication requires procfs",
        ));
    }
    linkat(
        &proc_fds,
        file.as_raw_fd().to_string(),
        parent,
        leaf,
        AtFlags::SYMLINK_FOLLOW,
    )
    .map_err(|error| operation_error("publish attachment with linkat via procfs", io_error(error)))
}

fn operation_error(operation: &str, error: SessionError) -> SessionError {
    SessionError {
        message: format!("{operation}: {error}"),
        ..error
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn open_stage(_parent: &OwnedFd) -> Result<File> {
    Err(unsupported_publication())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn unsupported_publication() -> SessionError {
    SessionError::unavailable("safe attachment publication is unsupported on this platform")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_id;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn save_attachment_refuses_a_retargeted_workspace_alias() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let original = scratch.join("original");
        let replacement = scratch.join("replacement");
        let alias = scratch.join("alias");
        fs::create_dir_all(&original).unwrap();
        fs::create_dir(&replacement).unwrap();
        symlink(&original, &alias).unwrap();
        let workspace = WorkspaceRoot::pin(&alias).unwrap();
        workspace.verify().unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&replacement, &alias).unwrap();
        assert!(
            publish(
                &workspace,
                &scratch,
                "saved.gif",
                b"bytes",
                &AtomicBool::new(false),
                || {}
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(original).unwrap().count(), 0);
        assert_eq!(fs::read_dir(replacement).unwrap().count(), 0);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn save_attachment_saves_in_writable_parent_under_read_only_root() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        let parent = root.join("images");
        fs::create_dir_all(&parent).unwrap();
        let workspace = WorkspaceRoot::pin(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let result = publish(
            &workspace,
            &scratch,
            "images/saved.gif",
            b"bytes",
            &AtomicBool::new(false),
            || {
                assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
                assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
            },
        );
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        result.unwrap();
        assert_eq!(fs::read(parent.join("saved.gif")).unwrap(), b"bytes");
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn save_attachment_cannot_publish_a_competing_stage_name() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        fs::create_dir_all(&root).unwrap();
        let workspace = WorkspaceRoot::pin(&root).unwrap();
        let competing = root.join(".ev-attachment-competitor");
        publish(
            &workspace,
            &scratch,
            "saved.gif",
            b"attachment bytes",
            &AtomicBool::new(false),
            || {
                assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
                fs::write(&competing, b"competing bytes").unwrap();
            },
        )
        .unwrap();
        assert_eq!(
            fs::read(root.join("saved.gif")).unwrap(),
            b"attachment bytes"
        );
        assert_eq!(fs::read(&competing).unwrap(), b"competing bytes");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 1);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_attachment_keeps_both_lookup_guards_on_new_or_unknown_kernels() {
        assert_eq!(clone_flags(c"24.6.0").bits(), 0x000a);
        assert_eq!(clone_flags(c"25.0.0").bits(), 0x001a);
        assert_eq!(clone_flags(c"unknown").bits(), 0x001a);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_attachment_clone_refuses_symlinks_during_publication() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        fs::create_dir_all(root.join("images")).unwrap();
        symlink("images", root.join("alias")).unwrap();
        let workspace = WorkspaceRoot::pin(&root).unwrap();
        let mut stage = open_stage(&workspace.fd, &scratch, || {}).unwrap();
        stage.write_all(b"image").unwrap();

        // exercise the final syscall independently of the parent checks.
        assert!(clone_stage(&stage, &workspace.fd, "alias/file.png").is_err());
        clone_stage(&stage, &workspace.fd, "images/file.png").unwrap();
        assert_eq!(fs::read(root.join("images/file.png")).unwrap(), b"image");
        fs::remove_dir_all(scratch).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_attachment_stage_setup_never_exposes_a_workspace_entry() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let destination = scratch.join("workspace");
        let state = scratch.join("state");
        fs::create_dir_all(&destination).unwrap();
        fs::create_dir(&state).unwrap();
        let workspace = WorkspaceRoot::pin(&destination).unwrap();
        let mut counts = None;
        let file = open_stage(&workspace.fd, &state, || {
            counts = Some((
                fs::read_dir(&destination).unwrap().count(),
                fs::read_dir(&state).unwrap().count(),
            ));
        })
        .unwrap();
        assert_eq!(fstat(&file).unwrap().st_nlink, 0);
        assert_eq!(fs::read_dir(&state).unwrap().count(), 0);
        fs::remove_dir_all(scratch).unwrap();
        assert_eq!(counts, Some((0, 1)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_attachment_rejects_a_different_volume_before_stage_creation() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        fs::create_dir(&scratch).unwrap();
        // macOS mounts devfs separately from the filesystem holding temp_dir.
        let workspace = WorkspaceRoot::pin(Path::new("/dev")).unwrap();
        let error = open_stage(&workspace.fd, &scratch, || panic!("stage created")).unwrap_err();
        assert!(error.message.contains("same volume as server state"));
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn save_attachment_links_via_procfs_without_directory_read_access() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        let destination = root.join("images");
        fs::create_dir_all(&destination).unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o300)).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o100)).unwrap();
        let result = (|| -> Result<()> {
            let workspace = WorkspaceRoot::pin(&root)?;
            workspace.verify()?;
            let parent = open_parent(&workspace.fd, &["images"])?;
            let mut file = open_stage(&parent)?;
            file.write_all(b"attachment bytes")?;
            link_stage_via_procfs(&file, &parent, "saved.gif")?;
            assert!(link_stage_via_procfs(&file, &parent, "saved.gif").is_err());
            Ok(())
        })();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o700)).unwrap();
        result.unwrap();
        assert_eq!(
            fs::read(destination.join("saved.gif")).unwrap(),
            b"attachment bytes"
        );
        assert_eq!(fs::read_dir(destination).unwrap().count(), 1);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn save_attachment_retries_failed_pin_but_never_rebinds_success() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        let pin = OnceLock::new();
        assert!(WorkspaceRoot::pinned(&pin, &root).is_err());
        fs::create_dir_all(&root).unwrap();
        WorkspaceRoot::pinned(&pin, &root)
            .unwrap()
            .verify()
            .unwrap();
        fs::rename(&root, scratch.join("detached")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(
            WorkspaceRoot::pinned(&pin, &root)
                .unwrap()
                .verify()
                .is_err()
        );
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn save_attachment_cancel_after_staging_leaves_no_file() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        fs::create_dir_all(&root).unwrap();
        let workspace = WorkspaceRoot::pin(&root).unwrap();
        let cancel = AtomicBool::new(false);
        let error = publish(&workspace, &scratch, "saved.gif", b"bytes", &cancel, || {
            cancel.store(true, Ordering::Release);
        })
        .unwrap_err();
        assert!(error.to_string().contains("interrupted before publication"));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 1);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn save_attachment_refuses_a_symlink_replacing_a_workspace_ancestor() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let ancestor = scratch.join("ancestor");
        let root = ancestor.join("workspace");
        let outside = scratch.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(outside.join("workspace")).unwrap();
        let workspace = WorkspaceRoot::pin(&root).unwrap();
        let detached = scratch.join("detached");
        let result = publish(
            &workspace,
            &scratch,
            "saved.gif",
            b"bytes",
            &AtomicBool::new(false),
            || {
                fs::rename(&ancestor, &detached).unwrap();
                symlink(&outside, &ancestor).unwrap();
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_dir(outside.join("workspace")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(detached.join("workspace")).unwrap().count(), 0);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn save_attachment_rejects_parent_swaps_and_never_clobbers() {
        let scratch = std::env::temp_dir().join(format!("ev-attachment-{}", new_id()));
        let root = scratch.join("workspace");
        let outside = scratch.join("outside");
        fs::create_dir_all(root.join("images")).unwrap();
        fs::create_dir(&outside).unwrap();
        let cancel = AtomicBool::new(false);
        let workspace = WorkspaceRoot::pin(&root).unwrap();
        let write = |path| publish(&workspace, &scratch, path, b"new image", &cancel, || {});
        assert!(write("../outside/image.png").is_err());
        assert!(
            publish(
                &workspace,
                &scratch,
                "images/image.png",
                b"new image",
                &cancel,
                || {
                    fs::rename(root.join("images"), root.join("detached")).unwrap();
                    symlink(&outside, root.join("images")).unwrap();
                }
            )
            .is_err()
        );
        assert!(write("images/image.png").is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert_eq!(fs::read_dir(root.join("detached")).unwrap().count(), 0);
        let target = root.join("detached/image.png");
        assert!(
            publish(
                &workspace,
                &scratch,
                "detached/image.png",
                b"new image",
                &cancel,
                || {
                    fs::write(&target, b"winner").unwrap();
                }
            )
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), b"winner");
        fs::remove_file(&target).unwrap();
        symlink(outside.join("missing"), &target).unwrap();
        assert!(write("detached/image.png").is_err());
        assert!(fs::symlink_metadata(&target).unwrap().is_symlink());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert_eq!(fs::read_dir(root.join("detached")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        fs::remove_dir_all(scratch).unwrap();
    }
}
