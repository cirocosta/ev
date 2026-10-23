use super::*;

fn assert_lines(buffer: &Buffer) {
    let starts: Vec<_> = std::iter::once(0)
        .chain(buffer.text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    assert_eq!(buffer.lines, starts);
}

fn payload(buffer: &Buffer) -> usize {
    buffer
        .undo
        .iter()
        .flat_map(|step| &step.patches)
        .flat_map(|patch| &patch.edits)
        .map(|edit| edit.removed.len() + edit.inserted.len())
        .sum()
}

#[test]
fn batch_replacements_match_individual_edits_and_round_trip() {
    let original = "ab😀\r\n\tc\u{301}\nxyz\n".repeat(8);
    let boundaries: Vec<_> = original
        .char_indices()
        .map(|(at, _)| at)
        .chain([original.len()])
        .collect();
    let mut seed = 73_u64;
    for replacement in ["", "z", "é", "x\n\r\n"] {
        for _ in 0..100 {
            let mut points = [0; 6];
            for point in &mut points {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                *point = boundaries[(seed >> 32) as usize % boundaries.len()];
            }
            points.sort_unstable();
            let ranges: Vec<_> = points
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| p[0]..p[1])
                .collect();
            let mut expected = original.clone();
            for range in ranges.iter().rev() {
                expected.replace_range(range.clone(), replacement);
            }
            let mut buffer = Buffer::new(original.clone());
            buffer.enter();
            buffer.splice_many(&ranges, replacement);
            buffer.escape();
            assert_eq!(buffer.text, expected, "{ranges:?} -> {replacement:?}");
            assert_lines(&buffer);
            assert_eq!(buffer.undo.len(), usize::from(expected != original));
            buffer.undo(false);
            assert_eq!(buffer.text, original);
            assert_lines(&buffer);
            buffer.undo(true);
            assert_eq!(buffer.text, expected);
            assert_lines(&buffer);
        }
    }
}

#[test]
fn touching_deletions_restore_in_original_order() {
    let mut buffer = Buffer::new("a😀éb".into());
    buffer.splice_many(&[0..1, 1..5, 5..7], "");
    assert_eq!(buffer.text, "b");
    buffer.undo(false);
    assert_eq!(buffer.text, "a😀éb");
    buffer.undo(true);
    assert_eq!(buffer.text, "b");
}

#[test]
fn cancelling_batch_does_not_touch_revision_or_redo() {
    let mut buffer = Buffer::new("aa".into());
    buffer.command("x");
    buffer.undo(false);
    let revision = buffer.revision;
    buffer.splice_many(&[0..0, 0..2], "a");
    assert_eq!(buffer.text, "aa");
    assert_eq!(buffer.revision, revision);
    assert!(buffer.undo.is_empty());
    buffer.undo(true);
    assert_eq!(buffer.text, "a");
}

#[test]
fn cancelled_multirow_change_preserves_redo() {
    for newline in ["\n", "\r\n"] {
        let original = format!("abc{newline}abc{newline}abc");
        let mut buffer = Buffer::new(original.clone());
        buffer.command("x");
        buffer.undo(false);
        buffer.command("ctrl-v");
        buffer.command("G");
        buffer.command("c");
        buffer.splice(0..0, "a");
        buffer.cursor = 1;
        buffer.escape();
        assert_eq!(buffer.text, original);
        assert!(buffer.undo.is_empty());
        buffer.undo(true);
        assert_eq!(buffer.text, format!("bc{newline}abc{newline}abc"));
        assert_lines(&buffer);
    }
}

#[test]
fn erased_replacement_still_keeps_block_deletion() {
    let mut buffer = Buffer::new("abc\nabc\nabc".into());
    buffer.command("ctrl-v");
    buffer.command("G");
    buffer.command("c");
    buffer.splice(0..0, "X");
    buffer.splice(0..1, "");
    buffer.escape();
    assert_eq!(buffer.text, "bc\nbc\nbc");
    assert_eq!(buffer.undo.len(), 1);
    buffer.undo(false);
    assert_eq!(buffer.text, "abc\nabc\nabc");
    buffer.undo(true);
    assert_eq!(buffer.text, "bc\nbc\nbc");
}

#[test]
fn empty_first_row_remains_the_insertion_and_cursor_anchor() {
    let mut buffer = Buffer::new("\nabc\nabc".into());
    buffer.command("ctrl-v");
    buffer.command("G");
    buffer.command("c");
    assert_eq!(buffer.cursor, 0);
    buffer.splice(0..0, "N");
    buffer.cursor = 1;
    buffer.escape();
    assert_eq!((buffer.text.as_str(), buffer.cursor), ("N\nNbc\nNbc", 0));
    buffer.undo(false);
    assert_eq!((buffer.text.as_str(), buffer.cursor), ("\nabc\nabc", 0));
    buffer.undo(true);
    assert_eq!((buffer.text.as_str(), buffer.cursor), ("N\nNbc\nNbc", 0));
    assert_lines(&buffer);
}

#[test]
fn tall_narrow_changes_keep_only_changed_bytes_in_history() {
    let rows = 512;
    let steps = 20;
    let original = format!("{}\r\n", "a".repeat(128)).repeat(rows);
    let mut buffer = Buffer::new(original.clone());
    for _ in 0..steps {
        buffer.command("g");
        buffer.command("g");
        buffer.command("ctrl-v");
        buffer.command("G");
        // stop above the empty row after the final newline.
        buffer.command("k");
        buffer.command("c");
        buffer.splice(0..0, "NEW");
        buffer.cursor = 3;
        buffer.escape();
    }
    assert_eq!(buffer.undo.len(), steps);
    assert_eq!(payload(&buffer), rows * 4 * steps);
    assert_lines(&buffer);
    for _ in 0..steps {
        buffer.undo(false);
        assert_lines(&buffer);
    }
    assert_eq!(buffer.text, original);
}
