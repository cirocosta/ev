use super::*;

#[test]
fn queued_start_is_stamped_with_the_epoch_the_tap_observed() {
    let (tap, enabled, epoch, inbox) = super::tests::a_tap();
    assert!(tap.sync_enabled());
    crate::update_enabled(enabled, epoch, false);
    crate::update_enabled(enabled, epoch, true);
    tap.send(Gesture::Start);
    assert!(matches!(
        inbox.recv().unwrap(),
        Msg::Hotkey {
            gesture: Gesture::Start,
            epoch: 0
        }
    ));
}
