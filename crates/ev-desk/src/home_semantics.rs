//! What a screen reader sees of Home's composer (#1937): the message, the
//! list of sources attached to it, and Start, as an [`ev_host::Semantics`]
//! snapshot the host turns into accessibility elements.
//!
//! The snapshot is made only when what it says changed: each frame Home
//! compares a [`Signature`] of plain numbers (the text's and the pills'
//! revisions, the open editor, the references Start refuses, where the
//! box and Start are) with the one last published, which allocates
//! nothing. A page other than Home clears it, so no stale element acts on
//! a draft that is not shown.
//!
//! Attachments are keyed by their pill's id ([`pill_key`]), so focus and
//! actions follow a pill as the text around it moves. A reference that
//! does not read has no pill yet: it is keyed by where it starts, and it
//! offers Keep as text, as Escape does. A reader's action comes back as
//! [`ev_host::Event::Semantic`] and is applied through the operations the
//! visual composer uses: [`Refs::open_pill`], [`Refs::remove_open`],
//! [`Refs::asked`] and Start's own check.

use std::ops::Range;
use std::sync::Arc;

use ev_draw::geom::Rect;
use ev_host::{SemanticAction, SemanticNode, SemanticRole, Semantics};
use ev_ui::{Id, PaintCx, TextFieldState};

use crate::chrome::refs::{ATTACHMENTS, Kind, Reading, Refs, attachment_button, read_in};

/// The message box's key.
pub const MESSAGE: u64 = 1;
/// The attached sources list's key.
pub const SOURCES: u64 = 2;
/// Start's key.
pub const START: u64 = 3;
/// The keys of pills: the pill's id under this bit.
const PILL: u64 = 1 << 40;
/// The keys of references that do not read: where they start, under
/// this bit.
const BROKEN: u64 = 1 << 41;

/// Where a key holds the draft it was made for: an element a reader kept
/// from a draft already started acts on nothing in the next one.
const DRAFT_SHIFT: u32 = 48;

/// The key of the attachment element for the pill `id`.
pub fn pill_key(id: u64) -> u64 {
    PILL | id
}

/// `key` without its draft: what it names in any draft.
pub fn base(key: u64) -> u64 {
    key & ((1 << DRAFT_SHIFT) - 1)
}

/// What a snapshot was made from; equal signatures make equal snapshots.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Signature {
    text: u64,
    pills: u64,
    kept: usize,
    open: Option<u64>,
    broken: usize,
    can_start: bool,
    field: [u32; 4],
    start: [u32; 4],
    attachment_scope: Option<Id>,
}

fn bits(rect: Option<Rect>) -> [u32; 4] {
    rect.map_or([0; 4], |r| {
        [r.x.to_bits(), r.y.to_bits(), r.w.to_bits(), r.h.to_bits()]
    })
}

/// The host's rectangle for a node's; an empty one for a node not on
/// screen.
fn host_rect(rect: Option<Rect>) -> ev_host::Rect {
    rect.map_or_else(ev_host::Rect::default, |r| ev_host::Rect {
        x: r.x,
        y: r.y,
        width: r.w,
        height: r.h,
    })
}

/// What one frame of Home tells the snapshot.
pub(crate) struct Frame<'a> {
    pub message: &'a TextFieldState,
    pub refs: &'a mut Refs,
    pub can_start: bool,
    /// The box's and Start's rectangles, from the frame on screen.
    pub field: Option<Rect>,
    pub start: Option<Rect>,
    pub attachment_scope: Option<Id>,
}

/// Home's side of the screen reader bridge, kept by the window.
#[derive(Default)]
pub(crate) struct HomeSemantics {
    /// Home published (or kept) its snapshot this frame.
    shown: bool,
    // Home and the focused grid can occupy different panes. Publish one
    // window snapshot, with Home first so its parent indices stay valid.
    home: Option<Arc<Semantics>>,
    home_changed: bool,
    /// The source column's heading moves with its fixed-height buttons. Its
    /// inherited clip is their viewport. Names and order have a refs revision.
    attachment_layout: Option<(Rect, Rect, f32)>,
    grid: Option<Arc<Semantics>>,
    staged_grid: Option<Arc<Semantics>>,
    /// What the host holds, `None` when it holds no snapshot of Home.
    published: Option<Signature>,
    /// The newest pill the last snapshot listed, to say a new one once.
    newest: Option<u64>,
    /// The next snapshot is Home's first since it was shown again: its
    /// pills are known, not new, though a fresh draft counts from zero.
    returning: bool,
    /// Said with the next snapshot: why Start refused.
    announce: Option<String>,
    /// A reader's action, for Home's next frame.
    pending: Option<(u64, SemanticAction)>,
    /// The presentation the keys are made for, counted up as each launch
    /// of a draft begins.
    draft: u64,
}

impl HomeSemantics {
    /// Before the frame's pages are declared.
    pub(crate) fn begin(&mut self) {
        self.shown = false;
        self.staged_grid = None;
    }

    pub(crate) fn grid(&mut self, grid: &Arc<Semantics>) {
        self.staged_grid = Some(grid.clone());
    }

    /// Drop the contribution of any pane no longer shown.
    pub(crate) fn end(&mut self, cx: &mut PaintCx) {
        if !self.shown {
            // an action asked of a Home no longer shown is stale
            self.pending = None;
            if self.published.take().is_some() {
                self.returning = true;
            }
            self.home_changed |= self.home.take().is_some();
        }
        if let Some(scope) = self.published.and_then(|s| s.attachment_scope) {
            self.place_attachments(cx, scope);
        }
        let changed = std::mem::take(&mut self.home_changed);
        if !changed
            && self.staged_grid.as_ref().map(Arc::as_ptr) == self.grid.as_ref().map(Arc::as_ptr)
        {
            return;
        }
        self.grid = self.staged_grid.take();
        let snapshot = match (&self.home, &self.grid) {
            (None, grid) => grid.clone(),
            (Some(home), None) if changed => Some(home.clone()),
            (Some(home), grid) => {
                let mut combined = (**home).clone();
                if !changed {
                    combined.announcement.clear();
                }
                if let Some(grid) = grid {
                    combined.nodes.extend_from_slice(&grid.nodes);
                }
                Some(Arc::new(combined))
            }
        };
        cx.set_semantics(snapshot);
    }

    /// Resolve keys against this paint's layout, not the previous frame's
    /// build geometry. A steady frame looks up only the shared heading.
    fn place_attachments(&mut self, cx: &PaintCx, scope: Id) {
        let layout = cx
            .geometry()
            .get(Id::within(scope, ATTACHMENTS))
            .map(|n| (n.rect(), n.clip(), cx.scale().0));
        if !self.home_changed && layout == self.attachment_layout {
            return;
        }
        self.attachment_layout = layout;
        let home = Arc::make_mut(self.home.as_mut().expect("published Home"));
        if !self.home_changed {
            home.announcement.clear();
        }
        for node in &mut home.nodes {
            let key = base(node.key);
            if key & PILL != 0 {
                let button = Id::within(scope, attachment_button(key & !PILL));
                node.rect = host_rect(cx.visible_rect(button));
            }
        }
        self.home_changed = true;
    }

    /// Home cannot take actions now (a start is in flight): one asked
    /// meanwhile is dropped, not applied once Home unlocks.
    pub(crate) fn locked(&mut self) {
        self.pending = None;
    }

    /// A reader asked `key` for `action`; Home applies it next frame, if
    /// the key is of the draft shown now.
    pub(crate) fn asked(&mut self, key: u64, action: SemanticAction) {
        if key >> DRAFT_SHIFT == self.draft {
            self.pending = Some((base(key), action));
        }
    }

    /// A launch of the draft began: the elements published before act on
    /// nothing from now on, and the next snapshot has new keys.
    pub(crate) fn retire(&mut self) {
        self.draft = (self.draft + 1) & ((1 << (64 - DRAFT_SHIFT)) - 1);
        self.pending = None;
        self.published = None;
    }

    /// Start refused because of the reference at `range`: said once, with
    /// the next snapshot, which names that reference.
    pub(crate) fn refused(&mut self, message: &TextFieldState, range: Range<usize>) {
        let token = message.text().get(range).unwrap_or_default();
        self.announce = Some(format!("Start needs a fix: {token} {}", why(token)));
        // a new snapshot carries it, though nothing else changed
        self.published = None;
    }

    /// Applies the reader's pending action to the draft, before Home is
    /// declared; true when it was Start, which the caller presses.
    pub(crate) fn apply(
        &mut self,
        message: &mut TextFieldState,
        refs: &mut Refs,
        focus: &mut bool,
    ) -> bool {
        let Some((key, action)) = self.pending.take() else {
            return false;
        };
        match (key, action) {
            (START, SemanticAction::Press) => return true,
            (MESSAGE, _) => *focus = true,
            (key, SemanticAction::Press | SemanticAction::Edit) if key & PILL != 0 => {
                let id = key & !PILL;
                if let Some(range) = refs.pill(id).map(|p| p.range.clone()) {
                    // as a click on the pill does: select it, open its editor
                    message.select(range.start, range.end);
                }
                refs.open_pill(id);
            }
            (key, SemanticAction::Remove) if key & PILL != 0 => {
                let id = key & !PILL;
                refs.open_pill(id);
                if refs.open == Some(id) {
                    // as the editor's Remove does
                    refs.remove_open(message);
                    *focus = true;
                }
            }
            (key, SemanticAction::KeepAsText | SemanticAction::Press) if key & BROKEN != 0 => {
                let start = usize::try_from(key & !BROKEN).unwrap_or(usize::MAX);
                let kept = refs
                    .unresolved_all(message)
                    .iter()
                    .find(|r| r.start == start)
                    .cloned();
                if let Some(range) = kept {
                    // as Escape on the token does
                    refs.keep_literal(range);
                    *focus = true;
                }
            }
            (key, SemanticAction::Focus) if key & (PILL | BROKEN) != 0 => *focus = true,
            _ => {}
        }
        false
    }

    /// Publishes Home's snapshot when it changed; a frame that changed
    /// nothing compares a few numbers and allocates nothing.
    pub(crate) fn publish(&mut self, frame: &mut Frame<'_>) {
        self.shown = true;
        let broken = frame.refs.unresolved_all(frame.message).len();
        let signature = Signature {
            text: frame.message.revision(),
            pills: frame.refs.revision(),
            kept: frame.refs.literal.len(),
            open: frame.refs.open,
            broken,
            can_start: frame.can_start,
            field: bits(frame.field),
            start: bits(frame.start),
            attachment_scope: frame.attachment_scope,
        };
        if self.published == Some(signature) {
            return;
        }
        self.published = Some(signature);
        let broken = frame.refs.unresolved_all(frame.message).to_vec();
        let mut semantics = snapshot(frame, &broken);
        for node in &mut semantics.nodes {
            node.key |= self.draft << DRAFT_SHIFT;
        }
        let newest = frame.refs.sources().map(|(id, ..)| id).max();
        if let Some(why) = self.announce.take() {
            semantics.announcement = why;
        } else if !std::mem::take(&mut self.returning)
            && newest > self.newest
            && let Some((_, source, _)) = frame.refs.sources().find(|(id, ..)| Some(*id) == newest)
        {
            semantics.announcement = format!("Attached {}", source.label);
        }
        self.newest = newest;
        self.home = Some(Arc::new(semantics));
        self.home_changed = true;
    }
}

/// Why the reference `token` (with its `@`) does not read, as the strip
/// under the box says it. Home reads sources only.
fn why(token: &str) -> String {
    match read_in(token.trim_start_matches('@')) {
        Some(Reading::Wrong(why)) => why,
        Some(Reading::Partial { what, expect, .. }) => format!("is an unfinished {what}: {expect}"),
        _ => "does not read as a source".into(),
    }
}

/// What the reader hears a source's kind as.
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Git => "repository",
        Kind::Pull => "pull request",
        Kind::Jira => "Jira ticket",
    }
}

/// Builds the snapshot of `frame`: the message, the sources list with one
/// item per pill and per reference Start refuses, in text order, and
/// Start.
fn snapshot(frame: &Frame<'_>, broken: &[Range<usize>]) -> Semantics {
    let field = host_rect(frame.field);
    let text = frame.message.text();
    let mut nodes = vec![SemanticNode {
        key: MESSAGE,
        role: SemanticRole::TextArea,
        parent: None,
        label: "New session message".into(),
        value: text.to_owned(),
        rect: field,
        actions: Vec::new(),
        focused: frame.refs.open.is_none(),
        enabled: true,
    }];
    let list = nodes.len();
    let mut items: Vec<(usize, SemanticNode)> = Vec::new();
    for (id, source, range) in frame.refs.sources() {
        let mut value = format!("attached {}", kind_name(source.kind));
        if !source.url.is_empty() {
            value.push_str(", ");
            value.push_str(&source.url);
        } else if !source.detail.is_empty() {
            value.push_str(", ");
            value.push_str(&source.detail);
        }
        if !source.branch.is_empty() {
            value.push_str(", branch ");
            value.push_str(&source.branch);
        }
        if !source.name.is_empty() {
            value.push_str(", folder ");
            value.push_str(&source.name);
        }
        items.push((
            range.map_or(0, |r| r.start),
            SemanticNode {
                key: pill_key(id),
                role: SemanticRole::Item,
                parent: Some(list),
                label: source.label.clone(),
                value,
                // only inline pills use the field; paint places separate buttons.
                rect: host_rect(range.and(frame.field)),
                actions: vec![SemanticAction::Edit, SemanticAction::Remove],
                focused: frame.refs.open == Some(id),
                enabled: true,
            },
        ));
    }
    for range in broken {
        let token = text.get(range.clone()).unwrap_or_default();
        let why = why(token);
        items.push((
            range.start,
            SemanticNode {
                key: BROKEN | range.start as u64,
                role: SemanticRole::Item,
                parent: Some(list),
                label: token.to_owned(),
                value: format!("not attached, blocks Start: {why}"),
                rect: field,
                actions: vec![SemanticAction::KeepAsText],
                focused: false,
                enabled: true,
            },
        ));
    }
    items.sort_by_key(|(at, _)| *at);
    let count = items.len();
    nodes.push(SemanticNode {
        key: SOURCES,
        role: SemanticRole::List,
        parent: None,
        label: "Attached sources".into(),
        value: match count {
            0 => "none".into(),
            1 => "1 source".into(),
            n => format!("{n} sources"),
        },
        rect: field,
        actions: Vec::new(),
        focused: false,
        enabled: true,
    });
    nodes.extend(items.into_iter().map(|(_, node)| node));
    nodes.push(SemanticNode {
        key: START,
        role: SemanticRole::Button,
        parent: None,
        label: "Start".into(),
        value: String::new(),
        rect: host_rect(frame.start),
        actions: Vec::new(),
        focused: false,
        enabled: frame.can_start,
    });
    Semantics {
        nodes,
        announcement: String::new(),
    }
}
