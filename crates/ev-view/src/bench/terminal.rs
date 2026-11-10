//! Native renderer fixtures, not network or key-to-photon measurements.
use super::{Case, Sample, Timer};
use ev_gui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    px,
};
use ev_view_terminal::{
    Metrics, Origin, Terminal,
    screen::{self, Size},
};

pub const CASES: &[Case] = &[
    Case::new("terminal.unchanged", 8_333, unchanged),
    Case::new("terminal.character", 8_333, character),
    Case::new("terminal.cursor", 8_333, cursor),
    Case::new("terminal.redraw.full-pane", 8_333, redraw),
    Case::new("terminal.render.full-pane", 8_333, rendered),
    Case::new("terminal.styles", 8_333, styles),
    Case::new("terminal.history", 8_333, history),
    Case::new("terminal.resize", 16_667, resize),
];
struct View(Entity<Terminal>);
impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family(crate::theme::MONO)
            .text_size(px(13.))
            .line_height(px(18.))
            .child(ev_view_terminal::element::TerminalElement {
                terminal: self.0.clone(),
            })
    }
}
#[derive(Clone, Copy)]
enum Work {
    Unchanged,
    Character,
    Cursor,
    Redraw,
    Render,
    Styles,
    History,
    Resize,
}
fn row(id: u64, version: u64, styles: bool, cols: usize) -> screen::RemoteRow {
    let runs = if styles {
        (0..cols)
            .map(|x| screen::RemoteRun {
                x,
                width: 1,
                text: char::from(b'a' + u8::try_from(x % 26).unwrap()).to_string(),
                glyphs: Vec::new(),
                fg: 0x100 + u32::try_from(x % 16).unwrap(),
                bg: 1,
                flags: u8::try_from(x % 16).unwrap(),
            })
            .collect()
    } else {
        vec![screen::RemoteRun {
            x: 0,
            width: cols,
            text: format!("{id:016x}{version:016x}{}", "x".repeat(cols - 32)),
            glyphs: Vec::new(),
            fg: 0,
            bg: 1,
            flags: 0,
        }]
    };
    screen::RemoteRow {
        id,
        version,
        width: cols,
        copy_width: cols,
        continues: false,
        spacer: false,
        runs,
    }
}
/// One changed row and a moved cursor on top of `baseline(1, ..)`, as an echo
/// is. `revision` counts up from 2.
pub(crate) fn echo(revision: u64, cols: usize, rows: usize) -> screen::Update {
    let mut changed = row(1001, 1, false, cols);
    changed.version = revision;
    changed.runs[0]
        .text
        .replace_range(..1, if revision.is_multiple_of(2) { "a" } else { "b" });
    screen::Update {
        epoch: 1,
        revision,
        base: revision - 1,
        size: Size::new(cols, rows),
        history_drop: 0,
        history_add: Vec::new(),
        live: (1001..1001 + rows as u64).collect(),
        rows: vec![changed],
        cursor: Some(screen::Cursor {
            line: 0,
            column: usize::try_from(revision % cols as u64).unwrap(),
            shape: screen::CursorShape::Block,
        }),
        colors: Vec::new(),
        reverse: false,
    }
}
pub(crate) fn baseline(revision: u64, cols: usize, rows: usize, styled: bool) -> screen::Update {
    let live: Vec<_> = (1001..1001 + rows as u64).collect();
    screen::Update {
        epoch: revision,
        revision,
        base: 0,
        size: Size::new(cols, rows),
        history_drop: 0,
        history_add: (1..=1000).collect(),
        rows: (1..1001 + rows as u64)
            .map(|id| row(id, revision, styled, cols))
            .collect(),
        live,
        cursor: Some(screen::Cursor {
            line: 0,
            column: 0,
            shape: screen::CursorShape::Block,
        }),
        colors: (0..259)
            .map(|i| if i == 1 { 0x0019_1919 } else { 0x00e8_e6e1 })
            .collect(),
        reverse: false,
    }
}
fn run(cx: &mut App, work: Work) -> Vec<Sample> {
    // a representative 1440x900 pane at production typography, not a max grid.
    let (cols, rows) = if matches!(work, Work::Redraw | Work::Render) {
        (180, 50)
    } else {
        (80, 24)
    };
    let terminal = cx.new(|cx| {
        Terminal::remote(
            cx,
            Origin {
                session_machine: "fixture".into(),
                directory: "/synthetic-terminal".into(),
            },
            Size::new(cols, rows),
            Metrics::default(),
        )
    });
    terminal.update(cx, |terminal, cx| {
        terminal.apply_remote(
            baseline(1, cols, rows, matches!(work, Work::Styles)),
            "fixture".into(),
            cx,
        );
    });
    let view = terminal.clone();
    let window = super::window(cx, |_, cx| cx.new(|_| View(view)));
    super::draw(cx, window);
    super::draw(cx, window);
    let mut samples = Vec::new();
    for index in 0..200 {
        let revision = index + 2;
        // Mock producer work is outside the measurement. Time adoption and
        // native layout/shaping/paint, not generation of a synthetic history.
        let update = match work {
            Work::Unchanged | Work::History => None,
            Work::Resize => Some(baseline(
                revision,
                cols,
                if index % 2 == 0 { 25 } else { 24 },
                false,
            )),
            _ => {
                let live: Vec<_> = (1001..1001 + rows as u64).collect();
                let changed = match work {
                    Work::Cursor => Vec::new(),
                    Work::Character => {
                        let mut changed = row(1001, 1, false, cols);
                        changed.version = revision;
                        changed.runs[0]
                            .text
                            .replace_range(..1, if index % 2 == 0 { "a" } else { "b" });
                        vec![changed]
                    }
                    _ => live
                        .iter()
                        .map(|id| row(*id, revision, matches!(work, Work::Styles), cols))
                        .collect(),
                };
                Some(screen::Update {
                    epoch: 1,
                    revision,
                    base: revision - 1,
                    size: Size::new(cols, rows),
                    history_drop: 0,
                    history_add: Vec::new(),
                    live,
                    rows: changed,
                    cursor: Some(screen::Cursor {
                        line: 0,
                        column: usize::try_from(index % cols as u64).unwrap(),
                        shape: screen::CursorShape::Block,
                    }),
                    colors: Vec::new(),
                    reverse: false,
                })
            }
        };
        let start = Timer::start();
        terminal.update(cx, |terminal, cx| {
            if let Some(update) = update {
                terminal.apply_remote(update, "fixture".into(), cx);
            } else if matches!(work, Work::History) {
                terminal.scroll(if index % 2 == 0 { 1 } else { -1 }, cx);
            } else {
                cx.notify();
            }
        });
        let drawn = if matches!(work, Work::Render) {
            super::render(cx, window)
        } else {
            super::draw(cx, window)
        };
        let mut sample = start.stop();
        sample.gpu = drawn.gpu;
        samples.push(sample);
    }
    super::close(cx, window);
    samples
}
fn unchanged(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Unchanged)
}
fn character(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Character)
}
fn cursor(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Cursor)
}
fn redraw(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Redraw)
}
fn rendered(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Render)
}
fn styles(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Styles)
}
fn history(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::History)
}
fn resize(cx: &mut App) -> Vec<Sample> {
    run(cx, Work::Resize)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_full_pane_fixture_has_distinct_full_width_rows() {
        let update = baseline(1, 180, 50, false);
        assert_eq!(update.size, Size::new(180, 50));
        assert_eq!(update.live.len(), 50);
        let rows: Vec<_> = update
            .rows
            .iter()
            .filter(|row| update.live.contains(&row.id))
            .collect();
        let texts: std::collections::HashSet<_> =
            rows.iter().map(|row| row.runs[0].text.as_str()).collect();
        assert_eq!(texts.len(), 50);
        assert!(rows.iter().all(|row| row.runs[0].text.len() == 180));
    }
}
