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

use crate::app::{Desk, Notice, NoticeHost};
use crate::chrome::composer::{self, Outcome, View, show};
use crate::chrome::message;
use crate::chrome::search as search_bar;
use crate::chrome::statusbar::{
    StatusText, composer_notice, composer_work, paint_work_pulses, status_bar, window_notice,
};
use crate::chrome::titlebar::{self as tabs, MenuButton};
use crate::chrome::{empty, side, toolbar};
use crate::feed::copy::{FeedClipboard, FeedCopy, row_text};
use crate::feed::paint::note;
use crate::icons::{FloatMarks, Icon, Mark};
use crate::pane_ops::{pane_scope, resource_scope};
use crate::panes::{PaneId, Resource};
use crate::theme::{size, slots};

/// The jump-to-latest button's side, how far above the feed's end it
/// floats, and its chevron's.
const JUMP_SIZE: f32 = 28.0;
const JUMP_LIFT: f32 = 12.0;
const JUMP_ICON: f32 = 14.0;

/// The old viewer's "jump to latest": a 28 point square with 6 point
/// corners and a hairline, 12 points above the feed's end, at the right
/// edge of the reading column, with a 14 point chevron. Returns whether
/// it was clicked; its chevron goes to `marks`, which `App::paint_float`
/// draws into the float's own layer, above the button's fill.
fn jump_to_latest(
    ui: &mut Ui,
    area: ev_draw::geom::Rect,
    (left, width): (f32, f32),
    marks: &mut FloatMarks,
) -> bool {
    let corner = Float::Inside {
        id: Id::new("feed"),
        x: Align::End,
        y: Align::End,
        // in the gutter, 12 points clear of the text's right edge: over the
        // column it covers the end of long lines
        offset: Point::new(
            (JUMP_SIZE + 12.0 - (area.w - left - width)).min(0.0),
            -JUMP_LIFT,
        ),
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
            marks.marks().push(Mark {
                id: ui.scoped(Id::new("go")),
                icon: Icon::ChevronDown,
                size: JUMP_ICON,
                slot: ev_ui::slot::TEXT_DIM,
            });
            marks.seal(float);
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
            badge: crate::inbox::badge($s.notices.unread()),
            inbox: $s.notices.open.then_some(&$s.notices.view),
        }
    };
}

impl Desk {
    fn sync_agent_authority(&mut self) {
        // The input authority belongs to the window, not each feed page.
        // No feed with agent links means no directory/name lookup at all.
        if self.covered()
            || !self.tabs.iter().any(|tab| {
                tab.data.has_agent_names()
                    && self.workbench.is_visible(Resource::Session(tab.serial))
            })
        {
            self.agent_authority = None;
        } else if let Some(authority) = crate::feed::view::AgentAuthority::update(
            self.agent_authority.as_ref(),
            self.wiring.directory().load(),
            || {
                self.tabs.iter().filter_map(|child| {
                    let (parent, title) = child.data.loaded_agent_name()?;
                    Some((&child.key, parent, title))
                })
            },
        ) {
            self.agent_authority = Some(authority);
        }
    }

    /// Declares the window for one frame.
    pub(crate) fn declare(&mut self, ui: &mut Ui) {
        self.sync_agent_authority();
        if self
            .tab_menu
            .as_ref()
            .is_some_and(|menu| !self.resource_exists(menu.target))
        {
            self.tab_menu = None;
        }
        self.marks.clear();
        self.work_pulses.clear();
        self.mark_clips.clear();
        self.strip_spans.clear();
        self.float_marks.clear();
        self.draft_frames += 1;
        let column = Style::column().grow();
        ui.container(Id::new("root"), &column, |ui| {
            let now = ui.frame_time().now;
            if let Some(notice) = &mut self.notice {
                notice.presented = false;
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
            let body = Style::row().grow();
            if self.panel.is_some() {
                self.declare_panel(ui);
            } else {
                ui.container(Id::new("body"), &body, |ui| {
                    if self.sidebar_open {
                        if self.local.is_some() {
                            self.local_explorer(ui);
                        } else {
                            self.sidebar_column(ui);
                        }
                    }
                    self.main_column(ui);
                    // over the foot of the pages: their headers stay clear
                    if let Some(notice) = self.notice.as_ref().filter(|notice| !notice.presented)
                        && let Some(area) = ui.rect(Id::new("main"))
                    {
                        window_notice(ui, &notice.text, area.w, &self.styles);
                    }
                });
            }
            // a ready surface can wake the driver without an app request.
            let woke = std::mem::replace(&mut self.woke, "driver");
            let trace = self.meter.line(ui, woke);
            if trace.is_some() {
                let text = StatusText {
                    total: &self.texts.status_total,
                    trace,
                };
                status_bar(ui, &self.sidebar.snapshot().machines, &text);
            }
            self.restore_palette_focus(ui);
            self.declare_palette(ui);
            self.declare_named_assistant_dialog(ui);
            if std::mem::take(&mut self.restore_focus)
                && !self
                    .restore_to
                    .take()
                    .is_some_and(|node| ui.focus_node(node))
                && !self.restore_selected_draft(ui)
            {
                self.focus_selected();
                self.again = true;
            }
            let now = ui.focused();
            if now != self.focused.at {
                self.focused.before = self.focused.at;
                self.follow_focus(ui.geometry(), now);
            }
            self.focused.at = now;
            self.focused.composer = self
                .tabs
                .active_tab()
                .and_then(|t| t.data.composer.field_id);
            self.note_focus();
        });
    }

    // one declaration of the sidebar's bar, header, list and footer
    #[allow(clippy::too_many_lines)]
    fn sidebar_column(&mut self, ui: &mut Ui) {
        // the rows on a card set their second line in the ink that reads
        // there
        let carded = [self.shown_row_id(), self.cursor_row_id()];
        self.sidebar.set_lit(carded);
        let surface = ui.theme().surface;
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
                    labels: &self.sidebar.snapshot().label_choices,
                };
                side_out = side::header(
                    ui,
                    &self.styles,
                    &mut self.filters,
                    &choices,
                    (&self.assistants.rows, self.named_assistants.can_create()),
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
                side_notices(ui, &self.styles, &self.sidebar, &mut marks);
                let response = self.sidebar.declare(ui, ui.focused() == Some(list));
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
                side::footer(ui, &self.styles, &mut marks, &mut side_out);
            });
        });
        self.marks = marks;
        self.toolbar_acts = acts;
        self.notices.bell = panel_out.bell.or(self.notices.bell);
        self.notices.out = panel_out;
        self.side_outcome(side_out);
        // the order of the rows holds still while the pointer is on them or
        // they have the keyboard. The buttons above them hold nothing: a
        // click on New session leaves the pointer there, and the session it
        // starts must show
        let over = self
            .focused
            .sidebar
            .and_then(|list| ui.geometry().get(list).map(|node| node.rect()))
            .zip(ui.input().pointer)
            .is_some_and(|(rect, at)| rect.contains(at));
        let held = (over || focused) && self.window_active;
        if held != self.sidebar_held {
            self.sidebar_held = held;
            self.sidebar.invalidate_hold();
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

    /// apply drags before declaring the geometry that depends on them.
    pub(crate) fn resize_sidebar(&mut self, ui: &mut Ui) {
        if !self.sidebar_open {
            self.sidebar_drag = None;
            return;
        }
        ui.scope(Id::new("grip-float"), |ui| {
            let Some(drag) = ui.response(Id::new("grip")).drag() else {
                if self.sidebar_drag.take().is_some() {
                    self.remember_layout();
                }
                return;
            };
            let (from, wanted) = self
                .sidebar_drag
                .unwrap_or((self.sidebar_width, self.sidebar_width));
            let wanted = wanted + drag.delta.x;
            self.drag_sidebar_to(wanted, from);
            // a collapsed grip leaves the tree, so no release will reach it.
            let ended = drag.ended || !self.sidebar_open;
            self.sidebar_drag = (!ended).then_some((from, wanted));
            if ended {
                self.remember_layout();
            }
        });
    }

    fn main_column(&mut self, ui: &mut Ui) {
        for pane in self.panes.panes() {
            ui.retain_absolute_scope(pane_scope(pane.id()));
        }
        for tab in self.tabs.iter() {
            if !self.resource_visible(Resource::Session(tab.serial)) {
                ui.retain_absolute_scope(resource_scope(Resource::Session(tab.serial)));
            }
        }
        for view in self.views.iter() {
            if !self.resource_visible(Resource::View(view.serial)) {
                ui.retain_absolute_scope(resource_scope(Resource::View(view.serial)));
            }
        }
        for page in [crate::pages::Page::Home, crate::pages::Page::Settings] {
            if let Some(serial) = self.pages.serial(page)
                && !self.resource_visible(Resource::Page(serial))
            {
                ui.retain_absolute_scope(resource_scope(Resource::Page(serial)));
            }
        }
        let window = ui.input().size;
        let machine = self.only_machine();
        let style = Style::column().grow().fill(ui.theme().background);
        ui.container(Id::new("main"), &style, |ui| {
            if !self.covered() {
                self.declare_workbench_chrome(ui);
            }
            self.leading_workbench_chrome(ui);
            self.sync_menus(ui);
            if self.covered() || self.command_resource().is_none() {
                let pane = self.panes.command();
                let sidebar = if self.sidebar_open {
                    self.sidebar_width
                } else {
                    0.0
                };
                ui.absolute_scope(pane_scope(pane), |ui| {
                    self.pane_strip(ui, pane, true, (window.w - sidebar).max(0.0));
                });
                if self.archives.is_some() {
                    self.declare_archives(ui);
                    return;
                }
                if self.machine_page.is_some() {
                    self.declare_machine_page(ui);
                    return;
                }
                if let Some(gallery) = &mut self.gallery {
                    let dark = gallery.show(
                        ui,
                        &self.cx,
                        &self.styles,
                        &self.keys,
                        &mut self.marks,
                        (self.dark, (window.w - sidebar).max(0.0)),
                    );
                    if let Some(dark) = dark {
                        self.set_dark(ui, dark);
                        ui.request_frame();
                    }
                    return;
                }
                if self.local.is_some() {
                    return;
                }
                if self.tabs.active().is_none() && self.views.shown.is_none() {
                    if empty::is_home(self.ever_opened, !self.pending.is_empty()) {
                        // a window with nothing to open starts on Home,
                        // its tab drawn from the next frame
                        self.open_home();
                        ui.request_frame();
                        return;
                    }
                    let facts = empty::Facts {
                        height: window.h,
                        any_sessions: self.sidebar.snapshot().total > 0,
                        machine: machine.as_deref(),
                    };
                    let out = empty::ready(ui, &self.styles, &facts, &mut self.marks);
                    if out.directory {
                        self.open_directory_page();
                    } else if out.general {
                        self.start_general();
                    }
                    return;
                }
            } else {
                self.declare_panes(ui);
            }
            self.declare_view_menu(ui);
            self.tab_menu_frame(ui);
        });
    }

    pub(crate) fn pane_strip(&mut self, ui: &mut Ui, id: PaneId, leading: bool, width: f32) {
        let selected = self.panes.pane(id).and_then(crate::panes::Pane::selected);
        let edge = if self.covered() {
            self.page_scrolled()
        } else {
            match selected {
                Some(Resource::Session(serial)) => self
                    .tabs
                    .find_serial(serial)
                    .and_then(|at| self.tabs.get_mut(at))
                    .is_some_and(|tab| {
                        tab.data
                            .view()
                            .layout()
                            .is_some_and(|layout| layout.scroll > 0.5)
                    }),
                _ => self.panes.command() == id && self.page_scrolled(),
            }
        };
        let enabled = self.local.is_none()
            && !self.covered()
            && selected
                .and_then(|resource| self.resource_owner(resource))
                .is_some();
        let facts = tabs::Facts {
            leading: if self.sidebar_open || self.local.is_some() {
                0.0
            } else {
                let rect = self.workbench.pane_rect(id).unwrap_or_default();
                let island = crate::chrome::toolbar::LIGHTS
                    + crate::theme::height::CONTROL
                    + crate::theme::space::S8;
                if leading && self.covered() {
                    island
                } else if rect.y < crate::theme::height::STRIP
                    && rect.y + crate::theme::height::STRIP > 0.0
                {
                    (island - rect.x).clamp(0.0, rect.w)
                } else {
                    0.0
                }
            },
            width,
            drag_pointer: self.drag_scroll_pointer(),
            focused: self.panes.command() == id,
            assistants: self.assistants.rows.len(),
            covered: self.covered(),
            edge,
            menu: MenuButton {
                enabled,
                items: self.view_menu.as_deref().filter(|_| {
                    enabled
                        && self
                            .view_menu_origin
                            .is_some_and(|(origin, _)| origin == id)
                }),
            },
        };
        let pane = self.panes.pane(id).expect("declared pane");
        let span = tabs::strip(
            ui,
            &self.styles,
            &self.tabs,
            (&self.views, &self.pages),
            pane,
            &facts,
            &mut self.marks,
            &mut self.mark_clips,
            &mut self.actions,
        );
        self.strip_spans.extend(span);
    }

    fn declare_view_menu(&mut self, ui: &mut Ui) {
        let Some((pane, _)) = self.view_menu_origin else {
            return;
        };
        let Some(items) = self.view_menu.as_deref() else {
            return;
        };
        if self.covered() {
            return;
        }
        let mut picked = crate::chrome::viewmenu::Out::default();
        ui.absolute_scope(pane_scope(pane), |ui| {
            ui.scope(Id::new("pane-root"), |ui| {
                ui.scope(Id::new("tabs-bar"), |ui| {
                    picked = crate::chrome::viewmenu::menu(
                        ui,
                        &self.styles,
                        Id::new("view-menu"),
                        items,
                        &self.view_menu_cursor,
                    );
                });
            });
        });
        self.view_menu_out(picked);
    }

    pub(crate) fn resource_page(
        &mut self,
        ui: &mut Ui,
        resource: Resource,
        width: f32,
        pane_height: f32,
        clipboard: &mut FeedClipboard,
    ) {
        ui.absolute_scope(resource_scope(resource), |ui| {
            // the panel is as high as what it holds
            let style = if self.panel.is_some() {
                Style::column().size(Sizing::GROW, Sizing::FIT)
            } else {
                Style::column().grow()
            };
            ui.control(
                Id::new("resource-root"),
                Role::None,
                "",
                &style,
                |ui, _| match resource {
                    Resource::Page(serial) => match self.pages.kind(serial) {
                        Some(crate::pages::Page::Home) => self.declare_start(ui),
                        Some(crate::pages::Page::Pending) => self.declare_pending_start(ui, serial),
                        Some(crate::pages::Page::Settings) => {
                            // the page fits its pane, not the window
                            self.settings_width = Some(width);
                            self.declare_settings(ui);
                        }
                        None => {}
                    },
                    Resource::Session(serial) => {
                        if let Some(index) = self.tabs.find_serial(serial) {
                            self.named_assistant_header(ui, index);
                            self.find_bar(ui, index);
                            self.feed_page(ui, index, width, pane_height, clipboard);
                        }
                    }
                    Resource::View(serial) => match self.views.get(serial).map(|view| &view.body) {
                        Some(crate::views::Body::File(_)) => {
                            self.file_page(ui, serial, width);
                        }
                        Some(crate::views::Body::Preview(_)) => {
                            self.preview_tab_page(ui, serial, clipboard);
                        }
                        Some(crate::views::Body::Terminal(_)) => self.term_page(ui, serial),
                        Some(crate::views::Body::Review(_)) => {
                            self.review_page(ui, serial, width, clipboard);
                        }
                        Some(crate::views::Body::Recorded(_)) => {
                            self.recorded_page(ui, serial, clipboard);
                        }
                        Some(_) => self.view_page(ui, serial),
                        None => {}
                    },
                },
            );
        });
    }

    /// The active tab: the feed and the composer.
    #[allow(clippy::too_many_lines)] // one resource declaration
    fn feed_page(
        &mut self,
        ui: &mut Ui,
        index: usize,
        pane_width: f32,
        pane_height: f32,
        clipboard: &mut FeedClipboard,
    ) {
        let Some(serial) = self.tabs.get(index).map(|tab| tab.serial) else {
            return;
        };
        let (mut click, mut jump) = (None, false);
        let mut feed_node = None;
        let mut keys = FeedKeys::default();
        let mut turn_act = None;
        let mut setup_act = None;
        let mut fork_at = None;
        let mut transcript_at = None;
        let command = self
            .tabs
            .get(index)
            .is_some_and(|tab| self.command_resource() == Some(Resource::Session(tab.serial)));
        let focus_feed = command && std::mem::take(&mut self.focus_feed);
        let unstarted = self.unstarted_assistant(index);
        let mut earlier = None;
        let room = self.panel_room(index);
        let mut copy_candidates = Vec::new();
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.data.sync_agent_names(self.agent_authority.as_ref());
            let below = tab.data.end_below();
            ui.scope(Id::new("tab").with(tab.serial), |ui| {
                if focus_feed {
                    ui.focus(Id::new("feed"));
                }
                tab.data.tick_setup(ui);
                let composer = &tab.data.composer;
                // Only the empty box at the start of a frame can ask for
                // a retained range. A later slash dismissal must not make
                // an earlier Copy of a draft fall through to the feed.
                let target = composer.field_id.filter(|_| {
                    command
                        && composer.draft.is_none()
                        && composer.attach.is_empty()
                        && composer.field.is_empty()
                });
                let view = tab.data.shown_view();
                let response = crate::panel::declare_feed(ui, view, serial, room, target.map(|id| (id, &mut copy_candidates)));
                if response.response.secondary_clicked()
                    && let Some((at, action)) = crate::feed_ops::action_at_secondary(ui, response.response.id(), &mut tab.data, self.wiring.hub())
                {
                    self.link_menu = Some(crate::feed_ops::LinkMenu { serial: tab.serial, at, action });
                }
                setup_act = tab.data.setup_actions(ui, &self.styles);
                if let Some((order, text)) = response.selection_copy {
                    clipboard.offer(order, FeedCopy::Text(text));
                }
                feed_node = Some(response.response.id());
                tab.data.presented_node = feed_node;
                // a shell reference under the pointer shows its call's card
                let cited = response
                    .hover
                    .as_ref()
                    .filter(|h| h.present)
                    .and_then(|h| crate::ref_card::cited(&tab.data, h));
                if response.response.hovered() {
                    let previous = self
                        .ref_card
                        .as_ref()
                        .filter(|_| self.ref_card_owner == Some(tab.serial));
                    self.ref_card =
                        cited.and_then(|call| crate::ref_card::card(&tab.data, call, previous));
                    self.ref_card_owner = Some(tab.serial);
                    if let Some(card) = &self.ref_card {
                        crate::ref_card::show(ui, &self.styles, card);
                    }
                } else if self.ref_card_owner == Some(tab.serial) {
                    self.ref_card = None;
                    self.ref_card_owner = None;
                }
                if let Some((_, id)) = self.pending_jump.take_if(|(key, _)| *key == tab.key)
                    && tab.data.jump_to_row(id, ui)
                    && let Some(persist) = &self.persist
                {
                    persist.folds(&tab.key, &tab.data, self.compact);
                }
                if command {
                    self.focused.feed = Some(response.response.id());
                }
                click.clone_from(&response.click);
                let feed_id = response.response.id();
                keys = feed_input(ui, feed_id, tab.data.searching(), tab.data.has_fold_focus());
                if keys.moved && tab.data.snapshot().history_more
                    && tab.data.view().layout().is_some_and(|l| l.scroll < 160.0)
                {
                    earlier = Some(tab.key.clone());
                }
                if keys.moved || response.selection_dragging {
                    tab.data.reader_scrolled();
                }
                // the feed steps through its fold headings with Tab and
                // hands the keyboard on past the last one
                if ui.focused() == Some(feed_id) {
                    ui.keep_tabs(feed_id);
                    let column = ui.rect(Id::new("feed")).map_or((0.0, 0.0), |area| tab.data.column(area.w));
                    if ui.focus_visible()
                        && let Some((rect, label)) = tab.data.fold_focus_ring()
                        && let Some(area) = ui.rect(Id::new("feed"))
                    {
                        fold_ring(ui, area, rect, column, label);
                    }
                }
                // a click belongs to the message that owned the control
                // on screen, even if later input moved the pointer away
                if let Some(head) = tab.data.hovered_message()
                    && let Some(order) = message::copy_order(ui, head)
                    && let Some(at) = tab.data.view().surface().row_index(head)
                    && let Some((range, role)) = tab.data.message(at)
                    && range.start == at
                {
                    clipboard.offer(order, FeedCopy::Text(tab.data.message_source(range, role)));
                }
                if let Some(head) = tab.data.hovered_message()
                    && message::fork_clicked(ui, head)
                {
                    fork_at = Some(head);
                }
                if let Some(head) = tab.data.hovered_message()
                    && let Some((id, incarnation, seq)) = tab.data.answer_transcript(head)
                    && message::transcript_clicked(ui, id)
                {
                    transcript_at = Some((incarnation.to_owned(), seq));
                }
                // a prompt's turn actions act on the turn that holds it: the
                // row above a turn's first prompt, further up for one sent
                // while the turn ran. walked only on a click
                if let Some(head) = tab.data.hovered_message()
                    && let Some(act) = message::turn_act(ui, head)
                    && let Some(at) = tab.data.view().surface().row_index(head)
                    && let Some((turn, id)) = (0..at).rev().find_map(|i| {
                        let row = tab.data.row(i)?;
                        matches!(&*row.body, ev_live::RowBody::Turn(_)).then_some((i, row.id.0))
                    })
                {
                    turn_act = Some((act, turn, id));
                }
                // the message under the pointer shows its controls
                let over = response
                    .hover
                    .as_ref()
                    .filter(|h| h.present)
                    .map(|h| h.index);
                let copy_focused = tab.data.hovered_message().is_some_and(|head| message::copy_focused(ui, head));
                let hot = message::pointer_on(ui) || copy_focused;
                let over = if copy_focused { None } else { over };
                let hovered = tab.data.track_hover(over, hot).cloned();
                if let Some(hovered) = hovered
                    && let Some(rect) = tab.data.head_rect(&hovered)
                {
                    let (left, width) = tab.data.column(rect.w);
                    let at = (rect.x + left + width, rect.y);
                    let history = tab.data.view().surface().row_index(hovered.head)
                        .is_some_and(|at| at < tab.data.snapshot().history_len);
                    message::controls(
                        ui,
                        &mut self.float_marks,
                        Id::new("feed"),
                        at,
                        (hovered.head, history),
                        hovered.role == ev_live::row::model::Role::Answer,
                        tab.data.answer_transcript(hovered.head).map(|(id, _, _)| id),
                    );
                    if let Some(bottom) = tab.data.delegated_bottom(&hovered) {
                        message::delegated(ui, &self.styles, Id::new("feed"), (at.0, bottom), hovered.head);
                    }
                }
                if let Some(order) = keys.copy
                    && let Some(hover) = &response.hover
                    && let Some(row) = tab.data.row(hover.index).filter(|row| row.id.0 == hover.id)
                {
                    // a shell call copies its whole transcript, which the
                    // data plane builds: the rows only hold a cut of it
                    let copy = if matches!(&*row.body, ev_live::RowBody::Tool(l) if &*l.name == "shell") {
                        FeedCopy::Shell { key: tab.key.clone(), row: row.id }
                    } else {
                        FeedCopy::Text(row_text(&row.body))
                    };
                    clipboard.offer(order, copy);
                }
                if let Some((order, text)) = tab.data.copy_code_controls(ui, &mut self.float_marks) {
                    clipboard.offer(order, FeedCopy::Text(text));
                }
                tab.data.diagram_header_controls(ui, &self.styles, self.workbench.transcript_width(serial), self.md_retirement.tiles(self.wiring.hub()));
                if below && let Some(area) = ui.rect(Id::new("feed")) {
                    let column = tab.data.column(area.w);
                    jump = jump_to_latest(ui, area, column, &mut self.float_marks);
                }
                // A blank feed has no scroll range after a run of empty journals.
                if tab.data.snapshot().history_more && tab.data.snapshot().rows.is_empty() {
                    let anchor = Float::Inside {
                        id: Id::new("feed"),
                        x: Align::Center,
                        y: Align::Center,
                        offset: Point::default(),
                    };
                    ui.floating_clipped(Id::new("history"), anchor, Id::new("feed"), &Style::row(), |ui| {
                        if ui.button(Id::new("earlier"), "Load earlier messages").clicked() {
                            earlier = Some(tab.key.clone());
                        }
                    });
                } else if unstarted
                    && let Some(area) = ui.rect(Id::new("feed"))
                {
                    assistant_words(ui, &self.styles, area.w, &tab.key.machine);
                }
                // where the find bar floats in the next frame
                if let Some(area) = ui.rect(Id::new("feed")) {
                    tab.data.find_area = Some(area);
                }
            });
        }
        if jump && let Some(tab) = self.tabs.get_mut(index) {
            tab.data.jump_to_latest(ui);
        }
        if let Some(click) = click {
            self.feed_click_at(index, &click);
        }
        if let Some(key) = earlier {
            self.wiring.hub().earlier_messages(&key);
        }
        // opening a linked session can evict an earlier registry entry:
        // the actions below find this tab again
        let Some(index) = self.tabs.find_serial(serial) else {
            return;
        };
        match setup_act {
            Some(note::SetupAct::Retry) => self.retry_sources(index),
            Some(note::SetupAct::Edit) => {
                // Home takes the window: this tab is no longer the page
                self.edit_sources(index);
                return;
            }
            None => {}
        }
        if let Some(head) = fork_at {
            self.fork_message(index, head);
        }
        if let Some((incarnation, seq)) = transcript_at
            && let Some(key) = self.tabs.get(index).map(|tab| tab.key.clone())
        {
            self.open_answer_transcript(&key, seq, incarnation);
        }
        match turn_act {
            Some((message::TurnAct::Context, _, turn)) => {
                if let Some(key) = self.tabs.get(index).map(|tab| tab.key.clone()) {
                    self.open_context(&key, turn);
                }
            }
            Some((message::TurnAct::Collapse, at, _)) => {
                self.toggle_fold_at(index, at);
            }
            None => {}
        }
        // opening a linked session can evict an earlier registry entry.
        let Some(index) = self.tabs.find_serial(serial) else {
            return;
        };
        self.feed_keys_at(index, &keys, feed_node, ui);
        self.take_edit_key_at(index, ui);
        self.composer_page(ui, index, pane_width, pane_height, &mut copy_candidates);
    }

    fn unstarted_assistant(&self, index: usize) -> bool {
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        let shown = tab.data.snapshot();
        if shown.status != ev_live::Status::Live || !shown.rows.is_empty() || shown.closed {
            return false;
        }
        let snap = self.wiring.directory().load();
        snap.assistants
            .iter()
            .any(|s| s.key == tab.key && s.extra.as_ref().is_none_or(|e| e.earlier.is_none()))
    }

    /// The find bar of the active conversation, over the feed as the
    /// frame on screen laid it out. It is the first float declared:
    /// floats stack in the order they are declared, so every menu and
    /// panel the window opens draws above it and takes the pointer first.
    fn find_bar(&mut self, ui: &mut Ui, index: usize) {
        let area = self.tabs.get(index).and_then(|tab| tab.data.find_area);
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let Some(search) = tab.data.search() else {
            return;
        };
        let Some(mut area) = area else {
            // the feed shows from this frame on: the bar from the next
            ui.request_frame();
            return;
        };
        let top = area.y;
        // a match in the first rows cannot scroll below the bar: the bar
        // steps aside and hangs under the match's row
        let current = search
            .current()
            .and_then(|at| search.set().get(at))
            .map(|m| m.row);
        let view = tab.data.view();
        let at_top = view.layout().is_some_and(|l| l.scroll < 0.5);
        if let Some(row) = current
            .and_then(|id| view.surface().row_rect(id))
            .filter(|_| at_top)
            && row.y < area.y + search_bar::REVEAL_INSET
            && row.y + row.h < area.y + area.h / 2.0
        {
            area.y = row.y + row.h;
        }
        let Some(search) = tab.data.search() else {
            return;
        };
        // the tab's scope: the field's state belongs to its session
        let mut out = search_bar::Outcome::default();
        let (styles, marks) = (&self.styles, &mut self.float_marks);
        ui.scope(Id::new("tab").with(tab.serial), |ui| {
            out = search_bar::bar(
                ui,
                styles,
                search.bar_input(),
                marks,
                (Id::new("feed"), area.w),
                area.y - top,
                "Search this chat",
            );
        });
        if out != search_bar::Outcome::default() {
            self.search_outcome_at(index, out, ui);
        }
    }

    /// The composer of the active tab, declared in the tab's scope so its
    /// state belongs to the session.
    #[allow(clippy::too_many_lines)] // one tab composer: its waits, view and outcome
    fn composer_page(
        &mut self,
        ui: &mut Ui,
        index: usize,
        pane_width: f32,
        pane_height: f32,
        copy_candidates: &mut Vec<(usize, String)>,
    ) {
        let requests = std::sync::Arc::clone(&self.requests);
        let Some(serial) = self.tabs.get(index).map(|tab| tab.serial) else {
            return;
        };
        self.plan_sync(index);
        self.settle_plans();
        let inset = (self.panel.as_ref()).map_or(crate::theme::size::INSET, |_| crate::panel::EDGE);
        ui.scope(Id::new("tab").with(serial), |ui| {
            self.fork_controls(ui, index, inset);
        });
        let command = self.command_resource() == Some(Resource::Session(serial));
        let goes_on = self.tabs.get(index).is_some_and(|tab| {
            tab.data.facts().closed && (tab.data.assistant || self.is_assistant(&tab.key))
        });
        let switching = goes_on
            && self.tabs.get(index).is_some_and(|tab| {
                self.following_assistant(&tab.key) || tab.data.recovered_assistant
            });
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let snap = std::sync::Arc::clone(tab.data.facts());
        tab.data
            .composer
            .set_controller(&snap.controller.client, snap.controller.ours);
        tab.data
            .composer
            .set_settings(&snap.facts.provider, &snap.model, &snap.effort);
        tab.data.composer.reconcile_planning(&snap);
        if tab
            .data
            .composer
            .resume_planning_send(self.wiring.hub(), &tab.key, &snap)
        {
            tab.data.follow_latest();
        }
        // what answering the approval on the feed's row asks of the reader
        let note = ui.state::<composer::decision::Note>(Id::new("approval-note"));
        let note = note.text(
            tab.data.composer.other_controller(),
            tab.data.composer.decision_note(),
        );
        let shown = tab.data.snapshot();
        let waits = crate::feed::model::Waits {
            approval: shown.approval_row.filter(|_| !shown.closed),
            question: shown.question_row.filter(|_| !shown.closed),
            busy: tab.data.composer.decision_row(),
            note,
            cards: self.questions.cards(&tab.key),
            revision: 0,
        };
        tab.data.set_waits(waits);
        let planning = snap
            .facts
            .planning_pending
            .unwrap_or_else(|| snap.facts.planning.as_ref().is_some_and(|p| p.enabled));
        let stand = snap
            .facts
            .goal
            .as_ref()
            .map(|goal| crate::slash::Stand::of(goal));
        let state = self.voice.state();
        let replying = tab.data.composer.replying.clone();
        let mut view = View {
            pane_width,
            mode: composer::Mode::of(planning, stand),
            machine: Some(&tab.key.machine),
            question: snap.question.as_deref().or(replying.as_deref()),
            running: snap.running,
            shell_running: snap.human_shell_running,
            work_above: false,
            closed: snap.closed && !switching,
            goes_on,
            inset,
            pending: requests.pending(&tab.key),
            waiting: &snap.pending,
            keys: &self.keys,
            plan: crate::plan_ops::line(&snap, self.plans.get(&tab.key)),
            planning_pending: snap.facts.planning_pending,
            open_turn: snap
                .open_turn
                .as_ref()
                .filter(|_| !snap.human_shell_running),
            voice: cfg!(target_os = "macos") && !crate::voice_ops::live_here(&state, &tab.key),
        };
        let mut voice_act = None;
        let key = tab.key.clone();
        let mut out = Outcome::default();
        let composer = &mut tab.data.composer;
        let copy_feed = (command && composer.attach.is_empty() && !copy_candidates.is_empty())
            .then_some(copy_candidates);
        composer.set_voice_choices(crate::voice_ops::choices(&state, &key));
        let (marks, styles) = (&mut self.marks, &self.styles);
        ui.scope(Id::new("tab").with(tab.serial), |ui| {
            if let Some(text) = Notice::present(
                &mut self.notice,
                NoticeHost::Resource(Resource::Session(serial)),
            ) {
                composer_notice(ui, text, styles);
            }
            let slot = crate::draft_editor::Slot {
                pane_height,
                frame: self.draft_frames,
                marks: &mut self.float_marks,
            };
            if !snap.closed {
                voice_act = self.voice_ui.strip(
                    ui,
                    styles,
                    &state,
                    &key,
                    self.window_active.then_some(&self.voice),
                );
            }
            view.work_above =
                composer_work(ui, &snap, inset, self.window_active, &mut self.work_pulses);
            out = show(ui, styles, composer, &view, marks, Some(slot), copy_feed);
        });
        if let Some(action) = voice_act.or(out.voice.then_some(crate::voice_ops::Act::Start)) {
            self.voice_action(&key, action, None);
        }
        // a picker that opened asks for its lists in this frame
        self.fetch_models_at(index, ui);
        if out != Outcome::default() {
            self.composer_outcome_at(index, &out);
        }
        // Setup can post a goal or start uploads. Apply this frame's edits
        // first, and only continue if the same composer is still visible.
        if self.canvas.is_some() || self.tabs.get(index).is_none_or(|tab| tab.serial != serial) {
            return;
        }
        self.send_held_at(index);
    }

    /// Goes on with what was entered for a new session: its setup, then the
    /// next held message.
    fn send_held_at(&mut self, index: usize) {
        self.start_setup_at(index);
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let snap = std::sync::Arc::clone(tab.data.facts());
        if tab
            .data
            .composer
            .submit_held(self.wiring.hub(), &tab.key, &snap)
        {
            // the first message is a send: its answer is followed, as
            // after a send from the composer
            tab.data.follow_latest();
            self.again = true;
        }
        if let Some(opening) = tab.data.composer.take_announced() {
            self.wiring
                .hub()
                .show_opening(&tab.key, opening.0.as_deref());
        }
    }

    /// The same for the tabs that are not on screen: a message the reader
    /// entered does not wait for them to look. Those on screen go on after
    /// their composer took the frame's keys.
    pub(crate) fn send_held_behind(&mut self) {
        // a picture being marked may be one a held message waits for
        if self.canvas.is_some() {
            return;
        }
        for index in 0..self.tabs.len() {
            let Some(serial) = self
                .tabs
                .get(index)
                .filter(|tab| tab.data.composer.waits_to_send())
                .map(|tab| tab.serial)
            else {
                continue;
            };
            if self.resource_visible(Resource::Session(serial)) {
                continue;
            }
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            tab.data.sync_facts(self.wiring.hub());
            let snap = std::sync::Arc::clone(tab.data.facts());
            let composer = &mut tab.data.composer;
            composer.set_controller(&snap.controller.client, snap.controller.ours);
            composer.set_settings(&snap.facts.provider, &snap.model, &snap.effort);
            composer.reconcile_planning(&snap);
            self.send_held_at(index);
        }
    }

    /// Paints the two surfaces into the nodes `declare` reserved.
    /// Draws the chrome's icons; the Details tab's are clipped to its
    /// scroll area.
    fn paint_marks(&mut self, cx: &mut PaintCx) {
        self.icons.paint_clipped(cx, &self.marks, &self.mark_clips);
        paint_work_pulses(cx, &self.work_pulses);
    }

    // Stage every affected surface before publishing any of them. The old
    // presentation remains usable until the pool has each visible row ready.
    fn prepare_transcript_release(&mut self, cx: &PaintCx) -> bool {
        let mut ready = true;
        for &resource in &self.workbench.visible {
            if let Resource::Session(serial) = resource
                && let Some(width) = self.workbench.transcript_width(serial)
                && let Some(index) = self.tabs.find_serial(serial)
                && let Some(tab) = self.tabs.get_mut(index)
                && let Some(rect) = tab.data.view().visible_rect(cx)
                && width.to_bits() != rect.w.to_bits()
            {
                let view = tab.data.view();
                view.stage_reflow(cx, rect);
                ready &= view.reflow_ready();
            }
        }
        ready
    }

    fn present_details(&mut self, serial: u64) {
        if let Some(view) = self.views.get(serial)
            && matches!(&view.body, crate::views::Body::Details)
            && let Some(details) = self.details.get_mut(&view.owner)
        {
            if details
                .pending_goal
                .as_ref()
                .is_some_and(|(pending, _)| *pending == serial)
            {
                details.shown_goal = details
                    .pending_goal
                    .take()
                    .and_then(|(serial, goal)| goal.map(|goal| (serial, goal)));
            }
            if details
                .pending_transcript
                .as_ref()
                .is_some_and(|(pending, _)| *pending == serial)
                && let Some((_, presented)) = details.pending_transcript.take()
            {
                details.shown_transcript = presented;
            }
        }
    }

    pub(crate) fn paint_surfaces(&mut self, cx: &mut PaintCx) {
        if self.sidebar_open && self.local.is_none() {
            self.sidebar.view().paint(cx);
            self.paint_selection(cx);
            self.paint_cursor(cx);
        }
        self.paint_archives(cx);
        self.paint_marks(cx);
        tabs::paint_fades(cx, &self.strip_spans);
        self.paint_home_chips(cx);
        if let Some(gallery) = &mut self.gallery {
            gallery.paint(cx);
        }
        self.reconcile_refinement_owners();
        if !self.covered() {
            let releasing = self.workbench.transcript_releasing;
            let ready = releasing && self.prepare_transcript_release(cx);
            for at in 0..self.panes.panes().len() {
                let Some(resource) = self.panes.panes()[at].selected() else {
                    continue;
                };
                if !self.resource_visible(resource) {
                    continue;
                }
                match resource {
                    Resource::Page(serial) => {
                        if let Some(pending) = self.pending_starts.get_mut(&serial) {
                            pending.paint(cx);
                            crate::attach_ops::paint_thumbs(cx, &pending.composer.thumbs);
                        }
                    }
                    Resource::Session(serial) => {
                        if let Some(index) = self.tabs.find_serial(serial) {
                            if let Some(tab) = self.tabs.get_mut(index) {
                                let held = self.workbench.transcript_width(serial);
                                let mut prepared = false;
                                let held = if releasing || held.is_none() {
                                    let width = tab.data.view().visible_rect(cx).map(|rect| rect.w);
                                    if releasing {
                                        prepared = held.zip(width).is_some_and(|(old, new)| {
                                            old.to_bits() != new.to_bits()
                                        });
                                        if ready && prepared {
                                            tab.data.view().commit_reflow();
                                        }
                                        None
                                    } else {
                                        self.workbench.hold_transcript_width(serial, width)
                                    }
                                } else {
                                    held
                                };
                                if tab.data.paint_stand_in(cx) {
                                    self.paint_chips_at(cx, index);
                                    continue;
                                }
                                tab.data.fence_rasters();
                                tab.data.paint_panned(
                                    cx,
                                    held,
                                    prepared,
                                    self.md_retirement.tiles(self.wiring.hub()),
                                );
                                // quick chat has its own animated reveal clip
                                if self.panel.is_none() {
                                    tab.data.paint_bottom_fade(cx);
                                }
                                if let Some(draft) = tab.data.composer.draft.as_mut() {
                                    draft.paint(cx, self.draft_frames);
                                }
                                if (!prepared || ready)
                                    && let Some(rect) = tab.data.view().rect(cx)
                                    && (tab.data.after_paint(rect, cx.scale())
                                        | tab.data.sync_rasters(self.wiring.hub()))
                                {
                                    cx.request_frame();
                                }
                            }
                            self.paint_chips_at(cx, index);
                        }
                    }
                    Resource::View(serial) => {
                        self.present_details(serial);
                        if !self.paint_file(cx, serial)
                            && !self.paint_preview_tab(cx, serial)
                            && !self.views.paint_term(cx, serial)
                            && !self.paint_review(cx, serial)
                            && !self.paint_recorded_review(cx, serial)
                        {
                            self.paint_timeline(cx, serial);
                        }
                    }
                }
            }
            if ready {
                self.workbench.finish_transcript_release();
            }
        }
    }

    /// Marks the session open in the active tab with a card, as the old
    /// viewer does: a rounded fill under the row's text, drawn as a
    /// transient instance over the row's chunk so the chunk is not
    /// prepared again when the tab changes. The row under the pointer
    /// gets the hover fill, and the row the keyboard is on the selected
    /// one.
    fn paint_selection(&mut self, cx: &mut PaintCx) {
        let selected = self.shown_row_id();
        let cursor = self.cursor_row_id();
        // the row the keyboard is on and the one on screen are one row:
        // it takes the stronger fill alone (fills stacked would be darker
        // than any role), and so differs from a selected row
        if let Some(id) = selected
            && Some(id) != cursor
        {
            self.paint_card(cx, id, Paint::indexed(slots::SELECTED));
        }
        let hovered = self
            .sidebar
            .view()
            .hover()
            .filter(|h| h.present)
            .map(|h| h.id)
            .filter(|id| Some(*id) != selected && Some(*id) != cursor);
        if let Some(id) = hovered {
            self.paint_card(cx, id, Paint::indexed(ev_ui::slot::HOVER));
        }
    }

    /// The id of the row the keyboard is on.
    fn cursor_row_id(&mut self) -> Option<u64> {
        let at = self.sidebar.cursor()?;
        self.sidebar.id_at(at)
    }

    /// The card of the row the keyboard is on: `fill_2`, and `fill_3` when
    /// it is also the row on screen. No ring.
    fn paint_cursor(&mut self, cx: &mut PaintCx) {
        let Some(id) = self.cursor_row_id() else {
            return;
        };
        let slot = if self.shown_row_id() == Some(id) {
            crate::theme::role::FILL_3
        } else {
            slots::SELECTED
        };
        self.paint_card(cx, id, Paint::indexed(slot));
    }

    /// A card of `paint` behind the row `id`, when it is in view: one
    /// chrome bleed outside the row's text on both sides, with the control
    /// corner.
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
        let card = ev_draw::geom::Rect::new(
            row.x + crate::sidebar::PAD,
            row.y + (row.h - crate::sidebar::CARD) / 2.0,
            (row.w - 2.0 * crate::sidebar::PAD).max(0.0),
            crate::sidebar::CARD,
        );
        let slot = cx.frame().slot(DrawSlot::new(Point::default(), clip, 1.0));
        cx.frame().mid(
            Instance::quad(card, paint).radius(crate::theme::radius::CONTROL),
            slot,
        );
    }
}

/// The widest the words over an assistant's empty feed wrap.
const ASSISTANT_WORDS: f32 = 360.0;

/// What an assistant is and what to ask it in a new conversation.
fn assistant_words(ui: &mut Ui, styles: &crate::theme::Styles, area: f32, machine: &str) {
    use crate::theme::{role, space};
    let at = Float::Inside {
        id: Id::new("feed"),
        x: Align::Center,
        y: Align::Center,
        offset: Point::default(),
    };
    let block = Style::column()
        .size(
            Sizing::Fixed((area - 2.0 * space::S24).clamp(1.0, ASSISTANT_WORDS)),
            Sizing::FIT,
        )
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    ui.floating_clipped(
        Id::new("assistant-words"),
        at,
        Id::new("feed"),
        &Style::row(),
        |ui| {
            ui.container(Id::new("words"), &block, |ui| {
                let title = &styles.ui_medium;
                if machine == "local" {
                    ui.label(Id::new("what"), "This machine's assistant", title, false);
                } else {
                    let row = Style::row().gap(space::S4);
                    ui.container(Id::new("whose"), &row, |ui| {
                        ui.label(Id::new("what"), "Assistant on", title, false);
                        ui.label(Id::new("machine"), machine, title, false);
                    });
                }
                let quiet = styles.label.with_paint(Paint::indexed(role::TEXT_2));
                // a label a line, so that each is centred on its own
                ui.label(
                    Id::new("lasts"),
                    "One conversation that never ends.",
                    &quiet,
                    true,
                );
                ui.label(
                    Id::new("ask"),
                    "Ask what is running, or what happened here.",
                    &quiet,
                    true,
                );
            });
        },
    );
}

/// What the list says besides its rows: a notice for each machine that
/// cannot be listed, with its name and the error, and why no row shows.
/// Both start on the sidebar's text edge.
fn side_notices(
    ui: &mut Ui,
    styles: &crate::theme::Styles,
    sidebar: &crate::sidebar::Sidebar,
    marks: &mut Vec<Mark>,
) {
    use crate::theme::{icon, role, side, space};
    let quiet = styles.row_meta.with_paint(Paint::indexed(role::TEXT_2));
    for (at, (name, why)) in sidebar.lost().iter().enumerate() {
        // a mark and small quiet words: a row in a session's size and
        // ink read as a session
        let notice = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(side::TEXT, space::S8))
            .gap(space::S8);
        ui.container(Id::new("lost").with(at as u64), &notice, |ui| {
            crate::icons::declare(
                ui,
                marks,
                Id::new("mark"),
                Icon::CircleAlert,
                icon::SMALL,
                role::TEXT_3,
            );
            let words = Style::column().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("words"), &words, |ui| {
                let line = Style::row().size(Sizing::GROW, Sizing::FIT);
                ui.container(Id::new("line"), &line, |ui| {
                    ui.label(Id::new("what"), "Cannot reach ", &quiet, false);
                    ui.label_truncated(Id::new("name"), name, &quiet);
                });
                ui.label_truncated(Id::new("why"), why, &styles.row_meta);
            });
        });
    }
    if let Some(words) = sidebar.empty_words() {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(side::TEXT, space::S12));
        ui.container(Id::new("empty-words"), &row, |ui| {
            ui.label(Id::new("words"), words, &styles.label, false);
        });
    }
}

/// What the reader did with the keyboard or the wheel over the feed in
/// a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct FeedKeys {
    /// A wheel step or a scrolling key.
    pub(crate) moved: bool,
    /// The order of the latest Cmd-C.
    pub(crate) copy: Option<usize>,
    /// `/`: search, or edit the query.
    pub(crate) slash: bool,
    /// `n`.
    pub(crate) next: bool,
    /// `N`.
    pub(crate) previous: bool,
    /// Esc.
    pub(crate) escape: bool,
    /// The words typed with no command modifier, which belong in the
    /// message box unless a search takes them.
    pub(crate) typed: Option<String>,
    /// Tab, Shift-Tab, Enter and Space on the fold headings, in the
    /// order pressed: a Tab then an Enter in one frame toggles the heading
    /// the Tab reached.
    pub(crate) fold: Vec<FoldKey>,
}

/// One key on the feed's fold headings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FoldKey {
    /// Tab (forward) or Shift-Tab.
    Step { forward: bool },
    /// Enter or Space: toggle the heading the keyboard is on.
    Toggle,
}

/// The keyboard's fold heading, ringed like a focused button around the
/// reading column (the row spans the feed), clipped to the feed. The ring
/// takes no input, and its label tells a screen reader the heading's
/// words and whether it is open.
fn fold_ring(
    ui: &mut Ui,
    area: ev_draw::geom::Rect,
    row: ev_draw::geom::Rect,
    (left, width): (f32, f32),
    label: &str,
) {
    const PAD: f32 = 6.0;
    let ring = ev_draw::geom::Rect::new(row.x + left - PAD, row.y, width + 2.0 * PAD, row.h);
    let shown = ring.intersect(area);
    if shown.is_empty() {
        return;
    }
    let style = Style::row()
        .size(Sizing::Fixed(shown.w), Sizing::Fixed(shown.h))
        .radius(6.0)
        .border(2.0, Paint::indexed(ev_ui::slot::FOCUS));
    ui.floating_decoration(
        Id::new("fold-focus"),
        Float::Point(Point::new(shown.x, shown.y)),
        &Style::row(),
        |ui| ui.group(Id::new("ring"), Role::Group, label, &style, |_| {}),
    );
}

/// What the reader did with the wheel or the keys while the feed had them.
/// With the keyboard on a fold heading (`fold_focus`), Enter and Space
/// toggle it.
fn feed_input(ui: &Ui, feed: Id, searching: bool, fold_focus: bool) -> FeedKeys {
    use ev_host::{Event, Key, KeyState, Modifiers, ScrollPhase};
    let mut keys = FeedKeys::default();
    for e in ui.events().filter(|e| e.target == Some(feed)) {
        match &e.event {
            Event::Scroll(s) if s.phase != ScrollPhase::MayBegin => keys.moved = true,
            Event::Key(k) if k.state == KeyState::Down => {
                let plain = !k.modifiers.contains(Modifiers::META)
                    && !k.modifiers.contains(Modifiers::CTRL)
                    && !k.modifiers.contains(Modifiers::ALT);
                // after the handoff, a printable key or a space is text
                if plain
                    && !e.consumed()
                    && let Some(typed) = keys.typed.as_mut()
                    && let Some(text) = k.text.as_deref()
                    && !text.chars().any(char::is_control)
                {
                    typed.push_str(text);
                    continue;
                }
                match k.key {
                    Key::PageUp | Key::PageDown | Key::Up | Key::Down | Key::Home | Key::End => {
                        keys.moved = true;
                    }
                    Key::Escape => keys.escape = true,
                    // after the handoff to the box, a Tab is the box's
                    Key::Tab if plain && keys.typed.is_none() => {
                        let forward = !k.modifiers.contains(Modifiers::SHIFT);
                        keys.fold.push(FoldKey::Step { forward });
                    }
                    // a heading is the target when the keyboard was on one
                    // or a Tab earlier in the frame moved it there
                    Key::Enter | Key::Space | Key::Char { typed: ' ', .. }
                        if plain
                            && (fold_focus || !keys.fold.is_empty())
                            && keys.typed.is_none()
                            && !k.repeat =>
                    {
                        keys.fold.push(FoldKey::Toggle);
                        continue;
                    }
                    Key::Char { base: 'c', .. }
                        if k.modifiers.contains(Modifiers::META) && !e.consumed() =>
                    {
                        keys.copy = Some(e.order);
                    }
                    Key::Char { typed: '/', .. } if plain => keys.slash = true,
                    Key::Char { typed: 'n', .. } if plain => keys.next = true,
                    Key::Char { typed: 'N', .. } if plain => keys.previous = true,
                    _ => {}
                }
                // the first printable key hands the keyboard to the box: a
                // space before it keeps scrolling the feed, and every key
                // after it in the same frame is text, in order
                if plain
                    && !e.consumed()
                    && !searching
                    && keys.typed.is_none()
                    && !matches!(k.key, Key::Char { typed: '/', .. })
                    && let Some(text) = k.text.as_deref()
                    && text.chars().any(|c| !c.is_whitespace())
                    && !text.chars().any(char::is_control)
                {
                    keys.typed = Some(text.to_owned());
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
