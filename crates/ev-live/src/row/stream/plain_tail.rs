//! A list or plain blockquote keeps its last top-level item provisional.
//!
//! The cursor advances only after the next sibling is recognized.
//! Unsupported syntax rewinds through the original top-level boundary,
//! since it can change rows before the cursor.

use super::{BlockKind, CUT, Role, TextBlock, markdown};

#[derive(Clone, Copy)]
pub(super) enum Shape {
    List,
    Quote,
}

impl Shape {
    fn accepts(self, block: &TextBlock) -> bool {
        match self {
            Self::List => matches!(
                block.kind,
                BlockKind::ListItem {
                    ordered: None,
                    task: None,
                    level: 0 | 1
                }
            ),
            Self::Quote => {
                block.spans.is_empty() && matches!(block.kind, BlockKind::Quote { level: 1 })
            }
        }
    }

    fn cut(self, src: &str) -> Option<(usize, usize)> {
        match self {
            Self::List => list_cut(src),
            Self::Quote => quote_cut(src),
        }
    }

    fn matches_rows(self, blocks: &[TextBlock], settled: usize) -> bool {
        match self {
            // A partial child marker can temporarily turn its parent into
            // a heading. Only check groups before the provisional parent.
            Self::List => {
                settled < blocks.len() && blocks[..settled].iter().all(|b| self.accepts(b))
            }
            Self::Quote => settled + 1 == blocks.len() && blocks.iter().all(|b| self.accepts(b)),
        }
    }
}

#[derive(Default)]
pub(super) enum PlainTail {
    #[default]
    Unknown,
    Ready {
        shape: Shape,
        from: usize,
        row: usize,
    },
    Disabled,
}

impl PlainTail {
    pub(super) fn seed(&mut self, src: &str, blocks: &[TextBlock], from: usize, row: usize) {
        if matches!(self, Self::Disabled) {
            return;
        }
        let Some(first) = blocks.first() else {
            return;
        };
        let Some(shape) = [Shape::List, Shape::Quote]
            .into_iter()
            .find(|shape| shape.accepts(first))
        else {
            return;
        };
        if matches!(shape, Shape::List) && partial_bullet(src) {
            return;
        }
        *self = match shape.cut(src) {
            Some((at, settled)) if shape.matches_rows(blocks, settled) => Self::Ready {
                shape,
                from: from + at,
                row: row + settled,
            },
            _ => Self::Disabled,
        };
    }

    pub(super) fn advance(&mut self, text: &str) -> Option<(usize, Vec<TextBlock>)> {
        let Self::Ready { shape, from, row } = *self else {
            return None;
        };
        *self = Self::Disabled;
        let src = text.get(from..)?;
        // Reject unsupported source before sending it to the suffix parser.
        let (at, settled) = shape.cut(src)?;
        let parsed = markdown::parse(src, Role::Answer);
        if parsed.tops.len() != 1 || !shape.matches_rows(&parsed.blocks, settled) {
            return None;
        }
        *self = Self::Ready {
            shape,
            from: from + at,
            row: row + settled,
        };
        Some((row, parsed.blocks))
    }
}

fn partial_bullet(line: &str) -> bool {
    matches!(line, "-" | "- " | "- *" | "- **" | "- _" | "- __" | "- `")
}

/// Restart at the last parent, never at a child that needs its parent's
/// indentation. A partial marker at either level keeps the whole group.
fn list_cut(src: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    let mut last = None;
    for (row, piece) in src.split_inclusive('\n').enumerate() {
        let line = piece.strip_suffix('\n').unwrap_or(piece);
        let child = line.strip_prefix("  ");
        let bullet = child.unwrap_or(line);
        if piece == line && (matches!(line, " " | "  ") || partial_bullet(bullet)) {
            return last;
        }
        let body = bullet.strip_prefix("- ")?;
        if body.len() > CUT || !markdown::list_prose(body) {
            return None;
        }
        if child.is_none() {
            last = Some((from, row));
        } else if last.is_none() {
            return None;
        }
        from += piece.len();
    }
    last
}

/// Keep the last quote paragraph provisional through explicit blank markers.
/// A multiline paragraph or unsupported marker must reparse the whole quote.
fn quote_cut(src: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    let mut last = 0;
    let mut paragraphs = 0usize;
    let mut separated = true;
    for piece in src.split_inclusive('\n') {
        let line = piece.strip_suffix('\n').unwrap_or(piece);
        if matches!(line, ">" | "> ") {
            separated = true;
        } else {
            let body = line.strip_prefix("> ")?;
            if !separated || body.len() > CUT || !markdown::plain_prose(body) {
                return None;
            }
            last = from;
            paragraphs += 1;
            separated = false;
        }
        from += piece.len();
    }
    (paragraphs > 0).then_some((last, paragraphs.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warm_list_starts_at_its_last_item_at_either_history_size() {
        let item = "- another ordinary item\n";
        for history in [64, 4096] {
            let mut text = item.repeat(history);
            let mut list = PlainTail::default();
            let parsed = markdown::parse(&text, Role::Answer);
            list.seed(&text, &parsed.blocks, 0, 0);
            let PlainTail::Ready { from, row, .. } = list else {
                panic!("plain list");
            };
            assert_eq!((text.len() - from, row), (item.len(), history - 1));
            text.push_str(&item.repeat(8));
            assert_eq!(text.len() - from, 9 * item.len());
            let (row, blocks) = list.advance(&text).unwrap();
            assert_eq!((row, blocks.len()), (history - 1, 9));

            for partial in ["-", " "] {
                text.push_str(partial);
                let (row, _) = list.advance(&text).unwrap();
                assert_eq!(row, history + 7);
            }
            text.push_str("new");
            let (row, blocks) = list.advance(&text).unwrap();
            assert_eq!((row, blocks.len()), (history + 7, 2));
            assert!(matches!(list, PlainTail::Ready { row, .. } if row == history + 8));
        }
    }
}
