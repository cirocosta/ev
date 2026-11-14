//! The frame state behind `Ui`: the two node tables (the one being built
//! and the one on screen), the text cache, retained state, interaction
//! state, and the stack of open nodes.
//!
//! All buffers are reused from frame to frame: starting a frame clears
//! them and keeps their capacity, so a steady frame allocates nothing.

use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_host::{Cursor, Event, KeyState, TextInput, Time, WindowId};

use crate::id::{Id, ROOT};
use crate::input::{Input, KeyPress, Response, UiEvent};
use crate::interact::Interaction;
use crate::node::{Decl, Float, Hot, NONE, ScrollNode, Table, Unit, UnitKind, flag};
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
    pub style: &'a Style,
    pub label: &'a str,
    pub anchor: Option<Anchor>,
    pub modal: bool,
}

/// An open node: its index, whether it started a unit, and the id scope
/// to go back to when it closes.
struct Open {
    index: u32,
    owns_unit: bool,
    scope: Id,
}

pub(crate) struct Core {
    /// The frame being built.
    pub table: Table,
    /// The frame on screen: the geometry table input resolves against.
    pub prev: Table,
    pub texts: TextCache,
    pub states: StateStore,
    pub inter: Interaction,
    pub input: Input,
    pub theme: Theme,
    open: Vec<Open>,
    unit_stack: Vec<u32>,
    scope: Id,
    /// The ids of the open nodes and explicit scopes, outermost first.
    pub chain: Vec<Id>,
    /// The events since the last frame, in arrival order.
    pub events: Vec<UiEvent>,
    /// An animation or a state change needs another frame.
    pub request: bool,
    /// The earliest time a frame was asked for this frame.
    pub wake_at: Option<Time>,
    /// The cursor the application set for this frame, over the one the
    /// hovered node's style gives.
    pub cursor: Option<Cursor>,
    /// The input method description a node published this frame.
    pub text_input: Option<(Id, TextInput)>,
    pub window: WindowId,
    /// Ids that were declared twice under one parent this frame.
    pub duplicate_ids: u32,
    /// Nodes this frame copied from the one before.
    pub nodes_cached: u32,
}

impl Core {
    pub fn new(theme: Theme) -> Self {
        Self {
            table: Table::new(),
            prev: Table::new(),
            texts: TextCache::new(),
            states: StateStore::new(),
            inter: Interaction::new(),
            input: Input::default(),
            theme,
            open: Vec::new(),
            unit_stack: Vec::new(),
            scope: ROOT,
            chain: Vec::new(),
            events: Vec::new(),
            request: false,
            wake_at: None,
            cursor: None,
            text_input: None,
            window: WindowId(0),
            duplicate_ids: 0,
            nodes_cached: 0,
        }
    }

    /// Starts a frame and declares the root, a column as large as the
    /// window.
    pub fn begin(&mut self, size: Size, scale: Scale, now: Time, window: WindowId) {
        self.table.clear();
        self.open.clear();
        self.unit_stack.clear();
        self.chain.clear();
        self.scope = ROOT;
        self.texts.begin();
        self.states.begin();
        self.input.time = now;
        self.input.size = size;
        self.input.scale = scale;
        self.request = false;
        self.wake_at = None;
        self.cursor = None;
        self.text_input = None;
        self.window = window;
        self.duplicate_ids = 0;
        self.nodes_cached = 0;
        // the keys of the frame are the key presses nobody consumed yet
        self.input.keys.clear();
        for e in &self.events {
            if let Event::Key(k) = &e.event
                && k.state == KeyState::Down
                && !e.consumed()
            {
                self.input.keys.push(KeyPress {
                    key: k.key,
                    modifiers: k.modifiers,
                    repeat: k.repeat,
                });
            }
        }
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
            style: &style,
            label: "",
            anchor: None,
            modal: false,
        });
        // top-level ids stay as the application wrote them
        self.scope = ROOT;
    }

    /// The id `id` names in the current scope.
    pub fn scoped(&self, id: Id) -> Id {
        Id::within(self.scope, id)
    }

    pub fn push_scope(&mut self, id: Id) -> Id {
        let saved = self.scope;
        self.scope = Id::within(self.scope, id);
        self.chain.push(self.scope);
        saved
    }

    pub fn pop_scope(&mut self, saved: Id) {
        self.chain.pop();
        self.scope = saved;
    }

    /// Opens a node under the innermost open one; returns its index. The
    /// scope is applied to `spec.id`, and the node's id becomes the scope
    /// of its children until it closes.
    pub fn open(&mut self, spec: &Spec) -> usize {
        let parent = self.open.last().map_or(NONE, |o| o.index);
        let id = self.scoped(spec.id);
        let mut flags = spec.flags;
        let style = self.table.intern(spec.style);
        let sty = &self.table.styles[usize::from(style)];
        let clip = sty.clip;
        let layer = sty.layer;
        if spec.anchor.is_some() {
            flags |= flag::FLOAT | flag::IN_FLOAT;
        } else if parent != NONE && self.table.has(parent as usize, flag::IN_FLOAT) {
            flags |= flag::IN_FLOAT;
        }
        if clip {
            flags |= flag::CLIP;
        }
        let start = u32::try_from(self.table.strings.len()).unwrap_or(0);
        self.table.strings.push_str(spec.label);
        let end = u32::try_from(self.table.strings.len()).unwrap_or(0);
        let (at, first) = self.table.push(
            Hot {
                end: u32::try_from(self.table.len() + 1).unwrap_or(u32::MAX),
                flags,
                style,
            },
            Decl {
                id,
                role: spec.role,
                parent,
                unit: NONE,
                label: NONE,
                text: (start, end),
            },
        );
        let id = match first {
            Some(first) => self.duplicate(at, first),
            None => id,
        };
        let index = u32::try_from(at).unwrap_or(u32::MAX - 1);
        // a float is its own layer; a clip is one too (see the paint module)
        let kind = if parent == NONE {
            Some(UnitKind::Root)
        } else if spec.anchor.is_some() {
            Some(UnitKind::Float)
        } else if clip {
            Some(UnitKind::Clip)
        } else if layer {
            Some(UnitKind::Layer)
        } else {
            None
        };
        let unit = if let Some(kind) = kind {
            self.table.units.push(Unit {
                root: index,
                id,
                kind,
                in_float: flags & flag::IN_FLOAT != 0,
                origin: Point::new(0.0, 0.0),
                clip: Rect::default(),
            });
            let u = u32::try_from(self.table.units.len() - 1).unwrap_or(0);
            self.unit_stack.push(u);
            u
        } else {
            self.unit_stack.last().copied().unwrap_or(0)
        };
        self.table.decl[at].unit = unit;
        if let Some(anchor) = spec.anchor {
            self.add_float(index, anchor, spec.modal);
        }
        if flags & flag::SCROLL != 0 {
            self.table.scrolls.push(ScrollNode {
                node: index,
                offset: 0.0,
                content: 0.0,
            });
        }
        self.open.push(Open {
            index,
            owns_unit: kind.is_some(),
            scope: self.scope,
        });
        self.scope = id;
        self.chain.push(id);
        at
    }

    /// Registers the float rooted at node `index`.
    fn add_float(&mut self, index: u32, anchor: Anchor, modal: bool) {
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
        self.table.floats.push(Float {
            node: index,
            anchor,
            modal,
        });
    }

    /// The node at `at` shares its id with the earlier node `first`: a
    /// bug of the application. Debug builds stop with both labels;
    /// release builds give this node a derived id, so each node still
    /// has its own text, state and unit. Returns the final id.
    fn duplicate(&mut self, at: usize, first: usize) -> Id {
        let id = self.table.decl[at].id;
        debug_assert!(
            false,
            "duplicate id {id:?}: node {first} ({:?}) and node {at} ({:?}) \
             are declared with the same id under the same parent",
            self.table.label(first),
            self.table.label(at),
        );
        self.duplicate_ids += 1;
        let mut occurrence = 1u64;
        loop {
            let derived = id.with(occurrence);
            let index = u32::try_from(at).unwrap_or(u32::MAX - 1);
            if self.table.map_insert(derived, index) {
                self.table.decl[at].id = derived;
                return derived;
            }
            occurrence += 1;
        }
    }

    /// Closes the innermost open node.
    pub fn close(&mut self) {
        let Some(open) = self.open.pop() else {
            debug_assert!(false, "close without open");
            return;
        };
        self.table.hot[open.index as usize].end =
            u32::try_from(self.table.len()).unwrap_or(u32::MAX);
        self.scope = open.scope;
        self.chain.pop();
        if open.owns_unit {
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
        let id = self.table.id(at);
        let rect = self.prev.find_hint(id, at).map(|j| self.prev.rect(j));
        self.inter.response(id, rect)
    }

    /// The retained scroll offset of a scroll container.
    pub fn scroll_offset(&mut self, id: Id) -> f32 {
        self.states.get::<ScrollState>(&self.chain, id).offset
    }

    /// Ends the frame's bookkeeping after layout and paint: writes back
    /// applied scroll offsets, drops what nothing used, and swaps the
    /// tables, so the frame just built is the one input resolves against.
    pub fn commit(&mut self) {
        for s in &self.table.scrolls {
            let id = self.table.decl[s.node as usize].id;
            self.states.get::<ScrollState>(&[], id).offset = s.offset;
        }
        self.texts.sweep();
        self.states.sweep();
        std::mem::swap(&mut self.table, &mut self.prev);
    }
}
