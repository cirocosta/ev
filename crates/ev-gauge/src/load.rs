//! The load gate and the machine's identity.

use std::time::Duration;

use crate::cpu;

/// A 1-minute load average above this makes timings unreliable.
pub(crate) const HIGH_LOAD: f64 = 4.0;
/// How long to wait for the load to fall.
pub(crate) const MAX_WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_secs(1);

/// The load when the gate closed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Gate {
    pub load: Option<f64>,
    pub high: bool,
}

/// Waits up to `max_wait` for `read` to report a load at or below
/// `HIGH_LOAD`, polling each second through `sleep`. Unreadable load
/// counts as calm.
pub(crate) fn settle(
    mut read: impl FnMut() -> Option<f64>,
    mut sleep: impl FnMut(Duration),
    max_wait: Duration,
) -> Gate {
    let mut waited = Duration::ZERO;
    loop {
        let load = read();
        let high = load.is_some_and(|l| l > HIGH_LOAD);
        if !high || waited >= max_wait {
            return Gate { load, high };
        }
        sleep(POLL);
        waited += POLL;
    }
}

/// Waits on the real load average and the real clock.
pub(crate) fn wait_for_calm() -> Gate {
    let mut announced = false;
    settle(
        cpu::load_average,
        |d| {
            if !announced {
                eprintln!(
                    "load is above {HIGH_LOAD}: waiting up to {}s",
                    MAX_WAIT.as_secs()
                );
                announced = true;
            }
            std::thread::sleep(d);
        },
        MAX_WAIT,
    )
}

/// The CPU brand, or "unknown".
pub(crate) fn machine() -> String {
    brand()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(target_os = "macos")]
fn brand() -> Option<String> {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "linux")]
fn brand() -> Option<String> {
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("model name"))?;
    Some(line.split_once(':')?.1.trim().to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn brand() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calm_machine_does_not_wait() {
        let mut slept = 0;
        let gate = settle(|| Some(1.0), |_| slept += 1, MAX_WAIT);
        assert_eq!(
            gate,
            Gate {
                load: Some(1.0),
                high: false
            }
        );
        assert_eq!(slept, 0);
    }

    #[test]
    fn waits_until_load_falls() {
        let mut loads = vec![5.0, 4.5, 3.0].into_iter();
        let mut slept = 0;
        let gate = settle(|| loads.next(), |_| slept += 1, MAX_WAIT);
        assert_eq!(
            gate,
            Gate {
                load: Some(3.0),
                high: false
            }
        );
        assert_eq!(slept, 2);
    }

    #[test]
    fn gives_up_after_the_limit() {
        let mut slept = 0;
        let gate = settle(|| Some(9.0), |_| slept += 1, Duration::from_secs(3));
        assert_eq!(
            gate,
            Gate {
                load: Some(9.0),
                high: true
            }
        );
        assert_eq!(slept, 3);
    }

    #[test]
    fn unreadable_load_is_calm() {
        assert!(!settle(|| None, |_| {}, MAX_WAIT).high);
    }
}
