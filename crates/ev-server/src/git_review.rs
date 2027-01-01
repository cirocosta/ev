//! Git objects in a worktree the client explicitly opened on this host.

use std::path::Path;
use std::time::{Duration, Instant};

use ev_protocol::git_review::{
    Answer, Checkouts, HistoryTip, Operation, Query, Reference, Repository, valid_commit,
};

use crate::ServerError;
use crate::routes::{Call, Reply, json_response};

mod diff;
mod history;

pub(crate) fn review(call: &Call) -> Reply {
    let query: Query = call.json()?;
    let git = Git::new(&query.root)?;
    if !matches!(query.operation, Operation::Checkouts | Operation::Discover) {
        git.verify_root()?;
    }
    let answer = match query.operation {
        Operation::Checkouts => Answer::Checkouts(checkouts(Path::new(&query.root))?),
        Operation::Discover => Answer::Repository(repository(&query.root)?),
        Operation::HistoryTip => Answer::HistoryTip(git.history_tip()?),
        Operation::GitHubRepository => {
            let remote = git
                .read(&["config", "--get", "remote.origin.url"])
                .map_err(|_| {
                    ServerError::invalid("This worktree has no GitHub origin configured")
                })?;
            Answer::GitHubRepository(call.app.github.worktree_repository(remote.trim())?)
        }
        Operation::History { scope, offset } => Answer::History(git.history(scope, offset)?),
        Operation::Commit { id } => Answer::Commit(
            git.commits(&[&id])?
                .pop()
                .ok_or_else(|| ServerError::not_found("Git commit not found"))?,
        ),
        Operation::Files { trees } => Answer::Files(git.files(&trees)?),
        Operation::Patch { trees, path } => Answer::Patch(git.patch(&trees, &path)?),
        Operation::WorktreeWithConflicts => Answer::Worktree(git.worktree()?),
        Operation::WorktreeSummary => Answer::WorktreeSummary(git.worktree_summary()?),
        Operation::WorktreePatch { group, path } => {
            Answer::Patch(git.worktree_patch(group, &path)?)
        }
    };
    Ok(json_response(answer))
}

fn checkouts(workspace: &Path) -> Result<Checkouts, ServerError> {
    const ENTRY_LIMIT: usize = 4096;
    const CHECKOUT_LIMIT: usize = 64;

    let workspace = workspace.canonicalize()?;
    let mut directories = Vec::new();
    let mut truncated = false;
    let has_git = |path: &Path| {
        path.join(".git")
            .metadata()
            .is_ok_and(|marker| marker.is_dir() || marker.is_file())
    };
    if let Some(root) = workspace.to_str().filter(|_| has_git(&workspace)) {
        directories.push(root.to_owned());
    }
    for (index, entry) in workspace.read_dir()?.enumerate() {
        if index == ENTRY_LIMIT || directories.len() == CHECKOUT_LIMIT {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        if entry.file_name() == ".git" || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if let Some(path) = path.to_str().filter(|_| has_git(&path)) {
            directories.push(path.to_owned());
        }
    }
    directories.sort_unstable();
    Ok(Checkouts {
        directories,
        truncated,
        ..Checkouts::default()
    })
}

fn require_commit(id: &str) -> Result<(), ServerError> {
    if valid_commit(id) {
        Ok(())
    } else {
        Err(ServerError::invalid(
            "review requests require full Git commit IDs",
        ))
    }
}

fn repository(directory: &str) -> Result<Repository, ServerError> {
    let request = Git::new(directory)?;
    let location = request.read(&["rev-parse", "--is-inside-work-tree", "--show-toplevel"])?;
    let root = location
        .strip_prefix("true\n")
        .and_then(|path| path.strip_suffix('\n'))
        .ok_or_else(invalid_output)?;
    let requested = Path::new(directory).canonicalize()?;
    let canonical = Path::new(root).canonicalize()?;
    if !requested.starts_with(&canonical) {
        return Err(ServerError::invalid(
            "directory is outside the Git worktree",
        ));
    }
    let root = canonical.to_str().ok_or_else(invalid_output)?;
    let git = Git {
        root,
        deadline: request.deadline,
    };
    if requested != canonical
        && request.read(&["rev-parse", "--absolute-git-dir"])?
            != git.read(&["rev-parse", "--absolute-git-dir"])?
    {
        return Err(ServerError::invalid(
            "directory and worktree use different Git metadata",
        ));
    }

    let refs = git.read(&[
        "for-each-ref",
        "--format=%(HEAD)%00%(refname)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)",
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ])?;
    let mut branch = None;
    let mut references = Vec::new();
    for line in refs.lines() {
        let [current, name, kind, id, peeled_kind, peeled_id] =
            <[&str; 6]>::try_from(line.split('\0').collect::<Vec<_>>())
                .map_err(|_| invalid_output())?;
        let id = match (kind, peeled_kind) {
            ("commit", _) => id,
            ("tag", "commit") => peeled_id,
            _ => continue,
        };
        if !valid_commit(id) {
            return Err(invalid_output());
        }
        if current == "*" {
            branch = Some(name.to_owned());
        }
        references.push(Reference {
            name: name.to_owned(),
            commit: id.to_owned(),
        });
    }
    // An unborn branch has a symbolic HEAD, but no matching ref or tree.
    let head = match git.read(&["rev-parse", "--verify", "-q", "HEAD^{commit}"]) {
        Ok(id) if valid_commit(id.trim_end()) => Some(id.trim_end().to_owned()),
        Ok(_) => return Err(invalid_output()),
        Err(error) if error.status == axum::http::StatusCode::BAD_REQUEST => {
            let symbolic = git.read(&["symbolic-ref", "-q", "HEAD"])?;
            let symbolic = symbolic.trim_end();
            if !symbolic.starts_with("refs/heads/") || references.iter().any(|r| r.name == symbolic)
            {
                return Err(error);
            }
            branch = Some(symbolic.to_owned());
            None
        }
        Err(error) => return Err(error),
    };

    if head.is_some()
        && branch.as_ref().is_some_and(|name| {
            references
                .iter()
                .all(|r| r.name != *name || Some(&r.commit) != head.as_ref())
        })
    {
        branch = None;
    }
    Ok(Repository {
        machine: String::new(),
        root: root.to_owned(),
        head,
        branch,
        refs: references,
    })
}

struct Git<'a> {
    root: &'a str,
    deadline: Instant,
}

impl<'a> Git<'a> {
    fn new(root: &'a str) -> Result<Self, ServerError> {
        if !Path::new(root).is_absolute() || root.as_bytes().contains(&0) {
            return Err(ServerError::invalid(
                "choose an absolute repository directory on this machine",
            ));
        }
        Ok(Self {
            root,
            deadline: Instant::now() + Duration::from_secs(5),
        })
    }

    fn history_tip(&self) -> Result<HistoryTip, ServerError> {
        let branch = self.optional_ref(&["symbolic-ref", "-q", "HEAD"])?;
        let reference = branch.as_deref().unwrap_or("HEAD");
        let head = self.optional_ref(&[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{reference}^{{commit}}"),
        ])?;
        if head.as_ref().is_some_and(|id| !valid_commit(id)) || (head.is_none() && branch.is_none())
        {
            return Err(invalid_output());
        }
        Ok(HistoryTip { head, branch })
    }

    fn optional_ref(&self, args: &[&str]) -> Result<Option<String>, ServerError> {
        match self.read(args) {
            Ok(value) => Ok(Some(
                value
                    .strip_suffix('\n')
                    .ok_or_else(invalid_output)?
                    .to_owned(),
            )),
            Err(error) if error.status == axum::http::StatusCode::BAD_REQUEST => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn verify_root(&self) -> Result<(), ServerError> {
        let path = self.read(&["rev-parse", "--show-toplevel"])?;
        let actual = Path::new(path.strip_suffix('\n').ok_or_else(invalid_output)?);
        if actual.canonicalize()? != Path::new(self.root) {
            return Err(ServerError::invalid(
                "the Git worktree at this location changed; reopen the repository",
            ));
        }
        Ok(())
    }

    fn read(&self, args: &[&str]) -> Result<String, ServerError> {
        String::from_utf8(self.bytes(args)?).map_err(|_| invalid_output())
    }

    fn bytes(&self, args: &[&str]) -> Result<Vec<u8>, ServerError> {
        tokio::runtime::Handle::current().block_on(self.output(args))
    }

    /// What independent commands print, each from a Git of its own at the
    /// same time. The first that failed, in their order, is the error.
    fn together<const N: usize>(
        &self,
        commands: &[Vec<&str>; N],
    ) -> Result<[Vec<u8>; N], ServerError> {
        let outputs = futures_util::future::join_all(commands.iter().map(|args| self.output(args)));
        let outputs = tokio::runtime::Handle::current()
            .block_on(outputs)
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        Ok(outputs.try_into().expect("one output for each command"))
    }

    async fn output(&self, args: &[&str]) -> Result<Vec<u8>, ServerError> {
        let mut read_only = vec![
            "--no-replace-objects",
            "-c",
            "diff.suppressBlankEmpty=false",
        ];
        read_only.extend_from_slice(args);
        crate::files::git_output(
            self.root,
            &read_only,
            self.deadline.saturating_duration_since(Instant::now()),
        )
        .await
    }
}

fn invalid_output() -> ServerError {
    ServerError::invalid("Git returned review data that could not be read")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::git_review::{FileStatus, HistoryScope, PatchUnavailable, Trees};
    use std::process::Command;

    #[test]
    fn commands_run_together_answer_in_order() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        run(&root, &["init", "-q", "-b", "main"]);
        let git = Git::new(root.to_str().unwrap()).unwrap();
        let (top, head) = (["rev-parse", "--show-toplevel"], ["symbolic-ref", "HEAD"]);
        let [root_line, branch] = git.together(&[top.to_vec(), head.to_vec()]).unwrap();
        assert_eq!(root_line, format!("{}\n", root.display()).into_bytes());
        assert_eq!(branch, b"refs/heads/main\n");
        let missing = vec!["rev-parse", "--verify", "-q", "missing"];
        assert!(git.together(&[head.to_vec(), missing.clone()]).is_err());
        // the first in order is the error, though it fails last.
        let late = "alias.late=!sleep 0.2; head -c 17000000 /dev/zero";
        let late = vec!["-c", late, "late"];
        let error = git.together(&[late, missing]).unwrap_err();
        assert_eq!(error.message, "git file listing exceeds 16 MiB");
    }

    #[test]
    fn checkout_suggestions_include_named_repositories_and_worktrees() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let app = root.join("app");
        let worktree = root.join("worktree");
        let nested = root.join("other/nested");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        run(&app, &["init", "-q", "-b", "main"]);
        run(&app, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        run(
            &app,
            &["worktree", "add", "-q", "-b", "topic", "../worktree"],
        );
        run(&nested, &["init", "-q", "-b", "main"]);

        let suggested = checkouts(&root).unwrap();
        assert_eq!(
            suggested.directories,
            [app.to_str().unwrap(), worktree.to_str().unwrap()]
        );
        assert!(!suggested.truncated);

        run(&root, &["init", "-q", "-b", "main"]);
        assert_eq!(
            checkouts(&root).unwrap().directories.first().unwrap(),
            root.to_str().unwrap()
        );
    }

    #[test]
    fn discovery_resolves_nested_directories_and_keeps_ref_identities() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        run(root, &["init", "-q", "-b", "main"]);
        assert_eq!(repository(root.to_str().unwrap()).unwrap().head, None);
        run(root, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        run(root, &["branch", "topic"]);
        run(root, &["tag", "-a", "topic", "-m", "same name as branch"]);
        let nested = root.join("src");
        std::fs::create_dir(&nested).unwrap();

        let result = repository(nested.to_str().unwrap()).unwrap();
        assert_eq!(Path::new(&result.root), root.canonicalize().unwrap());
        assert_eq!(result.branch.as_deref(), Some("refs/heads/main"));
        assert!(result.head.as_deref().is_some_and(valid_commit));
        assert_eq!(
            result
                .refs
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["refs/heads/main", "refs/heads/topic", "refs/tags/topic"]
        );
        assert!(
            result
                .refs
                .iter()
                .all(|r| Some(r.commit.as_str()) == result.head.as_deref())
        );

        let second = tempfile::tempdir().unwrap();
        let linked = second.path().join("linked");
        run(
            root,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "topic"],
        );
        assert!(linked.join(".git").is_file());
        assert_eq!(
            Path::new(&repository(linked.to_str().unwrap()).unwrap().root),
            linked.canonicalize().unwrap()
        );
        let nested = root.join("src").canonicalize().unwrap();
        assert!(
            Git::new(nested.to_str().unwrap())
                .unwrap()
                .verify_root()
                .is_err()
        );
    }

    #[test]
    fn patch_keeps_blank_context_and_matches_the_exact_path() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let cwd = root.to_str().unwrap();
        let head = || repository(cwd).unwrap().head.unwrap();
        run(&root, &["init", "-q", "-b", "main"]);
        run(&root, &["config", "diff.suppressBlankEmpty", "true"]);
        std::fs::write(root.join("file"), "old").unwrap();
        std::fs::write(root.join("script"), "echo test\n").unwrap();
        std::fs::write(root.join("old-empty"), "").unwrap();
        std::fs::write(root.join("text"), "same\n\nold").unwrap();
        run(&root, &["add", "--all"]);
        run(&root, &["commit", "-qm", "before"]);
        let base = head();
        std::fs::remove_file(root.join("file")).unwrap();
        std::fs::create_dir(root.join("file")).unwrap();
        std::fs::write(root.join("file/new"), "added\n").unwrap();
        std::fs::remove_file(root.join("old-empty")).unwrap();
        std::fs::write(root.join("new-empty"), "").unwrap();
        std::fs::write(root.join("text"), "same\n\nnew").unwrap();
        run(&root, &["add", "--all"]);
        run(&root, &["update-index", "--chmod=+x", "script"]);
        run(&root, &["commit", "-qm", "after"]);
        let trees = Trees {
            base: Some(base),
            head: head(),
        };
        let git = Git::new(cwd).unwrap();
        let files = git.files(&trees).unwrap();
        let file = |name: &str| files.iter().find(|f| f.path == name).unwrap();
        let mode = file("script").mode.as_ref().unwrap();
        assert_eq!(
            (mode.before.as_str(), mode.after.as_str()),
            ("100644", "100755")
        );
        assert_eq!(file("old-empty").status, FileStatus::Deleted);
        assert_eq!(file("new-empty").status, FileStatus::Added);
        for name in ["new-empty", "old-empty", "script"] {
            let hunks = git.patch(&trees, name).unwrap().diff.hunks;
            assert_eq!(hunks, [] as [ev_protocol::Hunk; 0], "{name}");
        }
        assert_eq!(
            git.patch(&trees, "file").unwrap().diff.hunks[0].lines,
            ["-old"]
        );
        assert_eq!(
            git.patch(&trees, "file/new").unwrap().diff.hunks[0].lines,
            ["+added"]
        );
        assert_eq!(
            git.patch(&trees, "text").unwrap().diff.hunks[0].lines,
            [" same", " ", "-old", "+new"]
        );
    }

    #[test]
    fn worktree_keeps_index_and_disk_changes_separate() {
        use ev_protocol::git_review::ChangeGroup::{Staged, Unstaged, Untracked};
        use std::fs;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        run(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join(".gitignore"), "ignored\n").unwrap();
        fs::write(root.join("file"), "original\n").unwrap();
        run(&root, &["add", "--all"]);
        run(&root, &["commit", "-qm", "base"]);
        fs::write(root.join("file"), "index\n").unwrap();
        run(&root, &["add", "file"]);
        fs::write(root.join("file"), "disk\n").unwrap();
        fs::write(root.join("[new]"), "new without newline").unwrap();
        fs::write(root.join("ignored"), "ignored\n").unwrap();
        std::os::unix::fs::symlink("/dev/null", root.join("link")).unwrap();
        let index = fs::read(root.join(".git/index")).unwrap();
        let git = Git::new(root.to_str().unwrap()).unwrap();
        let rows = git.worktree().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| (row.group, row.file.path.as_str()))
                .collect::<Vec<_>>(),
            [
                (Unstaged, "file"),
                (Staged, "file"),
                (Untracked, "[new]"),
                (Untracked, "link")
            ]
        );
        for (group, before, after) in [
            (Unstaged, "-index", "+disk"),
            (Staged, "-original", "+index"),
        ] {
            let patch = git.worktree_patch(group, "file").unwrap();
            assert_eq!(patch.diff.hunks[0].lines, [before, after]);
        }
        let untracked = git.worktree_patch(Untracked, "[new]").unwrap();
        assert_eq!(untracked.diff.hunks[0].lines, ["+new without newline"]);
        assert!(untracked.no_newline_after);
        for path in ["../file", "/dev/null", ".git/config"] {
            assert!(git.worktree_patch(Untracked, path).is_err(), "{path}");
        }
        // a listed link is refused on its own row: the anchored walk
        // stops at the link and its exact errno keeps that distinct
        // from a file that is gone.
        assert_eq!(
            git.worktree_patch(Untracked, "link").unwrap().unavailable,
            Some(PatchUnavailable::Unsupported)
        );
        assert_eq!(
            git.worktree_patch(Untracked, "ignored")
                .unwrap()
                .unavailable,
            Some(PatchUnavailable::Gone),
            "a path outside the untracked listing is gone, not a request error"
        );
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        let tip = git.history_tip().unwrap();
        assert_eq!(tip.branch.as_deref(), Some("refs/heads/main"));
        assert!(tip.head.as_deref().is_some_and(valid_commit));
        let summary = git.worktree_summary().unwrap();
        assert_eq!((summary.unstaged, summary.staged), (3, 1));

        fs::remove_file(root.join("file")).unwrap();
        fs::create_dir(root.join("file")).unwrap();
        fs::write(root.join("file/child"), "child\n").unwrap();
        run(&root, &["add", "--all"]);
        let git = Git::new(root.to_str().unwrap()).unwrap();
        let deleted = git.worktree_patch(Staged, "file").unwrap();
        assert_eq!(deleted.diff.hunks.len(), 1);
        assert_eq!(deleted.diff.hunks[0].lines, ["-original"]);
    }

    #[test]
    fn linked_worktree_conflicts_are_not_ordinary_patches() {
        use ev_protocol::git_review::ChangeGroup::{Staged, Unstaged};
        use std::fs;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let origin = root.join("origin");
        let worktree = root.join("remote");
        fs::create_dir_all(origin.join("nested")).unwrap();
        run(&origin, &["init", "-q", "-b", "main"]);
        for path in ["both.txt", "delete.txt", "ordinary.txt"] {
            fs::write(origin.join("nested").join(path), "original\n").unwrap();
        }
        run(&origin, &["add", "--all"]);
        run(&origin, &["commit", "-qm", "base"]);
        run(
            &origin,
            &["worktree", "add", "-q", "-b", "ours", "../remote"],
        );
        fs::write(origin.join("nested/both.txt"), "theirs\n").unwrap();
        fs::write(origin.join("nested/delete.txt"), "theirs\n").unwrap();
        run(&origin, &["commit", "-qam", "incoming"]);
        run(&worktree, &["rm", "-q", "nested/delete.txt"]);
        fs::write(worktree.join("nested/both.txt"), "ours\n").unwrap();
        run(&worktree, &["add", "nested/both.txt"]);
        run(&worktree, &["commit", "-qm", "local"]);
        let merge = Command::new("git")
            .current_dir(&worktree)
            .args([
                "-c",
                "user.name=Review",
                "-c",
                "user.email=review@example.test",
                "merge",
                "main",
            ])
            .status()
            .unwrap();
        assert_eq!(merge.code(), Some(1));
        assert!(worktree.join(".git").is_file());
        fs::write(worktree.join("nested/ordinary.txt"), "index\n").unwrap();
        run(&worktree, &["add", "nested/ordinary.txt"]);
        fs::write(worktree.join("nested/ordinary.txt"), "disk\n").unwrap();

        let repo = repository(worktree.join("nested").to_str().unwrap()).unwrap();
        assert_eq!(repo.root, worktree.to_str().unwrap());
        let git = Git::new(&repo.root).unwrap();
        git.verify_root().unwrap();
        let summary = serde_json::to_value(git.worktree_summary().unwrap()).unwrap();
        assert_eq!(
            summary,
            serde_json::json!({"unstaged":1,"staged":1,"conflicted":2})
        );
        let conflicted = serde_json::from_str("\"conflicted\"").unwrap();
        let conflict_status = serde_json::from_str("\"conflicted\"").unwrap();
        let conflict_refusal = serde_json::from_str("\"conflicted\"").unwrap();
        let rows = git.worktree().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| (row.group, row.file.path.as_str(), row.file.status))
                .collect::<Vec<_>>(),
            [
                (Unstaged, "nested/ordinary.txt", FileStatus::Modified),
                (Staged, "nested/ordinary.txt", FileStatus::Modified),
                (conflicted, "nested/both.txt", conflict_status),
                (conflicted, "nested/delete.txt", conflict_status),
            ],
        );
        for path in ["nested/both.txt", "nested/delete.txt"] {
            for group in [conflicted, Unstaged, Staged] {
                let patch = git.worktree_patch(group, path).unwrap();
                assert_eq!(patch.diff.hunks, [] as [ev_protocol::Hunk; 0]);
                assert_eq!(patch.unavailable, Some(conflict_refusal));
            }
        }
        let ordinary = git.worktree_patch(Unstaged, "nested/ordinary.txt").unwrap();
        assert_eq!(ordinary.diff.hunks[0].lines, ["-index", "+disk"]);
        let commit = git
            .commits(&[repo.head.as_deref().unwrap()])
            .unwrap()
            .remove(0);
        let history = git.files(&commit.trees()).unwrap();
        run(&worktree, &["add", "nested/both.txt", "nested/delete.txt"]);
        let git = Git::new(&repo.root).unwrap();
        assert_eq!(
            serde_json::to_value(git.worktree_summary().unwrap()).unwrap()["conflicted"],
            0
        );
        assert_eq!(
            git.worktree_patch(conflicted, "nested/both.txt")
                .unwrap()
                .unavailable,
            Some(PatchUnavailable::Gone),
        );
        assert_eq!(git.files(&commit.trees()).unwrap(), history);
    }

    #[test]
    fn worktree_preview_refusals_stay_on_their_file() {
        use ev_protocol::git_review::ChangeGroup::{Staged, Unstaged, Untracked};
        use std::fs;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        run(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join("tracked"), "original\n").unwrap();
        run(&root, &["add", "--all"]);
        run(&root, &["commit", "-qm", "base"]);
        let head = repository(root.to_str().unwrap()).unwrap().head.unwrap();
        fs::write(root.join("tracked"), "changed\n").unwrap();
        fs::write(root.join("small"), "small\n").unwrap();
        fs::write(root.join("with\\backslash"), "unsupported name\n").unwrap();
        fs::write(root.join("big"), vec![b'a'; super::diff::PATCH_BYTES + 1]).unwrap();
        fs::write(root.join("secret"), "never shown\n").unwrap();
        std::os::unix::fs::symlink("secret", root.join("aliased")).unwrap();

        let git = Git::new(root.to_str().unwrap()).unwrap();
        let unavailable = |group, path| git.worktree_patch(group, path).unwrap().unavailable;
        assert_eq!(
            unavailable(Untracked, "big"),
            Some(PatchUnavailable::Oversized)
        );
        assert_eq!(
            unavailable(Untracked, "aliased"),
            Some(PatchUnavailable::Unsupported)
        );
        assert_eq!(
            unavailable(Untracked, "with\\backslash"),
            Some(PatchUnavailable::Unsupported)
        );
        let alias = git.worktree_patch(Untracked, "aliased").unwrap();
        assert!(alias.diff.hunks.is_empty(), "the link target was not read");
        let small = git.worktree_patch(Untracked, "small").unwrap();
        assert_eq!(small.unavailable, None);
        assert_eq!(small.diff.hunks[0].lines, ["+small"]);

        // a tracked change reverted before the preview is read is gone;
        // the pinned comparison keeps its existing 404.
        fs::write(root.join("tracked"), "original\n").unwrap();
        assert_eq!(
            unavailable(Unstaged, "tracked"),
            Some(PatchUnavailable::Gone)
        );
        assert_eq!(unavailable(Staged, "tracked"), Some(PatchUnavailable::Gone));
        let pinned = Trees {
            base: Some(head.clone()),
            head,
        };
        let error = git.patch(&pinned, "tracked").unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::NOT_FOUND);

        // the cap kept: exactly at it still parses, one byte over is
        // an oversized row.
        fs::write(root.join("edge"), vec![b'a'; super::diff::PATCH_BYTES]).unwrap();
        let edge = git.worktree_patch(Untracked, "edge").unwrap();
        assert_eq!(edge.unavailable, None);
        assert_eq!(edge.diff.more, 1);

        // removing a listed untracked file before its preview is read
        // is gone as well.
        fs::remove_file(root.join("small")).unwrap();
        assert_eq!(
            unavailable(Untracked, "small"),
            Some(PatchUnavailable::Gone)
        );
    }

    pub(super) fn run(root: &Path, args: &[&str]) {
        let result = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Review",
                "-c",
                "user.email=review@example.test",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn comparison_uses_exact_trees_and_walk_uses_only_the_range() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let cwd = root.to_str().unwrap();
        let head = || repository(cwd).unwrap().head.unwrap();
        run(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join(":notes[1].rs"), "original\n").unwrap();
        run(root, &["add", "--all"]);
        run(root, &["commit", "-qm", "fork point"]);
        let fork = head();
        run(root, &["branch", "topic"]);
        std::fs::write(root.join(":notes[1].rs"), "only on main\n").unwrap();
        run(root, &["commit", "-qam", "main changed"]);
        let main = head();
        run(root, &["switch", "-q", "topic"]);
        std::fs::write(root.join(":notes[1].rs"), "only on topic\n").unwrap();
        run(root, &["commit", "-qam", "first change"]);
        let first = head();
        std::fs::write(root.join("data"), [0, 1, 2]).unwrap();
        run(root, &["add", "--all"]);
        run(root, &["commit", "-qm", "second change"]);
        let topic = head();
        std::fs::write(root.join(":notes[1].rs"), "uncommitted\n").unwrap();

        let git = Git::new(cwd).unwrap();
        let trees = Trees {
            base: Some(main.clone()),
            head: topic.clone(),
        };
        let files = git.files(&trees).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            (
                &*files[0].path,
                files[0].status,
                files[0].added,
                files[0].removed
            ),
            (":notes[1].rs", FileStatus::Modified, 1, 1)
        );
        assert_eq!(files[1].status, FileStatus::Added);
        assert!(files[1].binary);
        let patch = git.patch(&trees, ":notes[1].rs").unwrap();
        assert_eq!(
            patch.diff.hunks[0].lines,
            ["-only on main", "+only on topic"]
        );
        let walk = git
            .history(
                HistoryScope::Range {
                    base: main.clone(),
                    head: topic.clone(),
                },
                0,
            )
            .unwrap();
        assert_eq!(
            walk.commits
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            [first.as_str(), topic.as_str()]
        );
        assert_eq!(walk.commits[0].parents, std::slice::from_ref(&fork));
        let history = git
            .history(
                HistoryScope::Tips {
                    commits: vec![main, topic],
                    search: String::new(),
                },
                0,
            )
            .unwrap();
        assert_eq!(history.commits.len(), 4);
        let found = git
            .history(
                HistoryScope::Tips {
                    commits: vec![trees.head.clone()],
                    search: "FORK POINT".to_owned(),
                },
                0,
            )
            .unwrap();
        assert_eq!(found.commits.len(), 1);
        assert_eq!(found.commits[0].id, fork);
        let root_patch = git
            .patch(
                &Trees {
                    base: None,
                    head: fork,
                },
                ":notes[1].rs",
            )
            .unwrap();
        assert_eq!(root_patch.diff.hunks[0].lines, ["+original"]);
    }
}
