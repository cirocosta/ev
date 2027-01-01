use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use axum::response::{IntoResponse, Response};
use ev_protocol::{DirectoryListing, FileEntry};
use rustix::fs::{Dir, FileType, Mode, OFlags};
use serde_json::{Value, json};

use crate::error::ServerError;

const MAX_ENTRIES: usize = 2000;
const MAX_PATHS: usize = 50_000;
const MAX_IMAGE: u64 = 8 << 20;

pub(crate) fn read(root: &str, path: &str) -> Result<Value, ServerError> {
    // validate and open the current file before consulting repository metadata.
    let mut file = ev_session::read_file(root, path)?;
    if let Some(head) = git_head(root, path) {
        file["git_head"] = json!(head);
    }
    Ok(file)
}

pub(crate) fn read_session(
    session: &ev_session::Session,
    path: &str,
    defer_head: bool,
    known_version: Option<&str>,
) -> Result<Value, ServerError> {
    let (mut file, target) =
        if let Some(version) = known_version.filter(|version| defer_head && !version.is_empty()) {
            let Some(changed) = session.read_file_if_changed(path, version)? else {
                return Ok(Value::Null);
            };
            changed
        } else {
            session.read_file(path)?
        };
    if defer_head {
        let version = file["version"].as_str().expect("working file version");
        file["head_version"] = json!(head_version(version, &target));
    } else if let Some(head) = target_git_head(&target) {
        file["git_head"] = json!(head);
    }
    Ok(file)
}

pub(crate) fn read_session_head(
    session: &ev_session::Session,
    path: &str,
    version: &str,
) -> Result<Option<String>, ServerError> {
    let (save_version, target) = session.read_file_version(path)?;
    if head_version(&save_version, &target) != version {
        return Ok(None);
    }
    Ok(target_git_head(&target))
}

fn head_version(save_version: &str, target: &Path) -> String {
    use sha2::{Digest, Sha256};
    // hard links share a save version, but Git selects HEAD text by path.
    let mut hash = Sha256::new();
    hash.update(save_version);
    hash.update([0]);
    hash.update(target.as_os_str().as_encoded_bytes());
    format!("{:x}", hash.finalize())
}

fn target_git_head(target: &Path) -> Option<String> {
    git_head(target.parent()?.to_str()?, target.file_name()?.to_str()?)
}

/// The prefix and HEAD's commit from `rev-parse`, or no commit where HEAD
/// resolves to none. Any other output is `None`, never a missing commit.
fn head_place(output: &[u8]) -> Option<(&str, Option<&str>)> {
    let place = std::str::from_utf8(output).ok()?;
    let place = place.strip_prefix("true\n")?.strip_suffix('\n')?;
    let object_id =
        |id: &str| matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    // a folder's name can hold a newline, but the prefix ends with a slash.
    let (prefix, head) = match place.rsplit_once('\n') {
        Some((prefix, head)) if object_id(head) => (prefix, Some(head)),
        _ => (place, None),
    };
    (prefix.is_empty() || prefix.ends_with('/')).then_some((prefix, head))
}

fn git_head(root: &str, path: &str) -> Option<String> {
    use ev_protocol::MAX_FILE_BYTES;
    let budget = Duration::from_secs(2);
    #[cfg(test)]
    let budget = if RELAXED_HEAD_ROOTS.lock().unwrap().contains(Path::new(root)) {
        Duration::from_secs(30)
    } else {
        budget
    };
    let deadline = std::time::Instant::now() + budget;
    let run = |args: &[&str]| {
        git_with_timeout(
            root,
            args,
            deadline.saturating_duration_since(std::time::Instant::now()),
        )
    };
    // resolve once: a concurrent commit cannot mix a tree from one HEAD with
    // content from another. Object reads run no filters, textconv, or helpers.
    // --revs-only leaves out a HEAD that does not resolve instead of failing.
    let place = run(&[
        "rev-parse",
        "--is-inside-work-tree",
        "--show-prefix",
        "--revs-only",
        "HEAD^{commit}",
    ])
    .ok()?;
    let (prefix, head) = head_place(&place)?;
    let Some(head) = head else {
        // an unborn branch has no tree; failed/timeout discovery is not an
        // empty baseline unless the symbolic branch is demonstrably absent.
        let branch = run(&["symbolic-ref", "-q", "HEAD"]).ok()?;
        let branch = std::str::from_utf8(&branch).ok()?.trim();
        let refs = run(&["for-each-ref", "--format=%(objectname)", "--", branch]).ok()?;
        return refs.is_empty().then(String::new);
    };
    let path = format!("{prefix}{path}");
    let tree = run(&[
        "--literal-pathspecs",
        "ls-tree",
        "-z",
        "--long",
        "--full-tree",
        head,
        "--",
        &path,
    ])
    .ok()?;
    if tree.is_empty() {
        return Some(String::new());
    }
    let entry = tree.strip_suffix(&[0])?;
    let (metadata, name) = entry.split_at(entry.iter().position(|&b| b == b'\t')?);
    if name.get(1..)? != path.as_bytes() {
        return None;
    }
    let fields: Vec<_> = std::str::from_utf8(metadata)
        .ok()?
        .split_ascii_whitespace()
        .collect();
    let &["100644" | "100755", "blob", oid, length] = fields.as_slice() else {
        return None;
    };
    let length: usize = length.parse().ok()?;
    if length > MAX_FILE_BYTES {
        return None;
    }
    let bytes = run(&["cat-file", "blob", oid]).ok()?;
    if bytes.len() > MAX_FILE_BYTES || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Reserve a dedicated slot before a cancellable HTTP request starts
/// blocking work. A disconnected caller cannot free a hung read's slot.
pub(crate) fn host_directories(call: crate::routes::Call) -> crate::routes::Pending {
    Box::pin(async move {
        let permit = call
            .app
            .config
            .directory_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                ServerError::new(
                    hyper::StatusCode::SERVICE_UNAVAILABLE,
                    ev_protocol::DIRECTORY_BUSY,
                    "directory browsing is busy",
                )
            })?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            scan_host_directories(&call)
        })
        .await
        .map_err(ServerError::from)?
    })
}

/// Whether an entry whose type the directory did not say is a folder, when
/// its lookup tells. One that is gone is none.
fn folder_by_stat(mode: Result<rustix::fs::RawMode, rustix::io::Errno>) -> Option<bool> {
    match mode {
        Ok(mode) => Some(FileType::from_raw_mode(mode) == FileType::Directory),
        Err(rustix::io::Errno::NOENT) => Some(false),
        Err(_) => None,
    }
}

fn scan_host_directories(call: &crate::routes::Call) -> crate::routes::Reply {
    let path = crate::sessions::expand_home(call.query("path"))?;
    if !Path::new(&path).is_absolute() || path.len() > 4096 || path.contains('\0') {
        return Err(ServerError::invalid("use an absolute directory path or ~/"));
    }
    let file = rustix::fs::open(
        path.as_str(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(ServerError::path)?;
    let entries = Dir::read_from(&file).map_err(std::io::Error::from)?;
    let mut names = Vec::new();
    let mut truncated = false;
    for (at, entry) in entries.enumerate() {
        if at == MAX_PATHS {
            truncated = true;
            break;
        }
        let entry = entry.map_err(std::io::Error::from)?;
        let kind = entry.file_type();
        if kind != FileType::Directory && kind != FileType::Unknown {
            continue;
        }
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if name == "."
            || name == ".."
            || name.eq_ignore_ascii_case(".git")
            || name.chars().any(char::is_control)
        {
            continue;
        }
        if kind == FileType::Unknown {
            let stat = rustix::fs::statat(
                &file,
                entry.file_name(),
                rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
            );
            match folder_by_stat(stat.map(|stat| stat.st_mode)) {
                Some(true) => {}
                Some(false) => continue,
                // it may be a folder: the list is not the whole of them
                None => {
                    truncated = true;
                    continue;
                }
            }
        }
        if names.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        names.push(name.to_owned());
    }
    names.sort_unstable();
    Ok(crate::routes::json_response(ev_protocol::HostDirectories {
        names,
        truncated,
    }))
}

/// Directory listings kept while their directory is unchanged. Reading
/// 2000 entries costs the kernel most of a millisecond; checking the
/// directory's stamp costs one `fstat`.
#[derive(Default)]
pub(crate) struct Listings(Mutex<Kept>);
#[derive(Default)]
struct Kept {
    listed: HashMap<(i128, i128), Listed>,
    /// The kept directories, least recently used first.
    order: VecDeque<(i128, i128)>,
    bytes: usize,
}
struct Listed {
    stamp: Stamp,
    path: String,
    body: Bytes,
}
/// What changes when a directory gains, loses or renames an entry.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime: (i128, i128),
    ctime: (i128, i128),
    size: i128,
}
/// The most directories the listings keep.
const KEPT_LISTINGS: usize = 64;
/// The most listing bytes kept: 2000 names of 255 bytes make about
/// 560 KiB, so the count alone does not bound them.
const KEPT_BYTES: usize = 16 << 20;
/// A directory changed this recently may change again within its
/// filesystem's timestamp granularity, unseen by its stamp.
const SETTLE: Duration = Duration::from_secs(2);

impl Kept {
    fn hit(&mut self, key: (i128, i128), stamp: Stamp, path: &str) -> Option<Bytes> {
        let listed = self.listed.get(&key)?;
        if listed.stamp != stamp || listed.path != path {
            return None;
        }
        let body = listed.body.clone();
        self.touch(key);
        Some(body)
    }
    fn touch(&mut self, key: (i128, i128)) {
        if let Some(at) = self.order.iter().position(|kept| *kept == key) {
            self.order.remove(at);
        }
        self.order.push_back(key);
    }
    /// Keeps `listed`, dropping the least recently used directories it
    /// needs room from; a body past the whole budget is not kept.
    fn keep(&mut self, key: (i128, i128), listed: Listed) {
        if listed.body.len() > KEPT_BYTES {
            return;
        }
        if let Some(old) = self.listed.remove(&key) {
            self.bytes -= old.body.len();
        }
        while self.listed.len() >= KEPT_LISTINGS || self.bytes + listed.body.len() > KEPT_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.listed.remove(&oldest) {
                self.bytes -= old.body.len();
            }
        }
        self.bytes += listed.body.len();
        self.listed.insert(key, listed);
        self.touch(key);
    }
}

/// Whether `file` is on a filesystem known to be local. A network or
/// FUSE mount may answer `fstat` from directory attributes it cached
/// (see nfs(5)), so a listing kept by its stamp could outlive a change.
fn local_filesystem(file: &File) -> bool {
    let Ok(stat) = rustix::fs::fstatfs(file) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        let name: Vec<u8> = stat
            .f_fstypename
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c.cast_unsigned())
            .collect();
        matches!(name.as_slice(), b"apfs" | b"hfs")
    }
    #[cfg(not(target_os = "macos"))]
    {
        // ext2-4, xfs, btrfs, tmpfs, f2fs, zfs.
        const LOCAL: [i128; 6] = [
            0xEF53,
            0x5846_5342,
            0x9123_683E,
            0x0102_1994,
            0xF2F5_2010,
            0x2FC1_2FC1,
        ];
        LOCAL.contains(&i128::from(stat.f_type))
    }
}

pub(crate) fn list(listings: &Listings, root: &str, path: &str) -> Result<Response, ServerError> {
    let now = std::time::SystemTime::now();
    list_at(listings, root, path, now, local_filesystem)
}
/// [`list`] as of `now`, which decides whether the directory settled,
/// keeping listings of directories that `eligible` admits.
fn list_at(
    listings: &Listings,
    root: &str,
    path: &str,
    now: std::time::SystemTime,
    eligible: fn(&File) -> bool,
) -> Result<Response, ServerError> {
    let file = open(root, path, true)?;
    let stat = rustix::fs::fstat(&file).map_err(std::io::Error::from)?;
    // the field types differ by platform and backend; i128 holds each.
    let key = (i128::from(stat.st_dev), i128::from(stat.st_ino));
    let stamp = Stamp {
        mtime: (i128::from(stat.st_mtime), i128::from(stat.st_mtime_nsec)),
        ctime: (i128::from(stat.st_ctime), i128::from(stat.st_ctime_nsec)),
        size: i128::from(stat.st_size),
    };
    let local = eligible(&file);
    if local {
        let mut kept = listings.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(body) = kept.hit(key, stamp, path) {
            return Ok(listing_response(body));
        }
    }
    let settled = now
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|now| now.checked_sub(SETTLE))
        .is_some_and(|line| {
            let line = (i128::from(line.as_secs()), i128::from(line.subsec_nanos()));
            stamp.mtime < line && stamp.ctime < line
        });
    let mut entries = directory(&file)?;
    let truncated = entries.len() > MAX_ENTRIES;
    entries.truncate(MAX_ENTRIES);
    let entries = entries
        .into_iter()
        .map(|(name, directory)| FileEntry {
            name,
            directory,
            git_status: String::new(),
        })
        .collect();
    let body = Bytes::from(
        serde_json::to_vec(&DirectoryListing {
            path: path.to_owned(),
            entries,
            truncated,
            git_deferred: true,
        })
        .map_err(|e| ServerError::internal(e.to_string()))?,
    );
    if local && settled {
        let listed = Listed {
            stamp,
            path: path.to_owned(),
            body: body.clone(),
        };
        let mut kept = listings.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.keep(key, listed);
    }
    Ok(listing_response(body))
}
fn listing_response(body: Bytes) -> Response {
    ([("Content-Type", "application/json")], body).into_response()
}
pub(crate) fn status(root: &str, path: &str) -> Result<Value, ServerError> {
    let entries = directory(&open(root, path, true)?)?;
    Ok(json!({"path":path,"entries":git_status(root,path,&entries)}))
}
pub(crate) fn all(root: &str) -> Result<Value, ServerError> {
    let _ = open(root, "", true)?;
    if let Ok(bytes) = git(
        root,
        &[
            "ls-files",
            "-z",
            "-t",
            "--cached",
            "--deleted",
            "--others",
            "--exclude-standard",
        ],
    ) {
        let mut names = BTreeSet::new();
        let mut truncated = false;
        // the index still lists tracked paths removed from the worktree;
        // the same listing tags them R, where a check per file would cost a
        // stat each and fail on odd trees.
        let entries: Vec<(&[u8], &[u8])> = bytes
            .split(|b| *b == 0)
            .filter_map(|entry| Some((entry.get(..2)?, entry.get(2..)?)))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        let deleted: BTreeSet<&[u8]> = entries
            .iter()
            .filter(|(tag, _)| *tag == b"R ")
            .map(|(_, name)| *name)
            .collect();
        for (tag, name) in entries {
            if tag == b"R " || deleted.contains(name) {
                continue;
            }
            // a name that is not UTF-8 cannot be asked for: left out, so
            // that one such file does not fail the whole listing.
            let Ok(name) = std::str::from_utf8(name) else {
                continue;
            };
            if names.len() == MAX_PATHS {
                truncated = true;
                break;
            }
            if safe_parts(name, false).is_ok() {
                names.insert(name.to_owned());
            }
        }
        return Ok(json!({"files":names,"truncated":truncated}));
    }
    let root = open(root, "", true)?;
    let mut names = Vec::new();
    let mut truncated = false;
    walk(&root, "", 0, &mut names, &mut truncated, &mut 0)?;
    Ok(json!({"files":names,"truncated":truncated}))
}
fn walk(
    parent: &File,
    prefix: &str,
    depth: usize,
    names: &mut Vec<String>,
    truncated: &mut bool,
    directories: &mut usize,
) -> Result<(), ServerError> {
    // files are bounded by count; a tree of empty directories has none.
    *directories += 1;
    if depth > 64 || *directories > MAX_PATHS {
        *truncated = true;
        return Ok(());
    }
    for (name, directory) in directory(parent)? {
        if names.len() >= MAX_PATHS {
            *truncated = true;
            break;
        }
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if directory {
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let Ok(fd) =
                rustix::fs::openat(parent, name.as_str(), directory_flags(), Mode::empty())
            else {
                continue;
            };
            walk(
                &File::from(fd),
                &path,
                depth + 1,
                names,
                truncated,
                directories,
            )?;
        } else {
            names.push(path);
        }
    }
    Ok(())
}
fn directory(parent: &File) -> Result<Vec<(String, bool)>, ServerError> {
    let entries = Dir::read_from(parent).map_err(std::io::Error::from)?;
    let mut names = Vec::new();
    for entry in entries.take(MAX_PATHS + 1) {
        let entry = entry.map_err(std::io::Error::from)?;
        // as in `all`: a name that cannot be asked for is left out.
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if name == "." || name == ".." || name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let kind = entry.file_type();
        if kind == FileType::Directory || kind == FileType::RegularFile {
            names.push((name.to_owned(), kind == FileType::Directory));
        }
    }
    names.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(names)
}
pub(crate) fn image(root: &str, path: &str) -> Result<(Vec<u8>, &'static str), ServerError> {
    let file = open(root, path, false)?;
    let info = file.metadata()?;
    let len = info.len();
    if !info.is_file() || len > MAX_IMAGE {
        return Err(ServerError::invalid(
            "open an ordinary raster image of at most 8 MiB",
        ));
    }
    read_image(file, usize::try_from(len).expect("checked image cap"))
}

pub(crate) fn document_image(
    root: &str,
    path: &str,
) -> Result<(Vec<u8>, &'static str), ServerError> {
    const MAX_SVG: u64 = 256 * 1024;
    if !path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
    {
        return image(root, path);
    }
    let file = open(root, path, false)?;
    let info = file.metadata()?;
    if !info.is_file() || info.len() > MAX_SVG {
        return Err(ServerError::invalid(
            "open an ordinary SVG of at most 256 KiB",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_SVG + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SVG {
        return Err(ServerError::invalid("SVG exceeds 256 KiB"));
    }
    // Serve bytes to Desk's bounded renderer, not an active browser document.
    Ok((bytes, "application/octet-stream"))
}

fn read_image(file: File, checked_len: usize) -> Result<(Vec<u8>, &'static str), ServerError> {
    // Leave room for the EOF probe. The checked stat length is only a
    // capacity hint; the opened file could change size before the read.
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(checked_len + 1)
        .map_err(|_| ServerError::internal("could not allocate the raster image buffer"))?;
    file.take(MAX_IMAGE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err(ServerError::invalid("image exceeds 8 MiB"));
    }
    let mime = image_type(&bytes).ok_or_else(|| {
        ServerError::invalid("only PNG, JPEG, GIF or WebP raster images can be opened")
    })?;
    Ok((bytes, mime))
}
pub(crate) fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}
fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}
/// Why opening a caller-named entry failed. `Refused` keeps the errno
/// the fd-anchored walk produced, so a route can classify this one
/// entry without looking at the joined path again.
pub(crate) enum OpenError {
    /// The anchored, nofollow walk refused the entry itself.
    Refused(rustix::io::Errno),
    /// The worktree anchor itself could not be opened.
    Root(std::io::Error),
    /// The caller's path was rejected before any open.
    Path(ServerError),
}
pub(crate) fn open(root: &str, path: &str, directory: bool) -> Result<File, ServerError> {
    open_entry(root, path, directory).map_err(|error| match error {
        OpenError::Refused(errno) => ServerError::path(errno),
        OpenError::Root(error) => error.into(),
        OpenError::Path(error) => error,
    })
}
pub(crate) fn open_entry(root: &str, path: &str, directory: bool) -> Result<File, OpenError> {
    let parts = safe_parts(path, directory).map_err(OpenError::Path)?;
    let canonical = std::fs::canonicalize(root).map_err(OpenError::Root)?;
    let root = rustix::fs::open(&canonical, directory_flags(), Mode::empty())
        .map_err(|errno| OpenError::Root(std::io::Error::from(errno)))?;
    let mut file = File::from(root);
    for (index, part) in parts.iter().enumerate() {
        let flags = if directory || index < parts.len() - 1 {
            directory_flags()
        } else {
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
        };
        let next =
            rustix::fs::openat(&file, *part, flags, Mode::empty()).map_err(OpenError::Refused)?;
        file = File::from(next);
    }
    Ok(file)
}
fn safe_parts(path: &str, directory: bool) -> Result<Vec<&str>, ServerError> {
    if directory && path.is_empty() {
        return Ok(Vec::new());
    }
    if path.is_empty() || Path::new(path).is_absolute() || path.contains(['\\', '\0']) {
        return Err(ServerError::invalid("use a safe session-relative path"));
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|part| {
        part.is_empty() || *part == "." || *part == ".." || part.eq_ignore_ascii_case(".git")
    }) {
        return Err(ServerError::invalid(
            "paths cannot traverse links, dot components, or .git",
        ));
    }
    Ok(parts)
}
/// Git states for the listed `entries` of the directory at `path`.
fn git_status(root: &str, path: &str, entries: &[(String, bool)]) -> BTreeMap<String, String> {
    let allowed: BTreeSet<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    let mut result = BTreeMap::new();
    let Ok(bytes) = git(
        root,
        &[
            // a directory named like pathspec magic, as :notes, is a path.
            "--literal-pathspecs",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--",
            if path.is_empty() { "." } else { path },
        ],
    ) else {
        return result;
    };
    // only a listing with changes needs the workspace's place in the
    // checkout; when it cannot be read, report nothing, as before.
    if bytes.is_empty() {
        return result;
    }
    let Ok(prefix) = git(root, &["rev-parse", "--show-prefix"]) else {
        return result;
    };
    let Ok(prefix) = std::str::from_utf8(&prefix) else {
        return result;
    };
    let prefix = prefix.strip_suffix('\n').unwrap_or_default();
    let mut records = bytes.split(|b| *b == 0);
    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        // a rename or copy names its origin in a record of its own: taken
        // here, before any path below is skipped, or it reads as a status.
        if record[..2].contains(&b'R') || record[..2].contains(&b'C') {
            let _ = records.next();
        }
        let status = String::from_utf8_lossy(&record[..2]).trim().to_owned();
        let name = String::from_utf8_lossy(&record[3..]);
        // porcelain paths are repository-relative, even in a nested workspace.
        let Some(name) = name.strip_prefix(prefix) else {
            continue;
        };
        let relative = if path.is_empty() {
            name
        } else {
            let Some(relative) = name.strip_prefix(path).and_then(|s| s.strip_prefix('/')) else {
                continue;
            };
            relative
        };
        // Git names an untracked directory once; all it holds is untracked,
        // and listing each file would walk large untracked trees.
        if relative.is_empty() && status == "??" {
            for name in &allowed {
                result.insert((*name).to_owned(), status.clone());
            }
            continue;
        }
        let first = relative.split('/').next().unwrap_or_default();
        if allowed.contains(first) {
            result.insert(first.to_owned(), status);
        }
    }
    result
}
pub(crate) fn git(root: &str, args: &[&str]) -> Result<Vec<u8>, ServerError> {
    git_with_timeout(root, args, Duration::from_secs(5))
}
#[cfg(test)]
pub(crate) static GIT_CALLS: std::sync::Mutex<BTreeMap<PathBuf, usize>> =
    std::sync::Mutex::new(BTreeMap::new());

pub(crate) fn git_with_timeout(
    root: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>, ServerError> {
    use tokio::io::AsyncReadExt;
    let root = PathBuf::from(root);
    #[cfg(test)]
    if let Some(count) = GIT_CALLS.lock().unwrap().get_mut(&root) {
        *count += 1;
    }
    let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    tokio::runtime::Handle::current().block_on(async move {
        let mut command = tokio::process::Command::new("git");
        command
            .arg("-C")
            .arg(root)
            .args(["-c", "core.fsmonitor=false"])
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        for (key, _) in
            std::env::vars_os().filter(|(key, _)| key.as_encoded_bytes().starts_with(b"GIT_"))
        {
            command.env_remove(key);
        }
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            // metadata reads must not invoke a promisor remote's transport.
            // Git before 2.45 may not know the first of these, and every Git
            // takes the second as a list of the transports it may use: none.
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ServerError::internal("git stdout unavailable"))?;
        let operation = async {
            let mut bytes = Vec::new();
            stdout.take((16 << 20) + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > 16 << 20 {
                return Err(ServerError::invalid("git file listing exceeds 16 MiB"));
            }
            let status = child.wait().await?;
            if !status.success() {
                return Err(ServerError::invalid(
                    "directory is not a readable Git worktree",
                ));
            }
            Ok(bytes)
        };
        tokio::time::timeout(timeout, operation)
            .await
            .map_err(|_| {
                ServerError::new(
                    axum::http::StatusCode::GATEWAY_TIMEOUT,
                    "unavailable",
                    "Git status timed out",
                )
            })?
    })
}

#[cfg(test)]
static RELAXED_HEAD_ROOTS: std::sync::Mutex<BTreeSet<PathBuf>> =
    std::sync::Mutex::new(BTreeSet::new());

/// Keep HEAD content assertions independent of load, only for this fixture's Git root.
#[cfg(test)]
pub(crate) struct RelaxedHeadBudget(PathBuf);

#[cfg(test)]
impl RelaxedHeadBudget {
    pub(crate) fn for_root(root: &Path) -> Self {
        assert!(RELAXED_HEAD_ROOTS.lock().unwrap().insert(root.to_owned()));
        Self(root.to_owned())
    }
}

#[cfg(test)]
impl Drop for RelaxedHeadBudget {
    fn drop(&mut self) {
        RELAXED_HEAD_ROOTS.lock().unwrap().remove(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_read_that_cannot_finish_times_out() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(dir.path().join("input"))
                .status()
                .unwrap()
                .success()
        );
        // Git waits for a writer on this pipe, so even an idle host times out.
        let error = git_with_timeout(
            dir.path().to_str().unwrap(),
            &["hash-object", "--", "input"],
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::GATEWAY_TIMEOUT);
    }

    #[test]
    fn file_load_uses_head_not_index_or_worktree_and_handles_nested_magic_paths() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let repo = tempfile::tempdir().unwrap();
        sh(
            repo.path(),
            "git init -q && mkdir nested && printf 'HEAD text\\n' > 'nested/:note' && git add . && git -c user.name=t -c user.email=t@t commit -qm init && printf 'staged text\\n' > 'nested/:note' && git add . && printf 'disk text\\n' > 'nested/:note' && printf new > nested/untracked",
        );
        let nested = repo.path().join("nested");
        let _budget = RelaxedHeadBudget::for_root(&nested);
        let root = nested.to_str().unwrap();
        GIT_CALLS.lock().unwrap().insert(nested.clone(), 0);
        let file = read(root, ":note").unwrap();
        assert_eq!(file["content"], "disk text\n");
        assert_eq!(file["git_head"], "HEAD text\n");
        // each run is a process to start, so the baseline takes three.
        assert_eq!(GIT_CALLS.lock().unwrap().remove(&nested), Some(3));
        assert_eq!(read(root, "untracked").unwrap()["git_head"], "");
        assert!(read(root, "../nested/:note").is_err());
        assert!(read(root, ".git/config").is_err());
    }

    #[test]
    fn file_load_on_an_unborn_branch_has_an_empty_baseline() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let repo = tempfile::tempdir().unwrap();
        sh(
            repo.path(),
            "git init -q && mkdir nested && printf new | tee nested/note > note",
        );
        for root in [repo.path().to_owned(), repo.path().join("nested")] {
            let _budget = RelaxedHeadBudget::for_root(&root);
            assert_eq!(
                read(root.to_str().unwrap(), "note").unwrap()["git_head"],
                ""
            );
        }
    }

    #[test]
    fn file_load_without_repository_still_succeeds_without_baseline() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note"), "plain").unwrap();
        let file = read(dir.path().to_str().unwrap(), "note").unwrap();
        assert_eq!(file["content"], "plain");
        assert!(file.get("git_head").is_none());
    }

    #[test]
    fn head_reads_reject_all_but_small_text_files_without_running_helpers() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().to_str().unwrap();
        std::fs::write(
            repo.path().join("large"),
            vec![b'x'; ev_protocol::MAX_FILE_BYTES + 1],
        )
        .unwrap();
        std::fs::write(repo.path().join("binary"), b"a\0b").unwrap();
        std::fs::write(repo.path().join("latin1"), b"caf\xe9").unwrap();
        sh(
            repo.path(),
            "git init -q && printf original > regular && ln -s regular link && mkdir folder && printf a > folder/a && git add . && git update-index --add --cacheinfo 160000,$(git hash-object regular),module && git -c user.name=t -c user.email=t@t commit -qm init && git config core.fsmonitor 'touch helper-ran' && git config diff.bad.textconv 'touch helper-ran' && printf '* diff=bad\\n' > .gitattributes && rm link && printf safe > link && printf safe > large && printf safe > binary && printf safe > latin1 && rm -r folder && printf safe > folder && printf safe > module",
        );
        let _budget = RelaxedHeadBudget::for_root(repo.path());
        assert_eq!(read(root, "regular").unwrap()["git_head"], "original");
        for path in ["large", "binary", "latin1", "link", "folder", "module"] {
            assert!(
                read(root, path).unwrap().get("git_head").is_none(),
                "{path}"
            );
        }
        assert!(!repo.path().join("helper-ran").exists());
    }

    #[test]
    fn head_place_takes_only_whole_output() {
        let sha1 = "a1".repeat(20);
        let sha256 = "b2".repeat(32);
        for (output, place) in [
            (format!("true\n\n{sha1}\n"), ("", Some(&sha1))),
            (format!("true\nin/\n{sha256}\n"), ("in/", Some(&sha256))),
            (format!("true\na\nb/\n{sha1}\n"), ("a\nb/", Some(&sha1))),
            ("true\n\n".into(), ("", None)),
            ("true\nin/\n".into(), ("in/", None)),
            ("true\na\nb/\n".into(), ("a\nb/", None)),
        ] {
            let place = (place.0, place.1.map(String::as_str));
            assert_eq!(head_place(output.as_bytes()), Some(place), "{output:?}");
            // cut short anywhere, it is never a whole commit or another place.
            for end in 0..output.len() {
                if let Some((prefix, head)) = head_place(&output.as_bytes()[..end]) {
                    assert_eq!((prefix, head), (place.0, None), "{:?}", &output[..end]);
                }
            }
        }
        for output in [
            "false\n\n".into(),
            "true\nin/\n\n".into(),
            format!("true\n\n{}\n", &sha1[1..]),
            format!("true\nin/\n{sha1}0\n"),
            format!("true\nin/\n{}\n", "g".repeat(40)),
            format!("true\nin\n{sha1}\n"),
        ] {
            assert_eq!(head_place(output.as_bytes()), None, "{output:?}");
        }
    }

    #[test]
    fn a_head_read_that_fails_is_not_an_empty_baseline() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let lose = |object: &str| {
            format!(
                "id=$(git rev-parse '{object}') && rm -f .git/objects/$(echo $id | cut -c1-2)/$(echo $id | cut -c3-)"
            )
        };
        for damage in [
            lose("HEAD"),
            lose("HEAD^{tree}"),
            lose("HEAD:note") + " && " + &lose("HEAD:in/note"),
            "echo nonsense > .git/$(git symbolic-ref HEAD)".into(),
            "echo nonsense > .git/HEAD".into(),
        ] {
            let repo = tempfile::tempdir().unwrap();
            sh(
                repo.path(),
                "git init -q && mkdir in && echo top > note && echo nested > in/note && git add . && git -c user.name=t -c user.email=t@t commit -qm init",
            );
            for (root, text) in [
                (repo.path().to_owned(), "top\n"),
                (repo.path().join("in"), "nested\n"),
            ] {
                let _budget = RelaxedHeadBudget::for_root(&root);
                let root = root.to_str().unwrap();
                assert_eq!(read(root, "note").unwrap()["git_head"], text);
            }
            sh(repo.path(), &damage);
            for root in [repo.path().to_owned(), repo.path().join("in")] {
                let _budget = RelaxedHeadBudget::for_root(&root);
                let file = read(root.to_str().unwrap(), "note").unwrap();
                assert!(file.get("git_head").is_none(), "{damage}: {file}");
            }
        }
    }

    #[test]
    fn a_head_read_in_a_partial_clone_fetches_nothing() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let repo = tempfile::Builder::new()
            .prefix("partial clone ")
            .tempdir()
            .unwrap();
        sh(
            repo.path(),
            "git init -q source && cd source && git config uploadpack.allowFilter true && echo text > note && ln -s note link && : > empty && git add . && git -c user.name=t -c user.email=t@t commit -qm init && cd .. && git clone -q --no-checkout --filter=blob:none --no-local source clone && cd clone && git config protocol.file.allow always && echo mine | tee note link empty new",
        );
        let clone = repo.path().join("clone");
        let _budget = RelaxedHeadBudget::for_root(&clone);
        let root = clone.to_str().unwrap();
        let objects = || git(root, &["count-objects", "-v"]).unwrap();
        let before = objects();
        for path in ["note", "link", "empty"] {
            let file = read(root, path).unwrap();
            assert!(file.get("git_head").is_none(), "{path}: {file}");
        }
        assert_eq!(read(root, "new").unwrap()["git_head"], "");
        assert_eq!(objects(), before);

        // any Git refuses the transport, also one that would fetch lazily.
        assert!(git(root, &["ls-remote", "origin"]).is_err());
        sh(&clone, "git ls-remote origin");

        // an empty file that is there has an empty baseline.
        sh(&clone, "git hash-object -w /dev/null");
        assert_eq!(read(root, "empty").unwrap()["git_head"], "");
    }

    /// Git runs as from the server's blocking threads.
    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn sh(dir: &std::path::Path, script: &str) {
        let status = std::process::Command::new("sh")
            .args(["-c", script])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(status.success(), "{script}");
    }

    #[test]
    fn git_status_handles_untracked_dirs_magic_names_and_nesting() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let repo = tempfile::tempdir().unwrap();
        sh(
            repo.path(),
            "git init -q && mkdir -p new/deep ':notes' app/src && echo a > new/deep/a && echo b > new/b && echo n > ':notes/n' && echo t > app/src/t && git -c user.name=t -c user.email=t@t add app && git -c user.name=t -c user.email=t@t commit -qm init && echo changed > app/src/t",
        );
        let root = repo.path().to_str().unwrap();
        // children of a directory Git reports once are all untracked.
        let new = &status(root, "new").unwrap()["entries"];
        assert_eq!(new["deep"], "??");
        assert_eq!(new["b"], "??");
        // a name like pathspec magic is a path.
        let notes = &status(root, ":notes").unwrap()["entries"];
        assert_eq!(notes["n"], "??");
        // a workspace nested in a checkout sees its own changes.
        let nested = repo.path().join("app");
        let nested = &status(nested.to_str().unwrap(), "").unwrap()["entries"];
        assert_eq!(nested["src"], "M");
    }

    #[test]
    fn the_picker_omits_deleted_tracked_files() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let repo = tempfile::tempdir().unwrap();
        sh(
            repo.path(),
            "git init -q && echo a > kept && echo b > gone && git add . && rm gone && echo n > new && echo skip > .gitignore && echo i > skip",
        );
        let listed = all(repo.path().to_str().unwrap()).unwrap();
        assert_eq!(listed["files"], json!([".gitignore", "kept", "new"]));
    }

    #[test]
    fn raster_read_checks_the_bytes_after_the_open_file_changes_size() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("raster.png");
        let max = usize::try_from(MAX_IMAGE).unwrap();
        let png = b"\x89PNG\r\n\x1a\n";

        for (before, after) in [(max, 32), (max - 1, max), (32, max + 1)] {
            std::fs::File::create(&path)
                .unwrap()
                .set_len(u64::try_from(before).unwrap())
                .unwrap();
            let opened = open(root.path().to_str().unwrap(), "raster.png", false).unwrap();
            let checked_len = usize::try_from(opened.metadata().unwrap().len()).unwrap();
            assert_eq!(checked_len, before);

            let mut contents = vec![b'x'; after];
            contents[..png.len()].copy_from_slice(png);
            // Rewrite this inode after stat, keeping the reader's descriptor open.
            std::fs::write(&path, &contents).unwrap();

            let result = read_image(opened, checked_len);
            if after <= max {
                assert_eq!(result.unwrap(), (contents, "image/png"));
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
                assert_eq!(error.message, "image exceeds 8 MiB");
                let error = image(root.path().to_str().unwrap(), "raster.png").unwrap_err();
                assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
                assert_eq!(
                    error.message,
                    "open an ordinary raster image of at most 8 MiB"
                );
            }
        }
    }

    #[test]
    fn refuses_links_and_parent_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "text").unwrap();
        std::os::unix::fs::symlink("file", root.path().join("link")).unwrap();
        assert!(open(root.path().to_str().unwrap(), "link", false).is_err());
        for path in [
            "../file",
            "/file",
            "a/../file",
            ".git/config",
            ".GIT/config",
            "a\\file",
            "a//file",
        ] {
            assert!(safe_parts(path, false).is_err(), "{path}");
        }
        assert_eq!(
            directory(&open(root.path().to_str().unwrap(), "", true).unwrap()).unwrap(),
            vec![("file".into(), false)]
        );
    }

    #[test]
    fn an_entry_of_unknown_type_is_left_out_only_when_its_lookup_tells() {
        use rustix::io::Errno;
        let mode = |kind: FileType| Ok(kind.as_raw_mode());
        assert_eq!(folder_by_stat(mode(FileType::Directory)), Some(true));
        assert_eq!(folder_by_stat(mode(FileType::RegularFile)), Some(false));
        assert_eq!(folder_by_stat(Err(Errno::NOENT)), Some(false));
        assert_eq!(folder_by_stat(Err(Errno::IO)), None);
    }

    /// Lists `rows` across a settle and a change, keeping listings only
    /// when `eligible` admits the directory; the answers are the same.
    fn listings_across_a_change(eligible: fn(&File) -> bool) -> Listings {
        use http_body_util::BodyExt as _;
        let body = |response: Response| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let bytes = rt
                .block_on(response.into_body().collect())
                .unwrap()
                .to_bytes();
            serde_json::from_slice::<DirectoryListing>(&bytes).unwrap()
        };
        let root = tempfile::tempdir().unwrap();
        let rows = root.path().join("rows");
        std::fs::create_dir(&rows).unwrap();
        std::fs::write(rows.join("a"), "").unwrap();
        let root = root.path().to_str().unwrap();
        let listings = Listings::default();
        let list = |now| body(list_at(&listings, root, "rows", now, eligible).unwrap());
        let kept = || listings.0.lock().unwrap().listed.len();
        let now = std::time::SystemTime::now();
        // a directory changed just now is read every time.
        let fresh = list(now);
        assert_eq!(fresh.entries.len(), 1);
        assert_eq!(kept(), 0);
        // once settled it may be kept, and a new entry moves its stamp.
        let later = now + 2 * SETTLE;
        assert_eq!(list(later), fresh);
        let admitted = kept();
        // backdate the stamp so the next entry cannot share its tick.
        let past = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        File::open(&rows).unwrap().set_modified(past).unwrap();
        let later = std::time::SystemTime::now() + 2 * SETTLE;
        assert_eq!(list(later), fresh);
        std::fs::create_dir(rows.join("b")).unwrap();
        let names: Vec<_> = list(later)
            .entries
            .iter()
            .map(|e| (e.name.clone(), e.directory))
            .collect();
        assert_eq!(names, [("b".to_owned(), true), ("a".to_owned(), false)]);
        assert_eq!(kept(), admitted);
        listings
    }

    #[test]
    fn kept_listing_follows_a_new_entry() {
        let listings = listings_across_a_change(|_| true);
        assert_eq!(listings.0.lock().unwrap().listed.len(), 1);
    }

    #[test]
    fn an_ineligible_directory_is_never_kept() {
        let listings = listings_across_a_change(|_| false);
        assert_eq!(listings.0.lock().unwrap().listed.len(), 0);
    }

    #[test]
    fn a_new_listing_evicts_one_old_one_within_the_byte_budget() {
        let stamp = Stamp {
            mtime: (1, 0),
            ctime: (1, 0),
            size: 0,
        };
        let listed = |len: usize| Listed {
            stamp,
            path: String::new(),
            body: Bytes::from(vec![b' '; len]),
        };
        let key = |n: i128| (1, n);
        let mut kept = Kept::default();
        for n in 0..64 {
            kept.keep(key(n), listed(100));
        }
        // a cold directory takes one place, not the whole warm set.
        kept.keep(key(64), listed(100));
        let hits = (0..64)
            .rev()
            .filter(|&n| kept.hit(key(n), stamp, "").is_some())
            .count();
        assert_eq!(hits, 63);
        assert_eq!(kept.bytes, 64 * 100);
        // bytes bound what is kept, too: a large body evicts the least
        // recently used until it fits, and one past the budget is served
        // without evicting anything.
        kept.keep(key(65), listed(KEPT_BYTES - 10 * 100));
        assert_eq!(kept.listed.len(), 11);
        assert!(kept.bytes <= KEPT_BYTES);
        kept.keep(key(66), listed(KEPT_BYTES + 1));
        assert_eq!(kept.listed.len(), 11);
        assert!(kept.hit(key(66), stamp, "").is_none());
        // replacing a kept directory's body counts its new size only.
        kept.keep(key(65), listed(100));
        assert_eq!(kept.bytes, 11 * 100);
    }
}
