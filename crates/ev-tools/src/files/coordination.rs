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
    /// Stale targets read in part, with how many leading lines those reads
    /// showed whole. An edit matches the saved bytes, so any read lets it
    /// proceed; a write replaces every line, so it needs them all shown.
    partial: BTreeMap<PathBuf, u64>,
}

impl Observations {
    fn stale(&self, key: &Path) -> bool {
        self.paths.contains(key) != self.require_reads
    }
    fn invalidate(&mut self, key: &Path) {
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

/// Records a read that showed lines `start..=whole` whole, of `total`. It
/// extends what earlier reads showed only if it continues them, as paging does.
pub(crate) fn observed_lines(
    context: &Mutex<Observations>,
    key: &Path,
    start: u64,
    whole: u64,
    total: u64,
) {
    let mut observations = lock(context);
    let mut seen = observations.partial.get(key).copied().unwrap_or(0);
    if start <= seen + 1 {
        seen = seen.max(whole);
    }
    if seen >= total || !observations.stale(key) {
        drop(observations);
        observed(context, key);
        return;
    }
    // forgetting a partial read is conservative: it only asks for another.
    if observations.partial.len() == MAX_OBSERVATIONS {
        observations.partial.clear();
    }
    observations.partial.insert(key.to_path_buf(), seen);
}

pub(crate) fn observed(context: &Mutex<Observations>, key: &Path) {
    let mut context = lock(context);
    context.partial.remove(key);
    if context.require_reads {
        // forgetting a fresh observation is conservative, unlike forgetting a
        // stale target. This keeps even an overflowed context bounded.
        if context.paths.len() == MAX_OBSERVATIONS {
            context.paths.clear();
        }
        context.paths.insert(key.to_path_buf());
    } else {
        context.paths.remove(key);
    }
}

pub(crate) fn check(context: &Mutex<Observations>, key: &Path) -> Result<()> {
    let context = lock(context);
    if !context.stale(key) {
        return Ok(());
    }
    Err(ToolError(match context.partial.get(key) {
        Some(seen) => format!(
            "file changed in the native human editor; reads since then showed only its first {seen} lines whole, and write_file replaces them all. read_file from line {}, where a program's read_file shows a long line whole, or use edit_file",
            seen + 1
        ),
        None => "file changed in the native human editor; read_file again and reconcile the saved content before writing".into(),
    }))
}

pub(crate) fn check_edit(context: &Mutex<Observations>, key: &Path) -> Result<()> {
    if lock(context).partial.contains_key(key) {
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
        let (read, _) = prepared.execute(&AtomicBool::new(false));
        assert!(!read.failed);
        assert!(read.text.contains("human"));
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
        let (read, _) = tools
            .prepare_read(&request)
            .unwrap()
            .execute(&AtomicBool::new(false));
        assert!(read.failed, "{}", read.text);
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

    #[test]
    fn a_write_needs_every_line_shown_while_an_edit_needs_any() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "before").unwrap();
        let tools = ToolSet::new(root.path().into(), BTreeMap::new());
        let saved = (0..300)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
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
        // a window away from the start shows nothing that later pages extend.
        assert!(!run(&tools, "read_file", window(250, 51)).failed);
        blocked(&tools);
        assert!(!run(&tools, "read_file", json!({"path":"file"})).failed);
        blocked(&tools);
        assert!(!run(&tools, "read_file", window(201, 49)).failed);
        blocked(&tools);
        // the last page completes them, as the read's own hints lead.
        assert!(!run(&tools, "read_file", window(250, 51)).failed);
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
