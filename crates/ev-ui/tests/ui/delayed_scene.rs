//! Causal scene tests: submission, physical display, and input delivery are independent.
use std::sync::Arc;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::render::RenderStats;
use ev_draw::text::FixedShaper;
use ev_host::{Event, FrameTime, PointerKind, Script, Time, Window, WindowOptions};
use ev_ui::{App, Driver, EventCx, Id, Presenter, Role, Sizing, Style, Theme, Ui};

const A: Id = Id::new("a");
const B: Id = Id::new("b");

#[derive(Default)]
struct View {
    show_b: bool,
    background_height: f32,
    intercept: bool,
    early: Vec<Id>,
    early_releases: Vec<Id>,
    mock_modal: bool,
    modal_open: bool,
    release_pending: bool,
    reader_scrolls: u32,
    clicked: Vec<Id>,
}

impl App for View {
    fn build(&mut self, ui: &mut Ui) {
        let id = if self.show_b { B } else { A };
        let style = Style::row().size(Sizing::Fixed(100.0), Sizing::Fixed(40.0));
        if ui
            .clickable(id, Role::Button, "target", &style, |_, _| {})
            .clicked()
        {
            self.clicked.push(id);
        }
        // Change a different part of the scene without moving the button.
        ui.spacer(Sizing::Fixed(5.0), Sizing::Fixed(self.background_height));
    }

    fn pre_input(&mut self, cx: &mut EventCx, target: Option<Id>, e: &Event) {
        if self.mock_modal {
            match e {
                Event::Pointer(p) if p.kind == PointerKind::Down && target == Some(A) => {
                    self.modal_open = true;
                    self.release_pending = true;
                    cx.handled();
                    return;
                }
                Event::Pointer(p) if p.kind == PointerKind::Up && self.release_pending => {
                    self.release_pending = false;
                    cx.handled();
                    return;
                }
                Event::Key(k) if k.key == ev_host::Key::Escape => {
                    self.modal_open = false;
                    cx.handled();
                    return;
                }
                Event::Scroll(_) if self.release_pending || self.modal_open => {
                    cx.handled();
                    return;
                }
                _ => {}
            }
        }
        if self.intercept
            && let Event::Pointer(p) = e
            && let Some(id) = target
        {
            match p.kind {
                PointerKind::Down => {
                    self.early.push(id);
                    cx.handled();
                }
                PointerKind::Up => self.early_releases.push(id),
                _ => {}
            }
        }
    }

    fn pointer_gesture_canceled(&mut self, _: &mut EventCx) {
        self.release_pending = false;
    }

    fn event(&mut self, _: &mut EventCx, _: Option<Id>, event: &Event) {
        if matches!(event, Event::Scroll(_)) {
            self.reader_scrolls += 1;
        }
    }
}

#[derive(Default)]
struct Delayed {
    submitted: u64,
    displayed: Vec<(Time, u64)>,
    skip_next: bool,
}

impl Presenter for Delayed {
    fn present(
        &mut self,
        _frame: &Frame,
        _palette: &Palette,
        _window: &mut dyn Window,
        _time: &FrameTime,
    ) -> RenderStats {
        if std::mem::take(&mut self.skip_next) {
            return RenderStats {
                skipped: true,
                ..RenderStats::default()
            };
        }
        self.submitted += 1;
        RenderStats::default()
    }

    fn serial(&self) -> u64 {
        self.submitted
    }

    fn presented_at(&self, serial: u64) -> Option<Time> {
        self.displayed
            .iter()
            .find_map(|&(at, s)| (s == serial).then_some(at))
    }

    fn has_pointer_scene(&self) -> bool {
        true
    }

    fn pointer_scene_at(&self, when: Time) -> Option<u64> {
        self.displayed
            .iter()
            .rev()
            .find_map(|&(at, s)| (at <= when).then_some(s))
    }
}

struct Rig {
    script: Script<Driver<View, Delayed>>,
    window: ev_host::WindowId,
    point: (f32, f32),
}

impl Rig {
    fn new(intercept: bool) -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap, 1 << 14);
        let atlas = Atlas::default();
        let shaper = Arc::new(FixedShaper);
        let theme = Theme::dark(&*shaper);
        let mut script = Script::new(Driver::new(
            View {
                intercept,
                ..View::default()
            },
            Delayed::default(),
            shaper,
            atlas,
            arena,
            WindowOptions::default(),
            theme,
        ));
        let window = script.windows()[0];
        assert!(script.frame_now(window));
        let rect = script.handler().geometry().get(A).unwrap().rect();
        let mut rig = Self {
            script,
            window,
            point: (rect.x + 15.0, rect.y + 12.0),
        };
        rig.display(10);
        rig
    }

    fn display(&mut self, at: u64) {
        let presenter = self.script.handler_mut().presenter_mut();
        presenter
            .displayed
            .push((Time::from_nanos(at), presenter.submitted));
    }

    fn rebuild(&mut self, show_b: bool) {
        let app = self.script.handler_mut().app_mut();
        app.show_b = show_b;
        app.background_height = if app.background_height == 10.0 {
            20.0
        } else {
            10.0
        };
        self.script.send(self.window, Event::Visibility(true));
        assert!(self.script.frame_now(self.window));
    }

    fn pointer(&mut self, kind: PointerKind, at: u64) {
        let p = ev_host::Pointer::new(kind, self.point)
            .with_button(ev_host::Button::Left)
            .with_clicks(1)
            .with_time(Time::from_nanos(at));
        self.script.send(self.window, Event::Pointer(p));
    }

    fn click(&mut self, at: u64) {
        self.pointer(PointerKind::Down, at);
        self.pointer(PointerKind::Up, at + 1);
    }

    fn finish(&mut self) -> (&[Id], &[Id]) {
        let show_b = self.script.handler().app().show_b;
        self.rebuild(show_b);
        let app = self.script.handler().app();
        (&app.early, &app.clicked)
    }
}

#[test]
fn both_routes_reject_replacement_b_when_the_event_occurred_on_a() {
    for intercept in [false, true] {
        let mut rig = Rig::new(intercept);
        rig.rebuild(true);
        rig.click(15);
        assert_eq!(rig.finish(), (&[][..], &[][..]));
    }
}

#[test]
fn both_routes_keep_a_stable_button_when_an_unrelated_frame_is_queued() {
    for intercept in [false, true] {
        let mut rig = Rig::new(intercept);
        rig.rebuild(false);
        rig.click(15);
        assert_eq!(
            rig.finish(),
            if intercept {
                (&[A][..], &[][..])
            } else {
                (&[][..], &[A][..])
            },
        );
    }
}

#[test]
fn release_cannot_retarget_a_pressed_control_after_b_becomes_visible() {
    for intercept in [false, true] {
        let mut rig = Rig::new(intercept);
        rig.pointer(PointerKind::Down, 12);
        rig.rebuild(true);
        rig.display(20);
        rig.pointer(PointerKind::Up, 21);
        assert_eq!(
            rig.finish(),
            (if intercept { &[A][..] } else { &[][..] }, &[][..])
        );
        assert!(rig.script.handler().app().early_releases.is_empty());
    }
}

#[test]
fn late_delivery_does_not_choose_the_scene_visible_at_dequeue() {
    let mut rig = Rig::new(false);
    rig.rebuild(true);
    rig.display(20);
    rig.click(15); // delivered after B, stamped while A was visible
    rig.click(21); // genuine B click is not discarded
    assert_eq!(rig.finish(), (&[][..], &[B][..]));
}

#[test]
fn discard_and_resize_do_not_relabel_a_frame_or_keep_a_press() {
    let mut rig = Rig::new(false);
    rig.script.handler_mut().presenter_mut().skip_next = true;
    rig.rebuild(true); // new table, but no new frame serial
    rig.click(15);
    assert_eq!(rig.finish(), (&[][..], &[][..]));
    rig.display(20);
    rig.pointer(PointerKind::Down, 21);
    assert!(rig.script.resize(rig.window, (500.0, 400.0), 1.0));
    rig.display(23);
    rig.pointer(PointerKind::Up, 24);
    assert_eq!(rig.finish(), (&[][..], &[][..]));
}

#[test]
fn press_on_a_survives_unrelated_redraw_and_feedback() {
    for intercept in [false, true] {
        let mut rig = Rig::new(intercept);
        rig.pointer(PointerKind::Down, 12);
        rig.rebuild(false);
        rig.display(20);
        rig.pointer(PointerKind::Up, 21);
        assert_eq!(
            rig.finish(),
            if intercept {
                (&[A][..], &[][..])
            } else {
                (&[][..], &[A][..])
            },
        );
        if intercept {
            assert_eq!(rig.script.handler().app().early_releases, [A]);
        }
    }
}

#[test]
fn no_stamp_or_expired_scene_cannot_start_a_press() {
    let mut rig = Rig::new(false);
    rig.click(0);
    for _ in 0..6 {
        rig.rebuild(false);
    }
    rig.click(15); // original A scene ran out of history before delivery
    assert_eq!(rig.finish(), (&[][..], &[][..]));
}

#[test]
fn canceled_release_does_not_keep_a_closed_modal_capturing_reader_scroll() {
    let mut rig = Rig::new(false);
    rig.script.handler_mut().app_mut().mock_modal = true;
    rig.pointer(PointerKind::Down, 12);
    assert!(rig.script.handler().app().release_pending);
    rig.rebuild(true);
    rig.display(20);
    rig.pointer(PointerKind::Up, 21);
    rig.script.send(
        rig.window,
        Event::Key(ev_host::KeyEvent::new(
            ev_host::KeyState::Down,
            ev_host::Key::Escape,
        )),
    );
    rig.rebuild(false); // close transition committed; ordinary input can resume.
    rig.script.send(
        rig.window,
        Event::Scroll(
            ev_host::Scroll::new((0.0, 40.0), ev_host::ScrollUnit::Pixels).with_position(rig.point),
        ),
    );
    assert_eq!(rig.finish().1, &[]);
    let app = rig.script.handler().app();
    assert!(!app.modal_open);
    assert_eq!(
        app.reader_scrolls, 1,
        "closed modal must not swallow the next reader scroll"
    );
}
