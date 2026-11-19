use ev_desk::views::Body;
use ev_host::{Key, Modifiers, code};

use crate::common::{Rig, journal};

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
