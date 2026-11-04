//! Toasts: a notification that is news shows for a moment at the bottom
//! right, over the inspector. Questions can grow into the conversation
//! to give their choices room. One that waits for an answer stays until it
//! is answered or closed; the
//! others leave after a few seconds, but never while the pointer rests
//! on them or the window is in the background.

use std::time::Duration;

use ev_client::Notification;
use ev_gui::{
    Animation, AnyElement, Context, Div, Entity, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Stateful, Styled, Subscription, Task, WeakEntity, Window, div, ease_out_quint,
    prelude::*, px,
};

use super::{Inbox, InboxEvent, NotificationKey, look};
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::theme;

/// How long a toast that asks nothing shows.
const SHOW_FOR: Duration = Duration::from_secs(6);
/// How long an answered toast shows what was done.
const DONE_FOR: Duration = Duration::from_millis(2200);
/// The most toasts that show at once.
const MAX: usize = 3;
/// The toasts' width: the inspector's, less its margins.
pub const WIDTH: f32 = 284.;

pub struct Toasts {
    inbox: Entity<Inbox>,
    /// The toasts, oldest first; the newest shows nearest the corner.
    stack: Vec<Toast>,
    hovered: bool,
    /// Counts toasts, so that each enters with an animation of its own.
    born: u64,
    _subscriptions: Vec<Subscription>,
}

struct Toast {
    key: NotificationKey,
    id: u64,
    /// Removes the toast when it is due; none while it waits for an
    /// answer.
    hide: Option<Task<()>>,
}

impl Toasts {
    pub fn new(inbox: Entity<Inbox>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.subscribe(&inbox, |toasts, _, event: &InboxEvent, cx| {
                if let InboxEvent::Raised(key) = event {
                    toasts.raise(key.clone(), cx);
                }
            }),
            cx.observe(&inbox, |toasts, _, cx| toasts.follow(cx)),
        ];
        Self {
            inbox,
            stack: Vec::new(),
            hovered: false,
            born: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Shows a notification as the newest toast.
    pub fn raise(&mut self, key: NotificationKey, cx: &mut Context<Self>) {
        self.stack.retain(|t| t.key != key);
        let sticky = self.inbox.read(cx).get(&key).is_some_and(waits);
        self.born += 1;
        let hide = (!sticky).then(|| Self::hide_later(key.clone(), SHOW_FOR, cx));
        self.stack.push(Toast {
            key,
            id: self.born,
            hide,
        });
        while self.stack.len() > MAX {
            // the oldest toast that asks nothing leaves first.
            let at = self
                .stack
                .iter()
                .position(|t| t.hide.is_some())
                .unwrap_or(0);
            self.stack.remove(at);
        }
        cx.notify();
    }

    fn hide_later(key: NotificationKey, after: Duration, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |toasts, cx| toasts.expire(&key, cx));
        })
    }

    /// Removes a toast that is due, unless the reader may still be
    /// reading it: then it waits another while.
    fn expire(&mut self, key: &NotificationKey, cx: &mut Context<Self>) {
        let away = !self.inbox.read(cx).active();
        if self.hovered || away {
            let again = Self::hide_later(key.clone(), SHOW_FOR, cx);
            if let Some(t) = self.stack.iter_mut().find(|t| t.key == *key) {
                t.hide = Some(again);
            }
            return;
        }
        self.close(key, cx);
    }

    fn close(&mut self, key: &NotificationKey, cx: &mut Context<Self>) {
        let before = self.stack.len();
        self.stack.retain(|t| t.key != *key);
        if self.stack.len() != before {
            cx.notify();
        }
    }

    /// Follows the inbox: a toast whose notification left goes, one
    /// that was read elsewhere goes, and one that was answered says so
    /// for a moment.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let inbox = self.inbox.clone();
        let mut gone = Vec::new();
        let mut done = Vec::new();
        for t in &self.stack {
            match inbox.read(cx).get(&t.key) {
                None => gone.push(t.key.clone()),
                Some(n) if !n.done.is_empty() => done.push(t.key.clone()),
                Some(n) if n.read => gone.push(t.key.clone()),
                Some(_) => {}
            }
        }
        for key in done {
            let scheduled = self.stack.iter().any(|t| t.key == key && t.hide.is_some());
            if !scheduled {
                let task = Self::hide_later(key.clone(), DONE_FOR, cx);
                if let Some(t) = self.stack.iter_mut().find(|t| t.key == key) {
                    t.hide = Some(task);
                }
            }
        }
        for key in gone {
            self.close(&key, cx);
        }
    }

    /// Closes a toast for good and removes it from the unread center.
    fn dismiss(&mut self, key: &NotificationKey, cx: &mut Context<Self>) {
        self.close(key, cx);
        self.inbox
            .update(cx, |inbox, cx| inbox.read(std::slice::from_ref(key), cx));
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.stack.len()
    }

    #[cfg(feature = "perf")]
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.stack.clear();
        cx.notify();
    }
}

/// Whether a notification waits for an answer, and so stays.
fn waits(n: &Notification) -> bool {
    n.important() && (!n.actions.is_empty() || n.question.is_some()) && n.done.is_empty()
}

impl Render for Toasts {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _trace = crate::perf::span(c"toasts");
        if self.stack.is_empty() {
            return div().into_any_element();
        }
        let me = cx.entity().downgrade();
        let inbox = self.inbox.read(cx);
        let available = (window.viewport_size().width - px(16.)).max(px(0.));
        let mut stack_width = px(0.);
        let cards: Vec<AnyElement> = self
            .stack
            .iter()
            .filter_map(|t| {
                let n = inbox.get(&t.key)?;
                let width = px(n
                    .question
                    .as_ref()
                    .map_or(WIDTH, |q| super::question::preferred_width(q, window)))
                .min(available);
                stack_width = stack_width.max(width);
                Some(
                    div()
                        .debug_selector({
                            let id = n.id.clone();
                            move || format!("toast-card/{id}")
                        })
                        .w(width)
                        .flex_none()
                        .child(toast(t, n, inbox, &self.inbox, &me))
                        .into_any_element(),
                )
            })
            .collect();
        let stack = div()
            .id("toasts")
            .debug_selector(|| "toasts".into())
            .absolute()
            .right(px(8.))
            .bottom(px(12.))
            .w(stack_width)
            .max_h((window.viewport_size().height - px(theme::BAR + 24.)).max(px(0.)))
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_end()
            .gap_2()
            .on_hover(cx.listener(|toasts, on: &bool, _, _| toasts.hovered = *on))
            // ev-gui applies the scroll offset before this bubble listener. The
            // stack owns wheel input (including its gutters), not the pane below.
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .children(cards);
        // cached views lay out their root separately; anchor the stack
        // inside a full-window container, not on that root.
        div().size_full().relative().child(stack).into_any_element()
    }
}

/// One toast: what happened, its actions, and a close button.
fn toast(
    t: &Toast,
    n: &Notification,
    inbox: &Inbox,
    handle: &Entity<Inbox>,
    me: &WeakEntity<Toasts>,
) -> AnyElement {
    let key = t.key.clone();
    let interactive_question = n.done.is_empty() && n.question.is_some();
    let (icon, color) = look(n);
    let (open, close) = (key.clone(), key.clone());
    let (on_open, on_close) = (me.clone(), me.clone());
    // a card blocks the mouse but lets the wheel through to the stack,
    // which scrolls and keeps it from the pane below.
    let mut card = clickable(ev_gui::ElementId::Name(format!("toast/{}", t.id).into()))
        .debug_selector(|| "notification-toast".into())
        .block_mouse_except_scroll()
        .w_full()
        .flex_none()
        .pl_3()
        .pr_2()
        .py_2p5()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(10.))
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .shadow_lg()
        .text_color(theme::text())
        .font_family(theme::SANS)
        .when(interactive_question, Styled::cursor_default)
        .when(!interactive_question, |card| {
            card.on_click(move |_, _, cx| {
                let _ = on_open.update(cx, |toasts, cx| {
                    toasts.close(&open, cx);
                    toasts.inbox.update(cx, |inbox, cx| inbox.open(&open, cx));
                });
            })
        })
        .child(
            div()
                .flex()
                .items_start()
                .gap_2p5()
                .child(div().pt(px(2.)).child(icons::icon(icon, 15., color)))
                .child(summary(n))
                .child(close_button(t.id, move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = on_close.update(cx, |toasts, cx| toasts.dismiss(&close, cx));
                })),
        );
    if !n.done.is_empty() {
        card = card.child(done_line(&n.done));
    } else if n.question.is_some() {
        card = card.child(super::question::question_card(
            &key, n, inbox, "toast", handle,
        ));
    } else if !n.actions.is_empty() {
        card = card.child(actions(&key, n, inbox, "toast", handle));
    }
    crate::perf::animate(
        card,
        ev_gui::ElementId::Name(format!("toast-in/{}", t.id).into()),
        Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
        |card, delta| card.opacity(delta).relative().top(px(10. * (1. - delta))),
    )
    .into_any_element()
}

/// A notification's title and its faint detail.
fn summary(n: &Notification) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(n.title.clone()),
        )
        .children((!n.detail.is_empty() && n.question.is_none()).then(|| {
            div()
                .text_size(px(12.5))
                .text_color(theme::muted())
                .line_clamp(2)
                .child(n.detail.clone())
        }))
}

fn close_button(
    id: u64,
    on_click: impl Fn(&ev_gui::ClickEvent, &mut Window, &mut ev_gui::App) + 'static,
) -> Stateful<Div> {
    clickable(ev_gui::ElementId::Name(format!("toast-close/{id}").into()))
        .flex_none()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .hover(|b| b.bg(theme::hover()))
        .on_click(on_click)
        .child(icons::icon(Icon::X, 12., theme::faint()))
}

/// What an action did, once one answered the notification.
pub fn done_line(done: &str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(12.))
        .text_color(theme::muted())
        .child(icons::icon(Icon::Check, 12., theme::added()))
        .child(done.to_string())
}

/// A notification's actions as quiet buttons, the primary one first,
/// wrapping to fit, with a note when one would take control.
pub fn actions(
    key: &NotificationKey,
    n: &Notification,
    inbox: &Inbox,
    place: &str,
    handle: &Entity<Inbox>,
) -> Div {
    let question = n.kind == "question";
    let mut armed_note = None;
    let buttons: Vec<Stateful<Div>> = n
        .actions
        .iter()
        .map(|a| {
            let (busy, armed) = inbox.state(key, &a.id);
            let suggested = recommended(n, a);
            if armed.is_some() {
                armed_note = Some("Another client has control; click again to take it");
            }
            let label = match (question, busy, armed) {
                (true, _, _) => a.label.clone(),
                (_, true, _) => "Sending".to_string(),
                (_, _, Some(_)) => "Click again".to_string(),
                _ => a.label.clone(),
            };
            let id = format!("{place}/{}/{}/{}", key.0, key.1, a.id);
            let (key, action, handle) = (key.clone(), a.id.clone(), handle.clone());
            button(id.clone(), &label, a.primary, armed.is_some())
                .debug_selector(move || id.clone())
                .when(question, |b| {
                    b.w_full()
                        .py_1p5()
                        .flex_col()
                        .items_start()
                        .gap_1()
                        .when(suggested, |b| b.bg(theme::selected()))
                        .children(suggested.then(super::question::suggested))
                        .children((busy || armed.is_some()).then(|| {
                            div()
                                .text_xs()
                                .text_color(theme::attention())
                                .child(if busy {
                                    "Sending"
                                } else {
                                    "Click again to take control"
                                })
                        }))
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if !busy {
                        handle.update(cx, |inbox, cx| inbox.act(&key, &action, cx));
                    }
                })
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap_1p5()
        .child(
            div()
                .w_full()
                .flex()
                .when(question, Styled::flex_col)
                .when(!question, |row| row.flex_wrap().justify_end())
                .gap_1p5()
                .children(buttons),
        )
        .children(armed_note.map(|note| {
            div()
                .text_size(px(11.5))
                .text_color(theme::attention())
                .child(note)
        }))
}

/// A quiet button, as the reference toast's Undo: a hairline and the
/// label, the primary one in full text color.
pub fn button(id: String, label: &str, primary: bool, armed: bool) -> Stateful<Div> {
    button_base(id, label, primary, armed)
        .on_mouse_down(ev_gui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
}

pub(super) fn button_base(id: String, label: &str, primary: bool, armed: bool) -> Stateful<Div> {
    let color = match (armed, primary) {
        (true, _) => theme::attention(),
        (_, true) => theme::text(),
        _ => theme::muted(),
    };
    div()
        .id(ev_gui::ElementId::Name(id.into()))
        .cursor_pointer()
        .flex_none()
        .max_w_full()
        .min_h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(if armed {
            theme::attention()
        } else {
            theme::border()
        })
        .bg(theme::raised())
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(div().min_w_0().child(SharedString::from(label.to_string())))
}

/// Legacy primary actions were positional, not model suggestions.
fn recommended(n: &Notification, action: &ev_client::Action) -> bool {
    n.question
        .as_ref()
        .filter(|q| action.effect == "answer" && q.id == action.question && q.questions.len() == 1)
        .and_then(|q| q.questions[0].options.get(action.option))
        .is_some_and(|option| option.recommended)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod question_tests {
    use super::*;

    #[test]
    fn legacy_primary_is_not_a_recommendation() {
        let n = crate::notify::fixture(1).remove(0);
        let action = ev_client::Action {
            primary: true,
            effect: "answer".into(),
            ..Default::default()
        };
        assert!(!recommended(&n, &action));
    }

    #[test]
    fn only_explicit_projected_options_are_recommended() {
        let mut n = crate::notify::fixture(1).remove(0);
        n.question = Some(
            serde_json::from_value(serde_json::json!({
                "id":"q", "call_id":"ask", "questions":[{"question":"Pick", "options":[
                    {"title":"First"}, {"title":"Second", "recommended":true}]}]
            }))
            .unwrap(),
        );
        let mut action = ev_client::Action {
            question: "q".into(),
            option: 1,
            effect: "answer".into(),
            ..Default::default()
        };
        assert!(recommended(&n, &action));
        action.option = 0;
        action.primary = true;
        assert!(!recommended(&n, &action));
    }
}
