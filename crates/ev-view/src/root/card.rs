//! A session row's hover card and context menu, and the decisions they
//! send: approve or deny, answer, stop, archive, and open.

use std::time::Duration;

use ev_client::{Client, SESSION_CLOSED, SESSION_IDLE, SESSION_RUNNING, SessionInfo};
use ev_gui::{
    Animation, AnyElement, App, Context, Corner, Div, Font, FontWeight, LineFragment, MouseButton,
    Pixels, Point, SharedString, Stateful, anchored, deferred, div, ease_out_quint, prelude::*, px,
};
use ev_protocol::{STEP_DONE, STEP_IN_PROGRESS, STEP_PENDING};

use super::listing::{archived, is_child};
use super::{Key, Root};
use crate::attention;
use crate::cards::clickable;
use crate::composer::who;
use crate::icons::{self, Icon};
use crate::session::{Field, Surface};
use crate::theme;

/// How long the pointer rests on a row before its card shows.
const SHOW_AFTER: Duration = Duration::from_millis(220);
/// How long the pointer rests on another row before its card replaces
/// the open one.
const SWITCH_AFTER: Duration = Duration::from_millis(100);
/// How long a card stays once the pointer leaves, so it can reach it.
const HIDE_AFTER: Duration = Duration::from_millis(250);
const CARD_WIDTH: f32 = 316.;
/// The size of the faint details on cards and menus.
pub(super) const META: f32 = 12.;

/// What a card or menu can do to a session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Act {
    Open,
    CopyId,
    CopyCwd,
    Approve(String),
    Deny(String),
    /// A question and the option chosen.
    Answer(String, usize),
    /// Stop the turn of this id.
    Stop(String),
    Archive,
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
            Act::CopyId => "copy-id".into(),
            Act::CopyCwd => "copy-cwd".into(),
            Act::Approve(_) => "approve".into(),
            Act::Deny(_) => "deny".into(),
            Act::Answer(_, i) => format!("answer-{i}"),
            Act::Stop(_) => "stop".into(),
            Act::Archive => "archive".into(),
            Act::Rename => "rename".into(),
            Act::Read => "read".into(),
            Act::Unread => "unread".into(),
        }
    }

    /// Whether the server refuses the action from a client without
    /// control.
    fn needs_control(&self) -> bool {
        !matches!(
            self,
            Act::Open | Act::CopyId | Act::CopyCwd | Act::Rename | Act::Read | Act::Unread
        )
    }
}

/// The hover card that shows, and what lasts only as long as it does.
pub(super) struct Card {
    key: Key,
    /// Whether the pointer is on the card.
    hovered: bool,
    pub(super) context: Option<ev_gui::WeakEntity<crate::question::QuestionContext>>,
    context_changed: Option<ev_gui::Subscription>,
}

impl Card {
    pub(super) fn new(key: Key) -> Self {
        Self {
            key,
            hovered: false,
            context: None,
            context_changed: None,
        }
    }
}

/// Who has control of `s`, when acting takes it from another client.
fn takes(s: &SessionInfo, client: &Client) -> Option<&'static str> {
    (!s.controller.is_empty() && s.controller != client.id()).then(|| who(&s.controller))
}

pub(super) enum MenuMode {
    Session,
    Projects,
}

impl Root {
    /// The pointer entered or left a session's row: its card shows after
    /// a rest, or at once when another card already shows.
    pub(super) fn hovered(&mut self, key: Key, on: bool, cx: &mut Context<Self>) {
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
        if self.menu.is_some() || self.shows_card(&key) {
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
                    && root.card.as_ref().is_none_or(|card| !card.hovered)
                    && !root.context_open(cx)
                {
                    root.card = Some(Card::new(key));
                    root.armed = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the card of session `key` shows.
    pub(super) fn shows_card(&self, key: &Key) -> bool {
        self.card.as_ref().is_some_and(|card| card.key == *key)
    }

    pub(super) fn question_context(
        &self,
        cx: &App,
    ) -> Option<ev_gui::Entity<crate::question::QuestionContext>> {
        self.card
            .as_ref()?
            .context
            .as_ref()?
            .upgrade()
            .filter(|context| context.read(cx).is_open())
    }

    fn context_open(&self, cx: &App) -> bool {
        self.question_context(cx).is_some()
    }

    fn hide_card_later(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIDE_AFTER).await;
            let _ = this.update(cx, |root, cx| {
                if root
                    .card
                    .as_ref()
                    .is_some_and(|card| !card.hovered && root.hover.as_ref() != Some(&card.key))
                    && !root.context_open(cx)
                {
                    root.hide_card(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn hide_card(&mut self, cx: &mut Context<Self>) {
        self.card = None;
        self.armed = None;
        cx.notify();
    }

    /// Opens the context menu of a row where the pointer is.
    pub(super) fn open_menu(&mut self, key: Key, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu_mode = MenuMode::Session;
        self.menu = Some((key, at));
        self.hide_card(cx);
    }

    /// Runs `act` on session `key`. An action that takes control from
    /// another client waits for a second click, as the composer does.
    pub(super) fn act(&mut self, key: Key, act: Act, cx: &mut Context<Self>) {
        if act == Act::CopyId {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(key.1));
            self.menu = None;
            self.hide_card(cx);
            return;
        }
        if act == Act::CopyCwd {
            // unlike the id, a directory needs listing data; Details can
            // still copy a restored tab's directory from its transcript.
            let Some(s) = self.listed(&key) else { return };
            let path = session_directory(s);
            if path.is_empty() {
                return;
            }
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(path.to_string()));
            self.menu = None;
            self.hide_card(cx);
            return;
        }
        if act == Act::Archive {
            self.begin_archive(&key, cx);
            return;
        }
        let (Some(s), Some(client)) = (self.listed(&key).cloned(), self.client(&key.0)) else {
            return;
        };
        let claim = act.needs_control() && takes(&s, &client).is_some();
        if claim && !self.is_armed(&key, &act) {
            self.armed = Some((key, act));
            cx.notify();
            return;
        }
        self.armed = None;
        match act {
            Act::Open => {
                self.menu = None;
                self.hide_card(cx);
                self.navigate_session(&key, &client, cx);
            }
            Act::Rename => {
                self.menu = None;
                self.hide_card(cx);
                self.navigate_session(&key, &client, cx);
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
            act => self.send(key, act, claim, client, cx),
        }
    }

    /// Open sessions archive with their subagent tree on any machine.
    /// An archived owner's cleanup retry targets only that owner.
    pub(super) fn archive_tree(&self, key: &Key) -> Vec<(Key, SessionInfo)> {
        let all = self.entries_by_update();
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
                    Err(err) => root.report(
                        "failed",
                        "Session action failed",
                        format!("Could not {}: {err}", verb(&act)),
                        cx,
                    ),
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
    pub(super) fn applied(&mut self, key: &Key, act: &Act, cx: &mut Context<Self>) {
        if *act == Act::Archive && self.shows_card(key) {
            self.hide_card(cx);
        }
        let Some(s) = self.listed_mut(key) else {
            return;
        };
        match act {
            Act::Archive => s.status = "closed".into(),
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
        let mut status = card_status(s, now);
        let decision = self.decision(key, s, &client, cx);
        let notification = self.notification(key, s, cx);
        // the decision or notification already shows the exact request or error.
        if s.approval.is_some() || notification.is_some() {
            status.detail.clear();
        }
        let attention = decision.is_some()
            || notification.is_some()
            || matches!(
                status.tone,
                attention::Tone::Failed | attention::Tone::Waiting
            );
        let card = Self::card_panel("hover-card", cx)
            .child(heading(s, cx).flex_none())
            .child(live_status(&status, cx).flex_none())
            .children((!attention).then(|| briefing(s, cx)).flatten())
            .children(decision)
            .children(notification)
            .children((!attention).then(|| plan_progress(s, cx)).flatten())
            .child(self.card_location(key, s).flex_none());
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
                if let Some(card) = &mut root.card {
                    card.hovered = *on;
                }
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
                        let Some(card) = &mut root.card else {
                            return;
                        };
                        if card.context.as_ref() == Some(&context.downgrade()) {
                            return;
                        }
                        card.context = Some(context.downgrade());
                        card.context_changed = Some(cx.observe(&context, |_, context, cx| {
                            if !context.read(cx).is_open() {
                                Self::hide_card_later(cx);
                            }
                            cx.notify();
                        }));
                    });
                }),
            );
        }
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
        if !current_notification(s, n) {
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

    fn card_location(&self, key: &Key, s: &SessionInfo) -> Div {
        let project = self.project_label(&self.session_project_key((&key.0, s)));
        let stale = self.machine(&key.0).is_some_and(|m| !m.reachable());
        let location = if stale {
            format!("{project} · {} · offline", key.0)
        } else {
            format!("{project} · {}", key.0)
        };
        div()
            .debug_selector(|| "card-location".into())
            .pt_2()
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(META))
            .text_color(theme::muted())
            .child(div().truncate().child(location))
            .when(!s.cwd.is_empty(), |d| {
                d.child(div().truncate().child(s.cwd.clone()))
            })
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
        clickable(ev_gui::ElementId::Name(id.into()))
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

    /// The context menu, where the pointer opened it.
    pub(super) fn menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (key, at) = self.menu.clone()?;
        let s = self.listed(&key);
        if s.is_some() && matches!(self.menu_mode, MenuMode::Projects) {
            return Some(self.project_picker_menu(&key, at, cx));
        }
        let items = self.menu_actions(&key, s);
        let can_move = s.is_some() && self.can_move_project(&key);
        let (beside, merge, swap) = (key.clone(), key.clone(), key.clone());
        let mounted = self.workbench.contains(&key);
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
            .children(can_move.then(|| Self::move_project_item(cx)))
            .child(div().my_1().h(px(1.)).bg(theme::border()))
            .child(
                menu_row("open-beside".into())
                    .debug_selector(|| "tab-menu-beside".into())
                    .child(if mounted {
                        "Move Tab Beside"
                    } else {
                        "Open Beside"
                    })
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.menu = None;
                        if let Some(source) = root
                            .selected
                            .clone()
                            .filter(|source| !mounted && source != &beside)
                        {
                            root.workbench.open_right(&source, &beside);
                        } else {
                            root.workbench.beside(&beside);
                        }
                        root.select_tab(&beside, cx);
                        root.focus_composer(cx);
                    })),
            )
            .when(mounted, |menu| {
                menu.child(
                    menu_row("merge-pane".into())
                        .debug_selector(|| "tab-menu-merge".into())
                        .child("Merge Pane (Keep Tabs)")
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.menu = None;
                            root.select_tab(&merge, cx);
                            root.collapse_auxiliary(cx);
                        })),
                )
                .child(
                    menu_row("swap-panes".into())
                        .debug_selector(|| "tab-menu-swap".into())
                        .child("Swap Panes")
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.menu = None;
                            root.select_tab(&swap, cx);
                            root.swap_companion(cx);
                        })),
                )
            })
            .child(Self::menu_next(cx))
            .children(
                s.is_some_and(|s| s.status == SESSION_CLOSED && s.damaged.is_empty())
                    .then(|| Self::menu_delete(&key, cx)),
            );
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

    fn move_project_item(cx: &mut Context<Self>) -> AnyElement {
        menu_row("move-project".into())
            .debug_selector(|| "session-menu-move-project".into())
            .child("Move to project...")
            .on_click(cx.listener(|root, _, _, cx| {
                root.menu_mode = MenuMode::Projects;
                cx.notify();
            }))
            .into_any_element()
    }

    fn retry_project_move_item(&self, key: &Key, cx: &mut Context<Self>) -> Option<AnyElement> {
        let request = self.project_moves.get(key)?.clone();
        let key = key.clone();
        Some(
            menu_row("retry-project-move".into())
                .debug_selector(|| "retry-project-move".into())
                .child("Retry previous move...")
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.menu = None;
                    // a late response may have already reconciled the rendered retry.
                    if root.project_moves.get(&key) == Some(&request) {
                        root.drop_project_session(&key, &request.project_id, cx);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn project_picker_menu(
        &self,
        key: &Key,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let targets = self.move_project_targets(key);
        let menu = div()
            .id("project-picker")
            .occlude()
            .w(px(260.))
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
            .child(
                menu_row("move-project-back".into())
                    .child("Back")
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.menu_mode = MenuMode::Session;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(theme::muted())
                    .child("Move to project"),
            )
            .children(self.retry_project_move_item(key, cx))
            .child(
                div()
                    .id("move-project-targets")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(targets.is_empty().then(|| {
                        div()
                            .px_2()
                            .py_1()
                            .child("No available projects on this machine")
                    }))
                    .children(targets.into_iter().map(|project| {
                        let key = key.clone();
                        let id = project.id.clone();
                        let selector = format!("move-project/{id}");
                        menu_row(selector.clone())
                            .debug_selector(move || selector.clone())
                            .child(div().truncate().child(project.name.clone()))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                root.menu = None;
                                root.drop_project_session(&key, &id, cx);
                                cx.notify();
                            }))
                    })),
            )
            .child(
                menu_row("move-project-dismiss".into())
                    .child("Dismiss")
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.menu = None;
                        cx.notify();
                    })),
            );
        deferred(
            anchored()
                .position(at)
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .with_priority(2)
        .into_any_element()
    }

    fn menu_actions(
        &self,
        key: &Key,
        s: Option<&SessionInfo>,
    ) -> Vec<Option<(Act, Icon, String, &'static str)>> {
        let copy = Some((Act::CopyId, Icon::Copy, "Copy Session ID".into(), ""));
        let Some(s) = s else { return vec![copy] };
        let mut items: Vec<Option<(Act, Icon, String, &'static str)>> = vec![
            Some((Act::Open, Icon::ArrowUpRight, "Open".into(), "")),
            Some((Act::Rename, Icon::Pencil, "Rename".into(), "")),
            copy,
            Some((
                Act::CopyCwd,
                Icon::Folder,
                "Copy Session Directory".into(),
                "",
            )),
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
        let unavailable = act == Act::CopyCwd
            && self
                .listed(key)
                .is_none_or(|s| session_directory(s).is_empty());
        let id = format!("menu/{}/{}/{}", key.0, key.1, act.name());
        let key = key.clone();
        let label = if armed {
            format!("{label}: click again to take control")
        } else {
            label
        };
        menu_row(id)
            .when(act == Act::CopyCwd, |row| {
                row.debug_selector(|| "copy-session-directory".into())
            })
            .when(unavailable, |b| {
                b.opacity(0.5).cursor_default().tooltip(|_, cx| {
                    cx.new(|_| crate::cards::Tip("Session directory unavailable"))
                        .into()
                })
            })
            .when(!busy && !unavailable, |b| {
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
        .child(crate::perf::animate(
            BoundedCard(card),
            "session-card-entrance",
            Animation::new(Duration::from_millis(120)).with_easing(ease_out_quint()),
            |card, delta| BoundedCard(card.0.opacity(0.85 + 0.15 * delta)),
        ));
    div()
        .absolute()
        .top(px(-6.))
        .right(px(-18.))
        .child(deferred(anchored).with_priority(1))
        .into_any_element()
}

/// The panel scrolls as a whole; disclosures never increase its height.
#[derive(ev_gui::IntoElement)]
struct BoundedCard(Stateful<Div>);

impl ev_gui::RenderOnce for BoundedCard {
    fn render(self, window: &mut ev_gui::Window, _: &mut App) -> impl IntoElement {
        self.0
            .max_h((window.viewport_size().height - px(theme::BAR + 24.)).max(px(0.)))
            .min_h_0()
            .overflow_y_scroll()
    }
}

fn menu_row(id: String) -> Stateful<Div> {
    clickable(ev_gui::ElementId::Name(id.into()))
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

/// The session's title, without the management metadata of its menu.
fn heading(s: &SessionInfo, cx: &App) -> Div {
    let title = match s.display_title() {
        "" => "No input yet",
        title => title,
    };
    div()
        .debug_selector(|| "card-title".into())
        .font_weight(FontWeight::SEMIBOLD)
        .line_clamp(2)
        .child(clamp(title, FontWeight::SEMIBOLD, 13., 2, cx))
}

/// Generated prose never decides whether the card asks for attention.
fn card_status(s: &SessionInfo, now: ev_protocol::Time) -> attention::Status {
    let mut facts = attention::Facts::of(s);
    facts.blocked = None;
    attention::status(&facts, now)
}

fn live_status(status: &attention::Status, cx: &App) -> Div {
    let (dot, color) = attention::tone_colors(status.tone);
    let running = status.tone == attention::Tone::Running;
    let idle = status.tone == attention::Tone::Idle;
    let text = if running {
        status.detail.clone()
    } else if idle && !status.detail.is_empty() {
        let detail = status.detail.strip_prefix("since ").map_or_else(
            || status.detail.clone(),
            |time| format!("last turn finished {time}"),
        );
        format!("{} · {detail}", status.word)
    } else {
        status.word.to_string()
    };
    let mut row = div()
        .debug_selector(|| "card-live".into())
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(META))
        .text_color(if running { theme::muted() } else { color })
        .children(dot.map(|color| div().flex_none().size(px(5.)).rounded_full().bg(color)))
        .child(div().min_w_0().truncate().child(text));
    if !running && !idle && !status.detail.is_empty() {
        row = div().flex().flex_col().gap_1().child(row).child(
            div()
                .debug_selector(|| {
                    if status.tone == attention::Tone::Failed {
                        "card-failure"
                    } else {
                        "card-detail"
                    }
                    .into()
                })
                .text_size(px(META))
                .text_color(theme::muted())
                .line_clamp(3)
                .child(clamp(&status.detail, FontWeight::NORMAL, META, 3, cx)),
        );
    }
    row
}

fn briefing_text(s: &SessionInfo) -> Option<&str> {
    let human = s
        .meta
        .as_ref()
        .and_then(|m| m.description.as_ref())
        .map(|d| d.text.as_str());
    let label = s.label.as_ref();
    [
        human,
        label.map(|l| l.briefing.as_str()),
        label.map(|l| l.description.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|text| !text.is_empty())
}

fn briefing(s: &SessionInfo, cx: &App) -> Option<Div> {
    let text = briefing_text(s)?;
    Some(
        div()
            .debug_selector(|| "card-briefing".into())
            .text_color(theme::text())
            .line_clamp(2)
            .child(clamp(text, FontWeight::NORMAL, 13., 2, cx)),
    )
}

/// A plan can span turns; it is not a live activity claim.
fn plan_progress(s: &SessionInfo, cx: &App) -> Option<Div> {
    let plan = s.plan.as_ref().filter(|p| !p.steps.is_empty())?;
    let done = plan.steps.iter().filter(|s| s.status == STEP_DONE).count();
    let current = plan.steps.iter().position(|s| s.status == STEP_IN_PROGRESS);
    let next = plan.steps.iter().position(|s| s.status == STEP_PENDING);
    let (heading, index) = if let Some(index) = current {
        ("Current step", Some(index))
    } else if let Some(index) = next {
        ("Up next", Some(index))
    } else {
        ("Plan", None)
    };
    let progress = format!("{done} of {} steps completed", plan.steps.len());
    Some(
        div()
            .debug_selector(|| "card-plan".into())
            .flex_none()
            .p_2()
            .rounded(px(6.))
            .bg(theme::code_bg())
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .debug_selector(|| "card-plan-heading".into())
                    .text_size(px(11.))
                    .text_color(theme::muted())
                    .child(heading),
            )
            .children(index.map(|i| {
                div()
                    .debug_selector(|| "card-plan-step".into())
                    .line_clamp(2)
                    .child(clamp_width(
                        &plan.steps[i].text,
                        FontWeight::NORMAL,
                        13.,
                        2,
                        px(CARD_WIDTH - 44.),
                        cx,
                    ))
            }))
            .child(
                div()
                    .debug_selector(|| "card-plan-progress".into())
                    .text_size(px(META))
                    .text_color(theme::muted())
                    .child(progress),
            ),
    )
}

/// The inbox may lag the listing or retain a previous turn's verdict.
fn current_notification(s: &SessionInfo, n: &ev_client::Notification) -> bool {
    if matches!(s.status.as_str(), SESSION_RUNNING | SESSION_CLOSED) {
        return false;
    }
    let Some(end) = &s.ended else { return false };
    if n.updated < end.time {
        return false;
    }
    match n.kind.as_str() {
        "failed" => {
            s.failed()
                && n.state.strip_prefix("ended:").is_some_and(|turn| {
                    if end.turn.is_empty() {
                        turn.parse::<ev_protocol::Time>().ok() == Some(end.time)
                    } else {
                        turn == end.turn
                    }
                })
        }
        "jev" => n
            .jev
            .as_ref()
            .is_some_and(|v| !v.turn.is_empty() && v.turn == end.turn),
        _ => false,
    }
}

/// `text` as it fits in `lines` wrapped lines of the card, its last line
/// cut with an ellipsis when it runs over. ev-gui's own ellipsis budgets
/// `lines` full widths, which word wrapping never fills, so the clamp
/// would hide it.
fn clamp(text: &str, weight: FontWeight, size: f32, lines: usize, cx: &App) -> SharedString {
    // the panel's padding and border on both sides.
    clamp_width(text, weight, size, lines, px(CARD_WIDTH - 26.), cx)
}

fn clamp_width(
    text: &str,
    weight: FontWeight,
    size: f32,
    lines: usize,
    width: Pixels,
    cx: &App,
) -> SharedString {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = normalized.as_str();
    let font = Font {
        weight,
        ..ev_gui::font(theme::SANS)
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

fn session_directory(s: &SessionInfo) -> &str {
    s.pod
        .as_ref()
        .map_or(s.cwd.as_str(), |pod| pod.workspace(&s.cwd))
}

fn verb(act: &Act) -> &'static str {
    match act {
        Act::Approve(_) => "approve",
        Act::Deny(_) => "deny",
        Act::Answer(..) => "answer the question",
        Act::Stop(_) => "stop the turn",
        Act::Open
        | Act::CopyId
        | Act::CopyCwd
        | Act::Archive
        | Act::Rename
        | Act::Read
        | Act::Unread => "do that",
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
        // these act locally, or as `begin_archive` does, before `send`.
        Act::Open
        | Act::CopyId
        | Act::CopyCwd
        | Act::Archive
        | Act::Rename
        | Act::Read
        | Act::Unread => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{Bounds, Entity, Render, TestAppContext, VisualTestContext, Window};

    use crate::root::Seen;
    use crate::root::fixture::{at, listing, session};

    #[ev_gui::test]
    fn copy_session_id_is_local_and_targets_the_clicked_inactive_session(cx: &mut TestAppContext) {
        let root = cx.new(|cx| crate::root::fixture::root(Seen::new(at(150)), cx));
        root.update(cx, |root, cx| {
            let key = ("offline".into(), "0123456789abcdef0123456789abcdef".into());
            root.selected = Some(("other".into(), "ffffffffffffffffffffffffffffffff".into()));
            root.menu = Some((key.clone(), ev_gui::point(px(0.), px(0.))));
            assert!(
                root.menu(cx).is_some(),
                "an unlisted tab still has a local menu"
            );
            let action = root
                .menu_actions(&key, None)
                .into_iter()
                .flatten()
                .find(|(_, _, label, _)| label == "Copy Session ID")
                .expect("session menu offers a local copy action")
                .0;
            assert!(!action.needs_control());
            root.sending.insert((key.clone(), Act::Archive));
            root.act(key.clone(), action, cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(key.1.as_str())
            );
            assert!(root.menu.is_none());
            assert_eq!(root.selected.as_ref().unwrap().0, "other");
            assert_eq!(root.sending.len(), 1, "copy sends no RPC");
            assert!(root.armed.is_none());
        });
    }

    #[ev_gui::test]
    fn copy_session_directory_uses_clicked_workspace_without_control(cx: &mut TestAppContext) {
        let root = cx.new(|cx| crate::root::fixture::root(Seen::new(at(150)), cx));
        root.update(cx, |root, cx| {
            let key = ("remote-host".into(), format!("{:032x}", 2));
            root.selected = Some(("other".into(), "other-session".into()));
            for (cwd, pod, expected) in [
                (
                    "/remote/project with spaces/東京",
                    None,
                    "/remote/project with spaces/東京",
                ),
                (
                    "/server/volume",
                    Some("/home/worker/work"),
                    "/home/worker/work",
                ),
                ("/remote/fallback", Some(""), "/remote/fallback"),
                ("", Some("/home/worker/work"), "/home/worker/work"),
                ("", None, "unchanged"),
            ] {
                let mut s = session(2);
                s.cwd = cwd.into();
                s.controller = "another-client".into();
                s.pod = pod.map(|workspace| ev_protocol::SessionPod {
                    workspace: workspace.into(),
                    ..Default::default()
                });
                let mut machines = listing(std::iter::once(s));
                machines[0].server.machine = "remote-host".into();
                machines[0].server.local = false;
                root.machines = Ok(machines);
                let actions: Vec<_> = root
                    .menu_actions(&key, root.listed(&key))
                    .into_iter()
                    .flatten()
                    .collect();
                let i = actions
                    .iter()
                    .position(|(_, _, label, _)| label == "Copy Session Directory")
                    .expect("directory action remains present");
                assert_eq!(actions[i - 1].2, "Copy Session ID");
                let action = actions[i].0.clone();
                assert!(!action.needs_control());
                cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("unchanged".into()));
                root.menu = Some((key.clone(), ev_gui::point(px(0.), px(0.))));
                root.act(key.clone(), action, cx);
                assert_eq!(
                    cx.read_from_clipboard().unwrap().text().as_deref(),
                    Some(expected)
                );
                assert!(root.sending.is_empty(), "copy sends no RPC");
                assert!(root.armed.is_none());
                assert_eq!(root.selected.as_ref().unwrap().0, "other");
                if expected != "unchanged" {
                    assert!(root.menu.is_none());
                }
            }
            let actions: Vec<_> = root
                .menu_actions(&key, None)
                .into_iter()
                .flatten()
                .collect();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].0, Act::CopyId);
        });
    }

    #[ev_gui::test]
    fn archived_managed_session_can_retry_cleanup(cx: &mut TestAppContext) {
        let root = cx.new(|cx| {
            let mut root = crate::root::fixture::root(Seen::new(at(150)), cx);
            let mut s = session(2);
            s.status = SESSION_CLOSED.into();
            s.workspace = Some(ev_protocol::WorkspaceIntent::default());
            root.machines = Ok(listing(std::iter::once(s)));
            root
        });
        root.update(cx, |root, _| {
            let key = ("mac".into(), format!("{:032x}", 2));
            assert_eq!(
                root.archive_tree(&key).len(),
                1,
                "archived roots remain retryable"
            );
            let actions: Vec<_> = root
                .menu_actions(&key, root.listed(&key))
                .into_iter()
                .flatten()
                .map(|(act, _, _, _)| act)
                .collect();
            assert!(actions.contains(&Act::Archive));
        });
    }

    #[ev_gui::test]
    fn archive_retry_targets_only_owner_but_ordinary_archive_keeps_tree(cx: &mut TestAppContext) {
        let root = cx.new(|cx| crate::root::fixture::root(Seen::new(at(150)), cx));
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

    #[ev_gui::test]
    fn archive_cleanup_menu_follows_folded_lifecycle(cx: &mut TestAppContext) {
        let root = cx.new(|cx| crate::root::fixture::root(Seen::new(at(150)), cx));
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
                        .menu_actions(&key, Some(&s))
                        .into_iter()
                        .flatten()
                        .map(|(act, _, _, _)| act)
                        .collect();
                    assert_eq!(
                        actions.contains(&Act::Archive),
                        !complete,
                        "keep={keep_workspace}, complete={complete}"
                    );
                }
            }
        });
    }

    struct CardView(Entity<Root>);

    struct MenuView(Entity<Root>);

    impl Render for MenuView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .children(self.0.update(cx, |root, cx| root.menu(cx)))
        }
    }

    #[ev_gui::test]
    fn unavailable_directory_menu_click_keeps_clipboard_and_menu(cx: &mut TestAppContext) {
        let root = cx.new(|cx| {
            let mut root = crate::root::fixture::root(Seen::new(at(150)), cx);
            let mut s = session(2);
            s.cwd.clear();
            root.machines = Ok(listing(std::iter::once(s)));
            root.menu = Some((
                ("mac".into(), format!("{:032x}", 2)),
                ev_gui::point(px(10.), px(10.)),
            ));
            root
        });
        let (_, cx) = cx.add_window_view(|_, _| MenuView(root.clone()));
        cx.update(|window, cx| {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("unchanged".into()));
            window.draw(cx).clear();
        });
        let bounds = cx
            .debug_bounds("copy-session-directory")
            .expect("disabled action stays visible");
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("unchanged")
            );
            root.read_with(cx, |root, _| {
                assert!(root.menu.is_some());
                assert!(root.armed.is_none());
                assert!(root.sending.is_empty());
            });
        });
    }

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

    fn fixture(cx: &mut TestAppContext, s: SessionInfo) -> &mut VisualTestContext {
        let root = cx.new(|cx| {
            let mut root = crate::root::fixture::root(Seen::new(at(150)), cx);
            root.machines = Ok(listing(std::iter::once(s)));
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

    fn detailed_session(steps: &serde_json::Value) -> SessionInfo {
        let mut s = session(2);
        s.plan = Some(
            serde_json::from_value(serde_json::json!({
                "title": "Ship", "steps": steps,
            }))
            .unwrap(),
        );
        s
    }

    #[ev_gui::test]
    fn compact_plan_and_briefing_coexist(cx: &mut TestAppContext) {
        let mut s = detailed_session(&serde_json::json!([
            {"text": "Pending", "status": "pending"},
            {"text": "Done", "status": "done"},
            {"text": "Current", "status": "in_progress"}
        ]));
        s.label = Some(
            serde_json::from_value(serde_json::json!({"briefing": "Useful context"})).unwrap(),
        );
        let cx = fixture(cx, s);
        let content = content(cx);
        for selector in [
            "card-live",
            "card-briefing",
            "card-plan-heading",
            "card-plan-step",
            "card-plan-progress",
            "card-location",
        ] {
            inside(
                content,
                cx.debug_bounds(selector).expect(selector),
                selector,
            );
        }
    }

    #[ev_gui::test]
    fn compact_plan_handles_pending_and_completed(cx: &mut TestAppContext) {
        for status in ["pending", "done"] {
            let s = detailed_session(&serde_json::json!([{"text": "One step", "status": status}]));
            let cx = fixture(cx, s);
            assert!(cx.debug_bounds("card-plan-heading").is_some());
            assert_eq!(
                cx.debug_bounds("card-plan-step").is_some(),
                status == "pending"
            );
            assert!(cx.debug_bounds("card-plan-progress").is_some());
        }
    }

    #[ev_gui::test]
    fn compact_plan_long_text_is_bounded(cx: &mut TestAppContext) {
        for text in [
            "unbroken".repeat(100),
            "日本語の進捗を確認しています ".repeat(30),
        ] {
            let s = detailed_session(&serde_json::json!([{"text": text, "status": "in_progress"}]));
            let cx = fixture(cx, s);
            let bounds = cx.debug_bounds("card-plan-step").expect("step");
            inside(content(cx), bounds, "card-plan-step");
            assert!(bounds.size.height <= px(40.));
        }
    }

    #[ev_gui::test]
    fn location_remains_reachable_in_short_window(cx: &mut TestAppContext) {
        let mut s = detailed_session(
            &serde_json::json!([{"text": "A long current step ".repeat(30), "status": "in_progress"}]),
        );
        s.label = Some(
            serde_json::from_value(serde_json::json!({"briefing": "A long briefing ".repeat(40)}))
                .unwrap(),
        );
        let cx = fixture(cx, s);
        cx.simulate_resize(ev_gui::size(px(780.), px(180.)));
        cx.redraw();
        let panel = cx.debug_bounds("session-card").expect("card");
        let before = cx.debug_bounds("card-location").expect("location");
        assert!(before.bottom() > panel.bottom());
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: panel.center(),
            delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(0.), px(-1000.))),
            modifiers: ev_gui::Modifiers::default(),
            touch_phase: ev_gui::TouchPhase::Moved,
        });
        cx.redraw();
        let after = cx
            .debug_bounds("card-location")
            .expect("location after scroll");
        assert!(after.top() < before.top());
        inside(panel, after, "location after scroll");
    }

    #[test]
    fn human_description_precedes_generated_context() {
        let mut s = session(2);
        s.meta = Some(
            serde_json::from_value(serde_json::json!({"description": {"text": "Human context"}}))
                .unwrap(),
        );
        s.label = Some(
            serde_json::from_value(serde_json::json!({"briefing": "Generated context"})).unwrap(),
        );
        assert_eq!(briefing_text(&s), Some("Human context"));
        s.meta = None;
        assert_eq!(briefing_text(&s), Some("Generated context"));
    }

    #[ev_gui::test]
    fn briefing_shows_without_metadata_or_plan_steps(cx: &mut TestAppContext) {
        let mut s = session(2);
        s.plan.as_mut().unwrap().steps.clear();
        s.label = Some(
            serde_json::from_value(serde_json::json!({
                "briefing": "The layouts are implemented. Checking them live."
            }))
            .unwrap(),
        );
        let cx = fixture(cx, s);
        let content = content(cx);
        for selector in ["card-briefing", "card-live"] {
            inside(
                content,
                cx.debug_bounds(selector).expect(selector),
                selector,
            );
        }
        assert!(cx.debug_bounds("card-meta-0").is_none());
        assert!(cx.debug_bounds("card-summary").is_none());
        assert!(
            cx.debug_bounds("card-plan").is_none(),
            "a plan without steps draws nothing"
        );
        assert!(
            cx.debug_bounds("card-live").unwrap().bottom()
                <= cx.debug_bounds("card-briefing").unwrap().top()
        );
    }

    #[ev_gui::test]
    fn decisions_and_failures_replace_generated_briefing(cx: &mut TestAppContext) {
        for i in [0, 1, 11] {
            let mut s = session(i);
            s.id = format!("{:032x}", 2);
            if i == 11 {
                s.ended.as_mut().unwrap().error = "Verification failed: exit status 1".into();
            }
            s.label = Some(
                serde_json::from_value(serde_json::json!({
                    "briefing": "Everything is ready.", "state": "done"
                }))
                .unwrap(),
            );
            let cx = fixture(cx, s);
            assert!(cx.debug_bounds("card-briefing").is_none());
            assert!(cx.debug_bounds("card-plan").is_none());
            assert!(cx.debug_bounds("card-live").is_some());
            if i == 11 {
                assert!(
                    cx.debug_bounds("card-failure").is_some(),
                    "failure is visible without inbox state"
                );
            }
        }
    }

    #[ev_gui::test]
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

    #[ev_gui::test]
    fn card_text_stays_within_content_width_and_line_limits(cx: &mut TestAppContext) {
        for text in [
            "Short text".into(),
            "A long title and summary with many words ".repeat(20),
            "unbroken".repeat(100),
            "Multiline briefing\nwith many words\n".repeat(20),
            "日本語の進捗を確認しています ".repeat(30),
        ] {
            let mut s = session(2);
            s.plan.as_mut().unwrap().steps.clear();
            s.title = text.clone();
            s.cwd = format!("/workspace/{}", "unbroken".repeat(60));
            s.model = "model".repeat(80);
            s.label = Some(serde_json::from_value(serde_json::json!({"briefing": text})).unwrap());
            let cx = fixture(cx, s);
            let content = content(cx);
            for (selector, lines) in [("card-title", 2.), ("card-briefing", 2.), ("card-live", 1.)]
            {
                let bounds = cx.debug_bounds(selector).expect("text rendered");
                inside(content, bounds, selector);
                let limit = if text == "Short text" { 1. } else { lines };
                assert!(
                    bounds.size.height <= px(20. * limit),
                    "{selector}: {bounds:?}"
                );
                if text.contains("many words")
                    && (selector == "card-briefing"
                        || (selector == "card-title" && !text.contains('\n')))
                {
                    assert!(bounds.size.height > px(20.), "{selector} must still wrap");
                }
            }
        }
    }

    #[test]
    fn generated_state_never_overrides_live_card_status() {
        let mut s = session(2);
        s.label = Some(
            serde_json::from_value(serde_json::json!({
                "state": "blocked", "next": "An obsolete blocker", "briefing": "Old progress"
            }))
            .unwrap(),
        );
        s.ended.as_mut().unwrap().status = "error".into();
        assert_eq!(card_status(&s, at(0)).tone, attention::Tone::Running);
        s.status = SESSION_IDLE.into();
        s.ended.as_mut().unwrap().status = "done".into();
        assert_eq!(card_status(&s, at(0)).tone, attention::Tone::Idle);
    }

    #[test]
    fn notifications_must_belong_to_the_finished_work() {
        let mut s = session(2);
        let mut n = crate::notify::tests::note("session/2", "ended:t", 0);
        n.kind = "failed".into();
        n.updated = at(0);
        s.ended.as_mut().unwrap().status = "error".into();
        s.ended.as_mut().unwrap().turn = "t".into();
        assert!(
            !current_notification(&s, &n),
            "a new turn supersedes the previous failure"
        );
        s.status = SESSION_IDLE.into();
        assert!(current_notification(&s, &n));
        n.state = "ended:newer-turn".into();
        assert!(
            !current_notification(&s, &n),
            "a later notification still needs the same failed turn"
        );
        n.state = "ended:t".into();
        n.updated = at(100);
        assert!(
            !current_notification(&s, &n),
            "old failure cannot replace the current error"
        );
        n.updated = at(0);
        s.ended.as_mut().unwrap().status = "done".into();
        assert!(!current_notification(&s, &n));
        n.kind = "jev".into();
        n.jev = Some(serde_json::from_value(serde_json::json!({"turn": "old"})).unwrap());
        assert!(!current_notification(&s, &n));
        s.ended.as_mut().unwrap().turn = "old".into();
        assert!(current_notification(&s, &n));
        s.status = SESSION_CLOSED.into();
        assert!(!current_notification(&s, &n));
    }

    #[test]
    fn legacy_failure_notifications_match_the_exact_end_time() {
        let mut s = session(11);
        let mut n = crate::notify::tests::note("session/11", "", 0);
        n.kind = "failed".into();
        n.updated = at(0);
        n.state = format!("ended:{}", s.ended.as_ref().unwrap().time.to_rfc3339());
        assert!(current_notification(&s, &n));
        s.ended.as_mut().unwrap().time = at(1);
        assert!(!current_notification(&s, &n));
    }

    #[test]
    fn subagent_menus_offer_no_read_toggle() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| crate::root::fixture::root(Seen::new(at(0)), cx));
        let reads = |s: &SessionInfo, cx: &mut TestAppContext| {
            root.update(cx, |root, _| {
                root.menu_actions(&("mac".into(), s.id.clone()), Some(s))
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
