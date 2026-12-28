//! Spreadsheet-style, read-only view of the current editor revision.

mod model;

use std::ops::Range;
use std::sync::Arc;

use ev_draw::{color::Paint, geom::Rect};
use ev_edit::doc::Document;
use ev_host::{SemanticNode, SemanticRole, Semantics, Waker};
use ev_ui::{Align, Edges, Id, PaintCx, Sizing, Style, Ui};

use crate::chrome::controls::{self, Button, Kind};
use crate::chrome::page_shell::typed;
use crate::md_preview::adopt::FileRevision;
use crate::theme::{Styles, Type, role};

pub(crate) use model::Format;
use model::{MAX_BYTES, Table};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub(crate) revision: FileRevision,
    pub(crate) epoch: u64,
}

pub struct Answer {
    pub(crate) ticket: Ticket,
    table: Table,
}

impl Ticket {
    /// The caller owns the single outstanding slot; the ticket is returned
    /// even if preparation fails so the slot cannot remain pinned.
    pub(crate) fn dispatch(
        self,
        hub: &ev_live::Hub,
        (inbox, wake): (&Arc<crate::wiring::Inbox>, &Waker),
        doc: &Document,
        format: Format,
    ) {
        let suffix = doc.final_eol();
        let source =
            (doc.buffer().len() + suffix.len() <= MAX_BYTES).then(|| doc.buffer().snapshot());
        let (inbox, wake) = (Arc::clone(inbox), wake.clone());
        hub.compute(
            move || {
                std::panic::catch_unwind(|| {
                    if let Some(source) = source {
                        let mut text = source.slice(0..source.len());
                        if !suffix.is_empty() {
                            text.to_mut().push_str(suffix);
                        }
                        Table::parse(&text, format)
                    } else {
                        Table::unavailable("Preview is limited to 2.5 MiB.")
                    }
                })
                .unwrap_or_else(|_| Table::unavailable("Could not prepare table preview."))
            },
            move |table| {
                inbox.push(
                    crate::wiring::Mail::TablePreview(Box::new(Answer {
                        ticket: self,
                        table,
                    })),
                    &wake,
                );
            },
        );
    }
}

#[derive(Default)]
pub(crate) struct View {
    answer: Option<Answer>,
    left: usize,
    reset_scroll: bool,
    declared: Option<Mounted>,
    cells: Option<(Viewport, Arc<Semantics>)>,
}

impl View {
    pub(crate) fn current(&self, ticket: Ticket) -> bool {
        self.answer
            .as_ref()
            .is_some_and(|answer| answer.ticket == ticket)
    }

    pub(crate) fn adopt(&mut self, answer: Answer) {
        self.answer = Some(answer);
        self.left = 0;
        self.reset_scroll = true;
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        width: f32,
        format: Format,
        ticket: Ticket,
    ) {
        self.declared = None;
        let table = self
            .answer
            .as_ref()
            .filter(|answer| answer.ticket == ticket)
            .map(|answer| &answer.table);
        let columns = table.map_or(0, |table| table.columns);
        let (cell_width, fit) = columns_that_fit(width, columns);
        self.left = self.left.min(columns.saturating_sub(fit));
        let right = self.left + fit;
        toolbar(ui, styles, format, columns, &mut self.left, fit);
        let Some(table) = table else {
            notice(ui, styles, "Preparing table preview…");
            return;
        };
        if let Some(message) = table.notice {
            notice(ui, styles, message);
        }
        if table.rows() == 0 {
            if table.notice.is_none() {
                notice(ui, styles, "No rows to preview.");
            }
            return;
        }
        // Clicks update the column page for the next frame. Both the body
        // and the headers declare from this frame's same page.
        let left = right - fit;
        let columns = left..right;
        header(ui, styles, cell_width, columns.clone());
        let scroll = Id::new("sheet-scroll");
        if std::mem::take(&mut self.reset_scroll) {
            ui.set_scroll_offset(scroll, 0.0);
        }
        let bounds = ui.rect(scroll);
        let height = bounds.map_or(ui.input().size.h, |rect| rect.h);
        let offset = ui.scroll_offset_of(scroll);
        let rows = viewport_rows(offset, height, table.rows());
        ui.scroll(scroll, &Style::column().grow(), |ui| {
            skip_rows(ui, rows.start);
            for index in rows.clone() {
                row(ui, styles, table, index, cell_width, columns.clone());
            }
            skip_rows(ui, table.rows() - rows.end);
        });
        self.declared = Some(Mounted {
            ticket,
            scroll: ui.scoped(scroll),
            rows,
            columns,
        });
    }

    /// Layout may grow the viewport or clamp the scroll offset after build.
    /// Request another declaration only if a currently visible row was skipped.
    pub(crate) fn correct_viewport(&self, cx: &mut PaintCx) {
        let Some(mounted) = &self.declared else {
            return;
        };
        let Some(answer) = self
            .answer
            .as_ref()
            .filter(|answer| answer.ticket == mounted.ticket)
        else {
            return;
        };
        let Some(bounds) = cx.visible_rect(mounted.scroll) else {
            return;
        };
        let rows = &mounted.rows;
        if rows.is_empty()
            || (rows.start > 0
                && cx
                    .rect(mounted.row(rows.start))
                    .is_some_and(|rect| rect.y > bounds.y))
            || (rows.end < answer.table.rows()
                && cx
                    .rect(mounted.row(rows.end - 1))
                    .is_some_and(|rect| rect.max().y < bounds.max().y))
        {
            cx.request_frame();
        }
    }

    pub(crate) fn semantics(&mut self, cx: &PaintCx) -> Option<&Arc<Semantics>> {
        let mounted = self.declared.take()?;
        let answer = self
            .answer
            .as_ref()
            .filter(|answer| answer.ticket == mounted.ticket)?;
        // All cells have a fixed size. The first mounted cell locates the
        // grid after scroll clamping and pixel rounding, even in overscan.
        let viewport = Viewport {
            bounds: cx.visible_rect(mounted.scroll)?,
            first: cx.rect(mounted.cell(mounted.rows.start, mounted.columns.start))?,
            mounted,
        };
        if self
            .cells
            .as_ref()
            .is_none_or(|(last, _)| *last != viewport)
        {
            let cells = viewport.mounted.snapshot(cx, &answer.table);
            self.cells = Some((viewport, Arc::new(cells)));
        }
        self.cells.as_ref().map(|(_, cells)| cells)
    }
}

#[derive(PartialEq)]
struct Viewport {
    bounds: Rect,
    first: Rect,
    mounted: Mounted,
}

#[derive(PartialEq)]
struct Mounted {
    ticket: Ticket,
    scroll: Id,
    rows: Range<usize>,
    columns: Range<usize>,
}

impl Mounted {
    fn row(&self, row: usize) -> Id {
        Id::within(self.scroll, Id::new("sheet-row").with(row as u64))
    }

    fn cell(&self, row: usize, column: usize) -> Id {
        Id::within(self.row(row), Id::new("sheet-cell").with(column as u64))
    }

    fn snapshot(&self, cx: &PaintCx, table: &Table) -> Semantics {
        let mut snapshot = Semantics::default();
        let file = self.ticket.revision;
        // Bit 47 is outside Home's local keys. Reserve 14 bits for the
        // row and eight for the column (10,000 by 256 at most).
        let grid = (file.generation << 48) | (1 << 47) | ((file.editor & 0x01ff_ffff) << 22);
        for row in self.rows.clone() {
            for column in self.columns.clone() {
                let Some(rect) = cx.visible_rect(self.cell(row, column)) else {
                    continue;
                };
                let Some(value) = table.value(row, column) else {
                    continue;
                };
                let (letters, start) = column_letters(column);
                let name = std::str::from_utf8(&letters[start..]).expect("ASCII column name");
                snapshot.nodes.push(SemanticNode {
                    key: grid | ((row as u64) << 8) | column as u64,
                    role: SemanticRole::StaticText,
                    parent: None,
                    label: format!("Row {}, column {name}", row + 1),
                    value: value.to_owned(),
                    rect: ev_host::Rect {
                        x: rect.x,
                        y: rect.y,
                        width: rect.w,
                        height: rect.h,
                    },
                    actions: Vec::new(),
                    focused: false,
                    enabled: true,
                });
            }
        }
        snapshot
    }
}

const NUMBER_WIDTH: f32 = 52.0;
const CELL_WIDTH: f32 = 136.0;
const ROW_HEIGHT: f32 = 24.0;
const OVERSCAN: usize = 3;

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn columns_that_fit(width: f32, columns: usize) -> (f32, usize) {
    let available = (width - NUMBER_WIDTH).max(1.0);
    let cell_width = available.min(CELL_WIDTH);
    let capacity = (available / cell_width) as usize;
    (cell_width, capacity.min(columns))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn viewport_rows(offset: f32, height: f32, rows: usize) -> Range<usize> {
    let start = (offset / ROW_HEIGHT) as usize;
    let end = ((offset + height) / ROW_HEIGHT).ceil() as usize;
    start.saturating_sub(OVERSCAN).min(rows)..end.saturating_add(OVERSCAN).min(rows)
}

#[allow(clippy::cast_precision_loss)] // preview has at most 10,000 rows
fn skip_rows(ui: &mut Ui, count: usize) {
    if count > 0 {
        ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(count as f32 * ROW_HEIGHT));
    }
}

fn toolbar(
    ui: &mut Ui,
    styles: &Styles,
    format: Format,
    columns: usize,
    left: &mut usize,
    fit: usize,
) {
    let style = Style::row()
        .padding(Edges::xy(8.0, 4.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("sheet-title"), &style, |ui| {
        ui.label(
            Id::new("sheet-format"),
            format.label(),
            &typed(styles, Type::UI, role::TEXT),
            false,
        );
        if fit < columns {
            let button = |ui: &mut Ui, id, label, enabled| {
                controls::button(
                    ui,
                    styles,
                    None,
                    Id::new(id),
                    Button {
                        enabled,
                        truncate: true,
                        ..Button::new(Kind::Secondary, label)
                    },
                )
            };
            let previous = button(ui, "sheet-prev", "Earlier columns", *left != 0);
            let next = button(ui, "sheet-next", "Later columns", *left + fit < columns);
            let next_left = if previous {
                left.saturating_sub(fit)
            } else if next {
                (*left + fit).min(columns - fit)
            } else {
                *left
            };
            if *left != next_left {
                *left = next_left;
                ui.request_frame();
            }
        }
    });
}

fn notice(ui: &mut Ui, styles: &Styles, message: &str) {
    ui.label_truncated(
        Id::new("sheet-notice"),
        message,
        &typed(styles, Type::UI, role::TEXT_2),
    );
}

fn header(ui: &mut Ui, styles: &Styles, width: f32, columns: Range<usize>) {
    let style = Style::row().clip().fill(Paint::indexed(role::BG_SIDE));
    ui.container(Id::new("sheet-columns"), &style, |ui| {
        cell(ui, styles, Id::new("sheet-corner"), "", NUMBER_WIDTH, true);
        for column in columns {
            let (letters, start) = column_letters(column);
            cell(
                ui,
                styles,
                Id::new("sheet-column").with(column as u64),
                std::str::from_utf8(&letters[start..]).expect("ASCII column name"),
                width,
                true,
            );
        }
    });
}

fn column_letters(mut column: usize) -> ([u8; 3], usize) {
    let mut letters = [0; 3];
    let mut start = letters.len();
    loop {
        start -= 1;
        letters[start] = b'A' + u8::try_from(column % 26).expect("ASCII letter");
        if column < 26 {
            return (letters, start);
        }
        column = column / 26 - 1;
    }
}

fn row(
    ui: &mut Ui,
    styles: &Styles,
    table: &Table,
    index: usize,
    width: f32,
    columns: Range<usize>,
) {
    ui.container(
        Id::new("sheet-row").with(index as u64),
        &Style::row().clip(),
        |ui| {
            // The row number lives on the stack; the label copies it into EV UI.
            let mut number = [0; 5];
            let start = row_number(index + 1, &mut number);
            cell(
                ui,
                styles,
                Id::new("sheet-row-number"),
                std::str::from_utf8(&number[start..]).expect("ASCII row number"),
                NUMBER_WIDTH,
                true,
            );
            for column in columns {
                cell(
                    ui,
                    styles,
                    Id::new("sheet-cell").with(column as u64),
                    table.get(index, column),
                    width,
                    false,
                );
            }
        },
    );
}

fn row_number(mut value: usize, digits: &mut [u8; 5]) -> usize {
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + u8::try_from(value % 10).expect("ASCII digit");
        value /= 10;
        if value == 0 {
            return start;
        }
    }
}

fn cell(ui: &mut Ui, styles: &Styles, id: Id, text: &str, width: f32, heading: bool) {
    let style = Style::row()
        .size(Sizing::Fixed(width), Sizing::Fixed(ROW_HEIGHT))
        .padding(Edges::xy(7.0, 0.0))
        .align(Align::Start, Align::Center)
        .border(0.5, Paint::indexed(role::LINE))
        .clip();
    let ink = if heading { role::TEXT_2 } else { role::TEXT };
    let style = if heading {
        style.fill(Paint::indexed(role::BG_SIDE))
    } else {
        style
    };
    ui.container(id, &style, |ui| {
        if !text.is_empty() {
            ui.label_truncated(Id::new("sheet-text"), text, &typed(styles, Type::MONO, ink));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_builds_only_the_viewport_and_three_extra_rows_per_edge() {
        assert_eq!(viewport_rows(0.0, 240.0, 10_000), 0..13);
        assert_eq!(viewport_rows(4_800.0, 240.0, 10_000), 197..213);
        assert_eq!(viewport_rows(239_760.0, 240.0, 10_000), 9_987..10_000);
        assert_eq!(columns_that_fit(604.0, 200), (136.0, 4));
        assert_eq!(columns_that_fit(93.0, 200), (41.0, 1));
        assert_eq!(columns_that_fit(800.0, 2), (136.0, 2));
    }

    #[test]
    fn headers_name_columns_across_z_and_big_row_numbers() {
        for (index, expected) in [(0, "A"), (25, "Z"), (26, "AA"), (255, "IV")] {
            let (name, start) = column_letters(index);
            assert_eq!(&name[start..], expected.as_bytes());
        }
        let mut digits = [0; 5];
        let start = row_number(10_000, &mut digits);
        assert_eq!(&digits[start..], b"10000");
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ev_draw::{
        arena::{Arena, HeapBlocks},
        atlas::Atlas,
        render::NullRenderer,
        text::FixedShaper,
    };
    use ev_host::{Event, Host, Script, Scroll, ScrollUnit, WindowOptions};
    use ev_ui::{App, Driver, NullPresenter, Theme};

    struct Sheet {
        view: View,
        ticket: Ticket,
        styles: Styles,
        format: Format,
        command: bool,
        set_offset: Option<f32>,
        bounds: Option<Rect>,
        mounted: Range<usize>,
        visible: Vec<usize>,
    }

    impl App for Sheet {
        fn build(&mut self, ui: &mut Ui) {
            if let Some(offset) = self.set_offset.take() {
                ui.set_scroll_offset(Id::new("sheet-scroll"), offset);
            }
            self.view.show(
                ui,
                &self.styles,
                ui.input().size.w,
                self.format,
                self.ticket,
            );
        }

        fn paint(&mut self, cx: &mut PaintCx) {
            self.bounds = None;
            self.mounted = 0..0;
            self.visible.clear();
            if let Some(mounted) = &self.view.declared {
                self.bounds = cx.visible_rect(mounted.scroll);
                self.mounted = mounted.rows.clone();
                self.visible.extend(mounted.rows.clone().filter(|row| {
                    cx.visible_rect(mounted.cell(*row, mounted.columns.start))
                        .is_some()
                }));
            }
            self.view.correct_viewport(cx);
            if self.command {
                let expected = self
                    .view
                    .declared
                    .as_ref()
                    .map_or(0, |m| self.visible.len() * m.columns.len());
                assert_eq!(
                    self.view.semantics(cx).map_or(0, |cells| cells.nodes.len()),
                    expected
                );
            }
        }
    }

    type Bench = Script<Driver<Sheet, NullPresenter>>;

    fn sheet(rows: usize, columns: usize, format: Format, command: bool) -> Bench {
        let ticket = Ticket {
            revision: FileRevision {
                editor: 1,
                generation: 1,
                number: 1,
            },
            epoch: 1,
        };
        let separator = match format {
            Format::Csv => ",",
            Format::Tsv => "\t",
        };
        let mut source = String::new();
        for row in 0..rows {
            for column in 0..columns {
                if column != 0 {
                    source.push_str(separator);
                }
                use std::fmt::Write;
                write!(source, "r{row}c{column}").unwrap();
            }
            source.push('\n');
        }
        let mut view = View::default();
        view.adopt(Answer {
            ticket,
            table: Table::parse(&source, format),
        });
        let shaper = Arc::new(FixedShaper);
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
        let theme = Theme::dark(&*shaper);
        let styles = Styles::new(&*shaper);
        Script::new(Driver::new(
            Sheet {
                view,
                ticket,
                styles,
                format,
                command,
                set_offset: None,
                bounds: None,
                mounted: 0..0,
                visible: Vec::new(),
            },
            NullPresenter(renderer),
            shaper,
            atlas,
            arena,
            WindowOptions {
                size: (400.0, 300.0),
                ..WindowOptions::default()
            },
            theme,
        ))
    }

    /// Drain only frames that the toolkit/app actually requested, never force
    /// a frame after a resize. The bound catches an accidental idle loop.
    fn settle(script: &mut Bench) -> usize {
        let window = script.windows()[0];
        for frames in 0..8 {
            if !script.frame(window) {
                return frames;
            }
        }
        panic!("table preview never settled");
    }

    fn visible(script: &Bench, expected: Range<usize>, height: f32) {
        let app = script.handler().app();
        assert_eq!(app.bounds.unwrap().h, height);
        assert_eq!(app.visible, expected.collect::<Vec<_>>());
    }

    #[test]
    fn resize_recovers_skipped_rows_at_both_edges_then_idles() {
        for command in [false, true] {
            for bottom in [false, true] {
                let mut script = sheet(100, 2, Format::Csv, command);
                let window = script.windows()[0];
                settle(&mut script);
                let small = 300.0 + 240.0 - script.handler().app().bounds.unwrap().h;
                assert!(script.resize(window, (400.0, small), 1.0));
                settle(&mut script);
                if bottom {
                    script.handler_mut().app_mut().set_offset = Some(2160.0);
                    script.host_mut().window(window).unwrap().request_frame();
                    settle(&mut script);
                }
                visible(&script, if bottom { 90..100 } else { 0..10 }, 240.0);
                assert!(script.resize(window, (400.0, small + 240.0), 1.0));
                assert_eq!(settle(&mut script), 1, "bottom={bottom} command={command}");
                visible(&script, if bottom { 80..100 } else { 0..20 }, 480.0);
                assert!(script.handler().app().mounted.len() <= 20 + 2 * OVERSCAN + 1);

                assert!(script.resize(window, (400.0, small), 1.0));
                assert_eq!(settle(&mut script), 0);
                visible(&script, if bottom { 80..90 } else { 0..10 }, 240.0);
                // Shrinking needs no new frame; the last larger mount is bounded.
                assert!(script.handler().app().mounted.len() <= 20 + 2 * OVERSCAN + 1);
            }
        }
    }

    #[test]
    fn short_empty_paged_and_scrolled_tables_do_not_request_corrections() {
        for command in [false, true] {
            for rows in [0, 3] {
                let mut script = sheet(rows, 2, Format::Tsv, command);
                let window = script.windows()[0];
                settle(&mut script);
                assert!(script.resize(window, (400.0, 540.0), 1.0));
                assert_eq!(settle(&mut script), 0);
                assert_eq!(
                    script.handler().app().visible,
                    (0..rows).collect::<Vec<_>>()
                );
            }
            let mut script = sheet(100, 8, Format::Tsv, command);
            let window = script.windows()[0];
            settle(&mut script);
            let small = 300.0 + 240.0 - script.handler().app().bounds.unwrap().h;
            assert!(script.resize(window, (400.0, small), 1.0));
            settle(&mut script);
            visible(&script, 0..10, 240.0);

            // Change the column page, as the toolbar does, then ordinary
            // wheel input. Neither changes the required viewport height.
            script.handler_mut().app_mut().view.left = 4;
            script.host_mut().window(window).unwrap().request_frame();
            assert_eq!(settle(&mut script), 1);
            visible(&script, 0..10, 240.0);
            assert_eq!(script.handler().app().view.left, 4);
            script.send(
                window,
                Event::Scroll(
                    Scroll::new((0.0, -48.0), ScrollUnit::Pixels).with_position((100.0, 100.0)),
                ),
            );
            assert_eq!(settle(&mut script), 1);
            visible(&script, 2..12, 240.0);
        }
    }

    #[test]
    fn collapsed_and_fractional_viewports_settle_without_repeated_requests() {
        for command in [false, true] {
            let mut script = sheet(100, 2, Format::Csv, command);
            let window = script.windows()[0];
            settle(&mut script);
            assert!(script.resize(window, (400.0, 30.0), 1.0));
            assert_eq!(settle(&mut script), 0);
            assert!(script.handler().app().bounds.is_none());
            assert!(script.resize(window, (400.0, 290.0), 1.0));
            assert_eq!(settle(&mut script), 1);
            visible(&script, 0..10, 240.0);
            assert!(script.resize(window, (400.0, 290.5), 1.5));
            assert_eq!(settle(&mut script), 0);
            let app = script.handler().app();
            assert_eq!(app.visible.first(), Some(&0));
            assert_eq!(app.visible.last(), Some(&10));
        }
    }
}
