use ev_protocol::git_review::{Commit, History, HistoryScope};

use super::{Git, ServerError, invalid_output, require_commit};

const PAGE: usize = 64;
const MAX_WALK: usize = 4_096;
const FORMAT: &str = "--format=%H%x00%P%x00%an%x00%aI%x00%s%x00%b";

impl Git<'_> {
    pub(super) fn history(
        &self,
        scope: HistoryScope,
        offset: usize,
    ) -> Result<History, ServerError> {
        let (mut commits, has_more, total) = match scope {
            HistoryScope::Tips { commits, search } => {
                if commits.is_empty() {
                    return Ok(History::default());
                }
                if commits.len() > 512 {
                    return Err(ServerError::invalid(
                        "this repository has too many history tips",
                    ));
                }
                for commit in &commits {
                    require_commit(commit)?;
                }
                let skip = format!("--skip={offset}");
                let count = format!("--max-count={}", PAGE + 1);
                let mut args = log_args();
                args.extend(["--topo-order", &skip, &count]);
                if search.len() > 256 || search.as_bytes().contains(&0) {
                    return Err(ServerError::invalid(
                        "Use a commit search of at most 256 bytes.",
                    ));
                }
                let filter = format!("--grep={search}");
                if !search.is_empty() {
                    args.extend(["--fixed-strings", "--regexp-ignore-case", &filter]);
                }
                args.extend(commits.iter().map(String::as_str));
                args.push("--");
                let rows = parse(&self.read(&args)?)?;
                let more = rows.len() > PAGE;
                (rows, more, None)
            }
            HistoryScope::Range { base, head } => {
                require_commit(&base)?;
                require_commit(&head)?;
                let range = format!("{base}..{head}");
                // `log --max-count --reverse` limits the newest commits before
                // reversing. Page the oldest-first IDs first, then read metadata.
                let limit = format!("--max-count={}", MAX_WALK + 1);
                let output = self.read(&[
                    "rev-list",
                    "--topo-order",
                    "--reverse",
                    &limit,
                    &range,
                    "--",
                ])?;
                let ids: Vec<_> = output.lines().collect();
                let total = ids.len();
                if total > MAX_WALK {
                    return Err(ServerError::invalid(format!(
                        "Commit walk supports up to {MAX_WALK} commits. Choose a closer Base ref."
                    )));
                }
                let mut page = ids.iter().copied().skip(offset);
                let ids: Vec<_> = page.by_ref().take(PAGE).collect();
                let commits = self.commits(&ids)?;
                (commits, page.next().is_some(), Some(total))
            }
        };
        commits.truncate(PAGE);
        Ok(History {
            next: has_more.then(|| offset + commits.len()),
            commits,
            total,
        })
    }

    pub(super) fn commits(&self, ids: &[&str]) -> Result<Vec<Commit>, ServerError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        for id in ids {
            require_commit(id)?;
        }
        let mut args = log_args();
        args.push("--no-walk=unsorted");
        args.extend_from_slice(ids);
        args.push("--");
        parse(&self.read(&args)?)
    }
}

fn log_args() -> Vec<&'static str> {
    vec![
        "log",
        "-z",
        "--no-show-signature",
        "--encoding=UTF-8",
        "--no-notes",
        "--no-decorate",
        "--no-color",
        "--no-patch",
        FORMAT,
    ]
}

fn parse(text: &str) -> Result<Vec<Commit>, ServerError> {
    let mut fields = text.split_terminator('\0');
    let mut commits = Vec::new();
    while let Some(id) = fields.next() {
        let parents = fields.next().ok_or_else(invalid_output)?;
        let author = fields.next().ok_or_else(invalid_output)?;
        let date = fields.next().ok_or_else(invalid_output)?;
        let subject = fields.next().ok_or_else(invalid_output)?;
        let message = fields.next().ok_or_else(invalid_output)?;
        require_commit(id)?;
        let parents = parents
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for parent in &parents {
            require_commit(parent)?;
        }
        commits.push(Commit {
            id: id.to_owned(),
            parents,
            author: author.to_owned(),
            date: date.to_owned(),
            subject: subject.to_owned(),
            message: message.trim_end().to_owned(),
        });
    }
    Ok(commits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[test]
    fn walk_pages_the_oldest_commits_and_reports_its_bound() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        super::super::tests::run(path, &["init", "-q", "-b", "main"]);
        super::super::tests::run(path, &["commit", "-qm", "base", "--allow-empty"]);
        let mut import = Command::new("git")
            .current_dir(path)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut input = import.stdin.take().unwrap();
            for n in 1..=MAX_WALK + 1 {
                let subject = format!("change {n}");
                writeln!(
                    input,
                    "commit refs/heads/topic\ncommitter Review <review@example.test> 1600000000 +0000\ndata {}\n{subject}",
                    subject.len()
                )
                .unwrap();
                if n == 1 {
                    writeln!(input, "from refs/heads/main").unwrap();
                }
                writeln!(input).unwrap();
            }
        }
        assert!(import.wait().unwrap().success());
        let git = Git::new(path.to_str().unwrap()).unwrap();
        let id = |name: &str| git.read(&["rev-parse", name]).unwrap().trim().to_owned();
        let base = id("main");
        let head = id(&format!("topic~{}", MAX_WALK - PAGE));
        let scope = HistoryScope::Range {
            base: base.clone(),
            head,
        };
        let first = git.history(scope.clone(), 0).unwrap();
        assert_eq!(first.total, Some(PAGE + 1));
        assert_eq!(first.next, Some(PAGE));
        assert_eq!(first.commits[0].subject, "change 1");
        let second = git.history(scope, PAGE).unwrap();
        assert_eq!(second.next, None);
        assert_eq!(second.commits[0].subject, format!("change {}", PAGE + 1));
        let large = git.history(
            HistoryScope::Range {
                base,
                head: id("topic"),
            },
            0,
        );
        assert!(
            large
                .unwrap_err()
                .to_string()
                .contains("Choose a closer Base ref")
        );
    }
}
