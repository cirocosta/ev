//! The frame state behind `Ui`: the two node tables (the one being built
//! and the one on screen), the units and floats of the frame being built,
//! the text cache, retained state, interaction state, and the stack of
//! open nodes.
//!
//! All buffers are reused from frame to frame: starting a frame clears
//! them and keeps their capacity, so a steady frame allocates nothing.

use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_host::{Cursor, Time};

use crate::id::{Id, ROOT};
use crate::input::{Input, Response};
use crate::interact::Interaction;
use crate::node::{Float, NONE, Node, Table, Unit, UnitKind, flag};
use crate::state::{ScrollState, StateStore};
use crate::style::{Anchor, Direction, Role, Sizing, Style};
use crate::text_cache::TextCache;
use crate::theme::Theme;

/// The id of the implicit root node.
const ROOT_NODE: Id = Id::new("ev-ui.root");

/// What `Core::open` needs to know about a node.
pub(crate) struct Spec<'a> {
    pub id: Id,
    pub role: Role,
    pub flags: u16,
    pub style: Style,
    pub label: &'a str,
    pub anchor: Option<Anchor>,
}

pub(crate) struct Core {
    /// The frame being built.
    pub table: Table,
    /// The frame on screen: the geometry table input resolves against.
    pub prev: Table,
    pub units: Vec<Unit>,
    pub floats: Vec<Float>,
    pub texts: TextCache,
    pub states: StateStore,
    pub inter: Interaction,
    pub input: Input,
    pub theme: Theme,
    /// Open nodes, each with whether it started a unit.
    open: Vec<(u32, bool)>,
    unit_stack: Vec<u32>,
    scope: Id,
    scopes: Vec<Id>,
    /// Scroll containers of this frame, to write their offsets back.
    scrolls: Vec<u32>,
    /// An animation or a state change needs another frame.
    pub request: bool,
    pub cursor: Cursor,
}

impl Core {
    pub fn new(theme: Theme) -> Self {
        Self {
            table: Table::new(),
            prev: Table::new(),
            units: Vec::new(),
            floats: Vec::new(),
            texts: TextCache::new(),
            states: StateStore::new(),
            inter: Interaction::new(),
            input: Input::default(),
            theme,
            open: Vec::new(),
            unit_stack: Vec::new(),
            scope: ROOT,
            scopes: Vec::new(),
            scrolls: Vec::new(),
            request: false,
            cursor: Cursor::Arrow,
        }
    }

    /// Starts a frame and declares the root, a column as large as the
    /// window.
    pub fn begin(&mut self, size: Size, scale: Scale, now: Time) {
        self.table.clear();
        self.units.clear();
        self.floats.clear();
        self.open.clear();
        self.unit_stack.clear();
        self.scopes.clear();
        self.scrolls.clear();
        self.scope = ROOT;
        self.texts.begin();
        self.states.begin();
        self.input.time = now;
        self.input.size = size;
        self.input.scale = scale;
        self.request = false;
        self.cursor = Cursor::Arrow;
        let style = Style {
            direction: Direction::Column,
            width: Sizing::Fixed(size.w),
            height: Sizing::Fixed(size.h),
            ..Style::default()
        };
        self.open(&Spec {
            id: ROOT_NODE,
            role: Role::None,
            flags: 0,
            style,
            label: "",
            anchor: None,
        });
    }

    /// The id `id` names in the current scope.
    pub fn scoped(&self, id: Id) -> Id {
        Id::within(self.scope, id)
    }

    pub fn push_scope(&mut self, id: Id) {
        self.scopes.push(self.scope);
        self.scope = Id::within(self.scope, id);
    }

    pub fn pop_scope(&mut self) {
        self.scope = self.scopes.pop().unwrap_or(ROOT);
    }

    /// Opens a node under the innermost open one; returns its index. The
    /// scope is applied to `spec.id`.
    pub fn open(&mut self, spec: &Spec) -> usize {
        let at = self.table.nodes.len();
        let index = u32::try_from(at).unwrap_or(u32::MAX - 1);
        let parent = self.open.last().map_or(NONE, |&(p, _)| p);
        let id = self.scoped(spec.id);
        let mut flags = spec.flags;
        let style = spec.style.sanitized();
        if spec.anchor.is_some() {
            flags |= flag::FLOAT | flag::IN_FLOAT;
        } else if parent != NONE && self.table.nodes[parent as usize].has(flag::IN_FLOAT) {
            flags |= flag::IN_FLOAT;
        }
        if style.clip {
            flags |= flag::CLIP;
        }
        // a float is its own layer; a clip is one too (see the paint module)
        let kind = if parent == NONE {
            Some(UnitKind::Root)
        } else if spec.anchor.is_some() {
            Some(UnitKind::Float)
        } else if style.clip {
            Some(UnitKind::Clip)
        } else if style.layer {
            Some(UnitKind::Layer)
        } else {
            None
        };
        let unit = if let Some(kind) = kind {
            self.units.push(Unit {
                root: index,
                id,
                kind,
                in_float: flags & flag::IN_FLOAT != 0,
                origin: Point::new(0.0, 0.0),
                clip: Rect::default(),
            });
            let u = u32::try_from(self.units.len() - 1).unwrap_or(0);
            self.unit_stack.push(u);
            u
        } else {
            self.unit_stack.last().copied().unwrap_or(0)
        };
        let start = u32::try_from(self.table.strings.len()).unwrap_or(0);
        self.table.strings.push_str(spec.label);
        let end = u32::try_from(self.table.strings.len()).unwrap_or(0);
        self.table.push(Node {
            id,
            role: spec.role,
            flags,
            style,
            parent,
            end: index + 1,
            unit,
            text: NONE,
            label: (start, end),
            text_w: 0.0,
            text_min: 0.0,
            text_h: 0.0,
            scroll: 0.0,
            content: 0.0,
            intrinsic: [0.0; 2],
            min: [0.0; 2],
            size: [0.0; 2],
            pos: [0.0; 2],
            clip: Rect::default(),
            frozen: false,
        });
        if let Some(anchor) = spec.anchor {
            let anchor = match anchor {
                // the anchor names a node in the scope of the call
                Anchor::Node {
                    id,
                    side,
                    align,
                    offset,
                } => Anchor::Node {
                    id: self.scoped(id),
                    side,
                    align,
                    offset,
                },
                other => other,
            };
            self.floats.push(Float {
                node: index,
                anchor,
            });
        }
        if flags & flag::SCROLL != 0 {
            self.scrolls.push(index);
        }
        self.open.push((index, kind.is_some()));
        at
    }

    /// Closes the innermost open node.
    pub fn close(&mut self) {
        let Some((index, owns_unit)) = self.open.pop() else {
            debug_assert!(false, "close without open");
            return;
        };
        self.table.nodes[index as usize].end =
            u32::try_from(self.table.nodes.len()).unwrap_or(u32::MAX);
        if owns_unit {
            self.unit_stack.pop();
        }
    }

    /// Finishes the build: closes the root (and anything a panic-free
    /// caller left open, which is a bug).
    pub fn finish_build(&mut self) {
        debug_assert_eq!(self.open.len(), 1, "unbalanced container calls");
        while !self.open.is_empty() {
            self.close();
        }
    }

    /// The response for the node at `at`, from the last frame's
    /// rectangle and this frame's interaction state.
    pub fn response(&self, at: usize) -> Response {
        let id = self.table.nodes[at].id;
        let rect = self.prev.find(id, at).map(|j| self.prev.nodes[j].rect());
        self.inter.response(id, rect)
    }

    /// The retained scroll offset of a scroll container.
    pub fn scroll_offset(&mut self, id: Id) -> f32 {
        self.states.get::<ScrollState>(id).offset
    }

    /// Ends the frame's bookkeeping after layout, paint and the commit of
    /// the geometry table: writes back applied scroll offsets, drops what
    /// nothing used, and swaps the tables. Returns whether hover changed.
    pub fn commit(&mut self) -> bool {
        for &s in &self.scrolls {
            let n = &self.table.nodes[s as usize];
            let (id, applied) = (n.id, n.scroll);
            self.states.get::<ScrollState>(id).offset = applied;
        }
        self.texts.sweep();
        self.states.sweep();
        std::mem::swap(&mut self.table, &mut self.prev);
        self.input.keys.clear();
        self.inter.refresh(&self.prev, &self.input)
    }
}
