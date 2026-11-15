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
use ev_ui::{Align, Anchor as Float, Edges, Id, PaintCx, Role, Side, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::composer::{self, Outcome, View, show};
use crate::chrome::details;
use crate::chrome::message;
use crate::chrome::search as search_bar;
use crate::chrome::statusbar::{StatusText, status_bar};
use crate::chrome::titlebar::tab_bar;
use crate::chrome::{empty, inspector, side, toolbar};
use crate::feed::copy::row_text;
use crate::icons::{Icon, Mark};
use crate::theme::{size, slots};

/// The jump-to-latest button's side, how far above the feed's end it
/// floats, and its chevron's.
const JUMP_SIZE: f32 = 28.0;
const JUMP_LIFT: f32 = 12.0;
const JUMP_ICON: f32 = 14.0;

/// The old viewer's "jump to latest": a 28 point square with 6 point
/// corners and a hairline, 12 points above the feed's end, at the right
/// edge of the reading column, with a 14 point chevron. Returns whether
/// it was clicked; `mark` is the float's id and its chevron, which
/// `App::paint_float` draws into the float's own layer, above the
/// button's fill.
fn jump_to_latest(ui: &mut Ui, area: ev_draw::geom::Rect, mark: &mut Option<(Id, Mark)>) -> bool {
    let (left, width) = crate::feed::paint::column(area.w);
    let corner = Float::Inside {
        id: Id::new("feed"),
        x: Align::End,
        y: Align::End,
        offset: Point::new(-(area.w - left - width), -JUMP_LIFT),
    };
    let button = Style::row()
        .size(Sizing::Fixed(JUMP_SIZE), Sizing::Fixed(JUMP_SIZE))
        .radius(6.0)
        .fill(Paint::indexed(ev_ui::slot::BACKGROUND))
        .border(1.0, Paint::indexed(slots::JUMP_EDGE));
    let float = ui.scoped(Id::new("jump"));
    let mut clicked = false;
    ui.floating_clipped(
        Id::new("jump"),
        corner,
        Id::new("feed"),
        &Style::row(),
        |ui| {
            let r = ui.clickable(
                Id::new("go"),
                Role::Button,
                "Jump to latest",
                &button,
                |_, _| {},
            );
            *mark = Some((
                float,
                Mark {
                    id: ui.scoped(Id::new("go")),
                    icon: Icon::ChevronDown,
                    size: JUMP_ICON,
                    slot: ev_ui::slot::TEXT_DIM,
                },
            ));
            clicked = r.clicked();
        },
    );
    clicked
}

/// What the toolbar shows, built from the window's fields in place so the
/// borrow is of those fields alone.
macro_rules! facts {
    ($s:expr) => {
        toolbar::Facts {
            can_back: $s.history.can_back(),
            can_forward: $s.history.can_forward(),
            sidebar_open: $s.sidebar_open,
            sidebar_width: $s.sidebar_width,
            compact: $s.compact.on(),
            // under the overlay too, which covers it: the bar keeps its width
            panel_toggle: $s.panel_mode() != inspector::Mode::Docked,
            main_width: $s.main_width(),
            title: $s
                .tabs
                .active_tab()
                .filter(|_| !($s.settings_open || $s.start.is_some()))
                .map(|_| $s.header.title()),
            edits: $s
                .tabs
                .active_tab()
                .filter(|_| !($s.settings_open || $s.start.is_some()))
                .map(|tab| tab.data.snapshot().summary.edits),
            project: &$s.crumb_project,
            badge: crate::inbox::badge($s.notices.unread()),
            inbox: $s.notices.open.then_some(&$s.notices.view),
        }
    };
}

impl Desk {
    /// Declares the window for one frame.
    pub(crate) fn declare(&mut self, ui: &mut Ui) {
        self.marks.clear();
        self.mark_clips.clear();
        self.jump_mark = None;
        self.draft_frames += 1;
        let column = Style::column().grow();
        ui.container(Id::new("root"), &column, |ui| {
            let body = Style::row().grow();
            ui.container(Id::new("body"), &body, |ui| {
                self.resize_panels(ui);
                if self.sidebar_open {
                    self.sidebar_column(ui);
                }
                self.main_column(ui);
                self.inspector_column(ui);
            });
            // the old window has no status bar: only a trace or a notice
            // (what a click could not do) shows one
            let trace = self.meter.line(ui);
            let now = ui.frame_time().now;
            if let Some(notice) = &mut self.notice {
                match notice.until {
                    None => {
                        let until = now + crate::app::NOTICE_FOR;
                        notice.until = Some(until);
                        ui.request_frame_at(until);
                    }
                    Some(until) if now >= until => self.notice = None,
                    Some(_) => {}
                }
            }
            let notice = self.notice.as_ref().map(|n| n.text.as_str());
            if trace.is_some() || notice.is_some() {
                let text = StatusText {
                    total: &self.texts.status_total,
                    trace,
                    notice,
                };
                status_bar(ui, &self.sidebar.snapshot().machines, &text);
            }
            self.declare_preview(ui);
            self.declare_palette(ui);
            self.focused.at = ui.focused();
            self.focused.composer = self
                .tabs
                .active_tab()
                .and_then(|t| t.data.composer.field_id);
        });
    }

    // one declaration of the sidebar's bar, header, list and footer
    #[allow(clippy::too_many_lines)]
    fn sidebar_column(&mut self, ui: &mut Ui) {
        let t = ui.theme();
        let (surface, border) = (t.surface, t.border);
        let facts = facts!(self);
        let window = ui.input().size;
        let outer = Style::row()
            .size(Sizing::Fixed(self.sidebar_width), Sizing::GROW)
            .fill(surface);
        let mut clicked = None;
        let mut secondary = None;
        let mut keys = SideKeys::default();
        let mut focused = false;
        let mut acts = std::mem::take(&mut self.toolbar_acts);
        let mut marks = std::mem::take(&mut self.marks);
        let mut side_out = side::Out::default();
        let mut panel_out = crate::inbox::Out::default();
        ui.container(Id::new("side"), &outer, |ui| {
            let inner = Style::column().size(Sizing::GROW, Sizing::GROW);
            ui.container(Id::new("side-inner"), &inner, |ui| {
                toolbar::sidebar_bar(
                    ui,
                    &self.styles,
                    &facts,
                    &mut marks,
                    &mut acts,
                    &mut panel_out,
                );
                let choices = side::Choices {
                    machines: &self.side_machines,
                    projects: &self.side_projects,
                };
                side_out = side::header(
                    ui,
                    &self.styles,
                    &mut self.filters,
                    &choices,
                    &mut marks,
                    (window.w, window.h),
                );
                // the keyboard moves a cursor over the rows before the surface
                // takes the arrow keys to scroll
                let list = ui.scoped(Id::new("sidebar-list"));
                self.focused.sidebar = Some(list);
                if self.sidebar.take_focus() {
                    ui.focus(Id::new("sidebar-list"));
                }
                keys = sidebar_keys(ui, list);
                side_notices(ui, &self.styles, &self.sidebar);
                let response = self.sidebar.view().declare(ui);
                // Enter on the focused list is a click the toolkit made, with no
                // pointer: it opens the row the cursor is on
                if response.response.clicked() && response.click.is_none() {
                    keys.open = true;
                }
                clicked = response.click.map(|click| click.hit.index);
                let over = response.hover.as_ref().filter(|hit| hit.present);
                secondary = over
                    .filter(|_| response.response.secondary_clicked())
                    .map(|hit| hit.index);
                focused = response.response.focused();
                archive_footer(ui, &self.styles);
            });
            // the edge: one hairline, the sidebar's right border
            let edge = Style::row()
                .size(Sizing::Fixed(1.0), Sizing::GROW)
                .fill(border);
            ui.container(Id::new("edge"), &edge, |_| {});
        });
        self.marks = marks;
        self.toolbar_acts = acts;
        self.notices.out = panel_out;
        self.side_outcome(side_out);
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
        // the grip: a strip over the edge, 6 points wide, that resizes
        let height = ui.rect(Id::new("side")).map_or(0.0, |r| r.h);
        let at = Float::Node {
            id: Id::new("side"),
            side: Side::Right,
            align: Align::Start,
            offset: Point::new(-size::GRIP / 2.0, 0.0),
        };
        let grip = Style::row()
            .size(Sizing::Fixed(size::GRIP), Sizing::Fixed(height))
            .cursor(Cursor::ResizeHorizontal);
        ui.floating(Id::new("grip-float"), at, &grip, |ui| {
            ui.clickable(
                Id::new("grip"),
                Role::None,
                "Resize Sidebar",
                &Style::row().size(Sizing::GROW, Sizing::GROW),
                |_, _| {},
            );
        });
        if let Some(index) = clicked {
            self.click_row(index);
        }
        self.declare_row_menu(ui, secondary);
    }

    /// The right panel, beside a session.
    fn inspector_column(&mut self, ui: &mut Ui) {
        if self.covered() || self.tabs.active().is_none() {
            return;
        }
        let mode = self.panel_mode();
        let overlay = mode == inspector::Mode::Overlay;
        if mode == inspector::Mode::Collapsed {
            return;
        }
        let mut out = inspector::Out::default();
        // the Prompt tab belongs to the session it was opened for
        let active = self.tabs.active_tab().map(|t| t.key.clone());
        let page = self
            .prompt
            .as_mut()
            .filter(|p| Some(&p.session) == active.as_ref());
        if page.is_none() && self.inspector_tab == inspector::Tab::Prompt {
            self.inspector_tab = inspector::Tab::Details;
        }
        let prompt = page;
        // the Details tab reads the snapshot of the session shown
        let shown = self
            .tabs
            .active_tab()
            .map(|t| (t.key.clone(), std::sync::Arc::clone(t.data.snapshot())));
        if let Some((key, _)) = &shown {
            let dir = self.wiring.directory().load();
            // made when the tab is first seen; the Details body is
            // declared for any tab, so its state always exists
            let details = self.details.entry(key.clone()).or_default();
            if self.inspector_tab == inspector::Tab::Details {
                details.list(&dir, key);
            }
            if self.inspector_tab == inspector::Tab::Files {
                self.files.entry(key.clone()).or_default();
            }
        }
        let now = crate::zone::now((self.clock)());
        let body = shown.as_ref().and_then(|(key, snap)| {
            Some(inspector::Body {
                details: self.details.get_mut(key)?,
                snap,
                context: details::Context { key, now },
            })
        });
        let files = shown.as_ref().and_then(|(key, snap)| {
            Some(inspector::FilesBody {
                tree: self.files.get_mut(key)?,
                machine: &key.machine,
                running: snap.running,
            })
        });
        let pages = inspector::Pages {
            prompt,
            body,
            files,
        };
        if overlay {
            // over the right of the session, which keeps its width
            let height = ui.input().size.h;
            let at = Float::Window {
                x: Align::End,
                y: Align::Start,
                offset: Point::default(),
            };
            let style =
                Style::row().size(Sizing::Fixed(self.inspector_width), Sizing::Fixed(height));
            ui.floating(Id::new("inspector-overlay"), at, &style, |ui| {
                out = inspector::panel(
                    ui,
                    &self.styles,
                    self.inspector_tab,
                    self.inspector_width,
                    true,
                    &mut self.marks,
                    pages,
                );
            });
        } else {
            out = inspector::panel(
                ui,
                &self.styles,
                self.inspector_tab,
                self.inspector_width,
                false,
                &mut self.marks,
                pages,
            );
        }
        if let Some((from, area)) = out.details.marks.or(out.files.marks) {
            self.mark_clips.push((from, usize::MAX, area));
        }
        if let Some((key, _)) = &shown {
            self.details_out(ui, key, &mut out.details);
            self.files_out(key, &mut out);
        }
        self.panel_acts(&out);
    }

    /// What the reader did in the panel's tabs and toggle.
    fn panel_acts(&mut self, out: &inspector::Out) {
        if let Some(tab) = out.tab {
            self.inspector_tab = tab;
            self.again = true;
        }
        if out.toggle {
            self.toggle_inspector();
        }
    }

    /// Apply drags before declaring the geometry that depends on them.
    fn resize_panels(&mut self, ui: &mut Ui) {
        if self.sidebar_open {
            ui.scope(Id::new("grip-float"), |ui| {
                if let Some(drag) = ui.response(Id::new("grip")).drag() {
                    let (from, wanted) = self
                        .sidebar_drag
                        .unwrap_or((self.sidebar_width, self.sidebar_width));
                    let wanted = wanted + drag.delta.x;
                    self.drag_sidebar_to(wanted, from);
                    self.sidebar_drag = (!drag.ended).then_some((from, wanted));
                    if drag.ended {
                        self.remember_layout();
                    }
                }
            });
        }
        if self.covered() || self.tabs.active().is_none() {
            return;
        }
        let mut drag = None;
        let mut read = |ui: &mut Ui| {
            ui.scope(Id::new("inspector-grip-float"), |ui| {
                drag = drag.or(ui.response(Id::new("grip")).drag());
            });
        };
        // either path may own the pointer in the last presented frame.
        read(ui);
        ui.scope(Id::new("inspector-overlay"), read);
        if let Some(drag) = drag {
            let (delta, ended) = (drag.delta.x, drag.ended);
            // the width the pointer asks for, from where the drag began;
            // the panel is on the right, so dragging left widens it
            let (from, wanted) = self
                .inspector_drag
                .unwrap_or((self.inspector_width, self.inspector_width));
            let wanted = wanted - delta;
            let room =
                ui.input().size.w - self.sidebar_width * f32::from(u8::from(self.sidebar_open));
            self.drag_inspector_to(wanted, room, from);
            self.inspector_drag = (!ended).then_some((from, wanted));
            if ended {
                self.remember_layout();
            }
        }
    }

    fn main_column(&mut self, ui: &mut Ui) {
        let background = ui.theme().background;
        let style = Style::column().grow().fill(background);
        // the conversation behind a view or a page keeps its state too
        let active = self.tabs.active().filter(|_| self.conversation_shown());
        for (at, tab) in self.tabs.iter().enumerate() {
            if active != Some(at) {
                // a hidden tab keeps its retained state: scroll offset,
                // the surface's widget state
                ui.retain_scope(Id::new("tab").with(tab.serial));
            }
        }
        let window = ui.input().size;
        let machine = self.only_machine();
        self.retain_file_tabs(ui);
        ui.container(Id::new("main"), &style, |ui| {
            let facts = facts!(self);
            toolbar::main_bar(
                ui,
                &self.styles,
                &facts,
                &mut self.marks,
                &mut self.toolbar_acts,
            );
            if self.settings_open {
                self.declare_settings(ui);
                return;
            }
            self.sync_menus(ui);
            if self.start.is_some() {
                self.declare_start(ui);
                return;
            }
            if self.tabs.active().is_none() && self.views.shown.is_none() {
                if empty::is_home(self.ever_opened, !self.pending.is_empty()) {
                    // a window with nothing to open starts on Home
                    self.open_home();
                    self.declare_start(ui);
                    return;
                }
                let page = empty::Facts {
                    height: window.h,
                    any_sessions: self.sidebar.snapshot().total > 0,
                    machine: machine.as_deref(),
                };
                let out = empty::ready(ui, &self.styles, &page, &mut self.marks);
                if out.directory {
                    self.open_directory_page();
                } else if out.general {
                    self.start_general();
                }
                return;
            }
            tab_bar(
                ui,
                &self.styles,
                &self.tabs,
                &self.views,
                &mut self.marks,
                &mut self.mark_clips,
                &mut self.actions,
            );
            if self.views.file_shown() {
                self.file_page(ui);
            } else if self.views.term_shown() {
                self.term_page(ui);
            } else {
                self.feed_page(ui);
            }
        });
    }

    /// The active tab: the feed and the composer.
    fn feed_page(&mut self, ui: &mut Ui) {
        let (mut click, mut jump, mut copy) = (None, false, None);
        let mut shell_copy = None;
        let mut keys = FeedKeys::default();
        let focus_feed = std::mem::take(&mut self.focus_feed);
        if let Some(tab) = self.tabs.active_tab_mut() {
            let below = tab.data.end_below();
            ui.scope(Id::new("tab").with(tab.serial), |ui| {
                if focus_feed {
                    ui.focus(Id::new("feed"));
                }
                let response = tab.data.view().declare(ui);
                self.focused.feed = Some(response.response.id());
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
                    let hovered = tab.data.row(hover.index).filter(|row| row.id.0 == hover.id);
                    // a shell call copies its whole transcript, which the
                    // data plane builds: the rows only hold a cut of it
                    if hovered.as_ref().is_some_and(|row| {
                        matches!(&*row.body, ev_live::RowBody::Tool(l) if &*l.name == "shell")
                    }) {
                        shell_copy = Some(hover.index);
                    } else {
                        copy = hovered.map(|row| row_text(&row.body));
                    }
                }
                if below && let Some(area) = ui.rect(Id::new("feed")) {
                    jump = jump_to_latest(ui, area, &mut self.jump_mark);
                }
            });
        }
        if let Some(text) = copy {
            ui.clipboard_set(&text);
        }
        if let Some(index) = shell_copy {
            self.copy_shell(index);
        }
        if jump && let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.jump_to_latest(ui);
        }
        if let Some(click) = click {
            self.feed_click(&click);
        }
        self.feed_keys(keys, ui);
        self.take_edit_key(ui);
        self.draft_page(ui);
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
        self.plan_sync();
        self.settle_plans();
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let snap = std::sync::Arc::clone(tab.data.snapshot());
        tab.data
            .composer
            .set_controller(&snap.controller.client, snap.controller.ours);
        tab.data.composer.set_settings(&snap.model, &snap.effort);
        // what answering the approval on the feed's row asks of the reader
        let mut note = String::new();
        if let Some(client) = tab.data.composer.other_controller() {
            note = format!("Answering takes control from {}", composer::who(client));
        }
        if tab.data.composer.is_deciding() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str("Sending");
        }
        tab.data
            .set_approval_note(Some(note.as_str()).filter(|n| !n.is_empty()));
        let planning = snap.facts.planning.as_ref().is_some_and(|p| p.enabled);
        let stand = snap
            .facts
            .goal
            .as_ref()
            .map(|goal| crate::slash::Stand::of(goal, snap.running));
        let view = View {
            mode: composer::Mode::of(planning, stand),
            question: snap.question.as_deref(),
            running: snap.running,
            closed: snap.closed,
            pending: requests.pending(&tab.key),
            waiting: &snap.pending,
            keys: &self.keys,
            stand: snap
                .facts
                .goal
                .as_ref()
                .map(|goal| crate::slash::Stand::of(goal, snap.running)),
            plan: crate::plan_ops::line(&snap, self.plans.get(&tab.key)),
        };
        let mut out = Outcome::default();
        let composer = &mut tab.data.composer;
        let (marks, styles) = (&mut self.marks, &self.styles);
        ui.scope(Id::new("tab").with(tab.serial), |ui| {
            out = show(ui, styles, composer, &view, marks);
        });
        // a picker that opened asks for its lists in this frame
        self.fetch_models(ui);
        if out != Outcome::default() {
            self.composer_outcome(&out);
        }
    }

    /// Paints the two surfaces into the nodes `declare` reserved.
    /// Draws the chrome's icons; the Details tab's are clipped to its
    /// scroll area.
    fn paint_marks(&mut self, cx: &mut PaintCx) {
        self.icons.paint_clipped(cx, &self.marks, &self.mark_clips);
    }

    pub(crate) fn paint_surfaces(&mut self, cx: &mut PaintCx) {
        if self.sidebar_open {
            self.sidebar.view().paint(cx);
            self.paint_selection(cx);
            self.paint_cursor(cx);
        }
        self.paint_marks(cx);
        if !self.covered() && self.paint_file(cx) {
            // a file is on screen, not the feed
        } else if !self.covered() && self.views.paint_term(cx) {
            // a terminal is on screen, not the feed
        } else if self.conversation_shown()
            && let Some(tab) = self.tabs.active_tab_mut()
        {
            tab.data.view().paint(cx);
            if let Some(draft) = tab.data.composer.draft.as_mut() {
                draft.paint(cx);
            }
            if let Some(rect) = tab.data.view().rect(cx)
                && tab.data.after_paint(rect)
            {
                // the pill "Jump to latest" shows or hides
                cx.request_frame();
            }
        }
        self.paint_chips(cx);
        // last: the preview's layers lie over the surfaces
        self.paint_preview(cx);
    }

    /// Marks the session open in the active tab with a card, as the old
    /// viewer does: a rounded fill under the row's text, drawn as a
    /// transient instance over the row's chunk so the chunk is not
    /// prepared again when the tab changes. The row under the pointer
    /// gets the hover fill, and the row the keyboard is on the selected
    /// one.
    fn paint_selection(&mut self, cx: &mut PaintCx) {
        let selected = self.active_row_id();
        if let Some(id) = selected {
            self.paint_card(cx, id, Paint::indexed(slots::SELECTED));
        }
        let hovered = self
            .sidebar
            .view()
            .hover()
            .filter(|h| h.present)
            .map(|h| h.id)
            .filter(|id| Some(*id) != selected);
        if let Some(id) = hovered {
            self.paint_card(cx, id, Paint::indexed(ev_ui::slot::HOVER));
        }
    }

    /// The card of the row the keyboard is on.
    fn paint_cursor(&mut self, cx: &mut PaintCx) {
        let Some(at) = self.sidebar.cursor() else {
            return;
        };
        let Some(id) = self.sidebar.row(at).map(|r| ev_ui::surface::Row::id(&r)) else {
            return;
        };
        self.paint_card(cx, id, Paint::indexed(slots::SELECTED));
    }

    /// A card of `paint` behind the row `id`, when it is in view: 12 points
    /// in from the sidebar's edges and the row's own indent, with a
    /// 6-point corner.
    fn paint_card(&mut self, cx: &mut PaintCx, id: u64, paint: Paint) {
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
        let depth = self.visible_depth(id);
        let left = crate::sidebar::card_left(depth);
        let card = ev_draw::geom::Rect::new(
            row.x + left,
            row.y,
            (row.w - left - crate::sidebar::PAD).max(0.0),
            row.h,
        );
        let slot = cx.frame().slot(DrawSlot::new(Point::default(), clip, 1.0));
        cx.frame()
            .mid(Instance::quad(card, paint).radius(6.0), slot);
    }

    /// The depth of the row `id` among the rows in view.
    fn visible_depth(&mut self, id: u64) -> u8 {
        let Some(range) = self.sidebar.view().layout().map(|l| l.rows_in_view.clone()) else {
            return 0;
        };
        range
            .filter_map(|at| self.sidebar.row(at))
            .find(|row| ev_ui::surface::Row::id(row) == id)
            .map_or(0, |row| row.depth)
    }

    /// Whether a surface on screen has rows waiting for the pool.
    pub(crate) fn surfaces_need_frame(&mut self) -> bool {
        let side = self.sidebar_open && self.sidebar.view().layout().is_some_and(|l| l.needs_frame);
        let feed = self.conversation_shown()
            && self
                .tabs
                .active_tab_mut()
                .is_some_and(|t| t.data.view().layout().is_some_and(|l| l.needs_frame));
        side || feed
    }
}

/// What the list says besides its rows: a row for each machine that
/// cannot be listed, with its name and the error, and why no row shows.
fn side_notices(ui: &mut Ui, styles: &crate::theme::Styles, sidebar: &crate::sidebar::Sidebar) {
    for (at, (name, why)) in sidebar.lost().iter().enumerate() {
        let row = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(16.0, 8.0))
            .gap(2.0);
        ui.container(Id::new("lost").with(at as u64), &row, |ui| {
            ui.label_truncated(Id::new("name"), name, &styles.row_title);
            ui.label_truncated(Id::new("why"), why, &styles.row_meta);
        });
    }
    if let Some(words) = sidebar.empty_words() {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(16.0, 12.0));
        ui.container(Id::new("empty-words"), &row, |ui| {
            ui.label(Id::new("words"), words, &styles.control_muted, false);
        });
    }
}

/// The "Archive" footer: a hairline above a 32-point row of muted text.
/// The archive page does not exist yet, so the row is drawn and inert.
fn archive_footer(ui: &mut Ui, styles: &crate::theme::Styles) {
    let t = ui.theme();
    let border = t.border;
    let outer = Style::column().size(Sizing::GROW, Sizing::FIT);
    ui.container(Id::new("archive-footer"), &outer, |ui| {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(1.0))
            .fill(border);
        ui.container(Id::new("line"), &line, |_| {});
        let pad = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(40.0))
            .padding(Edges::xy(12.0, 4.0));
        ui.container(Id::new("pad"), &pad, |ui| {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(32.0))
                .padding(Edges::xy(8.0, 0.0))
                .radius(6.0)
                .align(Align::Start, Align::Center);
            ui.group(Id::new("archive"), Role::Button, "Archive", &row, |ui| {
                ui.label(Id::new("l"), "Archive", &styles.control_muted, false);
            });
        });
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
