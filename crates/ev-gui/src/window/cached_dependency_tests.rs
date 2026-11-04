use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{
    self as ev_gui, AnyView, Context, Entity, IntoElement, Render, SharedString, StyleRefinement,
    TestAppContext, Window, canvas, div, prelude::*, px,
};

#[derive(Default)]
struct Probe {
    parent_renders: Cell<usize>,
    child_renders: Cell<usize>,
    painted: RefCell<String>,
    paints: Cell<usize>,
}

struct Child {
    text: SharedString,
    probe: Rc<Probe>,
}

impl Render for Child {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.probe
            .child_renders
            .set(self.probe.child_renders.get() + 1);
        let text = self.text.clone();
        let probe = self.probe.clone();
        canvas(
            move |_, window, _| {
                let run = window.text_style().to_run(text.len());
                window.text_system().shape_line(text, px(14.), &[run], None)
            },
            move |bounds, line, window, cx| {
                line.paint(bounds.origin, px(20.), window, cx).unwrap();
                *probe.painted.borrow_mut() = line.text.to_string();
                probe.paints.set(probe.paints.get() + 1);
            },
        )
        .size_full()
    }
}

struct Parent {
    child: Entity<Child>,
    probe: Rc<Probe>,
}

impl Render for Parent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.probe
            .parent_renders
            .set(self.probe.parent_renders.get() + 1);
        div().size_full().child(self.child.clone())
    }
}

struct Root {
    parent: Entity<Parent>,
    child: Entity<Child>,
    pre_read: bool,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pre_read) {
            self.child.read(cx);
        }
        div().size_full().child(
            AnyView::from(self.parent.clone())
                .cached(StyleRefinement::default().w(px(200.)).h(px(50.))),
        )
    }
}

fn cached_child_notification(cx: &mut TestAppContext, pre_read: bool) {
    let probe = Rc::new(Probe::default());
    let mut child = None;
    let (_, cx) = cx.add_window_view(|_, cx| {
        let entity = cx.new(|_| Child {
            text: "old".into(),
            probe: probe.clone(),
        });
        child = Some(entity.clone());
        Root {
            parent: cx.new(|_| Parent {
                child: entity.clone(),
                probe: probe.clone(),
            }),
            child: entity,
            pre_read,
        }
    });
    let child = child.unwrap();
    assert_eq!(&*probe.painted.borrow(), "old");
    let parent_renders = probe.parent_renders.get();
    let child_renders = probe.child_renders.get();
    let paints = probe.paints.get();
    // no entity reads here: the probe must not rescue window registration.
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear());
    }
    assert_eq!(probe.parent_renders.get(), parent_renders);
    assert_eq!(probe.child_renders.get(), child_renders);
    assert_eq!(probe.paints.get(), paints);
    let registered = cx.update(|_, cx| {
        cx.window_invalidators_by_entity
            .get(&child.entity_id())
            .is_some_and(|windows| !windows.is_empty())
    });
    child.update(cx, |child, cx| {
        child.text = "new".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(
        &*probe.painted.borrow(),
        "new",
        "child model advanced but retained paint did not; registered={registered}, parent renders={parent_renders}->{}, child renders={child_renders}->{}, paints={paints}->{}",
        probe.parent_renders.get(),
        probe.child_renders.get(),
        probe.paints.get()
    );
    assert!(
        registered,
        "child must retain a window invalidator after ordinary cache hits"
    );
    assert!(probe.parent_renders.get() > parent_renders);
    assert!(probe.child_renders.get() > child_renders);
}

#[ev_gui::test]
fn cached_dependency_without_pre_read_control(cx: &mut TestAppContext) {
    cached_child_notification(cx, false);
}

#[ev_gui::test]
fn cached_dependency_preserves_one_shot_pre_read(cx: &mut TestAppContext) {
    cached_child_notification(cx, true);
}
