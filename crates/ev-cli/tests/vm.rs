//! Offline CLI contract; no model provider or personal server is used.
use std::process::Command;

#[test]
fn vm_help_and_bad_arguments_do_not_start_a_server() {
    let temp = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (vec!["vm", "--help"], 0),
        (vec!["vm"], 2),
        (vec!["vm", "unknown"], 2),
        (vec!["vm", "run"], 2),
        (vec!["vm", "status", "--remote", "other"], 2),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ev"))
            .args(&args)
            .env("EV_STATE", temp.path().join("server"))
            .env("EV_HOME", temp.path().join("home"))
            .current_dir(temp.path())
            .output()
            .unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        #[cfg(not(target_os = "linux"))]
        {
            let _ = expected;
            assert!(!output.status.success());
        }
        assert!(!temp.path().join("server").exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn vm_status_missing_state_reports_error_without_creating_it() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("missing");
    let output = Command::new(env!("CARGO_BIN_EXE_ev"))
        .args(["vm", "status", "--state"])
        .arg(&state)
        .env("EV_STATE", temp.path().join("server"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!state.exists());
    assert!(!temp.path().join("server").exists());
}
