//! Workspace image assets are discovered with the document and read only
//! when the preview presents their rows.

use std::borrow::Cow;
use std::sync::Arc;

use ev_draw::geom::{Point, Rect};
use ev_draw::image::{ImageKey, ImageState, ImageStyle, Placed, place_image_with};
use ev_live::row::document::Document;
use ev_live::row::model::BlockKind;
use ev_live::{DocumentImageRequest, Hub, RequestError, RowBody, SessionKey};
use ev_ui::surface::{PrepareCx, Prepared};
use rustc_hash::FxHashMap;
use tokio_util::sync::CancellationToken;

use super::{FileRevision, MdPreview, PreviewPrepare};
use crate::pictures::Pictures;
use crate::text::ellipsize;
use crate::theme::{Type, role, space};
use crate::wiring::{Inbox, Mail};

const MAX_ASSETS: usize = 16;
const MAX_PENDING: usize = 2;
const MAX_COMPONENT: usize = 255;
const MAX_PATH: usize = 4096;
const IMAGE_HEIGHT: f32 = 400.0;

use crate::feed::hit::{IMAGE_OPEN, IMAGE_RETRY};

#[derive(Clone)]
pub(super) struct Source {
    session: SessionKey,
    root: Arc<str>,
    document: Arc<str>,
}

impl Source {
    pub(crate) fn new(session: &SessionKey, root: &Arc<str>, document: &str) -> Option<Self> {
        if !root.starts_with('/')
            || document.len() > MAX_PATH
            || !document.split('/').all(safe_component)
        {
            return None;
        }
        Some(Self {
            session: session.clone(),
            root: Arc::clone(root),
            document: Arc::from(document),
        })
    }

    fn request(&self, path: &Arc<str>) -> DocumentImageRequest {
        DocumentImageRequest {
            session: self.session.clone(),
            root: Arc::clone(&self.root),
            document: Arc::clone(&self.document),
            path: Arc::clone(path),
        }
    }

    fn path(&self, destination: &str) -> Option<String> {
        if destination.len() > MAX_PATH * 3 || destination.starts_with('/') {
            return None;
        }
        // strip URL suffixes before decoding a filename's escaped delimiters
        let destination = destination
            .split_once(['?', '#'])
            .map_or(destination, |(path, _)| path);
        let mut parts: Vec<_> = self.document.split('/').map(Cow::Borrowed).collect();
        parts.pop();
        for raw in destination.split('/') {
            let component = decoded(raw)?;
            match component.as_ref() {
                "." => {}
                ".." => {
                    parts.pop()?;
                }
                name if safe_component(name) => parts.push(component),
                _ => return None,
            }
        }
        let (_, extension) = parts.last()?.rsplit_once('.')?;
        if !["png", "jpg", "jpeg", "gif", "webp", "svg"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
        {
            return None;
        }
        let path = parts.join("/");
        (path.len() <= MAX_PATH).then_some(path)
    }
}

fn safe_component(part: &str) -> bool {
    part.len() <= MAX_COMPONENT
        && !matches!(part, "" | "." | "..")
        && !part.eq_ignore_ascii_case(".git")
        && !part.contains(['/', '\\', ':'])
        && !part.chars().any(char::is_control)
}

pub(crate) fn decoded(part: &str) -> Option<Cow<'_, str>> {
    if part.len() > MAX_COMPONENT * 3 {
        return None;
    }
    if !part.contains('%') {
        return Some(Cow::Borrowed(part));
    }
    let mut encoded = part.bytes();
    let mut bytes = Vec::with_capacity(part.len());
    while let Some(byte) = encoded.next() {
        bytes.push(if byte == b'%' {
            let hi = u8::try_from(char::from(encoded.next()?).to_digit(16)?).ok()?;
            let lo = u8::try_from(char::from(encoded.next()?).to_digit(16)?).ok()?;
            (hi << 4) | lo
        } else {
            byte
        });
    }
    String::from_utf8(bytes).ok().map(Cow::Owned)
}

/// The load state a prepared row can draw.
#[derive(Clone)]
pub enum RasterPaint {
    Loading,
    Stored(ImageKey),
    Failed(Arc<str>),
}

#[derive(Clone, Default)]
enum State {
    #[default]
    Idle,
    Reading(ImageKey, CancellationToken),
    Stored(ImageKey),
    Failed(Arc<str>),
}

#[derive(Clone)]
struct Asset {
    path: Arc<str>,
    rows: Arc<[u64]>,
    state: State,
}

#[derive(Clone, Default)]
pub(super) struct Assets {
    by_row: Arc<FxHashMap<u64, usize>>,
    assets: Vec<Asset>,
}

impl Assets {
    pub(super) fn derive(doc: &Document, source: &Source, old: &Self) -> Self {
        let mut assets: Vec<(String, Vec<u64>)> = Vec::new();
        let mut by_row = FxHashMap::default();
        for row in &doc.rows {
            let RowBody::Text(block) = &*row.body else {
                continue;
            };
            let BlockKind::Image { url } = &block.kind else {
                continue;
            };
            let Some(path) = source.path(url) else {
                continue;
            };
            let at = if let Some(at) = assets.iter().position(|(prior, _)| *prior == path) {
                at
            } else if assets.len() < MAX_ASSETS {
                assets.push((path, Vec::new()));
                assets.len() - 1
            } else {
                continue;
            };
            assets[at].1.push(row.id.0);
            by_row.insert(row.id.0, at);
        }
        let assets = assets
            .into_iter()
            .map(|(path, rows)| {
                let old = old.assets.iter().find(|old| *old.path == path);
                Asset {
                    rows: rows.into(),
                    path: old.map_or_else(|| Arc::from(path), |old| Arc::clone(&old.path)),
                    state: old.map_or(State::Idle, |old| old.state.clone()),
                }
            })
            .collect();
        Self {
            by_row: Arc::new(by_row),
            assets,
        }
    }

    pub(super) fn paint(&self, id: u64) -> Option<RasterPaint> {
        let asset = &self.assets[*self.by_row.get(&id)?];
        Some(match &asset.state {
            State::Idle | State::Reading(..) => RasterPaint::Loading,
            State::Stored(key) => RasterPaint::Stored(*key),
            State::Failed(reason) => RasterPaint::Failed(Arc::clone(reason)),
        })
    }

    pub(super) fn retire_except(&self, pictures: &Pictures, remaining: Option<&Self>) {
        for asset in &self.assets {
            if remaining.is_some_and(|next| next.assets.iter().any(|next| next.path == asset.path))
            {
                continue;
            }
            match &asset.state {
                State::Reading(_, cancel) => cancel.cancel(),
                State::Stored(key) => pictures.forget_document_raster(*key),
                State::Idle | State::Failed(_) => {}
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    generation: u64,
    key: ImageKey,
    result: Result<Arc<[u8]>, RequestError>,
}

impl MdPreview {
    pub(crate) fn set_image_source(&mut self, session: &SessionKey, root: &Arc<str>, path: &str) {
        self.image_source = Source::new(session, root, path);
    }

    /// The admitted session changed within the same workspace and path.
    pub(crate) fn rebind_image_source(
        &mut self,
        session: &SessionKey,
        root: &Arc<str>,
        path: &str,
    ) {
        self.change_source();
        self.set_image_source(session, root, path);
        self.retire_images(None);
        let mut rows = Vec::new();
        if !self.list.images.assets.is_empty() {
            for asset in &mut Arc::make_mut(&mut self.list.images).assets {
                if !matches!(asset.state, State::Idle) {
                    // queued replies no longer match a reading key
                    asset.state = State::Idle;
                    rows.extend_from_slice(&asset.rows);
                }
            }
        }
        self.bump(&rows);
    }

    pub(crate) fn load_visible_images(
        &mut self,
        revision: FileRevision,
        hub: &Hub,
        (serial, inbox, waker): (u64, &Arc<Inbox>, &ev_host::Waker),
    ) {
        let Some(source) = &self.image_source else {
            return;
        };
        if self.shown != Some(revision) || self.expanded.is_some() {
            return;
        }
        let assets = &self.list.images;
        if !assets
            .assets
            .iter()
            .any(|asset| matches!(asset.state, State::Idle))
        {
            return;
        }
        let pending = assets
            .assets
            .iter()
            .filter(|asset| matches!(asset.state, State::Reading(..)))
            .count();
        let mut remaining = MAX_PENDING.saturating_sub(pending);
        if remaining == 0 {
            return;
        }

        let surface = self.view.surface();
        let viewport = surface.shown_viewport();
        let mut starts = [None; MAX_PENDING];
        for row in surface.shown_rows() {
            if row.chunk.is_none()
                || row.rect.intersect(viewport).is_empty()
                || self.list.doc.ids.get(row.index) != Some(&row.id)
            {
                continue;
            }
            if let Some(&at) = assets.by_row.get(&row.id)
                && matches!(assets.assets[at].state, State::Idle)
                && !starts.contains(&Some(at))
            {
                remaining -= 1;
                starts[remaining] = Some(at);
                if remaining == 0 {
                    break;
                }
            }
        }
        let generation = self.generation;
        for at in starts.into_iter().rev().flatten() {
            let asset = &mut Arc::make_mut(&mut self.list.images).assets[at];
            self.image_ticket = self.image_ticket.wrapping_add(1);
            let key =
                ImageKey::of(b"markdown-preview-raster").derive(&[generation, self.image_ticket]);
            let cancel = CancellationToken::new();
            asset.state = State::Reading(key, cancel.clone());
            let (inbox, waker) = (Arc::clone(inbox), waker.clone());
            hub.document_images()
                .load(source.request(&asset.path), cancel, move |result| {
                    inbox.push(
                        Mail::MdPreviewImage(
                            serial,
                            Answer {
                                generation,
                                key,
                                result,
                            },
                        ),
                        &waker,
                    );
                });
        }
    }

    pub(crate) fn image_answer(&mut self, answer: Answer) -> bool {
        if answer.generation != self.generation {
            return false;
        }
        let Some(at) =
            self.list.images.assets.iter().position(
                |asset| matches!(asset.state, State::Reading(key, _) if key == answer.key),
            )
        else {
            return false;
        };
        let asset = &mut Arc::make_mut(&mut self.list.images).assets[at];
        asset.state = match answer.result {
            Ok(bytes) => match self.prepare.feed.pictures.document_image(
                answer.key,
                bytes,
                &self.key,
                None,
                asset
                    .path
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg")),
            ) {
                Ok(()) => State::Stored(answer.key),
                Err(why) => State::Failed(why.message().into()),
            },
            Err(error) => State::Failed(error.to_string().into()),
        };
        let rows = Arc::clone(&asset.rows);
        self.bump(&rows)
    }

    /// Relates store updates to the current occurrences, even after an edit.
    pub(super) fn raster_changed(&mut self, key: ImageKey) -> Option<&[u64]> {
        let at = self
            .list
            .images
            .assets
            .iter()
            .position(|asset| matches!(asset.state, State::Stored(image) if image == key))?;
        let pictures = &self.prepare.feed.pictures;
        if let ImageState::Failed(reason) = pictures.store().peek(key) {
            // keep the error for Retry, but stop charging bytes that cannot reload.
            Arc::make_mut(&mut self.list.images).assets[at].state = State::Failed(reason);
            pictures.forget_document_raster(key);
        }
        Some(&self.list.images.assets[at].rows)
    }

    pub(crate) fn ready_image(&self, index: usize, row: u64) -> Option<(ImageKey, Arc<str>)> {
        if self.document().ids.get(index) != Some(&row) {
            return None;
        }
        let asset = &self.list.images.assets[*self.list.images.by_row.get(&row)?];
        let State::Stored(key) = asset.state else {
            return None;
        };
        if !matches!(
            self.prepare.feed.pictures.store().peek(key),
            ImageState::Ready(_)
        ) {
            return None;
        }
        let RowBody::Text(block) = &*self.document().rows.get(index)?.body else {
            return None;
        };
        let name = if block.text.is_empty() {
            Arc::clone(&asset.path)
        } else {
            Arc::clone(&block.text)
        };
        Some((key, name))
    }

    pub(crate) fn retry_image(&mut self, row: u64) -> bool {
        let Some(&at) = self.list.images.by_row.get(&row) else {
            return false;
        };
        match self.list.images.assets[at].state {
            State::Failed(_) => {}
            State::Stored(key)
                if matches!(
                    self.prepare.feed.pictures.store().peek(key),
                    ImageState::Failed(_)
                ) =>
            {
                self.prepare.feed.pictures.forget_document_raster(key);
            }
            _ => return false,
        }
        let asset = &mut Arc::make_mut(&mut self.list.images).assets[at];
        asset.state = State::Idle;
        let rows = Arc::clone(&asset.rows);
        self.bump(&rows)
    }

    pub(super) fn retire_images(&self, remaining: Option<&Assets>) {
        self.list
            .images
            .retire_except(&self.prepare.feed.pictures, remaining);
    }
}

impl PreviewPrepare {
    pub(super) fn raster_width(width: f32) -> (f32, f32) {
        let (left, room) = crate::feed::paint::column(width);
        (left, room.min((width - left).max(0.0)))
    }

    pub(super) fn paint_raster(
        &self,
        row: &crate::feed::model::FeedRow,
        paint: &RasterPaint,
        cx: &mut PrepareCx<'_>,
    ) -> Prepared {
        let (left, room) = Self::raster_width(cx.width);
        let RowBody::Text(block) = row.body() else {
            unreachable!("raster row is text")
        };
        let alt = if block.text.is_empty() {
            "Image"
        } else {
            &block.text
        };
        let pictures = &self.feed.pictures;
        let why = match paint {
            RasterPaint::Loading => None,
            RasterPaint::Failed(why) => Some(Arc::clone(why)),
            RasterPaint::Stored(key) => {
                let store = pictures.store();
                match store.peek(*key) {
                    ImageState::Failed(why) => Some(why),
                    state => {
                        if let Some(size) = state.size() {
                            let (w, h) = fitted(room, size);
                            if w <= 0.0 {
                                return Self::finish(cx, h + 2.0 * space::S8);
                            }
                            let rect = Rect::new(left, space::S8, w, h);
                            match place_image_with(
                                cx.builder,
                                rect,
                                *key,
                                store,
                                &ImageStyle {
                                    radius: 4.0,
                                    lazy: true,
                                    ..ImageStyle::default()
                                },
                            ) {
                                Placed::Failed(why) => Some(why),
                                placed => {
                                    if placed == Placed::Ready {
                                        cx.builder.hit(rect, IMAGE_OPEN);
                                    }
                                    return Self::finish(cx, h + 2.0 * space::S8);
                                }
                            }
                        } else {
                            None
                        }
                    }
                }
            }
        };
        let mut y = space::S8;
        let style = Type::UI.style(cx.shaper, role::TEXT_2);
        let alt = ellipsize(&self.feed.shapes, cx.shaper, alt, style, room);
        self.put(cx, &alt, style, Point::new(left, y));
        y += Type::UI.line;
        let status = why.as_deref().unwrap_or("Loading image…");
        let status = ellipsize(&self.feed.shapes, cx.shaper, status, style, room);
        self.put(cx, &status, style, Point::new(left, y));
        y += Type::UI.line;
        if why.is_some() && room >= 40.0 {
            let retry = Type::UI.style(cx.shaper, role::BLUE);
            let label = "Retry";
            let text = self
                .feed
                .shapes
                .shape(cx.shaper, label, &[crate::text::run(label, retry)]);
            let hit = Rect::new(
                left,
                y,
                (text.width() + space::S8).min(room),
                Type::UI.line + space::S8,
            );
            self.put(cx, label, retry, Point::new(left, y + space::S4));
            cx.builder.hit(hit, IMAGE_RETRY);
            y += hit.h;
        }
        Self::finish(cx, y + space::S8)
    }
}

pub(crate) fn fitted(room: f32, (w, h): (u32, u32)) -> (f32, f32) {
    #[allow(clippy::cast_precision_loss)] // the decoder bounds both sides
    let (w, h) = (w as f32, h as f32);
    let scale = (room / w).min(IMAGE_HEIGHT / h).min(1.0);
    (w * scale, h * scale)
}
