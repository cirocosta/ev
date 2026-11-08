//! Presentation-only replica, viewport and selection. No parser, PTY or transport.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}
impl Size {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(2, 500);
        Self {
            cols,
            rows: rows.clamp(1, 200).min(50_000 / cols),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
    Rgb(u32),
    Indexed(u8),
    #[default]
    Foreground,
    Background,
    Cursor,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    HollowBlock,
    Underline,
    Beam,
    Hidden,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[allow(clippy::struct_excessive_bools)] // independent cell attributes
pub struct StyleKey {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Run {
    pub x: usize,
    pub width: usize,
    pub text: String,
    pub style: StyleKey,
}
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub runs: Vec<Run>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub line: usize,
    pub column: usize,
    pub shape: CursorShape,
}
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    pub display_offset: usize,
    pub cursor_color: Option<Color>,
    pub background: Option<Color>,
}

/// Adapter DTOs carry symbolically colored runs so palette edits need no history resend.
#[derive(Clone, Debug)]
pub struct RemoteRun {
    pub x: usize,
    pub width: usize,
    pub text: String,
    pub glyphs: Vec<(usize, usize)>,
    pub fg: u32,
    pub bg: u32,
    pub flags: u8,
}
#[derive(Clone, Debug)]
pub struct RemoteRow {
    pub id: u64,
    pub version: u64,
    pub width: usize,
    pub copy_width: usize,
    pub continues: bool,
    pub spacer: bool,
    pub runs: Vec<RemoteRun>,
}
#[derive(Clone, Debug)]
pub struct Update {
    pub epoch: u64,
    pub revision: u64,
    pub base: u64,
    pub size: Size,
    pub history_drop: usize,
    pub history_add: Vec<u64>,
    pub live: Vec<u64>,
    pub rows: Vec<RemoteRow>,
    pub cursor: Option<Cursor>,
    pub colors: Vec<u32>,
    pub reverse: bool,
}
#[derive(Default)]
struct Model {
    epoch: u64,
    revision: u64,
    history: VecDeque<u64>,
    history_index: HashMap<u64, u64>,
    history_start: u64,
    live: Vec<u64>,
    rows: HashMap<u64, Arc<RemoteRow>>,
    cursor: Option<Cursor>,
    colors: Vec<u32>,
    reverse: bool,
    top: Option<u64>,
    selection: Option<((u64, usize), (u64, usize))>,
}
impl Model {
    fn index(&self, id: u64) -> Option<usize> {
        self.history_index
            .get(&id)
            .and_then(|index| usize::try_from(index - self.history_start).ok())
            .or_else(|| {
                self.live
                    .iter()
                    .position(|row| *row == id)
                    .map(|index| self.history.len() + index)
            })
    }
    fn viewport(&self) -> usize {
        self.top
            .and_then(|id| self.index(id))
            .unwrap_or(self.history.len())
    }
}
pub struct Screen {
    size: Size,
    model: RefCell<Model>,
}
impl Screen {
    pub fn new(size: Size) -> Self {
        Self {
            size,
            model: RefCell::default(),
        }
    }
    pub fn size(&self) -> Size {
        self.size
    }
    /// Validate a complete candidate before mutation. Missing bases request resync.
    pub fn apply(&mut self, update: Update) -> bool {
        let mut model = self.model.borrow_mut();
        if update.rows.iter().any(|row| !valid_row(row))
            || update.size != Size::new(update.size.cols, update.size.rows)
            || update.revision <= update.base
            || (update.base != 0 && (model.revision != update.base || model.epoch != update.epoch))
            || update.live.len() != update.size.rows
            || update.rows.len() > 5200
            || update.history_drop > model.history.len()
            || (!update.colors.is_empty() && update.colors.len() != 259)
        {
            return false;
        }
        let reset = update.base == 0;
        let drop = if reset {
            model.history.len()
        } else {
            update.history_drop
        };
        if model.history.len() - drop + update.history_add.len() > 5000 {
            return false;
        }
        let evicted: HashSet<_> = model.history.iter().take(drop).copied().collect();
        let additions: HashSet<_> = update.history_add.iter().copied().collect();
        let live: HashSet<_> = update.live.iter().copied().collect();
        let kept =
            |id: &u64| !reset && model.history_index.contains_key(id) && !evicted.contains(id);
        if additions.len() != update.history_add.len()
            || live.len() != update.live.len()
            || additions.contains(&0)
            || live.contains(&0)
            || additions.iter().any(|id| kept(id) || live.contains(id))
            || live.iter().any(kept)
        {
            return false;
        }
        let changed: HashSet<_> = update.rows.iter().map(|r| r.id).collect();
        if changed.len() != update.rows.len()
            || changed
                .iter()
                .any(|id| !kept(id) && !live.contains(id) && !additions.contains(id))
            || additions
                .iter()
                .chain(&live)
                .any(|id| !changed.contains(id) && (reset || !model.rows.contains_key(id)))
        {
            return false;
        }
        if reset && update.colors.is_empty() {
            return false;
        }
        if reset || model.epoch != update.epoch {
            model.top = None;
            model.selection = None;
            model.rows.clear();
        }
        for _ in 0..drop {
            if let Some(id) = model.history.pop_front() {
                model.history_index.remove(&id);
                model.history_start += 1;
                if !live.contains(&id) && !additions.contains(&id) {
                    model.rows.remove(&id);
                }
            }
        }
        let old_live = std::mem::replace(&mut model.live, update.live);
        for id in old_live {
            if !model.history_index.contains_key(&id)
                && !live.contains(&id)
                && !additions.contains(&id)
            {
                model.rows.remove(&id);
            }
        }
        for id in update.history_add {
            let index =
                model.history_start + u64::try_from(model.history.len()).unwrap_or(u64::MAX);
            model.history.push_back(id);
            model.history_index.insert(id, index);
        }
        for row in update.rows {
            model.rows.insert(row.id, Arc::new(row));
        }
        model.epoch = update.epoch;
        model.revision = update.revision;
        model.cursor = update.cursor;
        model.reverse = update.reverse;
        if !update.colors.is_empty() {
            model.colors = update.colors;
        }
        if model.top.is_some_and(|id| !model.rows.contains_key(&id)) {
            model.top = model.history.front().copied();
        }
        if model
            .selection
            .is_some_and(|(a, b)| !model.rows.contains_key(&a.0) || !model.rows.contains_key(&b.0))
        {
            model.selection = None;
        }
        self.size = update.size;
        true
    }
    pub fn scroll(&self, lines: i32) {
        let mut model = self.model.borrow_mut();
        let current = model.viewport();
        let next = current
            .saturating_add_signed(-(lines as isize))
            .min(model.history.len());
        model.top = if next == model.history.len() {
            None
        } else {
            model.history.get(next).copied()
        };
    }
    pub fn scroll_to_bottom(&self) {
        self.model.borrow_mut().top = None;
    }
    pub fn display_offset(&self) -> usize {
        let model = self.model.borrow();
        model.history.len() - model.viewport()
    }
    pub fn clear_selection(&self) {
        self.model.borrow_mut().selection = None;
    }
    fn point(model: &Model, line: usize, column: usize) -> Option<(u64, usize)> {
        let start = model.viewport();
        model
            .history
            .iter()
            .chain(&model.live)
            .nth(start + line)
            .map(|id| (*id, column))
    }
    pub fn begin_selection(&self, line: usize, column: usize) {
        let mut model = self.model.borrow_mut();
        model.selection = Self::point(&model, line, column).map(|p| (p, p));
    }
    pub fn extend_selection(&self, line: usize, column: usize) {
        let mut model = self.model.borrow_mut();
        if let Some(point) = Self::point(&model, line, column)
            && let Some(selection) = &mut model.selection
        {
            selection.1 = point;
        }
    }
    pub fn selection_text(&self) -> Option<String> {
        let model = self.model.borrow();
        let (a, b) = model.selection?;
        let ids: Vec<_> = model.history.iter().chain(&model.live).copied().collect();
        let a = (ids.iter().position(|id| *id == a.0)?, a.1);
        let b = (ids.iter().position(|id| *id == b.0)?, b.1);
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let mut text = String::new();
        for (index, id) in ids.iter().enumerate().take(b.0 + 1).skip(a.0) {
            let row = model.rows.get(id)?;
            let begin = if index == a.0 { a.1 } else { 0 };
            let end = (if index == b.0 { b.1 + 1 } else { row.width })
                .min(row.width.saturating_sub(usize::from(row.spacer)));
            // stored runs distinguish explicit spaces from implicit row padding.
            let end = if row.continues {
                end
            } else {
                end.min(row.copy_width)
            };
            let mut part = String::new();
            let mut at = begin;
            for run in &row.runs {
                for (column, width, glyph) in glyphs(run) {
                    if column < end && column + width > begin {
                        let start = column.max(begin);
                        part.extend(std::iter::repeat_n(' ', start.saturating_sub(at)));
                        part.push_str(glyph);
                        at = (column + width).min(end);
                    }
                }
            }
            part.extend(std::iter::repeat_n(' ', end.saturating_sub(at)));
            text.push_str(&part);
            if index < b.0 && !row.continues {
                text.push('\n');
            }
        }
        (!text.is_empty()).then_some(text)
    }
    pub fn snapshot(&self) -> Snapshot {
        let model = self.model.borrow();
        let start = model.viewport();
        let selection = model.selection.and_then(|(a, b)| {
            let a = (model.index(a.0)?, a.1);
            let b = (model.index(b.0)?, b.1);
            Some(if a <= b { (a, b) } else { (b, a) })
        });
        let rows = model
            .history
            .iter()
            .chain(&model.live)
            .enumerate()
            .skip(start)
            .take(self.size.rows)
            .map(|(index, id)| {
                let mut row = Row::default();
                if let Some(source) = model.rows.get(id) {
                    let end = source.runs.last().map_or(0, |run| run.x + run.width);
                    let padding = RemoteRun {
                        x: end,
                        width: source.width.saturating_sub(end),
                        text: " ".repeat(source.width.saturating_sub(end)),
                        glyphs: Vec::new(),
                        fg: 0,
                        bg: 1,
                        flags: 0,
                    };
                    for run in source.runs.iter().chain(std::iter::once(&padding)) {
                        for (column, width, text) in glyphs(run) {
                            let selected = selection.is_some_and(|(a, b)| {
                                (index, column + width - 1) >= a && (index, column) <= b
                            });
                            let inverse = (run.flags & 16 != 0) ^ model.reverse ^ selected;
                            let resolve = |c| match c {
                                0 => Color::Rgb(model.colors[0]),
                                1 => Color::Rgb(model.colors[1]),
                                0x100..=0x1ff => Color::Rgb(model.colors[(c - 0x100) as usize + 3]),
                                _ => Color::Rgb(c & 0xff_ffff),
                            };
                            let (fg, bg) = if inverse {
                                (run.bg, run.fg)
                            } else {
                                (run.fg, run.bg)
                            };
                            let style = StyleKey {
                                fg: resolve(fg),
                                bg: resolve(bg),
                                bold: run.flags & 1 != 0,
                                italic: run.flags & 2 != 0,
                                underline: run.flags & 4 != 0,
                                strikethrough: run.flags & 8 != 0,
                            };
                            match row.runs.last_mut() {
                                Some(last)
                                    if last.style == style
                                        && last.x + last.width == column
                                        && width == 1
                                        && text.len() == 1
                                        && text.is_ascii()
                                        && last.text.is_ascii()
                                        && last.text.len() == last.width =>
                                {
                                    last.text.push_str(text);
                                    last.width += width;
                                }
                                _ => row.runs.push(Run {
                                    x: column,
                                    width,
                                    text: text.into(),
                                    style,
                                }),
                            }
                        }
                    }
                }
                row
            })
            .collect();
        Snapshot {
            rows,
            background: model
                .colors
                .get(usize::from(!model.reverse))
                .copied()
                .map(Color::Rgb),
            cursor_color: model.colors.get(2).copied().map(Color::Rgb),
            cursor: if model.top.is_none() {
                model.cursor
            } else {
                None
            },
            display_offset: model.history.len() - start.min(model.history.len()),
        }
    }
}
fn valid_row(row: &RemoteRow) -> bool {
    if row.id == 0 || row.width > 500 || row.copy_width > row.width || row.runs.len() > row.width {
        return false;
    }
    let mut end = 0;
    for run in &row.runs {
        if run.width == 0
            || run.x < end
            || run.x.saturating_add(run.width) > row.width
            || run.text.len() > 64 << 10
            || run.flags > 31
        {
            return false;
        }
        end = run.x + run.width;
        if run.glyphs.is_empty() {
            if !run.text.is_ascii() || run.text.len() != run.width {
                return false;
            }
        } else {
            if run.glyphs.len() > run.width {
                return false;
            }
            let mut previous = 0;
            let mut width = 0usize;
            for &(end, w) in &run.glyphs {
                if !(1..=2).contains(&w)
                    || end <= previous
                    || end > run.text.len()
                    || !run.text.is_char_boundary(end)
                {
                    return false;
                }
                previous = end;
                width += w;
            }
            if previous != run.text.len() || width != run.width {
                return false;
            }
        }
    }
    true
}
// Cell boundaries and widths come from the authoritative engine, not a second
// Unicode implementation. ASCII unit cells use the compact implicit form.
fn glyphs(run: &RemoteRun) -> Vec<(usize, usize, &str)> {
    if run.glyphs.is_empty() {
        return (0..run.text.len())
            .map(|i| (run.x + i, 1, &run.text[i..=i]))
            .collect();
    }
    let mut column = run.x;
    let mut previous = 0;
    run.glyphs
        .iter()
        .map(|&(end, width)| {
            let glyph = (column, width, &run.text[previous..end]);
            column += width;
            previous = end;
            glyph
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: u64, text: &str) -> RemoteRow {
        RemoteRow {
            id,
            version: 1,
            width: 8,
            copy_width: text.len(),
            continues: false,
            spacer: false,
            runs: if text.is_empty() {
                Vec::new()
            } else {
                vec![RemoteRun {
                    x: 0,
                    width: text.len(),
                    text: text.into(),
                    glyphs: Vec::new(),
                    fg: 0,
                    bg: 1,
                    flags: 0,
                }]
            },
        }
    }
    fn baseline() -> Update {
        Update {
            epoch: 1,
            revision: 1,
            base: 0,
            size: Size::new(8, 2),
            history_drop: 0,
            history_add: vec![1, 2],
            live: vec![3, 4],
            rows: vec![row(1, "same"), row(2, "same"), row(3, "live"), row(4, "")],
            cursor: None,
            colors: vec![0; 259],
            reverse: false,
        }
    }
    #[test]
    fn identical_rows_have_distinct_selection_and_scroll_anchors() {
        let mut s = Screen::new(Size::new(8, 2));
        assert!(s.apply(baseline()));
        s.scroll(2);
        s.begin_selection(0, 0);
        s.extend_selection(1, 3);
        assert_eq!(s.selection_text().as_deref(), Some("same\nsame"));
        let mut u = baseline();
        u.base = 1;
        u.revision = 2;
        u.history_drop = 1;
        u.history_add = vec![3];
        u.live = vec![4, 5];
        u.rows = vec![row(5, "new")];
        u.colors.clear();
        assert!(s.apply(u));
        assert!(s.selection_text().is_none());
        assert_eq!(s.display_offset(), 2);
    }
    #[test]
    fn missing_base_is_atomic_and_reset_clears_selection() {
        let mut s = Screen::new(Size::new(8, 2));
        assert!(s.apply(baseline()));
        s.begin_selection(0, 0);
        s.extend_selection(0, 3);
        let mut u = baseline();
        u.base = 7;
        u.revision = 8;
        assert!(!s.apply(u));
        assert_eq!(s.selection_text().as_deref(), Some("live"));
        let mut u = baseline();
        u.epoch = 2;
        u.revision = 9;
        assert!(s.apply(u));
        assert_eq!(s.display_offset(), 0);
        assert!(s.selection_text().is_none());
    }
    #[test]
    fn authoritative_cluster_widths_align_selection_for_zwj_vs16_combining_and_wide() {
        for (text, ends, second) in [
            ("👩‍💻x", vec![(11, 2), (12, 1)], 2),
            ("✈️x", vec![(6, 2), (7, 1)], 2),
            ("e\u{301}x", vec![(3, 1), (4, 1)], 1),
            ("日x", vec![(3, 2), (4, 1)], 2),
        ] {
            let mut update = baseline();
            let mut source = row(3, "");
            source.runs = vec![RemoteRun {
                x: 0,
                width: second + 1,
                text: text.into(),
                glyphs: ends,
                fg: 0,
                bg: 1,
                flags: 0,
            }];
            source.copy_width = second + 1;
            update.rows[2] = source;
            let mut screen = Screen::new(Size::new(8, 2));
            assert!(screen.apply(update));
            screen.begin_selection(0, second);
            screen.extend_selection(0, second);
            assert_eq!(screen.selection_text().as_deref(), Some("x"));
            if second == 2 {
                screen.begin_selection(0, 1);
                screen.extend_selection(0, 1);
                assert_eq!(
                    screen.selection_text().as_deref(),
                    Some(&text[..text.len() - 1])
                );
            }
        }
    }
    #[test]
    fn soft_wrap_preserves_meaningful_spaces_but_omits_a_wide_wrap_spacer() {
        let mut update = baseline();
        update.rows[2] = row(3, "foo ");
        update.rows[2].continues = true;
        update.rows[2].width = 4;
        update.rows[3] = row(4, "bar");
        let mut screen = Screen::new(Size::new(8, 2));
        assert!(screen.apply(update));
        screen.begin_selection(0, 0);
        screen.extend_selection(1, 2);
        assert_eq!(screen.selection_text().as_deref(), Some("foo bar"));
        let mut update = baseline();
        update.rows[2] = row(3, "foo ");
        update.rows[2].width = 4;
        update.rows[2].continues = true;
        update.rows[2].spacer = true;
        update.rows[3] = row(4, "bar");
        assert!(screen.apply(update));
        screen.begin_selection(0, 0);
        screen.extend_selection(1, 2);
        assert_eq!(screen.selection_text().as_deref(), Some("foobar"));
    }
    #[test]
    fn review_explicit_spaces_copy_without_implicit_row_padding() {
        let mut update = baseline();
        update.rows[2] = row(3, "foo bar");
        update.rows[3] = row(4, "  ");
        // actual server live rows include display padding in full-width runs.
        update.rows[2].runs[0].width = 8;
        update.rows[2].runs[0].text.push(' ');
        update.rows[3].runs[0].width = 8;
        update.rows[3].runs[0].text.push_str("      ");
        let mut screen = Screen::new(Size::new(8, 2));
        assert!(screen.apply(update));
        screen.begin_selection(0, 0);
        screen.extend_selection(0, 3);
        assert_eq!(screen.selection_text().as_deref(), Some("foo "));
        screen.extend_selection(1, 7);
        assert_eq!(screen.selection_text().as_deref(), Some("foo bar\n  "));
    }
    #[test]
    fn review_complex_clusters_keep_following_ascii_at_authoritative_columns() {
        let mut update = baseline();
        update.size.cols = 12;
        update.rows[2].width = 12;
        update.rows[2].runs = vec![RemoteRun {
            x: 0,
            width: 10,
            text: "ab界e\u{301}👩‍💻xyz".into(),
            glyphs: vec![
                (1, 1),
                (2, 1),
                (5, 2),
                (8, 1),
                (19, 2),
                (20, 1),
                (21, 1),
                (22, 1),
            ],
            fg: 0,
            bg: 1,
            flags: 0,
        }];
        let mut screen = Screen::new(update.size);
        assert!(screen.apply(update));
        let snapshot = screen.snapshot();
        let runs = &snapshot.rows[0].runs;
        assert_eq!(
            runs.iter()
                .map(|r| (r.x, r.width, r.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0, 2, "ab"),
                (2, 2, "界"),
                (4, 1, "e\u{301}"),
                (5, 2, "👩‍💻"),
                (7, 5, "xyz  ")
            ]
        );
    }
}
