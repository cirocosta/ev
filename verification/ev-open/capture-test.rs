#[test]
fn local_open_rendered_evidence() {
    use crate::document::Phase;
    use crate::local::{Kind, Open, setup};
    use ev_host::{
        Button, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, TextEvent, Time, code,
    };
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn target(path: &Path, kind: Kind) -> Open {
        Open {
            path: path
                .canonicalize()
                .unwrap()
                .into_os_string()
                .into_string()
                .unwrap(),
            kind,
            new_window: false,
        }
    }

    fn until(window: &mut Window, description: &str, ready: impl Fn(&Window) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            window.draw();
            if ready(window) {
                return;
            }
            assert!(Instant::now() < deadline, "{description}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn file_ready(window: &Window, path: &str) -> bool {
        window
            .script
            .handler()
            .app()
            .file_tabs()
            .shown_tab()
            .is_some_and(|tab| tab.identity.path == path && *tab.host.phase() == Phase::Ready)
    }

    fn has_label(window: &Window, label: &str) -> bool {
        window
            .script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label() == label)
    }

    fn key(window: &mut Window, key: Key, hardware: u16, modifiers: Modifiers) {
        let make = |state| {
            KeyEvent::new(state, key)
                .with_code(hardware)
                .with_modifiers(modifiers)
        };
        window.send(Event::Key(make(KeyState::Down)));
        window.send(Event::Key(make(KeyState::Up)));
        window.draw();
    }

    fn type_text(window: &mut Window, text: &str) {
        window.send(Event::Text(TextEvent::Commit(text.into()), Time::default()));
        window.draw();
    }

    fn click(window: &mut Window, label: &str) {
        let position = {
            let geometry = window.script.handler().geometry();
            let rect = geometry
                .iter()
                .find(|node| node.label() == label)
                .unwrap()
                .rect();
            (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
        };
        window.send(Event::Pointer(Pointer::new(PointerKind::Moved, position)));
        window.draw();
        for kind in [PointerKind::Down, PointerKind::Up] {
            window.send(Event::Pointer(Pointer {
                kind,
                position,
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: Time::default(),
            }));
            window.draw();
        }
    }

    let captures = PathBuf::from(std::env::var_os("EV_LOCAL_CAPTURE").expect("capture directory"));
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("local-workspace");
    let markdown = root.join("foo.md");
    let nested = root.join("nested/file with spaces.txt");
    let original = b"# Fixture notes\n\nLocal Markdown edits use the file on disk.\n\n- Check the text\n- Open Markdown preview\n";
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(&markdown, original).unwrap();
    std::fs::write(&nested, b"Nested fixture.\n").unwrap();

    let mut standalone = Window::new(setup(&target(&markdown, Kind::File)), 1050, 630, false);
    standalone.send(Event::Focus(true));
    until(&mut standalone, "file is ready for typing", |window| {
        file_ready(window, "foo.md")
    });
    standalone.save(&captures, "01-standalone");
    type_text(&mut standalone, "Saved from Desk.\n\n");
    key(&mut standalone, Key::char('s'), code::S, Modifiers::META);
    let saved = [b"Saved from Desk.\n\n".as_slice(), original].concat();
    until(&mut standalone, "save reached the filesystem", |_| {
        std::fs::read(&markdown).unwrap() == saved
    });
    drop(standalone);

    let mut workspace = Window::new(setup(&target(&root, Kind::Directory)), 1050, 630, false);
    workspace.send(Event::Focus(true));
    until(&mut workspace, "directory explorer is visible", |window| {
        has_label(window, "nested")
    });
    click(&mut workspace, "nested");
    until(&mut workspace, "nested file is visible", |window| {
        has_label(window, "file with spaces.txt")
    });
    click(&mut workspace, "file with spaces.txt");
    until(&mut workspace, "nested file opened", |window| {
        file_ready(window, "nested/file with spaces.txt")
    });
    workspace.save(&captures, "02-workspace");
    key(&mut workspace, Key::char('p'), code::P, Modifiers::META);
    type_text(&mut workspace, "file with spaces");
    let selected = crate::palette::Target::File("nested/file with spaces.txt".into());
    until(
        &mut workspace,
        "file picker matches nested file",
        |window| {
            window
                .script
                .handler()
                .app()
                .palette()
                .and_then(crate::palette::Palette::selected_target)
                == Some(selected.clone())
        },
    );
    workspace.save(&captures, "03-file-picker");
    key(&mut workspace, Key::Enter, code::RETURN, Modifiers::NONE);
    assert_eq!(workspace.script.handler().app().file_tabs().len(), 1);

    workspace
        .desk()
        .open_local_file(target(&markdown, Kind::File).path.as_str());
    until(&mut workspace, "workspace Markdown tab opened", |window| {
        file_ready(window, "foo.md")
    });
    key(
        &mut workspace,
        Key::char('v'),
        code::V,
        Modifiers::META | Modifiers::SHIFT,
    );
    until(&mut workspace, "Markdown preview appeared", |window| {
        window
            .script
            .handler()
            .app()
            .shown_preview()
            .is_some_and(|preview| {
                preview.shown().is_some()
                    && !preview.asking()
                    && preview.failed().is_none()
                    && preview.drawn()
            })
    });
    workspace.save(&captures, "04-markdown-preview");

    workspace
        .desk()
        .open_local_file(target(&nested, Kind::File).path.as_str());
    until(&mut workspace, "nested editor regained focus", |window| {
        file_ready(window, "nested/file with spaces.txt")
    });
    type_text(&mut workspace, "Unsaved draft. ");
    workspace.send(Event::CloseRequested);
    until(&mut workspace, "dirty-close question", |window| {
        has_label(window, "Cancel")
    });
    workspace.save(&captures, "05-dirty-close");
    click(&mut workspace, "Cancel");
    assert!(
        workspace
            .script
            .handler()
            .app()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .dirty()
    );
    assert_eq!(std::fs::read(&nested).unwrap(), b"Nested fixture.\n");
    assert_eq!(std::fs::read(&markdown).unwrap(), saved);
    eprintln!(
        "Cmd-S saved {} exact bytes; Cancel kept the draft and the original nested file.",
        saved.len()
    );

    let external = b"Changed outside Desk.\n";
    std::fs::write(&nested, external).unwrap();
    key(&mut workspace, Key::char('s'), code::S, Modifiers::META);
    until(&mut workspace, "external edit is detected", |window| {
        window
            .script
            .handler()
            .app()
            .file_tabs()
            .shown_tab()
            .is_some_and(|tab| {
                tab.host
                    .editor()
                    .files
                    .notice
                    .contains("The file changed on disk")
            })
    });
    workspace.save(&captures, "06-save-conflict");
    let tab = workspace
        .script
        .handler()
        .app()
        .file_tabs()
        .shown_tab()
        .unwrap();
    assert_eq!(tab.host.editor().text(), "Unsaved draft. Nested fixture.\n");
    assert_eq!(std::fs::read(&nested).unwrap(), external);
    eprintln!("External change kept both the in-memory draft and the exact on-disk bytes.");
}
