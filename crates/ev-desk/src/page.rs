//! The window's layout: what `Desk` declares each frame, and the paint of
//! the two surfaces.
//!
//! ```text
//! +-----------+-+--------------------------------------------+
//! | Sessions  | | [=] [tab] [tab] [tab]                      |
//! | 12 running| |   title - machine - model - Live    waits  |
//! | rows...   |g|                                            |
//! |           | |   feed rows                [Jump to latest]  |
//! |           | |                                            |
//! |           | |   [ Message                   Deny Approve ] |
//! +-----------+-+--------------------------------------------+
//! | machines   5,000 sessions                          trace |
//! +----------------------------------------------------------+
//! ```
//!
//! The grip `g` resizes the sidebar. The feed of an inactive tab is not
//! declared, but its scope is retained every frame, so its scroll offset
//! and state outlive any number of frames of not being shown.

use ev_draw::color::Paint;
use ev_draw::frame::Slot as DrawSlot;
use ev_draw::geom::Point;
use ev_draw::instance::Instance;
use ev_host::Cursor;
use ev_ui::{Align, Anchor as Float, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::composer::{self, Outcome, View, show};
use crate::chrome::message;
use crate::chrome::search as search_bar;
use crate::chrome::statusbar::{StatusText, status_bar};
use crate::chrome::titlebar::{tab_bar, tab_width};
use crate::feed::copy::row_text;
use crate::theme::{size, slots};

impl Desk {
    /// Declares the window for one frame.
    pub(crate) fn declare(&mut self, ui: &mut Ui) {
        let column = Style::column().grow();
        ui.container(Id::new("root"), &column, |ui| {
            let body = Style::row().grow();
            ui.container(Id::new("body"), &body, |ui| {
                if self.sidebar_open {
                    self.sidebar_column(ui);
                }
                self.main_column(ui);
            });
            let trace = self.meter.line(ui);
            let text = StatusText {
                total: &self.texts.status_total,
                trace,
            };
            status_bar(ui, &self.sidebar.snapshot().machines, &text);
        });
    }

    fn sidebar_column(&mut self, ui: &mut Ui) {
        let t = ui.theme();
        let (surface, heading, caption) = (t.surface, t.heading, t.caption);
        let style = Style::column()
            .size(Sizing::Fixed(self.sidebar_width), Sizing::GROW)
            .fill(surface);
        let mut clicked = None;
        let mut keys = SideKeys::default();
        let mut focused = false;
        ui.container(Id::new("side"), &style, |ui| {
            let head = Style::column()
                .size(Sizing::GROW, Sizing::Fixed(size::SIDEBAR_HEADER))
                .padding(Edges::xy(14.0, 8.0))
                .gap(2.0);
            ui.container(Id::new("head"), &head, |ui| {
                ui.label(Id::new("title"), "Sessions", &heading, false);
                ui.label(
                    Id::new("counts"),
                    &self.texts.sidebar_counts,
                    &caption,
                    false,
                );
            });
            // the keyboard moves a cursor over the rows before the surface
            // takes the arrow keys to scroll
            let list = ui.scoped(Id::new("sidebar-list"));
            if self.sidebar.take_focus() {
                ui.focus(Id::new("sidebar-list"));
            }
            keys = sidebar_keys(ui, list);
            let response = self.sidebar.view().declare(ui);
            // Enter on the focused list is a click the toolkit made, with no
            // pointer: it opens the row the cursor is on
            if response.response.clicked() && response.click.is_none() {
                keys.open = true;
            }
            clicked = response.click.map(|click| click.hit.index);
            focused = response.response.focused();
        });
        // the order of the rows holds still while the pointer is on the
        // sidebar or it has the keyboard
        let over = ui
            .rect(Id::new("side"))
            .zip(ui.input().pointer)
            .is_some_and(|(rect, at)| rect.contains(at));
        if (over || focused) != self.sidebar_held {
            self.sidebar_held = over || focused;
            // the frame that lets go takes the directory that came meanwhile
            self.again = true;
        }
        self.sidebar_keys(keys, focused, ui);
        let grip = Style::row()
            .size(Sizing::Fixed(size::GRIP), Sizing::GROW)
            .fill(surface)
            .cursor(Cursor::ResizeHorizontal);
        let response = ui.clickable(
            Id::new("grip"),
            Role::None,
            "Resize Sidebar",
            &grip,
            |_, _| {},
        );
        if let Some(drag) = response.drag() {
            self.set_sidebar_width(self.sidebar_width + drag.delta.x);
            if drag.ended {
                self.remember_layout();
            }
        }
        if let Some(index) = clicked {
            self.click_row(index);
        }
    }

    fn main_column(&mut self, ui: &mut Ui) {
        let background = ui.theme().background;
        let style = Style::column().grow().fill(background);
        let active = self.tabs.active();
        for (at, tab) in self.tabs.iter().enumerate() {
            if active != Some(at) {
                // a hidden tab keeps its retained state: scroll offset,
                // the surface's widget state
                ui.retain_scope(Id::new("tab").with(tab.serial));
            }
        }
        let width = tab_width(self.tab_area(ui), self.tabs.len());
        ui.container(Id::new("main"), &style, |ui| {
            tab_bar(ui, &self.tabs, width, &mut self.actions);
            if self.settings_open {
                notice(ui, "Settings is not built yet", "Press Escape to go back.");
            } else if self.tabs.active().is_some() {
                self.feed_page(ui);
            } else {
                notice(ui, "No session open", "Open one from the sidebar.");
            }
        });
    }

    /// The active tab: the status line, the feed, the composer.
    fn feed_page(&mut self, ui: &mut Ui) {
        if self.header.show(ui, self.compact.on()) {
            self.set_compact(!self.compact.on());
        }
        let (mut click, mut jump, mut copy) = (None, false, None);
        let mut keys = FeedKeys::default();
        let accent = ui.theme().accent;
        let body = ui.theme().body;
        let focus_feed = std::mem::take(&mut self.focus_feed);
        if let Some(tab) = self.tabs.active_tab_mut() {
            let below = tab.data.end_below();
            ui.scope(Id::new("tab").with(tab.serial), |ui| {
                if focus_feed {
                    ui.focus(Id::new("feed"));
                }
                let response = tab.data.view().declare(ui);
                click.clone_from(&response.click);
                keys = feed_input(ui, response.response.id());
                if keys.moved {
                    tab.data.reader_scrolled();
                }
                // the message under the pointer shows its controls
                let over = response
                    .hover
                    .as_ref()
                    .filter(|h| h.present)
                    .map(|h| h.index);
                let hot = message::pointer_on(ui);
                let hovered = tab.data.track_hover(over, hot).cloned();
                if let Some(hovered) = hovered
                    && let Some(rect) = tab.data.head_rect(&hovered)
                    && let Some(area) = ui.rect(Id::new("feed"))
                {
                    let (left, width) = crate::feed::paint::column(rect.w);
                    let at = (rect.x + left + width, rect.y.max(area.y));
                    let out = message::controls(
                        ui,
                        Id::new("feed"),
                        at,
                        hovered.role == ev_live::row::model::Role::Answer,
                    );
                    if out.copy
                        && let Some((range, role)) = tab.data.message(hovered.at)
                    {
                        copy = Some(tab.data.message_source(range, role));
                    }
                }
                if keys.copy
                    && let Some(hover) = &response.hover
                {
                    copy = tab
                        .data
                        .row(hover.index)
                        .filter(|row| row.id.0 == hover.id)
                        .map(|row| row_text(&row.body));
                }
                if below {
                    let corner = Float::Inside {
                        id: Id::new("feed"),
                        x: Align::End,
                        y: Align::End,
                        offset: Point::new(-20.0, -20.0),
                    };
                    let pill = Style::row()
                        .padding(Edges::xy(14.0, 8.0))
                        .radius(16.0)
                        .fill(accent)
                        .align(Align::Center, Align::Center);
                    ui.floating_clipped(Id::new("jump"), corner, Id::new("feed"), &pill, |ui| {
                        let on_accent = ev_draw::text::TextStyle {
                            paint: Paint::indexed(slots::ON_ACCENT),
                            ..body
                        };
                        let r = ui.clickable(
                            Id::new("go"),
                            Role::Button,
                            "Jump to latest",
                            &Style::row(),
                            |ui, _| ui.label(Id::new("l"), "Jump to latest", &on_accent, false),
                        );
                        jump = r.clicked();
                    });
                }
            });
        }
        if let Some(text) = copy {
            ui.clipboard_set(&text);
        }
        if jump && let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.jump_to_latest(ui);
        }
        if let Some(click) = click {
            self.feed_click(&click);
        }
        self.feed_keys(keys, ui);
        self.composer_page(ui);
    }

    /// The composer of the active tab, declared in the tab's scope so its
    /// state belongs to the session.
    fn composer_page(&mut self, ui: &mut Ui) {
        let requests = std::sync::Arc::clone(&self.requests);
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        // the search field takes the composer's place; the draft stays
        // in the composer and comes back with it
        let serial = tab.serial;
        if let Some(search) = tab.data.search() {
            let mut out = search_bar::Outcome::default();
            ui.scope(Id::new("tab").with(serial), |ui| {
                out = search_bar::bar(ui, search);
            });
            if out != search_bar::Outcome::default() {
                self.search_outcome(out, ui);
            }
            return;
        }
        let snap = std::sync::Arc::clone(tab.data.snapshot());
        let call = snap
            .approval
            .as_ref()
            .and_then(|_| tab.data.approval_call());
        tab.data
            .composer
            .set_controller(&snap.controller.client, snap.controller.ours);
        let view = View {
            approval: snap.approval.as_ref().map(|a| composer::ApprovalView {
                id: a.id.as_str(),
                tool: a.tool.as_str(),
                effect: a.effect.as_str(),
                call: call.as_deref(),
            }),
            question: snap.question.as_deref(),
            running: snap.running,
            closed: snap.closed,
            pending: requests.pending(&tab.key),
            mono: self.styles.mono,
        };
        let mut out = Outcome::default();
        let composer = &mut tab.data.composer;
        ui.scope(Id::new("tab").with(tab.serial), |ui| {
            out = show(ui, composer, &view);
        });
        if out != Outcome::default() {
            self.composer_outcome(&out);
        }
    }

    /// Paints the two surfaces into the nodes `declare` reserved.
    pub(crate) fn paint_surfaces(&mut self, cx: &mut PaintCx) {
        if self.sidebar_open {
            self.sidebar.view().paint(cx);
            self.paint_selection(cx);
            self.paint_cursor(cx);
        }
        if !self.settings_open
            && let Some(tab) = self.tabs.active_tab_mut()
        {
            tab.data.view().paint(cx);
            if let Some(rect) = tab.data.view().rect(cx)
                && tab.data.after_paint(rect)
            {
                // the pill "Jump to latest" shows or hides
                cx.request_frame();
            }
        }
    }

    /// Marks the session open in the active tab: a tint under its row and
    /// a bar at its edge, drawn as transient instances over the row's
    /// chunk so the chunk is not prepared again when the tab changes.
    fn paint_selection(&mut self, cx: &mut PaintCx) {
        let Some(id) = self.active_row_id() else {
            return;
        };
        let Some(list) = self.sidebar.view().rect(cx) else {
            return;
        };
        let Some(row) = self.sidebar.view().surface().row_rect(id) else {
            return;
        };
        let clip = row.intersect(list);
        if clip.w <= 0.0 || clip.h <= 0.0 {
            return;
        }
        let slot = cx.frame().slot(DrawSlot::new(Point::default(), clip, 1.0));
        cx.frame()
            .mid(Instance::quad(row, Paint::indexed(slots::SELECTED)), slot);
        let bar = ev_draw::geom::Rect::new(row.x, row.y + 6.0, 3.0, row.h - 12.0);
        cx.frame().mid(
            Instance::quad(bar, Paint::indexed(ev_ui::slot::ACCENT)).radius(1.5),
            slot,
        );
    }

    /// Marks the row the keyboard is on with a ring, as a transient
    /// instance over the row's chunk.
    fn paint_cursor(&mut self, cx: &mut PaintCx) {
        let Some(at) = self.sidebar.cursor() else {
            return;
        };
        let Some(id) = self.sidebar.row(at).map(|r| ev_ui::surface::Row::id(&r)) else {
            return;
        };
        let Some(list) = self.sidebar.view().rect(cx) else {
            return;
        };
        let Some(row) = self.sidebar.view().surface().row_rect(id) else {
            return;
        };
        let clip = row.intersect(list);
        if clip.w <= 0.0 || clip.h <= 0.0 {
            return;
        }
        let slot = cx.frame().slot(DrawSlot::new(Point::default(), clip, 1.0));
        let ring = ev_draw::geom::Rect::new(row.x + 4.0, row.y + 1.0, row.w - 8.0, row.h - 2.0);
        cx.frame().mid(
            Instance::quad(ring, Paint::Literal(ev_draw::color::Rgba::TRANSPARENT))
                .radius(6.0)
                .border(1.5, Paint::indexed(ev_ui::slot::FOCUS)),
            slot,
        );
    }

    /// Whether a surface on screen has rows waiting for the pool.
    pub(crate) fn surfaces_need_frame(&mut self) -> bool {
        let side = self.sidebar_open && self.sidebar.view().layout().is_some_and(|l| l.needs_frame);
        let feed = !self.settings_open
            && self
                .tabs
                .active_tab_mut()
                .is_some_and(|t| t.data.view().layout().is_some_and(|l| l.needs_frame));
        side || feed
    }
}

/// A centered message in place of the feed.
fn notice(ui: &mut Ui, title: &str, hint: &str) {
    let t = ui.theme();
    let (heading, caption) = (t.heading, t.caption);
    let style = Style::column()
        .grow()
        .gap(6.0)
        .align(Align::Center, Align::Center);
    ui.container(Id::new("notice"), &style, |ui| {
        ui.label(Id::new("title"), title, &heading, false);
        ui.label(Id::new("hint"), hint, &caption, false);
    });
}

/// What the reader did with the keyboard or the wheel over the feed in
/// a frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct FeedKeys {
    /// A wheel step or a scrolling key.
    pub(crate) moved: bool,
    /// Cmd-C.
    pub(crate) copy: bool,
    /// `/`: search, or edit the query.
    pub(crate) slash: bool,
    /// `n`.
    pub(crate) next: bool,
    /// `N`.
    pub(crate) previous: bool,
    /// Esc.
    pub(crate) escape: bool,
}

/// What the reader did with the wheel or the keys while the feed had them.
fn feed_input(ui: &Ui, feed: Id) -> FeedKeys {
    use ev_host::{Event, Key, KeyState, Modifiers, ScrollPhase};
    let mut keys = FeedKeys::default();
    for e in ui.events().filter(|e| e.target == Some(feed)) {
        match &e.event {
            Event::Scroll(s) if s.phase != ScrollPhase::MayBegin => keys.moved = true,
            Event::Key(k) if k.state == KeyState::Down => {
                let plain = !k.modifiers.contains(Modifiers::META)
                    && !k.modifiers.contains(Modifiers::CTRL)
                    && !k.modifiers.contains(Modifiers::ALT);
                match k.key {
                    Key::PageUp | Key::PageDown | Key::Up | Key::Down | Key::Home | Key::End => {
                        keys.moved = true;
                    }
                    Key::Escape => keys.escape = true,
                    Key::Char { base: 'c', .. } if k.modifiers.contains(Modifiers::META) => {
                        keys.copy = true;
                    }
                    Key::Char { typed: '/', .. } if plain => keys.slash = true,
                    Key::Char { typed: 'n', .. } if plain => keys.next = true,
                    Key::Char { typed: 'N', .. } if plain => keys.previous = true,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    keys
}

/// What the reader pressed while the sidebar's list had the keyboard.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SideKeys {
    /// Up (`-1`) or Down (`1`), the net of the frame's presses.
    pub(crate) step: isize,
    /// Enter.
    pub(crate) open: bool,
    /// Escape.
    pub(crate) leave: bool,
}

/// The keys of the list: Up and Down move, Enter opens, Esc leaves. They
/// are marked used, so the surface does not scroll by them.
fn sidebar_keys(ui: &Ui, list: Id) -> SideKeys {
    use ev_host::{Event, Key, KeyState};
    let mut keys = SideKeys::default();
    for e in ui
        .events()
        .filter(|e| e.target == Some(list) && !e.consumed())
    {
        let Event::Key(k) = &e.event else {
            continue;
        };
        if k.state != KeyState::Down {
            continue;
        }
        match k.key {
            Key::Up => keys.step -= 1,
            Key::Down => keys.step += 1,
            Key::Enter => keys.open = true,
            Key::Escape => keys.leave = true,
            _ => continue,
        }
        e.consume();
    }
    keys
}
