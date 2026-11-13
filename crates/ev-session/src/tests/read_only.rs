//! The read-only permission mode: a session that observes and reports.
use super::*;

fn read_only() -> Settings {
    Settings {
        permissions: ev_protocol::PERMISSIONS_READ_ONLY.into(),
        ..settings_for_test()
    }
}

#[test]
fn a_session_starts_in_each_permission_mode_and_no_other() {
    let (root, manager, _) = fixture(&Script::new(vec![]));
    for (mode, admitted) in [
        ("ask", true),
        ("full-access", true),
        ("read-only", true),
        ("", false),
        ("readonly", false),
    ] {
        let settings = Settings {
            permissions: mode.into(),
            ..settings_for_test()
        };
        let created = manager.create(&new_id(), root.to_str().unwrap(), vec![], settings, None);
        match created {
            Ok(session) => {
                assert!(admitted, "{mode:?}");
                let header = &session.events()[0]["session"];
                assert_eq!(header["settings"]["permissions"], mode);
            }
            Err(error) => {
                assert!(!admitted, "{mode:?}: {error}");
                assert!(error.message.contains("read-only"), "{error}");
            }
        }
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_read_only_session_admits_only_read_only_children() {
    let (root, manager, parent) = fixture_as(Arc::new(Script::new(vec![])), read_only());
    let child = |call: &str, settings: Settings| {
        manager.create(
            &ev_protocol::child_id(&parent.id(), call),
            root.to_str().unwrap(),
            vec![],
            settings,
            Some(Parent {
                session: parent.id(),
                call: call.into(),
                machine: String::new(),
            }),
        )
    };
    for mode in ["ask", "full-access"] {
        let settings = Settings {
            permissions: mode.into(),
            ..settings_for_test()
        };
        let error = child(mode, settings).err().expect(mode);
        assert_eq!(error.code, ErrorCode::Invalid, "{error}");
        assert!(error.message.contains("read-only"), "{error}");
    }
    let admitted = child("inherits", read_only()).unwrap();
    assert_eq!(
        admitted.events()[0]["session"]["settings"]["permissions"],
        "read-only"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
