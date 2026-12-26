#[test]
fn quit_details_composition_only_must_refuse() {
    use ev_host::{Event, TextEvent, Time};
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    press(&mut rig, "Edit");
    const ORIGINAL: &str = "Ship the viewer";
    let input = |rig: &Rig| {
        let window = rig.script.window(rig.window).expect("the window");
        (
            window
                .text_input()
                .expect("focused goal editor")
                .text
                .clone(),
            window.marked_range(),
        )
    };
    assert_eq!(input(&rig), (ORIGINAL.to_owned(), None));
    rig.cmd('a', ev_host::code::A);
    // Compose exactly the selected original text: the characters did not
    // change, so only the active mark makes the clean editor block Quit.
    rig.send(Event::Text(
        TextEvent::Compose {
            text: ORIGINAL.into(),
            selection: (ORIGINAL.len(), ORIGINAL.len()),
            replacement: None,
        },
        Time::default(),
    ));
    rig.pump();
    let composing = (ORIGINAL.to_owned(), Some((0, ORIGINAL.len())));
    assert_eq!(input(&rig), composing);

    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("composition-only quit decision", |desk| {
        desk.quit_requested() || desk.notice() == Some(QUIT_DETAILS)
    });
    assert!(
        !rig.script.host().quit_called,
        "Quit lost the active Details composition"
    );
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&session()));
    assert!(labelled(&rig, "What should the session reach?"));
    assert_eq!(
        input(&rig),
        composing,
        "the original text and active mark remain focused"
    );

    rig.send(Event::Text(TextEvent::CancelCompose, Time::default()));
    rig.pump();
    assert_eq!(input(&rig), (ORIGINAL.to_owned(), None));
    cancel_details_then_quit(&mut rig, &bus);
}
