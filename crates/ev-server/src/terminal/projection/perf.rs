//! A screen's rows as the runs a viewer draws (`make server-perf`): what
//! projecting 50 rows of 120 cells costs, by how often the style changes
//! and whether the cells are plain, box drawing or wide.
use super::{Row, project};
use ev_session::perf::{self, Timer};
use fux_vt::{Feature, Options, Parser, Size};
use std::{fmt::Write as _, hint::black_box, time::Duration};

const ROWS: u16 = 50;
const COLUMNS: u16 = 120;

/// Writes what a row shows at a column.
type Cell = fn(u16, &mut String);

/// A program that answers no query of the terminal.
struct Deaf;
impl fux_vt::Sink for Deaf {}

/// A parser whose screen shows what `cell` writes at each column, and the
/// bytes it took.
fn screen(cell: Cell) -> (Parser, usize) {
    let mut output = String::new();
    for row in 1..=ROWS {
        let _ = write!(output, "\x1b[{row};1H\x1b[0m");
        for column in 0..COLUMNS {
            cell(column, &mut output);
        }
    }
    let size = Size::new(ROWS, COLUMNS).unwrap();
    let options = std::iter::empty::<Feature>().collect::<Options>();
    let mut parser = Parser::with_options(size, 0, options).unwrap();
    let mut rest = output.as_bytes();
    while let Some((taken, _)) = parser.process_until_stop(rest, &mut Deaf).unwrap() {
        rest = &rest[taken..];
    }
    (parser, output.len())
}

/// Change the color, as the `index`th of a row's styles.
fn color(index: u16, output: &mut String) {
    let _ = write!(output, "\x1b[3{}m", index % 7 + 1);
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_terminal_projection() {
    perf::header("one 50x120 screen projected to its runs");
    let cases: [(&str, Cell); 6] = [
        ("plain text", |x, out| {
            out.push(if x % 7 == 6 { ' ' } else { 'a' });
        }),
        ("a style every 6 cells", |x, out| {
            if x % 6 == 0 {
                color(x / 6, out);
            }
            out.push('b');
        }),
        ("a style for each cell", |x, out| {
            color(x, out);
            out.push('c');
        }),
        ("box drawing in text", |x, out| {
            out.push(if x % 40 == 0 { '\u{2502}' } else { 'd' });
        }),
        ("wide, a style every 6", |x, out| {
            if x % 6 == 0 {
                color(x / 6, out);
            }
            if x % 2 == 0 {
                out.push('\u{754c}');
            }
        }),
        ("wide, a style for each", |x, out| {
            if x % 2 == 0 {
                color(x / 2, out);
                out.push('\u{754c}');
            }
        }),
    ];
    // the runs of a whole screen: a row that wrapped or stayed blank would
    // have fewer, and look fast.
    let runs = [1, 20, 120, 1, 20, 60].map(|row| row * usize::from(ROWS));
    for ((name, cell), runs) in cases.into_iter().zip(runs) {
        let (parser, written) = screen(cell);
        let rows: Vec<_> = parser.screen().rows().map(|row| project(row, 1)).collect();
        assert_eq!(rows.len(), usize::from(ROWS), "{name}");
        assert!(rows.iter().all(|row| row.copy_width == COLUMNS), "{name}");
        assert_eq!(
            rows.iter().map(|row| row.runs.len()).sum::<usize>(),
            runs,
            "{name}"
        );
        let samples = perf::repeat(50, 2000, Duration::from_secs(1), || {
            let timer = Timer::start();
            let rows: Vec<_> = parser
                .screen()
                .rows()
                .map(|row: Row<'_>| project(row, 1))
                .collect();
            black_box(&rows);
            timer.stop()
        });
        perf::report(
            "terminal projection",
            name,
            u64::from(ROWS),
            written as u64,
            &samples,
        );
    }
}
