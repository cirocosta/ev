//! Ownership handoff ends presses and consumes input beyond the declaration
//! scope, including fields whose independent drag state is declared later.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::common::events::{
    at, compose, key_char, key_down, pointer_down, pointer_move, pointer_up, text_commit,
};
use crate::common::field::{FIELD, single_style};
use crate::common::pre_input::Rig;
use ev_host::{Event, Key, Modifiers, Time};
use ev_ui::{Id, Response, Role, Sizing, Style, TextFieldResponse, TextFieldState, Ui};

const BUTTON: Id = Id::new("button");

fn button(ui: &mut Ui) -> Response {
    ui.clickable(
        BUTTON,
        Role::Button,
        "button",
        &Style::row().size(Sizing::Fixed(100.0), Sizing::Fixed(40.0)),
        |_, _| {},
    )
}

#[test]
fn handled_release_cancels_the_old_press_after_suppression_ends() {
    let owner = Rc::new(Cell::new(false));
    let capture = Rc::clone(&owner);
    let suppress = Rc::clone(&owner);
    let seen = Rc::new(Cell::new(None));
    let record = Rc::clone(&seen);
    let mut rig = Rig::new(
        move |ui| {
            if suppress.get() {
                ui.without_input(|ui| record.set(Some(button(ui))));
            } else {
                record.set(Some(button(ui)));
            }
        },
        Box::new(move |cx, _, _| {
            if capture.get() {
                cx.handled();
            }
        }),
    );
    rig.send(pointer_down(20.0, 20.0));
    rig.settle();
    assert!(seen.get().expect("response").pressed());
    owner.set(true);
    rig.send(at(pointer_up(20.0, 20.0), 500));
    rig.send(Event::Visibility(true));
    assert!(rig.frame());
    owner.set(false);
    rig.send(Event::Visibility(true));
    rig.settle();
    let response = seen.get().expect("response");
    assert!(
        !response.pressed(),
        "the physical button has already come up"
    );
    assert!(!response.clicked() && response.drag().is_none());
    rig.send(pointer_move(70.0, 20.0));
    rig.send(Event::Visibility(true));
    rig.settle();
    assert!(seen.get().expect("response").drag().is_none());
}

struct Field {
    rig: Rig,
    owner: Rc<Cell<bool>>,
    suppress: Rc<Cell<bool>>,
    declare_state: Rc<Cell<bool>>,
    state: Rc<RefCell<TextFieldState>>,
    seen: Rc<Cell<Option<TextFieldResponse>>>,
}

impl Field {
    fn new() -> Self {
        let owner = Rc::new(Cell::new(false));
        let capture = Rc::clone(&owner);
        let suppress = Rc::new(Cell::new(false));
        let scope = Rc::clone(&suppress);
        let declare_state = Rc::new(Cell::new(true));
        let declare = Rc::clone(&declare_state);
        let state = Rc::new(RefCell::new(TextFieldState::new()));
        state.borrow_mut().set_text("abcdefghijklmnopqrstuvwxyz");
        let field = Rc::clone(&state);
        let seen = Rc::new(Cell::new(None));
        let record = Rc::clone(&seen);
        let rig = Rig::new(
            move |ui| {
                if scope.get() {
                    ui.without_input(|_| {});
                }
                if declare.get() {
                    record.set(Some(ui.text_field(
                        FIELD,
                        &mut field.borrow_mut(),
                        "",
                        &single_style(),
                    )));
                } else {
                    // retain the focus owner while the independent state is absent.
                    ui.reserve(FIELD, Role::TextField, Sizing::GROW, Sizing::Fixed(22.0));
                }
                ui.focus(FIELD);
            },
            Box::new(move |cx, _, _| {
                if capture.get() {
                    cx.handled();
                }
            }),
        );
        Self {
            rig,
            owner,
            suppress,
            declare_state,
            state,
            seen,
        }
    }

    fn start_drag(&mut self) {
        self.rig.send(pointer_down(10.0, 10.0));
        self.rig.send(pointer_move(34.0, 10.0));
        self.rig.settle();
        assert_eq!(
            self.state.borrow().selection(),
            (1, 5),
            "ordinary consumed pointer routing survives"
        );
    }

    fn assert_no_drag_after_release(&mut self) {
        let selection = self.state.borrow().selection();
        let scroll = self.state.borrow().scroll_offset();
        self.rig.send(pointer_move(100.0, 10.0));
        self.rig.send(Event::Visibility(true));
        assert!(self.rig.frame());
        assert_eq!(
            self.state.borrow().selection(),
            selection,
            "a move without a physical press cannot extend selection"
        );
        self.rig.send(pointer_move(500.0, 10.0));
        self.rig.send(Event::Visibility(true));
        assert!(self.rig.frame());
        assert_eq!(self.state.borrow().selection(), selection);
        assert_eq!(self.state.borrow().scroll_offset(), scroll);
        assert!(
            !self.rig.wants_frame(),
            "the canceled drag cannot keep edge-scrolling"
        );
    }
}

#[test]
fn an_empty_scope_owns_pointer_and_escape_before_a_later_field() {
    let mut field = Field::new();
    let selection = field.state.borrow().selection();
    field.rig.send(pointer_down(10.0, 10.0));
    field.rig.send(pointer_move(70.0, 10.0));
    field.rig.send(key_down(Key::Escape));
    field.suppress.set(true);
    field.rig.settle();
    assert_eq!(
        field.state.borrow().selection(),
        selection,
        "scope-owned pointer cannot reach a later field"
    );
    assert!(
        !field.seen.get().expect("field").escaped,
        "scope-owned Escape cannot escape through a later field"
    );
    assert!(field.rig.app().events.is_empty());
}

#[test]
fn an_empty_scope_owns_escape_before_a_later_field() {
    let mut field = Field::new();
    field.rig.send(key_down(Key::Escape));
    field.suppress.set(true);
    field.rig.settle();
    assert!(!field.seen.get().expect("field").escaped);
}

#[test]
fn handled_release_ends_an_active_field_drag_across_suppression() {
    let mut field = Field::new();
    field.start_drag();
    field.owner.set(true);
    field.suppress.set(true);
    field.rig.send(pointer_up(34.0, 10.0));
    field.rig.send(Event::Visibility(true));
    field.rig.settle();
    field.owner.set(false);
    field.suppress.set(false);
    field.assert_no_drag_after_release();
}

#[test]
fn handled_release_ends_a_field_drag_even_if_ownership_ends_before_build() {
    let mut field = Field::new();
    field.start_drag();
    field.owner.set(true);
    field.rig.send(pointer_up(34.0, 10.0));
    // an owner can open and dismiss in one input batch, without a focus change
    // or any suppressed declaration between Down and this ordinary Move.
    field.owner.set(false);
    field.assert_no_drag_after_release();
}

#[test]
fn a_later_declared_field_observes_the_ownership_cancellation() {
    let mut field = Field::new();
    field.start_drag();
    field.owner.set(true);
    field.declare_state.set(false);
    field.rig.send(pointer_up(34.0, 10.0));
    field.rig.send(Event::Visibility(true));
    field.rig.settle();
    field.owner.set(false);
    field.declare_state.set(true);
    field.assert_no_drag_after_release();
}

#[test]
fn ordinary_consumed_pointer_events_still_finish_a_field_drag() {
    let mut field = Field::new();
    field.start_drag();
    field.rig.send(pointer_up(52.0, 10.0));
    field.rig.settle();
    assert_eq!(field.state.borrow().selection(), (1, 8));
    field.assert_no_drag_after_release();
}

#[test]
fn only_handled_input_that_requests_a_visible_frame_records_latency() {
    let visible = Rc::new(Cell::new(false));
    let request = Rc::clone(&visible);
    let mut rig = Rig::new(
        |_| {},
        Box::new(move |cx, _, _| {
            cx.handled();
            if request.get() {
                cx.request_frame();
            }
        }),
    );
    rig.send(at(pointer_down(20.0, 20.0), 100));
    assert!(!rig.wants_frame());
    rig.send(Event::Visibility(true));
    assert!(rig.frame());
    assert_eq!(
        rig.script.handler().stats().oldest_input,
        None,
        "invisible owned input cannot pollute a later frame"
    );
    visible.set(true);
    rig.send(at(pointer_up(20.0, 20.0), 500));
    assert!(rig.wants_frame());
    assert!(rig.frame());
    assert_eq!(
        rig.script.handler().stats().oldest_input,
        Some(Time::from_nanos(500))
    );
}

#[test]
fn a_scope_cancels_a_hidden_field_even_after_global_release() {
    let mut field = Field::new();
    field.start_drag();
    // the driver already released its press; the field has not built to see Up.
    field.rig.send(pointer_up(34.0, 10.0));
    field.declare_state.set(false);
    field.suppress.set(true);
    field.rig.settle();
    // the scope owned that queued Up, and the field state was absent throughout.
    field.suppress.set(false);
    field.declare_state.set(true);
    field.assert_no_drag_after_release();
}

#[test]
fn takeover_cancellation_requests_a_frame_and_records_the_release_time() {
    let owner = Rc::new(Cell::new(false));
    let capture = Rc::clone(&owner);
    let mut rig = Rig::new(
        |ui| {
            button(ui);
        },
        Box::new(move |cx, _, _| {
            if capture.get() {
                cx.handled();
            }
        }),
    );
    rig.send(pointer_down(20.0, 20.0));
    rig.settle();
    owner.set(true);
    rig.send(at(pointer_up(20.0, 20.0), 500));
    assert!(rig.wants_frame(), "cancellation changes the visible press");
    assert!(rig.frame());
    assert_eq!(
        rig.script.handler().stats().oldest_input,
        Some(Time::from_nanos(500))
    );
}

#[test]
fn takeover_preserves_composition_selection_text_and_focus() {
    let mut field = Field::new();
    field.start_drag();
    field.rig.send(compose("marked", (6, 0), None));
    field.rig.settle();
    let before = {
        let state = field.state.borrow();
        (
            state.text().to_owned(),
            state.selection(),
            state.composition(),
        )
    };
    assert!(before.2.is_some());
    field.owner.set(true);
    field.rig.send(pointer_up(34.0, 10.0));
    field.owner.set(false);
    field.rig.settle();
    let state = field.state.borrow();
    assert_eq!(
        (state.text(), state.selection(), state.composition()),
        (before.0.as_str(), before.1, before.2)
    );
    assert!(field.seen.get().expect("field").focused);
}

#[test]
fn takeover_preserves_the_fields_undo_history() {
    let mut field = Field::new();
    field.start_drag();
    let before = field.state.borrow().text().to_owned();
    field.rig.send(text_commit("edited"));
    field.rig.settle();
    assert_ne!(field.state.borrow().text(), before);
    field.owner.set(true);
    field.rig.send(pointer_up(34.0, 10.0));
    field.owner.set(false);
    field.rig.settle();
    field.rig.send(key_char('z', Modifiers::META));
    field.rig.settle();
    assert_eq!(field.state.borrow().text(), before);
}

fn host_publication_survives_suppression(secret: bool) {
    let state = Rc::new(RefCell::new(TextFieldState::new()));
    state.borrow_mut().set_secret(secret);
    let field = Rc::clone(&state);
    let suppressed = Rc::new(Cell::new(false));
    let suppress = Rc::clone(&suppressed);
    let handover = Rc::new(Cell::new(false));
    let other = Rc::clone(&handover);
    let mut rig = Rig::new(
        move |ui| {
            let declare = |ui: &mut Ui| {
                let response = ui.text_field(FIELD, &mut field.borrow_mut(), "", &single_style());
                if suppress.get() {
                    assert!(!response.focused && !response.response.focused());
                }
            };
            if suppress.get() {
                ui.without_input(declare);
            } else {
                declare(ui);
            }
            button(ui);
            ui.focus(if other.get() { BUTTON } else { FIELD });
        },
        Box::new(|_, _, _| {}),
    );
    rig.send(compose("marked", (6, 0), None));
    rig.settle();
    let window = rig.script.window(rig.window).expect("window");
    let input = window
        .text_input()
        .cloned()
        .expect("input method published");
    let updates = window.text_input_updates();
    let ends = window.composition_ends();
    let secure = rig.script.host().secure_input();
    let secure_before = (secure.enables(), secure.disables(), secure.active());
    assert_eq!(secure_before.2, secret);
    let composition = state.borrow().composition();
    assert!(composition.is_some());
    suppressed.set(true);
    rig.send(Event::Visibility(true));
    rig.settle();
    let secure = rig.script.host().secure_input();
    assert_eq!(
        (secure.enables(), secure.disables(), secure.active()),
        secure_before,
        "suppression cannot change secure input for the actual focus owner"
    );
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(
        window.composition_ends(),
        ends,
        "suppression is not a host focus handover"
    );
    assert_eq!(window.text_input(), Some(&input));
    assert_eq!(
        window.text_input_updates(),
        updates,
        "unchanged publication stays retained"
    );
    assert_eq!(state.borrow().composition(), composition);
    handover.set(true);
    rig.send(Event::Visibility(true));
    rig.settle();
    let window = rig.script.window(rig.window).expect("window");
    assert_eq!(window.composition_ends(), ends + 1);
    assert_eq!(window.text_input(), None);
    assert_eq!(state.borrow().composition(), None);
    assert!(!rig.script.host().secure_input().active());
}

#[test]
fn suppression_preserves_host_composition_until_actual_focus_handover() {
    host_publication_survives_suppression(false);
}

#[test]
fn suppression_preserves_secure_host_input_until_actual_focus_handover() {
    host_publication_survives_suppression(true);
}

#[test]
fn an_unbuilt_down_cannot_restart_drag_after_an_owned_release() {
    let mut field = Field::new();
    field.rig.send(pointer_down(10.0, 10.0));
    field.owner.set(true);
    field.rig.send(pointer_up(34.0, 10.0));
    field.owner.set(false);
    field.rig.send(pointer_move(500.0, 10.0));
    field.rig.settle();
    // the ordinary Down can place the caret; the owned Up cannot click it.
    assert_eq!(field.state.borrow().selection(), (1, 1));
    let response = field.seen.get().expect("field").response;
    assert!(!response.clicked() && !response.pressed() && response.drag().is_none());
    field.assert_no_drag_after_release();
}

#[test]
fn a_fresh_ordinary_down_after_takeover_can_start_a_new_drag() {
    let mut field = Field::new();
    field.rig.send(pointer_down(10.0, 10.0));
    field.owner.set(true);
    field.rig.send(pointer_up(10.0, 10.0));
    field.owner.set(false);
    field.rig.send(pointer_down(34.0, 10.0));
    field.rig.send(pointer_move(52.0, 10.0));
    field.rig.settle();
    assert_eq!(field.state.borrow().selection(), (5, 8));
    field.rig.send(pointer_move(70.0, 10.0));
    field.rig.settle();
    assert_eq!(field.state.borrow().selection(), (5, 11));
    field.rig.send(pointer_up(82.0, 10.0));
    field.rig.settle();
    assert_eq!(field.state.borrow().selection(), (5, 13));
    field.assert_no_drag_after_release();
}
