use super::*;

#[test]
fn the_first_launch_can_return_while_profile_cleanup_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("login-path");
    shell(dir.path(), &answer("/go/bin"));
    let entered = dir.path().join("entered");
    let release = dir.path().join("release");
    script(
        dir.path(),
        "ps",
        &format!(
            "touch '{}'; while [ ! -e '{}' ]; do /bin/sleep 0.01; done; exec /bin/ps \"$@\"",
            entered.display(),
            release.display(),
        ),
    );
    std::thread::scope(|scope| {
        let (child_tx, child_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let root = dir.path();
        let cache = &cache;
        scope.spawn(move || {
            let answer = resolve(cache, AMPLE.answer, |pipe| {
                let child = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "login_path::tests::session_leader",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env("EV_LOGIN_PATH_TEST_REFRESH", root)
                    .stdout(Stdio::null())
                    .stderr(pipe)
                    .spawn()
                    .unwrap();
                child_tx.send(child).unwrap();
            });
            let _ = tx.send(answer);
        });
        let mut child = child_rx.recv_timeout(AMPLE.answer).unwrap();
        let timeout = Instant::now() + Duration::from_secs(20);
        while !entered.exists() && Instant::now() < timeout {
            std::thread::sleep(Duration::from_millis(10));
        }
        let early = rx.recv_timeout(Duration::from_secs(3));
        let held = child.try_wait().unwrap().is_none() && entered.exists();
        fs::write(&release, b"").unwrap();
        assert!(child.wait().unwrap().success());
        assert!(held);
        assert_eq!(early.unwrap().as_deref(), Some("/go/bin"));
    });
}

#[test]
fn a_stopped_signal_helper_is_reaped_at_the_cleanup_deadline() {
    let mut fixture = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "login_path::tests::cleanup::stopped_helper_fixture",
            "--ignored",
        ])
        .env("EV_TEST_STOPPED_HELPER", "1")
        .process_group(0)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = fixture.try_wait().unwrap() {
            assert!(status.success(), "stopped helper fixture {status}");
            return;
        }
        if Instant::now() >= deadline {
            // the unreaped fixture owns this group, including its stopped helper.
            rustix::process::kill_process_group(Pid::from_child(&fixture), Signal::KILL).unwrap();
            fixture.wait().unwrap();
            panic!("stopped helper fixture exceeded its deadline");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "runs in a private process group under a watchdog"]
fn stopped_helper_fixture() {
    use rustix::process::{WaitOptions, kill_process, waitpid};
    if std::env::var_os("EV_TEST_STOPPED_HELPER").is_none() {
        return;
    }
    let (done, held) = io::pipe().unwrap();
    let helper = Command::new("/bin/sleep")
        .arg("10")
        .stdout(held)
        .spawn()
        .unwrap();
    let pid = Pid::from_child(&helper);
    kill_process(pid, Signal::STOP).unwrap();
    let (_, status) = waitpid(Some(pid), WaitOptions::UNTRACED).unwrap().unwrap();
    assert!(status.stopped());
    // the fixture is already stopped when its cleanup budget begins.
    let start = Instant::now();
    let budget = Duration::from_millis(100);
    reap_helper(helper, done, start + budget);
    let elapsed = start.elapsed();
    assert!(
        elapsed >= budget && elapsed < Duration::from_secs(3),
        "{elapsed:?}"
    );
    assert!(matches!(
        waitpid(Some(pid), WaitOptions::NOHANG),
        Err(rustix::io::Errno::CHILD)
    ));
}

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
fn a_stale_listing_cannot_signal_another_sessions_group() {
    let dir = tempfile::tempdir().unwrap();
    let mut sentinel = Command::new("/bin/sleep")
        .arg("10")
        .process_group(0)
        .spawn()
        .unwrap();
    // pair the private refresh PID with the test's separate sentinel group.
    let ps = script(
        dir.path(),
        "ps",
        &format!("echo \"$PPID {} S\"", sentinel.id()),
    );
    let shell = shell(dir.path(), &answer("/go/bin"));
    let path = in_session(&shell, &ps, AMPLE);
    let survived = sentinel.try_wait().unwrap().is_none();
    let _ = sentinel.kill();
    let _ = sentinel.wait();
    assert_eq!(path.as_deref(), Some("/go/bin"));
    assert!(survived);
}

#[test]
fn a_group_from_another_session_cannot_be_joined_for_cleanup() {
    // Exercise the final membership check even if a group was replaced
    // after the refresh validated the listing.
    let mut sentinel = Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let fixture = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "login_path::tests::cleanup::foreign_group_fixture",
            "--ignored",
        ])
        .env("EV_TEST_FOREIGN_GROUP", sentinel.id().to_string())
        .output();
    let survived = sentinel.try_wait().unwrap().is_none();
    let _ = sentinel.kill();
    sentinel.wait().unwrap();
    let output = fixture.unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(survived);
}

#[test]
#[ignore = "invoked in a private session by the foreign group test"]
fn foreign_group_fixture() {
    let Ok(group) = std::env::var("EV_TEST_FOREIGN_GROUP") else {
        return;
    };
    let group = Pid::from_raw(group.parse().unwrap()).unwrap();
    let own = rustix::process::setsid().unwrap();
    assert_ne!(rustix::process::getsid(Some(group)).unwrap(), own);
    kill_job(group, Instant::now() + Duration::from_secs(2));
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
