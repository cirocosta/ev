
    // Task-only matched CPU probe. Source parameters merely adapt the new
    // immutable machine-output constructor and the private observer flag.
    #[test]
    #[ignore]
    fn matched_output_observation_probe() {
        use std::hint::black_box;
        let mode = std::env::var("EV_SHELL_MODE").unwrap();
        let machine = mode == "machine";
        let scenario = std::env::var("EV_SHELL_SCENARIO").unwrap();
        let calls: usize = std::env::var("EV_SHELL_CALLS").unwrap().parse().unwrap();
        let environment = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let payload = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
        assert_eq!(payload.len(), 64);
        let command = "printf abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
        let mut times = Vec::with_capacity(calls.min(20000));
        if scenario == "run" {
            // Real owned processes, actual output reader and process exit.
            // No live provider or external command other than the local shell.
            for _ in 0..calls {
                let start = Instant::now();
                let manager = __MANAGER__;
                let mut observation = manager.run(command, root.path(), Duration::from_secs(1), &cancel).unwrap();
                let mut output = std::mem::take(&mut observation.output);
                while observation.running __OUTPUT_PENDING__ {
                    observation = manager.poll(&observation.id, Duration::from_millis(10), &cancel).unwrap();
                    output.push_str(&observation.output);
                }
                assert_eq!(observation.exit_code, Some(0));
                assert_eq!(output.as_bytes(), payload);
                assert!(!observation.truncated);
                __OUTPUT_ASSERT__
                drop(manager);
                times.push(start.elapsed().as_nanos());
                black_box(output);
            }
        } else {
            // One actual process has exited and reached EOF. Replenish its
            // private, consumed output buffer with the same synthetic 64B
            // fixture before every call. This isolates the real observation
            // path (lock, buffer ownership transfer, UTF-8 decode, output)
            // from process-spawn and reader scheduling noise.
            let process = Process::spawn("probe".into(), "true", root.path(), &environment).unwrap();
            let ended = process.await_exit(Duration::from_secs(3), &cancel);
            assert!(ended.ended.is_some());
            drop(ended);
            drop(drained(&process.state));
            let observed = process.observe(Duration::ZERO, &cancel __MODE_ARG__);
            assert_eq!(observed.exit_code, Some(0));
            let start = Instant::now();
            for _ in 0..calls {
                {
                    let mut state = lock(&process.state.0);
                    state.head.extend_from_slice(payload);
                    state.written = payload.len() as u64;
                    state.ends_line = false;
                }
                let observed = process.observe(Duration::ZERO, &cancel __MODE_ARG__);
                assert_eq!(observed.output.as_bytes(), payload);
                assert_eq!(observed.exit_code, Some(0));
                assert_eq!(observed.facts().output_bytes, 64);
                assert!(!observed.truncated);
                black_box(observed);
            }
            eprintln!("shell_probe mode={mode} scenario={scenario} calls={calls} total_ns={} ns_per_call={:.3}",
                start.elapsed().as_nanos(), start.elapsed().as_nanos() as f64 / calls as f64);
            process.stop(true);
            return;
        }
        times.sort_unstable();
        eprintln!("shell_probe mode={mode} scenario={scenario} calls={calls} ns_p50={} ns_p95={} ns_min={} ns_max={}",
            times[times.len()/2], times[times.len()*95/100], times[0], times[times.len()-1]);
    }
