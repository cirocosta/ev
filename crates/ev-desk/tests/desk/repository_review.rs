use ev_desk::views::Body;
use ev_host::{Key, Modifiers, code};
use ev_protocol::git_review::{
    Answer, Checkouts, File, FileStatus, Operation, Reference, Repository,
};

use crate::common::{Bus, Rig, journal};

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
