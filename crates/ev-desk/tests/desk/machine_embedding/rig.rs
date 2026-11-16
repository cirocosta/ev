//! bounded event-driven window over the actual panel and the ownership worker.

use std::time::Duration;

use ev_draw::{geom::Point, render::NullRenderer};
use ev_host::{
    Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script, Time,
    WindowId, WindowOptions,
};
use ev_live::{Hub, Wakes};
use ev_ui::{Driver, FlowAnchor, NullPresenter, Role, Theme};

use super::{
    app::{Anchor, MEMORY, Proof},
    source::{self, World},
    support::{Descriptor, Event as WorkerEvent, Harness},
};

pub struct Window {
    pub script: Box<Script<Driver<Proof, NullPresenter>>>,
    pub id: WindowId,
    pub harness: Harness,
    pub world: World,
    pub stream: tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>,
}
impl Window {
    pub async fn start(rows: u32, height: f32, scale: f32) -> Self {
        Self::configured(rows, height, scale, 800.0, 20.0).await
    }
    pub async fn start_memory() -> Self {
        Self::configured(10_000, 32.0, 2.0, 300.0, 0.0).await
    }
    pub async fn start_command() -> Self {
        Self::configured(10_000, 32.0, 2.0, 390.0, 0.0).await
    }
    async fn configured(rows: u32, height: f32, scale: f32, viewport: f32, memory_y: f32) -> Self {
        let (harness, page) = Harness::start().await;
        let resources = harness.resources();
        let world = World::new();
        let wake = harness.wake_handle();
        let notify = wake.clone();
        let hub = Hub::new(
            world.source.clone(),
            Wakes::new(move || notify.wake()),
            ev_live::Config::default(),
        );
        let mut descriptor = Descriptor::new(1);
        descriptor.rows = rows;
        descriptor.height = height.to_bits();
        descriptor.scale = scale.to_bits();
        let renderer = NullRenderer::new(
            resources.arena.clone(),
            resources.heap.clone(),
            resources.atlas.clone(),
        );
        let mut app = Proof::new(page, wake, resources.clone(), hub, descriptor);
        app.anchor = Anchor::Block(FlowAnchor {
            block: MEMORY,
            within: 0.0,
            viewport_y: memory_y,
        });
        let driver = Driver::new(
            app,
            NullPresenter(renderer),
            resources.shaper.clone(),
            resources.atlas,
            resources.arena,
            WindowOptions {
                size: (320.0, viewport),
                ..WindowOptions::default()
            },
            Theme::dark(&*resources.shaper),
        );
        let mut script = Box::new(Script::new(driver));
        let id = script.windows()[0];
        script.send(
            id,
            Event::Resized {
                size: (320.0, viewport),
                scale,
            },
        );
        let mut world = world;
        world.bind().await;
        let listing = world.listing().await;
        let slot = script.handler().app().panel.watch().unwrap().slot().clone();
        // the first panel listing stays held until the exact initial build.
        assert!(script.frame(id));
        listing.send(source::listing()).unwrap();
        let stream = world.stream().await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let generation = slot.generation();
                if slot.load().listed && slot.load().suggestions.len() == 1 {
                    break;
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("listing and proposal publication");
        let mut w = Self {
            script,
            id,
            harness,
            world,
            stream,
        };
        let serial = w.app().descriptor.serial;
        w.harness.result(serial).await;
        w.until(|a| {
            a.page
                .as_ref()
                .unwrap()
                .tag()
                .is_some_and(|t| t.serial == serial)
                && a.panel.snap().listed
        })
        .await;
        w
    }
    pub fn app(&self) -> &Proof {
        self.script.handler().app()
    }
    pub fn app_mut(&mut self) -> &mut Proof {
        self.script.handler_mut().app_mut()
    }
    pub fn frame(&mut self) -> bool {
        if !self.present_frame() {
            return false;
        }
        self.finish_frame();
        true
    }
    pub fn present_frame(&mut self) -> bool {
        let before = (self.app().builds, self.app().work_passes);
        if !self.script.frame(self.id) {
            return false;
        }
        assert_eq!(
            (self.app().builds, self.app().work_passes),
            (before.0 + 1, before.1 + 1),
            "one actual build and one logical work pass"
        );
        assert!(self.app().inline <= 2, "one combined prepare allowance");
        assert!(
            self.app().probes.0 < 32_768 && self.app().probes.1 < 8192,
            "bounded UI index/row reads {:?}",
            self.app().probes
        );
        true
    }
    pub fn finish_frame(&mut self) {
        let hit = self.app().placed.iter().all(|p| *p)
            && self.app().staged_point().is_some_and(|(field, p)| {
                self.script
                    .handler()
                    .geometry()
                    .hit(p)
                    .is_some_and(|n| n.id() == field)
                    && self.app().memory_clip.is_some_and(|r| r.contains(p))
            });
        let field = self
            .script
            .handler()
            .geometry()
            .iter()
            .find(|n| n.role() == Role::TextField)
            .map(|n| n.id());
        let caret = self
            .script
            .window(self.id)
            .unwrap()
            .text_input()
            .map(|t| Point::new(t.rect.x, t.rect.y + t.rect.height / 2.0));
        if let (Some(field), Some(point)) = (field, caret)
            && self.app().focus == Some(field)
            && self.app().memory_clip.is_some_and(|r| r.contains(point))
            && self
                .script
                .handler()
                .geometry()
                .hit(point)
                .is_some_and(|n| n.id() == field)
        {
            self.app_mut().remember_presented(field, point);
        } else {
            self.app_mut().presented = None;
        }
        self.app_mut().finish_intent(hit);
        self.app_mut().answer();
    }
    pub async fn until(&mut self, done: impl Fn(&Proof) -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                self.script.wake_pending();
                self.frame();
                assert!(
                    self.app().inline <= 2,
                    "combined inline allowance across both Surfaces"
                );
                if done(self.app()) {
                    break;
                }
                if self.script.window(self.id).unwrap().frame_requested() {
                    tokio::task::yield_now().await;
                    continue;
                }
                let wake = self.app().wake.clone();
                wake.dirty().await;
            }
        })
        .await
        .expect("embedding state barrier");
    }
    pub fn request(&mut self) {
        self.app().wake.wake();
        self.script.wake_pending();
    }
    pub fn memory(&mut self) {
        self.app_mut().anchor = Anchor::Block(FlowAnchor {
            block: MEMORY,
            within: 0.0,
            viewport_y: 20.0,
        });
        self.request();
        assert!(self.frame());
    }
    pub fn inventory(&mut self, inventory: usize, row: u64, within: f32, y: f32) {
        self.app_mut().anchor = Anchor::Row {
            inventory,
            row,
            within,
            y,
        };
        self.request();
        assert!(self.frame());
    }
    pub async fn until_inventory(&mut self, inventory: usize) {
        self.until(|a| a.placed[inventory]).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ready = self
                    .app_mut()
                    .page
                    .as_mut()
                    .unwrap()
                    .surface(inventory)
                    .unwrap()
                    .shown_rows()
                    .all(|r| r.chunk.is_some());
                if ready {
                    break;
                }
                let wake = self.app().wake.clone();
                wake.dirty().await;
                self.script.wake_pending();
                self.frame();
            }
        })
        .await
        .expect("shown inventory rows prepared");
    }
    pub fn inventory_text(&mut self, inventory: usize) -> Vec<String> {
        self.app_mut()
            .page
            .as_mut()
            .unwrap()
            .surface(inventory)
            .unwrap()
            .shown_rows()
            .filter_map(|r| r.chunk)
            .flat_map(ev_draw::chunk::Chunk::texts)
            .map(|t| {
                t.shaped
                    .glyphs()
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect()
            })
            .collect()
    }
    pub fn label(&self, text: &str) -> bool {
        self.script
            .handler()
            .geometry()
            .iter()
            .any(|n| n.label().contains(text))
    }
    pub fn click_label(&mut self, label: &str) {
        let rect = self
            .script
            .handler()
            .geometry()
            .iter()
            .find(|n| n.label() == label)
            .unwrap_or_else(|| panic!("missing label {label}"))
            .rect();
        let point = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
            self.script.send(
                self.id,
                Event::Pointer(Pointer {
                    kind,
                    position: point,
                    button: Some(Button::Left),
                    clicks: 1,
                    modifiers: Modifiers::NONE,
                    time: Time::default(),
                }),
            );
        }
        assert!(self.frame());
    }
    pub fn type_text(&mut self, text: &str) {
        self.script.send(
            self.id,
            Event::Text(ev_host::TextEvent::Commit(text.into()), Time::default()),
        );
        assert!(self.frame());
    }
    pub fn enter(&mut self) {
        self.queue_enter();
        assert!(self.frame());
    }
    pub fn queue_enter(&mut self) {
        self.script.send(
            self.id,
            Event::Key(KeyEvent {
                state: KeyState::Down,
                key: Key::Enter,
                code: ev_host::code::UNKNOWN,
                repeat: false,
                text: None,
                modifiers: Modifiers::NONE,
                time: Time::default(),
            }),
        );
    }
    pub fn pin_field(&mut self) {
        let p = self.app().presented.as_ref().expect("presented editor");
        let rect = self.script.handler().geometry().rect(p.field).unwrap();
        self.app_mut().anchor = Anchor::Field {
            id: p.field,
            within: p.point.y - rect.y,
            y: p.point.y,
        };
    }
    pub fn open_editor(&mut self, remember: bool) {
        self.memory();
        self.click_label(if remember {
            "Remember something"
        } else {
            "First fixed fact"
        });
        assert!(self.app().panel.edit.is_some());
        assert!(self.frame(), "Memory requested its changed shape");
        assert!(self.frame(), "commit resolves its requested focus");
        assert!(self.app().presented.is_some());
    }
    pub async fn candidate(&mut self, rows: u32, height: f32, extra: f32) -> Descriptor {
        let mut desc = self.app().descriptor;
        desc.serial += 1;
        desc.rows = rows;
        desc.height = height.to_bits();
        desc.measured_last_extra = extra.to_bits();
        self.app_mut().descriptor = desc;
        self.harness.submit(desc);
        self.harness.result(desc.serial).await;
        desc
    }
    pub fn reject_painted(&mut self, draft: &str, generation: u64) {
        assert_eq!(self.world.count(), 0);
        assert_eq!(
            self.app().sent,
            0,
            "no ticket or watch.act before validation"
        );
        let e = self.app().panel.edit.as_ref().unwrap();
        assert_eq!(
            (e.state.text(), e.generation, e.saving),
            (draft, generation, false)
        );
        let field = self
            .script
            .handler()
            .geometry()
            .iter()
            .find(|n| n.role() == Role::TextField)
            .unwrap()
            .id();
        assert_eq!(
            self.app().focus,
            Some(field),
            "clipping and movement retain the actual editor focus"
        );
        assert!(self.app().notice.is_some());
        assert!(self.script.wake_pending(), "rejection must wake its notice");
        assert!(self.frame());
        assert!(self.label("Save was not sent"));
    }
    pub fn scroll(&mut self, point: Point, delta: (f32, f32)) {
        self.script.send(
            self.id,
            Event::Scroll(
                ev_host::Scroll::new(delta, ev_host::ScrollUnit::Pixels)
                    .with_position((point.x, point.y)),
            ),
        );
        assert!(self.frame());
    }
    pub fn history(&mut self, redo: bool) {
        self.script.send(
            self.id,
            Event::Key(KeyEvent {
                state: KeyState::Down,
                key: Key::char('z'),
                code: ev_host::code::Z,
                repeat: false,
                text: None,
                modifiers: if redo {
                    Modifiers::META | Modifiers::SHIFT
                } else {
                    Modifiers::META
                },
                time: Time::default(),
            }),
        );
        assert!(self.frame());
    }
    pub async fn change_report_before_consumption(&mut self) {
        let slot = self.app().panel.watch().unwrap().slot().clone();
        let built = slot.load().built;
        self.stream
            .send(ev_protocol::Version {
                seq: 2,
                fact: source::fact("second", "Second changed fact"),
                change: "edit".into(),
                ..ev_protocol::Version::default()
            })
            .unwrap();
        let mut list = source::listing();
        list.seq = 2;
        list.facts[1].text = "Second changed fact".into();
        self.world.listing().await.send(list).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let generation = slot.generation();
                if slot.load().built > built {
                    break;
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("new report published, UI still untouched");
    }
    pub async fn answer_consumed(&mut self) {
        self.harness
            .trace
            .until(|_| self.app().answers.lock().unwrap().is_some())
            .await;
        assert!(self.script.wake_pending());
        assert!(self.frame());
        // answered is a post-frame model change and must wake its paint too.
        assert!(self.script.wake_pending());
        assert!(self.frame());
    }
    pub async fn close(mut self) {
        self.app_mut().panel.leave();
        drop(self.app_mut().page.take());
        self.harness.trace.event(WorkerEvent::IndicesDrained).await;
        // all row owners must drain before giving the owner's last Pool lease up.
        let trace = self.harness.trace.clone();
        trace.all_rows_drained().await;
        self.harness.finish().await;
        trace.assert_off_ui(std::thread::current().id());
    }
}

pub fn bump_epoch(atlas: &ev_draw::atlas::Atlas) {
    let before = atlas.epoch();
    for glyph in 0..2 {
        let _ = atlas.glyph(
            ev_draw::atlas::GlyphKey {
                font: ev_draw::text::FontId(u16::MAX - 1),
                glyph,
                size_q: 1,
                subpixel: 0,
            },
            &mut |bitmap| {
                bitmap.width = 512;
                bitmap.height = 512;
                bitmap.left = 0;
                bitmap.top = 0;
                bitmap.color = false;
                bitmap.data.resize(512 * 512, 255);
            },
        );
        if atlas.epoch() > before {
            return;
        }
    }
    panic!("bounded atlas epoch fixture did not advance");
}
