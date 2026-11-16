use super::*;
use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[test]
fn off_between_posts_stops_insertions_and_backspaces() {
    for edit in [
        Edit {
            backspaces: 8,
            insert: "tail",
        },
        Edit {
            backspaces: 0,
            insert: &"x".repeat(100),
        },
    ] {
        let enabled = AtomicBool::new(true);
        let posts = RefCell::new(Vec::new());
        let applied = apply_while(
            &edit,
            || enabled.load(Ordering::SeqCst),
            |key, text| {
                posts.borrow_mut().push((key, text.to_vec()));
                if posts.borrow().len() == 2 {
                    enabled.store(false, Ordering::SeqCst);
                }
                true
            },
        );
        assert!(!applied);
        assert_eq!(posts.borrow().len(), 2, "no next post after revocation");
    }
}

#[test]
fn off_on_between_posts_does_not_resume_an_old_revision() {
    let epoch = AtomicU64::new(0);
    let posts = RefCell::new(0);
    assert!(!apply_while(
        &Edit {
            backspaces: 10,
            insert: ""
        },
        || epoch.load(Ordering::SeqCst) == 0,
        |_, _| {
            *posts.borrow_mut() += 1;
            if *posts.borrow() == 2 {
                epoch.store(2, Ordering::SeqCst);
            }
            true
        }
    ));
    assert_eq!(*posts.borrow(), 2);
}

#[test]
fn unchanged_policy_preserves_grapheme_revision_and_newline_normalization() {
    let wanted = single_line("ok cafe\u{301}\nnext 👍🏽");
    let edit = diff("ok cat", &wanted);
    let mut deletions = 0;
    let mut inserted = Vec::new();
    assert!(apply_while(
        &edit,
        || true,
        |key, text| {
            if key == sys::KEY_DELETE {
                deletions += 1;
            } else {
                inserted.extend_from_slice(text);
            }
            true
        }
    ));
    assert_eq!(deletions, 1);
    assert_eq!(String::from_utf16(&inserted).unwrap(), "fe\u{301} next 👍🏽");
}

#[test]
fn partial_revision_keeps_the_ledger_uncommitted_and_stops_posting() {
    let enabled = AtomicBool::new(true);
    let mut ledger = "abcdef".to_owned();
    let mut field = ledger.clone();
    let mut posts = 0;
    assert!(!revise(
        &mut ledger,
        "replacement",
        || enabled.load(Ordering::SeqCst),
        |key, text| {
            posts += 1;
            assert_eq!(key, sys::KEY_DELETE);
            assert_eq!(text, [0_u16; 0]);
            field.pop();
            if posts == 2 {
                enabled.store(false, Ordering::SeqCst);
            }
            true
        }
    ));
    assert_eq!(posts, 2);
    assert_eq!(
        field, "abcd",
        "policy abort leaves the partial external effect"
    );
    assert_eq!(
        ledger, "abcdef",
        "a rejected revision is not a complete new span"
    );
}

#[test]
fn stable_span_can_still_be_erased_by_explicit_escape() {
    let mut ledger = "👍🏽 cafe\u{301}".to_owned();
    let mut deletions = 0;
    assert!(revise(
        &mut ledger,
        "",
        || true,
        |key, text| {
            assert_eq!(key, sys::KEY_DELETE);
            assert_eq!(text, [0_u16; 0]);
            deletions += 1;
            true
        }
    ));
    assert_eq!(deletions, 6);
    assert_eq!(ledger, "");
}
