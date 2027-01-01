use super::*;

#[test]
fn only_a_lone_ampersand_backgrounds() {
    for (command, background) in [
        ("sleep 30 &", true),
        ("a & b", true),
        ("sleep 1&", true),
        ("a && b", false),
        ("make 2>&1", false),
        ("make &> log", false),
        ("make |& tee log", false),
        ("true", false),
    ] {
        assert_eq!(backgrounds(command), background, "{command}");
    }
}
#[test]
fn failure_output_recognition_is_bounded_and_survives_chunk_boundaries() {
    for text in [
        "error[E0308]: mismatch\n",
        "  test result: FAILED\n",
        "\t--- FAIL: TestExample\n",
        "Traceback (most recent call last):\n",
        "thread 'expected' panicked at fixture.rs:1\n",
        "error: could not compile `x` (lib) due to 1 previous error\n",
        "noise: error[E0308]\nerr\nerrors\nerror[E0308]: mismatch\n",
        // a line that starts like a failure and is none, then one that
        // is, on a last line with no end.
        "test result: ok\ntest result: FAILED",
        "thread 'main' slept\n\"thread 'a' panicked at x.rs\"\nthread 'b' panicked at",
        "Traceback (most\r\n\n  \n--- FAIL: TestExample",
    ] {
        let mut bytes = FailureOutput::default();
        text.bytes().for_each(|byte| bytes.read(&[byte]));
        assert!(bytes.seen, "{text:?}");
        for split in 0..=text.len() {
            let mut diagnostic = FailureOutput::default();
            diagnostic.read(&text.as_bytes()[..split]);
            diagnostic.read(&text.as_bytes()[split..]);
            assert!(diagnostic.seen, "{text:?} split at {split}");
        }
    }
    // a search over sources quotes the words without a panic having happened.
    for text in [
        "src/x.rs:3:    panic!(\"panicked at\");\n",
        "grep: panicked at\n",
        "\"thread 'main' panicked at x.rs:1\"\n> thread 'main' panicked at x.rs:1",
        "thread 'main' slept\npanicked at\nerror: could not\ntest result: FAIL\nED",
    ] {
        let mut bytes = FailureOutput::default();
        text.bytes().for_each(|byte| bytes.read(&[byte]));
        assert!(!bytes.seen, "{text:?}");
        for split in 0..=text.len() {
            let mut diagnostic = FailureOutput::default();
            diagnostic.read(&text.as_bytes()[..split]);
            diagnostic.read(&text.as_bytes()[split..]);
            assert!(!diagnostic.seen, "{text:?} split at {split}");
        }
    }
    let mut diagnostic = FailureOutput::default();
    for _ in 0..1000 {
        diagnostic.read(b" ");
    }
    diagnostic.read(b"test result: FAI");
    assert!(!diagnostic.seen);
    diagnostic.read(b"LED");
    assert!(diagnostic.seen);
    let mut clean = FailureOutput::default();
    for _ in 0..1000 {
        clean.read(b"arbitrary text error[E0308]: a quoted example ");
        assert!(clean.prefix.len() <= 32);
    }
    assert!(!clean.seen);
    clean.read(b"\n--- FAIL: real line prefix");
    assert!(clean.seen);
}

#[test]
fn only_an_unfinished_character_is_cut() {
    let crab = "🦀".as_bytes();
    for (bytes, cut) in [
        (&b"ascii"[..], None),
        (crab, None),
        (&crab[..1], Some(0)),
        (&crab[..3], Some(0)),
        (&[b'a', crab[0], crab[1]][..], Some(1)),
        (&[0xff][..], None),
        (&[0x80, 0x80, 0x80][..], None),
        (&[0xe0, 0x41][..], None),
        (&[][..], None),
    ] {
        assert_eq!(cut_character(bytes), cut, "{bytes:?}");
    }
}
#[test]
fn lifecycle_waitid_error_is_unknown_not_a_signal_exit() {
    assert!(wait_exit(Pid::this()).is_err());
}

fn tracked(sink: impl Fn(ShellLifecycle) -> Result<()> + Send + Sync + 'static) -> Manager {
    let mut manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    manager.set_lifecycle_sink(Arc::new(sink));
    manager
}
#[test]
fn lifecycle_exit_is_autonomous_ordered_and_duration_is_frozen() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    let manager = tracked(move |event| {
        recorded.lock().unwrap().push(event);
        Ok(())
    });
    let cancel = AtomicBool::new(false);
    for _ in 0..20 {
        manager
            .run_with_call(
                "exit 7",
                Path::new("/"),
                Duration::ZERO,
                &cancel,
                "origin",
                false,
            )
            .unwrap();
        // no poll causes publication: wait solely on the recording sink.
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let events = events.lock().unwrap();
            if events.len() % 2 == 0 {
                break;
            }
            assert!(Instant::now() < until);
            drop(events);
            thread::sleep(Duration::from_millis(2));
        }
    }
    let records = events.lock().unwrap().clone();
    assert_eq!(records.len(), 40);
    for [start, exit] in records.as_chunks::<2>().0 {
        assert_eq!(start.id, exit.id);
        assert!(matches!(&start.phase, ShellPhase::Started { call_id, .. } if call_id == "origin"));
        assert!(matches!(
            exit.phase,
            ShellPhase::Exited { exit_code: 7, .. }
        ));
    }
    let id = &records[0].id;
    let first = manager.poll(id, Duration::ZERO, &cancel).unwrap();
    thread::sleep(Duration::from_millis(100));
    let later = manager.poll(id, Duration::ZERO, &cancel).unwrap();
    assert_eq!(first.elapsed, later.elapsed);
    let ShellPhase::Exited { duration_ms, .. } = records[1].phase else {
        panic!()
    };
    assert_eq!(u128::from(duration_ms), first.elapsed.as_millis());
}
#[test]
fn lifecycle_failed_explicit_stop_rejects_signal_but_cleanup_still_runs() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    let manager = tracked(move |event| {
        recorded.lock().unwrap().push(event.clone());
        if matches!(event.phase, ShellPhase::StopRequested { .. }) {
            return Err(ToolError("disk failed".into()));
        }
        Ok(())
    });
    let cancel = AtomicBool::new(false);
    let id = manager
        .run("sleep 30", Path::new("/"), Duration::ZERO, &cancel)
        .unwrap()
        .id;
    assert!(manager.stop(&id, true, &cancel).is_err());
    assert!(manager.get(&id).unwrap().running());
    manager.close();
    assert!(!manager.get(&id).unwrap().running());
    let events = events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.phase, ShellPhase::Exited { exit_code, .. } if exit_code < 0))
    );
}
#[test]
fn explicit_stop_honors_cancellation_during_term_grace() {
    fn wait_for(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !path.exists() {
            assert!(Instant::now() < deadline, "waiting for {path:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    for should_cancel in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let manager = tracked(|_| Ok(()));
        let cancel = AtomicBool::new(false);
        let id = manager
            .run(
                "trap 'touch stopping; sleep 1; touch late; exit 0' TERM; \
                     touch ready; while :; do sleep 0.01; done",
                dir.path(),
                Duration::ZERO,
                &cancel,
            )
            .unwrap()
            .id;
        wait_for(&dir.path().join("ready"));
        thread::scope(|scope| {
            if should_cancel {
                scope.spawn(|| {
                    wait_for(&dir.path().join("stopping"));
                    cancel.store(true, Ordering::Release);
                    manager.wake();
                });
            }
            manager.stop(&id, false, &cancel).unwrap();
        });
        assert_eq!(dir.path().join("late").exists(), !should_cancel);
    }
}

#[test]
fn lifecycle_sink_failure_can_reenter_wake_without_deadlocking_cleanup() {
    let manager: Arc<Manager> = Arc::new_cyclic(|weak: &std::sync::Weak<Manager>| {
        let weak = weak.clone();
        tracked(move |_event| {
            weak.upgrade().unwrap().wake();
            Err(ToolError("journal failed".into()))
        })
    });
    let result = manager.run(
        "sleep 30",
        Path::new("/"),
        Duration::ZERO,
        &AtomicBool::new(false),
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("effects may have occurred")
    );
    assert!(!manager.list()[0].running);
    assert_eq!(manager.running_count(), 0);
    manager.close();
}

#[test]
fn running_count_does_not_wait_for_registry_or_output_state() {
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let observed = manager
        .run(
            "sleep 30",
            Path::new("/"),
            Duration::ZERO,
            &AtomicBool::new(false),
        )
        .unwrap();
    let process = manager.get(&observed.id).unwrap();
    let state = lock(&process.state.0);
    let registry = lock(&manager.registry);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (count_tx, count_rx) = std::sync::mpsc::channel();
    let count = thread::scope(|scope| {
        scope.spawn(|| {
            started_tx.send(()).unwrap();
            count_tx.send(manager.running_count()).unwrap();
        });
        started_rx.recv().unwrap();
        let count = count_rx.recv_timeout(Duration::from_secs(2));
        // always release both locks before the worker is joined, even on failure.
        drop(registry);
        drop(state);
        count
    });
    manager.close();
    assert_eq!(count, Ok(1));
    assert_eq!(manager.running_count(), 0);
}

#[test]
fn running_count_tracks_admission_and_lifecycle_settlement() {
    let observations = Arc::new(Mutex::new(Vec::new()));
    let manager: Arc<Manager> = Arc::new_cyclic(|weak: &std::sync::Weak<Manager>| {
        let weak = weak.clone();
        let observations = observations.clone();
        tracked(move |_| {
            lock(&observations).push(weak.upgrade().unwrap().running_count());
            Ok(())
        })
    });
    let cancel = AtomicBool::new(false);
    let root = tempfile::tempdir().unwrap();
    assert!(
        manager
            .run(
                "true",
                &root.path().join("missing"),
                Duration::ZERO,
                &cancel
            )
            .is_err()
    );
    assert_eq!(manager.running_count(), 0);
    for _ in 0..MAX_RETAINED + 2 {
        let result = manager
            .run("exit 7", Path::new("/"), Duration::from_secs(5), &cancel)
            .unwrap();
        assert!(!result.running);
        assert_eq!(manager.running_count(), 0);
    }
    assert_eq!(manager.list().len(), MAX_RETAINED);
    assert_eq!(*lock(&observations), vec![1; 2 * (MAX_RETAINED + 2)]);
}

#[test]
fn running_count_skips_shells_that_ended() {
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let cancel = AtomicBool::new(false);
    // only the command that ends is waited for.
    for (command, wait) in [("sleep 30", 0), ("true", 5), ("sleep 30", 0)] {
        manager
            .run(command, Path::new("/"), Duration::from_secs(wait), &cancel)
            .unwrap();
    }
    let running = |list: Vec<Info>| list.iter().filter(|shell| shell.running).count();
    assert_eq!(manager.list().len(), 3);
    assert_eq!(manager.running_count(), 2);
    assert_eq!(manager.running_count(), running(manager.list()));
    manager.close();
    assert_eq!(manager.running_count(), 0);
}

#[test]
fn shell_wait_preserves_output_on_a_busy_sibling_and_mid_wait_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let cancelled = AtomicBool::new(false);
    let start = |body: &str| {
        manager
            .run(
                &format!("while [ ! -f start ]; do sleep .01; done; {body}"),
                dir.path(),
                Duration::ZERO,
                &cancelled,
            )
            .unwrap()
            .id
    };
    let ids = [
        start("printf first"),
        start("printf second; while [ ! -f done ]; do sleep .01; done"),
    ];
    std::fs::write(dir.path().join("start"), "").unwrap();
    let first = manager.get(&ids[0]).unwrap();
    let second = manager.get(&ids[1]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(
        first
            .await_state(deadline, &cancelled, true)
            .ended
            .is_some()
    );
    let held = lock(&second.observation);
    assert!(
        manager
            .wait(&ids, Duration::ZERO, &cancelled)
            .unwrap_err()
            .0
            .contains("being observed")
    );
    drop(held);
    std::thread::scope(|scope| {
        let refs = Arc::strong_count(&second);
        let waiting = scope.spawn(|| manager.wait(&ids, Duration::from_secs(10), &cancelled));
        while Arc::strong_count(&second) <= refs {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        cancelled.store(true, Ordering::Release);
        manager.wake();
        assert!(
            waiting
                .join()
                .unwrap()
                .unwrap_err()
                .0
                .contains("interrupted")
        );
    });
    assert_eq!(manager.running_count(), 1);
    std::fs::write(dir.path().join("done"), "").unwrap();
    let rows = manager
        .wait(&ids, Duration::from_secs(5), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(rows[0].output, "first");
    assert_eq!(rows[1].output, "second");
    assert!(rows.iter().all(|r| r.exit_code == Some(0)));
    manager.close();
}

#[test]
fn shell_wait_counts_the_gap_in_a_flooded_buffer_only_once() {
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let observed = manager
        .run(
            r"head -c 2097152 /dev/zero | tr '\0' x",
            Path::new("/"),
            Duration::from_secs(10),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(observed.truncated);
    let rows = vec![observed; 4];
    let data = crate::cap::shell_wait(&rows, 0, false, crate::Returns::Data)
        .unwrap()
        .data
        .unwrap();
    for row in data["results"].as_array().unwrap() {
        let text = row["output"].as_str().unwrap();
        let (head, gap) = text.split_once("\n[").unwrap();
        let (count, tail) = gap.split_once(" bytes omitted]\n").unwrap();
        assert_eq!(text.matches("bytes omitted").count(), 1);
        assert_eq!(
            head.len() + count.parse::<usize>().unwrap() + tail.len(),
            2 << 20
        );
    }
    manager.close();
}

#[test]
fn flooded_buffer_keeps_the_latest_output() {
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let observed = manager
        .run(
            "head -c 3200000 /dev/zero | tr '\\0' x; printf END",
            Path::new("/"),
            Duration::from_secs(10),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(!observed.running);
    assert!(observed.truncated);
    let marker = format!("\n[{} bytes omitted]\n", 3_200_003 - MAX_BUFFERED);
    assert_eq!(observed.output.len(), MAX_BUFFERED + marker.len());
    assert!(observed.output.contains(&marker));
    assert!(observed.output.ends_with("xxxEND"));
    assert_eq!(observed.facts().output_bytes, 3_200_003);
    manager.close();
}

#[test]
fn unread_output_of_an_exited_shell_keeps_it_unsettled() {
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let cancel = AtomicBool::new(false);
    let id = manager
        .run(
            "sleep 0.2; printf unread",
            Path::new("/"),
            Duration::ZERO,
            &cancel,
        )
        .unwrap()
        .id;
    let process = manager.get(&id).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while process.running() || process.state.0.lock().unwrap().output_end == OutputEnd::Pending {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!manager.settled());
    let observed = manager.poll(&id, Duration::ZERO, &cancel).unwrap();
    assert_eq!(observed.output, "unread");
    assert!(manager.settled());
    manager.close();
}

#[test]
fn flooded_buffer_keeps_the_first_output_and_counts_all_of_it() {
    let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let observed = manager
        .run(
            "seq 1 300000",
            Path::new("/"),
            Duration::from_secs(30),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(!observed.running);
    assert!(observed.truncated);
    assert!(observed.output.starts_with("1\n2\n3\n"));
    assert!(observed.output.ends_with("299999\n300000\n"));
    assert!(observed.output.len() <= MAX_BUFFERED + 64);
    let facts = observed.facts();
    assert_eq!(facts.output_bytes, 1_988_895);
    assert_eq!(facts.output_lines, 300_000);
    let omitted = 1_988_895 - (MAX_BUFFERED as u64);
    assert!(
        observed
            .output
            .contains(&format!("\n[{omitted} bytes omitted]\n"))
    );
    manager.close();
}

fn completed_process(command: &str) -> Process {
    let environment = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let process = Process::spawn("fixture".into(), command, Path::new("/"), &environment).unwrap();
    let observed = process.observe(Duration::from_secs(2), &AtomicBool::new(false), false);
    assert_eq!(observed.exit_code, Some(7));
    assert!(observed.output.contains("done"));
    process
}

fn await_waiter(process: &Process) {
    let until = Instant::now() + Duration::from_secs(2);
    while !process.threads.lock().unwrap()[1].is_finished() {
        assert!(
            Instant::now() < until,
            "completed shell retained its waiter thread"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn completed_waiter_exits_before_cleanup_and_leader_is_reaped_after_stop() {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    let process = completed_process("printf done; exit 7");
    await_waiter(&process);
    let pid = rustix::process::Pid::from_raw(process.pid.as_raw()).unwrap();
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    assert!(waitid(WaitId::Pid(pid), options).unwrap().is_some());
    process.stop(false);
    process.stop(true);
    assert!(matches!(
        waitid(WaitId::Pid(pid), options),
        Err(rustix::io::Errno::CHILD)
    ));
}

#[test]
fn completed_waiter_exits_even_when_descendant_holds_output() {
    let process = completed_process("sleep 30 & printf done; exit 7");
    await_waiter(&process);
    assert!(!process.threads.lock().unwrap()[0].is_finished());
    let start = Instant::now();
    process.stop(true);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(process.threads.lock().unwrap().is_empty());
}

#[test]
#[ignore = "manual completed-shell resource comparison"]
fn bench_retained_completed_shell_threads() {
    for count in [1, 8, 32] {
        let mut times = Vec::new();
        let processes: Vec<_> = (0..count)
            .map(|_| {
                let start = Instant::now();
                let process = completed_process("printf done; exit 7");
                times.push(start.elapsed());
                process
            })
            .collect();
        // observe has seen EOF; allow the reader to return before counting.
        let until = Instant::now() + Duration::from_secs(2);
        while processes
            .iter()
            .any(|p| !p.threads.lock().unwrap()[0].is_finished())
        {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(20));
        let waiters = processes
            .iter()
            .filter(|p| !p.threads.lock().unwrap()[1].is_finished())
            .count();
        times.sort();
        let cleanup = Instant::now();
        drop(processes);
        println!(
            "retained_shells={count} live_waiters={waiters} run_p50_us={} run_p95_us={} cleanup_us={}",
            times[times.len() / 2].as_micros(),
            times[times.len() * 95 / 100].as_micros(),
            cleanup.elapsed().as_micros()
        );
    }
}

#[test]
fn a_wake_ends_an_observation_cancelled_while_it_waits() {
    let environment: BTreeMap<String, String> =
        [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into();
    let manager = Manager::new(environment);
    let cancelled = AtomicBool::new(false);
    let id = manager
        .run("sleep 5", Path::new("/"), Duration::ZERO, &cancelled)
        .unwrap()
        .id;
    let took = thread::scope(|scope| {
        let observer = scope.spawn(|| {
            let begun = Instant::now();
            manager
                .poll(&id, Duration::from_secs(5), &cancelled)
                .unwrap();
            begun.elapsed()
        });
        thread::sleep(Duration::from_millis(50));
        cancelled.store(true, Ordering::Release);
        manager.wake();
        observer.join().unwrap()
    });
    // without the wake it would wait for its recheck.
    assert!(took < OBSERVATION_RECHECK, "{took:?}");
    manager.close();
}
#[test]
fn programs_resolve_through_the_child_path_as_execvp_does() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    for dir in ["plain", "tools", "work/bin"] {
        std::fs::create_dir_all(root.path().join(dir)).unwrap();
    }
    std::fs::write(root.path().join("plain/bash"), "not executable").unwrap();
    for exe in ["tools/bash", "work/bin/bash", "work/bash"] {
        let path = root.path().join(exe);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let work = root.path().join("work");
    let env = |path: String| BTreeMap::from([("PATH".to_string(), path)]);
    let plain = root.path().join("plain").display().to_string();
    let tools = root.path().join("tools").display().to_string();
    // a file that is not executable is passed over, as a missing directory is.
    assert_eq!(
        program("bash", &work, &env(format!("/missing:{plain}:{tools}"))),
        root.path().join("tools/bash")
    );
    // relative and empty entries name the child's working directory.
    assert_eq!(
        program("bash", &work, &env("bin".into())),
        work.join("bin/bash")
    );
    assert_eq!(
        program("bash", &work, &env(format!(":{tools}"))),
        work.join("bash")
    );
    assert_eq!(
        program("bash", &work, &env("/missing".into())),
        PathBuf::from("bash")
    );
    assert_eq!(
        program("bash", &work, &BTreeMap::new()),
        PathBuf::from("bash")
    );
}
#[cfg(target_os = "linux")]
#[test]
fn group_members_count_live_processes_but_not_zombies() {
    let environment = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
    // the subshell never reaps its child, which stays a zombie member.
    let process = Process::spawn(
        "members".into(),
        "(sleep 0 & echo $!; exec sleep 30) &",
        Path::new("/"),
        &environment,
    )
    .unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    let mut output = String::new();
    while !output.ends_with('\n') {
        assert!(Instant::now() < until, "no zombie pid in {output:?}");
        let observed = process.observe(Duration::from_millis(50), &AtomicBool::new(false), false);
        output.push_str(&observed.output);
    }
    let zombie = format!("/proc/{}/stat", output.trim());
    let state = || {
        let stat = std::fs::read_to_string(&zombie).unwrap_or_default();
        stat.rsplit_once(") ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .map(str::to_owned)
    };
    while state().as_deref() != Some("Z") || process.running() {
        assert!(Instant::now() < until, "member did not become a zombie");
        thread::sleep(Duration::from_millis(1));
    }
    // the zombie leader and the zombie member are not counted.
    assert_eq!(live_members(process.pid), Some(1));
    assert!(members_remain(process.pid));
    process.stop(true);
    let alone = completed_process("printf done; exit 7");
    assert_eq!(live_members(alone.pid), Some(0));
    assert!(!members_remain(alone.pid));
}
#[test]
fn waiter_start_failure_kills_and_reaps_provisional_group_and_joins_reader() {
    let root = tempfile::tempdir().unwrap();
    let pid_file = root.path().join("pid");
    let before = Instant::now();
    let result = Process::spawn_with(
        "fixture".into(),
        "echo $$ > pid; sleep 30 & wait",
        root.path(),
        &std::env::vars().collect(),
        |_job| {
            let until = Instant::now() + Duration::from_secs(2);
            // the redirection creates the file before echo writes it.
            while !std::fs::read_to_string(&pid_file).is_ok_and(|pid| pid.ends_with('\n')) {
                assert!(Instant::now() < until);
                thread::sleep(Duration::from_millis(2));
            }
            Err(std::io::Error::other("injected waiter creation failure"))
        },
    );
    assert!(result.is_err());
    assert!(before.elapsed() < Duration::from_secs(3));
    let pid: i32 = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        nix::sys::signal::kill(Pid::from_raw(pid), None),
        Err(nix::errno::Errno::ESRCH)
    );
}

struct TracedReader {
    state: Arc<(Mutex<State>, Condvar)>,
    /// The reader thread's `/proc` status file.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    status: PathBuf,
    thread: JoinHandle<()>,
}
/// The output reader of `pipe` on a thread of its own.
fn traced_reader(pipe: PipeReader) -> TracedReader {
    let (woken, wake) = std::io::pipe().unwrap();
    let state = Arc::new((
        Mutex::new(State {
            reader_wake: Some(wake),
            ..State::default()
        }),
        Condvar::new(),
    ));
    let output_state = state.clone();
    let (task, named) = std::sync::mpsc::channel();
    let thread = thread::spawn(move || {
        // only linux has the link; elsewhere no test reads the status.
        task.send(std::fs::read_link("/proc/thread-self").unwrap_or_default())
            .unwrap();
        read_output(pipe, &woken, &output_state);
    });
    let status = Path::new("/proc")
        .join(named.recv().unwrap())
        .join("status");
    TracedReader {
        state,
        status,
        thread,
    }
}
/// The state once the reader has drained; a reader that never does
/// fails the test instead of hanging it.
fn drained(state: &(Mutex<State>, Condvar)) -> std::sync::MutexGuard<'_, State> {
    let (state, timeout) = state
        .1
        .wait_timeout_while(lock(&state.0), Duration::from_secs(10), |s| {
            s.output_end == OutputEnd::Pending
        })
        .unwrap();
    assert!(!timeout.timed_out(), "the output reader did not end");
    state
}
#[cfg(target_os = "linux")]
fn voluntary_switches(status: &Path) -> u64 {
    let status = std::fs::read_to_string(status).unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}
#[cfg(target_os = "linux")]
#[test]
fn a_quiet_output_reader_does_not_wake() {
    let (pipe, writer) = std::io::pipe().unwrap();
    let reader = traced_reader(pipe);
    let before = voluntary_switches(&reader.status);
    // a measurement window, not a wait for an event: it spans several
    // of the reader's old 100 ms polls. one switch is the reader
    // blocking for the first time.
    thread::sleep(Duration::from_millis(350));
    let woke = voluntary_switches(&reader.status) - before;
    assert!(woke <= 1, "a reader of a quiet pipe woke {woke} times");
    drop(writer);
    drop(drained(&reader.state));
    reader.thread.join().unwrap();
}
#[test]
fn output_arrives_in_order_and_a_closed_pipe_ends_the_reader() {
    let (pipe, mut writer) = std::io::pipe().unwrap();
    let reader = traced_reader(pipe);
    writer.write_all(b"first\n").unwrap();
    writer.write_all(b"second\n").unwrap();
    drop(writer);
    let state = drained(&reader.state);
    assert_eq!(state.output_end, OutputEnd::Eof);
    assert_eq!(state.head, b"first\nsecond\n");
    assert_eq!(state.newlines, 2);
    drop(state);
    reader.thread.join().unwrap();
}
#[test]
fn a_stop_ends_a_reader_whose_pipe_stays_open_and_keeps_its_output() {
    let (pipe, mut writer) = std::io::pipe().unwrap();
    let reader = traced_reader(pipe);
    // an escaped descendant keeps `writer` open past the stop.
    writer.write_all(b"last words").unwrap();
    stop_reader(&reader.state);
    let state = drained(&reader.state);
    assert_eq!(state.output_end, OutputEnd::Aborted);
    assert_eq!(state.head, b"last words");
    assert!(
        state.reader_wake.is_none(),
        "an ended reader keeps its wake"
    );
    drop(state);
    reader.thread.join().unwrap();
    drop(writer);
}

#[test]
fn exited_process_does_not_end_its_utf8_output_stream() {
    assert_eq!(split_output_after_exit(true), r#"{"text":"café"}"#);
    // Interactive output deliberately flushes on exit. This remains
    // byte-for-byte compatible; only machine consumers opt into EOF.
    assert_eq!(split_output_after_exit(false), r#"{"text":"caf��"}"#);
}

fn split_output_after_exit(complete_output: bool) -> String {
    let root = tempfile::tempdir().unwrap();
    // The descendant belongs to this synthetic process group and its
    // gate has an independent finite upper limit if the test fails.
    let command = r#"printf '{"text":"caf\303'
        (
            i=0
            while [ ! -f release ] && [ "$i" -lt 500 ]; do i=$((i+1)); sleep .01; done
            [ -f release ] && printf '\251"}'
        ) &
        exit 0"#;
    let process = Process::spawn(
        "sh-test".into(),
        command,
        root.path(),
        &BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let ended = process.await_exit(Duration::from_secs(3), &cancel);
    assert!(ended.ended.is_some());
    assert_eq!(ended.exit_code, Some(0));
    drop(ended);
    let deadline = Instant::now() + Duration::from_secs(3);
    while lock(&process.state.0).written == 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(lock(&process.state.0).output_end, OutputEnd::Pending);
    let first = process.observe(Duration::ZERO, &cancel, complete_output);
    assert!(!first.running);
    assert_eq!(first.exit_code, Some(0));
    assert_eq!(first.output_end, OutputEnd::Pending);
    let encoding = if complete_output {
        OutputEncoding::Utf8
    } else {
        OutputEncoding::Lossy
    };
    assert_eq!(first.output_encoding, encoding);
    assert_eq!(lock(&process.state.0).output_end, OutputEnd::Pending);
    std::fs::write(root.path().join("release"), b"").unwrap();
    let state = drained(&process.state);
    assert_eq!(state.output_end, OutputEnd::Eof);
    drop(state);
    let second = process.observe(Duration::ZERO, &cancel, complete_output);
    assert_eq!(second.output_end, OutputEnd::Eof);
    assert_eq!(second.output_encoding, encoding);
    let output = first.output + &second.output;
    eprintln!("exited before EOF, exact combined output={output:?}");
    process.stop(true);
    output
}

#[test]
fn output_completion_is_independent_of_process_exit_and_wire_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let manager =
        Manager::for_machine_output(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
    let cancel = AtomicBool::new(false);
    let first = manager
        .run(
            r#"printf valid; exec >/dev/null 2>&1
            i=0
            while [ ! -f release ] && [ "$i" -lt 500 ]; do i=$((i+1)); sleep .01; done
            [ -f release ]"#,
            root.path(),
            Duration::ZERO,
            &cancel,
        )
        .unwrap();
    let process = manager.get(&first.id).unwrap();
    drop(drained(&process.state));
    let second = manager.poll(&first.id, Duration::ZERO, &cancel).unwrap();
    assert!(second.running);
    assert_eq!(second.output_end, OutputEnd::Eof);
    let mut output = first.output;
    output.push_str(&second.output);
    assert_eq!(output, "valid");
    let mut ordinary = second.clone();
    ordinary.output_end = OutputEnd::Pending;
    ordinary.output_encoding = OutputEncoding::Lossy;
    assert_eq!(
        serde_json::to_value(ordinary).unwrap(),
        serde_json::to_value(&second).unwrap()
    );
    std::fs::write(root.path().join("release"), b"").unwrap();
    let final_observation = manager
        .poll(&first.id, Duration::from_secs(3), &cancel)
        .unwrap();
    assert_eq!(final_observation.exit_code, Some(0));
    assert!(!final_observation.running);
    assert_eq!(final_observation.output_end, OutputEnd::Eof);
    assert_eq!(final_observation.output_encoding, OutputEncoding::Utf8);
    assert!(manager.settled());
}
