//! Bounded, literal CSV/TSV display. This is not a spreadsheet engine.

use std::ops::Range;

pub(super) const MAX_BYTES: usize = 2_621_440;
const MAX_ROWS: usize = 10_000;
const MAX_COLUMNS: usize = 256;
const MAX_CELLS: usize = 65_536;
const CELL_CHARS: usize = 160;

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Csv,
    Tsv,
}

impl Format {
    pub(crate) fn of(path: &str) -> Option<Self> {
        let extension = std::path::Path::new(path).extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("csv") {
            Some(Self::Csv)
        } else if extension.eq_ignore_ascii_case("tsv") {
            Some(Self::Tsv)
        } else {
            None
        }
    }

    fn delimiter(self) -> u8 {
        match self {
            Self::Csv => b',',
            Self::Tsv => b'\t',
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV preview",
            Self::Tsv => "TSV preview",
        }
    }
}

#[derive(Default)]
pub(super) struct Table {
    text: String,
    cells: Vec<Range<u32>>,
    // Sparse and in cell order. Most fields paint exactly as decoded.
    // One backing buffer also bounds the work to drop an old grid.
    originals: Vec<(usize, Range<usize>)>,
    decoded: String,
    row_ends: Vec<usize>,
    pub(super) columns: usize,
    pub(super) notice: Option<&'static str>,
}

impl Table {
    pub(super) fn unavailable(notice: &'static str) -> Self {
        Self {
            notice: Some(notice),
            ..Self::default()
        }
    }

    pub(super) fn rows(&self) -> usize {
        self.row_ends.len()
    }

    fn index(&self, row: usize, column: usize) -> Option<usize> {
        let end = *self.row_ends.get(row)?;
        let start = row.checked_sub(1).map_or(0, |prior| self.row_ends[prior]);
        let cell = start + column;
        (cell < end).then_some(cell)
    }

    fn painted(&self, cell: usize) -> &str {
        let span = &self.cells[cell];
        &self.text[span.start as usize..span.end as usize]
    }

    pub(super) fn get(&self, row: usize, column: usize) -> &str {
        self.index(row, column)
            .map_or("", |cell| self.painted(cell))
    }

    /// A short row has no field here. An empty field is still readable.
    pub(super) fn value(&self, row: usize, column: usize) -> Option<&str> {
        let cell = self.index(row, column)?;
        Some(
            match self.originals.binary_search_by_key(&cell, |entry| entry.0) {
                Ok(at) => &self.decoded[self.originals[at].1.clone()],
                Err(_) => self.painted(cell),
            },
        )
    }

    fn push(&mut self, field: &str, quoted: bool) {
        // Total source is at most 2.5 MiB. Replacing control characters and
        // adding at most one ellipsis per field still fits in a u32 offset.
        let start = u32::try_from(self.text.len()).expect("bounded preview");
        let mut changed = false;
        let mut chars = field.chars().peekable();
        for _ in 0..CELL_CHARS {
            let Some(ch) = chars.next() else { break };
            if quoted && ch == '"' && chars.peek() == Some(&'"') {
                chars.next();
            }
            changed |= ch.is_control();
            self.text.push(match ch {
                '\n' => '↵',
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    '↵'
                }
                '\t' => '⇥',
                ch if ch.is_control() => '�',
                ch => ch,
            });
        }
        if chars.peek().is_some() {
            changed = true;
            self.text.push('…');
        }
        let end = u32::try_from(self.text.len()).expect("bounded preview");
        if changed {
            let offset = self.decoded.len();
            if quoted && field.contains('"') {
                self.decoded.push_str(&field.replace("\"\"", "\""));
            } else {
                self.decoded.push_str(field);
            }
            self.originals
                .push((self.cells.len(), offset..self.decoded.len()));
        }
        self.cells.push(start..end);
    }

    pub(super) fn parse(source: &str, format: Format) -> Self {
        if source.len() > MAX_BYTES {
            return Self::unavailable("Preview is limited to 2.5 MiB.");
        }
        let mut source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut table = Self::default();
        let mut clipped = false;
        let delimiter = format.delimiter();
        'records: while !source.is_empty() {
            let row_start = table.cells.len();
            let text_start = table.text.len();
            let originals_start = table.originals.len();
            let decoded_start = table.decoded.len();
            if table.rows() == MAX_ROWS {
                clipped = true;
                break;
            }
            loop {
                let Some(field) = Field::read(source, delimiter) else {
                    table.cells.truncate(row_start);
                    table.text.truncate(text_start);
                    table.originals.truncate(originals_start);
                    table.decoded.truncate(decoded_start);
                    table.notice = Some("Malformed quoted field. Only complete rows are shown.");
                    return table;
                };
                if table.cells.len() - row_start < MAX_COLUMNS {
                    if table.cells.len() == MAX_CELLS {
                        table.cells.truncate(row_start);
                        table.text.truncate(text_start);
                        table.originals.truncate(originals_start);
                        table.decoded.truncate(decoded_start);
                        clipped = true;
                        break 'records;
                    }
                    table.push(field.text, field.quoted);
                } else {
                    clipped = true;
                }
                source = field.rest;
                if field.end_of_row {
                    break;
                }
            }
            table.columns = table.columns.max(table.cells.len() - row_start);
            table.row_ends.push(table.cells.len());
        }
        if clipped {
            table.notice = Some("Table exceeds preview limits. Some rows or columns are omitted.");
        }
        table
    }
}

struct Field<'a> {
    text: &'a str,
    rest: &'a str,
    quoted: bool,
    end_of_row: bool,
}

impl<'a> Field<'a> {
    fn read(source: &'a str, delimiter: u8) -> Option<Self> {
        let quoted = source.starts_with('"');
        let (text, rest) = if quoted {
            Self::quoted(source)?
        } else {
            let end =
                memchr::memchr3(delimiter, b'\r', b'\n', source.as_bytes()).unwrap_or(source.len());
            source.split_at(end)
        };
        let (rest, end_of_row) = match rest.as_bytes().first().copied() {
            None => ("", true),
            Some(separator) if separator == delimiter => (&rest[1..], false),
            Some(b'\n') => (&rest[1..], true),
            Some(b'\r') => (rest.strip_prefix("\r\n").unwrap_or(&rest[1..]), true),
            _ => return None,
        };
        Some(Self {
            text,
            rest,
            quoted,
            end_of_row,
        })
    }

    fn quoted(source: &'a str) -> Option<(&'a str, &'a str)> {
        let text = &source[1..];
        let mut tail = text;
        while let Some(quote) = tail.find('"') {
            let next = &tail[quote + 1..];
            if let Some(escaped) = next.strip_prefix('"') {
                tail = escaped;
            } else {
                let close = text.len() - next.len() - 1;
                return Some((&text[..close], next));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_get_decoded_data_even_when_paint_normalizes_or_clips_it() {
        let value = format!("line\r\n\"quoted\"\t{}", "長".repeat(CELL_CHARS));
        let source = format!("\"{}\",,\nshort\n", value.replace('"', "\"\""));
        let table = Table::parse(&source, Format::Csv);
        assert_eq!(table.value(0, 0), Some(value.as_str()));
        assert!(table.get(0, 0).ends_with('…'));
        assert_eq!(table.value(0, 2), Some(""));
        assert_eq!(table.value(1, 1), None);
        assert_eq!(table.originals.len(), 1);
    }

    #[test]
    fn rejected_records_retain_no_alternate_values() {
        let table = Table::parse("valid,record\n\"not\nvisible\",\"broken", Format::Csv);
        assert_eq!(table.rows(), 1);
        assert_eq!(table.originals, []);
        assert_eq!(table.decoded, "");
    }

    #[test]
    fn csv_keeps_bom_crlf_quotes_and_literals_in_cells() {
        let table = Table::parse(
            "\u{feff}symbol,delta,notes,\r\nBTC,001,\"comma, \"\"quote\"\"\",=1+1\r\nETH,-0.4,\"one\n two\"",
            Format::Csv,
        );
        assert_eq!((table.rows(), table.columns, table.notice), (3, 4, None));
        assert_eq!(table.get(0, 0), "symbol");
        assert_eq!(table.get(0, 3), "");
        assert_eq!(table.get(1, 1), "001");
        assert_eq!(table.get(1, 2), "comma, \"quote\"");
        assert_eq!(table.get(1, 3), "=1+1");
        assert_eq!(table.get(2, 2), "one↵ two");
        assert_eq!(table.get(2, 3), "");
    }

    #[test]
    fn tsv_keeps_ragged_rows_blank_records_and_trailing_fields() {
        let table = Table::parse("a\tb\n1\t\"tab\tinside\"\n\nx\t", Format::Tsv);
        assert_eq!((table.rows(), table.columns, table.notice), (4, 2, None));
        assert_eq!(table.get(1, 1), "tab⇥inside");
        assert_eq!(table.get(2, 0), "");
        assert_eq!(table.get(3, 0), "x");
        assert_eq!(table.get(3, 1), "");
    }

    #[test]
    fn empty_input_and_terminal_record_separators_do_not_invent_rows() {
        assert_eq!(Table::parse("", Format::Csv).rows(), 0);
        assert_eq!(Table::parse("\u{feff}", Format::Csv).rows(), 0);
        assert_eq!(Table::parse("a\n", Format::Csv).rows(), 1);
        assert_eq!(Table::parse("a\n\n", Format::Csv).rows(), 2);
    }

    #[test]
    fn incomplete_or_malformed_quote_never_adopts_a_partial_row() {
        for bad in [
            "correct,record\nrejected,\"field",
            "correct,record\nrejected,\"field\"!",
        ] {
            let table = Table::parse(bad, Format::Csv);
            assert_eq!((table.rows(), table.columns, table.cells.len()), (1, 2, 2));
            assert!(table.notice.unwrap().contains("Malformed"));
        }
    }

    #[test]
    fn limits_bound_rows_columns_cells_and_utf8_display() {
        let wide = ",".repeat(MAX_COLUMNS + 2);
        let deep = "a\n".repeat(MAX_ROWS + 2);
        let rectangle = (",".repeat(MAX_COLUMNS - 1) + "\n").repeat(MAX_CELLS / MAX_COLUMNS + 1);
        assert_eq!(Table::parse(&wide, Format::Csv).columns, MAX_COLUMNS);
        assert_eq!(Table::parse(&deep, Format::Csv).rows(), MAX_ROWS);
        let table = Table::parse(&rectangle, Format::Csv);
        assert_eq!(table.cells.len(), MAX_CELLS);
        assert!(table.notice.is_some());
        let medium = "a,b,c,d,e,f,g\n".repeat(MAX_CELLS / 7 + 1);
        let table = Table::parse(&medium, Format::Csv);
        assert_eq!(table.rows(), MAX_CELLS / 7);
        assert_eq!(table.cells.len(), 7 * (MAX_CELLS / 7));
        assert_eq!(table.get(table.rows() - 1, 6), "g");
        assert!(table.notice.is_some());
        assert_eq!(
            Table::parse(&"a".repeat(MAX_BYTES + 1), Format::Csv).rows(),
            0
        );
        let table = Table::parse(&"🦀".repeat(CELL_CHARS + 1), Format::Csv);
        assert_eq!(table.get(0, 0), "🦀".repeat(CELL_CHARS) + "…");
    }

    #[test]
    fn extension_selection_is_exact_and_case_insensitive() {
        assert!(matches!(Format::of("/work/fixture.CsV"), Some(Format::Csv)));
        assert!(matches!(Format::of("/work/fixture.TSV"), Some(Format::Tsv)));
        for other in ["/tmp/.csv", "fixture.csv.md", "fixture.csv/other"] {
            assert!(Format::of(other).is_none());
        }
    }
}
