use super::*;

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("scratch directory");
    let path = dir.path().join("settings.json");
    (dir, path)
}

fn json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).expect("read")).expect("json")
}

#[test]
fn a_missing_file_is_the_defaults_and_a_read_does_not_create_it() {
    let (_dir, path) = fixture();
    let snapshot = load(path.clone()).expect("load");
    assert_eq!(snapshot.form, Form::default());
    assert!(!path.exists());
}

#[test]
fn a_malformed_file_is_an_error_that_a_save_cannot_paper_over() {
    let (_dir, path) = fixture();
    fs::write(&path, b"{not json").expect("write");
    assert!(
        load(path.clone())
            .expect_err("malformed")
            .starts_with("Invalid settings object")
    );
    for bad in [
        r#"{"notification_sounds":"no"}"#,
        r#"{"dictation":1}"#,
        r#"{"routines":{"budget":"x"}}"#,
        r#"{"model":3}"#,
    ] {
        fs::write(&path, bad).expect("write");
        assert!(load(path.clone()).is_err(), "{bad}");
    }
    assert_eq!(fs::read(&path).expect("read"), br#"{"model":3}"#);
}

#[test]
fn a_save_keeps_unknown_fields_and_legacy_ones() {
    let (_dir, path) = fixture();
    fs::write(
        &path,
        br#"{"future":{"nested":42,"big":12345678901234567890},"model":"legacy","routines":{"budget":0,"off":true,"extra":[1]}}"#,
    )
    .expect("write");
    let snapshot = load(path.clone()).expect("load");
    let mut form = snapshot.form.clone();
    form.sounds_off = true;
    let saved = save(&snapshot, &form).expect("save");
    assert!(saved.form.sounds_off);
    let value = json(&path);
    assert_eq!(value["future"]["nested"], 42);
    assert_eq!(
        value["future"]["big"].to_string(),
        "12345678901234567890",
        "a number keeps its digits"
    );
    assert_eq!(value["model"], "legacy");
    assert_eq!(value["routines"]["budget"], 0);
    assert_eq!(value["routines"]["extra"][0], 1);
    assert_eq!(value["notification_sounds"], false);
}

#[test]
fn sounds_default_on_and_dictation_off_and_only_changes_are_written() {
    let (_dir, path) = fixture();
    let snapshot = load(path.clone()).expect("load");
    assert!(!snapshot.form.sounds_off && !snapshot.form.dictation_on);
    let mut form = snapshot.form.clone();
    form.dictation_on = true;
    let saved = save(&snapshot, &form).expect("save");
    let value = json(&path);
    assert_eq!(value["dictation"], true);
    assert!(value.get("notification_sounds").is_none());
    assert!(saved.form.dictation_on);
}

#[test]
fn a_save_over_a_file_that_changed_says_so_and_leaves_it_alone() {
    let (_dir, path) = fixture();
    fs::write(&path, br#"{"future":1}"#).expect("write");
    let snapshot = load(path.clone()).expect("load");
    fs::write(&path, br#"{"future":2}"#).expect("write");
    let mut form = snapshot.form.clone();
    form.sounds_off = true;
    assert_eq!(
        save(&snapshot, &form).expect_err("conflict"),
        "Settings changed on disk. Reload before saving"
    );
    assert_eq!(fs::read(&path).expect("read"), br#"{"future":2}"#);
    let left: Vec<_> = fs::read_dir(path.parent().expect("parent"))
        .expect("dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(left.len(), 1, "no temporary file stays: {left:?}");
}

#[test]
fn a_save_is_private_and_a_symlink_is_refused() {
    let (dir, path) = fixture();
    let snapshot = load(path.clone()).expect("load");
    let mut form = snapshot.form.clone();
    form.dictation_on = true;
    save(&snapshot, &form).expect("save");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).expect("symlink");
        assert_eq!(
            load(link).expect_err("symlink"),
            "Settings must be a regular file, not a symlink"
        );
    }
}

#[test]
fn workers_round_trip_and_are_checked_in_the_old_words() {
    let (_dir, path) = fixture();
    let snapshot = load(path.clone()).expect("load");
    let mut form = snapshot.form.clone();
    form.ssh_workers.push(SshWorker {
        name: "mini".into(),
        host: "lima-mini".into(),
        config: "/tmp/config".into(),
        socket: "/remote/ev.sock".into(),
    });
    let saved = save(&snapshot, &form).expect("save");
    assert_eq!(saved.form.ssh_workers, form.ssh_workers);
    assert_eq!(json(&path)["ssh_workers"][0]["host"], "lima-mini");

    let worker = |name: &str, host: &str, socket: &str| SshWorker {
        name: name.into(),
        host: host.into(),
        config: String::new(),
        socket: socket.into(),
    };
    let name_rule = "SSH worker names must be unique lowercase letters, digits, underscores or hyphens, not local";
    for bad in [worker("Mini", "h", "/s"), worker("local", "h", "/s")] {
        assert_eq!(validate_workers(&[bad]).expect_err("name"), name_rule);
    }
    assert_eq!(
        validate_workers(&[worker("a", "h", "/s"), worker("a", "h", "/s")]).expect_err("dup"),
        name_rule
    );
    assert_eq!(
        validate_workers(&[worker("a", "-x y", "/s")]).expect_err("alias"),
        "Use an existing single-line SSH alias"
    );
    assert_eq!(
        validate_workers(&[worker("a", "h", "relative")]).expect_err("path"),
        "SSH paths must be absolute, without colons, percent signs, dollar signs or control characters"
    );
    assert_eq!(
        validate_workers(&[worker("a", "h", "/a\\b")]).expect_err("backslash"),
        "SSH socket paths cannot contain backslashes (OpenSSH forwarding syntax)"
    );
    let many: Vec<_> = (0..33)
        .map(|n| worker(&format!("w{n}"), "h", "/s"))
        .collect();
    assert_eq!(
        validate_workers(&many).expect_err("many"),
        "Configure at most 32 SSH workers"
    );
}

#[test]
fn an_invalid_workers_value_is_kept_until_the_reader_replaces_it() {
    let (_dir, path) = fixture();
    fs::write(&path, br#"{"ssh_workers":"oops","future":1}"#).expect("write");
    let snapshot = load(path.clone()).expect("load");
    assert!(snapshot.form.ssh_invalid.is_some());
    let mut form = snapshot.form.clone();
    form.sounds_off = true;
    save(&snapshot, &form).expect("unrelated save");
    assert_eq!(json(&path)["ssh_workers"], "oops");
}
