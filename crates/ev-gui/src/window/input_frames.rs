//! input's clock grace is distinct from redundant presentation.

use std::time::Duration;

pub(super) struct InputFrames {
    pub keep_clock_running: bool,
    pub present: bool,
}

impl InputFrames {
    pub fn new(active: bool, steady_refresh: bool, age: Duration) -> Self {
        let recent = active && age < Duration::from_secs(1);
        let present = recent && !steady_refresh;
        Self {
            // restarting the display link between wheel events loses frame cadence.
            keep_clock_running: recent,
            present,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_refresh_keeps_input_clock_without_representing() {
        let demand = InputFrames::new(true, true, Duration::from_millis(500));
        assert!(demand.keep_clock_running);
        assert!(!demand.present);
    }

    #[test]
    fn variable_refresh_repeats_presentations_during_input() {
        let demand = InputFrames::new(true, false, Duration::from_millis(500));
        assert!(demand.keep_clock_running);
        assert!(demand.present);
    }

    #[test]
    fn input_grace_expires_and_inactive_windows_do_not_keep_a_clock() {
        for steady in [false, true] {
            for age in [Duration::from_secs(1), Duration::from_secs(2)] {
                let demand = InputFrames::new(true, steady, age);
                assert!(!demand.keep_clock_running);
                assert!(!demand.present);
            }
            let demand = InputFrames::new(false, steady, Duration::ZERO);
            assert!(!demand.keep_clock_running);
            assert!(!demand.present);
        }
    }
}
