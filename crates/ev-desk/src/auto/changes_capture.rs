//! Offscreen pictures of the Changes page and its diff reader: dirty and
//! clean, a worktree tab and a commit tab, wide and narrow, light and dark.
use super::offscreen::Window;
use crate::app::Setup;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_live::{Batch, BoxFuture, DirectoryUpdate, RequestError, SessionKey, Source};
use ev_protocol::git_review::{
    Answer, ChangeGroup, Commit, File, FileStatus, History, Operation, Patch, Query, Repository,
    WorktreeFile, WorktreeSummary,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

struct Fixture {
    dirty: bool,
}

fn file(path: &str, status: FileStatus, added: u64, removed: u64) -> File {
    File {
        path: path.into(),
        status,
        added,
        removed,
        binary: false,
        mode: None,
        unreadable_path: false,
    }
}

fn files() -> Vec<File> {
    vec![
        file("src/tally.py", FileStatus::Modified, 9, 4),
        file("README.md", FileStatus::Modified, 3, 1),
        file("tests/test_tally.py", FileStatus::Added, 6, 0),
        file("CHANGELOG.md", FileStatus::Added, 3, 0),
    ]
}

fn commit(at: u64, subject: &str) -> Commit {
    Commit {
        id: format!("{:0<40}", format!("52d31a{at}")),
        parents: (at > 0)
            .then(|| format!("{:0<40}", format!("52d31a{}", at - 1)))
            .into_iter()
            .collect(),
        author: "tally".into(),
        date: format!("2026-12-21T16:{:02}:00+00:00", 10 + at),
        subject: subject.into(),
        message: String::new(),
    }
}

fn hunk(old: u64, new: u64, section: &str, lines: &[&str]) -> ev_protocol::Hunk {
    let count = |skip: char| lines.iter().filter(|line| !line.starts_with(skip)).count() as u64;
    ev_protocol::Hunk {
        old_start: old,
        old_lines: count('+'),
        new_start: new,
        new_lines: count('-'),
        section: section.into(),
        lines: lines.iter().map(ToString::to_string).collect(),
    }
}

fn patch(path: String) -> Answer {
    let hunks = match path.as_str() {
        "src/tally.py" => vec![
            hunk(
                2,
                2,
                "",
                &[
                    " ",
                    "-import sys",
                    "+import argparse",
                    "+import unicodedata",
                    " ",
                ],
            ),
            hunk(
                8,
                9,
                "def count_words(text):",
                &[
                    "     for word in text.split():",
                    "-        counts[word] = counts.get(word, 0) + 1",
                    "+        key = word.casefold()",
                    "+            counts[key] = counts.get(key, 0) + 1",
                    "     return counts",
                ],
            ),
            hunk(
                31,
                33,
                "def main():",
                &[
                    "         with open(path) as f:",
                    "-            for word, n in count_words(f.read()).items():",
                    "-                print(word, n)",
                    "+            counts = count_words(f.read())",
                    "+        for word in sorted(counts, key=counts.__getitem__, reverse=True)[:args.top]:",
                    "+            print(word, counts[word])",
                    " ",
                ],
            ),
        ],
        "README.md" => vec![hunk(
            3,
            3,
            "",
            &[
                " Counts words in text files.",
                " ",
                "-    python -m src.tally notes.txt",
                "+    python -m src.tally --top 10 notes.txt other.txt",
                "+",
                "+Words are split on whitespace and counted without regard to case.",
            ],
        )],
        "pyproject.toml" => vec![hunk(
            1,
            1,
            "",
            &[
                " [project]",
                " name = \"tally\"",
                "-version = \"0.1.0\"",
                "-requires-python = \">=3.9\"",
                "+version = \"0.2.0\"",
                "+requires-python = \">=3.11\"",
            ],
        )],
        "CHANGELOG.md" => vec![hunk(
            0,
            1,
            "",
            &[
                "+# Changelog",
                "+",
                "+- Count words without regard to case.",
            ],
        )],
        _ => vec![hunk(
            0,
            1,
            "",
            &[
                "+from src.tally import count_words",
                "+",
                "+",
                "+def test_case_is_ignored():",
                "+    assert count_words(\"A a\") == {\"a\": 2}",
                "+",
            ],
        )],
    };
    Answer::Patch(Patch {
        diff: ev_protocol::DiffFacts {
            path,
            hunks,
            more: 0,
        },
        ..Patch::default()
    })
}

impl Source for Fixture {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "".into(),
                    sessions: Vec::new(),
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn git_review(
        &self,
        _: Arc<str>,
        query: Query,
    ) -> BoxFuture<'static, Result<Answer, RequestError>> {
        let commits = vec![
            commit(2, "print the most common words first"),
            commit(1, "add a readme"),
            commit(0, "count words"),
        ];
        let roster = if self.dirty {
            let mut roster: Vec<_> = files()
                .into_iter()
                .map(|file| WorktreeFile {
                    group: ChangeGroup::Unstaged,
                    file,
                })
                .collect();
            roster.push(WorktreeFile {
                group: ChangeGroup::Staged,
                file: file("pyproject.toml", FileStatus::Modified, 2, 2),
            });
            roster
        } else {
            Vec::new()
        };
        let answer = match query.operation {
            Operation::Discover => Answer::Repository(Repository {
                root: query.root,
                branch: Some("refs/heads/main".into()),
                head: Some(commits[0].id.clone()),
                ..Repository::default()
            }),
            Operation::History { .. } => Answer::History(History {
                commits,
                ..History::default()
            }),
            Operation::HistoryTip => Answer::HistoryTip(ev_protocol::git_review::HistoryTip {
                head: Some(commits[0].id.clone()),
                branch: Some("refs/heads/main".into()),
            }),
            Operation::WorktreeSummary => Answer::WorktreeSummary(WorktreeSummary {
                unstaged: if self.dirty { 4 } else { 0 },
                staged: usize::from(self.dirty),
                conflicted: 0,
            }),
            Operation::Worktree | Operation::WorktreeWithConflicts => Answer::Worktree(roster),
            Operation::Files { .. } => Answer::Files(files()),
            Operation::Commit { id } => Answer::Commit(
                commits
                    .into_iter()
                    .find(|commit| commit.id == id)
                    .expect("fixture commit"),
            ),
            Operation::Patch { path, .. } | Operation::WorktreePatch { path, .. } => patch(path),
            _ => return Box::pin(async { Err(RequestError::new("not staged")) }),
        };
        Box::pin(async { Ok(answer) })
    }
}

fn settle(window: &mut Window) {
    for _ in 0..60 {
        window.draw();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(window: &mut Window, label: &str) {
    let rect = window
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label() == label)
        .unwrap_or_else(|| panic!("no {label:?}"))
        .rect();
    for kind in [PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(Pointer {
            kind,
            position: (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
    settle(window);
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_CHANGES_CAPTURE names the output directory"]
fn changes_captures() {
    let output = std::env::var_os("EV_CHANGES_CAPTURE").expect("capture directory");
    let output = Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    for (size, width, height) in [("wide", 1180, 760), ("narrow", 620, 760)] {
        for (ink, dark) in [("light", false), ("dark", true)] {
            let open = |dirty| {
                let source = Arc::new(Fixture { dirty });
                let mut window = Window::new(Setup::new(source), width, height, dark);
                window.desk().open_local_review("/work/tally".into());
                settle(&mut window);
                window
            };
            let save = |window: &mut Window, name: &str| {
                window.save(output, &format!("{size}-{ink}-{name}"));
            };
            let wide = size == "wide";

            let mut window = open(true);
            save(&mut window, "1-start-dirty");
            if wide {
                click(&mut window, "print the most common words first");
                save(&mut window, "2-start-commit");
                click(&mut window, "Unstaged changes");
            }
            click(&mut window, "Unstaged changes");
            save(&mut window, "3-unstaged");
            if wide {
                click(&mut window, "Split");
                save(&mut window, "4-split");
            }

            let mut window = open(false);
            save(&mut window, "5-start-clean");
            click(&mut window, "print the most common words first");
            if wide {
                click(&mut window, "Open as tab");
            }
            save(&mut window, "6-commit");

            let mut window = open(true);
            click(&mut window, "Staged changes");
            if wide {
                click(&mut window, "Staged changes");
            }
            save(&mut window, "7-staged");

            // an open tab after its files were committed
            let mut window = open(false);
            window.desk().open_unstaged_review("/work/tally".into());
            settle(&mut window);
            save(&mut window, "8-empty-unstaged");
        }
    }
}
