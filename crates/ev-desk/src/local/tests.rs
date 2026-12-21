use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{
    Appearance, Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script,
    TextEvent, Time, WindowId, WindowOptions, code,
};
use ev_ui::{Context, Driver, NullPresenter, surface::Pool};

use super::{Kind, Open, setup};
use crate::app::{Desk, Setup};
use crate::document::Phase;

struct Rig {
    script: Script<Driver<Desk, NullPresenter>>,
    window: WindowId,
}

impl Rig {
    fn new(open: &Open) -> Self {
        Self::with_setup(setup(open))
    }

    fn with_setup(mut setup: Setup) -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let size = (1000.0, 700.0);
        let mut script = Script::with_waker(|waker| {
            let context = Context {
                shaper: Arc::clone(&shaper),
                shapes: Arc::new(ShapeCache::new(1 << 20)),
                atlas: atlas.clone(),
                arena: arena.clone(),
                pool: Arc::new(Pool::inline(
                    Arc::clone(&shaper),
                    atlas.clone(),
                    arena.clone(),
                )),
                scale: 2.0,
                appearance: Appearance::Light,
                waker,
            };
            let images = ev_draw::image::ImageStore::new();
            setup.images = Some(images.clone());
            let desk = Desk::new(&context, setup);
            let theme = desk.theme();
            let renderer =
                NullRenderer::new(arena.clone(), heap, atlas.clone()).with_images(images);
            Driver::new(
                desk,
                NullPresenter(renderer),
                shaper,
                atlas,
                arena,
                WindowOptions {
                    size,
                    ..WindowOptions::default()
                },
                theme,
            )
        });
        let window = script.windows()[0];
        script.send(window, Event::Focus(true));
        script.send(window, Event::Resized { size, scale: 2.0 });
        Self { script, window }
    }

    fn desk(&self) -> &Desk {
        self.script.handler().app()
    }

    fn settle(&mut self, done: impl Fn(&Self) -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(Instant::now() < limit, "window did not settle");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn pump(&mut self) {
        for _ in 0..40 {
            self.script.wake_pending();
            if !self.script.frame(self.window) {
                break;
            }
        }
    }

    fn event(&mut self, event: Event) {
        self.script.send(self.window, event);
        self.pump();
    }

    fn key(&mut self, key: Key, hardware: u16, modifiers: Modifiers) {
        self.event(Event::Key(
            KeyEvent::new(KeyState::Down, key)
                .with_code(hardware)
                .with_modifiers(modifiers),
        ));
    }

    fn type_text(&mut self, text: &str) {
        self.event(Event::Text(
            TextEvent::Commit(text.to_owned()),
            Time::default(),
        ));
    }

    fn click(&mut self, label: &str) {
        let position = {
            let geometry = self.script.handler().geometry();
            let rect = geometry
                .iter()
                .find(|node| node.label() == label)
                .unwrap_or_else(|| panic!("no node labelled {label}"))
                .rect();
            (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
        };
        self.event(Event::Pointer(Pointer::new(PointerKind::Moved, position)));
        for kind in [PointerKind::Down, PointerKind::Up] {
            self.event(Event::Pointer(Pointer {
                kind,
                position,
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: Time::default(),
            }));
        }
    }

    fn has_label(&self, label: &str) -> bool {
        self.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label() == label)
    }

    fn file_ready(&self, name: &str) -> bool {
        self.desk()
            .file_tabs()
            .shown_tab()
            .is_some_and(|tab| tab.identity.path == name && *tab.host.phase() == Phase::Ready)
    }
}

fn target(path: &std::path::Path, kind: Kind) -> Open {
    Open {
        path: path
            .canonicalize()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap(),
        kind,
    }
}

#[test]
fn standalone_opens_with_keyboard_focus_and_saves_to_disk() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("notes.md");
    fs::write(&path, b"# Start\n").unwrap();
    let open = target(&path, Kind::File);
    let mut rig = Rig::new(&open);
    rig.settle(|rig| rig.file_ready("notes.md"));
    assert!(!rig.desk().sidebar_open);
    assert!(rig.desk().tabs.active().is_none());

    rig.type_text("Hello ");
    rig.key(Key::char('s'), code::S, Modifiers::META);
    rig.settle(|rig| {
        rig.desk()
            .file_tabs()
            .shown_tab()
            .is_some_and(|tab| !tab.dirty())
    });
    assert_eq!(fs::read(&path).unwrap(), b"Hello # Start\n");

    rig.key(Key::char('v'), code::V, Modifiers::META | Modifiers::SHIFT);
    rig.settle(|rig| {
        rig.desk()
            .views
            .shown
            .is_some_and(|id| rig.desk().views.companion(id).is_some())
    });
    rig.script
        .handler_mut()
        .app_mut()
        .open_local_file(&open.path);
    rig.event(Event::Focus(true));
    rig.settle(|rig| rig.file_ready("notes.md"));
    assert_eq!(rig.desk().file_tabs().len(), 1);

    rig.type_text("Draft ");
    fs::write(&path, b"Changed elsewhere\n").unwrap();
    rig.key(Key::char('s'), code::S, Modifiers::META);
    rig.settle(|rig| {
        rig.desk().file_tabs().shown_tab().is_some_and(|tab| {
            tab.host
                .editor()
                .files
                .notice
                .contains("The file changed on disk")
        })
    });
    let text = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .text();
    assert!(text.contains("Draft "));
    assert_eq!(fs::read(&path).unwrap(), b"Changed elsewhere\n");
}

#[test]
fn warm_handoff_keeps_dirty_tabs_and_routes_each_root_locally() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    fs::write(first.join("one.txt"), "one").unwrap();
    fs::write(second.join("two.txt"), "two").unwrap();
    let mut rig = Rig::new(&target(&first, Kind::Directory));
    let handoff = |rig: &mut Rig, open: Open| {
        let desk = rig.script.handler_mut().app_mut();
        desk.inbox.push(
            crate::wiring::Mail::Request(crate::instance::Request::Editor { target: open }),
            &desk.cx.waker,
        );
    };
    handoff(&mut rig, target(&first.join("one.txt"), Kind::File));
    rig.settle(|rig| rig.file_ready("one.txt"));
    rig.script.send(
        rig.window,
        Event::Text(TextEvent::Commit("draft ".into()), Time::default()),
    );
    handoff(&mut rig, target(&second.join("two.txt"), Kind::File));
    rig.settle(|rig| rig.file_ready("two.txt"));
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .text(),
        "two"
    );
    handoff(&mut rig, target(&first.join("one.txt"), Kind::File));
    rig.settle(|rig| rig.file_ready("one.txt"));
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .text(),
        "draft one"
    );
    assert_eq!(rig.desk().file_tabs().len(), 2);
    rig.key(Key::char('s'), code::S, Modifiers::META);
    rig.settle(|rig| !rig.desk().file_tabs().shown_tab().unwrap().dirty());
    assert_eq!(fs::read(first.join("one.txt")).unwrap(), b"draft one");
    assert_eq!(fs::read(second.join("two.txt")).unwrap(), b"two");
    rig.key(Key::char('p'), code::P, Modifiers::META);
    rig.type_text("one.txt");
    rig.settle(|rig| {
        rig.desk()
            .palette()
            .and_then(crate::palette::Palette::selected_target)
            == Some(crate::palette::Target::File("one.txt".into()))
    });
    rig.key(Key::Enter, code::RETURN, Modifiers::NONE);
    assert!(rig.file_ready("one.txt"));
    assert_eq!(rig.desk().file_tabs().len(), 2);
}

#[test]
fn cancelling_a_window_close_keeps_the_draft_until_an_explicit_choice() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("notes.txt");
    fs::write(&path, b"original\n").unwrap();
    let mut rig = Rig::new(&target(&path, Kind::File));
    rig.settle(|rig| rig.file_ready("notes.txt"));
    rig.type_text("draft ");

    rig.event(Event::CloseRequested);
    assert!(rig.has_label("Cancel"));
    rig.click("Cancel");
    let tab = rig.desk().file_tabs().shown_tab().unwrap();
    assert!(tab.dirty());
    assert_eq!(tab.host.editor().text(), "draft original\n");
    assert_eq!(fs::read(&path).unwrap(), b"original\n");

    rig.event(Event::CloseRequested);
    rig.click("Save");
    rig.settle(|rig| rig.desk().file_tabs().is_empty());
    assert!(rig.desk().local.as_ref().unwrap().close_ready);
    assert_eq!(fs::read(&path).unwrap(), b"draft original\n");
    rig.settle(|rig| rig.script.host().quit_called);
}

#[test]
fn closing_the_standalone_json_preview_can_cancel_then_save() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("records.jsonl");
    fs::write(&path, "[0]\n").unwrap();
    let mut rig = Rig::new(&target(&path, Kind::File));
    rig.settle(|rig| rig.file_ready("records.jsonl"));
    rig.type_text("[1]\n");
    rig.click("Preview");
    rig.settle(|rig| rig.has_label("Collapse array"));

    rig.event(Event::CloseRequested);
    rig.click("Cancel");
    assert_eq!(fs::read_to_string(&path).unwrap(), "[0]\n");
    rig.click("Preview");
    rig.event(Event::CloseRequested);
    rig.click("Save");
    rig.settle(|rig| rig.script.host().quit_called);
    assert_eq!(fs::read_to_string(&path).unwrap(), "[1]\n[0]\n");
}

#[test]
fn explorer_and_file_picker_open_the_same_workspace_tab() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/file with spaces.txt"), b"inside\n").unwrap();
    let mut rig = Rig::new(&target(root, Kind::Directory));
    rig.settle(|rig| rig.has_label("nested"));
    assert!(rig.desk().tabs.active().is_none());
    let toggle = ev_host::Command::Menu(crate::keys::Action::ToggleSidebar.menu_id());
    rig.script.command(toggle.clone());
    rig.pump();
    assert!(!rig.desk().sidebar_open);
    rig.script.command(toggle);
    rig.settle(|rig| rig.has_label("nested"));

    rig.click("nested");
    rig.settle(|rig| rig.has_label("file with spaces.txt"));
    rig.click("file with spaces.txt");
    rig.settle(|rig| rig.file_ready("nested/file with spaces.txt"));

    rig.key(Key::char('p'), code::P, Modifiers::META);
    let named = crate::palette::Target::File("nested/file with spaces.txt".to_owned());
    rig.type_text("file with spaces");
    rig.settle(|rig| {
        rig.desk()
            .palette()
            .and_then(crate::palette::Palette::selected_target)
            == Some(named.clone())
    });
    rig.key(Key::Enter, code::RETURN, Modifiers::NONE);
    assert!(rig.desk().palette().is_none());
    assert!(rig.file_ready("nested/file with spaces.txt"));
    assert_eq!(rig.desk().file_tabs().len(), 1);
}
