use ev_desk::views::Body;
use ev_host::{Key, Modifiers, code};
use ev_protocol::git_review::{
    Answer, Commit, File, FileStatus, History, Operation, Reference, Repository, WorktreeSummary,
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

fn history_commit(id: char, subject: &str) -> Commit {
    Commit {
        id: id.to_string().repeat(40),
        parents: Vec::new(),
        author: "Alex".to_owned(),
        date: "fixture date".to_owned(),
        subject: subject.to_owned(),
        message: String::new(),
    }
}

#[test]
fn visible_history_reloads_when_head_moves() {
    use ev_protocol::git_review::{HistoryScope, HistoryTip};

    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let before = history_commit('a', "Previous tip");
    let after = history_commit('b', "New tip");
    draw_reply(
        &mut rig,
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".to_owned(),
            head: Some(before.id.clone()),
            branch: Some("refs/heads/topic".into()),
            refs: ["refs/heads/topic", "refs/heads/keep"]
                .into_iter()
                .map(|name| Reference {
                    name: name.into(),
                    commit: before.id.clone(),
                })
                .collect(),
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 3);
    draw_reply(
        &mut rig,
        &bus,
        2,
        Answer::WorktreeSummary(WorktreeSummary {
            conflicted: 0,
            unstaged: 0,
            staged: 0,
        }),
    );
    draw_reply(
        &mut rig,
        &bus,
        1,
        Answer::History(History {
            commits: vec![before.clone()],
            ..History::default()
        }),
    );
    wait_for(&mut rig, &bus, 4);
    draw_reply(&mut rig, &bus, 3, Answer::Files(Vec::new()));
    assert!(rig.rect_of("Previous tip").is_some());
    assert!(rig.rect_of("Alex · fixture date · HEAD").is_some());

    rig.script.advance(std::time::Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, 6);
    assert_eq!(
        bus.git.lock().unwrap()[5].query.operation,
        Operation::HistoryTip
    );
    draw_reply(
        &mut rig,
        &bus,
        5,
        Answer::HistoryTip(HistoryTip {
            head: Some(after.id.clone()),
            branch: Some("refs/heads/topic".into()),
        }),
    );
    wait_for(&mut rig, &bus, 7);
    assert!(
        rig.rect_of("Previous tip").is_some(),
        "old list stays visible while loading"
    );
    assert_eq!(
        bus.git.lock().unwrap()[6].query.operation,
        Operation::History {
            scope: HistoryScope::Tips {
                commits: vec![after.id.clone()],
                search: String::new()
            },
            offset: 0,
        }
    );
    draw_reply(
        &mut rig,
        &bus,
        6,
        Answer::History(History {
            commits: vec![after, before],
            ..History::default()
        }),
    );
    rig.settle("new HEAD is shown without refresh", |_| true);
    assert!(rig.rect_of("New tip").is_some());
    assert!(rig.rect_of("Alex · fixture date · HEAD").is_some());
    assert!(
        rig.rect_of("Alex · fixture date · keep").is_some(),
        "only the other branch still points at the old tip"
    );
    assert!(rig.rect_of("Alex · fixture date · topic").is_none());
}

/// Commit `id` of a straight line of commits that starts at 0.
fn numbered(id: usize) -> Commit {
    let parent = id.checked_sub(1).map(|id| format!("{id:040}"));
    Commit {
        id: format!("{id:040}"),
        parents: parent.into_iter().collect(),
        author: "Alex".to_owned(),
        date: "2026-11-19T09:00:00Z".to_owned(),
        subject: format!("Commit {id}"),
        message: String::new(),
    }
}

fn history_page(ids: impl IntoIterator<Item = usize>, next: Option<usize>) -> Answer {
    Answer::History(History {
        commits: ids.into_iter().map(numbered).collect(),
        next,
        ..History::default()
    })
}

fn is_history(operation: &Operation) -> bool {
    matches!(operation, Operation::History { .. })
}

fn is_files(operation: &Operation) -> bool {
    matches!(operation, Operation::Files { .. })
}

/// The first request without an answer that `wanted` accepts.
fn open_request(bus: &Bus, wanted: impl Fn(&Operation) -> bool) -> Option<usize> {
    let calls = bus.git.lock().unwrap();
    calls
        .iter()
        .position(|call| call.reply.is_some() && wanted(&call.query.operation))
}

/// Answers the first open request that `wanted` accepts, once it is made.
fn reply_to(rig: &mut Rig, bus: &Bus, wanted: impl Fn(&Operation) -> bool, value: Answer) {
    rig.settle("the request arrives", |_| {
        open_request(bus, &wanted).is_some()
    });
    draw_reply(rig, bus, open_request(bus, wanted).unwrap(), value);
}

/// History with its newest commits, `first`, read.
fn history_from(first: Answer, head: usize) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let repository = Repository {
        root: "/w".to_owned(),
        head: Some(numbered(head).id),
        ..Repository::default()
    };
    draw_reply(&mut rig, &bus, 0, Answer::Repository(repository));
    let summary = |operation: &Operation| *operation == Operation::WorktreeSummary;
    reply_to(&mut rig, &bus, summary, unstaged_summary(0));
    reply_to(&mut rig, &bus, is_history, first);
    reply_to(&mut rig, &bus, is_files, Answer::Files(Vec::new()));
    (rig, bus)
}

/// The next poll finds `head`, and the history read for it is `page`.
fn move_head(rig: &mut Rig, bus: &Bus, head: usize, page: Answer) {
    rig.script.advance(std::time::Duration::from_secs(3));
    rig.nudge();
    let tip = ev_protocol::git_review::HistoryTip {
        head: Some(numbered(head).id),
        branch: None,
    };
    let asks_tip = |operation: &Operation| *operation == Operation::HistoryTip;
    reply_to(rig, bus, asks_tip, Answer::HistoryTip(tip));
    reply_to(rig, bus, is_history, page);
}

#[test]
fn a_new_commit_keeps_the_readers_place_in_the_history() {
    let (rig, bus) = history_from(history_page([40, 39], Some(2)), 40);
    a_new_commit_keeps_the_place(rig, &bus, |_, _| ());
}

#[test]
fn a_new_match_keeps_the_readers_place_in_a_searched_history() {
    let (mut rig, bus) = history_from(history_page([40, 39], None), 40);
    search_history(&mut rig, &bus, history_page([40, 39], Some(2)));
    a_new_commit_keeps_the_place(rig, &bus, |rig, bus| {
        reply_to(rig, bus, is_history, history_page((0..=39).rev(), None));
    });
}

#[test]
fn a_new_match_keeps_the_last_commit_read_selected() {
    let (mut rig, bus) = history_from(history_page([40, 39], None), 40);
    search_history(&mut rig, &bus, history_page([40, 39], Some(2)));
    rig.click_label("Commit 39");
    reply_to(&mut rig, &bus, is_files, Answer::Files(Vec::new()));

    move_head(&mut rig, &bus, 42, history_page([42, 41], Some(2)));
    rig.click_label("Load older commits");
    reply_to(&mut rig, &bus, is_history, history_page([40], Some(3)));
    reply_to(&mut rig, &bus, is_history, history_page([39], Some(4)));
    reply_to(&mut rig, &bus, is_history, history_page([38], None));
    assert_eq!(shown_commit(&bus), Some(numbered(39).id));
    assert!(rig.rect_of("Commit 38").is_some(), "the click is not lost");
}

#[test]
fn a_history_read_again_goes_on_after_a_failure_and_no_further_than_before() {
    let (mut rig, bus) = history_from(history_page([40, 39], None), 40);
    search_history(&mut rig, &bus, history_page([40, 39], Some(2)));
    move_head(&mut rig, &bus, 41, history_page([41], Some(1)));
    rig.settle("the next page", |_| {
        open_request(&bus, is_history).is_some()
    });
    let failed = open_request(&bus, is_history).unwrap();
    let error = Err(ev_live::RequestError::new("temporarily unavailable"));
    queue_review_result(&mut rig, &bus, failed, error, None);
    rig.pump();
    assert!(rig.rect_of("Commit 39").is_some(), "the old list stays");

    rig.click_label("Retry");
    reply_to(&mut rig, &bus, is_history, history_page([40], Some(2)));
    rig.pump();
    assert!(rig.rect_of("Commit 41").is_some());
    assert_eq!(
        open_request(&bus, is_history),
        None,
        "nobody asked for more"
    );
}

/// The commit whose files were asked for last.
fn shown_commit(bus: &Bus) -> Option<String> {
    let calls = bus.git.lock().unwrap();
    let mut newest = calls.iter().rev();
    newest.find_map(|call| match &call.query.operation {
        Operation::Files { trees } => Some(trees.head.clone()),
        _ => None,
    })
}

fn search_history(rig: &mut Rig, bus: &Bus, found: Answer) {
    rig.click_label("Search commit messages…");
    rig.type_text("fix");
    rig.script.advance(std::time::Duration::from_secs(1));
    rig.nudge();
    reply_to(rig, bus, is_history, found);
    reply_to(rig, bus, is_files, Answer::Files(Vec::new()));
}

/// Commit 41 arrives above a reader of commits 40 and 39 who loads the older
/// ones; `rest` answers what is asked after the page it starts.
fn a_new_commit_keeps_the_place(mut rig: Rig, bus: &Bus, rest: impl Fn(&mut Rig, &Bus)) {
    rig.click_label("Load older commits");
    let older = history_page((0..=38).rev(), None);
    reply_to(&mut rig, bus, is_history, older);
    rig.click_label("Commit 38");
    reply_to(&mut rig, bus, is_files, Answer::Files(Vec::new()));
    let list = rig.rect_of("Commit 36").unwrap();
    let scroll = ev_host::Scroll::new((0.0, -60.0), ev_host::ScrollUnit::Pixels);
    rig.send(ev_host::Event::Scroll(
        scroll.with_position((list.0 + 5.0, list.1 + 5.0)),
    ));
    rig.pump();
    let place = rig.rect_of("Commit 36").unwrap();
    assert!(place.1 < list.1, "the list scrolled");

    move_head(&mut rig, bus, 41, history_page([41, 40], Some(2)));
    rest(&mut rig, bus);

    let shown = shown_commit(bus);
    assert_eq!(shown, Some(numbered(38).id), "the selected commit stays");
    assert_eq!(
        rig.rect_of("Commit 36").map(|row| row.1),
        Some(place.1),
        "the commits already read stay where they are"
    );
}

#[test]
fn a_searched_history_shows_matches_a_merge_brings_in_below_the_first() {
    let (mut rig, bus) = history_from(history_page([5, 4, 3, 2, 1], None), 5);
    search_history(&mut rig, &bus, history_page([5, 3], Some(2)));
    rig.click_label("Load older commits");
    reply_to(&mut rig, &bus, is_history, history_page([1], None));
    assert!(rig.rect_of("Commit 2").is_none(), "the search is shown");

    // the first page is as it was
    move_head(&mut rig, &bus, 9, history_page([5, 3], Some(2)));
    reply_to(&mut rig, &bus, is_history, history_page([7, 1], None));
    assert!(rig.rect_of("Commit 7").is_some());
}

fn unstaged_summary(unstaged: usize) -> Answer {
    Answer::WorktreeSummary(WorktreeSummary {
        unstaged,
        staged: 0,
        conflicted: 0,
    })
}

#[test]
fn failed_worktree_summary_is_visible_and_recovers_without_losing_history() {
    use ev_protocol::git_review::HistoryTip;
    use std::time::Duration;

    const UNAVAILABLE: &str = "Worktree changes are unavailable.";
    const STALE: &str = "Worktree changes are unavailable. Showing last known counts.";
    const COMMIT: &str = "History stays visible";
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(NARROW, 950.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(&mut rig, &bus, 1);
    let id = "a".repeat(40);
    draw_reply(
        &mut rig,
        &bus,
        0,
        Answer::Repository(Repository {
            root: "/w".into(),
            head: Some(id.clone()),
            ..Repository::default()
        }),
    );
    wait_for(&mut rig, &bus, 3);
    draw_reply(
        &mut rig,
        &bus,
        1,
        Answer::History(History {
            commits: vec![Commit {
                id: id.clone(),
                parents: Vec::new(),
                author: "Alex".into(),
                date: "2026-11-19T09:00:00Z".into(),
                subject: COMMIT.into(),
                message: String::new(),
            }],
            ..History::default()
        }),
    );
    wait_for(&mut rig, &bus, 4);
    draw_reply(&mut rig, &bus, 3, Answer::Files(Vec::new()));

    for (index, result, message, has_changes) in [
        (
            2,
            Err(ev_live::RequestError::new("missing field conflicted")),
            Some(UNAVAILABLE),
            false,
        ),
        (4, Ok(unstaged_summary(1)), None, true),
        (
            6,
            Err(ev_live::RequestError::new("temporarily unavailable")),
            Some(STALE),
            true,
        ),
        (8, Ok(unstaged_summary(0)), None, false),
    ] {
        if index != 2 {
            rig.script.advance(Duration::from_secs(3));
            rig.nudge();
            wait_for(&mut rig, &bus, index + 2);
            draw_reply(
                &mut rig,
                &bus,
                index + 1,
                Answer::HistoryTip(HistoryTip {
                    head: Some(id.clone()),
                    branch: None,
                }),
            );
        }
        assert_eq!(
            bus.git.lock().unwrap()[index].query.operation,
            Operation::WorktreeSummary
        );
        rig.pump();
        queue_review_result(&mut rig, &bus, index, result, None);
        rig.pump();
        assert_eq!(
            rig.rect_of(UNAVAILABLE).is_some(),
            message == Some(UNAVAILABLE)
        );
        assert_eq!(rig.rect_of(STALE).is_some(), message == Some(STALE));
        assert_eq!(rig.center_of("Unstaged changes").is_some(), has_changes);
        assert!(rig.rect_of(COMMIT).is_some());
    }
}

#[test]
fn history_opens_conflicts_without_requesting_a_normal_patch() {
    let (mut rig, bus) = open_conflict_roster(false);
    assert!(shows_patch(
        rig.desk(),
        "Unresolved conflict. No two-tree diff is available."
    ));
    assert!(shows_patch(rig.desk(), "merge.txt"));
    assert!(!shows_patch(rig.desk(), "other.txt"));
    assert!(!shows_patch(rig.desk(), "No text changes."));
    assert_no_conflict_patch_reads(&bus);
}

#[test]
fn restored_conflict_roster_stays_unavailable_until_verified_and_recovers() {
    use std::time::Duration;

    const EMPTY: &str = "No unresolved conflicts.";
    const UNAVAILABLE: &str = "Worktree changes are unavailable.";
    const STALE: &str = "Worktree changes are unavailable. Showing last known files.";
    let records = tempfile::tempdir().unwrap();
    let journal = journal(&[("hello", "hi")]);
    {
        let (mut rig, bus) = Rig::with_records(&journal, records.path());
        // The restored rig does not wait for session facts. Changes cannot
        // discover a repository until the active session supplies its cwd.
        rig.settle("the session checkout is known", |desk| {
            desk.feed()
                .is_some_and(|feed| feed.facts().facts.cwd.as_ref() == "/w")
        });
        load_conflict_roster(&mut rig, &bus, false);
        rig.desk().shutdown();
    }

    let (mut rig, bus) = Rig::with_records(&journal, records.path());
    rig.resize(1440.0, 950.0);
    let serial = rig
        .desk()
        .views()
        .iter()
        .find(|view| view.label() == "Unresolved conflicts")
        .expect("saved conflict tab")
        .serial;
    rig.desk().show_view(serial);
    rig.nudge();
    let refused = |rig: &mut Rig, index: usize| {
        wait_for(rig, &bus, index + 1);
        let operation = serde_json::to_value(&bus.git.lock().unwrap()[index].query.operation)
            .expect("wire operation");
        assert_eq!(operation["kind"], "worktree_with_conflicts");
        let result = Err(ev_live::RequestError::new("worktree changes unavailable"));
        queue_review_result(rig, &bus, index, result, None);
        rig.pump();
    };
    refused(&mut rig, 0);
    assert!(
        rig.rect_of(EMPTY).is_none(),
        "a refused roster cannot prove no conflicts"
    );
    assert!(rig.rect_of(UNAVAILABLE).is_some());
    assert!(rig.rect_of(STALE).is_none());
    assert!(rig.rect_of("Loading changed files…").is_none());

    // An initial refusal must not start a retry loop or require reopening.
    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    assert_eq!(bus.git.lock().unwrap().len(), 1);
    rig.click_label("Refresh Changes");
    wait_for(&mut rig, &bus, 2);
    draw_reply(&mut rig, &bus, 1, Answer::Worktree(Vec::new()));
    assert!(rig.rect_of(EMPTY).is_some());
    assert!(rig.rect_of(UNAVAILABLE).is_none());

    // After a verified empty result, a failed live refresh is stale, not clean.
    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    refused(&mut rig, 2);
    assert!(rig.rect_of(STALE).is_some());
    assert!(rig.rect_of("Last known list was empty.").is_some());
    assert!(rig.rect_of(EMPTY).is_none());
    assert!(rig.rect_of(UNAVAILABLE).is_none());

    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, 4);
    draw_reply(&mut rig, &bus, 3, Answer::Worktree(Vec::new()));
    assert!(rig.rect_of(EMPTY).is_some());
    assert!(rig.rect_of(STALE).is_none());
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(bus.git.lock().unwrap().len(), 4);
}

#[test]
fn failed_conflict_roster_poll_warns_until_an_empty_success() {
    use std::time::Duration;

    const STALE: &str = "Worktree changes are unavailable. Showing last known files.";
    let (mut rig, bus) = open_conflict_roster(false);
    assert!(shows_patch(rig.desk(), "merge.txt"));
    assert!(rig.rect_of(STALE).is_none());
    let tab = rig.desk().views().shown;

    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, 5);
    assert_eq!(
        bus.git.lock().unwrap()[4].query.operation,
        Operation::WorktreeWithConflicts
    );
    // The server cannot report the external resolution on this poll.
    queue_review_result(
        &mut rig,
        &bus,
        4,
        Err(ev_live::RequestError::new("temporarily unavailable")),
        None,
    );
    rig.pump();
    assert!(shows_patch(rig.desk(), "merge.txt"));
    assert!(
        rig.rect_of(STALE).is_some(),
        "retained roster must be marked stale"
    );

    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, 6);
    assert_eq!(
        bus.git.lock().unwrap()[5].query.operation,
        Operation::WorktreeWithConflicts
    );
    draw_reply(&mut rig, &bus, 5, Answer::Worktree(Vec::new()));
    assert_eq!(rig.desk().views().shown, tab);
    assert!(rig.rect_of("No unresolved conflicts.").is_some());
    assert!(!shows_patch(rig.desk(), "merge.txt"));
    assert!(rig.rect_of(STALE).is_none());
    assert_no_conflict_patch_reads(&bus);
}

#[test]
fn non_utf8_conflict_explains_both_the_conflict_and_the_filename() {
    let (mut rig, bus) = open_conflict_roster(true);
    assert!(shows_patch(
        rig.desk(),
        "The filename is not UTF-8. Preview unavailable."
    ));
    assert!(shows_patch(
        rig.desk(),
        "Unresolved conflict. No two-tree diff is available."
    ));
    assert_no_conflict_patch_reads(&bus);
}

fn open_conflict_roster(unreadable_path: bool) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    load_conflict_roster(&mut rig, &bus, unreadable_path);
    (rig, bus)
}

fn load_conflict_roster(rig: &mut Rig, bus: &Bus, unreadable_path: bool) {
    use ev_protocol::git_review::{ChangeGroup, WorktreeFile};

    rig.resize(NARROW, 950.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(rig, bus, 1);
    draw_reply(
        rig,
        bus,
        0,
        Answer::Repository(Repository {
            root: "/w".into(),
            head: Some("b".repeat(40)),
            ..Repository::default()
        }),
    );
    wait_for(rig, bus, 3);
    draw_reply(rig, bus, 1, Answer::History(History::default()));
    draw_reply(
        rig,
        bus,
        2,
        Answer::WorktreeSummary(WorktreeSummary {
            staged: 0,
            unstaged: 1,
            conflicted: 1,
        }),
    );
    assert!(rig.center_of("Unstaged changes").is_some());
    rig.click_label("Unresolved conflicts");
    wait_for(rig, bus, 4);
    rig.resize(1440.0, 950.0);
    assert_eq!(
        bus.git.lock().unwrap()[3].query.operation,
        Operation::WorktreeWithConflicts
    );
    let conflict = WorktreeFile {
        group: ChangeGroup::Conflicted,
        file: File {
            path: "merge.txt".into(),
            status: FileStatus::Conflicted,
            added: 0,
            removed: 0,
            binary: false,
            unreadable_path,
            mode: None,
        },
    };
    draw_reply(
        rig,
        bus,
        3,
        Answer::Worktree(vec![untracked("other.txt"), conflict]),
    );
}

fn assert_no_conflict_patch_reads(bus: &Bus) {
    assert!(
        !bus.git
            .lock()
            .unwrap()
            .iter()
            .any(|call| matches!(call.query.operation, Operation::WorktreePatch { .. }))
    );
}

#[test]
fn unchanged_worktree_polls_recover_an_oversized_patch_and_reach_the_ninth_file() {
    use ev_protocol::git_review::{ChangeGroup, Patch, PatchUnavailable};
    use std::time::Duration;

    const REFUSAL: &str = "This file is too large to preview.";
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let rows: Vec<_> = (0..9)
        .map(|i| {
            let mut file = modified(&format!("file-{i}.txt"));
            if i == 0 {
                file.group = ChangeGroup::Untracked;
            }
            file
        })
        .collect();
    let mut next = open_unstaged_roster(&mut rig, &bus, rows.clone());
    let files = Answer::Worktree(rows);
    let answer_list = |rig: &mut Rig, next: &mut usize| {
        wait_for(rig, &bus, *next + 1);
        assert_eq!(
            bus.git.lock().unwrap()[*next].query.operation,
            Operation::WorktreeWithConflicts
        );
        draw_reply(rig, &bus, *next, files.clone());
        *next += 1;
    };
    let patch = |rig: &mut Rig, next: &mut usize| {
        wait_for(rig, &bus, *next + 1);
        let operation = bus.git.lock().unwrap()[*next].query.operation.clone();
        let Operation::WorktreePatch { path, .. } = operation else {
            panic!("expected a worktree patch at {next}, got {operation:?}");
        };
        draw_reply(rig, &bus, *next, Answer::Patch(Patch::default()));
        *next += 1;
        path
    };
    assert_eq!(
        bus.git.lock().unwrap()[next].query.operation,
        Operation::WorktreePatch {
            group: ChangeGroup::Untracked,
            path: "file-0.txt".into(),
        }
    );
    answer(
        &bus,
        next,
        Answer::Patch(Patch {
            diff: ev_protocol::DiffFacts {
                path: "file-0.txt".into(),
                ..Default::default()
            },
            unavailable: Some(PatchUnavailable::Oversized),
            ..Patch::default()
        }),
    );
    next += 1;
    let shows_refusal = |desk: &ev_desk::app::Desk| shows_patch(desk, REFUSAL);
    rig.settle("file-local refusal is shown", |desk| shows_refusal(desk));
    for i in 1..9 {
        assert_eq!(patch(&mut rig, &mut next), format!("file-{i}.txt"));
    }
    for first in [0, 8] {
        rig.script.advance(Duration::from_secs(3));
        rig.nudge();
        answer_list(&mut rig, &mut next);
        for i in 0..8 {
            assert_eq!(
                patch(&mut rig, &mut next),
                format!("file-{}.txt", (first + i) % 9)
            );
        }
    }
    assert!(
        !shows_refusal(rig.desk()),
        "the unchanged list did not prevent recovery"
    );
}

#[test]
fn a_file_local_worktree_refusal_keeps_its_neighbour_loading() {
    use ev_protocol::git_review::{ChangeGroup, Patch, PatchUnavailable};

    enum Refusal {
        Typed(PatchUnavailable),
        Older(&'static str),
    }
    for refusal in [
        Refusal::Typed(PatchUnavailable::Unsupported),
        Refusal::Older("only regular untracked files can be previewed"),
    ] {
        let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
        let refused = open_unstaged_roster(
            &mut rig,
            &bus,
            vec![untracked("link"), untracked("small.txt")],
        );
        assert_eq!(
            bus.git.lock().unwrap()[refused].query.operation,
            Operation::WorktreePatch {
                group: ChangeGroup::Untracked,
                path: "link".into(),
            }
        );
        let note: &'static str = match &refusal {
            Refusal::Typed(_) => "This file cannot be previewed.",
            Refusal::Older(message) => message,
        };
        {
            let mut calls = bus.git.lock().unwrap();
            let reply = calls[refused].reply.take().unwrap();
            match refusal {
                Refusal::Typed(reason) => reply
                    .send(Ok(Answer::Patch(Patch {
                        diff: ev_protocol::DiffFacts {
                            path: "link".into(),
                            ..Default::default()
                        },
                        unavailable: Some(reason),
                        ..Patch::default()
                    })))
                    .unwrap(),
                Refusal::Older(message) => reply
                    .send(Err(ev_live::RequestError::new(message)))
                    .unwrap(),
            }
        }
        rig.settle("the refusal stays on its own row", |desk| {
            shows_patch(desk, note)
        });
        wait_for(&mut rig, &bus, 6);
        assert_eq!(
            bus.git.lock().unwrap()[5].query.operation,
            Operation::WorktreePatch {
                group: ChangeGroup::Untracked,
                path: "small.txt".into(),
            },
            "the refused row does not stop the next file"
        );
        draw_reply(&mut rig, &bus, 5, small_patch());
        rig.settle("the neighbouring patch still renders", |desk| {
            shows_patch(desk, "small")
        });
        assert!(shows_patch(rig.desk(), note));
    }
}

#[test]
fn a_repository_failure_still_stops_the_whole_reader() {
    const FAILURE: &str = "the Git worktree at this location changed; reopen the repository";
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let refused = open_unstaged_roster(
        &mut rig,
        &bus,
        vec![untracked("link"), untracked("small.txt")],
    );
    bus.git.lock().unwrap()[refused]
        .reply
        .take()
        .unwrap()
        .send(Err(ev_live::RequestError::new(FAILURE)))
        .unwrap();
    let started = std::time::Instant::now();
    while rig.center_of(FAILURE).is_none() {
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.pump();
    }
    assert!(
        bus.git.lock().unwrap()[refused + 1..]
            .iter()
            .all(|call| !matches!(call.query.operation, Operation::WorktreePatch { .. })),
        "a repository failure must not keep requesting files"
    );
}

#[test]
fn an_opened_worktree_does_not_duplicate_its_roster_and_reanchors_after_each_poll() {
    use std::time::Duration;

    let rows: Vec<_> = (0..9).map(|i| modified(&format!("file-{i}.txt"))).collect();
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let first = open_unstaged_roster(&mut rig, &bus, rows.clone());
    assert_eq!(first, 4);
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 1,
        "the accepted open roster must not queue another one"
    );
    assert_eq!(
        bus.git
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.query.operation == Operation::WorktreeWithConflicts)
            .count(),
        1
    );

    rig.script.advance(Duration::from_secs(2));
    rig.nudge();
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 1,
        "a small roster keeps its 3s idle gap"
    );
    rig.script.advance(Duration::from_secs(1));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 2);
    assert_eq!(
        bus.git.lock().unwrap()[first + 1].query.operation,
        Operation::WorktreeWithConflicts
    );

    // answer after the send-time gap has nearly elapsed: the next poll
    // must wait from the accepted answer, not from the request.
    rig.script.advance(Duration::from_secs(2));
    rig.nudge();
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 2,
        "an in-flight roster is not repeated"
    );
    draw_reply(&mut rig, &bus, first + 1, Answer::Worktree(rows));
    assert_eq!(bus.git.lock().unwrap().len(), first + 2);
    rig.script.advance(Duration::from_secs(2));
    rig.nudge();
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 2,
        "the accepted poll restarts the gap"
    );
    rig.script.advance(Duration::from_secs(1));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 3);
}

#[test]
fn a_large_worktree_roster_waits_twenty_seconds_between_polls() {
    use std::time::Duration;

    let rows: Vec<_> = (0..512)
        .map(|i| modified(&format!("file-{i}.txt")))
        .collect();
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let first = open_unstaged_roster(&mut rig, &bus, rows.clone());
    assert_eq!(bus.git.lock().unwrap().len(), first + 1);

    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 1,
        "a 512-row roster does not use the small gap"
    );
    rig.script.advance(Duration::from_secs(16));
    rig.nudge();
    assert_eq!(bus.git.lock().unwrap().len(), first + 1);
    rig.script.advance(Duration::from_secs(1));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 2);
    assert_eq!(
        bus.git.lock().unwrap()[first + 1].query.operation,
        Operation::WorktreeWithConflicts
    );

    draw_reply(&mut rig, &bus, first + 1, Answer::Worktree(rows));
    rig.script.advance(Duration::from_secs(19));
    rig.nudge();
    assert_eq!(bus.git.lock().unwrap().len(), first + 2);
    rig.script.advance(Duration::from_secs(1));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 3);
}

#[test]
fn refresh_changes_keeps_the_old_list_and_sends_one_roster_request() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let first = open_unstaged_roster(
        &mut rig,
        &bus,
        vec![untracked("small.txt"), untracked("other.txt")],
    );
    assert!(shows_patch(rig.desk(), "small.txt"));

    rig.click_label("Refresh Changes");
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 1,
        "a refresh waits for the patch instead of overlapping it"
    );
    assert!(
        shows_patch(rig.desk(), "small.txt"),
        "the old list stays while the refresh waits"
    );
    rig.click_label("Refresh Changes");
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 1,
        "a second press does not queue another request"
    );

    draw_reply(&mut rig, &bus, first, small_patch());
    wait_for(&mut rig, &bus, first + 2);
    assert_eq!(
        bus.git.lock().unwrap()[first + 1].query.operation,
        Operation::WorktreeWithConflicts
    );
    assert!(
        shows_patch(rig.desk(), "small.txt"),
        "the old list stays while the roster is pending"
    );

    draw_reply(
        &mut rig,
        &bus,
        first + 1,
        Answer::Worktree(vec![untracked("renamed.txt"), untracked("other.txt")]),
    );
    let started = std::time::Instant::now();
    while !shows_patch(rig.desk(), "renamed.txt") {
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.pump();
    }
    assert!(
        !shows_patch(rig.desk(), "small.txt"),
        "the accepted roster replaces the old list"
    );
}

#[test]
fn a_refresh_press_during_a_roster_poll_is_absorbed() {
    use std::time::Duration;

    let rows = vec![untracked("small.txt"), untracked("other.txt")];
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let first = open_unstaged_roster(&mut rig, &bus, rows.clone());
    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 2);
    assert_eq!(
        bus.git.lock().unwrap()[first + 1].query.operation,
        Operation::WorktreeWithConflicts,
        "the idle poll is in flight"
    );

    rig.click_label("Refresh Changes");
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 2,
        "an in-flight roster poll absorbs the press"
    );
    draw_reply(&mut rig, &bus, first + 1, Answer::Worktree(rows));
    rig.nudge();
    assert_eq!(
        bus.git.lock().unwrap().len(),
        first + 2,
        "the in-flight answer satisfies the refresh"
    );

    rig.script.advance(Duration::from_secs(2));
    rig.nudge();
    assert_eq!(bus.git.lock().unwrap().len(), first + 2);
    rig.script.advance(Duration::from_secs(1));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 3);
}

#[test]
fn refresh_changes_reads_the_selected_patch_before_the_passive_batch() {
    use std::time::Duration;

    let rows = (0..9)
        .map(|i| untracked(&format!("file-{i}.txt")))
        .collect::<Vec<_>>();
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1440.0, 2000.0);
    let first = open_unstaged_roster(&mut rig, &bus, rows.clone());
    for i in first..first + 9 {
        wait_for(&mut rig, &bus, i + 1);
        let Operation::WorktreePatch { path, .. } =
            bus.git.lock().unwrap()[i].query.operation.clone()
        else {
            panic!("initial patch request {i}");
        };
        draw_reply(&mut rig, &bus, i, worktree_patch(&path, "before-refresh"));
    }

    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 10);
    draw_reply(&mut rig, &bus, first + 9, Answer::Worktree(rows.clone()));
    wait_for(&mut rig, &bus, first + 11);
    let Operation::WorktreePatch { path, .. } =
        bus.git.lock().unwrap()[first + 10].query.operation.clone()
    else {
        panic!("passive batch request");
    };
    assert_ne!(path, "file-4.txt");
    rig.click_label("Jump to file");
    rig.click_label("file-4.txt");
    rig.click_label("Refresh Changes");
    draw_reply(
        &mut rig,
        &bus,
        first + 10,
        worktree_patch(&path, "before-refresh"),
    );
    wait_for(&mut rig, &bus, first + 12);
    assert_eq!(
        bus.git.lock().unwrap()[first + 11].query.operation,
        Operation::WorktreeWithConflicts
    );
    draw_reply(&mut rig, &bus, first + 11, Answer::Worktree(rows));
    wait_for(&mut rig, &bus, first + 13);
    assert!(matches!(
        &bus.git.lock().unwrap()[first + 12].query.operation,
        Operation::WorktreePatch { path, .. } if path == "file-4.txt"
    ));
    draw_reply(
        &mut rig,
        &bus,
        first + 12,
        worktree_patch("file-4.txt", "after-refresh"),
    );
    rig.settle("the selected patch repaints immediately", |desk| {
        shows_patch(desk, "after-refresh")
    });
}

#[test]
fn a_same_count_change_repaints_through_rotation() {
    use std::time::Duration;

    let rows = vec![untracked("small.txt"), untracked("other.txt")];
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let first = open_unstaged_roster(&mut rig, &bus, rows.clone());
    draw_reply(
        &mut rig,
        &bus,
        first,
        worktree_patch("small.txt", "before-rotation"),
    );
    wait_for(&mut rig, &bus, first + 2);
    assert!(matches!(
        bus.git.lock().unwrap()[first + 1].query.operation,
        Operation::WorktreePatch { .. }
    ));
    draw_reply(
        &mut rig,
        &bus,
        first + 1,
        worktree_patch("other.txt", "steady"),
    );
    let started = std::time::Instant::now();
    while !shows_patch(rig.desk(), "before-rotation") {
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.pump();
    }

    rig.script.advance(Duration::from_secs(3));
    rig.nudge();
    wait_for(&mut rig, &bus, first + 3);
    assert_eq!(
        bus.git.lock().unwrap()[first + 2].query.operation,
        Operation::WorktreeWithConflicts,
        "the unchanged same-count roster is polled"
    );
    draw_reply(&mut rig, &bus, first + 2, Answer::Worktree(rows));
    wait_for(&mut rig, &bus, first + 4);
    assert_eq!(
        bus.git.lock().unwrap()[first + 3].query.operation,
        Operation::WorktreePatch {
            group: ev_protocol::git_review::ChangeGroup::Untracked,
            path: "small.txt".into(),
        },
        "the unchanged roster rotates a visible patch"
    );
    draw_reply(
        &mut rig,
        &bus,
        first + 3,
        worktree_patch("small.txt", "after-rotation"),
    );
    let started = std::time::Instant::now();
    while !shows_patch(rig.desk(), "after-rotation") {
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.pump();
    }
    assert!(
        !shows_patch(rig.desk(), "before-rotation"),
        "the refreshed patch replaced its rows"
    );
}

/// An agent that edits while the reader reads must not move them.
fn long_patch(path: &str, lines: usize) -> Answer {
    let mut answer = worktree_patch(path, "");
    if let Answer::Patch(patch) = &mut answer {
        let hunk = &mut patch.diff.hunks[0];
        hunk.new_lines = lines as _;
        hunk.lines = (0..lines).map(|n| format!("+{path} {n}")).collect();
    }
    answer
}

/// The numbers of the lines of `d.txt` on screen.
fn lines_of_d(rig: &mut Rig) -> Vec<usize> {
    (0..120)
        .filter(|n| shows_patch(rig.desk(), &format!("d.txt {n}")))
        .collect()
}

fn until_shown(rig: &mut Rig, what: &str, shown: impl Fn(&mut Rig) -> bool) {
    let started = std::time::Instant::now();
    while !shown(rig) {
        assert!(started.elapsed().as_secs() < 20, "never shown: {what}");
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.pump();
    }
}

/// Unstaged changes in `b.txt` and `d.txt`, scrolled into the second.
fn reading_the_second_file(split: bool) -> (Rig, Bus, Vec<ev_protocol::git_review::WorktreeFile>) {
    use ev_host::{Event, Pointer, PointerKind, Scroll, ScrollUnit};

    let rows = vec![modified("b.txt"), modified("d.txt")];
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let first = open_unstaged_roster(&mut rig, &bus, rows.clone());
    draw_reply(&mut rig, &bus, first, long_patch("b.txt", 120));
    until_shown(&mut rig, "b.txt", |rig| shows_patch(rig.desk(), "b.txt 0"));
    if split {
        rig.click_label("Split");
        assert!(rig.rect_of("Before").is_some());
    }
    let at = (NARROW / 2.0, 500.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, at)));
    let scroll = |rig: &mut Rig, by: f32| {
        let scroll = Scroll::new((0.0, -by), ScrollUnit::Pixels);
        rig.send(Event::Scroll(scroll.with_position(at)));
        rig.pump();
    };
    scroll(&mut rig, 9000.0);
    wait_for(&mut rig, &bus, first + 2);
    draw_reply(&mut rig, &bus, first + 1, long_patch("d.txt", 120));
    scroll(&mut rig, 1500.0);
    until_shown(&mut rig, "d.txt", |rig| !lines_of_d(rig).is_empty());
    assert!(!lines_of_d(&mut rig).contains(&0));
    (rig, bus, rows)
}

/// Answers the next poll of the worktree with `rows`, and returns the
/// index of the request that follows.
fn poll_worktree(
    rig: &mut Rig,
    bus: &Bus,
    rows: Vec<ev_protocol::git_review::WorktreeFile>,
) -> usize {
    let asked = bus.git.lock().unwrap().len();
    rig.script.advance(std::time::Duration::from_secs(3));
    rig.nudge();
    wait_for(rig, bus, asked + 1);
    draw_reply(rig, bus, asked, Answer::Worktree(rows));
    wait_for(rig, bus, asked + 2);
    asked + 1
}

#[test]
fn a_changed_file_list_keeps_the_readers_place() {
    let (mut rig, bus, mut rows) = reading_the_second_file(false);
    let before = lines_of_d(&mut rig);
    let sticky_has = |rig: &mut Rig, count| {
        let views = rig.desk().views();
        let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
            panic!("worktree reader");
        };
        let chunk = review.sticky_patch_chunk().expect("sticky heading");
        assert_eq!(review.sticky_patch_path(), Some("d.txt"));
        assert!(
            chunk
                .texts()
                .iter()
                .any(|text| text.shaped.source() == Some(count)),
            "missing sticky count {count}"
        );
    };
    sticky_has(&mut rig, "+1");

    // files come and go before and after it, and its own counts change
    rows[1].file.added = 2;
    rows.remove(0);
    rows.insert(0, modified("a.txt"));
    rows.insert(1, modified("c.txt"));
    rows.push(modified("e.txt"));
    let next = poll_worktree(&mut rig, &bus, rows);
    assert_eq!(lines_of_d(&mut rig), before);
    sticky_has(&mut rig, "+2");
    // what changed is read again, under the reader
    assert_eq!(
        bus.git.lock().unwrap()[next].query.operation,
        Operation::WorktreePatch {
            group: ev_protocol::git_review::ChangeGroup::Unstaged,
            path: "d.txt".into(),
        }
    );
}

#[test]
fn switching_diff_format_keeps_the_source_row() {
    let (mut rig, _, _) = reading_the_second_file(true);
    let first = lines_of_d(&mut rig)[0];
    assert!(first > 0);
    // The format control scrolls with the patch. Narrowing the window
    // switches to unified in place; widening restores split.
    for width in [640.0, 1440.0] {
        rig.resize(width, 950.0);
        assert_eq!(lines_of_d(&mut rig).first(), Some(&first), "width {width}");
    }
}

#[test]
fn a_longer_patch_above_keeps_the_readers_place() {
    let (mut rig, bus, mut rows) = reading_the_second_file(false);
    let before = lines_of_d(&mut rig);

    rows[0].file.added = 10;
    let next = poll_worktree(&mut rig, &bus, rows);
    draw_reply(&mut rig, &bus, next, long_patch("b.txt", 130));
    assert_eq!(lines_of_d(&mut rig), before);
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
    answer(
        &bus,
        2,
        Answer::WorktreeSummary(WorktreeSummary {
            conflicted: 0,
            staged: 0,
            unstaged: 0,
        }),
    );

    wait_for(&mut rig, &bus, 3);
    assert!(matches!(
        bus.git.lock().unwrap()[1].query.operation,
        Operation::History { .. }
    ));
    answer(
        &bus,
        1,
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
#[allow(clippy::too_many_lines)] // the pending jump and its resolution share one patch request
fn an_unloaded_last_file_keeps_its_jump_until_the_patch_arrives() {
    use std::time::Duration;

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
        answer(
            &bus,
            2,
            Answer::WorktreeSummary(WorktreeSummary {
                conflicted: 0,
                staged: 0,
                unstaged: 0,
            }),
        );

        wait_for(&mut rig, &bus, 3);
        answer(
            &bus,
            1,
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
            let (x, y, width, height) = rig.rect_of("Split").expect("Split control");
            assert!(rig.rect_of("Before").is_none());
            rig.script.host_mut().clipboard = None;
            rig.send(Event::Key(
                ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char('c'))
                    .with_code(code::C)
                    .with_modifiers(Modifiers::META),
            ));
            for kind in [PointerKind::Down, PointerKind::Up] {
                rig.send(Event::Pointer(
                    Pointer::new(kind, (x + width / 2.0, y + height / 2.0))
                        .with_button(Button::Left),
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
            // exercise the first-frame layout and paint with inline work
            // available, independent of both wall-clock budget checks.
            rig.script.set_refresh_interval(Duration::from_secs(1));
            rig.desk()
                .set_patch_clock(serial, std::sync::Arc::new(|| Duration::ZERO));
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
            // The first content row follows a 36pt filename: a hunk that
            // skips nothing has no row. Copy from that row.
            let x = viewport.x + if split { 64.0 } else { 110.0 };
            let y = viewport.y + 45.0;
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

/// Opens the wide Changes page over one commit. What is uncommitted is
/// still out, as request 2.
fn open_history(rig: &mut Rig, bus: &Bus) {
    rig.resize(1440.0, 950.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(rig, bus, 1);
    let id = "a".repeat(40);
    draw_reply(
        rig,
        bus,
        0,
        Answer::Repository(Repository {
            root: "/w".into(),
            head: Some(id.clone()),
            ..Repository::default()
        }),
    );
    wait_for(rig, bus, 3);
    draw_reply(
        rig,
        bus,
        1,
        Answer::History(History {
            commits: vec![Commit {
                id,
                parents: Vec::new(),
                author: "Alex".into(),
                date: "2026-11-19T09:00:00Z".into(),
                subject: "The last commit".into(),
                message: String::new(),
            }],
            ..History::default()
        }),
    );
}

/// Opens the wide Changes page over one commit and `rows` of uncommitted
/// files, and answers until the inspector has them.
fn open_dirty_history(rig: &mut Rig, bus: &Bus, rows: Vec<ev_protocol::git_review::WorktreeFile>) {
    open_history(rig, bus);
    wait_for(rig, bus, 4);
    draw_reply(rig, bus, 2, unstaged_summary(rows.len()));
    wait_for(rig, bus, 5);
    assert_eq!(
        bus.git.lock().unwrap()[4].query.operation,
        Operation::WorktreeWithConflicts
    );
    draw_reply(rig, bus, 4, Answer::Worktree(rows));
}

fn shown_review(rig: &mut Rig) -> (u64, String) {
    let views = rig.desk().views();
    let serial = views.shown.expect("a review");
    let label = views.get(serial).expect("view").label().to_owned();
    (serial, label)
}

#[test]
fn a_dirty_tree_is_selected_over_head_and_opens_at_the_file_pressed() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    open_dirty_history(
        &mut rig,
        &bus,
        vec![modified("one.txt"), modified("src/two.txt")],
    );
    let (history, _) = shown_review(&mut rig);
    assert!(rig.center_of("src/two.txt").is_some(), "the side's files");
    assert!(rig.center_of("Open as tab").is_some());
    assert!(rig.center_of("Root commit").is_none(), "not HEAD's files");

    rig.click_label("src/two.txt");
    wait_for(&mut rig, &bus, 6);
    assert_eq!(shown_review(&mut rig).1, "Unstaged changes");
    draw_reply(
        &mut rig,
        &bus,
        5,
        Answer::Worktree(vec![modified("one.txt"), modified("src/two.txt")]),
    );
    wait_for(&mut rig, &bus, 7);
    assert_eq!(
        bus.git.lock().unwrap()[6].query.operation,
        Operation::WorktreePatch {
            group: ev_protocol::git_review::ChangeGroup::Unstaged,
            path: "src/two.txt".into(),
        }
    );
    assert_ne!(shown_review(&mut rig).0, history);
}

#[test]
fn a_side_row_selects_first_and_opens_when_pressed_again() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    open_dirty_history(&mut rig, &bus, vec![modified("one.txt")]);
    let (history, _) = shown_review(&mut rig);

    rig.click_label("The last commit");
    assert!(
        rig.center_of("Root commit").is_some(),
        "the commit inspector"
    );
    assert!(rig.center_of("one.txt").is_none());

    rig.click_label("Unstaged changes");
    assert_eq!(shown_review(&mut rig).0, history, "the first press selects");
    assert!(rig.center_of("one.txt").is_some());

    rig.click_label("Unstaged changes");
    assert_eq!(shown_review(&mut rig).1, "Unstaged changes");
}

#[test]
fn an_emptied_unstaged_tab_points_to_history() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let next = open_unstaged_roster(&mut rig, &bus, vec![modified("one.txt")]);
    draw_reply(&mut rig, &bus, next, worktree_patch("one.txt", "one"));
    rig.click_label("Refresh Changes");
    wait_for(&mut rig, &bus, next + 2);
    draw_reply(&mut rig, &bus, next + 1, Answer::Worktree(Vec::new()));
    assert!(
        rig.rect_of("No unstaged changes. Committed work is in History.")
            .is_some()
    );
}

#[test]
fn a_file_header_leaves_out_a_zero_count() {
    let mut file = modified("src/grown.txt");
    file.file.removed = 0;
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    let next = open_unstaged_roster(&mut rig, &bus, vec![file]);
    draw_reply(&mut rig, &bus, next, worktree_patch("src/grown.txt", "one"));
    rig.settle("the patch arrives", |desk| shows_patch(desk, "one"));
    assert!(shows_patch(rig.desk(), "src/grown.txt"));
    assert!(shows_patch(rig.desk(), "+1"));
    assert!(!shows_patch(rig.desk(), "−0"));
}

/// A window too narrow for History's inspector.
const NARROW: f32 = 760.0;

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
    queue_review_result(rig, bus, index, Ok(value), expected);
}

fn queue_review_result(
    rig: &mut Rig,
    bus: &Bus,
    index: usize,
    value: Result<Answer, ev_live::RequestError>,
    expected: Option<(u64, u64)>,
) {
    use ev_desk::wiring::Mail;
    use ev_host::Host;
    use std::time::{Duration, Instant};

    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    bus.git.lock().unwrap()[index]
        .reply
        .take()
        .unwrap()
        .send(value)
        .unwrap();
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

/// Opens Unstaged Changes with `rows`, answers the initial roster, and
/// returns the index of the first patch request. The idle lane is anchored
/// on that accepted roster, so no poll follows before the first gap.
fn open_unstaged_roster(
    rig: &mut Rig,
    bus: &Bus,
    rows: Vec<ev_protocol::git_review::WorktreeFile>,
) -> usize {
    let count = rows.len();
    let list = Answer::Worktree(rows);
    rig.resize(NARROW, 950.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    wait_for(rig, bus, 1);
    draw_reply(
        rig,
        bus,
        0,
        Answer::Repository(Repository {
            root: "/w".into(),
            head: Some("b".repeat(40)),
            ..Repository::default()
        }),
    );
    wait_for(rig, bus, 3);
    draw_reply(rig, bus, 1, Answer::History(History::default()));
    draw_reply(
        rig,
        bus,
        2,
        Answer::WorktreeSummary(WorktreeSummary {
            conflicted: 0,
            staged: 0,
            unstaged: count,
        }),
    );
    rig.click_label("Unstaged changes");
    wait_for(rig, bus, 4);
    rig.resize(1440.0, 950.0);
    assert_eq!(
        bus.git.lock().unwrap()[3].query.operation,
        Operation::WorktreeWithConflicts
    );
    draw_reply(rig, bus, 3, list);
    wait_for(rig, bus, 5);
    assert!(matches!(
        bus.git.lock().unwrap()[4].query.operation,
        Operation::WorktreePatch { .. }
    ));
    4
}

fn small_patch() -> Answer {
    worktree_patch("small.txt", "small")
}

/// One single-line patch answer for a worktree file.
fn worktree_patch(path: &str, line: &str) -> Answer {
    Answer::Patch(ev_protocol::git_review::Patch {
        diff: ev_protocol::DiffFacts {
            path: path.into(),
            hunks: vec![ev_protocol::Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 1,
                section: String::new(),
                lines: vec![format!("+{line}")],
            }],
            more: 0,
        },
        ..ev_protocol::git_review::Patch::default()
    })
}

/// One modified, unstaged row of a worktree catalogue.
fn modified(path: &str) -> ev_protocol::git_review::WorktreeFile {
    ev_protocol::git_review::WorktreeFile {
        group: ev_protocol::git_review::ChangeGroup::Unstaged,
        file: File {
            path: path.into(),
            status: FileStatus::Modified,
            added: 1,
            removed: 1,
            binary: false,
            unreadable_path: false,
            mode: None,
        },
    }
}

/// One untracked row of a worktree catalogue.
fn untracked(path: &str) -> ev_protocol::git_review::WorktreeFile {
    ev_protocol::git_review::WorktreeFile {
        group: ev_protocol::git_review::ChangeGroup::Untracked,
        file: File {
            path: path.into(),
            status: FileStatus::Added,
            added: 0,
            removed: 0,
            binary: false,
            unreadable_path: false,
            mode: None,
        },
    }
}

/// Whether the open worktree reader paints `needle` in its patch rows.
fn shows_patch(desk: &ev_desk::app::Desk, needle: &str) -> bool {
    let views = desk.views();
    let Body::Review(review) = &views.get(views.shown.unwrap()).unwrap().body else {
        panic!("expected the worktree reader");
    };
    review.patch_rows().any(|row| {
        row.chunk
            .into_iter()
            .flat_map(ev_draw::chunk::Chunk::texts)
            .any(|text| text.shaped.source() == Some(needle))
    })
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
    answer(
        &bus,
        2,
        Answer::WorktreeSummary(WorktreeSummary {
            conflicted: 0,
            staged: 0,
            unstaged: 0,
        }),
    );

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
        1,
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

#[test]
fn heads_files_wait_until_the_uncommitted_side_is_known() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi")]));
    open_history(&mut rig, &bus);
    // the counts of the uncommitted files are still out
    assert!(rig.center_of("The last commit").is_some());
    assert!(rig.center_of("Root commit").is_none(), "not HEAD yet");
    assert!(rig.center_of("Loading changed files…").is_some());
    draw_reply(&mut rig, &bus, 2, unstaged_summary(0));
    assert!(rig.center_of("Root commit").is_some(), "a clean tree");
}
