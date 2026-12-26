//! Keep short columns intact and share the remaining width among long ones.
use pulldown_cmark::Alignment;

use super::{Line, Writer, feed};

pub(super) struct Table {
    alignment: Vec<Alignment>,
    rows: Vec<Vec<Line>>,
}

impl Table {
    pub fn new(alignment: Vec<Alignment>) -> Option<Self> {
        // The parser fills in missing cells. Bound sparse input before
        // collecting the rectangular table or repeating its header.
        if alignment.is_empty() || alignment.len() > 32 {
            return None;
        }
        Some(Self {
            alignment,
            rows: Vec::new(),
        })
    }

    pub fn start_row(&mut self) -> Option<()> {
        if (self.rows.len() + 1) * self.alignment.len() > 2048 {
            return None;
        }
        self.rows.push(Vec::new());
        Some(())
    }

    pub fn cell(&mut self, line: Line) -> Option<()> {
        self.rows.last_mut()?.push(line);
        Some(())
    }

    pub fn print(self, out: &mut Writer) -> Option<()> {
        let count = self.alignment.len();
        let mut widths = vec![1; count];
        for row in &self.rows {
            if row.len() != count {
                return None;
            }
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(feed::cells(&cell.text));
            }
        }
        // cap padding even on a PTY reporting thousands of columns.
        let room = out.available().min(160).saturating_sub(2 * (count - 1));
        let mut cap = room;
        while widths.iter().map(|&w| w.min(cap)).sum::<usize>() > room {
            cap -= 1;
        }
        let fragmented = cap < 16
            && self.rows.iter().flatten().any(|cell| {
                cell.text
                    .split_whitespace()
                    .any(|word| feed::cells(word) > cap)
            });
        if fragmented || (cap < 9 && widths.iter().any(|&w| w > cap)) {
            return self.records(out);
        }
        for width in &mut widths {
            *width = (*width).min(cap);
        }
        let mut previous_wrapped = false;
        for (index, row) in self.rows.iter().enumerate() {
            let cells: Vec<_> = row
                .iter()
                .zip(&widths)
                .map(|(cell, &width)| feed::wrap(&cell.text, width))
                .collect();
            let height = cells.iter().map(Vec::len).max()?;
            // the rule already separates the header from the first record.
            out.gap |= index > 1 && (previous_wrapped || height > 1);
            previous_wrapped = height > 1;
            for y in 0..height {
                let mut line = String::new();
                for (i, cell) in row.iter().enumerate() {
                    if i != 0 {
                        line.push_str("  ");
                    }
                    let range = cells[i].get(y).cloned().unwrap_or(0..0);
                    let pad = widths[i].saturating_sub(feed::cells(&cell.text[range.clone()]));
                    let before = match self.alignment[i] {
                        Alignment::Right => pad,
                        Alignment::Center => pad / 2,
                        _ => 0,
                    };
                    line.extend(std::iter::repeat_n(' ', before));
                    line.push_str(&cell.paint(range, out.color));
                    line.extend(std::iter::repeat_n(' ', pad - before));
                }
                out.row(line.trim_end());
            }
            if index == 0 {
                let mut rule = String::new();
                for (i, &width) in widths.iter().enumerate() {
                    if i != 0 {
                        rule.push_str("  ");
                    }
                    rule.extend(std::iter::repeat_n('─', width));
                }
                out.row(&feed::paint(&rule, "2", out.color));
            }
        }
        Some(())
    }

    fn records(&self, out: &mut Writer) -> Option<()> {
        let (head, rows) = self.rows.split_first()?;
        if rows.is_empty() || head.iter().any(|cell| cell.text.len() > 96) {
            return None;
        }
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                out.gap = true;
            }
            for (i, (key, value)) in head.iter().zip(row).enumerate() {
                let label = if key.text.is_empty() {
                    format!("#{}", i + 1)
                } else {
                    key.text.clone()
                };
                out.line.push(&format!("{label}: "), &["1;36"]);
                let offset = out.line.text.len();
                out.line.text.push_str(&value.text);
                for (span, style) in &value.spans {
                    out.line
                        .spans
                        .push((span.start + offset..span.end + offset, style.clone()));
                }
                out.flush();
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::render;
    use super::*;
    use unicode_width::UnicodeWidthStr;

    const TABLE: &str = "| Key | Count |\n|---|---:|\n| `界` | 9 |\n| aaa | 123 |";

    #[test]
    fn joined_emoji_use_the_same_cell_budget_for_wrapping_and_padding() {
        let glyph = "👩‍💻";
        let source = format!("A | B\n---|---\n{} | x", glyph.repeat(10));
        let text = render(&source, 30, false);
        let cells = |line: &str| {
            if feed::classic_xterm() {
                line.chars()
                    .filter_map(unicode_width::UnicodeWidthChar::width)
                    .sum()
            } else {
                line.width()
            }
        };
        let header = text.lines().next().unwrap();
        let row = text.lines().find(|line| line.ends_with('x')).unwrap();
        assert_eq!(text.matches(glyph).count(), 10);
        assert!(text.lines().all(|line| cells(line) < 30), "{text}");
        assert_eq!(cells(header), cells(row), "{text}");
    }

    #[test]
    fn surplus_cells_never_disappear() {
        for source in [
            "A | B\n---|---\nx | y | important",
            "A | B\n---|---\nx | `a | b` |",
        ] {
            assert_eq!(render(source, 60, true), feed::block(" ", source));
            let narrow = render(source, 10, true);
            assert!(
                narrow
                    .lines()
                    .all(|line| line.starts_with("  ") && line.width() < 10)
            );
            assert_eq!(
                narrow.lines().map(|l| &l[2..]).collect::<String>(),
                source.replace('\n', "")
            );
        }
        let valid = "A | B\n---|---\n| x | y \\| important |\n| a |";
        let output = render(valid, 60, false);
        assert!(
            output.contains("y | important") && output.contains('─'),
            "{output}"
        );
    }

    #[test]
    fn grid_measures_cells_before_styling_and_aligns_numbers() {
        assert_eq!(
            render(TABLE, 40, false),
            "  Key  Count\n  ───  ─────\n  界       9\n  aaa    123"
        );
        assert!(render(TABLE, 40, true).contains("\x1b[36m界\x1b[0m       9"));
    }

    #[test]
    fn wrapped_grid_rows_stay_distinct_from_their_neighbors() {
        let source =
            "ID | Event\n---|---\nA | begin\nB | the second search finishes\nC | done\nD | idle";
        let text = render(source, 22, false);
        assert_eq!(
            text,
            "  ID  Event\n  ──  ───────────────\n  A   begin\n\n  B   the second\n      search finishes\n\n  C   done\n  D   idle"
        );
        assert!(!render(source, 80, false).contains("\n\n"));
    }

    #[test]
    fn cramped_columns_do_not_split_words_that_fit_in_records() {
        let source = "Command | Purpose\n---|---\ncargo test --doc | Run documentation tests";
        let text = render(source, 28, false);
        assert!(text.contains("documentation"), "{text}");
    }

    #[test]
    fn a_small_split_switches_to_labeled_records() {
        assert_eq!(
            render(TABLE, 12, false),
            "  Key: 界\n  Count: 9\n\n  Key: aaa\n  Count:\n  123"
        );
    }

    #[test]
    fn wrapping_a_table_in_a_quote_keeps_every_value_and_destination() {
        let table =
            "> Key | Details\n> --- | ---\n> a | **one two three four**\n> b | [file](file.rs)";
        for width in 15..45 {
            let text = render(table, width, false);
            assert!(text.lines().all(|line| line.width() < width), "{text}");
            let values = text.replace("  │ ", "").replace([' ', '\n'], "");
            assert!(
                values.contains("onetwothreefour") && values.contains("file(file.rs)"),
                "{text}"
            );
        }
    }
}
