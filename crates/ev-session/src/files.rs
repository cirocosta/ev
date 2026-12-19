//! Human editor saves with descriptor-relative paths and optimistic versions.
use crate::ErrorCode;
use crate::journal::AppendClass;
use crate::{
    Arc, BTreeMap, Path, Result, Session, SessionError, Value, fs, json, lock, new_id, text,
};
use ev_protocol::MAX_FILE_BYTES as MAX_FILE;
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, renameat, unlinkat};
use sha2::{Digest as _, Sha256};
use std::{
    fs::{File, Metadata},
    io::{Read, Write},
    os::fd::OwnedFd,
};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct SaveRequest {
    path: String,
    content: String,
    version: String,
}

struct OpenFile {
    parent: OwnedFd,
    name: String,
    path: String,
    file: File,
}
impl OpenFile {
    fn open(root: &str, path: &str) -> Result<Self> {
        let parts = components(path)?;
        Self::open_parts(root, path, &parts, false)
    }
    fn open_skill(root: &str, path: &str) -> Result<Self> {
        let relative = components(path)?;
        // walk the admitted absolute root too; it may have changed during decoding.
        let mut parts: Vec<_> = root.split('/').filter(|part| !part.is_empty()).collect();
        parts.extend(relative);
        Self::open_parts("/", path, &parts, false)
    }
    fn captured(target: &Path, requested: &str) -> Result<Self> {
        let target = target
            .to_str()
            .ok_or_else(|| SessionError::invalid("file target must be UTF-8"))?;
        let parts: Vec<_> = target.split('/').filter(|part| !part.is_empty()).collect();
        if parts.is_empty() {
            return Err(SessionError::invalid("file must have a name"));
        }
        Self::open_parts("/", requested, &parts, true)
    }
    fn open_parts(root: &str, path: &str, parts: &[&str], accessible: bool) -> Result<Self> {
        // native known-file access needs search, not directory-list permission.
        let directory = if accessible {
            #[cfg(target_os = "macos")]
            let flags = OFlags::from_bits_retain(libc::O_SEARCH as _);
            #[cfg(target_os = "linux")]
            let flags = OFlags::PATH | OFlags::DIRECTORY;
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let flags = OFlags::RDONLY | OFlags::DIRECTORY;
            flags
        } else {
            OFlags::RDONLY | OFlags::DIRECTORY
        };
        // scoped roots may themselves be links; captured paths start at /.
        // components beneath either root must not follow newly introduced links.
        let mut parent =
            open(root, directory | OFlags::CLOEXEC, Mode::empty()).map_err(io_error)?;
        for part in &parts[..parts.len() - 1] {
            parent = openat(
                &parent,
                *part,
                directory | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io_error)?;
        }
        // Linux O_PATH permits replacement but cannot sync the directory. Prefer
        // a readable final parent; if unavailable, keep truthful save uncertainty.
        #[cfg(target_os = "linux")]
        if accessible
            && let Ok(readable) = openat(
                &parent,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
        {
            parent = readable;
        }
        let name = parts[parts.len() - 1].to_owned();
        let file: File = openat(
            &parent,
            name.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io_error)?
        .into();
        check_metadata(&file.metadata()?)?;
        Ok(Self {
            parent,
            name,
            path: path.into(),
            file,
        })
    }
    fn read(&mut self) -> Result<Value> {
        Ok(self.read_if_changed(None)?.expect("unconditional read"))
    }
    fn read_if_changed(&mut self, known_version: Option<&str>) -> Result<Option<Value>> {
        let (content, version) = self.read_text()?;
        Ok((known_version != Some(&version))
            .then(|| json!({"path":self.path,"content":content,"version":version})))
    }
    fn read_text(&mut self) -> Result<(String, String)> {
        let metadata = self.file.metadata()?;
        check_metadata(&metadata)?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut self.file)
            .take((MAX_FILE + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FILE || bytes.contains(&0) {
            return Err(SessionError::invalid(
                "file must be UTF-8 text of at most 2.5 MiB",
            ));
        }
        let content = String::from_utf8(bytes)
            .map_err(|_| SessionError::invalid("file must contain UTF-8 text"))?;
        let version = file_version(&metadata, content.as_bytes());
        Ok((content, version))
    }
}
pub(crate) fn components(path: &str) -> Result<Vec<&str>> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return Err(SessionError::invalid(
            "file path must be a relative path within the session directory",
        ));
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|part| {
        part.is_empty() || *part == "." || *part == ".." || part.eq_ignore_ascii_case(".git")
    }) {
        return Err(SessionError::invalid(
            "file path must not contain empty, dot, parent, or .git components",
        ));
    }
    Ok(parts)
}
pub(super) fn check_metadata(metadata: &Metadata) -> Result<()> {
    if !metadata.is_file() || metadata.len() > MAX_FILE as u64 {
        return Err(SessionError::invalid(
            "file must be a regular text file of at most 2.5 MiB",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o7000 != 0 {
            return Err(SessionError::invalid(
                "file has unsupported special permissions",
            ));
        }
    }
    Ok(())
}
pub(crate) fn io_error(error: rustix::io::Errno) -> SessionError {
    if error == rustix::io::Errno::NOENT {
        return SessionError::new(ErrorCode::NotFound, "no such file or directory");
    }
    std::io::Error::from_raw_os_error(error.raw_os_error()).into()
}

pub fn file_version(metadata: &Metadata, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for n in [
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime().cast_unsigned(),
            metadata.mtime_nsec().cast_unsigned(),
        ] {
            hash.update(n.to_le_bytes());
        }
    }
    #[cfg(not(unix))]
    hash.update(metadata.len().to_le_bytes());
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}
pub fn read_file(root: &str, path: &str) -> Result<Value> {
    OpenFile::open(root, path)?.read()
}

fn accessible_target(cwd: &str, path: &str) -> Result<crate::PathBuf> {
    if path.is_empty() {
        return Err(SessionError::invalid("file path must not be empty"));
    }
    let target = fs::canonicalize(Path::new(cwd).join(path)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            SessionError::new(ErrorCode::NotFound, "no such file or directory")
        } else {
            error.into()
        }
    })?;
    if target.to_str().is_none() {
        return Err(SessionError::invalid("file target must be UTF-8"));
    }
    Ok(target)
}

/// The catalog-validated skill directory for one request.
pub struct SkillRoot {
    session: Arc<Session>,
    path: String,
}

impl SkillRoot {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn save_file(self, client: &str, request: Value) -> Result<Value> {
        self.session.save_file_at(client, request, Some(self.path))
    }
}

// The test counter observes actual per-path operations, including ones
// performed during confinement before a file enters the edit fold.
macro_rules! change_path {
    ($step:literal, $path:expr) => {{
        #[cfg(test)]
        CHANGE_WORK.with_borrow_mut(|work| {
            if let Some(work) = work {
                work.push(($step, ($path).to_string()));
            }
        });
        Path::new($path)
    }};
}

impl Session {
    pub fn read_file(&self, path: &str) -> Result<(Value, crate::PathBuf)> {
        let (mut opened, target) = self.open_file(path)?;
        Ok((opened.read()?, target))
    }
    /// Read the same bounded working file, omitting the body only for an exact version match.
    pub fn read_file_if_changed(
        &self,
        path: &str,
        known_version: &str,
    ) -> Result<Option<(Value, crate::PathBuf)>> {
        let (mut opened, target) = self.open_file(path)?;
        Ok(opened
            .read_if_changed(Some(known_version))?
            .map(|file| (file, target)))
    }
    /// Validate the working text and return its save version and resolved target.
    pub fn read_file_version(&self, path: &str) -> Result<(String, crate::PathBuf)> {
        let (mut opened, target) = self.open_file(path)?;
        let (_, version) = opened.read_text()?;
        Ok((version, target))
    }
    /// Native text files use server-account access; pod snapshots stay confined.
    fn open_file(&self, path: &str) -> Result<(OpenFile, crate::PathBuf)> {
        self.verify_workspace()?;
        let (cwd, pod) = {
            let owner = lock(&self.inner);
            (
                text(&owner.state.session, "cwd").to_owned(),
                owner.state.has_pod(),
            )
        };
        if pod {
            return Ok((OpenFile::open(&cwd, path)?, Path::new(&cwd).join(path)));
        }
        let target = accessible_target(&cwd, path)?;
        Ok((OpenFile::captured(&target, path)?, target))
    }
    /// Keep native target coordination through the caller's final journal append.
    pub(crate) fn with_plan_file<T>(
        &self,
        cwd: &str,
        path: &str,
        accept: impl FnOnce(ev_protocol::FileContent) -> Result<T>,
    ) -> Result<T> {
        self.verify_workspace()?;
        ev_tools::files::coordination::coordinate(&Path::new(cwd).join(path), |_| {
            let value = OpenFile::open(cwd, path)?.read()?;
            let file: ev_protocol::FileContent = serde_json::from_value(value)?;
            if file.content.trim().is_empty() || file.content.len() > ev_protocol::MAX_PLAN_BYTES {
                return Err(SessionError::invalid(
                    "plan must be nonempty UTF-8 text of at most 256 KiB",
                ));
            }
            accept(file)
        })
        .map_err(|error| SessionError::unavailable(error.to_string()))?
    }
    #[cfg(feature = "test-support")]
    pub fn skill_root_resolutions(&self) -> u64 {
        self.skill_root_resolutions.load(crate::Ordering::Relaxed)
    }

    pub fn skill_root(self: Arc<Self>, location: &str) -> Result<SkillRoot> {
        #[cfg(feature = "test-support")]
        self.skill_root_resolutions
            .fetch_add(1, crate::Ordering::Relaxed);
        self.verify_workspace()?;
        let catalog = {
            let owner = lock(&self.inner);
            owner.state.session["skills"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        if location.is_empty() || !catalog.iter().any(|skill| text(skill, "path") == location) {
            return Err(SessionError::invalid(
                "this session's captured catalog does not list that skill location",
            ));
        }
        let root = Path::new(location)
            .parent()
            .ok_or_else(|| SessionError::invalid("skill path has no directory"))?;
        if !root.is_absolute() || fs::canonicalize(root)? != root {
            return Err(SessionError::conflict(
                "skill directory is no longer canonical; rediscover before editing",
            ));
        }
        Ok(SkillRoot {
            session: self,
            path: root.to_string_lossy().into_owned(),
        })
    }
    pub fn save_file(self: &Arc<Self>, client: &str, request: Value) -> Result<Value> {
        {
            let owner = lock(&self.inner);
            crate::pods::refuse_open_pod(&owner.state.session, owner.state.closed)?;
        }
        self.save_file_at(client, request, None)
    }
    fn save_file_at(
        self: &Arc<Self>,
        client: &str,
        request: Value,
        root: Option<String>,
    ) -> Result<Value> {
        self.verify_workspace()?;
        let SaveRequest {
            path,
            content,
            version,
        } = serde_json::from_value(request)?;
        if content.len() > MAX_FILE || content.contains('\0') {
            return Err(SessionError::invalid(
                "file content must be UTF-8 text of at most 2.5 MiB",
            ));
        }
        if root.is_some() {
            components(&path)?;
        }
        let cwd = {
            let mut owner = lock(&self.inner);
            self.action(&owner, client)?;
            if owner.saving {
                return Err(SessionError::conflict("another file save is in progress"));
            }
            owner.saving = true;
            text(&owner.state.session, "cwd").to_owned()
        };
        let scoped = root.is_some();
        let cwd = root.unwrap_or(cwd);
        let outcome = (|| {
            let _publication = ev_tools::files::coordination::publication();
            // capture the alias once; coordination and replacement use only this target.
            let absolute = if scoped {
                Path::new(&cwd).join(&path)
            } else {
                accessible_target(&cwd, &path)?
            };
            ev_tools::files::coordination::coordinate(&absolute, |key| {
                self.replace_file_at(
                    client,
                    &cwd,
                    SaveRequest {
                        path,
                        content,
                        version,
                    },
                    key,
                    scoped,
                )
            })
            .map_err(|error| SessionError::unavailable(error.to_string()))?
        })();
        {
            let mut owner = lock(&self.inner);
            owner.saving = false;
            self.changed.notify_all();
        }
        self.start_turn();
        outcome
    }
    #[expect(
        clippy::too_many_lines,
        reason = "keep atomic replacement and its uncertainty boundary together"
    )]
    fn replace_file_at(
        &self,
        client: &str,
        cwd: &str,
        request: SaveRequest,
        key: &Path,
        scoped: bool,
    ) -> Result<Value> {
        let SaveRequest {
            path,
            content,
            version,
        } = request;
        let journals = fs::canonicalize(&self.config.directory)?;
        if let Ok(target) = fs::canonicalize(key)
            && target.parent() == Some(journals.as_path())
            && target.extension().is_some_and(|ext| ext == "jsonl")
            && target
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(crate::valid_id)
        {
            // replacement would detach the owner's locked append descriptor.
            return Err(SessionError::invalid(
                "session journals are read-only in the file editor",
            ));
        }
        let mut opened = if scoped {
            OpenFile::open_skill(cwd, &path)?
        } else {
            OpenFile::captured(key, &path)?
        };
        let before = opened.read()?;
        if version.is_empty() || text(&before, "version") != version {
            return Err(SessionError::conflict(
                "file changed; reload it before saving",
            ));
        }
        let temporary = format!(".ev-save-{}", new_id());
        let mut temporary_file: File = openat(
            &opened.parent,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(io_error)?
        .into();
        let write = (|| -> Result<()> {
            temporary_file.set_permissions(opened.file.metadata()?.permissions())?;
            temporary_file.write_all(content.as_bytes())?;
            temporary_file.sync_all()?;
            let mut current: File = openat(
                &opened.parent,
                opened.name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io_error)?
            .into();
            let metadata = current.metadata()?;
            check_metadata(&metadata)?;
            let mut bytes = Vec::new();
            Read::by_ref(&mut current)
                .take((MAX_FILE + 1) as u64)
                .read_to_end(&mut bytes)?;
            if file_version(&metadata, &bytes) != version {
                return Err(SessionError::conflict(
                    "file changed; reload it before saving",
                ));
            }
            renameat(
                &opened.parent,
                temporary.as_str(),
                &opened.parent,
                opened.name.as_str(),
            )
            .map_err(io_error)?;
            Ok(())
        })();
        if write.is_err() {
            let _ = unlinkat(&opened.parent, temporary.as_str(), AtFlags::empty());
        }
        write?;
        ev_tools::files::coordination::human_saved(key);
        // return the committed snapshot, never a later writer's version.
        let metadata = temporary_file.metadata().map_err(|error| {
            SessionError::new(
                ErrorCode::SavedUncertain,
                format!(
                    "file saved, but version confirmation failed; reload before retrying: {error}"
                ),
            )
        })?;
        let saved_version = file_version(&metadata, content.as_bytes());
        let saved = json!({"path":path,"content":content,"version":saved_version});
        // rename committed; failures from here must tell the editor to reload.
        let before_content = text(&before, "content");
        // the key follows links, but the session and its tools name a file
        // below cwd as cwd spells it, which differs when cwd is a link (on
        // macOS, any path below /tmp or /var).
        let absolute = &fs::canonicalize(cwd)
            .ok()
            .and_then(|real| Some(Path::new(cwd).join(key.strip_prefix(real).ok()?)))
            .unwrap_or_else(|| key.to_path_buf());
        let mut facts = ev_tools::files::edit_summary(absolute, before_content, &content, false);
        let mut owner = lock(&self.inner);
        if owner
            .state
            .touched
            .contains(absolute.to_str().unwrap_or(""))
        {
            facts.before.clear();
        }
        let event = json!({"client":client,"edit":facts});
        if let Err(error) = self.append(
            &mut owner,
            "file.edit",
            "file_edit",
            event,
            AppendClass::Normal,
        ) {
            return Err(SessionError::new(
                ErrorCode::SavedUncertain,
                format!(
                    "file saved, but its session record failed; reload before retrying: {error}"
                ),
            ));
        }
        drop(owner);
        let parent_file: File = opened.parent.into();
        parent_file.sync_all().map_err(|e| {
            SessionError::new(
                ErrorCode::SavedUncertain,
                format!("file saved, but directory sync failed; reload before retrying: {e}"),
            )
        })?;
        Ok(saved)
    }

    pub fn changes(&self) -> Result<Value> {
        Ok(self.read_changes(true, None))
    }

    /// The same file rows and net counts, without constructing patch hunks.
    pub fn changes_summary(&self) -> Result<Value> {
        Ok(self.read_changes(false, None))
    }

    /// The recorded net patch for an absolute path or one relative to this session.
    pub fn file_change(&self, path: &str) -> Value {
        let path = {
            let owner = lock(&self.inner);
            Path::new(text(&owner.state.session, "cwd")).join(path)
        };
        self.read_changes(true, Some(&path))
    }

    fn read_changes(&self, hunks: bool, selected: Option<&Path>) -> Value {
        // file edits and tool results with edit facts both name an "edit".
        let events = self.events_mentioning("\"edit\"");
        // a pod reports its own edits; never read a server file it names.
        let confined = {
            let owner = lock(&self.inner);
            owner
                .state
                .has_pod()
                .then(|| crate::PathBuf::from(text(&owner.state.session, "cwd")))
        };
        let mut edits: BTreeMap<String, FoldedEdit> = BTreeMap::new();
        let mut order = Vec::new();
        for event in &events {
            let (edit, human) = if text(event, "type") == "file.edit" {
                (&event["file_edit"]["edit"], true)
            } else {
                // a program's nested result reports its edit as any tool's does.
                let result = if text(event, "type") == "codemode.result" {
                    &event["codemode_result"]
                } else {
                    &event["message"]
                };
                if result["failed"].as_bool().unwrap_or(false) {
                    continue;
                }
                (&result["facts"]["edit"], false)
            };
            let path = text(edit, "path");
            if path.is_empty()
                || selected.is_some_and(|wanted| Path::new(path) != wanted)
                || confined
                    .as_ref()
                    .is_some_and(|root| !resolves_within(root, change_path!("confine", path)))
            {
                continue;
            }
            // Equivalent recorded spellings (e.g. dir/./file) identify the
            // same selected file. Fold them in journal order under its first name.
            let key = if selected.is_some() {
                order.first().map_or(path, String::as_str)
            } else {
                path
            };
            if let Some(entry) = edits.get_mut(key) {
                entry.1 += 1;
                entry.2 += usize::from(human);
                entry.4 &= text(edit, "before_hash") == entry.3;
                entry.3 = text(edit, "after_hash").into();
            } else {
                order.push(path.to_owned());
                edits.insert(
                    path.into(),
                    (
                        edit.clone(),
                        1,
                        usize::from(human),
                        text(edit, "after_hash").into(),
                        true,
                    ),
                );
            }
        }
        let mut changes = Vec::new();
        for path in order {
            let edit = edits.remove(&path).expect("ordered edit");
            changes.push(render_change(&path, &edit, hunks));
        }
        json!({"files":changes})
    }
}
#[cfg(test)]
thread_local! {
    pub(crate) static CHANGE_WORK: std::cell::RefCell<Option<Vec<(&'static str, String)>>> =
        const { std::cell::RefCell::new(None) };
}

type FoldedEdit = (Value, usize, usize, String, bool);

fn render_change(
    path: &str,
    (first, count, human, last, chained): &FoldedEdit,
    hunks: bool,
) -> Value {
    let mut value = json!({"path":path,"edits":count,"human_edits":human,"created":first["created"].as_bool().unwrap_or(false)});
    if !hunks {
        value["net_available"] = json!(false);
    }
    let before = text(first, "before");
    if !first["created"].as_bool().unwrap_or(false)
        && short_hash(before.as_bytes()) != text(first, "before_hash")
    {
        value["note"] = json!("Its first version was not kept, so only its steps show.");
    } else {
        let gone = !change_path!("exists", path).exists();
        let after = if gone {
            String::new()
        } else if let Ok(text) = ev_tools::files::read_text(change_path!("read", path)) {
            text
        } else {
            value["note"] = json!("It is not a text file now.");
            return value;
        };
        let (added, removed) = if hunks {
            let facts =
                ev_tools::files::edit_facts(change_path!("hunks", path), before, &after, false);
            value["net"] = json!(facts.diff);
            let edit = facts.edit.expect("edit facts");
            (edit.added, edit.removed)
        } else {
            value["net_available"] = json!(true);
            ev_tools::files::edit_counts(before, &after)
        };
        value["added"] = json!(added);
        value["removed"] = json!(removed);
        let mut notes = Vec::new();
        if !change_path!("exists", path).exists() {
            notes.push("It is gone now.");
        }
        if !chained {
            notes.push("It also changed outside this session between its changes.");
        }
        if !last.is_empty() && short_hash(after.as_bytes()) != *last {
            notes.push("It changed after this session last changed it.");
        }
        value["note"] = json!(notes.join(" "));
    }
    value
}

fn short_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))[..16].into()
}

/// Whether `path`, followed through any links, stays below `root`; a path
/// that no longer exists is judged by its name.
fn resolves_within(root: &Path, path: &Path) -> bool {
    let real_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    match path.canonicalize() {
        Ok(real) => real.starts_with(&real_root),
        // the name may spell a linked root either way (on macOS, any root
        // below /tmp or /var).
        Err(_) => {
            ev_tools::worker::inside(&real_root, path) || ev_tools::worker::inside(root, path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_open_requires_real_directories_throughout_the_root() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("ev-skill-open-{}", new_id()));
        fs::create_dir_all(dir.join("parent/skill")).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        symlink(dir.join("parent/skill"), dir.join("skill-link")).unwrap();
        symlink(dir.join("parent"), dir.join("parent-link")).unwrap();
        // no file is opened: distinguish rejection of the directory component
        // from successful traversal followed by an absent leaf.
        let code = |root| {
            OpenFile::open_skill(dir.join(root).to_str().unwrap(), "absent")
                .err()
                .unwrap()
                .code
        };
        let observed = [
            code("parent/skill"),
            code("skill-link"),
            code("parent-link/skill"),
        ];
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            observed,
            [
                ErrorCode::NotFound,
                ErrorCode::Unavailable,
                ErrorCode::Unavailable
            ]
        );
    }

    #[test]
    fn accessible_reader_keeps_text_bounds_and_scoped_reader_policy() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = std::env::temp_dir().join(format!("ev-accessible-{}", new_id()));
        fs::create_dir_all(dir.join("work/.git")).unwrap();
        fs::write(dir.join("work/.git/config"), "fixture").unwrap();
        fs::write(dir.join("outside"), "text").unwrap();
        symlink(&dir, dir.join("work/link")).unwrap();
        symlink(dir.join("outside"), dir.join("work/alias")).unwrap();
        let cwd = dir.join("work");
        let cwd = cwd.to_str().unwrap();
        for path in ["../outside", "link/outside", "alias", ".git/config"] {
            let target = accessible_target(cwd, path).unwrap();
            let file = OpenFile::captured(&target, path).unwrap().read().unwrap();
            assert_eq!(file["path"], path);
            assert!(read_file(cwd, path).is_err(), "scoped {path}");
        }
        // filesystem parent semantics apply after following the link.
        fs::create_dir(dir.join("sub")).unwrap();
        symlink(dir.join("sub"), dir.join("work/sub-link")).unwrap();
        assert_eq!(
            accessible_target(cwd, "sub-link/../outside").unwrap(),
            fs::canonicalize(dir.join("outside")).unwrap()
        );
        fs::write(dir.join("binary"), [0, 1]).unwrap();
        fs::write(dir.join("invalid"), [255]).unwrap();
        fs::write(dir.join("oversize"), vec![b'a'; MAX_FILE + 1]).unwrap();
        fs::write(dir.join("special"), "text").unwrap();
        fs::set_permissions(dir.join("special"), fs::Permissions::from_mode(0o4600)).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(dir.join("fifo"))
                .status()
                .unwrap()
                .success()
        );
        for name in ["binary", "invalid", "oversize", "special", "fifo", "work"] {
            let target = accessible_target(dir.to_str().unwrap(), name).unwrap();
            assert!(
                OpenFile::captured(&target, name)
                    .and_then(|mut f| f.read())
                    .is_err(),
                "{name}"
            );
        }
        assert!(accessible_target(cwd, "missing").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn accessible_open_uses_captured_target_after_alias_changes() {
        let dir = std::env::temp_dir().join(format!("ev-captured-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("first"), "first").unwrap();
        fs::write(dir.join("second"), "second").unwrap();
        std::os::unix::fs::symlink(dir.join("first"), dir.join("alias")).unwrap();
        let target = accessible_target(dir.to_str().unwrap(), "alias").unwrap();
        fs::remove_file(dir.join("alias")).unwrap();
        std::os::unix::fs::symlink(dir.join("second"), dir.join("alias")).unwrap();
        let file = OpenFile::captured(&target, "alias")
            .unwrap()
            .read()
            .unwrap();
        assert_eq!(file["content"], "first");
        assert_eq!(file["path"], "alias");
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(dir.join("second"), &target).unwrap();
        assert!(OpenFile::captured(&target, "alias").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pod_paths_are_judged_after_following_links() {
        let dir = std::env::temp_dir().join(format!("ev-links-{}", crate::new_id()));
        let root = dir.join("work");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(dir.join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(&dir, root.join("cfg")).unwrap();
        assert!(resolves_within(&root, &root.join("src")));
        assert!(!resolves_within(&root, &root.join("cfg/secret")));
        assert!(resolves_within(&root, &root.join("gone.txt")));
        assert!(!resolves_within(&root, &dir.join("secret")));
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn version_detects_replacement_with_identical_bytes() {
        let dir = std::env::temp_dir().join(format!("ev-nativefile-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), "same").unwrap();
        let old = read_file(dir.to_str().unwrap(), "file").unwrap();
        fs::write(dir.join("next"), "same").unwrap();
        fs::rename(dir.join("next"), dir.join("file")).unwrap();
        let next = read_file(dir.to_str().unwrap(), "file").unwrap();
        assert_ne!(old["version"], next["version"]);
        fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn editor_rejects_links_parent_and_git_paths() {
        let dir = std::env::temp_dir().join(format!("ev-nativefile-link-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), "same").unwrap();
        std::os::unix::fs::symlink(dir.join("file"), dir.join("link")).unwrap();
        for path in ["link", "../file", ".git/config", "/etc/passwd"] {
            assert!(read_file(dir.to_str().unwrap(), path).is_err(), "{path}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn editor_follows_a_linked_root_but_not_links_under_it() {
        let dir = std::env::temp_dir().join(format!("ev-nativefile-root-{}", new_id()));
        fs::create_dir_all(dir.join("real/sub")).unwrap();
        fs::write(dir.join("real/sub/file"), "text").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("root")).unwrap();
        std::os::unix::fs::symlink(dir.join("real/sub"), dir.join("real/linked")).unwrap();
        let root = dir.join("root");
        let root = root.to_str().unwrap();
        assert_eq!(read_file(root, "sub/file").unwrap()["content"], "text");
        assert!(read_file(root, "linked/file").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
