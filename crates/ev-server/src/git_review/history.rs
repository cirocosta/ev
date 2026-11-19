use ev_protocol::git_review::{Commit, History, HistoryScope};

use super::{Git, ServerError, invalid_output, require_commit};

const PAGE: usize = 64;
const FORMAT: &str = "--format=%H%x00%P%x00%an%x00%aI%x00%s%x00%b";

impl Git<'_> {
    pub(super) fn history(
        &self,
        scope: HistoryScope,
        offset: usize,
    ) -> Result<History, ServerError> {
        let (mut commits, has_more) = match scope {
            HistoryScope::Tips { commits } => {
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
                args.extend(commits.iter().map(String::as_str));
                args.push("--");
                let rows = parse(&self.read(&args)?)?;
                let more = rows.len() > PAGE;
                (rows, more)
            }
            HistoryScope::Range { base, head } => {
                require_commit(&base)?;
                require_commit(&head)?;
                let range = format!("{base}..{head}");
                // `log --max-count --reverse` limits the newest commits before
                // reversing. Page the oldest-first IDs first, then read metadata.
                let ids = self.read(&["rev-list", "--topo-order", "--reverse", &range, "--"])?;
                let mut page = ids.lines().skip(offset);
                let ids: Vec<_> = page.by_ref().take(PAGE).collect();
                let commits = self.commits(&ids)?;
                (commits, page.next().is_some())
            }
        };
        commits.truncate(PAGE);
        Ok(History {
            next: has_more.then(|| offset + commits.len()),
            commits,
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
