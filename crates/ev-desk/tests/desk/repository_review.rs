use ev_desk::views::Body;
use ev_host::{Key, Modifiers, code};
use ev_protocol::git_review::{
    Answer, Checkouts, Commit, File, FileStatus, History, Operation, Reference, Repository,
};

use crate::common::{Bus, Rig, journal, text_point};

#[test]
fn shortcut_and_slash_open_the_same_git_review() {
    let (mut rig, _bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    let serial = rig
        .desk()
        .views()
        .shown
        .expect("the shortcut opens Changes");
    assert!(matches!(
        rig.desk().views().get(serial).map(|view| &view.body),
        Some(Body::Review(_))
    ));

    rig.desk().activate_tab(0);
    rig.desk().focus_composer();
    rig.nudge();
    rig.type_text("/changes");
    rig.enter(false);
    rig.pump();
    assert_eq!(rig.desk().views().shown, Some(serial));
}

#[test]
fn returning_to_commit_walk_gives_its_reader_the_scroll_keys() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1000.0, 480.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);

    let head = "b".repeat(40);
    let parent = "a".repeat(40);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(head.clone()),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: parent.clone(),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    answer(&bus, 1, Answer::Files(Vec::new()));
    rig.click_label("Commit walk");
    wait_for(&mut rig, &bus, 3);
    answer(
        &bus,
        2,
        Answer::History(History {
            commits: vec![Commit {
                id: head,
                parents: vec![parent],
                author: "Alex".to_owned(),
                date: "2026-11-19T09:00:00Z".to_owned(),
                subject: "Read a long commit".to_owned(),
                message: "Read this line in the commit body.\n".repeat(48),
            }],
            ..History::default()
        }),
    );
    wait_for(&mut rig, &bus, 4);
    answer(&bus, 3, Answer::Files(Vec::new()));
    rig.nudge();
    rig.click_label("View more");

    let review = rig.desk().views().shown.expect("Changes tab");
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.desk().show_view(review);
    rig.nudge();

    let heading = |rig: &Rig| rig.rect_of("Read a long commit").unwrap().1;
    let start = heading(&rig);
    rig.key(Key::PageDown, Modifiers::NONE, code::PAGE_DOWN);
    assert!(
        heading(&rig) < start,
        "Page Down reaches the focused reader"
    );
    rig.key(Key::Home, Modifiers::NONE, code::HOME);
    assert_eq!(heading(&rig), start, "Home returns to the introduction");
}

#[test]
fn picker_suggestions_and_diff_requests_can_pass_one_another() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let head = "b".repeat(40);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(head.clone()),
            branch: Some("refs/heads/topic".to_owned()),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: "a".repeat(40),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    assert!(matches!(
        bus.git.lock().unwrap()[1].query.operation,
        Operation::Files { .. }
    ));
    rig.click_label("w");
    wait_for(&mut rig, &bus, 3);
    assert_eq!(
        bus.git.lock().unwrap()[2].query.operation,
        Operation::Checkouts
    );

    answer(
        &bus,
        1,
        Answer::Files(vec![File {
            path: "README.md".to_owned(),
            status: FileStatus::Modified,
            added: 1,
            removed: 1,
            binary: false,
            unreadable_path: false,
            mode: None,
        }]),
    );
    wait_for(&mut rig, &bus, 4);
    assert!(
        matches!(&bus.git.lock().unwrap()[3].query.operation, Operation::Patch { path, .. } if path == "README.md")
    );

    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    answer(
        &bus,
        2,
        Answer::Checkouts(Checkouts {
            directories: vec!["/w/late-checkout".to_owned()],
            ..Checkouts::default()
        }),
    );
    rig.pump();
    assert!(rig.center_of("late-checkout").is_none());
    rig.click_label("w");
    wait_for(&mut rig, &bus, 5);
    assert_eq!(
        bus.git.lock().unwrap()[4].query.operation,
        Operation::Checkouts
    );
}

#[test]
fn the_automatic_picker_accepts_a_path_without_an_extra_click() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    decline_discovery(&bus);
    wait_for(&mut rig, &bus, 2);

    rig.type_text("app");
    rig.enter(false);
    wait_for(&mut rig, &bus, 3);
    let calls = bus.git.lock().unwrap();
    assert_eq!(calls[2].query.root, "/w/app");
    assert_eq!(calls[2].query.operation, Operation::Discover);
}

#[test]
fn a_delayed_discovery_failure_does_not_reopen_the_dismissed_picker() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    rig.click_label("w");
    wait_for(&mut rig, &bus, 2);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    decline_discovery(&bus);
    let started = std::time::Instant::now();
    while rig.center_of("Choose repository").is_none() {
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.pump();
    }
    assert!(rig.center_of("Relative or absolute directory").is_none());
}

#[test]
fn history_copies_full_shas_without_changing_the_selected_commit() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1440.0, 800.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);

    let head = "b".repeat(40);
    let parent = "a".repeat(40);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(head.clone()),
            branch: Some("refs/heads/topic".to_owned()),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: parent.clone(),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    answer(&bus, 1, Answer::Files(Vec::new()));
    rig.click_label("History");
    wait_for(&mut rig, &bus, 3);
    assert!(matches!(
        bus.git.lock().unwrap()[2].query.operation,
        Operation::History { .. }
    ));
    answer(
        &bus,
        2,
        Answer::History(History {
            commits: vec![
                Commit {
                    id: head.clone(),
                    parents: vec![parent.clone(), "c".repeat(40)],
                    author: "Alex".to_owned(),
                    date: "2026-11-19T09:00:00Z".to_owned(),
                    subject: "Merge topic".to_owned(),
                    message: String::new(),
                },
                Commit {
                    id: parent.clone(),
                    parents: Vec::new(),
                    author: "Alex".to_owned(),
                    date: "2026-11-18T09:00:00Z".to_owned(),
                    subject: "Initial commit".to_owned(),
                    message: String::new(),
                },
            ],
            ..History::default()
        }),
    );
    wait_for(&mut rig, &bus, 4);
    answer(&bus, 3, Answer::Files(Vec::new()));
    rig.pump();

    let view = rig.desk().views().shown;
    rig.click_label("Copy full commit SHA bbbbbbb");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(head.as_str()));
    let expect_hash = |rig: &Rig| {
        assert_eq!(
            rig.script.host().clipboard.as_deref(),
            Some(parent.as_str())
        );
    };
    rig.click_label("Copy full commit SHA aaaaaaa");
    expect_hash(&rig);
    assert!(rig.center_of("First parent").is_some());
    assert_eq!(bus.git.lock().unwrap().len(), 4);

    rig.script.host_mut().clipboard = None;
    rig.click_label("Copy full parent SHA aaaaaaa");
    expect_hash(&rig);
    rig.script.host_mut().clipboard = None;
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    expect_hash(&rig);

    rig.resize(760.0, 700.0);
    assert!(rig.center_of("Copy full parent SHA aaaaaaa").is_none());
    rig.script.host_mut().clipboard = None;
    rig.click_label("Copy full commit SHA aaaaaaa");
    expect_hash(&rig);
    assert_eq!(rig.desk().views().shown, view);
    assert_eq!(bus.git.lock().unwrap().len(), 4);

    rig.resize(1440.0, 800.0);
    rig.click_label("Initial commit");
    wait_for(&mut rig, &bus, 5);
    answer(&bus, 4, Answer::Files(Vec::new()));
    rig.nudge();
    assert!(rig.center_of("Root commit").is_some());
    assert!(rig.center_of("Copy full parent SHA aaaaaaa").is_none());
}

#[test]
fn an_unloaded_last_file_keeps_its_jump_until_the_patch_arrives() {
    use ev_draw::geom::Point;
    use ev_host::{Button, Event, Pointer, PointerKind, Scroll, ScrollUnit};
    use ev_protocol::{DiffFacts, Hunk, git_review::Patch};

    fn lines(path: &str, first: &str) -> Answer {
        Answer::Patch(Patch {
            diff: DiffFacts {
                path: path.to_owned(),
                hunks: vec![Hunk {
                    old_start: 1,
                    old_lines: 96,
                    new_start: 1,
                    new_lines: 96,
                    section: String::new(),
                    lines: std::iter::once(format!(" {first}"))
                        .chain((1..96).map(|at| format!(" continuation {at}")))
                        .collect(),
                }],
                more: 0,
            },
            ..Patch::default()
        })
    }

    fn draw_answer(rig: &mut Rig, bus: &Bus, index: usize, patch: Answer) {
        rig.pump();
        let before = rig.frames();
        answer(bus, index, patch);
        let started = std::time::Instant::now();
        while rig.frames() == before {
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
            rig.pump();
        }
        rig.pump();
    }

    let files = || {
        Answer::Files(
            ["earlier.txt", "last.txt"]
                .into_iter()
                .map(|path| File {
                    path: path.to_owned(),
                    status: FileStatus::Modified,
                    added: 1,
                    removed: 1,
                    binary: false,
                    unreadable_path: false,
                    mode: None,
                })
                .collect(),
        )
    };
    for (split, superseded, late_above) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
        rig.resize(1300.0, 640.0);
        rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
        wait_for(&mut rig, &bus, 1);

        let commit = Commit {
            id: "b".repeat(40),
            parents: vec!["a".repeat(40)],
            subject: "Check a delayed patch".to_owned(),
            author: "Alex".to_owned(),
            date: "2026-11-19T09:00:00Z".to_owned(),
            message: String::new(),
        };
        answer(
            &bus,
            0,
            Answer::Repository(Repository {
                root: "/w".to_owned(),
                head: Some(commit.id.clone()),
                refs: vec![Reference {
                    name: "refs/heads/main".to_owned(),
                    commit: commit.parents[0].clone(),
                }],
                ..Repository::default()
            }),
        );
        wait_for(&mut rig, &bus, 2);
        answer(&bus, 1, Answer::Files(Vec::new()));
        rig.click_label("History");
        wait_for(&mut rig, &bus, 3);
        answer(
            &bus,
            2,
            Answer::History(History {
                commits: vec![commit.clone()],
                ..History::default()
            }),
        );
        wait_for(&mut rig, &bus, 4);
        if late_above {
            draw_answer(&mut rig, &bus, 3, files());
            rig.click_label("last.txt");
        } else {
            answer(&bus, 3, Answer::Files(Vec::new()));
            rig.click_label("Open as tab");
        }
        wait_for(&mut rig, &bus, 5);
        assert!(matches!(
            bus.git.lock().unwrap()[4].query.operation,
            Operation::Commit { .. }
        ));
        answer(&bus, 4, Answer::Commit(commit));
        wait_for(&mut rig, &bus, 6);
        answer(&bus, 5, files());
        wait_for(&mut rig, &bus, 7);
        if late_above {
            assert!(matches!(
                &bus.git.lock().unwrap()[6].query.operation,
                Operation::Patch { path, .. } if path == "last.txt"
            ));
            draw_answer(&mut rig, &bus, 6, lines("last.txt", "Target"));
            rig.send(Event::Scroll(
                Scroll::new((0.0, 20_000.0), ScrollUnit::Pixels).with_position((1000.0, 300.0)),
            ));
            rig.pump();
            wait_for(&mut rig, &bus, 8);
            assert!(matches!(
                &bus.git.lock().unwrap()[7].query.operation,
                Operation::Patch { path, .. } if path == "earlier.txt"
            ));
            rig.click_label("Jump to file");
            rig.click_label("last.txt");
            let viewport = rig
                .script
                .handler()
                .geometry()
                .wheel_target(Point::new(1000.0, 300.0))
                .expect("the reader owns the wheel")
                .rect();
            let at = |kind, x, y| {
                Event::Pointer(
                    Pointer::new(kind, (viewport.x + x, viewport.y + y)).with_button(Button::Left),
                )
            };
            rig.send(at(PointerKind::Down, 110.0, 61.0));
            rig.pump();
            rig.send(at(PointerKind::Moved, 260.0, 83.0));
            rig.pump();
            rig.cmd('c', code::C);
            let selected = rig
                .script
                .host()
                .clipboard
                .clone()
                .expect("the held drag selects loaded code");
            assert!(selected.contains("continuation 1"), "{selected:?}");
            draw_answer(&mut rig, &bus, 7, lines("earlier.txt", "Earlier"));
            rig.send(at(PointerKind::Up, 260.0, 83.0));
            rig.pump();
            rig.script.host_mut().clipboard = None;
            rig.cmd('c', code::C);
            assert_eq!(
                rig.script.host().clipboard.as_deref(),
                Some(selected.as_str())
            );
            continue;
        }
        draw_answer(&mut rig, &bus, 6, lines("earlier.txt", "Earlier"));
        if split {
            rig.click_label("Split");
        }
        rig.click_label("Jump to file");
        rig.click_label("last.txt");
        wait_for(&mut rig, &bus, 8);
        assert!(matches!(
            &bus.git.lock().unwrap()[7].query.operation,
            Operation::Patch { path, .. } if path == "last.txt"
        ));

        if superseded {
            rig.send(Event::Scroll(
                Scroll::new((0.0, 20_000.0), ScrollUnit::Pixels).with_position((1000.0, 300.0)),
            ));
            rig.pump();
        }
        draw_answer(&mut rig, &bus, 7, lines("last.txt", "Target"));

        let geometry = rig.script.handler().geometry();
        let sha = geometry
            .iter()
            .find(|node| node.label() == "Copy full commit SHA bbbbbbb")
            .expect("commit metadata remains declared");
        if superseded {
            assert!(!sha.clip().is_empty(), "the reader stayed at the top");
        } else {
            assert!(sha.clip().is_empty(), "the jump scrolled past metadata");
            let viewport = geometry
                .wheel_target(Point::new(1000.0, 300.0))
                .expect("the reader owns the wheel")
                .rect();
            // The first content row follows a 30pt filename and a 22pt hunk
            // heading. Use their public presentation to copy from that row.
            let x = viewport.x + if split { 64.0 } else { 110.0 };
            let y = viewport.y + 61.0;
            for kind in [PointerKind::Down, PointerKind::Up] {
                rig.send(Event::Pointer(Pointer {
                    clicks: 2,
                    button: Some(ev_host::Button::Left),
                    ..Pointer::new(kind, (x, y))
                }));
            }
            rig.pump();
            rig.key(Key::char('c'), Modifiers::META, code::C);
            assert_eq!(rig.script.host().clipboard.as_deref(), Some("Target"));
        }
    }
}

fn decline_discovery(bus: &Bus) {
    bus.git.lock().unwrap()[0]
        .reply
        .take()
        .unwrap()
        .send(Err(ev_live::RequestError::new("Not a Git worktree.")))
        .unwrap();
}

fn wait_for(rig: &mut Rig, bus: &Bus, count: usize) {
    rig.settle("the Git request arrived", |_| {
        bus.git.lock().unwrap().len() >= count
    });
}

fn answer(bus: &Bus, index: usize, value: Answer) {
    bus.git.lock().unwrap()[index]
        .reply
        .take()
        .unwrap()
        .send(Ok(value))
        .unwrap();
}

#[test]
fn expanded_commit_body_copies_across_a_grapheme_seam_in_both_directions() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1440.0, 950.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let id = "b".repeat(40);
    let parent = "a".repeat(40);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(id.clone()),
            branch: Some("refs/heads/topic".to_owned()),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: parent.clone(),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    answer(&bus, 1, Answer::Files(Vec::new()));
    rig.click_label("History");
    wait_for(&mut rig, &bus, 3);
    let commit = Commit {
        id: id.clone(),
        parents: vec![parent],
        author: "Alex".to_owned(),
        date: "2026-11-19T09:00:00Z".to_owned(),
        subject: "Review the body".to_owned(),
        message: format!("{}e\u{301}z!", "a".repeat(2047)),
    };
    answer(
        &bus,
        2,
        Answer::History(History {
            commits: vec![commit.clone()],
            ..History::default()
        }),
    );
    wait_for(&mut rig, &bus, 4);
    answer(&bus, 3, Answer::Files(Vec::new()));
    rig.pump();
    rig.click_label("Open as tab");
    wait_for(&mut rig, &bus, 5);
    assert_eq!(
        bus.git.lock().unwrap()[4].query.operation,
        Operation::Commit { id }
    );
    answer(&bus, 4, Answer::Commit(commit));
    wait_for(&mut rig, &bus, 6);
    answer(&bus, 5, Answer::Files(Vec::new()));
    rig.pump();
    rig.click_label("View more");

    fn body_rows(desk: &ev_desk::app::Desk) -> impl Iterator<Item = ev_ui::surface::ShownRow<'_>> {
        match &desk.views().get(desk.views().shown.unwrap()).unwrap().body {
            Body::Review(review) => review.commit_body_rows(),
            _ => panic!("expected the pinned commit"),
        }
    }
    rig.settle("both commit body spans are painted", |desk| {
        body_rows(desk).filter(|row| row.chunk.is_some()).count() == 2
    });
    let (before, after) = {
        let mut rows = body_rows(rig.desk());
        let first = rows.next().unwrap();
        let second = rows.next().unwrap();
        let text = &second.chunk.unwrap().texts()[0];
        assert_eq!(text.shaped.source(), Some("e\u{301}z!"));
        (text_point(first, 2045), text_point(second, 4))
    };
    for (start, end) in [(before, after), (after, before)] {
        rig.drag_text(start, end);
        rig.script.host_mut().clipboard = None;
        rig.key(Key::char('c'), Modifiers::META, code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("aae\u{301}z"));
    }
}
