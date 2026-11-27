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
fn comparison_command_copy_follows_input_order_across_panes() {
    use ev_host::{Event, Pointer, PointerKind};
    use ev_live::SessionKey;

    let child = journal(&[(
        "copy this",
        "```text
neighbor
```",
    )]);
    let (mut rig, bus) = Rig::with_children(
        &journal(&[("hello", "hi")]),
        "",
        &[("neighbor", child.as_str())],
    );
    rig.resize(2400.0, 760.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(head.clone()),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: base.clone(),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    answer(&bus, 1, Answer::Files(Vec::new()));

    let pane = rig.desk().panes().command();
    rig.desk()
        .open_session_beside(pane, &SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    rig.settle("the neighboring feed has painted", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot().status == ev_live::Status::Live
                && feed
                    .view()
                    .layout()
                    .is_some_and(|layout| !layout.needs_frame)
        })
    });

    let command = rig
        .center_of("Copy Git comparison command")
        .expect("comparison copy control");
    let code = rig
        .center_of("Copy code")
        .expect("neighbor code copy control");
    let expected = format!("git diff --no-renames --no-ext-diff --no-textconv {base}..{head}");
    for (actions, latest) in [
        ([code, command], expected.as_str()),
        ([command, code], "neighbor"),
    ] {
        for point in actions {
            for kind in [PointerKind::Down, PointerKind::Up] {
                rig.send(Event::Pointer(Pointer::new(kind, (point.x, point.y))));
            }
        }
        rig.pump();
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(latest));
    }
}

#[test]
fn a_ref_change_retires_a_file_click_from_the_old_rail() {
    use ev_host::{Event, Pointer, PointerKind};

    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1440.0, 660.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let base = "a".repeat(40);
    let other = "b".repeat(40);
    let head = "c".repeat(40);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(head.clone()),
            refs: [("main", base), ("other", other.clone())]
                .into_iter()
                .map(|(name, commit)| Reference {
                    name: format!("refs/heads/{name}"),
                    commit,
                })
                .collect(),
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    let file = |path: &str| File {
        path: path.to_owned(),
        status: FileStatus::Added,
        added: 1,
        removed: 0,
        binary: false,
        unreadable_path: false,
        mode: None,
    };
    answer(
        &bus,
        1,
        Answer::Files(vec![file("initial.rs"), file("old-rail.rs")]),
    );
    wait_for(&mut rig, &bus, 3);

    rig.click_label("main");
    rig.type_text("other");
    for label in ["other", "old-rail.rs"] {
        let point = rig
            .center_of(label)
            .expect("a control in the presented frame");
        for kind in [PointerKind::Down, PointerKind::Up] {
            rig.send(Event::Pointer(Pointer::new(kind, (point.x, point.y))));
        }
    }
    rig.pump();
    wait_for(&mut rig, &bus, 4);
    let trees = ev_protocol::git_review::Trees {
        base: Some(other),
        head,
    };
    assert_eq!(
        bus.git.lock().unwrap()[3].query.operation,
        Operation::Files {
            trees: trees.clone(),
        },
    );
    answer(&bus, 3, Answer::Files(vec![file("current.rs")]));
    wait_for(&mut rig, &bus, 5);
    assert_eq!(
        bus.git.lock().unwrap()[4].query.operation,
        Operation::Patch {
            trees,
            path: "current.rs".to_owned(),
        },
    );
}

#[test]
#[allow(clippy::too_many_lines)] // all resize checks use the same visible source line
fn comparison_resize_preserves_the_visible_source_line() {
    use ev_desk::{app::Desk, theme::Type};
    use ev_draw::geom::Rect;
    use ev_host::{Event, Scroll, ScrollUnit};
    use ev_protocol::{DiffFacts, Hunk, git_review::Patch};

    fn visible_source(desk: &Desk) -> impl Iterator<Item = (&str, Rect, Rect)> {
        let views = desk.views();
        let review = views
            .shown
            .and_then(|id| views.get(id))
            .and_then(|view| match &view.body {
                Body::Review(review) => Some(review),
                _ => None,
            });
        review.into_iter().flat_map(|review| {
            let clip = review.patch_clip();
            review.patch_rows().flat_map(move |row| {
                row.chunk.into_iter().flat_map(move |chunk| {
                    chunk.texts().iter().filter_map(move |text| {
                        let source = text.shaped.source()?;
                        let rect = Rect::new(
                            row.rect.x + text.origin.x,
                            row.rect.y + text.origin.y,
                            text.lines.size.w,
                            text.lines.size.h,
                        );
                        (!rect.intersect(clip).is_empty()
                            && (source.starts_with("old line ") || source.starts_with("new line ")))
                        .then_some((source, rect, clip))
                    })
                })
            })
        })
    }

    fn first_source_line(desk: &Desk) -> Option<&str> {
        visible_source(desk).next().map(|(source, _, _)| source)
    }

    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1440.0, 500.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some("b".repeat(40)),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: "a".repeat(40),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    let file = "review.txt";
    answer(
        &bus,
        1,
        Answer::Files(vec![File {
            path: file.to_owned(),
            status: FileStatus::Modified,
            added: 180,
            removed: 180,
            binary: false,
            mode: None,
            unreadable_path: false,
        }]),
    );
    wait_for(&mut rig, &bus, 3);
    let wrapped = format!("new line 330{}", " wrapped".repeat(8));
    let hunk = |start, len| Hunk {
        old_start: start,
        old_lines: len,
        new_start: start,
        new_lines: len,
        section: String::new(),
        lines: (start..start + len)
            .map(|line| format!("-old line {line:03}"))
            .chain((start..start + len).map(|line| {
                if line == 330 {
                    format!("+{wrapped}")
                } else {
                    format!("+new line {line:03}")
                }
            }))
            .collect(),
    };
    answer(
        &bus,
        2,
        Answer::Patch(Patch {
            diff: DiffFacts {
                path: file.to_owned(),
                hunks: vec![hunk(1, 64), hunk(250, 116)],
                more: 0,
            },
            ..Patch::default()
        }),
    );
    rig.settle("the comparison patch is presented", |desk| {
        first_source_line(desk).is_some()
    });
    // selecting the file keeps it open when the rail becomes a separate list.
    rig.click_label(file);
    rig.click_label("Split");
    let legend = rig.center_of("After").expect("Split legend");
    rig.send(Event::Scroll(
        Scroll::new((0.0, -2250.0), ScrollUnit::Pixels).with_position((legend.x, legend.y + 100.0)),
    ));
    rig.pump();
    let line = first_source_line(rig.desk())
        .expect("deep Split source line")
        .to_owned();
    assert!(
        line.as_str() >= "old line 250",
        "fixture scrolled to the second hunk: {line}"
    );

    rig.resize(500.0, 500.0);
    assert!(rig.rect_of("Before").is_none() && rig.rect_of("After").is_none());
    assert_eq!(first_source_line(rig.desk()), Some(line.as_str()));

    rig.resize(1440.0, 500.0);
    assert!(rig.rect_of("Before").is_some() && rig.rect_of("After").is_some());
    assert_eq!(first_source_line(rig.desk()), Some(line.as_str()));

    // A paired Split row can represent two distant Unified rows.
    rig.resize(500.0, 500.0);
    rig.send(Event::Scroll(
        Scroll::new((0.0, -2300.0), ScrollUnit::Pixels).with_position((430.0, 300.0)),
    ));
    rig.pump();
    let added = first_source_line(rig.desk())
        .expect("added source")
        .to_owned();
    assert!(
        added.starts_with("new line "),
        "fixture reached the new side: {added}"
    );
    rig.resize(1440.0, 500.0);
    rig.resize(500.0, 500.0);
    assert_eq!(first_source_line(rig.desk()), Some(added.as_str()));

    let scroll = |rig: &mut Rig, delta| {
        rig.send(Event::Scroll(
            Scroll::new((0.0, delta), ScrollUnit::Pixels).with_position((430.0, 300.0)),
        ));
        rig.pump();
    };
    for _ in 0..20 {
        if visible_source(rig.desk()).any(|(source, _, _)| source == wrapped) {
            break;
        }
        scroll(&mut rig, -120.0);
    }
    let (_, text, clip) = visible_source(rig.desk())
        .find(|(source, _, _)| *source == wrapped)
        .expect("wrapped added line before the end of the final hunk");
    assert!(text.h > Type::MONO.line);
    // put the end of the wrapped source at the edge of readable code.
    let to_edge = text.y + text.h - clip.y - Type::MONO.line / 2.0;
    scroll(&mut rig, -to_edge);
    assert_eq!(first_source_line(rig.desk()), Some(wrapped.as_str()));

    let mut previous: Option<f32> = None;
    for width in [1440.0, 500.0, 1440.0, 500.0] {
        rig.resize(width, 500.0);
        let (_, text, clip) = visible_source(rig.desk())
            .find(|(source, _, _)| *source == wrapped)
            .expect("the retained source still paints below the sticky header");
        let position = text.y - clip.y;
        assert!(
            (0.0..=4.0).contains(&position),
            "source starts at the clip: {position}"
        );
        if let Some(old) = previous {
            assert!((position - old).abs() <= 1.0, "retained source drifted");
        }
        previous = Some(position);
    }
    assert_eq!(bus.git.lock().unwrap().len(), 3);
}

#[test]
fn comparison_ignores_a_late_patch_for_the_previous_file() {
    use ev_protocol::{DiffFacts, Hunk, git_review::Patch};
    use ev_ui::Role;

    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1440.0, 600.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some("b".repeat(40)),
            refs: vec![Reference {
                name: "refs/heads/main".to_owned(),
                commit: "a".repeat(40),
            }],
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    answer(
        &bus,
        1,
        Answer::Files(
            ["first.txt", "second.txt"]
                .into_iter()
                .map(|path| File {
                    path: path.to_owned(),
                    status: FileStatus::Added,
                    added: 1,
                    removed: 0,
                    binary: false,
                    unreadable_path: false,
                    mode: None,
                })
                .collect(),
        ),
    );
    wait_for(&mut rig, &bus, 3);
    rig.click_label("second.txt");
    wait_for(&mut rig, &bus, 4);
    let patch = |path: &str, source| {
        Answer::Patch(Patch {
            diff: DiffFacts {
                path: path.to_owned(),
                hunks: vec![Hunk {
                    new_start: 1,
                    new_lines: 1,
                    lines: vec![format!("+{source}")],
                    ..Hunk::default()
                }],
                more: 0,
            },
            ..Patch::default()
        })
    };
    draw_reply(&mut rig, &bus, 3, patch("second.txt", "CurrentSource"));
    draw_reply(&mut rig, &bus, 2, patch("first.txt", "StaleSource"));

    let views = rig.desk().views();
    let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
        panic!("comparison view");
    };
    let code: Vec<_> = review
        .patch_rows()
        .filter_map(|row| row.chunk)
        .flat_map(|chunk| chunk.texts().iter())
        .filter_map(|text| text.shaped.source())
        .collect();
    assert!(code.contains(&"CurrentSource"));
    assert!(!code.contains(&"StaleSource"));
    assert!(
        rig.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.role() == Role::Group && node.label() == "second.txt")
    );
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
#[allow(clippy::too_many_lines)] // one fixture runs both retargeting races
fn walk_ignores_late_patch_and_range_replies_after_retargeting() {
    use ev_draw::geom::Point;
    use ev_host::{Button, Event, Pointer, PointerKind};
    use ev_protocol::{
        DiffFacts, Hunk,
        git_review::{HistoryScope, Patch},
    };

    fn assert_commit(rig: &Rig, current: &Commit, absent: &Commit) {
        let sha = |commit: &Commit| format!("Copy full commit SHA {}", &commit.id[..7]);
        assert!(rig.rect_of(&sha(current)).is_some());
        assert!(rig.rect_of(&current.subject).is_some());
        assert!(rig.rect_of(&current.message).is_some());
        assert!(rig.rect_of(&sha(absent)).is_none());
        assert!(rig.rect_of(&absent.message).is_none());
    }

    fn copy_first_word(rig: &mut Rig, expected: &str) {
        rig.key(Key::Home, Modifiers::NONE, code::HOME);
        rig.click_label("Jump to file");
        rig.click_label("shared.txt");
        let viewport = rig
            .script
            .handler()
            .geometry()
            .wheel_target(Point::new(1000.0, 300.0))
            .expect("the reader owns the wheel")
            .rect();
        // The sticky filename is 30pt and the hunk header is 22pt.
        let at = (viewport.x + 110.0, viewport.y + 61.0);
        for kind in [PointerKind::Down, PointerKind::Up] {
            rig.send(Event::Pointer(Pointer {
                clicks: 2,
                button: Some(Button::Left),
                ..Pointer::new(kind, at)
            }));
        }
        rig.pump();
        rig.script.host_mut().clipboard = None;
        rig.key(Key::char('c'), Modifiers::META, code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
    }

    let id = |ch: char| ch.to_string().repeat(40);
    let commit = |head, base, subject: &str, message: &str| Commit {
        id: id(head),
        parents: vec![id(base)],
        author: "Alex".to_owned(),
        date: "2026-11-19T09:00:00Z".to_owned(),
        subject: subject.to_owned(),
        message: message.to_owned(),
    };
    let first = commit('b', 'a', "First work", "Notes from the first commit.");
    let second = commit('c', 'b', "Second work", "Notes from the second commit.");
    let latest = commit('d', 'c', "Final work", "Notes from the final commit.");
    let stale = commit('a', 'e', "Stale range", "Notes from the previous range.");
    let range = |commits: Vec<Commit>| {
        Answer::History(History {
            total: Some(commits.len()),
            commits,
            ..History::default()
        })
    };
    let files = || {
        Answer::Files(
            [("shared.txt", false), ("image.png", true)]
                .into_iter()
                .map(|(path, binary)| File {
                    path: path.to_owned(),
                    status: FileStatus::Modified,
                    added: u64::from(!binary),
                    removed: 0,
                    binary,
                    unreadable_path: false,
                    mode: None,
                })
                .collect(),
        )
    };
    let patch = |word| {
        Answer::Patch(Patch {
            diff: DiffFacts {
                path: "shared.txt".to_owned(),
                hunks: vec![Hunk {
                    old_start: 1,
                    old_lines: 95,
                    new_start: 1,
                    new_lines: 96,
                    section: String::new(),
                    lines: std::iter::once(format!("+{word}"))
                        .chain((1..96).map(|line| format!(" context {line}")))
                        .collect(),
                }],
                more: 0,
            },
            ..Patch::default()
        })
    };
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1300.0, 640.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    answer(
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(id('d')),
            refs: [("main", 'a'), ("older", 'e'), ("tip-parent", 'c')]
                .into_iter()
                .map(|(name, at)| Reference {
                    name: format!("refs/heads/{name}"),
                    commit: id(at),
                })
                .collect(),
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 2);
    draw_reply(&mut rig, &bus, 1, Answer::Files(Vec::new()));
    rig.click_label("Commit walk");
    wait_for(&mut rig, &bus, 3);
    answer(
        &bus,
        2,
        range(vec![first.clone(), second.clone(), latest.clone()]),
    );
    wait_for(&mut rig, &bus, 4);
    answer(&bus, 3, files());
    wait_for(&mut rig, &bus, 5);

    let assert_patch_request = |index: usize, commit: &Commit| {
        assert_eq!(
            bus.git.lock().unwrap()[index].query.operation,
            Operation::Patch {
                trees: commit.trees(),
                path: "shared.txt".to_owned()
            },
        );
    };
    assert_patch_request(4, &first);
    rig.click_label("Next commit");
    wait_for(&mut rig, &bus, 6);
    answer(&bus, 5, files());
    wait_for(&mut rig, &bus, 7);
    assert_patch_request(6, &second);
    // A's old patch reuses B's file index and path. Deliver it while B's
    // ticket is still outstanding; B's later reply must settle the jump/copy.
    draw_reply(&mut rig, &bus, 4, patch("FromFirst"));
    draw_reply(&mut rig, &bus, 6, patch("FromSecond"));
    assert_commit(&rig, &second, &first);
    copy_first_word(&mut rig, "FromSecond");

    let set_base = |rig: &mut Rig, from, to| {
        rig.key(Key::Home, Modifiers::NONE, code::HOME);
        rig.click_label(from);
        rig.type_text(to);
        rig.enter(false);
    };
    let assert_range_request = |index: usize, base| {
        assert_eq!(
            bus.git.lock().unwrap()[index].query.operation,
            Operation::History {
                scope: HistoryScope::Range {
                    base: id(base),
                    head: id('d')
                },
                offset: 0,
            },
        );
    };
    set_base(&mut rig, "main", "older");
    wait_for(&mut rig, &bus, 8);
    assert_range_request(7, 'e');
    set_base(&mut rig, "older", "tip-parent");
    wait_for(&mut rig, &bus, 9);
    assert_range_request(8, 'c');
    answer(&bus, 8, range(vec![latest.clone()]));
    wait_for(&mut rig, &bus, 10);
    answer(&bus, 9, files());
    wait_for(&mut rig, &bus, 11);
    assert_patch_request(10, &latest);
    draw_reply(&mut rig, &bus, 10, patch("FromFinal"));
    draw_reply(&mut rig, &bus, 7, range(vec![stale.clone(), first, second]));
    assert_commit(&rig, &latest, &stale);
    assert!(rig.rect_of("1 of 1").is_some());
    copy_first_word(&mut rig, "FromFinal");
    assert_eq!(bus.git.lock().unwrap().len(), 11);

    // A different Trees value clears a Walk's patches. Use two real readers
    // instead: retain this Walk and open its commit in a separate Pinned tab.
    let walk = rig.desk().views().shown.unwrap();
    let viewport_y = |rig: &Rig| rig.rect_of("Copy full commit SHA ddddddd").unwrap().1;
    let walk_y = viewport_y(&rig);
    rig.key(Key::Home, Modifiers::NONE, code::HOME);
    rig.click_label("Open as tab");
    wait_for(&mut rig, &bus, 12);
    answer(&bus, 11, Answer::Commit(latest));
    wait_for(&mut rig, &bus, 13);
    answer(&bus, 12, files());
    wait_for(&mut rig, &bus, 14);
    draw_reply(&mut rig, &bus, 13, patch("FromPinned"));
    copy_first_word(&mut rig, "FromPinned");
    let pinned = rig.desk().views().shown.unwrap();
    assert_ne!(pinned, walk);

    // Revisit the loaded Walk and establish its own shown selection and offset.
    rig.desk().show_view(walk);
    rig.nudge();
    copy_first_word(&mut rig, "FromFinal");
    assert_eq!(viewport_y(&rig), walk_y);
    rig.desk().show_view(pinned);
    rig.nudge();
    copy_first_word(&mut rig, "FromPinned");

    rig.script.host_mut().clipboard = None;
    rig.send(Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char('c'))
            .with_code(code::C)
            .with_modifiers(Modifiers::META),
    ));
    rig.send(Event::Scroll(
        ev_host::Scroll::new((0.0, -400.0), ev_host::ScrollUnit::Pixels)
            .with_position((1000.0, 300.0)),
    ));
    let frame = rig.frames();
    rig.desk().show_view(walk);
    rig.script.wake_pending();
    assert!(rig.script.frame_now(rig.window));
    assert_eq!(rig.frames(), frame + 1);
    assert_eq!(rig.desk().views().shown, Some(walk));
    assert_eq!(
        rig.script.host().clipboard,
        None,
        "old Copy must not read the Walk selection"
    );
    assert_eq!(
        viewport_y(&rig),
        walk_y,
        "old wheel must not advance the Walk"
    );
    assert_eq!(
        bus.git.lock().unwrap().len(),
        14,
        "the Walk patch was already loaded"
    );
    copy_first_word(&mut rig, "FromFinal");
}

#[test]
#[allow(clippy::too_many_lines)] // the pending jump and its resolution share one patch request
fn an_unloaded_last_file_keeps_its_jump_until_the_patch_arrives() {
    use ev_draw::geom::{Point, Rect};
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

    fn visible_code(rig: &mut Rig) -> (u64, String, f32, Rect) {
        let views = rig.desk().views();
        let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
            panic!("commit reader");
        };
        assert_eq!(review.sticky_patch_path(), Some("last.txt"));
        let clip = review.patch_clip();
        for row in review.patch_rows().filter(|row| row.rect.y >= clip.y) {
            if let Some(source) = row
                .chunk
                .into_iter()
                .flat_map(ev_draw::chunk::Chunk::texts)
                .filter_map(|text| text.shaped.source())
                .find(|source| source.starts_with("continuation"))
            {
                assert!(row.rect.y < clip.y + clip.h);
                return (row.id, source.to_owned(), row.rect.y, clip);
            }
        }
        panic!("no visible code below the sticky header");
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
    for (split, superseded, late_above, batch) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, true, true),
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
            rig.send(Event::Scroll(
                Scroll::new((0.0, -100.0), ScrollUnit::Pixels).with_position((1000.0, 300.0)),
            ));
            rig.pump();
            let (row, source, top, clip) = visible_code(&mut rig);
            let at = |kind, x, y| {
                Event::Pointer(Pointer::new(kind, (clip.x + x, top + y)).with_button(Button::Left))
            };
            rig.send(at(PointerKind::Down, 110.0, 8.0));
            rig.pump();
            rig.send(at(PointerKind::Moved, 260.0, 30.0));
            rig.pump();
            rig.cmd('c', code::C);
            let selected = rig
                .script
                .host()
                .clipboard
                .clone()
                .expect("the held drag selects loaded code");
            assert!(selected.contains("continuation"), "{selected:?}");
            if !batch {
                draw_answer(&mut rig, &bus, 7, lines("earlier.txt", "Earlier"));
                let (next_row, next_source, next_top, _) = visible_code(&mut rig);
                assert_eq!((next_row, next_source), (row, source));
                assert!((next_top - top).abs() < 0.5);
            }
            rig.send(at(PointerKind::Up, 260.0, 30.0));
            rig.pump();
            rig.script.host_mut().clipboard = None;
            rig.cmd('c', code::C);
            assert_eq!(
                rig.script.host().clipboard.as_deref(),
                Some(selected.as_str())
            );
            if !batch {
                continue;
            }
            rig.resize(1300.0, 1400.0);
            rig.send(Event::Scroll(
                Scroll::new((0.0, 20_000.0), ScrollUnit::Pixels).with_position((1000.0, 300.0)),
            ));
            rig.pump();
            let (x, y, w, h) = rig.rect_of("Split").expect("Split control");
            assert!(rig.rect_of("Before").is_none());
            rig.script.host_mut().clipboard = None;
            rig.send(Event::Key(
                ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char('c'))
                    .with_code(code::C)
                    .with_modifiers(Modifiers::META),
            ));
            for kind in [PointerKind::Down, PointerKind::Up] {
                rig.send(Event::Pointer(
                    Pointer::new(kind, (x + w / 2.0, y + h / 2.0)).with_button(Button::Left),
                ));
            }
            let before = rig.frames();
            let mut b = lines("earlier.txt", "Earlier");
            if let Answer::Patch(patch) = &mut b {
                patch.diff.hunks[0]
                    .lines
                    .splice(0..1, ["-old_B".into(), "+new_B".into()]);
            }
            let views = rig.desk().views();
            let serial = views.shown.unwrap();
            let Body::Review(review) = &views.get(serial).unwrap().body else {
                panic!("commit reader");
            };
            let ticket = review.pending_patch_ticket().unwrap();
            queue_reply(&mut rig, &bus, 7, b, Some((serial, ticket)));
            rig.script.wake_pending();
            assert!(rig.script.frame_now(rig.window));
            assert_eq!(rig.frames(), before + 1);
            assert!(rig.rect_of("Before").is_some());
            assert!(rig.rect_of("After").is_some());
            assert_eq!(
                rig.script.host().clipboard.as_deref(),
                Some(selected.as_str())
            );
            let views = rig.desk().views();
            let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
                panic!("commit reader");
            };
            let (declared, expected) = review.patch_extents().unwrap();
            assert_eq!(declared, expected);
            assert!(
                review.patch_rows().any(|row| {
                    let sources: Vec<_> = row
                        .chunk
                        .into_iter()
                        .flat_map(ev_draw::chunk::Chunk::texts)
                        .filter_map(|text| text.shaped.source())
                        .collect();
                    sources.contains(&"old_B") && sources.contains(&"new_B")
                }),
                "first Split frame contains both B markers on the same row"
            );
            continue;
        }
        if split {
            rig.click_label("Split");
        }
        rig.click_label("Jump to file");
        rig.click_label("last.txt");
        // The earlier file's reply cannot settle the jump to the unloaded last file.
        draw_answer(&mut rig, &bus, 6, lines("earlier.txt", "Earlier"));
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

fn draw_reply(rig: &mut Rig, bus: &Bus, index: usize, value: Answer) {
    rig.pump();
    queue_reply(rig, bus, index, value, None);
    rig.pump();
}

fn queue_reply(
    rig: &mut Rig,
    bus: &Bus,
    index: usize,
    value: Answer,
    expected: Option<(u64, u64)>,
) {
    use ev_desk::wiring::Mail;
    use ev_host::Host;
    use std::time::{Duration, Instant};

    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    answer(bus, index, value);
    // Wait for this callback's actual mail, even when it is stale and
    // intentionally produces no new request or visible state.
    let started = Instant::now();
    let mut pending = Vec::new();
    loop {
        if let Some(mail) = inbox.pop() {
            let arrived = matches!(mail, Mail::Review(serial, ticket, _) if expected.is_none_or(|id| id == (serial, ticket)));
            pending.push(mail);
            if arrived {
                break;
            }
        } else {
            assert!(started.elapsed() < Duration::from_secs(5), "review reply");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    for mail in pending {
        inbox.push(mail, &waker);
    }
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
    fn body_rows(desk: &ev_desk::app::Desk) -> impl Iterator<Item = ev_ui::surface::ShownRow<'_>> {
        match &desk.views().get(desk.views().shown.unwrap()).unwrap().body {
            Body::Review(review) => review.commit_body_rows(),
            _ => panic!("expected the pinned commit"),
        }
    }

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

    rig.settle("both commit body spans are painted", |desk| {
        body_rows(desk).filter(|row| row.chunk.is_some()).count() == 2
    });
    let (before, after) = {
        let mut rows = body_rows(rig.desk());
        let first = rows.next().unwrap();
        let second = rows.next().unwrap();
        let text = &second.chunk.unwrap().texts()[0];
        assert_eq!(text.shaped.source(), Some("e\u{301}z!"));
        (text_point(&first, 2045), text_point(&second, 4))
    };
    for (start, end) in [(before, after), (after, before)] {
        rig.drag_text(start, end);
        rig.script.host_mut().clipboard = None;
        rig.key(Key::char('c'), Modifiers::META, code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("aae\u{301}z"));
    }
}
