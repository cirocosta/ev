use super::*;

#[test]
fn close_takes_waiting_mail_and_late_posts_do_not_wake_or_remain_queued() {
    let pending = Arc::new(AtomicBool::new(false));
    let signals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::clone(&signals);
    let waker = Waker::new(
        Arc::clone(&pending),
        Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let inbox = Inbox::default();
    inbox.push(Mail::ProbeCopy("before".into()), &waker);
    assert!(inbox.waiting());
    let mut queued = inbox.close();
    assert!(matches!(queued.pop_front(), Some(Mail::ProbeCopy(text)) if text == "before"));
    assert!(!inbox.waiting());
    assert!(inbox.pop().is_none());
    pending.store(false, Ordering::Release);
    inbox.push(Mail::ProbeCopy("after".into()), &waker);
    assert_eq!(signals.load(Ordering::SeqCst), 1);
    assert!(!inbox.waiting());
    assert!(inbox.pop().is_none());
    assert!(inbox.close().is_empty());
}
