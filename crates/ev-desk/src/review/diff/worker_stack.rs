//! Perf-only review stack construction and adoption on a worker.

use std::{collections::BTreeMap, sync::Arc};

use ev_protocol::git_review::File;
use ev_ui::{
    Context,
    surface::{Anchor, Change, RowList, Surface},
};

use super::{Content, Diff, Draw, Pair, PatchRow, PreparedPatch, Rows};
use crate::review::StackPatches;

// Source identity is independent of the draw ID and of the destination format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Before,
    After,
}

impl Content<'_> {
    fn source_lines(&self) -> [Option<(Side, u64)>; 2] {
        let (before, after) = match self {
            Self::Unified(before, after, _) => (*before, *after),
            Self::Split(before, after) => (
                before.as_ref().map(|line| line.number),
                after.as_ref().map(|line| line.number),
            ),
            _ => (None, None),
        };
        [
            before.map(|n| (Side::Before, n)),
            after.map(|n| (Side::After, n)),
        ]
    }
}

/// A stack built off the UI thread for the adoption benchmark.
pub(in crate::review) struct BuiltStack {
    source: BTreeMap<(usize, Side, u64), u64>,
    surface: Surface<Rows, Draw>,
    rows: Rows,
    serial: u64,
}

impl PreparedPatch {
    pub(in crate::review) fn fixture_bytes(&self) -> usize {
        size_of::<Self>()
            + self.unified.text.capacity()
            + self.unified.rows.capacity() * size_of::<PatchRow>()
            + self.split.capacity() * size_of::<Pair>()
    }
}

impl Diff {
    pub(in crate::review) fn build_stack(
        cx: &Context,
        files: &[File],
        patches: &StackPatches,
        split: bool,
        width: f32,
        serial: u64,
    ) -> BuiltStack {
        let mut builder = Self::new(cx);
        // The fixture reserves a disjoint range so adoption cannot carry old chunks.
        builder.serial = serial;
        let rows = builder.stack_rows(files, patches, split);
        let mut surface = Surface::new(Arc::new(Draw(Arc::clone(&cx.shapes))), &cx.pool);
        surface.fill(rows.clone(), [], width);
        let mut source = BTreeMap::new();
        for (file, row) in (0..rows.len()).filter_map(|at| rows.file_at(at).zip(rows.get(at))) {
            for (side, line) in row.content().source_lines().into_iter().flatten() {
                source.entry((file, side, line)).or_insert(row.id);
            }
        }
        BuiltStack {
            source,
            surface,
            rows,
            serial: builder.serial,
        }
    }

    pub(in crate::review) fn adopt_stack(&mut self, mut built: BuiltStack) -> BuiltStack {
        let surface = self.view.surface_mut();
        let destination = match surface.anchor() {
            Anchor::Row { id, .. } => surface
                .row_index(id)
                .and_then(|at| self.rows.file_at(at).zip(self.rows.get(at)))
                .and_then(|(file, row)| {
                    row.content()
                        .source_lines()
                        .into_iter()
                        .flatten()
                        .find_map(|(side, line)| built.source.get(&(file, side, line)).copied())
                        .or_else(|| built.rows.files.get(file).map(|file| file.heading))
                }),
            Anchor::Tail => None,
        };
        surface.adopt(
            &mut built.surface,
            &[Change {
                old: 0..self.rows.len(),
                new: 0..built.rows.len(),
            }],
        );
        if let Some(top) = destination.and_then(|id| surface.row_content_top(id)) {
            // the format changes wrapping, so restore the source at row top
            surface.set_external_offset(top);
        }
        std::mem::swap(&mut self.rows, &mut built.rows);
        std::mem::swap(&mut self.serial, &mut built.serial);
        built
    }

    pub(in crate::review) fn show_stack(
        &mut self,
        files: &[File],
        patches: &StackPatches,
        split: bool,
        reset: bool,
    ) {
        self.show_stack_observed(files, patches, split, reset, None, || {});
    }
}
