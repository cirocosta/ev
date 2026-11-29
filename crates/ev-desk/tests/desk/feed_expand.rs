//! Ready feed canvases share the document modal, without moving the reader.

use crate::common::{Rig, journal, preview_expand::pointer, rest::assert_rests};
use ev_desk::feed::hit::Hit;
use ev_draw::geom::Point;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, PointerKind};

const ANSWER: &str = "Before.\n\n```mermaid\nflowchart LR\nA-->B\n```\n\nAfter.";

fn body(rig: &mut Rig) -> Option<Point> {
    let feed = rig.desk().feed()?;
    let surface = feed.view().surface();
    surface.shown_rows().find_map(|row| {
        let header = row.chunk?.hit_rect(Hit::Source.id())?;
        Some(Point::new(
            row.rect.x + row.rect.w / 2.0,
            row.rect.y + header.y + 40.0,
        ))
    })
}

#[test]
fn ready_feed_canvas_opens_and_restores_focus_and_anchor() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    rig.settle("ready feed canvas", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.view().surface().shown_rows().any(|row| {
                row.chunk
                    .is_some_and(|chunk| chunk.hit_rect(Hit::Source.id()).is_some())
            })
        })
    });
    let field = rig.desk().feed().unwrap().composer.field_id.unwrap();
    let rect = rig.script.handler().geometry().rect(field).unwrap();
    rig.click(rect.x + 10.0, rect.y + 10.0);
    assert_eq!(focused(&mut rig), Some(field));
    let point = body(&mut rig).unwrap();
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.send(Event::Scroll(
        ev_host::Scroll::new((0.0, -900.0), ev_host::ScrollUnit::Pixels)
            .with_position((50.0, 300.0)),
    ));
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("must not reach composer".into()),
        ev_host::Time::default(),
    ));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "");
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_eq!(focused(&mut rig), Some(field));
    assert_rests(&mut rig, "dismissed feed diagram");
}

#[test]
fn busy_layout_cache_feed_expand_opens_without_changing_canvas_or_anchor() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    rig.resize(420.0, 700.0);
    rig.settle("ready feed canvas", ready);
    let feed = rig.desk().feed().unwrap();
    let anchor = feed.view().surface().anchor();
    let (point, canvas) = feed
        .view()
        .surface()
        .shown_rows()
        .find_map(|row| {
            let chunk = row.chunk?;
            let action = chunk.hit_rect(ev_ui::LINK | (16 << 32))?;
            let canvas = chunk.hit_rect(ev_ui::LINK | (14 << 32))?;
            assert!(action.y + action.h <= canvas.y);
            Some((
                Point::new(
                    row.rect.x + action.x + action.w / 2.0,
                    row.rect.y + action.y + action.h / 2.0,
                ),
                canvas,
            ))
        })
        .unwrap();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        pointer(&mut rig, PointerKind::Up, Button::Left, point);
        rig.pump();
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump(); // no second click or forced frame
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "one valid Expand click must open under cache contention"
    );
    assert!(!modal_images(&rig).is_empty(), "the original diagram draws");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    let feed = rig.desk().feed().unwrap();
    assert_eq!(feed.view().surface().anchor(), anchor);
    assert!(feed.view().surface().shown_rows().any(|row| {
        row.chunk
            .is_some_and(|chunk| chunk.hit_rect(ev_ui::LINK | (14 << 32)) == Some(canvas))
    }));
    assert_rests(&mut rig, "header expansion dismissal");
}

#[test]
fn inline_diagram_header_is_keyboard_accessible() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    rig.settle("ready feed canvas", ready);
    let button = |rig: &Rig, label| {
        rig.script
            .handler()
            .geometry()
            .iter()
            .find(|node| node.role() == ev_ui::Role::Button && node.label() == label)
            .unwrap_or_else(|| panic!("missing inline {label} button"))
            .id()
    };
    rig.desk().focus_feed();
    rig.nudge();
    let feed = focused(&mut rig).expect("feed has focus");
    let fit = button(&rig, "Fit");
    let source = button(&rig, "Source");
    let expand = button(&rig, "Expand");
    for _ in 0..100 {
        rig.key(Key::Tab, ev_host::Modifiers::NONE, 0);
        if focused(&mut rig) == Some(source) {
            break;
        }
    }
    assert_eq!(focused(&mut rig), Some(source));
    rig.key(Key::Tab, ev_host::Modifiers::SHIFT, 0);
    assert_eq!(focused(&mut rig), Some(fit));
    rig.key(Key::Tab, ev_host::Modifiers::NONE, 0);
    assert_eq!(focused(&mut rig), Some(source));
    rig.key(Key::Enter, ev_host::Modifiers::NONE, 0);
    rig.settle("source presented", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.view().surface().shown_rows().any(|row| {
                row.chunk.is_some_and(|chunk| {
                    chunk.hit_rect(Hit::Source.id()).is_some()
                        && chunk.hit_rect(ev_ui::LINK | (16 << 32)).is_none()
                })
            })
        })
    });
    assert_eq!(button(&rig, "Diagram"), source);
    assert_eq!(focused(&mut rig), Some(source));
    rig.key(Key::Space, ev_host::Modifiers::NONE, 0);
    rig.settle("diagram presented", ready);
    rig.key(Key::Tab, ev_host::Modifiers::NONE, 0);
    assert_eq!(focused(&mut rig), Some(expand));
    rig.key(Key::Space, ev_host::Modifiers::NONE, 0);
    assert!(rig.rect_of("Expanded diagram").is_some());
    rig.key(Key::Escape, ev_host::Modifiers::NONE, 0);
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_eq!(focused(&mut rig), Some(expand));

    // Tab onto Expand and Enter before a frame paints the new focus
    rig.key(Key::Tab, ev_host::Modifiers::SHIFT, 0);
    assert_eq!(focused(&mut rig), Some(source));
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Tab)));
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Enter)));
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "Enter on Expand opens it though no frame painted it focused"
    );
    rig.key(Key::Escape, ev_host::Modifiers::NONE, 0);
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_eq!(
        focused(&mut rig),
        Some(expand),
        "Escape returns to the opener"
    );

    for key in [Key::Enter, Key::Escape] {
        rig.send(Event::Key(KeyEvent::new(KeyState::Down, key)));
    }
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_none(),
        "Escape owns the next event even before a frame presents"
    );
    assert_eq!(focused(&mut rig), Some(expand));

    rig.key(Key::Enter, ev_host::Modifiers::NONE, 0);
    assert!(rig.rect_of("Expanded diagram").is_some());
    rig.send(Event::Resized {
        size: (410.0, 700.0),
        scale: 1.0,
    });
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_eq!(focused(&mut rig), Some(feed));
}

#[test]
fn inline_header_keys_stay_with_the_second_pane_and_skip_clipped_controls() {
    use ev_host::{Modifiers, Scroll, ScrollPhase, ScrollUnit};
    use ev_live::SessionKey;

    let text = journal(&[("draw it", ANSWER)]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("beta", &text)]);
    rig.resize(1400.0, 700.0);
    let root = rig.desk().active_key().unwrap().clone();
    let left = rig.desk().panes().command();
    rig.desk()
        .open_session_beside(left, &SessionKey::new("alpha", "beta"));
    let controls = |rig: &Rig, label| {
        rig.script
            .handler()
            .geometry()
            .iter()
            .filter(|node| {
                node.label() == label && node.role() == ev_ui::Role::Button && node.focusable()
            })
            .map(|node| (node.id(), node.rect()))
            .collect::<Vec<_>>()
    };
    for key in [SessionKey::new("alpha", "beta"), root] {
        rig.desk().open_session(&key);
        rig.settle("ready split diagram", ready);
    }
    let sources = controls(&rig, "Source");
    assert_eq!(sources.len(), 2);
    assert_ne!(sources[0].0, sources[1].0);
    let expands = controls(&rig, "Expand");
    assert_eq!(expands.len(), 2);

    let mut visited = Vec::new();
    for _ in 0..100 {
        rig.key(Key::Tab, Modifiers::NONE, 0);
        if let Some(id) = focused(&mut rig)
            && sources.iter().any(|(source, _)| *source == id)
            && !visited.contains(&id)
        {
            visited.push(id);
        }
        if visited.len() == 2 && focused(&mut rig) == Some(sources[1].0) {
            break;
        }
    }
    assert_eq!(visited.len(), 2);
    assert_eq!(focused(&mut rig), Some(sources[1].0));
    rig.key(Key::Enter, Modifiers::NONE, 0);
    rig.settle("second pane shows source", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.view().surface().shown_rows().any(|row| {
                row.chunk.is_some_and(|chunk| {
                    chunk.hit_rect(Hit::Source.id()).is_some()
                        && chunk.hit_rect(ev_ui::LINK | (16 << 32)).is_none()
                })
            })
        })
    });
    assert_eq!(controls(&rig, "Source"), sources[..1]);
    assert_eq!(controls(&rig, "Diagram")[0].0, sources[1].0);
    assert_eq!(controls(&rig, "Expand"), expands[..1]);
    rig.key(Key::Space, Modifiers::NONE, 0);
    rig.settle("second pane shows diagram", ready);
    rig.key(Key::Tab, Modifiers::NONE, 0);
    assert_eq!(focused(&mut rig), Some(expands[1].0));
    rig.key(Key::Space, Modifiers::NONE, 0);
    assert!(rig.rect_of("Expanded diagram").is_some());
    rig.key(Key::Escape, Modifiers::NONE, 0);
    assert_eq!(focused(&mut rig), Some(expands[1].0));

    rig.resize(690.0, 700.0);
    rig.send(Event::Scroll(
        Scroll::new((600.0, 0.0), ScrollUnit::Pixels)
            .with_position((500.0, 50.0))
            .with_phase(ScrollPhase::Began),
    ));
    rig.pump();
    assert!(
        !controls(&rig, "Expand")
            .iter()
            .any(|(id, _)| *id == expands[1].0)
    );
}

#[test]
fn dismissed_feed_horizontal_momentum_cannot_scroll_the_workbench() {
    use ev_host::{Scroll, ScrollPhase, ScrollUnit};
    use ev_live::SessionKey;
    use ev_ui::Id;

    let text = journal(&[("draw it", ANSWER)]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("beta", &text), ("gamma", &text)]);
    let owner = rig.desk().active_key().unwrap().clone();
    let pane = rig.desk().panes().command();
    for id in ["beta", "gamma"] {
        let origin = rig.desk().panes().command();
        rig.desk()
            .open_session_beside(origin, &SessionKey::new("alpha", id));
    }
    rig.desk().open_session(&owner);
    rig.resize(1000.0, 700.0);
    rig.settle("ready overflowing feed", ready);
    let node = Id::within(Id::new("pane").with(pane.serial()), Id::new("pane-root"));
    let pane_rect = |rig: &Rig| rig.script.handler().geometry().rect(node).unwrap();
    let before = pane_rect(&rig);
    let viewport = rig
        .script
        .handler()
        .geometry()
        .rect(Id::within(Id::new("workbench"), Id::new("viewport")))
        .unwrap();
    assert!(before.w * 3.0 > viewport.w, "three panes really overflow");
    assert!(
        rig.script
            .handler()
            .geometry()
            .rect(Id::within(Id::new("workbench"), Id::new("scrollbar")))
            .is_some()
    );
    let point = body(&mut rig).unwrap();
    let scroll = |phase| {
        Event::Scroll(
            Scroll::new((-60.0, 0.0), ScrollUnit::Pixels)
                .with_position((point.x, point.y))
                .with_phase(phase),
        )
    };
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    rig.send(scroll(ScrollPhase::Began));
    rig.pump();
    assert_eq!(pane_rect(&rig), before, "modal owns horizontal scrolling");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    for phase in [
        ScrollPhase::MomentumBegan,
        ScrollPhase::Momentum,
        ScrollPhase::MomentumEnded,
    ] {
        rig.send(scroll(phase));
        rig.pump();
        assert_eq!(
            pane_rect(&rig),
            before,
            "dismissed modal must own horizontal {phase:?} before workbench mutation"
        );
        assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
        assert_eq!(rig.desk().panes().command(), pane);
    }
    rig.send(scroll(ScrollPhase::Began));
    rig.pump();
    assert!(
        pane_rect(&rig).x < before.x,
        "a fresh horizontal gesture still scrolls the overflowing workbench"
    );
    assert_eq!(rig.desk().panes().command(), pane);
}

struct FocusProbe(ev_live::Slot<Option<ev_ui::Id>>);
impl ev_desk::meter::Script for FocusProbe {
    fn frame(
        &mut self,
        _: &mut ev_desk::app::Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&ev_desk::meter::FrameSample>,
    ) {
        self.0.publish(std::sync::Arc::new(ui.focused()));
    }
}

fn focused(rig: &mut Rig) -> Option<ev_ui::Id> {
    let slot = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(FocusProbe(slot.clone())));
    rig.send(Event::Visibility(true));
    rig.pump();
    *slot.load()
}

fn ready(desk: &mut ev_desk::app::Desk) -> bool {
    desk.feed().is_some_and(|feed| {
        feed.view().surface().shown_rows().any(|row| {
            row.chunk
                .is_some_and(|chunk| chunk.hit_rect(Hit::Source.id()).is_some())
        })
    })
}

#[allow(clippy::float_cmp)] // the modal clip starts at exactly 48 logical pixels
fn modal_images(rig: &Rig) -> Vec<ev_draw::image::ImageDraw> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| {
            if let ev_draw::render::Drawn::Image(image, slot, _) = draw {
                (slot.clip[0] == 0.0).then_some(image)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn cold_feed_open_keeps_ready_inline_pixels_while_overview_is_held() {
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[(
        "draw it",
        crate::common::preview_expand::COLD_SOURCE,
    )]));
    rig.wait("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    crate::common::preview_expand::cold_open(&mut rig, point);
}

#[test]
fn cold_feed_fallback_uses_painted_pan_at_right_edge() {
    use ev_host::{Scroll, ScrollUnit};

    let source = crate::common::preview_expand::wide_source();
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", &source)]));
    rig.wait("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    // a horizontal gesture pans the presented canvas to its right edge
    rig.send(Event::Scroll(
        Scroll::new((-100_000.0, 0.0), ScrollUnit::Pixels).with_position((point.x, point.y)),
    ));
    rig.pump();
    let row = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .find(|row| {
            row.chunk
                .is_some_and(|c| c.hit_rect(Hit::Source.id()).is_some())
        })
        .unwrap();
    assert!(crate::feed_pan::ready_wide(row.chunk.unwrap()));
    crate::common::preview_expand::cold_right_edge(&mut rig, point);
}

fn open_settled_modal() -> crate::common::timeline::TimelineRig {
    use std::time::Duration;
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", ANSWER)]));
    rig.wait("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    assert_rests(&mut rig, "fitted modal");
    assert_ne!(modal_images(&rig), [] as [ev_draw::image::ImageDraw; 0]);
    rig
}

#[test]
fn expanded_detail_completion_paints_without_input_then_rests() {
    use ev_host::Magnify;
    use std::time::Duration;

    let mut rig = open_settled_modal();
    let gate = rig.desk().refinement_gate();
    let entered = gate.entered();
    gate.hold(true);
    rig.send(Event::Magnify(Magnify::new(1.0, (300.0, 300.0))));
    let drawn = rig.pump();
    gate.wait_entered(entered);
    rig.pump();
    let at_rest = rig.pump() == 0;
    let overview = modal_images(&rig);
    gate.hold(false);
    assert!(drawn > 0 && !overview.is_empty() && at_rest);
    assert!(rig.images.wait_idle(Duration::from_secs(20)));

    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    assert!(
        modal_images(&rig)
            .iter()
            .any(|image| !overview.iter().any(|old| old.key == image.key)),
        "detail completed while the modal was open but did not paint"
    );
    assert_eq!(rig.pump(), 0, "completed modal should rest");
}

#[test]
fn idle_expanded_modal_paints_home_reset() {
    keyboard_fit(Key::Home);
}

fn keyboard_fit(key: Key) {
    use ev_host::Magnify;
    use std::time::Duration;

    let mut rig = open_settled_modal();
    let fitted = modal_images(&rig)[0].rect;
    rig.send(Event::Magnify(Magnify::new(1.0, (300.0, 300.0))));
    rig.pump();
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    assert_rests(&mut rig, "zoomed modal");
    assert!(modal_images(&rig)[0].rect.w > fitted.w);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, key)));
    rig.pump();
    assert_eq!(
        modal_images(&rig)[0].rect,
        fitted,
        "{key:?} must repaint Fit"
    );
    assert_eq!(rig.pump(), 0);
}

#[test]
fn feed_modal_pinch_pan_resize_and_fit_leave_the_reader_in_place() {
    use ev_host::{Magnify, Scroll, ScrollUnit};
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", ANSWER)]));
    rig.wait("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.wait("modal image jobs", |desk| desk.pictures_pending() == 0);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = modal_images(&rig);
    assert!(!before.is_empty(), "modal painted ready pixels");
    let stats = rig.images.stats();
    rig.send(Event::Magnify(Magnify::new(15.0, (300.0, 300.0))));
    rig.send(Event::Scroll(
        Scroll::new((-20.0, -20.0), ScrollUnit::Pixels).with_position((300.0, 300.0)),
    ));
    rig.pump();
    assert!(modal_images(&rig)[0].rect.w > before[0].rect.w);
    assert!(rig.images.stats().entries <= stats.entries + 128);
    rig.wait("visible refinement", |desk| desk.pictures_pending() == 0);
    assert!(rig.images.stats().loads > stats.loads);
    rig.send(Event::Visibility(true));
    rig.pump();
    assert!(
        modal_images(&rig)
            .iter()
            .any(|image| !before.iter().any(|old| old.key == image.key)),
        "sharper visible tiles overlay the overview"
    );
    rig.resize(640.0, 800.0);
    rig.pump();
    let panel = rig.rect_of("Expanded diagram").unwrap();
    assert!(panel.0 >= 0.0 && panel.0 + panel.2 <= 640.0);
    rig.click_label("Fit");
    rig.pump();
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_rests(&mut rig, "resized feed dismissal");
}

#[test]
fn retained_row_survives_new_output_but_replaced_payload_closes_without_release_leak() {
    use ev_desk::keys::Action;
    let initial = journal(&[("draw it", ANSWER)]);
    let mut rig = crate::common::timeline::TimelineRig::new(&initial);
    rig.wait("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    let seen = rig.desk().feed().unwrap().seen();
    rig.reset(&journal(&[("draw it", ANSWER), ("more", "New output.")]));
    rig.wait("new feed snapshot", |desk| {
        desk.feed().unwrap().seen() != seen
    });
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "stable row survives snapshot replacement"
    );
    let seen = rig.desk().feed().unwrap().seen();
    rig.reset(&journal(&[("draw it", &ANSWER.replace("A-->B", "A-->C"))]));
    rig.wait("row payload replaced", |desk| {
        desk.feed().unwrap().seen() != seen
    });
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    let sidebar = rig.desk().sidebar_open();
    rig.desk().run(Action::ToggleSidebar);
    assert_eq!(
        rig.desk().sidebar_open(),
        sidebar,
        "opening release remains fenced"
    );
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    rig.desk().run(Action::ToggleSidebar);
    assert_ne!(rig.desk().sidebar_open(), sidebar);
}

#[test]
fn busy_layout_cache_feed_replacement_does_not_revive_expansion() {
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", ANSWER)]));
    rig.wait("ready inline canvas", ready);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let point = body(&mut rig).unwrap();
    let seen = rig.desk().feed().unwrap().seen();
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        pointer(&mut rig, PointerKind::Up, Button::Left, point);
        rig.pump();
        rig.reset(&journal(&[(
            "draw it",
            "Before.\n\nReplacement.\n\nAfter.",
        )]));
        rig.wait("row replaced while cache held", |desk| {
            desk.feed().unwrap().seen() != seen
        });
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_rests(&mut rig, "replaced feed diagram");
}

#[test]
fn source_and_secondary_feed_presses_do_not_expand() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    rig.settle("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    for button in [Button::Right, Button::Other(2)] {
        pointer(&mut rig, PointerKind::Down, button, point);
        pointer(&mut rig, PointerKind::Up, button, point);
        rig.pump();
        assert!(rig.rect_of("Expanded diagram").is_none());
    }
    let header = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .find_map(|row| {
            let rect = row.chunk?.hit_rect(Hit::Source.id())?;
            Some(Point::new(
                row.rect.x + rect.x + rect.w / 2.0,
                row.rect.y + rect.y + rect.h / 2.0,
            ))
        })
        .unwrap();
    rig.click(header.x, header.y);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
}

#[test]
fn disappearing_feed_owner_keeps_release_capture_and_does_not_revive() {
    use ev_desk::keys::Action;
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    rig.settle("ready inline canvas", ready);
    let point = body(&mut rig).unwrap();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.pump();
    rig.desk().close_tab(0);
    rig.send(Event::Visibility(true));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    let sidebar = rig.desk().sidebar_open();
    rig.desk().run(Action::ToggleSidebar);
    assert_eq!(rig.desk().sidebar_open(), sidebar);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    rig.desk().run(Action::ToggleSidebar);
    assert_ne!(rig.desk().sidebar_open(), sidebar);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
}

#[test]
fn expanded_modal_arrows_pan_a_zoomed_picture_and_home_fits() {
    use ev_host::{Magnify, Modifiers};
    use std::time::Duration;

    // the keyboard alone opens the modal: Tab to Expand, then Enter
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", ANSWER)]));
    rig.wait("ready inline canvas", ready);
    let (x, y, w, h) = rig.rect_of("Expand").expect("Expand place");
    let expand = ev_draw::geom::Rect::new(x, y, w, h);
    let slot = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(FocusProbe(slot.clone())));
    let on_expand = |rig: &Rig, id: Option<ev_ui::Id>| {
        id.and_then(|id| rig.script.handler().geometry().rect(id)) == Some(expand)
    };
    for _ in 0..100 {
        rig.key(Key::Tab, Modifiers::NONE, 0);
        if on_expand(&rig, *slot.load()) {
            break;
        }
    }
    assert!(on_expand(&rig, *slot.load()));
    rig.key(Key::Enter, Modifiers::NONE, 0);
    assert!(rig.rect_of("Expanded diagram").is_some(), "Enter expands");
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    let first = |rig: &Rig| modal_images(rig)[0].rect;
    let fitted = first(&rig);

    // a fitted picture has no room to move
    rig.key(Key::Right, Modifiers::NONE, 0);
    assert_eq!(first(&rig), fitted, "fitted picture stays");

    // zoom about the picture's middle so it overflows on every side
    let middle = (fitted.x + fitted.w / 2.0, fitted.y + fitted.h / 2.0);
    rig.send(Event::Magnify(Magnify::new(31.0, middle)));
    rig.pump();
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    assert!(first(&rig).w > fitted.w);
    for (key, (dx, dy)) in [
        (Key::Right, (-240.0, 0.0)),
        (Key::Down, (0.0, -240.0)),
        (Key::Left, (240.0, 0.0)),
        (Key::Up, (0.0, 240.0)),
    ] {
        let before = first(&rig);
        rig.key(key, Modifiers::NONE, 0);
        let after = first(&rig);
        assert!(
            (after.x - before.x - dx).abs() < 0.01 && (after.y - before.y - dy).abs() < 0.01,
            "{key:?} pans the picture: {before:?} then {after:?}"
        );
    }
    assert_rests(&mut rig, "keyboard modal pan");
    rig.key(Key::Home, Modifiers::NONE, 0);
    assert_eq!(first(&rig), fitted, "Home fits");
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "arrows keep it open"
    );
}
