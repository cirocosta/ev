//! Core X11 state fields, independent of a live connection.

pub(super) fn key_pressed(keys: &[u8; 32], code: u8) -> bool {
    let bit = usize::from(code);
    keys[bit / 8] & (1 << (bit % 8)) != 0
}

pub(super) fn split_mask(mask: u16, locks: u16, rows: u16) -> (Vec<u64>, Vec<u64>) {
    let mut buttons = Vec::new();
    let mut unmatched = Vec::new();
    for bit in 0..=15u16 {
        // XKB bits 13..14 encode the keyboard group, not held controls.
        if mask & (1 << bit) == 0 || (13..=14).contains(&bit) {
            continue;
        }
        if (8..=12).contains(&bit) {
            buttons.push(u64::from(bit - 7));
        } else if locks & (1 << bit) == 0 && rows & (1 << bit) == 0 {
            unmatched.push(u64::from(bit));
        }
    }
    (buttons, unmatched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_is_indexed_by_absolute_keycode() {
        let mut keys = [0; 32];
        for code in [50u8, 255] {
            keys[usize::from(code) / 8] |= 1 << (code % 8);
        }
        assert!(key_pressed(&keys, 50));
        assert!(!key_pressed(&keys, 58));
        assert!(key_pressed(&keys, 255));
    }

    #[test]
    fn pointer_mask_separates_buttons_modifiers_and_keyboard_group() {
        for group in [0, 1 << 13, 1 << 14, 3 << 13] {
            assert_eq!(
                split_mask(group | (1 << 8) | (1 << 12), 0, 0),
                (vec![1, 5], vec![])
            );
        }
        assert_eq!(split_mask(1 << 15, 0, 0), (vec![], vec![15]));
        assert_eq!(split_mask(1, 0, 0), (vec![], vec![0]));
        assert_eq!(split_mask(1 | (1 << 9), 0, 1), (vec![2], vec![]));
        assert_eq!(split_mask(1 << 1, 1 << 1, 0), (vec![], vec![]));
    }
}
