//! The repository review page against deterministic answers, without a server.

use std::sync::Arc;

use ev_protocol::{
    DiffFacts, Hunk,
    git_review::{
        Answer, Checkouts, Commit, File, FileStatus, History, HistoryScope, Operation, Patch,
        Query, Reference, Repository,
    },
};
use ev_ui::{Context, Edges, Id, LogicalLayoutCx, PaintCx, Style, Ui};

use super::{Review, page};
use crate::{
    chrome::controls::{Button, Kind, button, segmented},
    feed::copy::{FeedClipboard, FeedCopy},
    icons::Mark,
    theme::{Styles, space},
};

pub(crate) struct Gallery {
    repo: Review,
    pinned: Option<Review>,
    current: usize,
    presented: usize,
    state: usize,
}

impl Gallery {
    pub(crate) fn new(cx: &Context) -> Self {
        Self {
            repo: synthetic(cx),
            pinned: None,
            current: 0,
            presented: 0,
            state: 0,
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &Context,
        styles: &Styles,
        marks: &mut Vec<Mark>,
    ) {
        let open_sample = self.toolbar(ui, cx, styles);
        if self.state == 3 && self.repo.error.is_none() {
            self.repo.error = Some("This directory is outside a Git worktree.".to_owned());
        }
        self.presented = self.current;
        let view = self
            .pinned
            .as_mut()
            .filter(|_| self.presented == 1)
            .unwrap_or(&mut self.repo);
        let mut clipboard = FeedClipboard::default();
        let width = ui.input().size.w - space::S24;
        let mut open = None;
        ui.scope(
            Id::new("synthetic-review").with(self.current as u64),
            |ui| {
                view.sync_patch();
                open = page::show(ui, cx, styles, marks, view, width, &mut clipboard);
                if matches!(self.state, 0 | 2 | 4)
                    && let Some((ticket, query)) = view.next(ui)
                {
                    let reply = answer(query, self.state == 2);
                    view.answer(
                        ui.now(),
                        ticket,
                        Ok(super::Received::from_shared(Arc::new(reply))),
                    );
                    ui.request_frame();
                }
                if matches!(self.state, 0 | 2 | 4) {
                    for (ticket, query) in view.live_queries(ui) {
                        let reply = answer(query, self.state == 2);
                        view.answer(
                            ui.now(),
                            ticket,
                            Ok(super::Received::from_shared(Arc::new(reply))),
                        );
                        ui.request_frame();
                    }
                }
                #[cfg(feature = "probe")]
                answer_pulls(ui, view, self.state);
            },
        );
        if let Some((order, FeedCopy::Text(text))) = clipboard.latest() {
            ui.clipboard_set_at(&text, order);
        }
        if open_sample {
            open = Some(super::OpenReview::Commit(super::OpenCommit {
                id: id(3),
                file: None,
                split: false,
            }));
        }
        if let Some(open) = open {
            let mut view = Review::new(
                cx,
                self.repo.machine.clone(),
                self.repo.root.clone(),
                match &open {
                    super::OpenReview::Commit(open) => Some(open.id.clone()),
                    super::OpenReview::Worktree(..) | super::OpenReview::Pull(_) => None,
                },
            );
            match open {
                super::OpenReview::Commit(open) => {
                    view.initial_file = open.file;
                    view.patch.split = open.split;
                }
                super::OpenReview::Worktree(side, _) => view.set_worktree(side),
                super::OpenReview::Pull(open) => {
                    view.set_pull(open.target(), open.scope, open.title, open.monitor);
                }
            }
            self.pinned = Some(view);
            self.current = 1;
            ui.request_frame();
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, cx: &Context, styles: &Styles) -> bool {
        let mut open_sample = false;
        ui.container(
            Id::new("review-gallery-toolbar"),
            &Style::row()
                .padding(Edges::xy(space::S8, 0.0))
                .gap(space::S12),
            |ui| {
                if let Some(state) = segmented(
                    ui,
                    styles,
                    Id::new("repository-state"),
                    &[
                        "Ready",
                        "Loading",
                        "Empty",
                        "Unavailable",
                        "PR access denied",
                    ],
                    self.state,
                ) && state != self.state
                {
                    *self = Self {
                        state,
                        ..Self::new(cx)
                    };
                }
                if self.current == 1
                    && button(
                        ui,
                        styles,
                        None,
                        Id::new("back"),
                        Button::new(Kind::Ghost, "Back to Changes"),
                    )
                {
                    self.current = 0;
                } else if self.current == 0 && self.state == 0 {
                    open_sample = button(
                        ui,
                        styles,
                        None,
                        Id::new("pinned-sample"),
                        Button::new(Kind::Ghost, "Open sample commit"),
                    );
                }
            },
        );
        open_sample
    }

    pub(crate) fn layout(&mut self, cx: &mut LogicalLayoutCx<'_>) -> bool {
        let view = self
            .pinned
            .as_mut()
            .filter(|_| self.presented == 1)
            .unwrap_or(&mut self.repo);
        if let Some(reader) = &mut view.reader
            && reader.owns(cx.id())
        {
            reader.layout(cx, &mut view.diff);
            true
        } else {
            false
        }
    }

    pub(crate) fn paint(&mut self, cx: &mut PaintCx) {
        let view = self
            .pinned
            .as_mut()
            .filter(|_| self.presented == 1)
            .unwrap_or(&mut self.repo);
        view.graph.paint(cx);
        if let Some(reader) = &mut view.reader
            && reader.declared()
        {
            reader.paint(cx, &mut view.diff);
        } else {
            view.diff.view.paint(cx);
        }
        if view.needs_visible_patch() {
            cx.request_frame();
        }
    }
}

fn synthetic(cx: &Context) -> Review {
    let mut review = Review::new(cx, Arc::from("Local"), "/work/ev".to_owned(), None);
    review.restore_workspace("/work");
    review
}

fn id(at: usize) -> String {
    format!("{:0<40}", ["3e1a91d", "0aec634", "2b3f196", "c4a2b75"][at])
}

fn commits() -> Vec<Commit> {
    const OLDER: usize = 30;
    let mut commits: Vec<_> = [
        (
            3,
            vec![2, 1],
            "desk: open commits as tabs",
            concat!(
                "Keep a commit's file and reading position while switching tabs.

",
                "Use the full object ID so moving a branch leaves the opened commit intact.

",
                "The tab stores:
",
                "  - The selected repository and commit
",
                "  - The unified or split layout
",
                "  - The visible file and reading position

",
                "Open the same commit again to focus the existing tab.
",
                "This preserves the file someone was already reading.

",
                "Signed-off-by: Maya Chen <maya@example.org>"
            ),
        ),
        (
            2,
            vec![0],
            "desk: compare two refs",
            "Resolve both endpoints before reading changes.

  Preserve their object IDs.",
        ),
        (1, vec![0], "docs: document the Changes tab", ""),
        (0, vec![], "desk: keep review state in the tab", ""),
    ]
    .into_iter()
    .map(|(at, parents, subject, message)| Commit {
        id: id(at),
        parents: parents.into_iter().map(id).collect(),
        author: if at == 1 { "Eli Park" } else { "Maya Chen" }.to_owned(),
        date: format!("2026-11-19T10:{:02}:00+00:00", 10 + at * 10),
        subject: subject.to_owned(),
        message: message.to_owned(),
    })
    .collect();

    // A scrollable first page exercises the real viewport in the gallery.
    let older_id = |index: usize| format!("{:07x}{:033}", 0x2ed_5000 + index, 0);
    let oldest_sample = commits.last_mut().unwrap();
    oldest_sample.parents.push(older_id(0));
    let author = oldest_sample.author.clone();
    commits.extend((0..OLDER).map(|index| {
        Commit {
            id: older_id(index),
            parents: (index + 1 < OLDER)
                .then(|| older_id(index + 1))
                .into_iter()
                .collect(),
            author: author.clone(),
            date: "2026-11-18T10:00:00+00:00".to_owned(),
            subject: format!("Synthetic older commit {index}"),
            message: String::new(),
        }
    }));
    commits
}

#[allow(clippy::too_many_lines)] // one fixture response per real operation
fn answer(query: Query, empty: bool) -> Answer {
    let docs = query.root == "/work/docs";
    match query.operation {
        Operation::GitHubRepository => {
            Answer::GitHubRepository(ev_protocol::git_review::GitHubRepository {
                web_url: "https://github.com".into(),
                owner: "example".into(),
                name: "ev".into(),
            })
        }
        Operation::Checkouts => Answer::Checkouts(Checkouts {
            directories: vec!["/work/docs".to_owned(), "/work/ev".to_owned()],
            ..Checkouts::default()
        }),
        Operation::Discover => {
            let head = if empty || docs { id(1) } else { id(3) };
            Answer::Repository(Repository {
                machine: "Local".to_owned(),
                root: query.root,
                branch: Some("refs/heads/review-tabs".to_owned()),
                head: Some(head.clone()),
                refs: vec![
                    Reference {
                        name: "refs/heads/main".to_owned(),
                        commit: id(1),
                    },
                    Reference {
                        name: "refs/heads/review-tabs".to_owned(),
                        commit: head,
                    },
                ],
            })
        }
        Operation::HistoryTip => Answer::HistoryTip(ev_protocol::git_review::HistoryTip {
            head: Some(if empty || docs { id(1) } else { id(3) }),
            branch: Some("refs/heads/review-tabs".to_owned()),
        }),
        Operation::History { scope, .. } => {
            let commits = match scope {
                HistoryScope::Tips { search, .. } => commits()
                    .into_iter()
                    .filter(|commit| !docs || commit.id == id(1))
                    .filter(|commit| {
                        format!("{} {}", commit.subject, commit.message)
                            .to_lowercase()
                            .contains(&search.to_lowercase())
                    })
                    .collect::<Vec<_>>(),
                HistoryScope::Range { .. } if empty || docs => Vec::new(),
                HistoryScope::Range { .. } => vec![commits()[1].clone(), commits()[0].clone()],
            };
            Answer::History(History {
                total: Some(commits.len()),
                commits,
                next: None,
            })
        }
        Operation::Commit { id } => Answer::Commit(
            commits()
                .into_iter()
                .find(|commit| commit.id == id)
                .unwrap_or_else(|| commits().remove(0)),
        ),
        Operation::WorktreeSummary => {
            Answer::WorktreeSummary(ev_protocol::git_review::WorktreeSummary {
                unstaged: if empty || docs { 0 } else { 2 },
                staged: usize::from(!empty && !docs),
                conflicted: usize::from(!empty && !docs),
            })
        }
        Operation::Worktree | Operation::WorktreeWithConflicts => {
            use ev_protocol::git_review::{ChangeGroup, WorktreeFile};
            let mut changes = Vec::new();
            if !empty && !docs {
                for (path, group, status, added, removed) in [
                    (
                        "crates/ev-desk/src/review.rs",
                        ChangeGroup::Unstaged,
                        FileStatus::Modified,
                        4,
                        2,
                    ),
                    (
                        "docs/ev-desk/changes.md",
                        ChangeGroup::Staged,
                        FileStatus::Added,
                        3,
                        0,
                    ),
                    ("notes.md", ChangeGroup::Untracked, FileStatus::Added, 0, 0),
                    (
                        "merge.txt",
                        ChangeGroup::Conflicted,
                        FileStatus::Conflicted,
                        0,
                        0,
                    ),
                ] {
                    changes.push(WorktreeFile {
                        group,
                        file: File {
                            path: path.to_owned(),
                            status,
                            added,
                            removed,
                            binary: false,
                            mode: None,
                            unreadable_path: false,
                        },
                    });
                }
            }
            Answer::Worktree(changes)
        }
        Operation::Files { trees } => {
            let files = if empty || trees.base.as_deref() == Some(trees.head.as_str()) {
                Vec::new()
            } else {
                vec![
                    File {
                        path: "crates/ev-desk/src/review.rs".to_owned(),
                        status: FileStatus::Modified,
                        added: 4,
                        removed: 2,
                        binary: false,
                        mode: None,
                        unreadable_path: false,
                    },
                    File {
                        path: "docs/ev-desk/changes.md".to_owned(),
                        status: FileStatus::Added,
                        added: 3,
                        removed: 0,
                        binary: false,
                        mode: None,
                        unreadable_path: false,
                    },
                ]
            };
            Answer::Files(files)
        }
        Operation::Patch { path, .. } | Operation::WorktreePatch { path, .. } => {
            let source = std::path::Path::new(&path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"));
            let lines = if source {
                vec![
                    " pub struct Review {",
                    "-    session: SessionKey,",
                    "+    repository: Repository,",
                    "+    comparison: Comparison,",
                    "     files: FileList,",
                    " }",
                    " ",
                    "-pub fn open(session: SessionKey) -> Review {",
                    "+pub fn open(repository: Repository) -> Review {",
                    "+    let files = repository.changed_files();",
                    "     Review {",
                ]
            } else {
                vec![
                    "+## Repository Changes",
                    "+",
                    "+Open a commit in its own tab to keep your place.",
                ]
            };
            Answer::Patch(Patch {
                diff: DiffFacts {
                    path,
                    hunks: vec![Hunk {
                        old_start: if source { 18 } else { 0 },
                        old_lines: if source { 7 } else { 0 },
                        new_start: if source { 18 } else { 1 },
                        new_lines: if source { 9 } else { 3 },
                        section: String::new(),
                        lines: lines.into_iter().map(str::to_owned).collect(),
                    }],
                    more: 0,
                },
                ..Patch::default()
            })
        }
    }
}

#[cfg(feature = "probe")]
fn answer_pulls(ui: &mut Ui, view: &mut Review, state: usize) {
    let ticket = view.ticket + 1;
    if view.pull.is_some() {
        let root = view.root.clone();
        let request = view
            .pull
            .as_mut()
            .and_then(|pull| pull.request(&root, ticket));
        if let Some(request) = request {
            view.ticket = ticket;
            let answer = crate::wiring::PullsAnswer::prepare(pull_answer(&request, state));
            if let Some(pull) = view.pull.as_mut() {
                pull.answer(ticket, answer);
            }
            ui.request_frame();
        }
    } else if view.mode == super::Mode::Pulls
        && view.repo.is_some()
        && let Some(request) = view.pulls.request(ui, &view.root, ticket)
    {
        view.ticket = ticket;
        view.pulls.answer(
            ui.now(),
            ticket,
            // the gallery derives its synthetic answers in the frame: it
            // measures no frame and needs the bodies the reader shows
            crate::wiring::PullsAnswer::prepare(pull_answer(&request, state)),
        );
        ui.request_frame();
    }
}

#[cfg(feature = "probe")]
fn pull_answer(
    request: &ev_live::github_pulls::Request,
    state: usize,
) -> Result<Arc<ev_live::github_pulls::Reply>, ev_live::RequestError> {
    use ev_live::github_pulls::{Reply, Request, Scope};
    use serde_json::json;
    const REPO: &str = "example/ev";
    let item = json!({"number":42,"title":"Keep the selected repository on refresh","state":"open","author":{"login":"maya"}});
    Ok(Arc::new(match request {
        Request::Resolve(_) => Reply::Resolved(Scope {
            repository: ev_protocol::git_review::GitHubRepository {
                web_url: "https://github.com".into(), owner: "example".into(), name: "ev".into(),
            },
            machine: Arc::from("Local"),
            route: ev_live::DirectoryRoute::staged().0,
        }),
        Request::Page(..) if state == 4 => return Err(ev_live::RequestError::new("GitHub access is not configured for this repository on this server")),
        Request::Page(..) => Reply::Page(serde_json::from_value(json!({
            "repository":REPO,"source":"warm","has_more":false,
            "items": if state == 2 { vec![] } else { vec![item, json!({"number":41,"title":"Document checkout selection","state":"draft","author":{"login":"eli"}})] },
        })).expect("synthetic pull page")),
        Request::Operation(_, id) => Reply::Written(ev_protocol::github_pulls::PullOperation {
                id: id.clone(), phase: ev_protocol::github_pulls::PullPhase::Unknown, error: None,
            }),
        Request::Write(_, write) => Reply::Written(ev_protocol::github_pulls::PullOperation {
            id: write.id.clone(),
            phase: ev_protocol::github_pulls::PullPhase::Applied,
            error: None,
        }),
        Request::Files(_, number, page) => Reply::Files(serde_json::from_value(json!({
            "repository": REPO, "number": number, "page": page, "next": null,
            "head_sha": "1".repeat(40), "base_sha": "2".repeat(40),
            "additions": 1, "deletions": 1, "items": [{
                "path": "src/review.rs", "status": "modified", "additions": 1, "deletions": 1,
                "patch_state": "available", "patch": "@@ -4 +4 @@\n-old selection\n+retain selected repository"
            }]
        })).expect("synthetic pull files")),
        Request::Conversation(..) => {
            let mut item = item;
            item["mergeable_state"] = json!("clean");
            item["actions"] = json!({"comment":true,"approve":true,"merge":true});
            item["base"] = json!({"ref":"main"});
            item["body"] = json!("Keep the selected worktree when the repository is refreshed. A late response from another machine must not replace the current selection.");
            Reply::Conversation(serde_json::from_value(json!({
                "repository":REPO,"item":item,"complete":true,
                "viewer":{"login":"eli"},"merge_methods":["squash","merge","rebase"],
                "head_sha": "1".repeat(40), "base_sha": "2".repeat(40),
                "comments":[
                    {"author":{"login":"eli"},"body":"Verified the same PR number on both machines. The `select` check needs [the route](https://example.com/route) to stay current.","created_at":"2026-10-18T14:03:00Z"},
                    {"author":{"login":"maya"},"body":"The comment write lane lands separately; this reader stays read-only.","created_at":"2026-10-18T15:26:00Z"}
                ],
                "reviews":[
                    {"author":{"login":"riley"},"state":"COMMENTED","body":"","submitted_at":"2026-10-18T16:00:00Z"},
                    {"author":{"login":"riley"},"state":"APPROVED","body":"","submitted_at":"2026-10-19T09:12:00Z"},
                    {"author":{"login":"sam"},"state":"CHANGES_REQUESTED","body":"Please cover the narrow layout.","submitted_at":"2026-10-19T10:04:00Z"}
                ],
                "threads":[
                    {"path":"src/review.rs","line":42,"resolved":false,"outdated":false,"html_url":"https://github.com/example/ev/pull/42#discussion_r123","comments":[
                        {"author":{"login":"riley"},"body":"Keep this check tied to the selected route.","created_at":"2026-10-18T16:00:00Z"},
                        {"author":{"login":"maya"},"body":"Covered by the route fence in `select`.","created_at":"2026-10-18T17:05:00Z"},
                        {"author":{"login":"riley"},"body":"Confirmed on the narrow frame.","created_at":"2026-10-19T08:44:00Z"}
                    ]},
                    {"path":"docs/ev-desk/changes.md","original_line":12,"resolved":true,"outdated":true,"html_url":"https://github.com/example/ev/pull/42#discussion_r456","comments":[
                        {"author":{"login":"sam"},"body":"An outdated anchor stays readable.","created_at":"2026-10-17T11:20:00Z"}
                    ]}
                ]
            })).expect("synthetic pull conversation"))
        }
    }))
}
