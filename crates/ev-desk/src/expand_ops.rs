//! Early modal ownership and its primary-release fence are window-owned:
//! neither disappearing tabs nor an opening/dismissal batch can leak input.

use std::sync::Arc;

use ev_draw::{chunk::Chunk, geom::Point};
use ev_host::{Button, Event, Key, KeyState, PointerKind};
use ev_raster::diagram::Diagram;
use ev_ui::{EventCx, Id, PaintCx, Ui};

use crate::app::Desk;
use crate::md_preview::expanded::Expanded;
use crate::panes::Resource;

struct FeedExpansion {
    serial: u64,
    row: u64,
    source: Arc<str>,
    view: Box<Expanded>,
}

#[derive(Default)]
// focus, modal ownership and gesture tails have separate lifetimes
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Input {
    owner: Option<Resource>,
    preview: bool,
    preview_opened: bool,
    feed: Option<FeedExpansion>,
    release: bool,
    /// The primary press began on the dim around the picture: a release
    /// there too closes the view, as a click on any modal's backdrop does.
    /// Only while that press still owns its release (`release`).
    dim_pressed: bool,
    barrier: bool,
    restore: Option<Resource>,
    prior_focus: Option<Id>,
    capture_focus: bool,
    key_opener: Option<Id>,
    events_owned: bool,
    scroll_tail: bool,
    pinch_tail: bool,
    scroll_cancelled: bool,
    pinch_cancelled: bool,
}

impl Input {
    pub(crate) fn accepted_close(&mut self) {
        *self = Self::default();
    }

    #[cfg(feature = "linux-preview")]
    pub(crate) fn cancel_primary(&mut self) -> bool {
        // Do not dismiss an open modal or bypass its frame barrier.
        std::mem::take(&mut self.release)
    }

    pub(crate) fn owns_queued_events(&self) -> bool {
        self.blocked() || self.events_owned
    }

    pub(crate) fn begin_build(&mut self) -> bool {
        self.events_owned = self.blocked();
        self.events_owned
    }

    pub(crate) fn take_preview_opened(&mut self) -> bool {
        std::mem::take(&mut self.preview_opened)
    }

    pub(crate) fn blocked(&self) -> bool {
        self.gesture_owner() || self.release || self.barrier
    }

    fn gesture_owner(&self) -> bool {
        self.preview || self.owner.is_some()
    }

    fn fence_gesture_tails(&mut self) {
        self.scroll_cancelled |= self.scroll_tail;
        self.pinch_cancelled |= self.pinch_tail;
    }
}

// pinch and wheel are independent of a preview button's primary press,
// including no-op, outside, and terminal packets.
fn preview_gesture_packet(event: &Event) -> bool {
    matches!(event, Event::Scroll(_) | Event::Magnify(_))
}

impl Desk {
    pub(crate) fn begin_preview_modal(&mut self) -> bool {
        if self.expansion.blocked() {
            return false;
        }
        self.expansion.fence_gesture_tails();
        self.expansion.preview = true;
        self.expansion.preview_opened = true;
        self.expansion.events_owned = true;
        true
    }

    pub(crate) fn end_preview_modal(&mut self) {
        self.expansion.preview = false;
        self.expansion.fence_gesture_tails();
        self.expansion.barrier = true;
    }

    #[cfg(feature = "linux-preview")]
    pub(crate) fn cancel_expansion_primary(&mut self) -> bool {
        self.expansion.cancel_primary()
    }

    pub(crate) fn expansion_owns_event(&self, event: &Event) -> bool {
        self.expansion.owns_queued_events()
            && matches!(
                event,
                Event::Pointer(_)
                    | Event::Scroll(_)
                    | Event::Magnify(_)
                    | Event::Key(_)
                    | Event::Text(..)
                    | Event::FilesDropped { .. }
            )
    }

    pub(crate) fn dismiss_view_expansion(&mut self, serial: u64) {
        if self.expansion.owner == Some(Resource::View(serial)) {
            self.dismiss_expansion(false);
        }
    }

    pub(crate) fn dismiss_expansion(&mut self, restore: bool) {
        let Some(owner) = self.expansion.owner.take() else {
            return;
        };
        if let Some(feed) = self.expansion.feed.take() {
            self.md_retirement.expanded(self.wiring.hub(), feed.view);
        }
        if let Resource::View(serial) = owner
            && let Some(serial) = self.preview_file_serial(serial)
            && let Some(view) = self
                .views
                .file_mut(serial)
                .and_then(|tab| tab.preview.as_mut())
                .and_then(|preview| preview.expanded.take())
        {
            self.md_retirement.expanded(self.wiring.hub(), view);
        }
        self.expansion.fence_gesture_tails();
        self.expansion.barrier = true;
        self.expansion.restore = restore.then_some(owner);
        if !restore {
            self.expansion.key_opener = None;
        }
        self.again = true;
    }

    pub(crate) fn reconcile_expansion(&mut self) {
        if let Some(owner) = self.expansion.owner
            && (self.covered()
                || !self.resource_visible(owner)
                || !match owner {
                    Resource::Page(_) => false,
                    Resource::View(serial) => self
                        .preview_file_serial(serial)
                        .and_then(|source| self.views.file(source))
                        .and_then(|tab| tab.preview.as_ref())
                        .is_some_and(|p| p.expanded.is_some()),
                    Resource::Session(serial) => self
                        .expansion
                        .feed
                        .as_ref()
                        .map(|feed| (feed.serial, feed.row, Arc::clone(&feed.source)))
                        .is_some_and(|(owner, row, source)| {
                            let Some(current) = self.feed_expansion_source(serial, row) else {
                                return false;
                            };
                            if owner != serial
                                || (!Arc::ptr_eq(&source, &current) && source != current)
                            {
                                return false;
                            }
                            // compare payloads only once when a snapshot replaces the text owner.
                            self.expansion.feed.as_mut().expect("feed owner").source = current;
                            true
                        }),
                })
        {
            self.dismiss_expansion(false);
        }
    }

    pub(crate) fn expansion_modal_input(
        &mut self,
        cx: &mut EventCx,
        target: Option<Id>,
        event: &Event,
    ) -> bool {
        if matches!(event, Event::Focus(false)) {
            self.expansion.release = false;
            self.expansion.fence_gesture_tails();
            if self.expansion.preview {
                self.preview_gesture(event, cx.now());
            }
            if let Some(view) = self.expanded_mut() {
                view.input(event);
            }
            return false; // lifecycle still reaches driver cancellation and ordinary App::event
        }
        self.reconcile_expansion();
        if self.gesture_tail(event) {
            self.expansion.events_owned = true;
            if self.expansion.preview && preview_gesture_packet(event) {
                cx.handled_preserving_press();
            } else {
                cx.handled();
            }
            return true;
        }
        if self.expansion.preview && self.expansion_owns_event(event) {
            self.expansion.events_owned = true;
            if let Event::Key(key) = event
                && key.key == Key::Escape
                && key.state == KeyState::Down
            {
                self.close_preview();
                cx.request_frame();
            } else {
                if let Event::Pointer(pointer) = event
                    && primary(pointer.button)
                {
                    match pointer.kind {
                        PointerKind::Down => self.expansion.release = true,
                        PointerKind::Up => self.expansion.release = false,
                        _ => {}
                    }
                }
                if self.preview_routes(target, event) {
                    return true;
                }
                if self.preview_gesture(event, cx.now()) {
                    cx.request_frame();
                }
            }
            if preview_gesture_packet(event) {
                cx.handled_preserving_press();
            } else {
                cx.handled();
            }
            return true;
        }
        if self.expansion.blocked() {
            // only the presented modal may use toolkit focus and button activation.
            // still skip every downstream pre-input handler for these keys.
            if let Event::Key(key) = event
                && self
                    .expanded_mut()
                    .is_some_and(|view| view.routes_key(key.key))
            {
                self.expansion.events_owned = true;
                return true;
            }
            self.owned_expansion_input(cx, event);
            return self.expansion_owns_event(event);
        }
        false
    }

    pub(crate) fn expansion_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if let Event::Key(key) = event {
            if key.state == KeyState::Down
                && !key.repeat
                && matches!(key.key, Key::Enter | Key::Space)
                && !(key.modifiers.ctrl() || key.modifiers.alt() || key.modifiers.meta())
                && let Some(id) = target
                && self.expand_from_key(cx.geometry(), id)
            {
                cx.handled();
                cx.request_frame();
            }
            return;
        }
        let Event::Pointer(pointer) = event else {
            return;
        };
        if pointer.kind != PointerKind::Down || !primary(pointer.button) || self.covered() {
            return;
        }
        let feed = self.tabs.iter_mut().find_map(|tab| {
            if target.is_none() || target != tab.data.presented_node {
                return None;
            }
            let surface = tab.data.view().surface();
            let hit = surface.hit(Point::new(pointer.position.0, pointer.position.1))?;
            (hit.present
                && surface.hit_is_current(&hit)
                && matches!(
                    hit.hit,
                    Some(crate::feed::hit::EXPAND | crate::feed::hit::EXPAND_CONTROL)
                ))
            .then_some((tab.serial, hit.id))
        });
        if let Some((serial, row)) = feed
            && self.resource_visible(Resource::Session(serial))
            && self.open_ready_feed_expansion(serial, row)
        {
            self.expansion.release = true;
            cx.handled();
            cx.request_frame();
            return;
        }
        let serial = self.views.iter().find_map(|view| {
            self.resource_visible(crate::panes::Resource::View(view.serial))
                .then_some(view.serial)
                .filter(|serial| {
                    self.preview_file_serial(*serial)
                        .and_then(|source| self.views.file(source))
                        .and_then(|tab| tab.preview.as_ref())
                        .is_some_and(|preview| target.is_some() && target == preview.presented_node)
                })
        });
        let Some(serial) = serial else { return };
        let Some(tab) = self
            .preview_file_serial(serial)
            .and_then(|source| self.views.file_mut(source))
        else {
            return;
        };
        let Some(preview) = tab.preview.as_mut() else {
            return;
        };
        if target != preview.presented_node || target.is_none() {
            return;
        }
        let surface = preview.view.surface();
        let Some(hit) = surface.hit(Point::new(pointer.position.0, pointer.position.1)) else {
            return;
        };
        if !hit.present || !surface.hit_is_current(&hit) {
            return;
        }
        let opened = match hit.hit {
            Some(crate::feed::hit::IMAGE_OPEN) => {
                let Some((key, name)) = preview.ready_image(hit.index, hit.id) else {
                    return;
                };
                let session = tab.session().clone();
                self.open_workspace_preview(key, session, name)
            }
            Some(crate::feed::hit::EXPAND | crate::feed::hit::EXPAND_CONTROL)
                if !preview.list().feed().sources().contains(&hit.id) =>
            {
                self.open_ready_expansion(serial, hit.id)
            }
            _ => false,
        };
        if opened {
            self.expansion.release = true;
            cx.handled();
            cx.request_frame();
        }
    }

    // input validates the presented hit first; synthetic poses share only
    // the accepted row's ready scene construction, never release capture.
    pub(crate) fn open_ready_expansion(&mut self, serial: u64, row: u64) -> bool {
        let Some(source) = self.preview_file_serial(serial) else {
            return false;
        };
        let Some(preview) = self
            .views
            .file_mut(source)
            .and_then(|tab| tab.preview.as_mut())
        else {
            return false;
        };
        if self.expansion.owner.is_some()
            || preview.expanded.is_some()
            || preview.list().feed().sources().contains(&row)
        {
            return false;
        }
        let Some(key) = preview.expansion_key(row) else {
            return false;
        };
        let surface = preview.view.surface();
        let Some(shown) = surface.shown_rows().find(|shown| shown.id == row) else {
            return false;
        };
        if !surface.hit_is_current(&ev_ui::surface::SurfaceHit {
            index: shown.index,
            id: row,
            present: true,
            hit: None,
            local: Point::default(),
        }) {
            return false;
        }
        let Some(chunk) = shown.chunk else {
            return false;
        };
        let Some(diagram) = chunk
            .image_content()
            .filter(|content| content.key == key)
            .and_then(ev_draw::chunk::ImageContent::layout::<Diagram>)
        else {
            return false;
        };
        let (width, height) = diagram.size();
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return false;
        }
        // preview tiles, like the feed's, retain their full, unpanned geometry.
        let inline = inline_images(chunk, height, &self.pictures);
        let mut expanded = Expanded::new(
            &self.cx,
            &self.styles,
            &self.pictures,
            serial,
            key,
            diagram,
            Arc::clone(preview.document()),
        );
        expanded.retain_inline(inline);
        preview.expanded = Some(Box::new(expanded));
        self.expansion.capture_focus = true;
        self.expansion.owner = Some(Resource::View(serial));
        self.expansion.barrier = true;
        true
    }

    fn feed_expansion_source(&mut self, serial: u64, row: u64) -> Option<Arc<str>> {
        let tab = self.tabs.get_mut(self.tabs.find_serial(serial)?)?;
        let surface = tab.data.view().surface();
        let index = surface.row_index(row)?;
        let row = surface.row_at(index)?;
        if row.source() {
            return None;
        }
        match row.body() {
            ev_live::RowBody::Text(block) if matches!(&block.kind, ev_live::row::model::BlockKind::Diagram { lang } if &**lang == "mermaid") => {
                Some(Arc::clone(&block.text))
            }
            _ => None,
        }
    }

    fn expand_from_key(&mut self, geometry: ev_ui::Geometry<'_>, opener: Id) -> bool {
        if self.covered() || self.expansion.blocked() || self.palette.is_some() {
            return false;
        }
        let Some(node) = geometry
            .get(opener)
            .filter(|node| node.focusable() && !node.interactive() && node.label() == "Expand")
        else {
            return false;
        };
        let rect = node.rect();
        let point = Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        let row = self.tabs.iter_mut().find_map(|tab| {
            if !tab.data.contains_presented(point) {
                return None;
            }
            let keyed = tab.data.diagram_keyed_expand(opener);
            let surface = tab.data.view().surface();
            let hit = surface.hit(point)?;
            (hit.hit == Some(crate::feed::hit::EXPAND_CONTROL)
                && keyed == Some(hit.id)
                && surface.hit_is_current(&hit))
            .then_some((tab.serial, hit.id))
        });
        if let Some((serial, row)) = row
            && self.resource_visible(Resource::Session(serial))
            && self.open_ready_feed_expansion(serial, row)
        {
            self.expansion.key_opener = Some(opener);
            return true;
        }
        // a preview's Expand: the focused button sits over its row's place
        let view = self.views.iter().find_map(|view| {
            if !self.resource_visible(Resource::View(view.serial)) {
                return None;
            }
            let preview = self
                .preview_file_serial(view.serial)
                .and_then(|source| self.views.file(source))
                .and_then(|tab| tab.preview.as_deref())?;
            if !preview.view.presented_clip().contains(point) {
                return None;
            }
            let surface = preview.view.surface();
            let hit = surface.hit(point)?;
            (hit.hit == Some(crate::feed::hit::EXPAND_CONTROL)
                && preview.diagram_keyed_expand(opener) == Some(hit.id)
                && surface.hit_is_current(&hit)
                && !preview.list().feed().sources().contains(&hit.id))
            .then_some((view.serial, hit.id))
        });
        if let Some((serial, row)) = view
            && self.open_ready_expansion(serial, row)
        {
            self.expansion.key_opener = Some(opener);
            return true;
        }
        false
    }

    fn open_ready_feed_expansion(&mut self, serial: u64, row: u64) -> bool {
        if self.expansion.owner.is_some() {
            return false;
        }
        let Some(source) = self.feed_expansion_source(serial, row) else {
            return false;
        };
        let Some(tab) = self
            .tabs
            .find_serial(serial)
            .and_then(|i| self.tabs.get_mut(i))
        else {
            return false;
        };
        let Some(chunk) = tab
            .data
            .view()
            .surface()
            .shown_rows()
            .find(|shown| shown.id == row)
            .and_then(|shown| shown.chunk)
        else {
            return false;
        };
        let Some(content) = chunk.image_content() else {
            return false;
        };
        let Some(diagram) = content.layout::<Diagram>() else {
            return false;
        };
        let key = content.key;
        let (w, h) = diagram.size();
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return false;
        }
        // feed tiles retain their full, unpanned geometry.
        let inline = inline_images(chunk, h, &self.pictures);
        let mut view = Box::new(Expanded::new(
            &self.cx,
            &self.styles,
            &self.pictures,
            serial,
            key,
            diagram,
            None,
        ));
        view.retain_inline(inline);
        self.expansion.capture_focus = true;
        self.expansion.feed = Some(FeedExpansion {
            serial,
            row,
            source,
            view,
        });
        self.expansion.owner = Some(Resource::Session(serial));
        self.expansion.barrier = true;
        true
    }

    fn expanded_mut(&mut self) -> Option<&mut Expanded> {
        match self.expansion.owner? {
            Resource::Page(_) => None,
            Resource::Session(_) => Some(&mut self.expansion.feed.as_mut()?.view),
            Resource::View(serial) => {
                let source = self.preview_file_serial(serial)?;
                self.views
                    .file_mut(source)?
                    .preview
                    .as_mut()?
                    .expanded
                    .as_deref_mut()
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn reset_expansion_pose(&mut self) {
        // close and retire the old owner while its hub is still alive.
        self.dismiss_expansion(false);
        self.expansion = Input::default();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn expansion_pose_owned(&self, serial: u64) -> bool {
        self.expansion.owner == Some(Resource::View(serial)) && !self.expansion.release
    }

    fn gesture_tail(&mut self, event: &Event) -> bool {
        use ev_host::ScrollPhase as Phase;
        let (tail, cancelled, phase, fresh, end) = match event {
            Event::Scroll(s) => (
                &mut self.expansion.scroll_tail,
                &mut self.expansion.scroll_cancelled,
                s.phase,
                matches!(s.phase, Phase::None | Phase::Began | Phase::MayBegin),
                matches!(s.phase, Phase::Cancelled | Phase::MomentumEnded),
            ),
            Event::Magnify(m) => (
                &mut self.expansion.pinch_tail,
                &mut self.expansion.pinch_cancelled,
                m.phase,
                m.phase == Phase::Began,
                matches!(m.phase, Phase::Ended | Phase::Cancelled),
            ),
            _ => return false,
        };
        let suppress = *cancelled && !fresh;
        if fresh || end {
            *cancelled = false;
            *tail = fresh && phase != Phase::None;
        } else if !suppress && phase != Phase::None {
            *tail = true;
        }
        suppress
    }

    fn owned_expansion_input(&mut self, cx: &mut EventCx, event: &Event) {
        if self.expanded_mut().is_some_and(|view| view.input(event)) {
            cx.request_frame();
        }
        match event {
            Event::Key(key) if key.key == Key::Escape && key.state == KeyState::Down => {
                self.dismiss_expansion(true);
                cx.request_frame();
            }
            Event::Pointer(pointer) if primary(pointer.button) => {
                let at = Point::new(pointer.position.0, pointer.position.1);
                let on_dim = !self
                    .expanded_mut()
                    .and_then(|view| view.drawn)
                    .is_some_and(|picture| picture.contains(at));
                match pointer.kind {
                    PointerKind::Down => {
                        self.expansion.release = true;
                        self.expansion.dim_pressed = on_dim;
                        cx.request_frame();
                    }
                    PointerKind::Up => {
                        // pressed and released on the dim: a click on it,
                        // unless focus loss or a cancel took the press
                        let owned = std::mem::take(&mut self.expansion.release);
                        if std::mem::take(&mut self.expansion.dim_pressed) && owned && on_dim {
                            self.dismiss_expansion(true);
                        }
                        // commit the transition barrier even when its owner vanished.
                        cx.request_frame();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if matches!(
            event,
            Event::Pointer(_)
                | Event::Scroll(_)
                | Event::Magnify(_)
                | Event::Key(_)
                | Event::Text(..)
        ) {
            self.expansion.barrier = true;
            cx.handled();
        }
    }

    pub(crate) fn declare_expansion(&mut self, ui: &mut Ui) {
        self.reconcile_expansion();
        if std::mem::take(&mut self.expansion.capture_focus) {
            self.expansion.prior_focus = ui.focused();
        }
        if let Some(feed) = &mut self.expansion.feed {
            feed.view.declare(
                ui,
                u64::from(self.pictures.dark()),
                self.wiring.hub(),
                &self.md_retirement,
            );
        } else if let Some(Resource::View(serial)) = self.expansion.owner
            && let Some(serial) = self.preview_file_serial(serial)
            && let Some(preview) = self
                .views
                .file_mut(serial)
                .and_then(|tab| tab.preview.as_mut())
        {
            preview.declare_expansion(ui, self.wiring.hub(), &self.md_retirement);
        } else if let Some(owner) = self.expansion.restore.take()
            && self.resource_visible(owner)
        {
            let node = match owner {
                Resource::Page(_) => None,
                Resource::View(serial) => self
                    .preview_file_serial(serial)
                    .and_then(|source| self.views.file(source))
                    .and_then(|tab| tab.preview.as_ref())
                    .and_then(|preview| preview.presented_node),
                Resource::Session(serial) => self
                    .tabs
                    .find_serial(serial)
                    .and_then(|index| self.tabs.get(index))
                    .and_then(|tab| tab.data.presented_node),
            };
            // a keyboard opener must still fit in the committed underlay.
            if let Some(opener) = self.expansion.key_opener.take() {
                if let Some(id) = node {
                    ui.restore_painted_button(opener, id);
                }
            // a field or Find keeps its keyboard ownership when it still exists.
            } else if !self
                .expansion
                .prior_focus
                .take()
                .is_some_and(|id| ui.focus_node(id))
                && let Some(id) = node
            {
                ui.focus_node(id);
            }
        }
        self.expansion.barrier = false;
    }

    pub(crate) fn observe_expansion(&mut self) -> bool {
        if self.expansion.owner.is_none() {
            return false;
        }
        let overview = self.pictures.sample_expanded(&self.cx.waker);
        let overview_changed = matches!(self.expansion.owner,
            Some(Resource::Session(owner) | Resource::View(owner)) if Some(owner) == overview);
        let Some(view) = self.expanded_mut() else {
            return false;
        };
        if overview_changed {
            view.changed();
        }
        overview_changed || view.admission_changed()
    }

    pub(crate) fn paint_expansion(&mut self, cx: &mut PaintCx, float: Id) {
        let retirement = self.md_retirement.tiles(self.wiring.hub());
        if let Some(feed) = &mut self.expansion.feed {
            feed.view.paint(cx, float, retirement);
            return;
        }
        let Some(Resource::View(serial)) = self.expansion.owner else {
            return;
        };
        let Some(serial) = self.preview_file_serial(serial) else {
            return;
        };
        let Some(preview) = self
            .views
            .file_mut(serial)
            .and_then(|tab| tab.preview.as_mut())
        else {
            return;
        };
        if !preview
            .expanded
            .as_mut()
            .is_some_and(|view| view.paint(cx, float, retirement))
        {
            return;
        }
        self.finalize_expansion_file(cx, serial);
        if self
            .views
            .file_mut(serial)
            .and_then(|tab| tab.preview.as_ref())
            .is_none_or(|p| p.expanded.is_none())
        {
            // adoption retired the view; the outgoing gesture is still ours.
            self.dismiss_expansion(true);
        }
    }

    pub(crate) fn expansion_waiting(&self) -> bool {
        if let Some(feed) = &self.expansion.feed {
            return feed.view.waiting();
        }
        self.expansion
            .owner
            .and_then(|owner| match owner {
                Resource::View(serial) => self
                    .preview_file_serial(serial)
                    .and_then(|source| self.views.file(source)),
                Resource::Session(_) | Resource::Page(_) => None,
            })
            .and_then(|tab| tab.preview.as_ref())
            .and_then(|p| p.expanded.as_ref())
            .is_some_and(|v| v.waiting())
    }
}

// preserve clipped source fractions, but put inline destinations in diagram units.
fn inline_images(
    chunk: &Chunk,
    height: f32,
    pictures: &crate::pictures::Pictures,
) -> Vec<ev_draw::image::ImageDraw> {
    let Some(area) = chunk.hit_rect(crate::feed::hit::EXPAND) else {
        return Vec::new();
    };
    let fit = area.h / height;
    if !fit.is_finite() || fit <= 0.0 {
        return Vec::new();
    }
    chunk
        .images()
        .iter()
        .filter_map(|image| {
            let mut draw = *image;
            if !matches!(
                pictures.store().peek(draw.key),
                ev_draw::image::ImageState::Ready(_)
            ) {
                if !matches!(
                    pictures.store().peek(draw.fallback),
                    ev_draw::image::ImageState::Ready(_)
                ) {
                    return None;
                }
                draw.key = draw.fallback;
            }
            draw.fallback = ev_draw::image::ImageKey::NONE;
            draw.rect = ev_draw::geom::Rect::new(
                (draw.rect.x - area.x) / fit,
                (draw.rect.y - area.y) / fit,
                draw.rect.w / fit,
                draw.rect.h / fit,
            );
            draw.is_valid().then_some(draw)
        })
        .collect()
}

fn primary(button: Option<Button>) -> bool {
    button.is_none_or(|button| button == Button::Left)
}

#[cfg(all(test, feature = "linux-preview"))]
mod async_tests {
    use super::{Input, Resource};

    #[test]
    fn canceled_primary_gesture_retires_release_without_skipping_the_barrier() {
        let mut input = Input {
            owner: None,
            release: true,
            barrier: true,
            ..Input::default()
        };
        assert!(input.cancel_primary());
        assert!(input.blocked(), "the close transition still owns input");
        input.barrier = false;
        assert!(
            !input.blocked(),
            "the reader gets input after the transition"
        );
        assert!(!input.cancel_primary(), "no second cancellation edge");
        input.owner = Some(Resource::Session(42));
        assert!(input.blocked(), "an open modal retains ownership");
    }
}
