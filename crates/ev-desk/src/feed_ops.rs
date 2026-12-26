//! What the reader's actions in the feed and the composer do to the
//! window: a click on a region of a row, a button of the composer, the
//! child sessions, and the links.
//!
//! A click arrives with the row it landed on and the id of the hit region
//! (see `feed::hit`); the row is looked up in the snapshot the view shows,
//! so a region's id holds no strings.

use std::sync::Arc;

use ev_draw::geom::{Point, Rect};
use ev_host::{Button, Event, PointerKind};
use ev_live::row::model::LinkTarget;
use ev_live::row::model::Role;
use ev_live::{Command as Cmd, DirectoryRoute, Hub, RowBody, SessionKey, SessionSnap};
use ev_ui::{Anchor, Click, Id, Sizing, Ui};

use crate::app::Desk;
use crate::chrome::composer::{self, Action, Outcome, Send};
use crate::feed::hit::{FILE_MENU, Hit, SESSION_MENU};
use crate::feed::search::Back;
use crate::feed::view::{FeedTab, PresentedAction};
use crate::ops::find;

pub(crate) struct LinkMenu {
    pub serial: u64,
    pub at: Point,
    actions: Vec<FeedMenuAction>,
    /// The live source that journal actions need; copy reads only the
    /// presented rows, so it survives a retired or replaced route.
    owner: Option<MenuOwner>,
    epoch: u64,
    index: usize,
    row: ev_live::Row,
    head: Option<(usize, ev_live::Row)>,
    keyboard: bool,
    pub back: Id,
    focus_first: bool,
    dismiss: bool,
}

impl LinkMenu {
    fn valid(&self, snap: &SessionSnap) -> bool {
        let same = |index, old: &ev_live::Row| {
            let Some(row) = snap.rows.get(index) else {
                return false;
            };
            if row.id != old.id {
                return false;
            }
            if row.rev == old.rev && Arc::ptr_eq(&row.body, &old.body) {
                return true;
            }
            // Copy can follow a growing answer, and a captured address does
            // not change with it. Recorded actions need the exact revision.
            self.actions.iter().all(|a| {
                matches!(
                    a,
                    FeedMenuAction::CopyMessage(Role::Answer) | FeedMenuAction::CopyAddress(_)
                )
            }) && matches!((&*old.body, &*row.body), (RowBody::Text(a), RowBody::Text(b))
                    if a.live && a.role == Role::Answer && b.role == a.role && b.opens == a.opens
                    && a.journal_seq.is_none() && b.journal_seq.is_none())
        };
        snap.rows_epoch == self.epoch
            && snap.reset_epoch == self.epoch
            && same(self.index, &self.row)
            && self.head.as_ref().is_none_or(|(i, head)| same(*i, head))
    }

    /// Whether the menu still names the latest and the presented rows. A
    /// retired or replaced route takes only its journal actions.
    fn current(&mut self, latest: &SessionSnap, shown: &SessionSnap) -> bool {
        let routed = |o: &MenuOwner| o.matches(latest) && o.matches(shown);
        if !self.owner.as_ref().is_some_and(routed)
            && self.actions.iter().any(FeedMenuAction::routed)
        {
            self.actions.retain(|a| !a.routed());
            self.owner = None;
            self.focus_first |= self.keyboard;
        }
        !self.actions.is_empty() && self.valid(latest) && self.valid(shown)
    }

    fn may_run(&self, action: &FeedMenuAction, latest: &SessionSnap) -> bool {
        self.valid(latest)
            && (!action.routed() || self.owner.as_ref().is_some_and(|o| o.matches(latest)))
    }

    fn show(&mut self, ui: &mut Ui, styles: &crate::theme::Styles) -> Option<(usize, usize)> {
        use crate::chrome::popup::{self, Item, Popup};

        let width = ui.input().size.w.clamp(1.0, 210.0);
        let look = Popup::MENU.panel().size(Sizing::Fixed(width), Sizing::FIT);
        let mut picked = None;
        ui.floating(LINK_MENU, Anchor::Point(self.at), &look, |ui| {
            for (i, action) in self.actions.iter().enumerate() {
                let item = Id::new(action.label())
                    .with(self.serial)
                    .with(self.row.id.0)
                    .with(self.epoch);
                if i == 0 && self.focus_first {
                    ui.focus(item);
                }
                if popup::item(ui, styles, &Popup::MENU, item, Item::new(action.label()))
                    && let Some(order) = ui.last_click_order(ui.scoped(item))
                {
                    picked = Some((i, order));
                }
            }
        });
        self.focus_first = false;
        picked
    }
}

pub(crate) enum FeedMenuAction {
    CopyAddress(Arc<str>),
    CopyMessage(Role),
    Transcript(u64),
    Context(u32),
    Collapse(usize, ev_live::RowId),
    Fork(Role, ev_live::RowId),
    OpenFile {
        file: ev_live::row::model::FileTarget,
        fence: Box<FileMenuFence>,
    },
    OpenSession {
        parent: SessionKey,
        child: SessionKey,
    },
}

impl FeedMenuAction {
    /// Whether the action needs the live source that supplied the rows,
    /// rather than only the presented rows (as copy does).
    fn routed(&self) -> bool {
        !matches!(self, Self::CopyAddress(_) | Self::CopyMessage(_))
    }

    fn label(&self) -> &'static str {
        match self {
            Self::CopyMessage(Role::Answer) => "Copy Answer",
            Self::CopyMessage(_) => "Copy Message",
            Self::Transcript(_) => "Show in Transcript",
            Self::Context(_) => "Show Turn Context",
            Self::Collapse(..) => "Collapse Turn",
            Self::Fork(Role::Answer, _) => "Fork from This Answer",
            Self::Fork(..) => "Fork from This Turn",
            Self::CopyAddress(_) => "Copy Link Address",
            Self::OpenFile { .. } => "Open in Editor",
            Self::OpenSession { .. } => "Open Session",
        }
    }
}

/// A small source identity, not a retained transcript. Legacy journals
/// still need the current registration and the exact replay epoch.
struct MenuOwner {
    route: DirectoryRoute,
    incarnation: Option<Box<str>>,
    epoch: u64,
}

impl MenuOwner {
    fn of(snap: &SessionSnap) -> Option<Self> {
        let route = snap.image_origin()?.clone();
        (route.is_current() && snap.rows_epoch == snap.reset_epoch).then(|| Self {
            route,
            incarnation: snap.transcript_owner().map(|(id, _)| id.into()),
            epoch: snap.reset_epoch,
        })
    }

    fn matches(&self, snap: &SessionSnap) -> bool {
        self.route.is_current()
            && snap.image_origin() == Some(&self.route)
            && snap.transcript_owner().map(|(id, _)| id) == self.incarnation.as_deref()
            && snap.rows_epoch == self.epoch
            && snap.reset_epoch == self.epoch
    }
}

/// A file menu belongs to the painted row and the source that owns it.
/// Inlined tools share their body's allocation with the child's own feed.
pub(crate) struct FileMenuFence {
    parent: SessionKey,
    shown: MenuOwner,
    owner: MenuOwner,
    index: usize,
    row: ev_live::RowId,
    rev: u32,
    body: Arc<RowBody>,
    /// The child's unmixed row location, when the parent spliced it in.
    child_row: Option<(usize, ev_live::RowId, u32)>,
}

impl FileMenuFence {
    fn capture(
        hub: &Hub,
        data: &FeedTab,
        index: usize,
        row: &ev_live::Row,
        file: &ev_live::row::model::FileTarget,
    ) -> Option<Self> {
        let shown = MenuOwner::of(data.snapshot())?;
        let parent = data.key().clone();
        let owner = hub.observed_session(&file.session)?;
        // Find the child's original row only when the reader opens a menu.
        // The retained index allows cheap checks in subsequent frames.
        let child_row = if file.session == parent {
            None
        } else {
            let (index, original) = owner
                .rows
                .iter()
                .enumerate()
                .find(|(_, r)| Arc::ptr_eq(&r.body, &row.body))?;
            Some((index, original.id, original.rev))
        };
        let fence = Self {
            parent,
            shown,
            owner: MenuOwner::of(&owner)?,
            index,
            row: row.id,
            rev: row.rev,
            body: Arc::clone(&row.body),
            child_row,
        };
        fence.current(hub, file).then_some(fence)
    }

    fn current(&self, hub: &Hub, file: &ev_live::row::model::FileTarget) -> bool {
        let Some(parent) = hub.observed_session(&self.parent) else {
            return false;
        };
        if !self.shown.matches(&parent)
            || !parent.rows.get(self.index).is_some_and(|r| {
                r.id == self.row && r.rev == self.rev && Arc::ptr_eq(&r.body, &self.body)
            })
        {
            return false;
        }
        let owner = if self.parent == file.session {
            parent
        } else {
            let Some(child) = hub.observed_session(&file.session) else {
                return false;
            };
            child
        };
        self.owner.matches(&owner)
            && owner.facts.cwd == file.cwd
            && self.child_row.is_none_or(|(index, id, rev)| {
                owner
                    .rows
                    .get(index)
                    .is_some_and(|r| r.id == id && r.rev == rev && Arc::ptr_eq(&r.body, &self.body))
            })
    }
}

/// Read the routed release, not hover (the pointer may already have moved).
/// The caller has checked that the toolkit accepted a secondary click.
pub(crate) fn action_at_secondary(
    ui: &Ui,
    feed: Id,
    data: &mut FeedTab,
    hub: &Hub,
    serial: u64,
) -> Option<LinkMenu> {
    let mut pressed = None;
    let mut released = None;
    for event in ui.events() {
        if let Event::Pointer(pointer) = &event.event
            && pointer.button == Some(Button::Right)
        {
            match pointer.kind {
                PointerKind::Down => pressed = Some(event.target == Some(feed)),
                PointerKind::Up => {
                    if pressed != Some(false) && event.target == Some(feed) {
                        released = Some(Point::new(pointer.position.0, pointer.position.1));
                    }
                    pressed = Some(false);
                }
                _ => {}
            }
        }
    }
    pointer_menu(data, hub, serial, released?, ui.focused().unwrap_or(feed))
}

fn pointer_menu(
    data: &mut FeedTab,
    hub: &Hub,
    serial: u64,
    at: Point,
    back: Id,
) -> Option<LinkMenu> {
    let surface = data.view().surface();
    let hit = surface.hit(at)?;
    if !surface.hit_is_current(&hit) {
        return None;
    }
    let row = data.row(hit.index).filter(|row| row.id.0 == hit.id)?;
    let mut actions = Vec::new();
    let chunk = data
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == hit.id)?
        .chunk?;
    match &*row.body {
        RowBody::Text(_) | RowBody::Attachments(_) => {
            // Use the chunk that supplied this hit. A surface row extends
            // into both gutters and is not itself a message hit region.
            if hit.hit.is_none()
                && !chunk.images().iter().any(|im| im.rect.contains(hit.local))
                && !chunk.texts().iter().any(|t| {
                    t.lines.lines.iter().any(|line| {
                        Rect::new(
                            t.origin.x + line.left,
                            t.origin.y + line.top,
                            line.width,
                            line.height,
                        )
                        .contains(hit.local)
                    })
                })
            {
                return None;
            }
            if let RowBody::Text(block) = &*row.body
                && let Some(Hit::Link(span)) = hit.hit.and_then(Hit::decode)
                && let Some(href) = block.spans.get(span as usize).and_then(|s| s.link.clone())
            {
                actions.push(FeedMenuAction::CopyAddress(href));
            }
        }
        RowBody::Tool(line) => {
            let contains = |id| {
                chunk
                    .hit_rect(id)
                    .is_some_and(|rect| rect.contains(hit.local))
            };
            actions.push(if let Some(targets) = &line.agent_targets {
                let index = if targets.schedule && contains(SESSION_MENU) {
                    0
                } else {
                    (0..targets.entries.len()).find(|&i| contains(SESSION_MENU + 1 + i as u64))?
                };
                FeedMenuAction::OpenSession {
                    parent: targets.parent.clone(),
                    child: targets.entries.get(index)?.route.clone()?,
                }
            } else if contains(FILE_MENU) {
                let file = line.file_target.as_deref()?;
                FeedMenuAction::OpenFile {
                    file: file.clone(),
                    fence: Box::new(FileMenuFence::capture(hub, data, hit.index, &row, file)?),
                }
            } else {
                return None;
            });
        }
        _ => return None,
    }
    let mut menu = message_menu(data, serial, hit.index, at, back, actions)?;
    // Keep selection and composer shortcuts with the pointer's original focus.
    menu.focus_first = false;
    menu.keyboard = false;
    Some(menu)
}

pub(crate) fn message_menu(
    data: &FeedTab,
    serial: u64,
    index: usize,
    at: Point,
    back: Id,
    mut actions: Vec<FeedMenuAction>,
) -> Option<LinkMenu> {
    let snap = data.snapshot();
    if snap.rows_epoch != snap.reset_epoch || !data.painted_source_matches() {
        return None;
    }
    let owner = MenuOwner::of(snap);
    if owner.is_none() {
        actions.retain(|a| !a.routed());
    }
    let row = data.row(index)?;
    let message = data.message(index);
    let head_index = match &*row.body {
        RowBody::Text(b) if b.role == Role::Note => data
            .message_opening(index, &row, b)
            .map_or(index, |(at, _)| at),
        _ => message.as_ref().map_or(index, |(r, _)| r.start),
    };
    let head = data.row(head_index)?;
    let (seq, role) = match &*head.body {
        RowBody::Text(b) => (b.journal_seq, Some(b.role)),
        RowBody::Attachments(a) => (a.journal_seq, Some(Role::User)),
        _ => (None, None),
    };
    if let Some((_, role)) = message {
        // the link the reader pointed at comes first
        let at = actions
            .iter()
            .take_while(|a| matches!(a, FeedMenuAction::CopyAddress(_)))
            .count();
        actions.insert(at, FeedMenuAction::CopyMessage(role));
    }
    if let Some(seq) = seq
        && let Some(owner) = &owner
    {
        if owner.incarnation.is_some() {
            actions.push(FeedMenuAction::Transcript(seq.get()));
        }
        if role == Some(Role::User)
            && let Some((i, turn, number)) = (snap.history_len..index).rev().find_map(|i| {
                let r = snap.rows.get(i)?;
                if r.depth == 0
                    && let RowBody::Turn(t) = &*r.body
                {
                    Some((i, r.id, t.number))
                } else {
                    None
                }
            })
        {
            actions.push(FeedMenuAction::Context(number));
            actions.push(FeedMenuAction::Collapse(i, turn));
        }
        if let Some(role @ (Role::Answer | Role::User)) = role {
            actions.push(FeedMenuAction::Fork(role, head.id));
        }
    }
    (!actions.is_empty()).then_some(LinkMenu {
        serial,
        at,
        actions,
        owner,
        epoch: snap.reset_epoch,
        index,
        row,
        head: (head_index != index).then_some((head_index, head)),
        keyboard: true,
        back,
        focus_first: true,
        dismiss: false,
    })
}

fn workspace_relative<'a>(path: &'a str, cwd: &str) -> &'a str {
    path.strip_prefix(cwd)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|_| !cwd.is_empty())
        .unwrap_or(path)
}

const LINK_MENU: Id = Id::new("feed-link-menu");

impl Desk {
    /// `AppKit` can deliver Control-click as a modified primary press.
    /// Claim it before the surface starts a selection or follows a link.
    #[cfg(target_os = "macos")]
    pub(crate) fn control_feed_menu(
        &mut self,
        cx: &mut ev_ui::EventCx,
        target: Option<Id>,
        event: &Event,
    ) -> bool {
        let Event::Pointer(p) = event else {
            return false;
        };
        if p.kind != PointerKind::Down
            || p.button != Some(Button::Left)
            || p.modifiers != ev_host::Modifiers::CTRL
        {
            return false;
        }
        let Some(crate::panes::Resource::Session(serial)) = self.resource_in(cx.geometry(), target)
        else {
            return false;
        };
        let Some(tab) = self
            .tabs
            .find_serial(serial)
            .and_then(|i| self.tabs.get_mut(i))
        else {
            return false;
        };
        let Some(feed) = target.filter(|id| Some(*id) == tab.data.presented_node) else {
            return false;
        };
        self.link_menu = pointer_menu(
            &mut tab.data,
            self.wiring.hub(),
            serial,
            Point::new(p.position.0, p.position.1),
            self.focused.at.unwrap_or(feed),
        );
        cx.handled();
        cx.request_frame();
        true
    }

    pub(crate) fn feed_menu_available(&self, action: &FeedMenuAction) -> bool {
        match action {
            FeedMenuAction::CopyAddress(_)
            | FeedMenuAction::CopyMessage(_)
            | FeedMenuAction::Transcript(_)
            | FeedMenuAction::Context(_)
            | FeedMenuAction::Collapse(..)
            | FeedMenuAction::Fork(..) => true,
            FeedMenuAction::OpenFile { file, fence } => fence.current(self.hub(), file),
            FeedMenuAction::OpenSession { parent, child } => {
                let directory = self.wiring.directory().load();
                directory
                    .session(child)
                    .is_some_and(|row| row.parent.as_ref() == Some(parent))
                    || self.hub().observed_child(parent, child).is_some()
            }
        }
    }

    pub(crate) fn dismiss_link_menu(&mut self, ui: &Ui) {
        // Only the previous menu owns the previous frame’s rectangle.
        if let Some(menu) = &mut self.link_menu {
            // A delivered item click in the same batch still participates
            // in clipboard order; discard only after reading its response.
            menu.dismiss = ui.rect(LINK_MENU).is_some() && ui.pressed_outside(LINK_MENU);
        }
    }

    pub(crate) fn declare_link_menu(&mut self, ui: &mut Ui) -> Option<(usize, String)> {
        use crate::panes::Resource;

        let mut menu = self.link_menu.take()?;
        let index = self.tabs.find_serial(menu.serial)?;
        let tab = self.tabs.get(index)?;
        if !self.resource_visible(Resource::Session(menu.serial))
            || !menu.current(&tab.data.slot().load(), tab.data.snapshot())
            || !menu
                .actions
                .iter()
                .all(|action| self.feed_menu_available(action))
        {
            if menu.keyboard
                && self.resource_visible(Resource::Session(menu.serial))
                && let Some(feed) = tab.data.presented_node
            {
                ui.restore_painted_button(menu.back, feed);
            }
            return None;
        }
        let key = tab.key.clone();
        if let Some((i, order)) = menu.show(ui, &self.styles) {
            let action = &menu.actions[i];
            if !menu.may_run(action, &tab.data.slot().load()) {
                return None;
            }
            if matches!(
                action,
                FeedMenuAction::CopyMessage(_)
                    | FeedMenuAction::CopyAddress(_)
                    | FeedMenuAction::Collapse(..)
            ) {
                ui.focus_node(menu.back);
            }
            match action {
                FeedMenuAction::CopyMessage(role) => {
                    let (range, actual) = tab.data.message(menu.index)?;
                    (actual == *role).then(|| (order, tab.data.message_source(range, actual)))
                }
                FeedMenuAction::Transcript(seq) => {
                    self.open_message_transcript(
                        &key,
                        *seq,
                        menu.owner.as_ref()?.incarnation.as_deref()?.to_owned(),
                    );
                    None
                }
                FeedMenuAction::Fork(_, id) => {
                    self.fork_message(index, id.0);
                    None
                }
                FeedMenuAction::Context(number) => {
                    self.open_transcript(&key, Some(*number));
                    None
                }
                FeedMenuAction::Collapse(i, id) => {
                    if tab.data.row(*i).is_some_and(|r| r.id == *id)
                        && tab.data.fold_open(*i) == Some(true)
                    {
                        self.toggle_fold_at(index, *i);
                    }
                    None
                }
                FeedMenuAction::CopyAddress(href) => Some((order, href.to_string())),
                FeedMenuAction::OpenSession { child, .. } => {
                    if self.feed_menu_available(action)
                        && let Some(origin) = self.resource_origin(Resource::Session(menu.serial))
                    {
                        self.open_session_in(origin, child);
                    }
                    None
                }
                FeedMenuAction::OpenFile { file, .. } => {
                    if self.feed_menu_available(action)
                        && let Some(origin) = self.resource_origin(Resource::Session(menu.serial))
                    {
                        let path = workspace_relative(&file.path, &file.cwd);
                        let line = file
                            .line
                            .and_then(|line| u32::try_from(line).ok())
                            .unwrap_or(0);
                        self.open_workspace_editor_in(
                            origin.0,
                            &file.session,
                            &file.cwd,
                            path,
                            line,
                            false,
                        );
                    }
                    None
                }
            }
        } else {
            if !menu.dismiss {
                self.link_menu = Some(menu);
            }
            None
        }
    }

    /// Carries out a click on the active feed.
    pub fn feed_click(&mut self, click: &Click) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.feed_click_at(tab_index, click);
    }

    // keep hit routing in priority order against the clicked row
    #[allow(clippy::too_many_lines)]
    pub(crate) fn feed_click_at(&mut self, tab_index: usize, click: &Click) {
        let Some(hit) = click.hit.hit.and_then(Hit::decode) else {
            // a call that started a child session opens it in place
            self.toggle_inline_child_at(tab_index, click.hit.index, click.hit.id);
            return;
        };
        let (index, id) = (click.hit.index, click.hit.id);
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let Some(row) = tab.data.row(index).filter(|r| r.id.0 == id) else {
            return;
        };
        if matches!(
            hit,
            Hit::Decide(_) | Hit::Composer | Hit::OpenSettings | Hit::Edited(_) | Hit::ReviewEdits
        ) && !tab.data.view().surface().hit_is_current(&click.hit)
        {
            return;
        }
        match hit {
            Hit::Fold => {
                self.toggle_fold_at(tab_index, index);
            }
            Hit::ShowMore => {
                let head = tab.data.head_of_chunks(index);
                self.toggle_fold_at(tab_index, head);
            }
            Hit::Clip => {
                // the control sits on the cut row (closed) or on the last
                // row (open): both answer for the message's cut row
                if let Some(cut) = tab.data.cut_row(index) {
                    self.toggle_fold_at(tab_index, cut);
                }
            }
            Hit::Link(span) => {
                if let RowBody::Text(block) = &*row.body
                    && let Some(span) = block.spans.get(span as usize)
                {
                    let machine = tab.key.machine.clone();
                    let (target, link) = (span.target.clone(), span.link.clone());
                    self.follow_link_at(tab_index, &machine, target.as_deref(), link.as_deref());
                }
            }
            Hit::OpenFile => {
                if let RowBody::Diff(chunk) = &*row.body {
                    (self.opener)(&format!("file://{}", chunk.path));
                }
            }
            Hit::OpenChild => {
                if let RowBody::Child(child) = &*row.body {
                    let machine = if child.machine.is_empty() {
                        tab.key.machine.to_string()
                    } else {
                        child.machine.to_string()
                    };
                    let key = child.key.to_string();
                    let resource = crate::panes::Resource::Session(tab.serial);
                    if let Some(origin) = self.resource_origin(resource) {
                        self.open_child_in(origin, &machine, &key);
                    }
                }
            }
            Hit::Preview(item) => {
                if let RowBody::Attachments(row) = &*row.body
                    && let Some(item) = row.items.get(item as usize)
                {
                    let preview = crate::preview::Preview {
                        session: row.source.clone().unwrap_or_else(|| tab.key.clone()),
                        blob: item.blob.clone(),
                        name: item.name.clone(),
                        size: item.size,
                        width: item.width,
                        height: item.height,
                    };
                    let resource = crate::panes::Resource::Session(tab.serial);
                    let key = tab.key.clone();
                    if self.panel.is_some() {
                        self.leaves(Some(&key), move |desk| desk.open_preview_in(preview, None));
                    } else {
                        let origin = self.resource_origin(resource);
                        self.open_preview_in(preview, origin);
                    }
                }
            }
            Hit::WorkspaceRaster => {
                if let RowBody::Text(block) = &*row.body
                    && let ev_live::row::model::BlockKind::Image { url } = &block.kind
                    && let Some(key) = tab.data.ready_raster_hit(&click.hit, url)
                {
                    let resource = crate::panes::Resource::Session(tab.serial);
                    let session = tab.key.clone();
                    let name = if block.text.is_empty() {
                        url.clone()
                    } else {
                        block.text.clone()
                    };
                    if self.panel.is_some() {
                        self.show_row_in_main(&session, row.id.0);
                    } else if !self.covered() && self.resource_visible(resource) {
                        self.open_workspace_preview(key, session, name);
                    }
                }
            }
            Hit::ExpandSvg => {
                if let RowBody::Text(block) = &*row.body
                    && matches!(&block.kind, ev_live::row::model::BlockKind::Code { lang, first_line: 1 } if lang.as_ref() == "svg")
                    && let Some(key) = tab.data.ready_svg_hit(&click.hit, self.pictures.store())
                {
                    let resource = crate::panes::Resource::Session(tab.serial);
                    let session = tab.key.clone();
                    let source = block.text.clone();
                    if self.panel.is_some() {
                        self.show_row_in_main(&session, row.id.0);
                    } else if !self.covered() && self.resource_visible(resource) {
                        self.open_svg_preview(session, source, key);
                    }
                }
            }
            Hit::Fit => tab
                .data
                .fit_diagram(index, self.md_retirement.tiles(self.wiring.hub())),
            Hit::Source => tab.data.toggle_source(index),
            Hit::OpenSettings => self.recover_credential_at(tab_index, click, &row),
            Hit::Decide(approved) => {
                if click.hit.present
                    && tab.data.snapshot().approval_row == Some(row.id)
                    && matches!(&*row.body, RowBody::Approval(a) if a.decision == ev_live::row::Decision::Pending)
                {
                    self.decide_at(tab_index, approved);
                }
            }
            Hit::Context => {
                // "Context" ends a turn's last line, which names its turn
                if let RowBody::TurnEnd(end) = &*row.body {
                    let key = tab.key.clone();
                    self.open_context(&key, end.turn.0);
                }
            }
            Hit::Edited(at) => self.review_edits(tab_index, index, row.id, at as usize),
            Hit::ReviewEdits => self.review_edits(tab_index, index, row.id, 0),
            Hit::Composer => self.resume_question_at(tab_index, click, &row),
            Hit::Card(act) => {
                if click.hit.present {
                    self.card_act(tab_index, &row, act);
                }
            }
        }
        self.again = true;
    }

    /// A picture drawn here is not one the main window can open yet: it
    /// goes to its row, which draws it larger.
    fn show_row_in_main(&mut self, session: &SessionKey, row: u64) {
        let key = session.clone();
        self.leaves(Some(session), move |desk| {
            desk.pending_jump = Some((key, row));
        });
    }

    /// Takes the clicked turn's evidence from this view before forwarding.
    fn review_edits(&mut self, tab_index: usize, index: usize, end: ev_live::RowId, file: usize) {
        use crate::panes::Resource;

        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let Some(files) = tab.data.recorded_files(index) else {
            return;
        };
        if files.get(file).is_none() {
            return;
        }
        let key = tab.key.clone();
        if self.panel.is_some() {
            self.tab_leaves(tab_index, move |desk, at| {
                let Some(tab) = desk.tabs.get(at) else {
                    return;
                };
                let Some(origin) = desk.panes.placement(Resource::Session(tab.serial)) else {
                    return;
                };
                desk.open_recorded_review(origin, &key, end, &files, file);
            });
        } else if let Some((origin, _)) = self.resource_origin(Resource::Session(tab.serial)) {
            self.open_recorded_review(origin, &key, end, &files, file);
        }
    }

    fn recover_credential_at(&mut self, tab_index: usize, click: &Click, row: &ev_live::Row) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let RowBody::TurnEnd(end) = &*row.body else {
            return;
        };
        let Some(connection) = end.missing_key.clone() else {
            return;
        };
        let latest = tab.data.slot().load();
        if !click.hit.present
            || latest.reset_epoch != tab.data.snapshot().reset_epoch
            || !latest
                .rows
                .get(click.hit.index)
                .is_some_and(|current| current.id == row.id && current.rev == row.rev)
        {
            return;
        }
        let machine = end.missing_key_machine.clone();
        self.recover_connection(machine, connection);
    }

    fn resume_question_at(&mut self, tab_index: usize, click: &Click, row: &ev_live::Row) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        if !click.hit.present
            || !matches!(&*row.body, RowBody::Question(q) if q.state == ev_live::row::QuestionState::Pending)
            || !crate::chrome::composer::decision::question_current(
                tab.data.snapshot(),
                &tab.data.slot().load(),
                row.id,
            )
        {
            return;
        }
        tab.data.composer.form.message_mode = false;
        tab.data.composer.form.refocus();
        tab.data.composer.focus();
    }

    /// What a click on a link of an answer does. The server's marks say
    /// what a link is: a file of the workspace, another session, or a
    /// shell run the answer cites. A link with no mark is a URL, except
    /// the `ev:` references the server did not resolve, which open nothing.
    fn follow_link_at(
        &mut self,
        tab_index: usize,
        machine: &str,
        target: Option<&LinkTarget>,
        link: Option<&str>,
    ) {
        match target {
            Some(LinkTarget::File { path, line, .. }) => {
                self.open_file_as_at(tab_index, path, *line, true);
            }
            Some(LinkTarget::Session { id }) => {
                if let Some(origin) = self.tabs.get(tab_index).and_then(|tab| {
                    self.resource_origin(crate::panes::Resource::Session(tab.serial))
                }) {
                    self.open_child_in(origin, machine, id);
                }
            }
            Some(LinkTarget::Shell { row: Some(row), .. }) => {
                if let Some(tab) = self.tabs.get_mut(tab_index) {
                    tab.data.show_row(row.0);
                }
            }
            Some(LinkTarget::Shell { row: None, id }) => {
                self.notify(format!("Command {id} is not in this session"));
            }
            None => match link.map(|url| (url, scheme_of(url))) {
                // `main.go:12` reads as a scheme, and is a file at a line;
                // so does `Makefile:12`, as schemes are written in lower case
                Some((url, Some(name)))
                    if name.contains(|c: char| c == '.' || c.is_ascii_uppercase())
                        && !url.contains("://")
                        && at_line(url).1 > 0 =>
                {
                    self.open_linked_file(tab_index, url);
                }
                // only web and mail destinations reach the system's opener
                Some((url, Some("http" | "https" | "mailto"))) => (self.opener)(url),
                // other schemes (`file:`, `javascript:`, `ev:` that the
                // server did not resolve) are never handed to the system
                Some((_, Some(_))) | None => {}
                // a path with no scheme names a file of the workspace
                Some((path, None)) => self.open_linked_file(tab_index, path),
            },
        }
    }

    /// Opens the file a link with no scheme names: `a.rs`, `a.rs#L3`,
    /// `a.rs:3`, `a.rs:3:7` or `a.rs:3-9`, with its escapes read.
    fn open_linked_file(&mut self, tab_index: usize, target: &str) {
        let (file, fragment) = target.split_once('#').unwrap_or((target, ""));
        let (file, suffix) = at_line(file);
        let line = fragment
            .strip_prefix('L')
            .and_then(|n| n.split(['-', 'C']).next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(suffix);
        let path = percent_encoding::percent_decode_str(file).decode_utf8_lossy();
        if !path.is_empty() {
            self.open_file_as_at(tab_index, &path, line, true);
        }
    }

    /// Opens a file of the active session's workspace at `line` (0: no
    /// line) in a file tab, or shows the tab it is in, in the editor.
    pub fn open_file(&mut self, path: &str, line: u32) {
        self.open_file_as(path, line, false);
    }

    /// [`Desk::open_file`], as a preview when `followed` (a link was
    /// followed) and the file is Markdown.
    pub fn open_file_as(&mut self, path: &str, line: u32, followed: bool) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.open_file_as_at(tab_index, path, line, followed);
    }

    pub(crate) fn open_file_as_at(
        &mut self,
        tab_index: usize,
        path: &str,
        line: u32,
        followed: bool,
    ) {
        let name = path.to_owned();
        if self.tab_leaves(tab_index, move |desk, at| {
            desk.open_file_as_at(at, &name, line, followed);
        }) {
            return;
        }
        let Some(tab) = self.tabs.get(tab_index) else {
            self.notify(format!("Cannot open {path}: no session is open"));
            return;
        };
        let resource = crate::panes::Resource::Session(tab.serial);
        let Some(origin) = self.panes.placement(resource) else {
            return;
        };
        let session = tab.key.clone();
        let cwd = Arc::clone(&tab.data.facts().facts.cwd);
        // a path inside the workspace is named by its place in it
        let relative = workspace_relative(path, &cwd);
        let root = self.session_root(&session);
        self.open_workspace_file_as_in(origin, &session, &root, relative, line, followed);
    }

    pub(crate) fn notice_host(&self) -> crate::app::NoticeHost {
        use crate::app::NoticeHost;
        if self
            .start
            .as_ref()
            .is_some_and(crate::start::Start::shows_composer)
        {
            NoticeHost::Home
        } else if self.covered() {
            NoticeHost::Window
        } else {
            self.command_resource()
                .map_or(NoticeHost::Window, NoticeHost::Resource)
        }
    }

    /// Shows feedback at the resource that received the action.
    pub fn notify(&mut self, text: String) {
        self.notify_at(self.notice_host(), text);
    }

    pub(crate) fn notify_at(&mut self, host: crate::app::NoticeHost, text: String) {
        self.notice = Some(crate::app::Notice {
            host,
            presented: false,
            text,
            until: None,
        });
        self.again = true;
    }

    /// Opens a subagent's session in a tab: at once when a machine lists
    /// it, otherwise when one does (the call may name only a prefix).
    pub fn open_child(&mut self, machine: &str, id: &str) {
        self.open_child_in((self.panes.command(), self.command_resource()), machine, id);
    }

    pub(crate) fn open_child_in(
        &mut self,
        origin: crate::pane_ops::Origin,
        machine: &str,
        id: &str,
    ) {
        if !self.origin_live(origin) {
            return;
        }
        // the link names a machine: only its entries count, and while that
        // machine has not listed the session the window waits for it
        let wants = [(id.to_owned(), false, Some(machine.to_owned()))];
        let found = find(self.sidebar.snapshot(), &wants);
        match found.into_iter().flatten().next() {
            Some(key) => self.open_session_in(origin, &key),
            None => self.want_on(Some(machine), id, false, Some(origin)),
        }
    }

    /// Carries out what the composer reported in a frame.
    pub fn composer_outcome(&mut self, out: &Outcome) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.composer_outcome_at(tab_index, out);
    }

    #[allow(clippy::too_many_lines)] // one rendered composer's outcomes
    pub(crate) fn composer_outcome_at(&mut self, tab_index: usize, out: &Outcome) {
        // sends and forks check the whole draft after this frame's edits.
        // a paste must create its pending chip before either can take it.
        let pasted = !out.pasted.is_empty();
        if pasted {
            self.chips_outcome_at(tab_index, out);
        }
        if let Some((text, revision)) = &out.fork {
            self.start_fork(tab_index, text, *revision);
        }
        if let Some(act) = out.plan {
            self.plan_act_at(tab_index, act);
        }
        let command = self.tabs.get(tab_index).is_some_and(|tab| {
            self.command_resource() == Some(crate::panes::Resource::Session(tab.serial))
        });
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let hub = self.wiring.hub();
        let snap = std::sync::Arc::clone(tab.data.facts());
        let action = if out.shell.is_some() {
            Some(PresentedAction::Shell)
        } else if out.submitted == Some(true) {
            Some(PresentedAction::Queue)
        } else if out.submitted == Some(false) {
            Some(PresentedAction::Send)
        } else {
            None
        };
        let presented = action.and_then(|action| tab.data.presented_binding(hub, action));
        let turn_presented = (out.escape || out.action.is_some() || out.steer.is_some())
            .then(|| tab.data.presented_binding(hub, PresentedAction::Turn))
            .flatten();
        let decline_presented = out.answer.decline.as_ref().and_then(|_| {
            tab.data
                .presented_binding(hub, PresentedAction::DeclineQuestion)
                .filter(|binding| binding.incarnation().is_some())
        });
        let key = tab.key.clone();
        // a question that waits comes first; a card's reply panel only
        // while none does
        let replying = tab.data.composer.replying.clone();
        let card = replying.as_deref().filter(|_| snap.question.is_none());
        let question = snap.question.as_deref().or(card);
        let mut card_reply = None;
        let preparing = tab.data.preparing();
        let composer = &mut tab.data.composer;
        let plan_start_ready = out.aim != Some(composer::Aim::Plan)
            || out.submitted.is_none()
            || composer.queue_mode(&snap).is_some();
        let mut goal = None;
        let mut start_uploads = None;
        let sent = if let Some((revision, queue)) = out.shell {
            if revision != composer.field.revision() {
                false
            } else if queue {
                composer.say("Shell commands are not queued. Press Enter to run.");
                false
            } else if let Some(binding) = &presented {
                let blocked = if snap.closed {
                    Some(composer::CLOSED)
                } else if preparing {
                    Some("The workspace is not ready yet. Your command is kept.")
                } else if snap
                    .facts
                    .planning
                    .as_ref()
                    .is_some_and(|plan| plan.enabled)
                {
                    Some("Turn off Plan mode before running a shell command.")
                } else if snap.facts.permissions.as_ref() == "read-only" {
                    Some("This session has read-only permissions.")
                } else if snap.running || !snap.pending.is_empty() {
                    Some("Wait for this session to be idle before running a shell command.")
                } else {
                    None
                };
                composer.submit_shell(hub, &key, blocked, pasted, binding.clone())
            } else {
                composer.clear_presented_confirmation();
                composer.say("Wait for the displayed session to catch up; your draft is kept.");
                false
            }
        } else if out.aim == Some(composer::Aim::Plan) && out.submitted.is_some() {
            // stage only if the Plan request below is admitted.
            false
        } else if composer.aim() == Some(composer::Aim::Goal) {
            // in Goal mode Enter sets the box's text as the objective
            if out.submitted.is_some() {
                goal = Some(composer.field.text().trim().to_owned());
            }
            false
        } else if out.retry_input {
            composer.retry_input(hub, &key, snap.closed)
        } else if out.forget_input {
            composer.forget_input_retry();
            false
        } else if let Some(turn) = &out.steer {
            if snap.running
                && snap.open_turn.as_ref() == Some(turn)
                && let Some(mode) = steer_turn(Some(turn))
                && let Some(binding) = &turn_presented
            {
                composer.submit(hub, &key, (mode, snap.closed), binding.clone())
            } else {
                composer.clear_presented_confirmation();
                composer.say("Wait for the displayed session to catch up; your draft is kept.");
                false
            }
        } else {
            !composer.shell_draft()
                && out.submitted.is_some_and(|queue| {
                    if composer.sends_behind() {
                        composer.hold_message();
                        // an image added before the session was made is
                        // still here; earlier than that, the handoff
                        // uploads what is held
                        if let Some(binding) = &presented
                            && !composer.starting()
                        {
                            let chips = composer.held_chips();
                            let work = composer.attach.start_uploads_of(&chips, binding);
                            start_uploads = Some((binding.clone(), work));
                        }
                        return true;
                    }
                    if !queue && composer.planning_request_waiting() {
                        composer.stage_planning_send();
                        return false;
                    }
                    if !queue && composer.planning_send_blocked() {
                        composer.say(
                            "Plan mode is not confirmed; draft kept. You can explicitly queue it.",
                        );
                        return false;
                    }
                    if snap.human_shell_running && !queue {
                        composer
                            .say("Wait for the shell command to finish, or queue this message.");
                        return false;
                    }
                    let Some(binding) = &presented else {
                        composer.clear_presented_confirmation();
                        composer
                            .say("Wait for the displayed session to catch up; your draft is kept.");
                        return false;
                    };
                    let mode = if snap.running && !queue && !composer.planning_queues(&snap) {
                        let Some(mode) = steer_turn(snap.open_turn.as_ref()) else {
                            composer.say("The running turn is unavailable; your draft is kept.");
                            return false;
                        };
                        mode
                    } else {
                        let Some(mode) = composer.queue_mode(&snap) else {
                            composer.say(
                                "Wait for the live session before queueing; your draft is kept.",
                            );
                            return false;
                        };
                        mode
                    };
                    if composer
                        .attach
                        .chips()
                        .iter()
                        .any(|chip| matches!(chip.state, crate::chrome::attach::State::Local))
                    {
                        start_uploads =
                            Some((binding.clone(), composer.attach.start_uploads(binding)));
                        composer.say("Uploading photos. Press Enter again when they are ready.");
                        return false;
                    }
                    composer.submit(hub, &key, (mode, snap.closed), binding.clone())
                })
        };
        if let Some(id) = &out.answer.decline {
            if snap.question.as_ref().is_some_and(|q| q.id == *id)
                && let (Some(turn), Some(binding)) = (&snap.open_turn, decline_presented)
            {
                composer.decline_question(hub, &key, id, turn, binding);
            } else {
                composer.refuse_stale_decline();
            }
        } else if let Some(question) = question {
            let at = composer.form.step();
            if let (Some(index), Some(query)) = (out.answer.option, question.questions.get(at)) {
                if out.answer.keyed {
                    composer.form.pick_by_key(query, index);
                } else {
                    composer.form.pick(query, index);
                }
            }
            if let Some(delta) = out.answer.step
                && let Some(replies) = composer.form.go(delta, question.questions.len())
            {
                if card.is_some() {
                    card_reply = Some((question.id.clone(), replies));
                    composer.reply_drafts.insert(
                        question.id.clone(),
                        Some(std::mem::take(&mut composer.form)),
                    );
                    composer.replying = None;
                    composer.focus();
                } else {
                    composer.send_answer(hub, &key, question, replies);
                }
            }
            if out.answer.message_mode {
                if card.is_some() {
                    // the card stays open on the owner; the panel goes
                    composer.replying = None;
                } else {
                    composer.form.message_mode = true;
                }
                composer.focus();
            }
        }
        if out.resume {
            composer.form.message_mode = false;
        }
        if let Some(input) = &out.discard {
            let recorded: Vec<&str> = snap
                .pending
                .iter()
                .filter(|p| p.recorded && !p.removing)
                .map(|p| &*p.id)
                .collect();
            if composer.discard(input, &recorded, snap.closed) == composer::Discard::Dispatch {
                let id = hub.request(
                    &key,
                    Cmd::Discard {
                        input: input.clone(),
                    },
                );
                composer.discard_sent(id, input);
            }
        }
        let mut action = out.action.clone();
        if out.escape
            && let Some(panel) = &mut self.panel
        {
            // the panel goes away and what runs goes on, as it does when
            // the reader clicks elsewhere
            panel.act(crate::panel::Act::Hide);
        } else if out.escape {
            // Esc stops the turn that runs; with none it returns to the feed
            if snap.running {
                action = Some(Action::Stop);
            } else if command {
                self.focus_feed = true;
            }
        }
        if let Some(Action::Stop) = action {
            if let Some(binding) = turn_presented
                && let Some(turn) = snap
                    .open_turn
                    .as_deref()
                    .filter(|turn| !turn.trim().is_empty())
            {
                let id = composer.request_stop(hub, &key, turn, binding);
                composer.stop_sent(id);
            } else {
                composer.clear_stop_confirmation();
                composer.say("The running turn is unavailable; nothing was stopped.");
            }
        }
        if sent {
            tab.data.follow_latest();
        }
        if out.edit {
            self.open_draft_at(tab_index);
        }
        if !pasted {
            self.chips_outcome_at(tab_index, out);
        }
        if let Some((command, value)) = &out.command {
            self.run_slash_at(tab_index, *command, value.as_deref());
        }
        if let Some((binding, work)) = start_uploads {
            for step in work {
                self.attach_start_bound(&key, step, binding.clone());
            }
        }
        if out.aim == Some(composer::Aim::Plan) {
            if !plan_start_ready {
                if let Some(tab) = self.tabs.get_mut(tab_index) {
                    tab.data.composer.set_aim(None);
                    tab.data.composer.say(
                        "Wait for the live session, then choose Plan again. Your draft is kept.",
                    );
                }
            } else if out.submitted.is_some() {
                self.run_slash_staging_plan_at(tab_index);
            } else {
                self.run_slash_at(tab_index, crate::slash::Command::Plan, None);
            }
        }
        if out.leave_plan {
            self.run_slash_at(tab_index, crate::slash::Command::Plan, Some("off"));
        }
        if let Some(objective) = goal {
            self.run_slash_at(tab_index, crate::slash::Command::Goal, Some(&objective));
        }
        if out.go_on && !self.continue_named_chapter(&key) {
            // last: it can change which tabs are open
            self.open_assistant_on(&key.machine);
        }
        if let Some((question, replies)) = card_reply {
            self.reply_card(key, &question, replies);
        }
        self.again = true;
    }

    /// Shows or hides the child session under the `Child` row at `index`
    /// (whose id is `id`), inside the parent's own feed: the data plane
    /// follows the child and splices its rows in below the row.
    pub fn toggle_inline_child(&mut self, index: usize, id: u64) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.toggle_inline_child_at(tab_index, index, id);
    }

    pub(crate) fn toggle_inline_child_at(&mut self, tab_index: usize, index: usize, id: u64) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let Some(row) = tab.data.row(index).filter(|r| r.id.0 == id) else {
            return;
        };
        if !matches!(&*row.body, RowBody::Child(_))
            || tab.data.snapshot().rows_epoch != tab.data.slot().load().reset_epoch
        {
            return;
        }
        let open = !tab.data.inline_open.contains(&id);
        if open {
            tab.data.inline_open.insert(id);
        } else {
            tab.data.inline_open.remove(&id);
        }
        tab.data.set_inline(index, id, open);
        self.wiring
            .hub()
            .inline_child(&tab.key, ev_live::RowId(id), open);
        self.again = true;
    }

    pub(crate) fn request_shell_copy(
        &self,
        key: &SessionKey,
        row: ev_live::RowId,
        request: ev_ui::ClipboardRequest,
    ) {
        use std::sync::Arc;
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let origin = self
            .tabs
            .iter()
            .find(|tab| &tab.key == key)
            .map_or(crate::app::NoticeHost::Window, |tab| {
                crate::app::NoticeHost::Resource(crate::panes::Resource::Session(tab.serial))
            });
        self.wiring.hub().shell_transcript(key, row, move |answer| {
            let answer = answer
                .map(|t| t.transcript)
                .map_err(|e| (origin, e.to_string()));
            inbox.push(crate::wiring::Mail::ShellCopy(request, answer), &waker);
        });
    }

    pub(crate) fn finish_shell_copy(&mut self, ui: &mut ev_ui::Ui) {
        // Input handled after the inbox can supersede a reply in this frame.
        if let Some((request, answer)) = self.shell_copy_reply.take()
            && ui.clipboard_request_current(request)
        {
            match answer {
                Ok(text) => ui.clipboard_set(&text),
                Err((host, why)) => self.notify_at(host, format!("Could not copy: {why}")),
            }
        }
    }

    /// Begins a search in the active feed (Cmd-F), or selects the query
    /// of the one that shows. The keyboard goes back where it is now
    /// when the search closes: a view that covers the conversation (a
    /// file, a terminal) shows again, else the node that has it.
    pub fn start_search(&mut self) {
        if let Some(crate::panes::Resource::View(serial)) = self.command_resource()
            && let Some(view) = self.views.files_view_mut(serial)
        {
            view.presentation.start();
            self.restore_focus = false;
            self.restore_to = None;
            self.again = true;
            return;
        }
        // a Transcript searches its journal
        if let Some(crate::panes::Resource::View(serial)) = self.command_resource()
            && !self.covered()
            && let Some(page) = self.views.transcript_at_mut(serial)
        {
            page.search();
            self.again = true;
            return;
        }
        // the find field of a file has the keyboard, not the editor
        if let Some(crate::panes::Resource::View(serial)) = self.command_resource()
            && !self.covered()
            && let Some(tab) = self.views.file_mut(serial)
            && tab.refocus_find()
        {
            self.again = true;
            return;
        }
        // a Markdown preview on screen searches its own rows
        if self.start_preview_search() {
            return;
        }
        let waker = self.cx.waker.clone();
        let back = match (self.views.shown, self.focused.at) {
            (Some(serial), _) if !self.covered() => Back::View(serial),
            (_, Some(node)) => Back::Node(node),
            _ => Back::Composer,
        };
        if !self.show_conversation_first() {
            return;
        }
        if let Some(tab) = self.tabs.active_tab_mut() {
            // showing the conversation asked the box to take the keyboard:
            // the field takes it
            tab.data.composer.cancel_focus();
            tab.data.start_search(&waker, back);
            self.again = true;
        }
    }

    pub(crate) fn start_search_at(&mut self, tab_index: usize) {
        let waker = self.cx.waker.clone();
        if let Some(tab) = self.tabs.get_mut(tab_index) {
            tab.data.composer.cancel_focus();
            tab.data.start_search(&waker, Back::Composer);
            self.again = true;
        }
    }

    /// What the reader did in the find bar.
    pub(crate) fn search_outcome_at(
        &mut self,
        tab_index: usize,
        out: crate::chrome::search::Outcome,
        ui: &mut Ui,
    ) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let mut opened = false;
        if out.changed {
            tab.data.search_changed();
        }
        if out.previous || out.next || out.submitted {
            opened = tab.data.search_step(out.next || out.submitted, ui);
        }
        if opened {
            self.remember_folds_at(tab_index);
        }
        if out.close {
            self.close_search_at(tab_index, ui);
        }
        self.again = true;
    }

    /// Closes the search of the active feed: the keyboard goes back to
    /// where it was when the search began, or to the composer when that
    /// is gone.
    pub(crate) fn close_search_at(&mut self, tab_index: usize, ui: &mut Ui) {
        let Some(back) = self
            .tabs
            .get_mut(tab_index)
            .and_then(|tab| tab.data.leave_search(ui))
        else {
            return;
        };
        match back {
            Back::View(serial) if self.views.get(serial).is_some() => self.show_view(serial),
            Back::Node(node) => {
                self.restore_to = Some(node);
                self.restore_focus = true;
            }
            Back::View(_) | Back::Composer => {
                if let Some(tab) = self.tabs.get_mut(tab_index) {
                    tab.data.composer.focus();
                }
            }
        }
        self.again = true;
    }

    /// What the reader did with the keys while the feed had them: `/`
    /// starts a search or selects its query, `n` and `N` move between
    /// matches, Esc closes it.
    pub(crate) fn feed_keys_at(
        &mut self,
        tab_index: usize,
        keys: &crate::page::FeedKeys,
        feed: Option<ev_ui::Id>,
        ui: &mut Ui,
    ) {
        let waker = self.cx.waker.clone();
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let mut opened = false;
        let mut close = false;
        // Tab steps through the fold headings in view; past the last (or
        // before the first) the keyboard leaves the feed as Tab would
        // and the keys after that handoff are not the feed's. Enter and
        // Space toggle the heading the keys before them reached. They were
        // all pressed before any words below, so they act first.
        let mut toggled = false;
        for key in &keys.fold {
            match *key {
                crate::page::FoldKey::Step { forward } => {
                    if !tab.data.step_fold_focus(forward) {
                        if let Some(next) =
                            feed.and_then(|feed| ui.geometry().focus_step(feed, forward))
                        {
                            ui.focus_node(next);
                        }
                        break;
                    }
                }
                crate::page::FoldKey::Toggle => {
                    if let Some(index) = tab.data.fold_focus_index() {
                        toggled |= tab.data.toggle(index).is_some();
                    }
                }
            }
        }
        if toggled {
            self.again = true;
            self.remember_folds_at(tab_index);
        }
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        // words typed while the feed has the keyboard are the start of a
        // message, not dropped: the box takes the keyboard and them. A
        // search keeps its own keys (`n`, `N`)
        if !keys.slash
            && !tab.data.searching()
            && let Some(text) = keys.typed.as_deref()
        {
            tab.data.composer.field.insert(text);
            tab.data.composer.focus();
            self.again = true;
            return;
        }
        if keys.slash {
            let back = feed.map_or(Back::Composer, Back::Node);
            tab.data.start_search(&waker, back);
        } else if tab.data.searching() {
            if keys.next || keys.previous {
                opened = tab.data.search_step(keys.next, ui);
            } else if keys.escape {
                close = true;
            }
        } else if keys.escape {
            tab.data.clear_fold_focus();
        }
        if opened {
            self.remember_folds_at(tab_index);
        }
        if close {
            self.close_search_at(tab_index, ui);
        }
        if *keys != crate::page::FeedKeys::default() {
            self.again = true;
        }
    }

    /// What the reader pressed while the sidebar's list had the keyboard:
    /// Up and Down move the cursor, Enter opens the row it is on, Esc
    /// returns the keyboard to the window.
    pub(crate) fn sidebar_keys(&mut self, keys: crate::page::SideKeys, focused: bool, ui: &mut Ui) {
        if !focused {
            // the cursor shows only while the list has the keyboard
            self.sidebar.set_cursor(None);
            return;
        }
        if keys.step != 0 || self.sidebar.cursor().is_none() {
            // the first press starts at the row of the session on screen,
            // else at the top
            let from = self.active_index().unwrap_or(0);
            let step = keys.step;
            let started = self.sidebar.cursor().is_some();
            let at = if started || step == 0 {
                self.sidebar.move_cursor(step, from)
            } else {
                self.sidebar.set_cursor(Some(from));
                self.sidebar.cursor()
            };
            if let Some(id) = at
                .and_then(|at| self.sidebar.row(at))
                .map(|r| ev_ui::surface::Row::id(&r))
            {
                self.sidebar.view().reveal(ui, id);
            }
            self.again = true;
        }
        if keys.open
            && let Some(at) = self.sidebar.cursor()
        {
            self.click_row(at);
        }
        if keys.leave {
            self.sidebar.set_cursor(None);
            self.focus_feed = true;
            self.again = true;
        }
    }

    /// The index in the sidebar of the session on screen, when it is
    /// among the rows near the view.
    fn active_index(&mut self) -> Option<usize> {
        let id = self.active_row_id()?;
        let layout = self.sidebar.view().layout()?.rows_in_view.clone();
        layout.into_iter().find(|&at| {
            self.sidebar
                .row(at)
                .is_some_and(|row| ev_ui::surface::Row::id(&row) == id)
        })
    }

    /// Hands the records the folds of the session whose input changed them.
    pub(crate) fn remember_folds_at(&mut self, tab_index: usize) {
        if let (Some(persist), Some(tab)) = (&self.persist, self.tabs.get(tab_index)) {
            persist.folds(&tab.key, &tab.data, self.compact);
        }
    }

    /// Hands the records the draft of the active session when it changed.
    pub(crate) fn remember_draft(&mut self) {
        let Some(persist) = &self.persist else {
            return;
        };
        for tab in self.tabs.iter_mut() {
            if let Some(text) = tab.data.composer.changed_draft() {
                persist.draft(&tab.key, &text);
            }
            if let Some(chips) = tab.data.composer.changed_chips() {
                persist.chips(&tab.key, chips);
            }
        }
    }

    /// Moves the keyboard to the composer of the active session.
    pub fn focus_composer(&mut self) {
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.composer.focus();
            self.again = true;
        }
    }

    /// Opens model or effort choices through the input's slash commands.
    pub fn focus_picker(&mut self, which: crate::chrome::picker::Which) {
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.composer.set_box(match which {
                crate::chrome::picker::Which::Model => "/model ",
                crate::chrome::picker::Which::Effort => "/effort ",
                crate::chrome::picker::Which::Permission => return,
            });
            tab.data.composer.focus();
            self.again = true;
        }
    }

    /// Moves the keyboard to the feed.
    pub fn focus_feed(&mut self) {
        self.focus_feed = true;
        self.again = true;
    }
}

fn steer_turn(turn: Option<&Arc<str>>) -> Option<Send> {
    turn.filter(|turn| !turn.trim().is_empty())
        .cloned()
        .map(Send::Steer)
}

/// `path` without the `:line`, `:line:column` or `:first-last` it ends with,
/// and the line (0: none).
fn at_line(path: &str) -> (&str, u32) {
    let number = |text: &str| text.parse::<u32>().ok();
    if let Some((file, lines)) = path.rsplit_once(':')
        && let Some((first, last)) = lines.split_once('-')
        && let (Some(first), Some(_)) = (number(first), number(last))
    {
        return (file, first);
    }
    let Some((before, last)) = path
        .rsplit_once(':')
        .and_then(|(before, n)| Some((before, number(n)?)))
    else {
        return (path, 0);
    };
    match before.rsplit_once(':') {
        Some((file, line)) if number(line).is_some() => (file, number(line).unwrap_or(0)),
        _ => (before, last),
    }
}

/// The scheme of `url`, when it has one: the letters before a `:` that
/// comes before any `/`, `?` or `#`.
fn scheme_of(url: &str) -> Option<&str> {
    let end = url.find([':', '/', '?', '#'])?;
    let scheme = &url[..end];
    url[end..].starts_with(':').then_some(())?;
    (scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(scheme)
}

#[cfg(test)]
mod tests {
    use super::{at_line, scheme_of};

    #[test]
    fn a_path_may_end_with_a_line_and_a_column() {
        assert_eq!(at_line("src/main.go"), ("src/main.go", 0));
        assert_eq!(at_line("main.go:12"), ("main.go", 12));
        assert_eq!(at_line("src/main.go:12:5"), ("src/main.go", 12));
        assert_eq!(at_line("src/main.go:12-20"), ("src/main.go", 12));
        assert_eq!(at_line("a/b:c"), ("a/b:c", 0));
        assert_eq!(at_line("notes:2026-draft"), ("notes:2026-draft", 0));
    }

    #[test]
    fn a_scheme_is_the_word_before_the_first_colon_and_only_then() {
        assert_eq!(scheme_of("https://example.com/a"), Some("https"));
        assert_eq!(scheme_of("mailto:me@example.com"), Some("mailto"));
        assert_eq!(scheme_of("javascript:alert(1)"), Some("javascript"));
        assert_eq!(scheme_of("ev:ref/sh9"), Some("ev"));
        assert_eq!(scheme_of("docs/guide.md"), None);
        assert_eq!(scheme_of("x.go#L2"), None);
        assert_eq!(scheme_of("a/b:c"), None, "a colon after a slash is a path");
        assert_eq!(scheme_of("#heading"), None);
        assert_eq!(scheme_of("1http://x"), None);
    }
}
