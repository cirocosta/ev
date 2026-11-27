//! A commit reader has one reading position for its chrome and surfaces.

use std::{ops::Range, time::Duration};

use ev_draw::geom::Rect;
use ev_host::{Event, Key, KeyState, Scroll, ScrollPhase, ScrollUnit};
use ev_ui::surface::Anchor;
use ev_ui::{
    Context, FlowAnchor, FrameRequest, Id, LogicalFlow, LogicalLayoutCx, PaintCx, Role, Sizing,
    Style, Ui,
};

use super::{OpenCommit, Review, body, diff, page};
use crate::{
    feed::copy::{FeedClipboard, FeedCopy},
    icons::Mark,
    theme::{Styles, height::LIST},
};

pub(super) const KEYS: Id = Id::new("review-keys");
const ROOT: Id = Id::new("commit-reader");
const INTRO: Id = Id::new("commit-intro");
const ACTIONS: Id = Id::new("commit-actions");
const FILES: Id = Id::new("inspector-files");
const INSPECTOR_WIDTH: f32 = 304.0;
const BLOCKS: [Id; 5] = [INTRO, body::VIEW, ACTIONS, diff::VIEW, FILES];

#[derive(Clone, Copy)]
enum Reading {
    Block(FlowAnchor),
    Message(Anchor),
    Patch(Anchor),
    ConvertedPatch(Anchor),
}

#[derive(Clone, Copy)]
enum Navigation {
    Step(f64),
    Start,
    End,
    File(usize),
}

// visibility, split layout and input cancellation are independent
#[allow(clippy::struct_excessive_bools)]
pub(super) struct Reader {
    root: Option<Id>,
    #[cfg(feature = "probe")]
    pub(super) patch_extents: Option<(f64, f64)>,
    pub(super) keys: Id,
    flow: LogicalFlow,
    message: body::Body,
    show_message: bool,
    show_patch: bool,
    inspector_rows: Option<(usize, Range<usize>)>,
    split: bool,
    sticky: diff::StickyHeader,
    reading: Option<Reading>,
    file_jump: Option<usize>,
    comparison_file: Option<usize>,
    focus: Option<Id>,
    reveal_focus: Option<Id>,
    cancelled: bool,
    navigation: Vec<(Option<usize>, Navigation)>,
}

impl Reader {
    #[cfg(feature = "probe")]
    pub(super) fn sticky_path(&self) -> Option<&str> {
        self.sticky.path()
    }

    pub(super) fn new(cx: &Context, keys: Id) -> Self {
        Self {
            root: None,
            #[cfg(feature = "probe")]
            patch_extents: None,
            keys,
            flow: LogicalFlow::new(&BLOCKS),
            message: body::Body::new(cx),
            show_message: false,
            show_patch: false,
            inspector_rows: None,
            split: false,
            sticky: diff::StickyHeader::new(cx),
            reading: None,
            file_jump: None,
            comparison_file: None,
            focus: None,
            reveal_focus: None,
            cancelled: false,
            navigation: Vec::new(),
        }
    }

    #[cfg(feature = "probe")]
    pub(super) fn body_rows(&self) -> impl Iterator<Item = ev_ui::surface::ShownRow<'_>> {
        self.message.view.surface().shown_rows()
    }

    pub(super) fn begin_frame(&mut self) {
        self.root = None;
        self.inspector_rows = None;
    }

    pub(super) fn declared(&self) -> bool {
        self.root.is_some()
    }

    pub(super) fn owns(&self, id: Id) -> bool {
        self.root == Some(id)
    }

    // keep navigation and body declaration in reader order
    #[allow(clippy::too_many_lines)]
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        marks: &mut Vec<Mark>,
        review: &mut Review,
        width: f32,
        clipboard: &mut FeedClipboard,
    ) -> Option<OpenCommit> {
        let walking = review.commit.is_none();
        let (root, height, focus_order) = self.inputs(ui);
        let block = Style::column().size(Sizing::GROW, Sizing::FIT);
        let mut selected = None;
        let mut open = None;
        let mut changed = false;
        let mut can_read = true;
        let can_split = width >= page::SPLIT;
        let mut flow = std::mem::replace(&mut self.flow, LogicalFlow::new(&[]));
        ui.logical_flow_with_state(ROOT, &mut flow, &Style::column().grow(), |ui, flow| {
            ui.flow_block(INTRO, &block, |ui| {
                if walking {
                    can_read = page::repository_intro(
                        ui, self.keys, styles, marks, review, width, false, clipboard,
                    );
                    if !can_read {
                        return;
                    }
                    open = page::walk_controls(ui, styles, review);
                    review.sync_patch();
                } else {
                    page::heading(ui, styles, marks, review, width);
                    page::error(ui, styles, review);
                }
                let commit = if walking {
                    review.walk.commits.get(review.walk.selected)
                } else {
                    review.pinned.as_ref()
                };
                changed = self.message.retarget(commit);
                if let Some(commit) = commit {
                    ui.container(Id::new("commit-info"), &page::column(), |ui| {
                        page::commit_heading(
                            ui,
                            styles,
                            &commit.meta,
                            &mut review.sha_copy,
                            clipboard,
                        );
                        self.show_message = self.message.preview(ui, styles, commit, width);
                    });
                    page::rule(ui, "metadata-edge", false);
                } else if !walking && review.error.is_none() {
                    page::state(ui, styles, "Loading commit…");
                }
            });
            if !can_read {
                return;
            }
            let commit = if walking {
                review.walk.commits.get(review.walk.selected)
            } else {
                review.pinned.as_ref()
            };
            let has_commit = commit.is_some();
            if let Some(commit) = commit {
                if self.show_message {
                    self.message.declare(ui, commit, clipboard);
                }
            }
            self.show_patch = has_commit
                && review
                    .patch
                    .files
                    .as_ref()
                    .is_some_and(|files| !files.is_empty());
            if self.show_patch {
                let response = review.diff.view.read_flow_input(ui);
                if let Some((order, text)) = response.selection_copy {
                    clipboard.offer(order, FeedCopy::Text(text));
                }
            }
            let mut finish_input =
                |reader: &mut Self, ui: &mut Ui, review: &mut Review, selected| {
                    std::mem::swap(&mut reader.flow, flow);
                    reader.finish_stack_input(
                        ui,
                        review,
                        root,
                        height,
                        focus_order,
                        selected,
                        walking && changed,
                    );
                    std::mem::swap(&mut reader.flow, flow);
                    reader.prepare_patch(review, can_split);
                };
            if has_commit {
                ui.flow_block(ACTIONS, &block, |ui| {
                    match &review.patch.files {
                        None if review.error.is_none() => {
                            page::state(ui, styles, "Loading changed files…");
                        }
                        Some(files) if files.is_empty() => {
                            page::state(ui, styles, "No files changed.");
                        }
                        Some(_) => {
                            selected = page::stack_controls(ui, styles, review, can_split, width);
                        }
                        None => {}
                    }
                    finish_input(self, ui, review, selected);
                    if self.show_patch {
                        page::split_labels(ui, styles, review.drawn_split);
                    }
                });
            } else {
                finish_input(self, ui, review, None);
            }
            if self.show_patch {
                review.diff.view.declare_flow_span(ui);
            }
        });
        self.flow = flow;
        open
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "replay input against the presented stack"
    )]
    fn finish_stack_input(
        &mut self,
        ui: &mut Ui,
        review: &mut Review,
        root: Id,
        height: f32,
        focus_order: Option<usize>,
        selected: Option<(usize, usize)>,
        retargeted: bool,
    ) {
        if retargeted {
            // events routed to the previous commit cannot address this page
            self.flow.set_offset(0.0);
            self.file_jump = None;
            self.navigation.clear();
        }
        if let Some((index, order)) = selected {
            review.patch.file_picker = false;
            review.pick_file(index);
            self.navigation.push((Some(order), Navigation::File(index)));
            if focus_order.is_none_or(|tab| tab < order) {
                ui.focus_node(Id::within(root, diff::VIEW));
            }
            ui.request_frame();
        } else if let Some(index) = review.patch.jump {
            // An initial file target precedes new input from the visible frame.
            self.navigation.push((None, Navigation::File(index)));
        }
        review.patch.jump = None;

        self.finish_navigation(review, height, if retargeted { None } else { focus_order });
    }

    pub(super) fn show_compare(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        marks: &mut Vec<Mark>,
        review: &mut Review,
        width: f32,
        clipboard: &mut FeedClipboard,
    ) {
        let (_, height, focus_order) = self.inputs(ui);
        let selected = review.patch.selected;
        let reset =
            std::mem::take(&mut review.reset_diff) || self.comparison_file != Some(selected);
        self.comparison_file = Some(selected);
        let wide = width >= page::WIDE;
        let copy_command = width > page::WIDE;
        let width = if wide { width - page::RAIL } else { width };
        let can_split = width >= page::SPLIT;
        let block = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.logical_flow(ROOT, &mut self.flow, &Style::column().grow(), |ui| {
            ui.flow_block(INTRO, &block, |ui| {
                self.show_patch = page::repository_intro(
                    ui,
                    self.keys,
                    styles,
                    marks,
                    review,
                    width,
                    copy_command,
                    clipboard,
                ) && page::compare_intro(ui, styles, review, can_split, wide);
            });
            if self.show_patch {
                self.split = can_split && review.patch.split;
                declare_diff(ui, &mut review.diff, clipboard);
            }
        });
        let reset = reset || self.show_patch && review.diff_dirty;
        if reset {
            // Input routed to the previous patch cannot address this one.
            self.flow.set_offset(0.0);
            self.navigation.clear();
        }
        self.finish_navigation(review, height, if reset { None } else { focus_order });

        if self.show_patch && (review.diff_dirty || review.drawn_split != self.split) {
            let files = review
                .patch
                .files
                .as_deref()
                .expect("selected comparison files");
            let answer = review
                .patch
                .answer
                .as_ref()
                .expect("comparison patch ready");
            let previous = match self.reading {
                Some(Reading::Patch(anchor)) if !reset => Some(anchor),
                _ => None,
            };
            let anchor = review
                .diff
                .show_selected(&files[selected], answer, self.split, previous);
            if previous.is_some() {
                self.reading = anchor.map(Reading::ConvertedPatch);
            }
            review.diff_dirty = false;
            review.drawn_split = self.split;
        }
    }

    pub(super) fn show_inspector(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        review: &mut Review,
        clipboard: &mut FeedClipboard,
    ) -> Option<OpenCommit> {
        let commit = review.history.commits.get(review.history.selected)?;
        let scope = Id::new(&commit.meta.id);
        let changed = self.message.retarget(Some(commit));
        let mut open = None;
        ui.scope(scope, |ui| {
            let (_, height, focus_order) = self.inputs(ui);
            if changed {
                self.flow.set_offset(0.0);
                self.navigation.clear();
            }
            self.order_navigation(if changed { None } else { focus_order });
            let offset = self.navigation_offset(review, height);
            let commit = &review.history.commits[review.history.selected];
            let files = review.patch.files.as_deref();
            let rows = files.map(|files| self.inspector_window(files.len(), offset, height));
            let block = Style::column().size(Sizing::GROW, Sizing::FIT);
            let viewport = Style::column().size(Sizing::Fixed(INSPECTOR_WIDTH), Sizing::GROW);
            ui.logical_flow(ROOT, &mut self.flow, &viewport, |ui| {
                ui.flow_block(INTRO, &block, |ui| {
                    ui.container(Id::new("selection"), &page::column(), |ui| {
                        open = page::inspector_heading(
                            ui,
                            styles,
                            &commit.meta,
                            &mut review.sha_copy,
                            clipboard,
                        );
                        self.show_message =
                            self.message.preview(ui, styles, commit, INSPECTOR_WIDTH);
                    });
                });
                if self.show_message {
                    self.message.declare(ui, commit, clipboard);
                }
                if let (Some(files), Some(rows)) = (files, rows) {
                    ui.flow_block(ACTIONS, &block, |ui| {
                        page::inspector_file_total(ui, styles, files, review.patch.totals);
                    });
                    ui.flow_block(FILES, &block, |ui| {
                        if let Some(file) =
                            page::inspector_files(ui, styles, &commit.meta.id, files, rows.clone())
                        {
                            open = Some(file);
                        }
                    });
                    self.inspector_rows = Some((files.len(), rows));
                }
            });

            self.read_at(review, offset);
        });
        open
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn inspector_window(&self, len: usize, offset: f64, height: f32) -> Range<usize> {
        // fixed-height native rows use the presented body extent. Layout
        // asks for one more frame if a newly prepared span changes it.
        let Some(top) = self.flow.block_top(FILES) else {
            return 0..0;
        };
        let height = f64::from(height);
        let row = f64::from(LIST);
        let start = ((offset - top).max(0.0) / row) as usize;
        let end = ((offset + height - top).max(0.0) / row).ceil() as usize;
        start.saturating_sub(4).min(len)..end.saturating_add(4).min(len)
    }

    fn inputs(&mut self, ui: &Ui) -> (Id, f32, Option<usize>) {
        let root = ui.scoped(ROOT);
        self.root = Some(root);
        let height = ui.rect(ROOT).map_or(0.0, |rect| rect.h);
        self.navigation.clear();
        let focus_order = self.read_input(ui, root, height);
        self.show_message = false;
        self.show_patch = false;
        (root, height, focus_order)
    }

    fn finish_navigation(&mut self, review: &mut Review, height: f32, focus_order: Option<usize>) {
        self.order_navigation(focus_order);
        let offset = self.navigation_offset(review, height);
        self.read_at(review, offset);
    }

    fn order_navigation(&mut self, focus_order: Option<usize>) {
        self.navigation.sort_by_key(|(order, _)| *order);
        self.reveal_focus = (focus_order.is_some()
            && focus_order >= self.navigation.last().and_then(|(order, _)| *order))
        .then_some(self.focus)
        .flatten();
    }

    // Navigation is replayed against the frame on which the events arrived.
    // Delayed rows are installed only after selecting that frame's anchor.
    fn navigation_offset(&mut self, review: &Review, height: f32) -> f64 {
        let mut offset = self.flow.offset();
        let limit = (self.flow.extent() - f64::from(height)).max(0.0);
        for (_, input) in &self.navigation {
            match *input {
                Navigation::Step(delta) => {
                    offset += delta;
                    if delta != 0.0 {
                        self.file_jump = None;
                    }
                }
                Navigation::Start => {
                    offset = 0.0;
                    self.file_jump = None;
                }
                Navigation::End => {
                    offset = limit;
                    self.file_jump = None;
                }
                Navigation::File(index) => {
                    self.file_jump = Some(index);
                    let surface = review.diff.view.surface();
                    let top = self.flow.block_top(diff::VIEW).and_then(|prefix| {
                        let id = review.diff.heading_id(index)?;
                        Some(prefix + surface.row_content_top(id)?)
                    });
                    if let Some(top) = top {
                        offset = top;
                    }
                }
            }
            offset = offset.clamp(0.0, limit);
        }
        offset
    }

    fn read_at(&mut self, review: &mut Review, offset: f64) {
        self.reading = self
            .flow
            .anchor_at(offset)
            .map(|anchor| match anchor.block {
                body::VIEW if self.show_message => {
                    let surface = self.message.view.surface_mut();
                    surface.set_external_offset(anchor.within);
                    Reading::Message(surface.anchor())
                }
                body::VIEW => Reading::Block(FlowAnchor {
                    block: INTRO,
                    within: 0.0,
                    viewport_y: 0.0,
                }),
                diff::VIEW if self.show_patch => {
                    let surface = review.diff.view.surface_mut();
                    surface.set_external_offset(anchor.within);
                    Reading::Patch(surface.anchor())
                }
                _ => Reading::Block(anchor),
            });
    }

    fn prepare_patch(&mut self, review: &mut Review, can_split: bool) {
        if !self.show_patch {
            return;
        }
        let split = can_split && review.patch.split;
        self.split = split;
        let changed_format = review.drawn_split != split;
        let mut jump = self.file_jump;
        if review.diff_dirty || changed_format {
            let reset = std::mem::take(&mut review.reset_diff);
            if changed_format
                && !reset
                && jump.is_none()
                && matches!(self.reading, Some(Reading::Patch(_)))
            {
                jump = review.diff.leading_file();
            }
            let files = review.patch.files.as_deref().expect("declared patch");
            review
                .diff
                .show_stack(files, &review.patch.patches, split, reset || changed_format);
            if matches!(self.reading, Some(Reading::Patch(_))) {
                self.reading = Some(Reading::Patch(review.diff.view.surface().anchor()));
            }
            review.diff_dirty = false;
            review.drawn_split = split;
        }
        if let Some(index) = jump
            && let Some(id) = review.diff.heading_id(index)
        {
            self.reading = Some(Reading::Patch(Anchor::Row { id, offset: 0.0 }));
            if review.diff.patch_ready(index) {
                self.file_jump = None;
            }
        }
    }

    fn read_input(&mut self, ui: &Ui, root: Id, height: f32) -> Option<usize> {
        if !ui.presentation_visible() {
            return None;
        }
        let geometry = ui.geometry();
        let in_reader = |target| {
            target == self.keys
                || std::iter::successors(
                    geometry
                        .get(target)
                        .filter(|node| node.role() != Role::TextField),
                    |node| geometry.node(node.parent()?),
                )
                .any(|node| node.id() == root)
        };
        let focus = ui.focused();
        let changed_focus = focus != self.focus;
        self.focus = focus;
        let mut focus_order = None;
        for event in ui.events() {
            let input = match &event.event {
                Event::Key(key)
                    if key.state == KeyState::Down && key.key == Key::Tab && changed_focus =>
                {
                    focus_order = Some(event.order);
                    continue;
                }
                _ if event.consumed() => continue,
                Event::Scroll(scroll) if event.target == Some(root) => {
                    event.consume();
                    wheel(&mut self.cancelled, *scroll, ui.theme().scroll_line)
                        .map(Navigation::Step)
                }
                Event::Key(key)
                    if key.state == KeyState::Down && event.target.is_some_and(in_reader) =>
                {
                    let input = match key.key {
                        Key::Up => Navigation::Step(-f64::from(diff::LINE_HEIGHT)),
                        Key::Down => Navigation::Step(f64::from(diff::LINE_HEIGHT)),
                        Key::PageUp => Navigation::Step(-0.9 * f64::from(height)),
                        Key::PageDown => Navigation::Step(0.9 * f64::from(height)),
                        Key::Home => Navigation::Start,
                        Key::End => Navigation::End,
                        _ => continue,
                    };
                    event.consume();
                    Some(input)
                }
                _ => continue,
            };
            if let Some(input) = input {
                self.navigation.push((Some(event.order), input));
            }
        }
        focus_order
    }

    // resolve offsets and the sticky header in the same layout pass
    #[allow(clippy::too_many_lines)]
    pub(super) fn layout(&mut self, cx: &mut LogicalLayoutCx<'_>, diff: &mut diff::Diff) {
        #[cfg(feature = "probe")]
        {
            self.patch_extents = cx
                .block_extent(diff::VIEW)
                .map(|declared| (declared, diff.view.surface().content_extent()));
        }
        if self.show_message {
            cx.set_span_extent(body::VIEW, self.message.view.surface().content_extent());
        }
        if self.show_patch {
            cx.set_span_extent(diff::VIEW, diff.view.surface().content_extent());
        }

        let mut before = self.anchor(diff, cx.viewport_height());
        if let Some((block, top)) = self.reveal_focus.take().and_then(|id| cx.local_top(id)) {
            let extent: f64 = BLOCKS.iter().filter_map(|&id| cx.block_extent(id)).sum();
            let limit = (extent - f64::from(cx.viewport_height())).max(0.0);
            let offset = before.map_or(self.flow.offset(), |anchor| flow_offset(cx, anchor));
            let y = block_top(cx, block) + f64::from(top) - offset.clamp(0.0, limit);
            if y < 0.0 || y >= f64::from(cx.viewport_height()) {
                self.file_jump = None;
                let anchor = FlowAnchor {
                    block,
                    within: f64::from(top),
                    viewport_y: 0.0,
                };
                self.reading = Some(Reading::Block(anchor));
                before = Some(anchor);
            }
        }

        let message_edge = self
            .show_message
            .then(|| self.message.view.flow_edge_delta(cx))
            .flatten()
            .map(|delta| (body::VIEW, delta));
        let edge = message_edge.or_else(|| {
            self.show_patch
                .then(|| diff.view.flow_edge_delta(cx))
                .flatten()
                .map(|delta| (diff::VIEW, delta))
        });
        if let Some((block, delta)) = edge
            && let Some(anchor) = before
        {
            let top = block_top(cx, block);
            let extent = cx.block_extent(block).unwrap_or_default();
            let offset = flow_offset(cx, anchor);
            // downward motion can start while the introduction still leads.
            // stop at the boundaries of the text the reader is selecting.
            let start = top.min(offset);
            let end = (top + extent - f64::from(cx.viewport_height())).max(offset);
            let next = (offset + f64::from(delta)).clamp(start, end);
            if (next - offset).abs() > 0.01 {
                self.file_jump = None;
                self.reading = if next < top {
                    Some(Reading::Block(FlowAnchor {
                        within: anchor.within + (next - offset),
                        ..anchor
                    }))
                } else if block == body::VIEW {
                    let surface = self.message.view.surface_mut();
                    surface.set_external_offset(next - top);
                    Some(Reading::Message(surface.anchor()))
                } else {
                    let surface = diff.view.surface_mut();
                    surface.set_external_offset(next - top);
                    Some(Reading::Patch(surface.anchor()))
                };
                before = self.anchor(diff, cx.viewport_height());
                cx.request_frame();
            } else if delta == 0.0 {
                // the first edge sample starts the clock. Its signed zero
                // carries the drag direction so an already clamped edge sleeps.
                let can_scroll = if delta.is_sign_negative() {
                    offset > start
                } else {
                    offset < end
                };
                if can_scroll {
                    cx.request_frame();
                }
            }
        }

        let message_work = cx.work_area(&self.flow, body::VIEW, before).map(|area| {
            let surface = self.message.view.surface_mut();
            let work = surface.work_external(&area, Duration::ZERO);
            cx.set_span_extent(body::VIEW, surface.content_extent());
            work
        });
        let before = self.anchor(diff, cx.viewport_height());
        let patch_work = cx.work_area(&self.flow, diff::VIEW, before).map(|area| {
            let budget = ev_ui::inline_budget(
                Duration::from_millis(1),
                cx.remaining(),
                Duration::from_millis(2),
            );
            let surface = diff.view.surface_mut();
            let work = surface.work_external(&area, budget);
            cx.set_span_extent(diff::VIEW, surface.content_extent());
            work
        });

        let after = self.anchor(diff, cx.viewport_height());
        cx.resolve(&mut self.flow, after);
        if let Some((len, declared)) = &self.inspector_rows
            && self.inspector_window(*len, self.flow.offset(), cx.viewport_height()) != *declared
        {
            cx.request_frame();
        }
        if let Some(work) = message_work {
            self.message.view.place_in_flow(cx, work);
        }
        if let Some(work) = patch_work {
            diff.view.place_in_flow(cx, work);
        }
    }

    fn anchor(&self, diff: &diff::Diff, height: f32) -> Option<FlowAnchor> {
        match self.reading? {
            Reading::Block(anchor) => Some(anchor),
            Reading::Message(anchor) => {
                let surface = self.message.view.surface();
                row_anchor(body::VIEW, anchor, |id| surface.row_content_top(id))
            }
            Reading::Patch(anchor) | Reading::ConvertedPatch(anchor) => {
                let surface = diff.view.surface();
                let mut resolved =
                    row_anchor(diff::VIEW, anchor, |id| surface.row_content_top(id))?;
                if matches!(self.reading, Some(Reading::ConvertedPatch(_))) {
                    resolved.viewport_y = diff::sticky_inset(height);
                }
                Some(resolved)
            }
        }
    }

    pub(super) fn paint(&mut self, cx: &mut PaintCx, diff: &mut diff::Diff) {
        let clip = self.root.and_then(|id| cx.clip(id)).unwrap_or_default();
        let sticky = self
            .show_patch
            .then(|| self.sticky.place(diff, cx.scale(), self.split, clip.y))
            .flatten();
        let code_clip = if let Some((rect, viewport)) = sticky {
            let top = rect.y + rect.h;
            clip.intersect(Rect::new(
                viewport.x,
                top,
                viewport.w,
                (viewport.y + viewport.h - top).max(0.0),
            ))
        } else {
            clip
        };
        self.message.view.paint_in_flow(cx, clip);
        diff.view.paint_in_flow(cx, code_clip);
        if let Some((rect, viewport)) = sticky {
            self.sticky.paint(cx, rect, viewport);
        }
    }
}

fn declare_diff(ui: &mut Ui, diff: &mut diff::Diff, clipboard: &mut FeedClipboard) {
    let response = diff.view.declare_in_flow(ui);
    if let Some((order, text)) = response.selection_copy {
        clipboard.offer(order, FeedCopy::Text(text));
    }
}

fn block_top(cx: &LogicalLayoutCx<'_>, block: Id) -> f64 {
    BLOCKS
        .iter()
        .take_while(|&&id| id != block)
        .filter_map(|&id| cx.block_extent(id))
        .sum()
}

fn flow_offset(cx: &LogicalLayoutCx<'_>, anchor: FlowAnchor) -> f64 {
    block_top(cx, anchor.block) + anchor.within - f64::from(anchor.viewport_y)
}

fn row_anchor(
    block: Id,
    anchor: Anchor,
    top: impl FnOnce(u64) -> Option<f64>,
) -> Option<FlowAnchor> {
    let Anchor::Row { id, offset } = anchor else {
        return None;
    };
    Some(FlowAnchor {
        block,
        within: top(id)? - f64::from(offset),
        viewport_y: 0.0,
    })
}

fn wheel(cancelled: &mut bool, scroll: Scroll, line: f32) -> Option<f64> {
    match scroll.phase {
        ScrollPhase::MayBegin => return None,
        ScrollPhase::Began | ScrollPhase::None => *cancelled = false,
        ScrollPhase::Cancelled => {
            *cancelled = true;
            return None;
        }
        ScrollPhase::MomentumBegan | ScrollPhase::Momentum | ScrollPhase::MomentumEnded
            if *cancelled =>
        {
            return None;
        }
        _ => {}
    }
    let unit = if scroll.unit == ScrollUnit::Lines {
        line
    } else {
        1.0
    };
    let delta = -scroll.delta.1 * unit;
    delta.is_finite().then_some(f64::from(delta))
}
