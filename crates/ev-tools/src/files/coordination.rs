//! In-process coordination for native file operations, not external writers.
use crate::{Result, ToolError, lock};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};

const MAX_OBSERVATIONS: usize = 4096;
static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);
static PUBLICATION: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Registry {
    targets: BTreeMap<PathBuf, Weak<Mutex<()>>>,
    contexts: Vec<Weak<Mutex<Observations>>>,
}

/// A live tool set's unread human changes. Overflow requires explicit reads
/// for every subsequent write, rather than silently authorizing stale writes.
#[derive(Default)]
pub(crate) struct Observations {
    paths: BTreeSet<PathBuf>,
    require_reads: bool,
    /// Stale targets read only in part. An edit matches the saved bytes, so any
    /// read lets it proceed; a write replaces every line, so it needs them all
    /// shown by one read: lines can move between pages, by edit or by shell.
    partial: BTreeSet<PathBuf>,
    /// Counts saves, so a read recorded late can tell one came after it.
    saves: u64,
}

impl Observations {
    fn stale(&self, key: &Path) -> bool {
        self.paths.contains(key) != self.require_reads
    }
    fn invalidate(&mut self, key: &Path) {
        self.saves += 1;
        self.partial.remove(key);
        if self.require_reads {
            self.paths.remove(key);
        } else if self.paths.len() < MAX_OBSERVATIONS {
            self.paths.insert(key.to_path_buf());
        } else {
            self.paths.clear();
            self.require_reads = true;
        }
    }
    fn observed(&mut self, key: &Path) {
        self.partial.remove(key);
        if self.require_reads {
            // forgetting a fresh observation is conservative, unlike forgetting
            // a stale target. This keeps even an overflowed context bounded.
            if self.paths.len() == MAX_OBSERVATIONS {
                self.paths.clear();
            }
            self.paths.insert(key.to_path_buf());
        } else {
            self.paths.remove(key);
        }
    }
}

pub(crate) fn observations() -> Arc<Mutex<Observations>> {
    let context = Arc::new(Mutex::new(Observations::default()));
    let mut registry = lock(&REGISTRY);
    registry.contexts.retain(|entry| entry.strong_count() != 0);
    registry.contexts.push(Arc::downgrade(&context));
    context
}

/// Orders native mutations and their journal publication. Acquire only after
/// approval, and before target coordination or a session owner mutex.
pub fn publication() -> MutexGuard<'static, ()> {
    lock(&PUBLICATION)
}

/// Canonicalize parent aliases without following the final entry (writes
/// replace that entry). Missing parents are resolved from the closest ancestor.
fn target(path: &Path) -> Result<PathBuf> {
    let mut parent = path
        .parent()
        .ok_or_else(|| ToolError("file has no parent".into()))?;
    let mut suffix = vec![
        path.file_name()
            .ok_or_else(|| ToolError("file has no name".into()))?,
    ];
    loop {
        match parent.canonicalize() {
            Ok(parent) => {
                let mut key = parent;
                #[cfg(target_os = "macos")]
                {
                    key = entry_path(&key)?;
                }
                for part in suffix.into_iter().rev() {
                    key.push(part);
                }
                #[cfg(target_os = "macos")]
                let key = match entry_path(&key) {
                    Ok(key) => key,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => key,
                    Err(error) => return Err(error.into()),
                };
                return Ok(key);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(
                    parent
                        .file_name()
                        .ok_or_else(|| ToolError(error.to_string()))?,
                );
                parent = parent
                    .parent()
                    .ok_or_else(|| ToolError(error.to_string()))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

// realpath preserves requested casing on case-insensitive APFS. Ask the
// kernel for the entry's spelling, without following a final symlink: a
// write replaces that link, whereas edit/read canonicalize it first.
#[cfg(target_os = "macos")]
fn entry_path(path: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::OpenOptionsExt as _;
    // directory identity needs search permission, not permission to list entries.
    let access = if std::fs::symlink_metadata(path)?.is_dir() {
        nix::libc::O_SEARCH
    } else {
        nix::libc::O_EVTONLY
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(access | nix::libc::O_SYMLINK | nix::libc::O_NONBLOCK)
        .open(path)?;
    let mut path = PathBuf::new();
    nix::fcntl::fcntl(&file, nix::fcntl::FcntlArg::F_GETPATH(&mut path))
        .map_err(|error| std::io::Error::from_raw_os_error(error as i32))?;
    Ok(path)
}

/// Hold the target through read/replace and, for human saves, publication.
/// Callers that follow the final symlink must canonicalize it first.
pub fn coordinate<T>(path: &Path, work: impl FnOnce(&Path) -> T) -> Result<T> {
    let key = target(path)?;
    let mutex = {
        let mut registry = lock(&REGISTRY);
        registry
            .targets
            .retain(|_, entry| entry.strong_count() != 0);
        if let Some(mutex) = registry.targets.get(&key).and_then(Weak::upgrade) {
            mutex
        } else {
            let mutex = Arc::new(Mutex::new(()));
            registry.targets.insert(key.clone(), Arc::downgrade(&mutex));
            mutex
        }
    };
    let _guard = lock(&mutex);
    Ok(work(&key))
}

/// Called immediately after human replacement, even if journal/sync fails.
/// New tool sets start clean: they contain no intent from before this save.
pub fn human_saved(key: &Path) {
    let mut registry = lock(&REGISTRY);
    registry.contexts.retain(|entry| {
        let Some(context) = entry.upgrade() else {
            return false;
        };
        let mut context = lock(&context);
        context.invalidate(key);
        true
    });
}

/// What a read showed, `complete` if every line whole. It counts only once
/// its reply reaches the reader; a save of any file since then voids it, which
/// only asks for another read.
pub struct Seen {
    context: Arc<Mutex<Observations>>,
    key: PathBuf,
    complete: bool,
    saves: u64,
}

impl Seen {
    pub(crate) fn new(context: &Arc<Mutex<Observations>>, key: &Path, complete: bool) -> Self {
        Self {
            context: context.clone(),
            key: key.to_path_buf(),
            complete,
            saves: lock(context).saves,
        }
    }

    pub fn commit(self) {
        let mut observations = lock(&self.context);
        if observations.saves != self.saves {
            return;
        }
        if self.complete {
            observations.observed(&self.key);
        } else if observations.stale(&self.key) {
            // forgetting a partial read is conservative: it only asks for another.
            if observations.partial.len() == MAX_OBSERVATIONS {
                observations.partial.clear();
            }
            observations.partial.insert(self.key);
        }
    }
}

pub(crate) fn observed(context: &Mutex<Observations>, key: &Path) {
    lock(context).observed(key);
}

pub(crate) fn check(context: &Mutex<Observations>, key: &Path) -> Result<()> {
    let context = lock(context);
    if !context.stale(key) {
        return Ok(());
    }
    Err(ToolError(if context.partial.contains(key) {
        "file changed in the native human editor; reads since then showed only part of it, and write_file replaces it all. read it whole in one read_file, as a program's does up to 2 MiB, or use edit_file".into()
    } else {
        "file changed in the native human editor; read_file again and reconcile the saved content before writing".into()
    }))
}

pub(crate) fn check_edit(context: &Mutex<Observations>, key: &Path) -> Result<()> {
    if lock(context).partial.contains(key) {
        return Ok(());
    }
    check(context, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolSet;
    use ev_protocol::model::ToolCall;
    use serde_json::{Value, json};
    use std::sync::atomic::AtomicBool;

    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: "test".into(),
            name: name.into(),
            arguments,
        }
    }
    fn run(tools: &ToolSet, name: &str, arguments: Value) -> crate::ToolResult {
        tools.execute(&call(name, arguments), &AtomicBool::new(false))
    }
    fn save(path: &Path, content: &str) {
        coordinate(path, |key| {
            crate::files::atomic_write(path, content).unwrap();
            human_saved(key);
        })
        .unwrap();
    }

    fn wait_for_target_waiter(key: &Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if lock(&REGISTRY)
                .targets
                .get(key)
                .is_some_and(|entry| entry.strong_count() >= 2)
            {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "target waiter timed out"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn read_keeps_captured_target_when_alias_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        let alias = root.path().join("alias");
        std::fs::write(&path, "before").unwrap();
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let writer = ToolSet::new(root.path().into(), BTreeMap::new());
        save(&path, "human");
        let result = std::thread::scope(|scope| {
            let reader = coordinate(&path, |key| {
                let reader = scope.spawn(|| run(&tools, "read_file", json!({"path":alias})));
                wait_for_target_waiter(key);
                let write = run(
                    &writer,
                    "write_file",
                    json!({"path":alias,"content":"unrelated"}),
                );
                assert!(!write.failed, "{}", write.text);
                reader
            })
            .unwrap();
            reader.join().unwrap()
        });
        assert!(!result.failed, "{}", result.text);
        assert_eq!(result.text, "1: human\n");
        assert_eq!(
            result.facts.unwrap().read.unwrap().path,
            alias.display().to_string()
        );
        assert!(
            !run(
                &tools,
                "write_file",
                json!({"path":path,"content":"reconciled"})
            )
            .failed
        );
        assert_eq!(std::fs::read_to_string(alias).unwrap(), "unrelated");
    }

    #[test]
    fn edit_keeps_captured_target_when_alias_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        let alias = root.path().join("alias");
        std::fs::write(&path, "human").unwrap();
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let writer = ToolSet::new(root.path().into(), BTreeMap::new());
        let result = std::thread::scope(|scope| {
            let editor = coordinate(&path, |key| {
                let editor = scope.spawn(|| {
                    run(
                        &tools,
                        "edit_file",
                        json!({"path":alias,"old_string":"human","new_string":"edited"}),
                    )
                });
                wait_for_target_waiter(key);
                let write = run(
                    &writer,
                    "write_file",
                    json!({"path":alias,"content":"human replacement"}),
                );
                assert!(!write.failed, "{}", write.text);
                editor
            })
            .unwrap();
            editor.join().unwrap()
        });
        assert!(!result.failed, "{}", result.text);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "edited");
        assert_eq!(
            std::fs::read_to_string(&alias).unwrap(),
            "human replacement"
        );
        assert_eq!(
            result.facts.unwrap().edit.unwrap().path,
            alias.display().to_string()
        );
    }

    #[test]
    fn human_save_invalidates_all_live_sessions_and_canonical_aliases() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(root.path(), &alias).unwrap();
        let one = ToolSet::new(root.path().into(), BTreeMap::new());
        let two = ToolSet::new(alias, BTreeMap::new());
        assert!(!run(&one, "read_file", json!({"path":"file"})).failed);
        save(&path, "human");
        for tools in [&one, &two] {
            for (name, args) in [
                ("write_file", json!({"path":"file","content":"stale"})),
                (
                    "edit_file",
                    json!({"path":"file","old_string":"human","new_string":"stale"}),
                ),
            ] {
                let result = run(tools, name, args);
                assert!(result.failed, "{}", result.text);
                assert!(result.text.contains("native human editor"));
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "human");
            }
        }
        assert!(!run(&one, "read_file", json!({"path":"file"})).failed);
        assert!(
            !run(
                &one,
                "write_file",
                json!({"path":"file","content":"reconciled"})
            )
            .failed
        );
        // another context's read must not authorize this session's stale intent.
        assert!(run(&two, "write_file", json!({"path":"file","content":"stale"})).failed);
        let (read, _) = two.execute_structured(
            &call("read_file", json!({"path":"file"})),
            &AtomicBool::new(false),
        );
        assert!(!read.failed);
        assert!(
            !run(
                &two,
                "edit_file",
                json!({"path":"file","old_string":"reconciled","new_string":"next"})
            )
            .failed
        );
        // a context born after the save cannot contain pre-save intent.
        let fresh = ToolSet::new(root.path().into(), BTreeMap::new());
        assert!(
            !run(
                &fresh,
                "write_file",
                json!({"path":"file","content":"new session"})
            )
            .failed
        );
    }

    #[test]
    fn human_save_invalidates_case_aliases_on_case_insensitive_filesystems() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("MixedParent");
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("MixedFile");
        std::fs::write(&path, "before").unwrap();
        let alias = root.path().join("mixedparent/mixedfile");
        if !alias.exists() {
            eprintln!("case-alias regression requires a case-insensitive filesystem");
            return;
        }
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        save(&path, "human");
        let result = run(
            &tools,
            "write_file",
            json!({"path":alias,"content":"stale"}),
        );
        assert!(result.failed, "{}", result.text);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "human");
        assert!(!run(&tools, "read_file", json!({"path":alias})).failed);
        assert!(
            !run(
                &tools,
                "write_file",
                json!({"path":alias,"content":"reconciled"})
            )
            .failed
        );
        save(&alias, "human through alias");
        assert!(run(&tools, "write_file", json!({"path":path,"content":"stale"})).failed);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "human through alias"
        );
    }

    #[test]
    fn deferred_read_refreshes_at_execution_not_preparation_and_overflow_does_not_refresh() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let request = call("read_file", json!({"path":"file"}));
        let prepared = tools.prepare_read(&request).unwrap();
        save(&path, "human");
        assert!(
            run(
                &tools,
                "write_file",
                json!({"path":"file","content":"stale"})
            )
            .failed
        );
        let (read, _, seen) = prepared.execute(&AtomicBool::new(false));
        assert!(!read.failed);
        assert!(read.text.contains("human"));
        // its reply has not reached the program yet.
        let stale = json!({"path":"file","content":"stale"});
        assert!(run(&tools, "write_file", stale.clone()).failed);
        // a save before it does leaves that program behind.
        save(&path, "human again");
        seen.unwrap().commit();
        assert!(run(&tools, "write_file", stale).failed);
        let (_, _, seen) = tools
            .prepare_read(&request)
            .unwrap()
            .execute(&AtomicBool::new(false));
        seen.unwrap().commit();
        assert!(
            !run(
                &tools,
                "write_file",
                json!({"path":"file","content":"fresh"})
            )
            .failed
        );
        // JSON escaping can overflow delivery even with fewer raw bytes.
        save(&path, &"\"".repeat(crate::codemode::MAX_DATA / 2 + 1));
        let (read, _, seen) = tools
            .prepare_read(&request)
            .unwrap()
            .execute(&AtomicBool::new(false));
        assert!(read.failed, "{}", read.text);
        assert!(seen.is_none());
        assert!(
            run(
                &tools,
                "write_file",
                json!({"path":"file","content":"stale"})
            )
            .failed
        );
        // a window past EOF is not an observation of the saved bytes either.
        assert!(!run(&tools, "read_file", json!({"path":"file","start_line":100})).failed);
        assert!(
            run(
                &tools,
                "write_file",
                json!({"path":"file","content":"stale"})
            )
            .failed
        );
    }

    #[test]
    fn a_programs_read_of_an_escape_heavy_file_clears_the_guard() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        // fits a program's limit raw, but not once encoded.
        save(&path, &"\"".repeat(crate::codemode::MAX_DATA / 2 + 1));
        let (read, data) = tools.execute_structured(
            &call("read_file", json!({"path":"file"})),
            &AtomicBool::new(false),
        );
        assert!(!read.failed, "{}", read.text);
        assert!(matches!(data, crate::codemode::Data::Value(_)));
        let write = run(
            &tools,
            "write_file",
            json!({"path":"file","content":"seen"}),
        );
        assert!(!write.failed, "{}", write.text);
    }

    #[test]
    fn a_read_that_cut_a_line_lets_an_edit_but_not_a_write_replace_it() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let saved = format!("{}HUMAN\nlast\n", "x".repeat(5000));
        save(&path, &saved);
        let read = run(&tools, "read_file", json!({"path":"file"}));
        assert!(!read.failed);
        assert!(!read.text.contains("HUMAN"), "the cap must hide the change");
        let write = run(
            &tools,
            "write_file",
            json!({"path":"file","content":"blind"}),
        );
        assert!(write.failed, "{}", write.text);
        assert!(write.text.contains("native human editor"), "{}", write.text);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        // an edit matches the saved bytes, so it cannot replace what it missed.
        let edit = json!({"path":"file","old_string":"last","new_string":"final"});
        assert!(!run(&tools, "edit_file", edit).failed);
        // a program reads the line whole.
        let (read, _) = tools.execute_structured(
            &call("read_file", json!({"path":"file"})),
            &AtomicBool::new(false),
        );
        assert!(!read.failed);
        assert!(
            !run(
                &tools,
                "write_file",
                json!({"path":"file","content":"seen"})
            )
            .failed
        );
    }

    fn numbered(lines: std::ops::RangeInclusive<u32>) -> String {
        let lines: Vec<_> = lines.map(|n| format!("line {n}")).collect();
        lines.join("\n") + "\n"
    }

    #[test]
    fn a_write_needs_one_read_of_every_line_while_an_edit_needs_any() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let saved = numbered(1..=300);
        save(&path, &saved);
        let blocked = |tools: &ToolSet| {
            let write = run(
                tools,
                "write_file",
                json!({"path":"file","content":"blind"}),
            );
            assert!(write.failed, "{}", write.text);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        };
        blocked(&tools);
        let window =
            |start: u64, count: u64| json!({"path":"file","start_line":start,"line_count":count});
        // pages do not add up, even when they cover the file.
        assert!(!run(&tools, "read_file", json!({"path":"file"})).failed);
        blocked(&tools);
        assert!(!run(&tools, "read_file", window(201, 100)).failed);
        blocked(&tools);
        assert!(!run(&tools, "read_file", window(1, 300)).failed);
        // a whole read holds through the model's own edits.
        let edit = json!({"path":"file","old_string":"line 1\n","new_string":"one\n"});
        assert!(!run(&tools, "edit_file", edit).failed);
        assert!(
            !run(
                &tools,
                "write_file",
                json!({"path":"file","content":"seen"})
            )
            .failed
        );
        // another save starts over, whatever earlier reads showed.
        save(&path, &saved);
        assert!(!run(&tools, "read_file", window(1, 299)).failed);
        save(&path, &saved);
        assert!(!run(&tools, "read_file", window(300, 1)).failed);
        blocked(&tools);
        let edit = json!({"path":"file","old_string":"line 7\n","new_string":"seven\n"});
        assert!(!run(&tools, "edit_file", edit).failed);
    }

    /// edits and shells both shift lines, and only the first is visible here.
    #[test]
    fn lines_moved_between_reads_cannot_hide_a_save_from_a_write() {
        let delete: [(&str, Value); 2] = [
            (
                "edit_file",
                json!({"path":"file","old_string":numbered(10..=59),"new_string":""}),
            ),
            (
                "shell",
                json!({"command":"{ head -n 9 file; tail -n +60 file; } > moved; mv moved file"}),
            ),
        ];
        for (tool, arguments) in delete {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("file");
            std::fs::write(&path, "before").unwrap();
            let tools = ToolSet::new(root.path().into(), BTreeMap::new());
            save(&path, &numbered(1..=300).replace("line 220\n", "HUMAN\n"));
            let page = run(&tools, "read_file", json!({"path":"file"}));
            assert!(page.text.contains("next start_line=201"), "{}", page.text);
            let moved = run(&tools, tool, arguments);
            assert!(!moved.failed, "{tool}: {}", moved.text);
            let next = run(&tools, "read_file", json!({"path":"file","start_line":201}));
            assert!(!next.text.contains("HUMAN"), "{}", next.text);
            let write = run(
                &tools,
                "write_file",
                json!({"path":"file","content":"blind"}),
            );
            assert!(write.failed, "{tool}: {}", write.text);
            assert!(std::fs::read_to_string(&path).unwrap().contains("HUMAN"));
        }
    }

    #[test]
    fn a_shrunk_file_needs_a_whole_read_and_the_refusal_leads_to_one() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        save(&path, &numbered(1..=205));
        assert!(!run(&tools, "read_file", json!({"path":"file"})).failed);
        let edit = json!({"path":"file","old_string":numbered(100..=199),"new_string":""});
        assert!(!run(&tools, "edit_file", edit).failed);
        let write = json!({"path":"file","content":"model"});
        // one line is not the file, though earlier pages reached past its end.
        let line = json!({"path":"file","start_line":3,"line_count":1});
        assert!(!run(&tools, "read_file", line).failed);
        let refused = run(&tools, "write_file", write.clone());
        assert!(refused.failed, "{}", refused.text);
        // nothing it names can lie past the end of the file.
        assert!(!refused.text.contains("201"), "{}", refused.text);
        assert!(refused.text.contains("whole"), "{}", refused.text);
        assert!(!run(&tools, "read_file", json!({"path":"file"})).failed);
        assert!(!run(&tools, "write_file", write).failed);
    }

    #[test]
    fn a_write_creates_a_missing_file_however_stale_its_path() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let write = |name: &str| run(&tools, "write_file", json!({"path":name,"content":"new"}));
        save(&path, "human");
        std::fs::remove_file(&path).unwrap();
        // its own content is no save to read first, so a second write follows.
        for _ in 0..2 {
            let written = write("file");
            assert!(!written.failed, "{}", written.text);
        }
        // overflow makes every path stale, including one that does not exist.
        std::fs::write(root.path().join("kept"), "kept").unwrap();
        for i in 0..=MAX_OBSERVATIONS {
            lock(&tools.observations).invalidate(Path::new(&format!("/elsewhere-{i}")));
        }
        for _ in 0..2 {
            let written = write("fresh");
            assert!(!written.failed, "{}", written.text);
        }
        assert!(write("kept").failed);
        assert_eq!(
            std::fs::read_to_string(root.path().join("kept")).unwrap(),
            "kept"
        );
    }

    #[test]
    fn human_save_after_read_keeps_the_context_stale() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let context = observations();
        let (entered, reading) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let reader_path = &path;
            let reader_context = &context;
            let reader = scope.spawn(move || {
                coordinate(reader_path, |key| {
                    assert_eq!(crate::files::read_text(reader_path).unwrap(), "before");
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                    observed(reader_context, key);
                })
                .unwrap();
            });
            reading.recv().unwrap();
            // the saving thread contends with the read before its refresh.
            let saver = scope.spawn(|| save(&path, "human"));
            release.send(()).unwrap();
            reader.join().unwrap();
            saver.join().unwrap();
        });
        coordinate(&path, |key| assert!(check(&context, key).is_err())).unwrap();
    }

    #[test]
    fn observation_overflow_never_authorizes_a_stale_target() {
        let context = Mutex::new(Observations {
            paths: (0..MAX_OBSERVATIONS)
                .map(|i| PathBuf::from(format!("/file-{i}")))
                .collect(),
            ..Observations::default()
        });
        lock(&context).invalidate(Path::new("/overflow"));
        assert!(check(&context, Path::new("/file-0")).is_err());
        observed(&context, Path::new("/file-0"));
        assert!(check(&context, Path::new("/file-0")).is_ok());
        assert!(check(&context, Path::new("/file-1")).is_err());
        for i in 1..=MAX_OBSERVATIONS {
            observed(&context, &PathBuf::from(format!("/fresh-{i}")));
        }
        assert!(lock(&context).paths.len() <= MAX_OBSERVATIONS);
        assert!(check(&context, Path::new("/file-0")).is_err());
    }
}
