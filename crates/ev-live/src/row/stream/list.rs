//! An open plain list keeps its last recognized item provisional.
//!
//! The source/row cursor advances only after another plain sibling is
//! recognized. Unsupported syntax rewinds through the caller's original
//! top-level boundary, since it can change rows before the cursor.

use super::{BlockKind, CUT, Role, TextBlock, markdown};

#[derive(Default)]
pub(super) enum ListTail {
    #[default]
    Unknown,
    Ready {
        from: usize,
        row: usize,
    },
    Disabled,
}

impl ListTail {
    /// Learn the cursor after a normal parse identified the list boundary.
    pub(super) fn seed(&mut self, src: &str, blocks: &[TextBlock], from: usize, row: usize) {
        if matches!(self, Self::Disabled) || matches!(src, "-" | "- ") || !plain_items(blocks) {
            return;
        }
        *self = cursor(src, blocks, from, row).unwrap_or(Self::Disabled);
    }

    /// Parse from the provisional item, using the normal parser for its
    /// exact text and incomplete final marker.
    pub(super) fn advance(&mut self, text: &str) -> Option<(usize, Vec<TextBlock>)> {
        let Self::Ready { from, row } = *self else {
            return None;
        };
        *self = Self::Disabled;
        let src = text.get(from..)?;
        let (at, settled) = flat_cut(src)?;
        let parsed = markdown::parse(src, Role::Answer);
        if parsed.tops.len() != 1 || !plain_items(&parsed.blocks) || settled >= parsed.blocks.len()
        {
            return None;
        }
        *self = Self::Ready {
            from: from + at,
            row: row + settled,
        };
        Some((row, parsed.blocks))
    }
}

fn cursor(src: &str, blocks: &[TextBlock], from: usize, row: usize) -> Option<ListTail> {
    let (at, settled) = flat_cut(src)?;
    (settled < blocks.len()).then_some(ListTail::Ready {
        from: from + at,
        row: row + settled,
    })
}

fn plain_items(blocks: &[TextBlock]) -> bool {
    !blocks.is_empty()
        && blocks.iter().all(|block| {
            block.spans.is_empty()
                && matches!(
                    block.kind,
                    BlockKind::ListItem {
                        ordered: None,
                        task: None,
                        level: 0
                    }
                )
        })
}

/// Where the last recognized item starts, and how many earlier items can
/// be reused. A trailing partial bullet never settles its predecessor.
fn flat_cut(src: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    let mut last = 0;
    let mut items = 0usize;
    for piece in src.split_inclusive('\n') {
        let line = piece.strip_suffix('\n').unwrap_or(piece);
        if piece == line && matches!(line, "-" | "- ") {
            return (items > 0).then_some((last, items.saturating_sub(1)));
        }
        let body = line.strip_prefix("- ")?;
        if body.len() > CUT || !markdown::plain_prose(body) {
            return None;
        }
        last = from;
        from += piece.len();
        items += 1;
    }
    (items > 0).then_some((last, items.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warm_list_starts_at_its_last_item_at_either_history_size() {
        let item = "- another ordinary item\n";
        for history in [64, 4096] {
            let mut text = item.repeat(history);
            let mut list = ListTail::default();
            let parsed = markdown::parse(&text, Role::Answer);
            list.seed(&text, &parsed.blocks, 0, 0);
            let ListTail::Ready { from, row } = list else {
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
            assert!(matches!(list, ListTail::Ready { row, .. } if row == history + 8));
        }
    }
}
