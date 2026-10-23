//! A session row's hover card and context menu, and the decisions they
//! send: approve or deny, answer, stop, archive, and open.

use std::time::Duration;

use ev_client::{Client, SESSION_CLOSED, SESSION_IDLE, SESSION_RUNNING, SessionInfo};
use gpui::{
    AnyElement, App, Context, Corner, Div, Font, FontWeight, LineFragment, MouseButton, Pixels,
    Point, SharedString, Stateful, anchored, deferred, div, prelude::*, px,
};

use super::listing::{archived, entries, is_child, path_key};
use super::{Key, Root};
use crate::attention;
use crate::cards::clickable;
use crate::composer::who;
use crate::icons::{self, Icon};
use crate::session::{Field, Surface};
use crate::theme;

/// How long the pointer rests on a row before its card shows.
const SHOW_AFTER: Duration = Duration::from_millis(400);
/// How long the pointer rests on another row before its card replaces
/// the open one.
const SWITCH_AFTER: Duration = Duration::from_millis(180);
/// How long a card stays once the pointer leaves, so it can reach it.
const HIDE_AFTER: Duration = Duration::from_millis(250);
const CARD_WIDTH: f32 = 316.;
/// The size of the faint details on cards and menus.
pub(super) const META: f32 = 12.;

/// What a card or menu can do to a session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Act {
    Open,
    Approve(String),
    Deny(String),
    /// A question and the option chosen.
    Answer(String, usize),
    /// Stop the turn of this id.
    Stop(String),
    Archive,
    KeepWorkspace,
    DiscardWorkspace,
    /// Open the session with its title being edited.
    Rename,
    Read,
    Unread,
}

impl Act {
    /// The action's name among those of one session, for element ids.
    fn name(&self) -> String {
        match self {
            Act::Open => "open".into(),
            Act::Approve(_) => "approve".into(),
            Act::Deny(_) => "deny".into(),
            Act::Answer(_, i) => format!("answer-{i}"),
            Act::Stop(_) => "stop".into(),
            Act::Archive => "archive".into(),
            Act::KeepWorkspace => "keep-workspace".into(),
            Act::DiscardWorkspace => "discard-workspace".into(),
            Act::Rename => "rename".into(),
            Act::Read => "read".into(),
            Act::Unread => "unread".into(),
        }
    }

    /// Whether the server refuses the action from a client without
    /// control.
    fn needs_control(&self) -> bool {
        !matches!(self, Act::Open | Act::Rename | Act::Read | Act::Unread)
    }
}

/// A sidebar row whose card shows after the pointer rests on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Hover {
    Session(Key),
    Machine(String),
}

/// Who has control of `s`, when acting takes it from another client.
fn takes(s: &SessionInfo, client: &Client) -> Option<&'static str> {
    (!s.controller.is_empty() && s.controller != client.id()).then(|| who(&s.controller))
}

impl Root {
    /// The pointer entered or left a session's row: its card shows after
    /// a rest, or at once when another card already shows.
    pub(super) fn hovered(&mut self, key: Hover, on: bool, cx: &mut Context<Self>) {
        // the sidebar is a cached view: its rows' hover fills only follow
        // the pointer when it draws again, which costs well under a
        // millisecond.
        cx.notify();
        if !on {
            if self.hover.as_ref() == Some(&key) {
                self.hover = None;
            }
            Self::hide_card_later(cx);
            return;
        }
        self.hover = Some(key.clone());
        if self.menu.is_some() || self.card.as_ref() == Some(&key) {
            return;
        }
        // with a card open, the next row's card follows quickly, unless the
        // pointer was only crossing rows on its way to the open card.
        let after = if self.card.is_some() {
            SWITCH_AFTER
        } else {
            SHOW_AFTER
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |root, cx| {
                if root.hover.as_ref() == Some(&key)
                    && root.menu.is_none()
                    && !root.card_hovered
                    && !root.context_open(cx)
                {
                    root.card = Some(key);
                    root.armed = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the card of session `key` shows.
    pub(super) fn shows_card(&self, key: &Key) -> bool {
        matches!(&self.card, Some(Hover::Session(k)) if k == key)
    }

    pub(super) fn question_context(
        &self,
        cx: &App,
    ) -> Option<gpui::Entity<crate::question::QuestionContext>> {
        self.card_context
            .as_ref()
            .and_then(gpui::WeakEntity::upgrade)
            .filter(|context| context.read(cx).is_open())
    }

    fn context_open(&self, cx: &App) -> bool {
        self.question_context(cx).is_some()
    }

    fn hide_card_later(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIDE_AFTER).await;
            let _ = this.update(cx, |root, cx| {
                if root.card.is_some()
                    && !root.card_hovered
                    && !root.context_open(cx)
                    && root.hover != root.card
                {
                    root.hide_card(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn hide_card(&mut self, cx: &mut Context<Self>) {
        self.card = None;
        self.card_hovered = false;
        self.card_context = None;
        self.card_context_subscription = None;
        self.armed = None;
        cx.notify();
    }

    /// Opens the context menu of a row where the pointer is.
    pub(super) fn open_menu(&mut self, key: Key, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.card = None;
        self.card_hovered = false;
        self.card_context = None;
        self.card_context_subscription = None;
        self.armed = None;
        self.menu = Some((key, at));
        cx.notify();
    }

    /// Runs `act` on session `key`. An action that takes control from
    /// another client waits for a second click, as the composer does.
    pub(super) fn act(&mut self, key: Key, act: Act, cx: &mut Context<Self>) {
        let (Some(s), Some(client)) = (self.listed(&key).cloned(), self.client(&key.0)) else {
            return;
        };
        let claim = act.needs_control() && takes(&s, &client).is_some();
        // archiving stops what runs in the session and its subagents, so
        // it asks first, as taking control does.
        let stops = act == Act::Archive
            && self.archive_tree(&key).iter().any(|(k, s)| {
                s.status == SESSION_RUNNING
                    || self.client(&k.0).is_some_and(|c| takes(s, &c).is_some())
            });
        if (claim || stops || act == Act::DiscardWorkspace) && !self.is_armed(&key, &act) {
            self.armed = Some((key, act));
            cx.notify();
            return;
        }
        self.armed = None;
        match act {
            Act::Open => {
                self.menu = None;
                self.hide_card(cx);
                self.navigate_session(key.0, key.1, client, cx);
            }
            Act::Rename => {
                self.menu = None;
                self.hide_card(cx);
                self.navigate_session(key.0, key.1, client, cx);
                if let Some(view) = &self.session {
                    view.update(cx, |view, cx| {
                        view.start_naming(Field::Title, Surface::Bar, cx);
                    });
                }
            }
            Act::Read => {
                self.menu = None;
                if self.seen.mark(&key.0, &s) {
                    self.save_seen(cx);
                }
                cx.notify();
            }
            Act::Unread => {
                self.menu = None;
                self.seen.forget(&key.0, &s);
                self.save_seen(cx);
                cx.notify();
            }
            Act::Archive => {
                // the subagents go with their parent.
                for (k, s) in self.archive_tree(&key) {
                    let Some(client) = self.client(&k.0) else {
                        continue;
                    };
                    let claim = takes(&s, &client).is_some();
                    self.send(k, Act::Archive, claim, client, cx);
                }
            }
            act => self.send(key, act, claim, client, cx),
        }
    }

    /// Open sessions archive with their subagent tree on any machine.
    /// An archived owner's cleanup retry targets only that owner.
    fn archive_tree(&self, key: &Key) -> Vec<(Key, SessionInfo)> {
        let Ok(machines) = &self.machines else {
            return Vec::new();
        };
        let all = entries(machines);
        let Some(&root) = all.iter().find(|(m, s)| *m == key.0 && s.id == key.1) else {
            return Vec::new();
        };
        // cleanup retries must leave active dependents and their control alone.
        if archived(root.1) {
            return vec![((root.0.to_string(), root.1.id.clone()), root.1.clone())];
        }
        let mut tree = vec![root];
        let mut i = 0;
        while i < tree.len() {
            let parent = tree[i];
            tree.extend(all.iter().copied().filter(|&c| is_child(c, parent)));
            i += 1;
        }
        tree.into_iter()
            .filter(|(m, s)| !archived(s) || (*m == key.0 && s.id == key.1))
            .map(|(m, s)| ((m.to_string(), s.id.clone()), s.clone()))
            .collect()
    }

    /// Sends an action to the session's server, taking control first when
    /// `claim`, and shows its effect before the next listing does.
    fn send(&mut self, key: Key, act: Act, claim: bool, client: Client, cx: &mut Context<Self>) {
        let pending = (key.clone(), act.clone());
        if !self.sending.insert(pending.clone()) {
            return;
        }
        self.menu = None;
        cx.notify();
        let session = key.1.clone();
        let request = act.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if claim {
                        client.claim(&session)?;
                    }
                    request_to(&client, &session, &request)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.sending.remove(&pending);
                match result {
                    Ok(()) => root.applied(&key, &act, cx),
                    Err(err) => {
                        if act == Act::Archive && err.code() == Some("workspace_dirty") {
                            root.applied(&key, &Act::Archive, cx);
                        }
                        root.report(
                            "failed",
                            "Session action failed",
                            if err.code() == Some("workspace_dirty") {
                                format!("History archived; workspace kept: {err}. In the session menu choose Keep workspace or Discard workspace. Discard permanently removes uncommitted files and unpushed commits.")
                            } else if act == Act::Archive {
                                format!("Could not archive the session: {err}. Wait for subagents to finish archiving, resolve any remaining refusal, then choose Retry archive cleanup in the session menu.")
                            } else { format!("Could not {}: {err}", verb(&act)) },
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows the title and description people set of a session before
    /// the next listing does. The rows refer to sessions by place, so a
    /// new title measures no row again.
    pub(super) fn named(&mut self, key: &Key, meta: &ev_protocol::Meta, cx: &mut Context<Self>) {
        let Some(s) = self.listed_mut(key) else {
            return;
        };
        let meta = (*meta != ev_protocol::Meta::default()).then(|| meta.clone());
        if s.meta != meta {
            s.meta = meta;
            cx.notify();
        }
    }

    /// Shows what an action changed until the next listing says so.
    fn applied(&mut self, key: &Key, act: &Act, cx: &mut Context<Self>) {
        if *act == Act::Archive && self.shows_card(key) {
            self.hide_card(cx);
        }
        let Some(s) = self.listed_mut(key) else {
            return;
        };
        match act {
            Act::Archive | Act::KeepWorkspace | Act::DiscardWorkspace => s.status = "closed".into(),
            Act::Approve(_) | Act::Deny(_) => {
                s.approval = None;
                s.status = "running".into();
            }
            Act::Answer(..) => {
                s.question = None;
                s.status = "running".into();
                s.activity = "responding".into();
            }
            _ => {}
        }
    }

    /// The card of the session `key` names, beside its row.
    pub(super) fn card(&self, key: &Key, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.listed(key)?;
        let client = self.client(&key.0)?;
        let now = chrono::Utc::now().fixed_offset();
        let card = Self::card_panel("hover-card", cx)
            .child(heading(s, now, cx))
            .children(self.decision(key, s, &client, cx))
            .children(self.notification(key, s, cx))
            .child(self.meta(&key.0, s))
            .child(self.footer(key, s, cx));
        Some(beside_row(card))
    }

    /// A hover card's panel, which stays while the pointer is on it.
    pub(super) fn card_panel(id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(|| "session-card".into())
            .occlude()
            .w(px(CARD_WIDTH))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .text_size(px(13.))
            .text_color(theme::text())
            .on_hover(cx.listener(|root, on: &bool, _, cx| {
                root.card_hovered = *on;
                if !*on {
                    Self::hide_card_later(cx);
                }
            }))
    }

    /// What waits for the reader, with the buttons that answer it.
    fn decision(
        &self,
        key: &Key,
        s: &SessionInfo,
        client: &Client,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let mut body = div().flex().flex_col().gap_2();
        if let Some(a) = &s.approval {
            let what = if a.hint.is_empty() {
                &a.effect
            } else {
                &a.hint
            };
            body = body
                .child(
                    div()
                        .px_2()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(theme::code_bg())
                        .font_family(theme::MONO)
                        .text_size(px(META))
                        .text_color(theme::code())
                        .line_clamp(3)
                        .child(format!("{} \u{b7} {what}", a.tool)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.button(key, Act::Approve(a.id.clone()), "Approve", true, cx))
                        .child(self.button(key, Act::Deny(a.id.clone()), "Deny", false, cx)),
                );
        } else if let Some(q) = &s.question {
            body = self.question_decision(key, q, cx)?;
        } else {
            return None;
        }
        let armed = self.armed.as_ref().is_some_and(|(k, _)| k == key);
        let note = match takes(s, client) {
            Some(who) if armed => Some(format!(
                "{} has control; click again to take it",
                crate::cards::capitalize(who)
            )),
            Some(who) => Some(format!("Answering takes control from {who}")),
            None => None,
        };
        Some(body.children(note.map(|note| {
            div()
                .text_size(px(META))
                .text_color(if armed {
                    theme::attention()
                } else {
                    theme::faint()
                })
                .child(note)
        })))
    }

    /// A compact question; supporting copy has its own anchored view.
    fn question_decision(
        &self,
        key: &Key,
        q: &ev_protocol::Question,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let mut body = div().flex().flex_col().gap_2();
        let query = q.questions.first()?;
        let simple = q.questions.len() == 1 && !query.multiple;
        // the status line above already quotes the question.
        if simple {
            body = body.child(div().flex().flex_col().gap_1p5().children(
                query.options.iter().enumerate().map(|(i, option)| {
                    let act = Act::Answer(q.id.clone(), i);
                    self.button(key, act, &option.title, false, cx)
                        .when(option.recommended, |b| {
                            b.bg(theme::selected()).child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme::muted())
                                    .child("Suggested"),
                            )
                        })
                }),
            ));
        } else {
            body = body.child(faint(if query.multiple && q.questions.len() == 1 {
                "Select one or more options in the session".to_string()
            } else {
                format!(
                    "{} questions; answer each in the session",
                    q.questions.len()
                )
            }));
        }
        if crate::notify::has_context(&q.questions) || q.questions.len() > 1 {
            let root = cx.weak_entity();
            body = body.child(
                crate::question::context(
                    format!("card-context/{}/{}/{}", key.0, key.1, q.id),
                    &q.questions,
                )
                .detached()
                .on_create(move |context, cx| {
                    let _ = root.update(cx, |root, cx| {
                        if root.card_context.as_ref() == Some(&context.downgrade()) {
                            return;
                        }
                        root.card_context = Some(context.downgrade());
                        root.card_context_subscription =
                            Some(cx.observe(&context, |_, context, cx| {
                                if !context.read(cx).is_open() {
                                    Self::hide_card_later(cx);
                                }
                                cx.notify();
                            }));
                    });
                }),
            );
        }
        body = body.child(self.ghost(key, Act::Open, Icon::ArrowUpRight, "Open to answer", cx));
        Some(body)
    }

    /// The session's notification beyond what waits, such as Jev's
    /// verdict or a failure, with the actions that answer it, as the
    /// toast and the notification center offer them.
    fn notification(&self, key: &Key, s: &SessionInfo, cx: &mut Context<Self>) -> Option<Div> {
        if s.approval.is_some() || s.question.is_some() {
            return None;
        }
        let inbox = self.inbox.read(cx);
        let n = inbox.of_session(&key.0, &key.1)?;
        if !matches!(n.kind.as_str(), "jev" | "failed") {
            return None;
        }
        let (icon, color) = crate::notify::look(n);
        let slot = (key.0.clone(), n.id.clone());
        let reason = n
            .jev
            .as_ref()
            .map(|v| v.reason.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| n.detail.clone());
        let mut body = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(div().pt(px(2.)).child(icons::icon(icon, 13., color)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(n.title.clone()),
                        )
                        .child(faint(reason).line_clamp(2)),
                ),
        );
        if !n.done.is_empty() {
            body = body.child(crate::notify::done_line(&n.done));
        } else if !n.actions.is_empty() {
            body = body.child(crate::notify::actions(&slot, n, inbox, "card", &self.inbox));
        }
        Some(body)
    }

    /// The details the one-line row leaves out, in faint type.
    fn meta(&self, machine: &str, s: &SessionInfo) -> Div {
        let mut lines = vec![format!("{machine} \u{b7} {}", path_key(&s.cwd))];
        if !s.model.is_empty() {
            let effort = if s.effort.is_empty() {
                String::new()
            } else {
                format!(" \u{b7} {}", s.effort)
            };
            lines.push(format!("{}{effort}", s.model));
        }
        if let Some(plan) = s.plan.as_ref().filter(|p| p.total > 0) {
            let current = if plan.current.is_empty() {
                String::new()
            } else {
                format!(": {}", plan.current)
            };
            lines.push(format!("Plan {}/{}{current}", plan.done, plan.total));
        }
        if let Ok(machines) = &self.machines {
            let all = entries(machines);
            let kids: Vec<_> = all.iter().filter(|&&c| is_child(c, (machine, s))).collect();
            if !kids.is_empty() {
                let running = kids
                    .iter()
                    .filter(|(_, k)| k.status == SESSION_RUNNING)
                    .count();
                let noun = if kids.len() == 1 {
                    "subagent"
                } else {
                    "subagents"
                };
                let mut line = format!("{} {noun}", kids.len());
                if running > 0 {
                    line = format!("{line}, {running} running");
                }
                lines.push(line);
            }
        }
        div()
            .flex()
            .flex_col()
            .text_size(px(META))
            .text_color(theme::faint())
            .children(lines.into_iter().enumerate().map(|(i, l)| {
                div()
                    .debug_selector(move || format!("card-meta-{i}"))
                    .truncate()
                    .child(l)
            }))
    }

    fn footer(&self, key: &Key, s: &SessionInfo, cx: &mut Context<Self>) -> Div {
        let mut row = div()
            .pt_2()
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(self.ghost(key, Act::Open, Icon::ArrowUpRight, "Open", cx))
            .child(self.ghost(key, Act::Rename, Icon::Pencil, "Rename", cx));
        if s.status != SESSION_CLOSED && !s.turn.is_empty() && s.status != SESSION_IDLE {
            row = row.child(self.ghost(key, Act::Stop(s.turn.clone()), Icon::Square, "Stop", cx));
        }
        if s.status != SESSION_CLOSED {
            row = row.child(self.ghost(key, Act::Archive, Icon::Archive, "Archive", cx));
        }
        row.child(
            div()
                .debug_selector(|| "card-next".into())
                .flex_none()
                .ml_auto()
                .text_size(px(META))
                .text_color(theme::faint())
                .child("Next \u{2318}J"),
        )
    }

    /// Whether `act` on `key` waits for a second click.
    pub(super) fn is_armed(&self, key: &Key, act: &Act) -> bool {
        self.armed
            .as_ref()
            .is_some_and(|(k, a)| k == key && a == act)
    }

    /// Whether `act` on `key` is on its way, and whether it is armed.
    fn state(&self, key: &Key, act: &Act) -> (bool, bool) {
        let busy = self.sending.iter().any(|(k, a)| k == key && a == act);
        (busy, self.is_armed(key, act))
    }

    /// A solid button that decides: the primary one in attention blue.
    fn button(
        &self,
        key: &Key,
        act: Act,
        label: &str,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (busy, armed) = self.state(key, &act);
        let question = matches!(act, Act::Answer(..));
        let id = format!("card/{}/{}/{}", key.0, key.1, act.name());
        let key = key.clone();
        let label = if busy && !question {
            "Sending".to_string()
        } else {
            label.to_string()
        };
        clickable(gpui::ElementId::Name(id.into()))
            .min_h(px(26.))
            .max_w_full()
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .rounded(px(6.))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .when(primary || armed, |b| {
                b.bg(theme::attention())
                    .text_color(theme::on_attention())
                    .hover(|b| b.opacity(0.9))
            })
            .when(!primary && !armed, |b| {
                b.bg(theme::hover())
                    .text_color(theme::text())
                    .hover(|b| b.bg(theme::selected()))
            })
            .when(!busy, |b| {
                b.on_click(cx.listener(move |root, _, _, cx| {
                    root.act(key.clone(), act.clone(), cx);
                }))
            })
            .when(question, |b| {
                b.w_full().py_1p5().flex_col().items_start().gap_1()
            })
            .child(div().min_w_0().child(SharedString::from(label)))
            .children((question && (busy || armed)).then(|| {
                div().text_xs().child(if busy {
                    "Sending"
                } else {
                    "Click again to take control"
                })
            }))
    }

    /// A quiet button with an icon, for the card's footer.
    fn ghost(
        &self,
        key: &Key,
        act: Act,
        icon: Icon,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (busy, armed) = self.state(key, &act);
        let id = format!("ghost/{}/{}/{}", key.0, key.1, act.name());
        let key = key.clone();
        let color = if armed {
            theme::attention()
        } else {
            theme::muted()
        };
        clickable(gpui::ElementId::Name(id.into()))
            .debug_selector(move || format!("card-action-{label}"))
            .flex_none()
            .h(px(24.))
            .px_1p5()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(6.))
            .text_size(px(META))
            .text_color(color)
            .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
            .when(!busy, |b| {
                b.on_click(cx.listener(move |root, _, _, cx| {
                    root.act(key.clone(), act.clone(), cx);
                }))
            })
            .child(icons::icon(icon, 12., color))
            .child(if armed { "Click again" } else { label })
    }

    /// The context menu, where the pointer opened it.
    pub(super) fn menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (key, at) = self.menu.clone()?;
        let s = self.listed(&key)?;
        let items = self.menu_actions(&key, s);
        let beside = key.clone();
        let menu = div()
            .id("session-menu")
            .occlude()
            .min_w(px(200.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|root, _, _, cx| {
                root.menu = None;
                cx.notify();
            }))
            .children(items.into_iter().map(|item| {
                match item {
                    None => div()
                        .my_1()
                        .h(px(1.))
                        .bg(theme::border())
                        .into_any_element(),
                    Some((act, icon, label, hint)) => {
                        self.menu_item(&key, act, icon, label, hint, cx)
                    }
                }
            }))
            .child(div().my_1().h(px(1.)).bg(theme::border()))
            .child(
                menu_row("open-beside".into())
                    .child("Open Beside")
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.menu = None;
                        root.select_tab(&beside, cx);
                        root.workbench.beside(&beside);
                        root.focus_composer(cx);
                    })),
            )
            .child(Self::menu_next(cx))
            .children((s.status == SESSION_CLOSED).then(|| Self::menu_delete(&key, cx)));
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn menu_actions(
        &self,
        key: &Key,
        s: &SessionInfo,
    ) -> Vec<Option<(Act, Icon, String, &'static str)>> {
        let mut items: Vec<Option<(Act, Icon, String, &'static str)>> = vec![
            Some((Act::Open, Icon::ArrowUpRight, "Open".into(), "")),
            Some((Act::Rename, Icon::Pencil, "Rename".into(), "")),
        ];
        if let Some(a) = &s.approval {
            items.push(None);
            items.push(Some((
                Act::Approve(a.id.clone()),
                Icon::Check,
                "Approve".into(),
                "",
            )));
            items.push(Some((Act::Deny(a.id.clone()), Icon::X, "Deny".into(), "")));
        }
        if let Some(q) = s.question.as_ref().filter(|q| q.questions.len() == 1) {
            let query = &q.questions[0];
            if !query.multiple {
                items.push(None);
                for (i, option) in query.options.iter().enumerate() {
                    let label = format!("Answer \u{201c}{}\u{201d}", option.title);
                    items.push(Some((
                        Act::Answer(q.id.clone(), i),
                        Icon::MessageQuestion,
                        label,
                        "",
                    )));
                }
            }
        }
        items.push(None);
        if s.status != SESSION_CLOSED && !s.turn.is_empty() && s.status != SESSION_IDLE {
            items.push(Some((
                Act::Stop(s.turn.clone()),
                Icon::Square,
                "Stop".into(),
                "",
            )));
        }
        // a subagent's completion never shows as unread, so neither
        // action would change its dot.
        let own = s.parent.is_none();
        if own && self.seen.unread(&key.0, s) {
            items.push(Some((
                Act::Read,
                Icon::CircleCheck,
                "Mark as Read".into(),
                "",
            )));
        } else if own && s.ended.is_some() {
            items.push(Some((
                Act::Unread,
                Icon::CircleDot,
                "Mark as Unread".into(),
                "",
            )));
        }
        let cleanup_pending =
            s.workspace.is_some() && !s.archive.as_ref().is_some_and(|archive| archive.complete);
        if s.status != SESSION_CLOSED || cleanup_pending {
            let label = if s.status == SESSION_CLOSED {
                "Retry archive cleanup"
            } else {
                "Archive"
            };
            items.push(Some((Act::Archive, Icon::Archive, label.into(), "")));
        }
        if s.status == SESSION_CLOSED && cleanup_pending {
            items.push(Some((
                Act::KeepWorkspace,
                Icon::Archive,
                "Keep workspace".into(),
                "",
            )));
            items.push(Some((
                Act::DiscardWorkspace,
                Icon::Archive,
                "Discard workspace (permanent)".into(),
                "",
            )));
        }
        // a section with nothing in it leaves no rule behind.
        if matches!(items.last(), Some(None)) {
            items.pop();
        }
        items
    }

    fn menu_item(
        &self,
        key: &Key,
        act: Act,
        icon: Icon,
        label: String,
        hint: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (busy, armed) = self.state(key, &act);
        let id = format!("menu/{}/{}/{}", key.0, key.1, act.name());
        let key = key.clone();
        let label = if armed {
            if act == Act::DiscardWorkspace {
                "Discard files and unpushed commits? Click again".into()
            } else {
                format!("{label}: click again to take control")
            }
        } else {
            label
        };
        menu_row(id)
            .when(!busy, |b| {
                b.on_click(cx.listener(move |root, _, _, cx| {
                    root.act(key.clone(), act.clone(), cx);
                }))
            })
            .child(icons::icon(icon, 13., theme::muted()))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .when(armed, |d| d.text_color(theme::attention()))
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(META))
                    .text_color(theme::faint())
                    .child(hint),
            )
            .into_any_element()
    }

    /// The menu's last row on an archived session: deletes it for good,
    /// after a confirmation.
    fn menu_delete(key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let key = key.clone();
        div()
            .child(div().my_1().h(px(1.)).bg(theme::border()))
            .child(
                menu_row(format!("menu/{}/{}/delete", key.0, key.1))
                    .text_color(theme::danger())
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.prepare_delete(vec![key.clone()], cx);
                    }))
                    .child(icons::icon(Icon::Trash, 13., theme::danger()))
                    .child(div().flex_1().child("Delete...")),
            )
            .into_any_element()
    }

    fn menu_next(cx: &mut Context<Self>) -> AnyElement {
        menu_row("menu/next".into())
            .on_click(cx.listener(|root, _, _, cx| {
                root.menu = None;
                root.next_needing_you(cx);
            }))
            .child(icons::icon(Icon::BellDot, 13., theme::muted()))
            .child(div().flex_1().child("Next Needing You"))
            .child(
                div()
                    .text_size(px(META))
                    .text_color(theme::faint())
                    .child("\u{2318}J"),
            )
            .into_any_element()
    }
}

/// A card beside the row it belongs to, drawn over the window and kept
/// inside it.
pub(super) fn beside_row(card: Stateful<Div>) -> AnyElement {
    let anchored = anchored()
        .anchor(Corner::TopLeft)
        .snap_to_window_with_margin(px(8.))
        .child(BoundedCard(card));
    div()
        .absolute()
        .top(px(-6.))
        .right(px(-18.))
        .child(deferred(anchored).with_priority(1))
        .into_any_element()
}

/// The panel scrolls as a whole; disclosures never increase its height.
#[derive(gpui::IntoElement)]
struct BoundedCard(Stateful<Div>);

impl gpui::RenderOnce for BoundedCard {
    fn render(self, window: &mut gpui::Window, _: &mut App) -> impl IntoElement {
        self.0
            .max_h((window.viewport_size().height - px(theme::BAR + 24.)).max(px(0.)))
            .min_h_0()
            .overflow_y_scroll()
    }
}

fn menu_row(id: String) -> Stateful<Div> {
    clickable(gpui::ElementId::Name(id.into()))
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .h(px(26.))
        .mx_1()
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(5.))
        .hover(|b| b.bg(theme::hover()))
}

/// The card's title, what the session does in words, and its label's
/// summary.
fn heading(s: &SessionInfo, now: ev_protocol::Time, cx: &App) -> Div {
    let title = match s.display_title() {
        "" => "No input yet",
        title => title,
    };
    let title = clamp(title, FontWeight::SEMIBOLD, 13., 2, cx);
    let summary = s
        .label
        .as_ref()
        .map(|l| l.summary.as_str())
        .filter(|t| !t.is_empty())
        .map(|t| clamp(t, FontWeight::NORMAL, META, 3, cx));
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .debug_selector(|| "card-title".into())
                .font_weight(FontWeight::SEMIBOLD)
                .line_clamp(2)
                .child(title),
        )
        .child(attention::status_line(
            &attention::status(&attention::Facts::of(s), now),
            13.,
        ))
        .children(summary.map(|t| {
            div()
                .debug_selector(|| "card-summary".into())
                .text_size(px(META))
                .text_color(theme::muted())
                .line_clamp(3)
                .child(t)
        }))
}

/// `text` as it fits in `lines` wrapped lines of the card, its last line
/// cut with an ellipsis when it runs over. GPUI's own ellipsis budgets
/// `lines` full widths, which word wrapping never fills, so the clamp
/// would hide it.
fn clamp(text: &str, weight: FontWeight, size: f32, lines: usize, cx: &App) -> SharedString {
    // the panel's padding and border on both sides.
    let width = px(CARD_WIDTH - 26.);
    if text.contains('\n') {
        return SharedString::from(text.to_string());
    }
    let font = Font {
        weight,
        ..gpui::font(theme::SANS)
    };
    let mut wrapper = cx.text_system().line_wrapper(font, px(size));
    let fragments = [LineFragment::text(text)];
    let starts: Vec<usize> = wrapper
        .wrap_line(&fragments, width)
        .take(lines)
        .map(|b| b.ix)
        .collect();
    if starts.len() < lines {
        return SharedString::from(text.to_string());
    }
    let last = lines.checked_sub(2).map_or(0, |i| starts[i]);
    let tail = wrapper.truncate_line(
        SharedString::from(text[last..].to_string()),
        width,
        "\u{2026}",
        &mut Vec::new(),
    );
    let tail = tail.strip_suffix('\u{2026}').unwrap_or(&tail).trim_end();
    SharedString::from(format!("{}{tail}\u{2026}", &text[..last]))
}

fn faint(text: String) -> Div {
    div()
        .text_size(px(META))
        .text_color(theme::faint())
        .child(text)
}

fn verb(act: &Act) -> &'static str {
    match act {
        Act::Approve(_) => "approve",
        Act::Deny(_) => "deny",
        Act::Answer(..) => "answer the question",
        Act::Stop(_) => "stop the turn",
        Act::Archive => "archive the session",
        Act::KeepWorkspace => "keep the workspace",
        Act::DiscardWorkspace => "discard the workspace",
        Act::Open | Act::Rename | Act::Read | Act::Unread => "do that",
    }
}

fn request_to(client: &Client, session: &str, act: &Act) -> Result<(), ev_client::Error> {
    match act {
        Act::Approve(id) | Act::Deny(id) => client.decide(
            session,
            &ev_protocol::Decision {
                approval: id.clone(),
                approved: matches!(act, Act::Approve(_)),
                reason: String::new(),
            },
        ),
        Act::Answer(question, option) => client.answer(
            session,
            &ev_protocol::Answer {
                question: question.clone(),
                answers: vec![ev_protocol::Reply {
                    options: vec![*option],
                    text: String::new(),
                }],
                reason: String::new(),
            },
        ),
        Act::Stop(turn) => client.interrupt(session, turn),
        Act::Archive => client.close(session),
        Act::KeepWorkspace => client.archive(session, true, false),
        Act::DiscardWorkspace => client.archive(session, false, true),
        Act::Open | Act::Rename | Act::Read | Act::Unread => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, Entity, Render, TestAppContext, VisualTestContext, Window};

    use crate::root::Seen;
    use crate::root::fixture::{at, listing, session};

    #[gpui::test]
    fn archived_managed_session_can_retry_or_choose_workspace_disposition(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(at(150)), cx);
            let mut s = session(2);
            s.status = SESSION_CLOSED.into();
            s.workspace = Some(ev_protocol::WorkspaceIntent::default());
            root.machines = Ok(listing(std::iter::once(s)));
            root
        });
        root.update(cx, |root, cx| {
            let key = ("mac".into(), format!("{:032x}", 2));
            assert_eq!(
                root.archive_tree(&key).len(),
                1,
                "archived roots remain retryable"
            );
            let actions: Vec<_> = root
                .menu_actions(&key, root.listed(&key).unwrap())
                .into_iter()
                .flatten()
                .map(|(act, _, _, _)| act)
                .collect();
            assert!(actions.contains(&Act::Archive));
            assert!(actions.contains(&Act::KeepWorkspace));
            assert!(actions.contains(&Act::DiscardWorkspace));
            root.act(key.clone(), Act::DiscardWorkspace, cx);
            assert!(root.is_armed(&key, &Act::DiscardWorkspace));
            assert!(
                root.sending.is_empty(),
                "discard requires a second explicit click"
            );
        });
    }

    #[gpui::test]
    fn archive_retry_targets_only_owner_but_ordinary_archive_keeps_tree(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| Root::with_feed(None, rx, Seen::new(at(150)), cx));
        root.update(cx, |root, _| {
            let key = ("mac".into(), format!("{:032x}", 2));
            for status in [SESSION_CLOSED, "idle"] {
                let mut owner = session(2);
                owner.status = status.into();
                let mut child = session(3);
                child.status = SESSION_RUNNING.into();
                child.controller = "another-controller".into();
                child.parent = Some(ev_protocol::Parent {
                    session: owner.id.clone(),
                    machine: "mac".into(),
                    call: "call".into(),
                });
                let mut machines = listing(std::iter::once(owner));
                let mut peer = listing(std::iter::once(child)).remove(0);
                peer.server.machine = "peer".into();
                machines.push(peer);
                root.machines = Ok(machines);
                let targets: Vec<_> = root
                    .archive_tree(&key)
                    .into_iter()
                    .map(|(k, _)| k)
                    .collect();
                if status == SESSION_CLOSED {
                    assert_eq!(
                        targets,
                        vec![key.clone()],
                        "retry must not archive or claim active children"
                    );
                } else {
                    assert_eq!(
                        targets.len(),
                        2,
                        "ordinary archive still stops its subagent tree"
                    );
                }
            }
        });
    }

    #[gpui::test]
    fn archive_cleanup_menu_follows_folded_lifecycle(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| Root::with_feed(None, rx, Seen::new(at(150)), cx));
        root.update(cx, |root, _| {
            let key = ("mac".into(), format!("{:032x}", 2));
            for keep_workspace in [false, true] {
                for complete in [false, true] {
                    let mut s = session(2);
                    s.status = SESSION_CLOSED.into();
                    s.workspace = Some(ev_protocol::WorkspaceIntent::default());
                    s.archive = Some(ev_client::Archive {
                        keep_workspace,
                        complete,
                    });
                    let actions: Vec<_> = root
                        .menu_actions(&key, &s)
                        .into_iter()
                        .flatten()
                        .map(|(act, _, _, _)| act)
                        .collect();
                    for act in [Act::Archive, Act::KeepWorkspace, Act::DiscardWorkspace] {
                        assert_eq!(
                            actions.contains(&act),
                            !complete,
                            "{act:?}: keep={keep_workspace}, complete={complete}"
                        );
                    }
                }
            }
        });
    }

    struct CardView(Entity<Root>);

    impl Render for CardView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let card = self.0.update(cx, |root, cx| {
                root.card(&("mac".into(), format!("{:032x}", 2)), cx)
            });
            div()
                .size_full()
                .font_family(theme::SANS)
                .line_height(px(20.))
                .child(div().w(px(240.)).h(px(24.)).children(card))
        }
    }

    fn fixture(cx: &mut TestAppContext, s: SessionInfo, armed: bool) -> &mut VisualTestContext {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(at(150)), cx);
            root.machines = Ok(listing(std::iter::once(s)));
            if armed {
                root.armed = Some((("mac".into(), format!("{:032x}", 2)), Act::Archive));
            }
            root
        });
        let (_, cx) = cx.add_window_view(|_, _| CardView(root));
        cx.update(|window, cx| window.draw(cx).clear());
        cx
    }

    fn inside(content: Bounds<Pixels>, bounds: Bounds<Pixels>, selector: &str) {
        assert!(
            bounds.size.width > px(0.) && bounds.size.height > px(0.),
            "{selector}: {bounds:?}"
        );
        assert!(
            bounds.left() >= content.left() && bounds.right() <= content.right(),
            "{selector}: {bounds:?} outside {content:?}"
        );
        assert!(
            bounds.top() >= content.top() && bounds.bottom() <= content.bottom(),
            "{selector}: {bounds:?} outside {content:?}"
        );
    }

    fn content(cx: &mut VisualTestContext) -> Bounds<Pixels> {
        let panel = cx.debug_bounds("session-card").expect("card rendered");
        assert_eq!(panel.size.width, px(CARD_WIDTH));
        panel.inset(px(13.))
    }

    #[gpui::test]
    fn footer_controls_fit_running_idle_and_closed_cards(cx: &mut TestAppContext) {
        for (status, armed) in [
            ("running", false),
            ("running", true),
            ("idle", false),
            ("closed", false),
        ] {
            let mut s = session(2);
            s.status = status.into();
            let cx = fixture(cx, s, armed);
            let content = content(cx);
            let mut controls = Vec::new();
            for selector in [
                "card-action-Open",
                "card-action-Rename",
                "card-action-Stop",
                "card-action-Archive",
                "card-next",
            ] {
                let bounds = cx.debug_bounds(selector);
                let expected = match selector {
                    "card-action-Stop" => status == "running",
                    "card-action-Archive" => status != "closed",
                    _ => true,
                };
                assert_eq!(bounds.is_some(), expected, "{selector} in {status}");
                let Some(bounds) = bounds else { continue };
                inside(content, bounds, selector);
                for other in &controls {
                    assert!(
                        !bounds.intersects(other),
                        "footer controls overlap: {bounds:?}, {other:?}"
                    );
                }
                controls.push(bounds);
            }
        }
    }

    #[gpui::test]
    fn clamp_marks_where_long_text_was_cut(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let short = "Short text";
            assert_eq!(
                clamp(short, FontWeight::NORMAL, META, 3, cx).as_ref(),
                short
            );
            for long in [
                "A long title and summary with many words ".repeat(20),
                "unbroken".repeat(100),
            ] {
                let cut = clamp(&long, FontWeight::SEMIBOLD, 13., 2, cx);
                assert!(cut.ends_with('\u{2026}'), "{cut}");
                assert!(cut.len() < long.len(), "{cut}");
                assert!(!cut.contains(" \u{2026}"), "{cut}");
            }
        });
    }

    #[gpui::test]
    fn card_text_stays_within_content_width_and_line_limits(cx: &mut TestAppContext) {
        for text in [
            "Short text".into(),
            "A long title and summary with many words ".repeat(20),
            "unbroken".repeat(100),
        ] {
            let mut s = session(2);
            s.title = text.clone();
            s.cwd = format!("/workspace/{}", "unbroken".repeat(60));
            s.model = "model".repeat(80);
            s.plan.as_mut().unwrap().current =
                "Run race tests and report scoped changes ".repeat(20);
            s.label = Some(serde_json::from_value(serde_json::json!({"summary": text})).unwrap());
            let cx = fixture(cx, s, false);
            let content = content(cx);
            for (selector, lines) in [
                ("card-title", 2.),
                ("card-summary", 3.),
                ("card-meta-0", 1.),
                ("card-meta-1", 1.),
                ("card-meta-2", 1.),
            ] {
                let bounds = cx.debug_bounds(selector).expect("text rendered");
                inside(content, bounds, selector);
                let limit = if text == "Short text" { 1. } else { lines };
                assert!(
                    bounds.size.height <= px(20. * limit),
                    "{selector}: {bounds:?}"
                );
                if text.contains("many words") && matches!(selector, "card-title" | "card-summary")
                {
                    assert!(bounds.size.height > px(20.), "{selector} must still wrap");
                }
            }
        }
    }

    #[test]
    fn subagent_menus_offer_no_read_toggle() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| Root::with_feed(None, rx, Seen::new(at(0)), cx));
        let reads = |s: &SessionInfo, cx: &mut TestAppContext| {
            root.update(cx, |root, _| {
                root.menu_actions(&("mac".into(), s.id.clone()), s)
                    .into_iter()
                    .flatten()
                    .filter(|(act, ..)| matches!(act, Act::Read | Act::Unread))
                    .count()
            })
        };
        let mut s = session(5);
        assert_eq!(reads(&s, &mut cx), 1, "a finished session toggles");
        s.parent = Some(
            serde_json::from_value(serde_json::json!({"session": "parent", "call": "c"})).unwrap(),
        );
        assert_eq!(reads(&s, &mut cx), 0, "a subagent shows no dot to toggle");
    }
}
