//! The panel under the menu bar item: this machine's assistant in a card,
//! with the feed and the composer every conversation has.
//!
//! It is a [`Desk`] of its own over the same source, which keeps no records.
//! Its window is as large as the card can get and otherwise clear, and never
//! changes size: the card grows inside it, so each step is one ordinary
//! frame and the edge, the box and the words move together. What belongs in
//! a real window (a file, another session, a setting) goes to the main one
//! as an [`Act`].

use ev_draw::color::{Paint, PaletteIndex, Rgba};
use ev_host::Time;
use ev_live::SessionKey;
use ev_ui::{Align, Edges, Id, Role, Shadow, Sizing, Style, SurfaceView, Theme, Ui, ViewResponse};

use crate::app::Desk;
use crate::assistant_ops::LOCAL;
use crate::chrome::composer::join;
use crate::chrome::controls::{self, Button, IconButton, Kind};
use crate::feed::copy::FeedClipboard;
use crate::feed::{FeedList, FeedPrepare};
use crate::icons::{self, Icon};
use crate::keys::Action;
use crate::pane_ops::pane_scope;
use crate::panes::Resource;
use crate::theme::{role, slots, space};

/// The card.
const WIDTH: f32 = 400.0;
const MAX_HEIGHT: f32 = 640.0;
const HEADER: f32 = 44.0;
const RADIUS: f32 = 18.0;
/// The least room for the messages, which the words of an empty
/// conversation fill.
const LEAST: f32 = 132.0;
/// Room beside the text; the box has half of it.
pub(crate) const EDGE: f32 = 24.0;
/// The clear border of the window: room for the shadow.
pub(crate) const MARGIN: f32 = 32.0;
pub(crate) const TOP: f32 = 6.0;
/// The size of the window.
pub(crate) const SIZE: (f32, f32) = (WIDTH + 2.0 * MARGIN, TOP + MAX_HEIGHT + MARGIN + space::S16);
const SHADOW: Shadow = Shadow {
    paint: Paint::Indexed {
        index: PaletteIndex(role::SHADOW),
        alpha: 255,
    },
    blur: 28.0,
    y: 10.0,
};

/// What the panel leaves to the main window.
pub(crate) enum Act {
    Hide,
    /// The menu of the menu bar item.
    Menu,
    /// What needs a whole window: it is done in the main one, on this
    /// session when there is one.
    Main(Option<SessionKey>, Job),
    /// The reader has seen the session up to this time.
    Seen(SessionKey, i64),
}

/// What the main window does for the panel.
pub(crate) type Job = Box<dyn FnOnce(&mut Desk)>;

impl Act {
    pub(crate) fn run(action: Action) -> Self {
        Act::Main(None, Box::new(move |desk| desk.run(action)))
    }
}

/// A height that follows where it should be as a critically damped spring:
/// it starts at once, never overshoots, and takes a new end while it moves,
/// as an answer that streams gives it, without a jump in its speed.
#[derive(Debug, Default)]
struct Spring {
    at: f32,
    speed: f32,
    /// The last step, while it moves.
    seen: Option<Time>,
}

/// How stiff the spring is: nine tenths of the way in 150 ms.
const STIFF: f32 = 26.0;

impl Spring {
    /// Moves toward `to`; whether another step is needed.
    fn step(&mut self, to: f32, now: Time, still: bool) -> bool {
        let gap = self.at - to;
        if still || (gap.abs() < 0.25 && self.speed.abs() < 8.0) {
            (self.at, self.speed, self.seen) = (to, 0.0, None);
            return false;
        }
        // the first frame of a move shows it already moving. A frame that
        // came late covers its time, but not a pause of the whole window
        let elapsed = self.seen.map_or(1.0 / 120.0, |seen| {
            now.since(seen).as_secs_f32().clamp(0.0, 0.05)
        });
        self.seen = Some(now);
        let pull = self.speed + STIFF * gap;
        let fade = (-STIFF * elapsed).exp();
        self.at = to + (gap + pull * elapsed) * fade;
        self.speed = (self.speed - STIFF * pull * elapsed) * fade;
        true
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    acts: Vec<Act>,
    /// The conversation is asked for once its server says it has one.
    wants: bool,
    /// The room of the messages, as the card shows it now.
    height: Spring,
    /// It has shown a conversation, whose height the next change starts at.
    placed: bool,
    /// The room the messages asked for since the panel came on screen: it
    /// opens on the last exchange, and an answer the reader replies to does
    /// not fold away under the reply.
    room: f32,
    /// The height of a card that fills the window, which a low screen cuts.
    most: f32,
    /// The composer as the last frame laid it out.
    composer: f32,
    /// The window is on screen.
    shown: bool,
}

impl Panel {
    pub(crate) fn act(&mut self, act: Act) {
        self.acts.push(act);
    }

    /// The reader sees the conversation. Until it is asked for again it is
    /// the one of the last time.
    pub(crate) fn on_screen(&self) -> bool {
        self.shown && !self.wants
    }
}

/// The clear theme of the panel's window: only the card has a fill.
pub(crate) fn clear(mut theme: Theme) -> Theme {
    theme.background = Paint::Literal(Rgba::TRANSPARENT);
    theme
}

/// The scope of a session's nodes in its page.
fn page_scope(serial: u64) -> Id {
    let tab = Id::new("tab").with(serial);
    Id::within(Id::within(tab, Id::new("resource-root")), tab)
}

/// Moves the unsent words of `key` from one window to the other: they are
/// the conversation's, and the main window keeps them through a quit. It can
/// have gone on in `key` since they were left in the session before.
pub(crate) fn move_words(from: &mut Desk, to: &mut Desk, key: &SessionKey) {
    to.give_words(key, || {
        from.take_words(key).or_else(|| {
            let left = from.earlier_chapter(key)?;
            from.take_words(&left)
        })
    });
}

/// Writes what is not sent in the panel after the main window's own draft,
/// which alone is saved. Neither box changes: the quit can be refused.
pub(crate) fn save_for_quit(panel: &Desk, main: &Desk) {
    let Some(key) = panel.panel_session() else {
        return;
    };
    let (Some(here), Some(persist)) = (panel.composer_of(&key), &main.persist) else {
        return;
    };
    let (text, mut images) = if let Some(composer) = main.composer_of(&key) {
        if composer.draft_unavailable {
            return;
        }
        (composer.unsent_text().into_owned(), composer.attach.saved())
    } else {
        let kept = main.restored.session(&key);
        if kept.draft_unavailable {
            return;
        }
        (kept.draft, kept.attachments)
    };
    persist.draft(&key, &join(&text, &here.unsent_text()));
    images.extend(here.attach.saved());
    persist.chips(&key, images);
}

impl Desk {
    /// What the panel asked of the main window since the last call.
    pub(crate) fn panel_acts(&mut self) -> Vec<Act> {
        self.panel
            .as_mut()
            .map(|panel| std::mem::take(&mut panel.acts))
            .unwrap_or_default()
    }

    /// The panel came on screen, or left it. Each time it comes it shows the
    /// session the conversation is in now, with the keyboard in its box.
    pub(crate) fn panel_shown(&mut self, shown: bool) {
        let Some(panel) = &mut self.panel else {
            return;
        };
        panel.shown = shown;
        panel.wants = shown;
        // it comes as high as it should be, and grows from there
        panel.height.seen = None;
        panel.placed = false;
        panel.room = 0.0;
        self.again = true;
    }

    /// Leaves `job` to the main window, when this is the panel: it has no
    /// room for a view, and no records of its own.
    pub(crate) fn leaves(
        &mut self,
        session: Option<&SessionKey>,
        job: impl FnOnce(&mut Desk) + 'static,
    ) -> bool {
        let Some(panel) = &mut self.panel else {
            return false;
        };
        panel.act(Act::Main(session.cloned(), Box::new(job)));
        true
    }

    /// As [`Desk::leaves`], for what is done to the session of a tab.
    pub(crate) fn tab_leaves(
        &mut self,
        index: usize,
        job: impl FnOnce(&mut Desk, usize) + 'static,
    ) -> bool {
        let key = self.tabs.get(index).map(|tab| tab.key.clone());
        let Some(key) = key.filter(|_| self.panel.is_some()) else {
            return false;
        };
        let session = key.clone();
        self.leaves(Some(&session), move |desk| {
            if let Some(index) = desk.tabs.find(&key) {
                job(desk, index);
            }
        })
    }

    /// Takes the unsent words of `key`, which the reader goes on with in the
    /// other window. Images, a mode and a picked model stay, and the words
    /// with them.
    fn take_words(&mut self, key: &SessionKey) -> Option<String> {
        let tab = self.tabs.find(key).and_then(|at| self.tabs.get_mut(at));
        let text = if let Some(tab) = tab {
            let composer = &mut tab.data.composer;
            if !composer.only_words() {
                return None;
            }
            let text = composer.field.text().to_owned();
            composer.clear_box();
            text
        } else {
            let kept = self.restored.session(key);
            if kept.draft.trim().is_empty() || !kept.attachments.is_empty() {
                return None;
            }
            self.keep_words(key, "");
            kept.draft
        };
        self.remember_draft();
        self.again = true;
        Some(text)
    }

    /// Takes the words only after checking that the destination can hold them.
    pub(crate) fn give_words(
        &mut self,
        key: &SessionKey,
        take: impl FnOnce() -> Option<String>,
    ) -> bool {
        let tab = self.tabs.find(key).and_then(|at| self.tabs.get_mut(at));
        let ready = if let Some(tab) = &tab {
            tab.data.composer.takes_words()
        } else {
            let kept = self.restored.session(key);
            !kept.draft_unavailable && kept.draft.is_empty() && kept.attachments.is_empty()
        };
        if !ready {
            return false;
        }
        let Some(text) = take() else { return false };
        if let Some(tab) = tab {
            tab.data.composer.field.set_text(&text);
        } else {
            self.keep_words(key, &text);
        }
        self.remember_draft();
        self.again = true;
        true
    }

    fn keep_words(&mut self, key: &SessionKey, text: &str) {
        if let Some(persist) = &self.persist {
            persist.draft(key, text);
        }
        self.restored.leave(key, text, false, Vec::new());
    }

    /// The session this machine's assistant is in.
    pub(crate) fn own_assistant(&self) -> Option<SessionKey> {
        let snap = self.wiring.directory().load();
        let mut all = snap.assistants.iter();
        let own = all.find(|summary| &*summary.key.machine == LOCAL)?;
        Some(own.key.clone())
    }

    fn composer_of(&self, key: &SessionKey) -> Option<&crate::chrome::composer::Composer> {
        let tab = self.tabs.get(self.tabs.find(key)?)?;
        Some(&tab.data.composer)
    }

    /// The session on screen, when a conversation is.
    pub(crate) fn panel_session(&self) -> Option<SessionKey> {
        let tab = self.panel_tab().and_then(|index| self.tabs.get(index))?;
        Some(tab.key.clone())
    }

    pub(crate) fn take_panel_job(&mut self, key: Option<SessionKey>, job: Job) {
        if let Some(key) = &key {
            self.open_session(key);
        }
        self.panel_job = Some((key, job));
        self.run_panel_job();
    }

    /// Does what the panel left to this window, once the session it is for
    /// has said what it is: its folder names its files. A job acts on what
    /// is on screen, so it is dropped if the reader went elsewhere.
    pub(crate) fn run_panel_job(&mut self) {
        use ev_live::Status;
        let Some((key, job)) = self.panel_job.take() else {
            return;
        };
        if let Some(key) = key {
            let selected = self.command_resource();
            let tab = self.tabs.find(&key).and_then(|at| self.tabs.get_mut(at));
            let Some(tab) = tab else { return };
            if selected != Some(Resource::Session(tab.serial)) {
                return;
            }
            // A live slot can arrive before the window has adopted its facts.
            // The job reads those facts (including cwd), so take them first.
            tab.data.sync_facts(self.wiring.hub());
            let status = &tab.data.facts().status;
            if matches!(status, Status::Connecting | Status::Replaying) {
                self.panel_job = Some((Some(key), job));
                return;
            }
        }
        job(self);
    }

    /// Escape that nothing in the panel took hides it.
    pub(crate) fn panel_key(&mut self, key: &ev_host::KeyEvent) {
        let escape = key.state == ev_host::KeyState::Down && key.key == ev_host::Key::Escape;
        if let Some(panel) = self.panel.as_mut().filter(|_| escape) {
            panel.act(Act::Hide);
        }
    }

    /// A press beside the card is a click elsewhere.
    pub(crate) fn panel_press(&mut self, press: &ev_host::Pointer, target: Option<Id>) {
        let beside = press.kind == ev_host::PointerKind::Down && target.is_none();
        if let Some(panel) = self.panel.as_mut().filter(|_| beside) {
            panel.act(Act::Hide);
        }
    }

    /// Whether the panel leaves `action` to the main window, or did it.
    pub(crate) fn run_panel_action(&mut self, action: Action) -> bool {
        let Some(panel) = &mut self.panel else {
            return false;
        };
        match action {
            Action::FocusComposer | Action::Search | Action::ToggleCompact => return false,
            Action::CloseTab | Action::AssistantPanel | Action::Minimize => panel.act(Act::Hide),
            // about the conversation here, not the one in the main window
            Action::ToggleDetails
            | Action::ToggleChanges
            | Action::ToggleTimeline
            | Action::ToggleFiles
            | Action::Files
            | Action::TurnContext
            | Action::Transcript
            | Action::Voice
            | Action::OpenTerminal
            | Action::NewTerminal
            | Action::EditDraft
            | Action::AssistantDetails => {
                let own = self.panel_session();
                self.leaves(own.as_ref(), move |desk| desk.run(action));
            }
            action => panel.act(Act::run(action)),
        }
        true
    }

    /// The height the messages of the panel get, and the one the card shows.
    pub(crate) fn panel_room(&mut self, index: usize) -> Option<(f32, f32)> {
        let shown = self.panel.as_ref()?.height.at.max(1.0);
        Some((self.panel_wants(index), shown))
    }

    /// How high the messages would be with nothing in motion: as high as
    /// the last exchange, until the card is as high as it gets. A reader
    /// who goes back gets all of that.
    fn panel_wants(&mut self, index: usize) -> f32 {
        let (room, most) = self.panel_words(index);
        room.clamp(LEAST, most).floor()
    }

    /// The most room the messages asked for so far, and what the card has
    /// for them now.
    fn panel_words(&mut self, index: usize) -> (f32, f32) {
        let (Some(panel), Some(tab)) = (&mut self.panel, self.tabs.get_mut(index)) else {
            return (LEAST, LEAST);
        };
        let most = (panel.most - HEADER - panel.composer).max(LEAST);
        let back = tab.data.end_below() && !tab.data.following();
        let words = if back {
            tab.data.content_extent()
        } else {
            tab.data.exchange_extent()
        };
        // far under 2^24 points once it is cut to the card
        #[allow(clippy::cast_possible_truncation)]
        let words = words.min(f64::from(most)) as f32;
        (panel.room.max(words.ceil()), most)
    }

    fn panel_tab(&self) -> Option<usize> {
        match self.command_resource() {
            Some(Resource::Session(serial)) => self.tabs.find_serial(serial),
            _ => None,
        }
    }

    pub(crate) fn declare_panel(&mut self, ui: &mut Ui) {
        self.panel_opens();
        let index = self.panel_tab();
        if let Some(panel) = &mut self.panel {
            panel.most = (ui.input().size.h - TOP - MARGIN).clamp(HEADER + LEAST, MAX_HEIGHT);
        }
        let to = index.map_or(LEAST, |index| self.panel_wants(index));
        // the messages go on under the header: a line says so
        let cut = index
            .and_then(|index| self.tabs.get(index))
            .is_some_and(|tab| tab.data.content_extent() > f64::from(to) + 1.0);
        let ready = index.is_some_and(|index| {
            let tab = self.tabs.get(index);
            tab.is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
        });
        if let Some(panel) = &mut self.panel {
            // the first conversation is there at once; it does not grow in
            let still = !panel.placed || crate::voice_ops::reduce_motion();
            // until the messages are measured they are no reason to move
            let measured = (panel.height.at - to).abs() < 0.5;
            if panel.height.step(to, ui.frame_time().now, still) {
                ui.request_frame();
            }
            panel.placed |= ready && measured;
        }
        let window = Style::column()
            .grow()
            .padding(Edges {
                top: TOP,
                ..Edges::xy(MARGIN, 0.0)
            })
            .align(Align::Start, Align::Center);
        let card = Style::column()
            .size(Sizing::Fixed(WIDTH), Sizing::FIT)
            .radius(RADIUS)
            .fill(Paint::indexed(role::BG))
            .border(1.0, Paint::indexed(role::LINE))
            .shadow(SHADOW);
        ui.container(Id::new("panel"), &window, |ui| {
            ui.control(Id::new("main"), Role::None, "", &card, |ui, _| {
                self.panel_header(ui);
                let line = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(1.0))
                    .fill(if cut {
                        Paint::indexed(role::LINE)
                    } else {
                        Paint::Literal(Rgba::TRANSPARENT)
                    });
                ui.container(Id::new("line"), &line, |_| {});
                match index {
                    Some(_) => self.panel_page(ui),
                    None => self.panel_waits(ui),
                }
            });
            if let Some(notice) = self.notice.as_ref().filter(|notice| !notice.presented) {
                crate::chrome::statusbar::window_notice(ui, &notice.text, WIDTH, &self.styles);
            }
        });
    }

    /// Opens the conversation once its server said that it has one, and
    /// again each time the panel comes back: it may be in a new session.
    fn panel_opens(&mut self) {
        let has = self.has_own_assistant();
        let Some(panel) = self.panel.as_mut().filter(|panel| panel.wants && has) else {
            return;
        };
        panel.wants = false;
        self.open_assistant_on(&LOCAL.into());
        if let Some(tab) = self.panel_tab().and_then(|index| self.tabs.get_mut(index)) {
            tab.data.follow_latest();
        }
        self.focus_selected();
    }

    fn panel_header(&mut self, ui: &mut Ui) {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(HEADER - 1.0))
            .padding(Edges {
                left: space::S16,
                right: space::S8,
                ..Edges::default()
            })
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        let (mut window, mut menu, mut stop) = (false, false, false);
        let runs = self
            .panel_tab()
            .and_then(|index| self.tabs.get(index))
            .is_some_and(|tab| tab.data.facts().running);
        ui.container(Id::new("panel-header"), &row, |ui| {
            let marks = &mut self.marks;
            icons::declare(
                ui,
                marks,
                Id::new("mark"),
                Icon::Waves,
                18.0,
                slots::WAITING,
            );
            let title = &self.styles.ui_strong;
            ui.label(Id::new("title"), ev_protocol::ASSISTANT_TITLE, title, false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            // escape hides the panel, so what runs is stopped here
            if runs {
                stop = controls::icon_button(
                    ui,
                    marks,
                    Id::new("stop"),
                    "Stop",
                    Icon::Square,
                    IconButton::CONTROL,
                );
            }
            window = controls::icon_button(
                ui,
                marks,
                Id::new("window"),
                "Open in ev",
                Icon::ExternalLink,
                IconButton::CONTROL,
            );
            menu = controls::icon_button(
                ui,
                marks,
                Id::new("menu"),
                "More",
                Icon::Ellipsis,
                IconButton::CONTROL,
            );
        });
        let index = self.panel_tab();
        if let Some(index) = index.filter(|_| stop) {
            let out = crate::chrome::composer::Outcome {
                action: Some(crate::chrome::composer::Action::Stop),
                ..Default::default()
            };
            self.composer_outcome_at(index, &out);
        }
        let act = if window {
            let shown = index.and_then(|index| self.tabs.get(index));
            Some(shown.map_or(Act::run(Action::NewSession), |tab| {
                Act::Main(Some(tab.key.clone()), Box::new(|_| {}))
            }))
        } else {
            menu.then_some(Act::Menu)
        };
        if let (Some(act), Some(panel)) = (act, &mut self.panel) {
            panel.act(act);
        }
    }

    fn panel_page(&mut self, ui: &mut Ui) {
        let Some(resource) = self.command_resource() else {
            return;
        };
        let room = self.panel.as_ref().map_or(0.0, |panel| panel.most - HEADER);
        let pane = self.panes.command();
        self.dismiss_link_menu(ui);
        let mut clipboard = FeedClipboard::default();
        ui.absolute_scope(pane_scope(pane), |ui| {
            let style = Style::column().size(Sizing::GROW, Sizing::FIT);
            ui.control(Id::new("pane-root"), Role::None, "", &style, |ui, _| {
                self.resource_page(ui, resource, WIDTH, room, &mut clipboard);
            });
        });
        self.take_feed_copy(ui, clipboard);
    }

    /// What the card says before there is a conversation.
    fn panel_waits(&mut self, ui: &mut Ui) {
        let block = Style::column()
            .size(Sizing::GROW, Sizing::Fixed(LEAST))
            .gap(space::S4)
            .align(Align::Center, Align::Center);
        let words = self.assistant_wait();
        let mut again = false;
        ui.container(Id::new("panel-waits"), &block, |ui| {
            let Some((what, why)) = words else {
                return;
            };
            ui.label(Id::new("what"), what, &self.styles.ui_medium, false);
            ui.label(Id::new("why"), why, &self.styles.label, false);
            let look = Button::new(Kind::Ghost, "Try again");
            again = controls::button(ui, &self.styles, None, Id::new("again"), look);
        });
        if again {
            self.ask_for_own_assistant();
            if let Some(panel) = &mut self.panel {
                panel.wants = true;
            }
        }
    }

    /// Notes what the frame laid out. A height that is not the one the card
    /// is going to asks for the next step.
    pub(crate) fn measure_panel(&mut self, cx: &mut ev_ui::PaintCx) {
        let Some(index) = self.panel_tab() else {
            return;
        };
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let serial = tab.serial;
        let ready = tab.data.snapshot().status == ev_live::Status::Live;
        let laid_out = tab.data.laid_out();
        let page = cx.rect(crate::pane_ops::pane_node(self.panes.command()));
        let reveal = cx.rect(Id::within(page_scope(serial), Id::new("reveal")));
        let (Some(page), Some(reveal)) = (page, reveal) else {
            return;
        };
        if let Some(panel) = &mut self.panel {
            panel.composer = page.h - reveal.h;
        }
        let (room, _) = self.panel_words(index);
        let wants = self.panel_wants(index);
        let Some(panel) = &mut self.panel else {
            return;
        };
        // rows not laid out yet can be estimated too high
        if laid_out {
            panel.room = room;
        }
        if (ready && !panel.placed) || (wants - panel.height.at).abs() > f32::EPSILON {
            cx.request_frame();
        }
    }
}

/// Declares the messages of a page. In the panel they get the height they
/// are going to and are cut at the one the card has now: the words hold
/// still and the box uncovers them.
pub(crate) fn declare_feed(
    ui: &mut Ui,
    view: &mut SurfaceView<FeedList, FeedPrepare>,
    serial: u64,
    room: Option<(f32, f32)>,
    mut copy: Option<(Id, &mut Vec<(usize, String)>)>,
) -> ViewResponse {
    let mut declare = |ui: &mut Ui, height| {
        if let Some((target, candidates)) = copy.as_mut() {
            view.declare_with_copy_candidates(ui, Sizing::GROW, height, *target, candidates)
        } else {
            view.declare_sized(ui, Sizing::GROW, height)
        }
    };
    let Some((words, shown)) = room else {
        return declare(ui, Sizing::GROW);
    };
    let cut = Style::column()
        .size(Sizing::GROW, Sizing::Fixed(shown))
        .clip();
    let mut response = None;
    ui.container(Id::new("reveal"), &cut, |ui| {
        ui.absolute_scope(page_scope(serial), |ui| {
            response = Some(declare(ui, Sizing::Fixed(words)));
        });
    });
    response.expect("a container declares its children")
}

#[cfg(test)]
mod tests {
    use super::Spring;
    use ev_host::Time;
    use std::time::Duration;

    /// Steps at 120 Hz until it rests; the heights on the way.
    fn run(spring: &mut Spring, now: &mut Time, to: f32) -> Vec<f32> {
        let mut heights = Vec::new();
        while spring.step(to, *now, false) {
            heights.push(spring.at);
            *now = *now + Duration::from_nanos(8_333_333);
            assert!(heights.len() < 120, "it rests within a second");
        }
        heights
    }

    #[test]
    fn it_starts_at_once_and_never_overshoots() {
        let (mut spring, mut now) = (Spring::default(), Time::from_nanos(1));
        let heights = run(&mut spring, &mut now, 300.0);
        assert!(heights[0] > 1.0, "{}", heights[0]);
        assert!(heights.is_sorted() && *heights.last().unwrap() <= 300.0);
        assert!(
            heights[18] > 270.0,
            "nine tenths in 150 ms: {}",
            heights[18]
        );
        assert!((spring.at - 300.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_new_end_does_not_break_the_motion() {
        let (mut spring, mut now) = (Spring::default(), Time::from_nanos(1));
        let mut last = (0.0, 0.0);
        for frame in 0..60 {
            // a line of an answer every fourth frame
            #[allow(clippy::cast_precision_loss)]
            let to = 100.0 + 20.0 * (frame / 4) as f32;
            spring.step(to, now, false);
            now = now + Duration::from_nanos(8_333_333);
            let speed = spring.at - last.0;
            assert!(speed >= 0.0, "it never goes back");
            if frame > 1 {
                let change: f32 = speed - last.1;
                assert!(change.abs() < 4.0, "frame {frame}: {change}");
            }
            last = (spring.at, speed);
        }
    }

    #[test]
    fn it_jumps_when_motion_is_reduced_and_after_a_pause_moves_on() {
        let mut spring = Spring::default();
        assert!(!spring.step(200.0, Time::from_nanos(1), true));
        assert!((spring.at - 200.0).abs() < f32::EPSILON);
        spring.step(400.0, Time::from_nanos(2), false);
        // a window that was not drawn for a minute does not leap
        spring.step(400.0, Time::from_nanos(60_000_000_000), false);
        assert!(spring.at < 390.0, "{}", spring.at);
    }
}
