//! An opt-in page whose virtual spans have exact document coordinates.
//!
//! Immediate blocks must have bounded node counts and local dimensions. A
//! logical flow does not virtualize their children or widen ordinary layout.

use ev_draw::geom::{Point, Rect, Size};
use ev_host::{Event, ScrollUnit, Time};
use std::panic::Location;
use std::time::{Duration, Instant};

use crate::layout::Env;
use crate::node::{NONE, Table, flag};
use crate::{Id, Response, Role, Style, Ui};

#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // independent properties of the text owner
pub(crate) struct TextClaim {
    pub owner: Id,
    pub viewport: Id,
    pub caret: Rect,
    pub secret: bool,
    pub collapsed: bool,
    pub epoch: Time,
    pub wants_tabs: bool,
    pub presentation_visible: bool,
}

impl TextClaim {
    pub fn blink(&self, now: Time) -> (Option<Rect>, Option<Time>) {
        if !self.collapsed || !self.presentation_visible {
            return (None, None);
        }
        let n = now.since(self.epoch).as_nanos() / crate::text_field::BLINK.as_nanos();
        let next = self.epoch + crate::text_field::BLINK * u32::try_from(n + 1).unwrap_or(u32::MAX);
        (n.is_multiple_of(2).then_some(self.caret), Some(next))
    }
}

pub(crate) fn check_style(style: &Style) {
    for size in [style.width, style.height] {
        if let crate::Sizing::Fixed(v) = size {
            assert!(
                v.is_finite() && (0.0..=1.0e7).contains(&v),
                "unsupported immediate flow dimension"
            );
        }
    }
}

pub(crate) fn text_geometry(
    table: &Table,
    claim: TextClaim,
    scale: f32,
    window: Size,
) -> Option<ev_host::Rect> {
    let at = table.find(claim.viewport)?;
    let unit = &table.units[table.decl[at].unit as usize];
    let mut origin = unit.origin;
    let viewport = table
        .rect(table.flow.root as usize)
        .intersect(table.clip[table.flow.root as usize])
        .intersect(Rect::new(0.0, 0.0, window.w, window.h));
    if let Some(block) = table
        .flow
        .blocks
        .iter()
        .find(|b| b.node as usize <= at && at < table.end(b.node as usize))
        && table.clip[block.node as usize].is_empty()
    {
        // a clipped block keeps bounded local geometry, not its document y
        let local_y = origin.y - table.pos[block.node as usize][1] + claim.caret.y;
        let y = (block.top + f64::from(local_y))
            .max(f64::from(viewport.y))
            .min(f64::from(
                viewport.y + (viewport.h - claim.caret.h).max(0.0),
            ));
        #[allow(clippy::cast_possible_truncation)] // projected into the bounded current viewport
        {
            origin = Point::new(origin.x, y as f32 - claim.caret.y);
        }
    }
    let caret = crate::paint::snap_caret(claim.caret, origin, scale);
    // a partially visible field can still have its caret beyond the page;
    // project the whole snapped rectangle against actual ancestor clipping
    let width = caret.w.min(viewport.w.max(0.0));
    let height = caret.h.min(viewport.h.max(0.0));
    Some(ev_host::Rect {
        x: (origin.x + caret.x).clamp(viewport.x, viewport.x + (viewport.w - width).max(0.0)),
        y: (origin.y + caret.y).clamp(viewport.y, viewport.y + (viewport.h - height).max(0.0)),
        width,
        height,
    })
}

/// A stable position inside one block, at a viewport-relative y coordinate.
#[derive(Clone, Copy, Debug)]
pub struct FlowAnchor {
    pub block: Id,
    pub within: f64,
    pub viewport_y: f32,
}

/// Final geometry of a virtual span. All rectangles are window-local.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpanViewport {
    pub origin_x: f32,
    pub full_width: f32,
    pub clip: Rect,
    /// Exact content position at the top of a nonempty `clip`.
    /// An empty intersection has no meaningful content position.
    pub content_offset: f64,
}

struct Block {
    id: Id,
    prefix: f64,
    extent: f64,
    active: bool,
}

/// One page offset and a bounded table of stable block prefixes.
pub struct LogicalFlow {
    blocks: Vec<Block>,
    offset: f64,
    extent: f64,
    navigation: Option<FlowAnchor>,
}

impl LogicalFlow {
    /// Preallocates the page's fixed block set. IDs are local to the flow.
    ///
    /// # Panics
    /// Panics for duplicate block IDs.
    pub fn new(ids: &[Id]) -> Self {
        let mut blocks = Vec::with_capacity(ids.len());
        for &id in ids {
            assert!(
                !blocks.iter().any(|b: &Block| b.id == id),
                "duplicate flow block"
            );
            blocks.push(Block {
                id,
                prefix: 0.0,
                extent: 0.0,
                active: false,
            });
        }
        Self {
            blocks,
            offset: 0.0,
            extent: 0.0,
            navigation: None,
        }
    }

    /// The exact document offset; ordinary scrollbar floats are not involved.
    pub fn offset(&self) -> f64 {
        self.offset
    }
    /// The current exact sum of active block extents.
    pub fn extent(&self) -> f64 {
        self.extent
    }

    /// Requests a document position, clamped to the current viewport at resolve.
    pub fn set_offset(&mut self, offset: f64) {
        self.offset = if offset.is_nan() {
            0.0
        } else {
            offset.clamp(0.0, f64::MAX)
        };
        self.navigation = None;
    }

    /// The current document-space top of an active block.
    pub fn block_top(&self, id: Id) -> Option<f64> {
        self.blocks
            .iter()
            .find(|b| b.id == id && b.active)
            .map(|b| b.prefix)
    }

    /// Takes wheel navigation in the old, presented block coordinates.
    pub fn take_navigation(&mut self) -> Option<FlowAnchor> {
        self.navigation.take()
    }

    fn target_at(&self, offset: f64) -> Option<FlowAnchor> {
        let block = self
            .blocks
            .iter()
            .filter(|b| b.active)
            .find(|b| offset >= b.prefix && offset < b.prefix + b.extent)
            .or_else(|| {
                self.blocks
                    .iter()
                    .filter(|b| b.active)
                    .max_by(|a, b| a.prefix.total_cmp(&b.prefix))
            })?;
        Some(FlowAnchor {
            block: block.id,
            within: (offset - block.prefix).max(0.0),
            viewport_y: 0.0,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct FrameBlock {
    pub id: Id,
    pub node: u32,
    pub virtual_extent: Option<f64>,
    pub top: f64,
}

pub(crate) struct FrameFlow {
    pub root: u32,
    pub blocks: Vec<FrameBlock>,
    pub offset: f64,
    pub resolved: bool,
    pub local_pos: Vec<[f32; 2]>,
    pub local_clip: Vec<Rect>,
}

impl FrameFlow {
    pub fn new() -> Self {
        Self {
            root: NONE,
            blocks: Vec::new(),
            offset: 0.0,
            resolved: false,
            local_pos: Vec::new(),
            local_clip: Vec::new(),
        }
    }
    pub fn clear(&mut self) {
        self.root = NONE;
        self.blocks.clear();
        self.offset = 0.0;
        self.resolved = false;
    }
    pub fn contains(&self, table: &Table, node: usize) -> bool {
        self.root != NONE && node >= self.root as usize && node < table.end(self.root as usize)
    }
}

/// Measured bounded chrome, before final paint or host input publication.
pub struct LogicalLayoutCx<'a> {
    pub(crate) table: &'a mut Table,
    pub(crate) prev: &'a Table,
    pub(crate) env: Env,
    pub(crate) now: Time,
    pub(crate) target: Time,
    pub(crate) started: Instant,
    pub(crate) request: &'a mut bool,
    pub(crate) request_from: &'a mut Option<&'static Location<'static>>,
}

impl LogicalLayoutCx<'_> {
    /// Replaces only a virtual extent, before the single final resolution.
    ///
    /// # Panics
    /// Panics after resolution, for a missing/nonvirtual block, or invalid extent.
    pub fn set_span_extent(&mut self, id: Id, extent: f64) {
        assert!(!self.table.flow.resolved, "extent changed after resolution");
        assert!(
            extent.is_finite() && extent >= 0.0,
            "invalid virtual extent"
        );
        let block = self
            .table
            .flow
            .blocks
            .iter_mut()
            .find(|b| b.id == id && b.virtual_extent.is_some())
            .expect("virtual flow block");
        block.virtual_extent = Some(extent);
    }

    /// A measured immediate node's block and local top. Floats are excluded.
    pub fn local_top(&self, node: Id) -> Option<(Id, f32)> {
        let at = self.table.find(node)?;
        if self.table.has(at, flag::FLOAT | flag::IN_FLOAT) {
            return None;
        }
        let block = self.table.flow.blocks.iter().find(|b| {
            b.virtual_extent.is_none()
                && b.node as usize <= at
                && at < self.table.end(b.node as usize)
        })?;
        Some((block.id, self.table.flow.local_pos.get(at)?[1]))
    }

    /// Chooses work, not presentation, using exact current declared extents.
    /// Returns None after resolution or for a nonvirtual/unplaced floating root.
    pub fn work_area(
        &self,
        flow: &LogicalFlow,
        id: Id,
        anchor: Option<FlowAnchor>,
    ) -> Option<crate::surface::SurfaceWorkArea> {
        if self.table.flow.resolved
            || self
                .table
                .has(self.table.flow.root as usize, flag::IN_FLOAT | flag::FLOAT)
        {
            return None;
        }
        let mut total = 0.0;
        let mut top = None;
        let mut target = None;
        let mut extent = 0.0;
        for b in &self.table.flow.blocks {
            let height = self.block_extent(b.id)?;
            if b.id == id && b.virtual_extent.is_some() {
                top = Some(total);
                extent = height;
            }
            if anchor.is_some_and(|a| a.block == b.id) {
                target = Some(total);
            }
            total += height;
            assert!(total.is_finite(), "flow extent overflow");
        }
        let top = top?;
        let root = self.table.flow.root as usize;
        let root_rect = self.table.rect(root);
        let offset = match (anchor, target) {
            (Some(a), Some(prefix)) => prefix + a.within - f64::from(a.viewport_y),
            _ => flow.offset(),
        }
        .max(0.0)
        .min((total - f64::from(root_rect.h)).max(0.0));
        let top = f64::from(root_rect.y) + top - offset;
        let clip = self.table.clip[root].intersect(root_rect);
        let rect = crate::layout::flow_span_rect(root_rect, clip, top, extent);
        let clip = crate::layout::snap_rect(rect.intersect(clip), self.env.scale);
        Some(crate::surface::SurfaceWorkArea {
            width: crate::layout::snap_rect(root_rect, self.env.scale).w,
            scale: ev_draw::geom::Scale(self.env.scale),
            height: clip.h,
            offset: if clip.is_empty() {
                0.0
            } else {
                (f64::from(clip.y) - top).max(0.0)
            },
            visible: !clip.is_empty(),
        })
    }

    /// Time left before this frame's target, with elapsed work subtracted.
    pub fn remaining(&self) -> Duration {
        self.target
            .since(self.now)
            .saturating_sub(self.started.elapsed())
    }
    /// Measured local extent; no provisional span rectangle is published.
    pub fn block_extent(&self, id: Id) -> Option<f64> {
        let b = self.table.flow.blocks.iter().find(|b| b.id == id)?;
        Some(b.virtual_extent.unwrap_or_else(|| {
            f64::from(if self.table.flow.resolved {
                self.table.xsize[b.node as usize][1]
            } else {
                self.table.size[b.node as usize][1]
            })
        }))
    }

    /// Resolves the page once. A supplied anchor overrides pending navigation.
    ///
    /// # Panics
    /// Panics for duplicate resolution, undeclared blocks, invalid extents or
    /// unsupported immediate blocks. Immediate content must remain bounded.
    pub fn resolve(&mut self, flow: &mut LogicalFlow, anchor: Option<FlowAnchor>) {
        assert!(!self.table.flow.resolved, "flow resolved twice");
        for b in &mut flow.blocks {
            b.active = false;
        }
        let mut extent = 0.0;
        for b in &self.table.flow.blocks {
            let height = self.block_extent(b.id).expect("declared block");
            assert!(height.is_finite() && height >= 0.0, "invalid flow extent");
            let entry = flow
                .blocks
                .iter_mut()
                .find(|entry| entry.id == b.id)
                .expect("unknown flow block");
            assert!(!entry.active, "duplicate flow block");
            entry.active = true;
            entry.prefix = extent;
            entry.extent = height;
            extent += height;
            assert!(extent.is_finite(), "flow extent overflow");
        }
        flow.extent = extent;
        if let Some(anchor) = anchor.or(flow.navigation.take())
            && let Some(top) = flow.block_top(anchor.block)
        {
            flow.offset = top + anchor.within - f64::from(anchor.viewport_y);
        }
        let height = f64::from(self.table.size[self.table.flow.root as usize][1]);
        flow.offset = flow.offset.max(0.0).min((extent - height).max(0.0));
        self.table.flow.offset = flow.offset;
        self.table.flow.resolved = true;
        for b in &mut self.table.flow.blocks {
            b.top = f64::from(self.table.pos[self.table.flow.root as usize][1])
                + flow.block_top(b.id).expect("active block")
                - flow.offset;
        }
        crate::layout::finalize_flow(self.table, self.prev, self.env);
    }

    /// Final snapped span intersection. None before resolution or for a block.
    pub fn span(&self, id: Id) -> Option<SpanViewport> {
        if !self.table.flow.resolved {
            return None;
        }
        let b = self
            .table
            .flow
            .blocks
            .iter()
            .find(|b| b.id == id && b.virtual_extent.is_some())?;
        let root = self.table.flow.root as usize;
        let clip = self
            .table
            .rect(b.node as usize)
            .intersect(self.table.clip[b.node as usize]);
        Some(SpanViewport {
            origin_x: self.table.pos[root][0],
            full_width: self.table.size[root][0],
            clip,
            content_offset: (f64::from(clip.y) - b.top).max(0.0),
        })
    }
}

impl crate::FrameRequest for LogicalLayoutCx<'_> {
    #[track_caller]
    fn request_frame(&mut self) {
        *self.request = true;
        self.request_from.get_or_insert_with(Location::caller);
    }
}

impl Ui<'_> {
    /// Declares one nonnested logical page. Only bounded viewport styles are
    /// supported; put padding and gaps inside immediate blocks.
    /// Resolve it once in `App::logical_layout` before reading final spans.
    ///
    /// # Panics
    /// Panics for multiple/nested flows or unsupported root decoration/layout.
    pub fn logical_flow(
        &mut self,
        id: Id,
        flow: &mut LogicalFlow,
        style: &Style,
        body: impl FnOnce(&mut Ui),
    ) -> Response {
        assert_eq!(
            self.core.table.flow.root, NONE,
            "one nonnested flow per frame"
        );
        assert_eq!(
            style.padding,
            crate::Edges::default(),
            "pad immediate blocks instead"
        );
        assert_eq!(style.gap, 0.0, "gap immediate blocks instead");
        assert_eq!(
            style.align_main,
            crate::Align::Start,
            "align inside immediate blocks instead"
        );
        assert_eq!(
            style.align_cross,
            crate::Align::Start,
            "align inside immediate blocks instead"
        );
        check_style(style);
        assert_eq!(
            style.direction,
            crate::Direction::Column,
            "logical flow is vertical"
        );
        assert!(
            !matches!(style.height, crate::Sizing::Fit { .. }),
            "flow root needs a bounded viewport"
        );
        let style = (*style).clip();
        let root = self.core.open(&Self::spec(
            id,
            Role::None,
            flag::HIT | flag::WHEEL | flag::FLOW,
            &style,
            "",
        ));
        self.core.table.flow.root = u32::try_from(root).expect("node index");
        self.core.table.flow.offset = flow.offset;
        let response = self.core.response(root);
        let height = self.core.prev.rect_of(response.id).map_or(0.0, |r| r.h);
        let mut at = flow.offset;
        let mut moved = false;
        for e in &self.core.events {
            if !e.consumed()
                && e.target == Some(response.id)
                && let Event::Scroll(s) = &e.event
            {
                let unit = if s.unit == ScrollUnit::Lines {
                    self.core.theme.scroll_line
                } else {
                    1.0
                };
                let delta = s.delta.1 * unit;
                if delta.is_finite() {
                    at = (at - f64::from(delta))
                        .max(0.0)
                        .min((flow.extent - f64::from(height)).max(0.0));
                }
                e.consume();
                moved = true;
            }
        }
        if moved {
            flow.navigation = flow.target_at(at);
        }
        body(self);
        self.core.close();
        response
    }

    /// Declares a bounded immediate subtree as one logical block.
    ///
    /// # Panics
    /// Panics outside the direct children of the flow root.
    pub fn flow_block(&mut self, id: Id, style: &Style, body: impl FnOnce(&mut Ui)) {
        assert_eq!(
            self.core.parent(),
            self.core.table.flow.root,
            "flow block must be a direct child"
        );
        let style = (*style).clip();
        let at = self
            .core
            .open(&Self::spec(id, Role::None, flag::CLIP, &style, ""));
        self.core.table.flow.blocks.push(FrameBlock {
            id,
            node: u32::try_from(at).expect("node index"),
            virtual_extent: None,
            top: 0.0,
        });
        body(self);
        self.core.close();
    }

    /// Declares an exact virtual extent without a huge intrinsic size or Rect.
    /// It accepts pointer input but leaves wheel ownership with the page.
    /// Its response describes presented input; validate any action against the
    /// final current intersection after resolving the page.
    ///
    /// # Panics
    /// Panics outside the flow or for negative/nonfinite extents.
    pub fn virtual_span(&mut self, id: Id, extent: f64, role: Role) -> Response {
        assert_eq!(
            self.core.parent(),
            self.core.table.flow.root,
            "span must be a direct child"
        );
        assert!(
            extent.is_finite() && extent >= 0.0,
            "invalid virtual extent"
        );
        let mut flags = flag::HIT | flag::CLIP;
        if role.focusable() {
            flags |= flag::FOCUS;
        }
        let style = Style::column()
            .size(crate::Sizing::GROW, crate::Sizing::Fixed(0.0))
            .clip();
        let at = self.core.open(&Self::spec(id, role, flags, &style, ""));
        self.core.table.flow.blocks.push(FrameBlock {
            id,
            node: u32::try_from(at).expect("node index"),
            virtual_extent: Some(extent),
            top: 0.0,
        });
        let response = self.core.response(at);
        self.core.close();
        response
    }
}
