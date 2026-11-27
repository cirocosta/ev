use super::*;

#[test]
fn a_finished_profile_needs_one_listing() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("scans");
    let ps = script(
        dir.path(),
        "ps",
        &format!("echo scanned >> '{}'\nexec /bin/ps \"$@\"", log.display()),
    );
    let shell = shell(dir.path(), &answer("/go/bin"));
    assert_eq!(in_session(&shell, &ps, AMPLE).as_deref(), Some("/go/bin"));
    assert_eq!(std::fs::read_to_string(log).unwrap(), "scanned\n");
}

#[test]
fn an_exited_job_is_skipped_even_if_its_group_still_exists() {
    let own = std::process::id();
    assert_eq!(processes(&format!("{own} {own} Z+")).count(), 0);
    assert_eq!(processes(&format!("{own} {own} S+")).count(), 1);
}

#[test]
fn a_profile_job_that_forks_after_the_listing_is_collected_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let held = held(dir.path());
    let release = dir.path().join("release");
    let started = dir.path().join("started");
    let ready = dir.path().join("ready");
    for pipe in [&release, &started, &ready] {
        fifo(pipe);
    }
    // bash job control gives the worker and its late child separate groups.
    let worker = script(
        dir.path(),
        "worker",
        r#"exec bash -c '
            set -m
            echo ready > "$1"
            read -r start < "$2"
            (echo started >&3; echo ready > "$3"; sleep 2; echo escaped >&3) &
            wait' bash "$@""#,
    );
    let shell = shell(
        dir.path(),
        &format!(
            "exec 3>'{}'\nbash -c 'set -m; \"$1\" \"$2\" \"$3\" \"$4\" & read -r ready < \"$2\"; PATH=/go/bin; eval \"$5\"; wait' bash '{}' '{}' '{}' '{}' \"$4\"",
            held.pipe.display(),
            worker.display(),
            ready.display(),
            release.display(),
            started.display(),
        ),
    );
    // release the child only after the real first snapshot is in hand.
    let ps = script(
        dir.path(),
        "ps",
        &format!(
            "if mkdir '{}'; then list=$(/bin/ps \"$@\"); echo now > '{}'; read -r ready < '{}'; echo \"$list\"; else exec /bin/ps \"$@\"; fi",
            dir.path().join("listed").display(),
            release.display(),
            started.display(),
        ),
    );
    assert_eq!(in_session(&shell, &ps, AMPLE).as_deref(), Some("/go/bin"));
    assert_eq!(held.gone(), "started\n");
}
