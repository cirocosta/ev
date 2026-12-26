
    #[test]
    fn exited_process_does_not_end_its_utf8_output_stream() {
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
        ).unwrap();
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
        assert!(!lock(&process.state.0).drained);
        let first = process.observe(Duration::ZERO, &cancel);
        assert!(!first.running);
        assert_eq!(first.exit_code, Some(0));
        assert!(!lock(&process.state.0).drained);
        std::fs::write(root.path().join("release"), b"").unwrap();
        let state = drained(&process.state);
        assert!(state.drained);
        drop(state);
        let second = process.observe(Duration::ZERO, &cancel);
        let output = first.output + &second.output;
        eprintln!("exited before EOF, exact combined output={output:?}");
        process.stop(true);
        assert_eq!(output, r#"{"text":"café"}"#);
    }
