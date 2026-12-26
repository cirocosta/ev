
    #[test]
    fn machine_json_waits_for_stdout_after_parent_exit() {
        use std::sync::mpsc;
        let root = std::env::temp_dir().join(format!("ev-gh-eof-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
        printf '{"text":"caf'
        (
            i=0
            while [ ! -f ../release ] && [ "$i" -lt 500 ]; do i=$((i+1)); sleep .01; done
            [ -f ../release ] && printf '\303\251"}'
        ) &
        touch ../prefix
        exit 0
        "#,
        );
        let github = GitHub::new(
            root.join("private"),
            BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        ).with_command(command);
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            tx.send(github.api(&[], None, &AtomicBool::new(false))).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !root.join("prefix").exists() {
            assert!(Instant::now() < deadline, "fake command never wrote prefix");
            std::thread::sleep(Duration::from_millis(1));
        }
        // Keep the output deliberately withheld for ten old 100ms observer
        // waits. Returning an error before the gate is released is a failure.
        let early = rx.recv_timeout(Duration::from_secs(1)).ok();
        std::fs::write(root.join("release"), b"").unwrap();
        let returned_early = early.is_some();
        let result = early.unwrap_or_else(|| rx.recv_timeout(Duration::from_secs(5)).unwrap());
        worker.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        eprintln!("returned before gate={returned_early}, result={result:?}");
        assert_eq!(result.unwrap(), json!({"text":"café"}));
        assert!(!returned_early);
    }
