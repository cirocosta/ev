//! Experiment-only contracts. This crate is not a workspace backend or sandbox.
use serde::Serialize;
use std::{path::Path, time::Instant};

pub const CRASH_PHASES: [&str; 11] = [
    "prepare",
    "mount",
    "populate",
    "sync",
    "unmount",
    "commit",
    "lease_attach",
    "lease_transfer",
    "readiness",
    "deletion",
    "acknowledgement",
];
pub const IMAGE: &str = "docker.io/library/alpine@sha256:21f3e19bafab57a9ff7aa9dd571dac72f868370472c10f450cc0416cc1aca553";
pub const RESOURCE_TYPE: &str = "snapshots/overlayfs";

/// Reject shared-daemon defaults and accidental unprivileged invocation.
pub fn validate_gate(enabled: Option<&str>, root: &Path, is_root: bool) -> Result<(), String> {
    if enabled != Some("1") || !is_root {
        return Err("requires EV_COW_EXPERIMENT=1 and root in a disposable Linux VM".into());
    }
    if !root.is_absolute()
        || root == Path::new("/")
        || root
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err("EV_COW_ROOT must be an absolute private fixture parent".into());
    }
    Ok(())
}

pub fn sample_count(value: Option<&str>) -> Result<usize, String> {
    let count = value
        .unwrap_or("30")
        .parse::<usize>()
        .map_err(|e| e.to_string())?;
    if !(1..=1000).contains(&count) {
        return Err("EV_COW_SAMPLES must be 1..=1000".into());
    }
    Ok(count)
}

pub fn evidence(prefix: &str, value: &impl Serialize) {
    println!(
        "{prefix} {}",
        serde_json::to_string(value).expect("serializable evidence")
    );
}

pub fn sample(phase: &str, index: usize, start: Instant) {
    evidence(
        "COW_SAMPLE",
        &serde_json::json!({"phase":phase,"sample":index,"elapsed_ns":start.elapsed().as_nanos()}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gate_is_explicit_and_has_no_shared_defaults() {
        for enabled in [None, Some("0")] {
            assert!(validate_gate(enabled, Path::new("/tmp/lab"), true).is_err());
        }
        assert!(validate_gate(Some("1"), Path::new("/tmp/lab"), false).is_err());
        for root in ["/", "relative", "/tmp/../run"] {
            assert!(validate_gate(Some("1"), Path::new(root), true).is_err());
        }
        assert!(validate_gate(Some("1"), Path::new("/tmp/lab"), true).is_ok());
    }
    #[test]
    fn samples_are_bounded() {
        assert_eq!(sample_count(None).unwrap(), 30);
        assert_eq!(sample_count(Some("1")).unwrap(), 1);
        assert_eq!(sample_count(Some("1000")).unwrap(), 1000);
        for value in ["0", "1001", "-1", "NaN"] {
            assert!(sample_count(Some(value)).is_err());
        }
    }
    #[test]
    fn cutpoints_are_unique_and_ordered() {
        let mut phases = CRASH_PHASES.to_vec();
        phases.sort_unstable();
        phases.dedup();
        assert_eq!(phases.len(), 11);
        assert_eq!(CRASH_PHASES[5], "commit");
        assert_eq!(CRASH_PHASES[10], "acknowledgement");
        assert_eq!(RESOURCE_TYPE, "snapshots/overlayfs");
    }
}
