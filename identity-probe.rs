
    // Scratch-only direct and actual-path identity controls.
    #[test]
    fn captured_skill_identity_controls() {
        let fixture = Fixture::new();
        fixture.begin("Use $draft");
        let cancel = AtomicBool::new(false);
        fixture.session.prepare_context(&cancel).unwrap();
        fixture.session.prepare_context(&cancel).unwrap();
        let expected = {
            let owner = lock(&fixture.session.inner);
            let path = fixture.root.join("SKILL.md");
            let delivered = skill_bodies(&owner.requests.messages);
            let captured = delivered[path.to_str().unwrap()];
            let retained = owner.state.last_skill(path.to_str().unwrap(), 0).unwrap();
            assert!(captured.is_record(retained));
            assert!(captured.is_record(&retained.clone()));
            let mut changed = retained.clone();
            changed.make_mut()["text"] = json!("different projected body");
            assert!(changed.line().is_none());
            assert!(!captured.is_record(&changed));
            let expected = text(&captured.value, "text").to_owned();
            assert_ne!(text(&changed.value(), "text"), expected);
            expected
        };
        let before = fixture.session.events();
        // Re-fold exact equal journal bytes in independent live allocations.
        // Keep TurnRequests (old Bytes still alive), to force a miss rather
        // than rely on a new process reallocating the same address.
        {
            let mut owner = lock(&fixture.session.inner);
            let mut folded = ev_protocol::authority::AuthoritativeState::default();
            for line in owner.journal.lines() {
                let independent = bytes::Bytes::copy_from_slice(line);
                folded.apply_line(&crate::journal::decode(&independent), &independent).unwrap();
            }
            owner.state = folded;
            let path = fixture.root.join("SKILL.md");
            let delivered = skill_bodies(&owner.requests.messages);
            let captured = delivered[path.to_str().unwrap()];
            let retained = owner.state.last_skill(path.to_str().unwrap(), 0).unwrap();
            assert!(!captured.is_record(retained));
            assert_eq!(text(&retained.value(), "text"), expected);
        }
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(fixture.session.events(), before);

        // An explicitly changed projection must not get mistaken for the
        // captured line. Its changed record has no line and falls back to
        // text equality; the original captured body is appended exactly once.
        {
            let mut owner = lock(&fixture.session.inner);
            owner.state.message_records.last_mut().unwrap().make_mut()["text"] = json!("different projected body");
        }
        fixture.session.prepare_context(&cancel).unwrap();
        let after = fixture.session.events();
        assert_eq!(&after[..before.len()], before.as_slice());
        assert_eq!(after.len(), before.len()+1);
        assert_eq!(text(&after.last().unwrap()["message"],"text"), expected);
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(fixture.session.events(), after);
    }
