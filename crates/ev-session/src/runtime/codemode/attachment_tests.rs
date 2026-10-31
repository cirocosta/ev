use super::*;
use codemode::AttachmentPolicy;

fn item(name: &str, size: i64) -> Attachment {
    Attachment {
        r#ref: name.into(),
        size,
        ..Attachment::default()
    }
}
fn selected(policy: AttachmentPolicy) -> Attachments {
    Attachments {
        policy,
        ..Attachments::default()
    }
}

#[test]
fn all_preserves_order_duplicates_count_bounds_and_notice() {
    for mut attachments in [Attachments::default(), selected(AttachmentPolicy::All)] {
        attachments.keep(vec![item("same", 0); MAX_ATTACHMENTS + 1]);
        assert_eq!(attachments.items, vec![item("same", 0); MAX_ATTACHMENTS]);
        assert_eq!(attachments.dropped, 1);
        assert_eq!(attachments.suppressed, 0);
        let mut text = "result".into();
        attachments.notices(&mut text);
        assert_eq!(
            text,
            format!(
                "result\n\n[ev: omitted 1 attachments; a program returns at most {MAX_ATTACHMENTS} attachments and {MAX_ATTACHMENT_BYTES} bytes]"
            )
        );
    }
}

#[test]
fn all_preserves_byte_boundaries_and_accepts_a_later_fitting_item() {
    let mut attachments = Attachments::default();
    attachments.keep(vec![
        item("exact", MAX_ATTACHMENT_BYTES),
        item("over", 1),
        item("negative", -1),
        item("zero", 0),
    ]);
    assert_eq!(
        attachments.items,
        vec![item("exact", MAX_ATTACHMENT_BYTES), item("zero", 0)]
    );
    assert_eq!(attachments.bytes, MAX_ATTACHMENT_BYTES);
    assert_eq!(attachments.dropped, 2);
}

#[test]
fn last_replaces_before_validation_and_never_substitutes_an_older_item() {
    for size in [-1, MAX_ATTACHMENT_BYTES + 1] {
        let mut attachments = selected(AttachmentPolicy::Last);
        attachments.keep(vec![item("A", 1), item("B", size)]);
        assert_eq!(attachments.items, Vec::<Attachment>::new());
        assert_eq!(attachments.bytes, 0);
        assert_eq!(attachments.dropped, 1);
        assert_eq!(attachments.suppressed, 1);
        let mut text = String::new();
        attachments.notices(&mut text);
        assert!(text.contains("omitted 1 attachments"));
        assert!(text.contains("intentionally suppressed 1"));
        assert!(text.contains("no older attachment is substituted"));
        attachments.keep(vec![item("C", 1)]);
        assert_eq!(attachments.items, vec![item("C", 1)]);
    }
}

#[test]
fn last_selects_within_a_result_and_ignores_prior_aggregate_bounds() {
    let mut attachments = selected(AttachmentPolicy::Last);
    attachments.keep(
        (0..40)
            .map(|i| item(&i.to_string(), MAX_ATTACHMENT_BYTES))
            .collect(),
    );
    attachments.keep(Vec::new());
    assert_eq!(attachments.items, vec![item("39", MAX_ATTACHMENT_BYTES)]);
    assert_eq!(attachments.bytes, MAX_ATTACHMENT_BYTES);
    assert_eq!(attachments.dropped, 0);
    assert_eq!(attachments.suppressed, 39);
    let mut text = String::new();
    attachments.notices(&mut text);
    assert!(!text.contains("omitted"));
    assert!(text.contains("intentionally suppressed 39"));
}

#[test]
fn none_suppresses_without_assessing_bounds_or_reporting_overflow() {
    let mut attachments = selected(AttachmentPolicy::None);
    let mut text = String::new();
    attachments.notices(&mut text);
    assert_eq!(text, "");
    attachments.keep(vec![
        item("A", 1),
        item("B", -1),
        item("C", MAX_ATTACHMENT_BYTES + 1),
    ]);
    attachments.notices(&mut text);
    assert_eq!(attachments.items, Vec::<Attachment>::new());
    assert_eq!(attachments.bytes, 0);
    assert_eq!(attachments.suppressed, 3);
    assert_eq!(attachments.dropped, 0);
    assert!(text.contains("attachments=none"));
    assert!(text.contains("intentionally suppressed 3"));
    assert!(!text.contains("omitted"));
}
