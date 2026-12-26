
    // Scratch-only matched probe; append inside the existing context test module.
    #[cfg(feature = "perf")]
    #[test]
    #[ignore]
    fn matched_prepare_context_probe() {
        use crate::perf::Timer;
        use std::hint::black_box;
        let scenario = std::env::var("EV_CONTEXT_SCENARIO").unwrap();
        let repetitions: usize = std::env::var("EV_CONTEXT_REPS").unwrap_or("2000".into()).parse().unwrap();
        assert!(repetitions >= 20);
        let skill_size = scenario.strip_prefix("skill-").map(|n| n.parse::<usize>().unwrap());
        let fixture = if skill_size.is_some() {
            Fixture::new()
        } else {
            let root = std::env::temp_dir().join(format!("ev-context-review-{}", new_id()));
            fs::create_dir(&root).unwrap();
            let manager = Manager::open(Config::new(root.join("sessions"))).unwrap();
            let session = manager.create_raw(json!({
                "id":new_id(),"cwd":root,"instructions":"test","skills":[],
                "settings":{"permissions":"ask","provider":"codex","model":"test-model"}
            }), Vec::new()).unwrap();
            Fixture { root, manager, session }
        };
        let input = if skill_size.is_some() { "Use $draft" } else { "Check the build." };
        fixture.begin(input);
        let skill_path = fixture.root.join("SKILL.md");
        let body = skill_size.map(|n| "x".repeat(n));
        if let Some(body) = &body {
            fixture.record("message","message",json!({"role":"user","text":body,"skill":skill_path}));
        }
        let cancel = AtomicBool::new(false);
        let session = &fixture.session;
        let before = session.events();
        let before_records = lock(&session.inner).state.message_records.len();
        let timer = Timer::start();
        black_box(session.prepare_context(&cancel).unwrap());
        let first = timer.stop();
        eprintln!("context_probe first scenario={scenario} ns={} allocs={} bytes={}", first.elapsed.as_nanos(), first.alloc.allocs, first.alloc.bytes);
        let validate = || {
            assert_eq!(session.events(), before);
            let owner = lock(&session.inner);
            assert_eq!(owner.state.message_records.len(), before_records);
            assert_eq!(owner.state.message_records.len(), 1 + usize::from(body.is_some()));
            let input_record = owner.state.message_records[0].value();
            assert_eq!(text(&input_record,"text"), input);
            assert!(!text(&input_record,"input").is_empty());
            if let Some(body) = &body {
                let skill_record = owner.state.message_records[1].value();
                assert_eq!(text(&skill_record, "text"), body);
                assert_eq!(text(&skill_record, "skill"), skill_path.to_str().unwrap());
            }
        };
        validate();
        // Stable scenario: warm the exact retained journal before timing.
        for _ in 0..10 { session.prepare_context(&cancel).unwrap(); }
        let mut elapsed = Vec::with_capacity(repetitions);
        let mut allocs = Vec::with_capacity(repetitions);
        let mut bytes = Vec::with_capacity(repetitions);
        let cold = scenario == "plain-first";
        for _ in 0..repetitions {
            if cold {
                // Equivalent first-capture cache state, with all durable
                // inputs unchanged. Exclude resetting old cache and setup.
                lock(&session.inner).requests = TurnRequests::default();
            }
            let timer = Timer::start();
            black_box(session.prepare_context(&cancel).unwrap());
            let sample = timer.stop();
            elapsed.push(sample.elapsed.as_nanos());
            allocs.push(sample.alloc.allocs);
            bytes.push(sample.alloc.bytes);
        }
        validate();
        elapsed.sort_unstable();
        allocs.sort_unstable();
        bytes.sort_unstable();
        let mid = repetitions / 2;
        let high = (repetitions * 95 / 100).min(repetitions - 1);
        let last = repetitions - 1;
        eprintln!("context_probe scenario={scenario} calls={repetitions} ns_p50={} ns_p95={} ns_min={} ns_max={} allocs_p50={} allocs_min={} allocs_max={} bytes_p50={} bytes_min={} bytes_max={} journal_records={} messages={}",
            elapsed[mid],elapsed[high],elapsed[0],elapsed[last],allocs[mid],allocs[0],allocs[last],bytes[mid],bytes[0],bytes[last],before.len(),before_records);
    }
