use super::*;
use std::os::unix::fs::symlink;

fn store() -> (tempfile::TempDir, Volumes) {
    let dir = tempfile::tempdir().unwrap();
    let volumes = Volumes::open(dir.path().join("volumes")).unwrap();
    (dir, volumes)
}

fn spec() -> Spec {
    Spec {
        handle: Volumes::new_handle().unwrap(),
        labels: BTreeMap::new(),
    }
}

fn copy(stage: &mut Staged, volumes: &Volumes, handle: &str, from: &str, to: &str) -> Result<()> {
    let reader = volumes.reader(handle)?;
    stage.copy_in(&reader, Path::new(from), Path::new(to), &|| false)
}

fn staged(volumes: &Volumes) -> Staged {
    let Stage::Staged(staged) = volumes.stage(&spec()).unwrap() else {
        panic!("new handle");
    };
    staged
}

fn mode(path: &Path) -> u32 {
    stdfs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn creation_is_idempotent_for_the_same_spec_only() {
    let (_dir, volumes) = store();
    let mut spec = spec();
    spec.labels.insert("session".into(), "a".into());
    let volume = volumes.create(&spec).unwrap();
    assert!(volume.path.is_dir());
    stdfs::write(volume.path.join("notes.md"), "kept").unwrap();
    assert_eq!(volumes.create(&spec).unwrap(), volume);
    assert_eq!(
        stdfs::read_to_string(volume.path.join("notes.md")).unwrap(),
        "kept"
    );
    spec.labels.insert("session".into(), "b".into());
    assert!(matches!(volumes.create(&spec), Err(Error::Conflict(_))));
    assert_eq!(volumes.list().unwrap(), vec![volume]);
}

#[test]
fn copies_are_independent_of_their_source() {
    let (_dir, volumes) = store();
    let base = volumes.create(&spec()).unwrap();
    stdfs::create_dir(base.path.join("src")).unwrap();
    stdfs::write(base.path.join("src/main.rs"), "fn main() {}").unwrap();
    stdfs::set_permissions(
        base.path.join("src/main.rs"),
        stdfs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink("src/main.rs", base.path.join("link")).unwrap();

    let mut stage = staged(&volumes);
    copy(&mut stage, &volumes, &base.handle, "", "").unwrap();
    let child = stage.publish().unwrap();
    assert_ne!(child.copy, Copy::None);
    assert_eq!(
        stdfs::read_to_string(child.path.join("src/main.rs")).unwrap(),
        "fn main() {}"
    );
    assert_eq!(mode(&child.path.join("src/main.rs")), 0o755);
    assert_eq!(
        stdfs::read_link(child.path.join("link")).unwrap(),
        Path::new("src/main.rs")
    );

    stdfs::write(child.path.join("src/main.rs"), "changed").unwrap();
    assert_eq!(
        stdfs::read_to_string(base.path.join("src/main.rs")).unwrap(),
        "fn main() {}"
    );
    // copies never depend on their parent.
    volumes.destroy(&base.handle).unwrap();
    assert_eq!(
        stdfs::read_to_string(child.path.join("src/main.rs")).unwrap(),
        "changed"
    );
}

#[test]
fn staged_volumes_compose_inputs_and_publish_atomically() {
    let (_dir, volumes) = store();
    let api = volumes.create(&spec()).unwrap();
    stdfs::write(api.path.join("README"), "api").unwrap();
    let other = volumes.create(&spec()).unwrap();
    stdfs::create_dir_all(other.path.join("docs/guide")).unwrap();
    stdfs::write(other.path.join("docs/guide/a.md"), "a").unwrap();
    stdfs::write(other.path.join("outside"), "no").unwrap();

    let session = spec();
    let Stage::Staged(mut staged) = volumes.stage(&session).unwrap() else {
        panic!("new handle");
    };
    copy(&mut staged, &volumes, &api.handle, "", "api").unwrap();
    copy(&mut staged, &volumes, &other.handle, "docs", "docs").unwrap();
    assert!(matches!(
        copy(&mut staged, &volumes, &api.handle, "", "api"),
        Err(Error::Conflict(_))
    ));
    for (from, to) in [("../x", "x"), ("", "../x"), ("", "/abs"), ("missing", "m")] {
        assert!(copy(&mut staged, &volumes, &other.handle, from, to).is_err());
    }
    assert!(volumes.get(&session.handle).unwrap().is_none());
    let volume = staged.publish().unwrap();
    assert_eq!(
        stdfs::read_to_string(volume.path.join("api/README")).unwrap(),
        "api"
    );
    assert_eq!(
        stdfs::read_to_string(volume.path.join("docs/guide/a.md")).unwrap(),
        "a"
    );
    assert!(!volume.path.join("docs/outside").exists());
    assert_ne!(volume.copy, Copy::None);
}

#[test]
fn copies_refuse_to_follow_links_out_of_a_volume() {
    let (dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::create_dir(dir.path().join("secret")).unwrap();
    symlink(dir.path().join("secret"), source.path.join("away")).unwrap();
    let mut stage = staged(&volumes);
    assert!(copy(&mut stage, &volumes, &source.handle, "away", "x").is_err());
}

#[test]
fn a_dropped_stage_leaves_nothing_behind() {
    let (_dir, volumes) = store();
    let spec = spec();
    let Stage::Staged(staged) = volumes.stage(&spec).unwrap() else {
        panic!("new handle");
    };
    stdfs::write(staged.data().join("partial"), "x").unwrap();
    drop(staged);
    assert!(volumes.get(&spec.handle).unwrap().is_none());
    assert_eq!(
        stdfs::read_dir(volumes.root.join("init")).unwrap().count(),
        0
    );
}

#[test]
fn export_and_import_round_trip() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::create_dir_all(source.path.join("a/b")).unwrap();
    stdfs::write(source.path.join("a/b/run.sh"), "#!/bin/sh\n").unwrap();
    stdfs::set_permissions(
        source.path.join("a/b/run.sh"),
        stdfs::Permissions::from_mode(0o4755),
    )
    .unwrap();
    symlink("b/run.sh", source.path.join("a/link")).unwrap();
    let mut archive = Vec::new();
    volumes
        .export(&volumes.reader(&source.handle).unwrap(), &mut archive)
        .unwrap();

    let (_other, target) = store();
    let imported = target.import(&spec(), archive.as_slice()).unwrap();
    assert_eq!(
        stdfs::read_to_string(imported.path.join("a/b/run.sh")).unwrap(),
        "#!/bin/sh\n"
    );
    // execute bits survive; setuid does not.
    assert_eq!(mode(&imported.path.join("a/b/run.sh")), 0o755);
    assert_eq!(
        stdfs::read_link(imported.path.join("a/link")).unwrap(),
        Path::new("b/run.sh")
    );
    let existing = Spec {
        handle: imported.handle.clone(),
        ..spec()
    };
    // a retried copy returns the live volume without reading the stream.
    assert_eq!(target.import(&existing, &b"garbage"[..]).unwrap(), imported);
}

fn archive(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    builder.into_inner().unwrap()
}

fn link(builder: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    builder.append_link(&mut header, path, target).unwrap();
}

#[test]
fn import_rejects_escaping_and_special_entries() {
    let (_dir, volumes) = store();
    let escaping = archive(|builder| {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        header.as_gnu_mut().unwrap().name[..9].copy_from_slice(b"../escape");
        header.set_cksum();
        builder.append(&header, &b"x"[..]).unwrap();
    });
    let absolute = archive(|builder| link(builder, "out", "/etc"));
    let upward = archive(|builder| link(builder, "a/out", "../../x"));
    let fifo = archive(|builder| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Fifo);
        header.set_size(0);
        builder
            .append_data(&mut header, "fifo", io::empty())
            .unwrap();
    });
    for bytes in [escaping, absolute, upward, fifo] {
        assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    }
    let inside = archive(|builder| link(builder, "a/up", "../b"));
    volumes.import(&spec(), inside.as_slice()).unwrap();
    assert_eq!(volumes.list().unwrap().len(), 1);
    assert_eq!(
        stdfs::read_dir(volumes.root.join("init")).unwrap().count(),
        0
    );
}

#[test]
fn recovery_discards_unpublished_and_dying_volumes_only_when_unlocked() {
    let (dir, volumes) = store();
    let abandoned = spec();
    let Stage::Staged(staged) = volumes.stage(&abandoned).unwrap() else {
        panic!("new handle");
    };
    // a crash: the stage never publishes and never cleans up.
    std::mem::forget(staged);
    let held = spec();
    let Stage::Staged(running) = volumes.stage(&held).unwrap() else {
        panic!("new handle");
    };
    let dying = volumes.create(&spec()).unwrap();
    stdfs::rename(
        volumes.root.join("live").join(&dying.handle),
        volumes.root.join("dead").join(&dying.handle),
    )
    .unwrap();
    // the forgotten stage still holds its lock in this process; a new lock
    // file stands in for the lock a crashed process would have released.
    stdfs::remove_file(volumes.root.join("locks").join(&abandoned.handle)).unwrap();

    let reopened = Volumes::open(dir.path().join("volumes")).unwrap();
    reopened.recover().unwrap();
    assert!(!reopened.root.join("init").join(&abandoned.handle).exists());
    assert!(!reopened.root.join("dead").join(&dying.handle).exists());
    assert!(running.data().is_dir());
    let volume = running.publish().unwrap();
    assert_eq!(reopened.list().unwrap(), vec![volume]);
}

#[test]
fn links_are_followed_through_other_links() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    stdfs::create_dir_all(root.join("a/b")).unwrap();
    for (path, target) in [
        ("a/b/up", "../c"),
        ("a/dot", "./b/../b"),
        ("self", "."),
        ("out", "../x"),
        ("a/b/far", "../../../x"),
        ("abs", "/etc"),
        ("deep", "self/self/self/../x"),
        ("a/hop", "../self/.."),
    ] {
        symlink(target, root.join(path)).unwrap();
    }
    for (path, inside) in [
        ("a/b/up", true),
        ("a/dot", true),
        ("self", true),
        ("out", false),
        ("a/b/far", false),
        ("abs", false),
        ("deep", false),
        ("a/hop", false),
    ] {
        assert_eq!(resolves_inside(root, Path::new(path)), inside, "{path}");
    }
}

#[test]
fn import_rejects_dangling_links_that_climb_through_links() {
    let (_dir, volumes) = store();
    let bytes = archive(|builder| {
        link(builder, "a", ".");
        link(builder, "x", "a/a/a/../../.ssh/authorized_keys");
    });
    assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    let bytes = archive(|builder| link(builder, "./x", "../volume.json"));
    assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    assert_eq!(volumes.list().unwrap(), []);
}

#[test]
fn a_failed_export_never_writes_a_trailer() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::write(source.path.join("a"), "a").unwrap();
    let reader = volumes.reader(&source.handle).unwrap();
    stdfs::create_dir(source.path.join("locked")).unwrap();
    stdfs::write(source.path.join("locked/b"), "b").unwrap();
    stdfs::set_permissions(
        source.path.join("locked"),
        stdfs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let mut out = Vec::new();
    assert!(volumes.export(&reader, &mut out).is_err());
    stdfs::set_permissions(
        source.path.join("locked"),
        stdfs::Permissions::from_mode(0o700),
    )
    .unwrap();
    // a reader that saw these bytes and then the failure cannot mistake them
    // for a complete archive: no end-of-archive blocks were written.
    assert!(!out.ends_with(&[0; 1024]));
}

#[test]
fn read_only_trees_are_still_removed() {
    let (dir, volumes) = store();
    let volume = volumes.create(&spec()).unwrap();
    stdfs::create_dir_all(volume.path.join("out/deep")).unwrap();
    stdfs::write(volume.path.join("out/deep/file"), "x").unwrap();
    for path in ["out/deep", "out"] {
        stdfs::set_permissions(volume.path.join(path), stdfs::Permissions::from_mode(0o555))
            .unwrap();
    }
    volumes.destroy(&volume.handle).unwrap();
    assert!(!volume.path.exists());

    // the same for an interrupted creation found at startup.
    let stage = staged(&volumes);
    stdfs::create_dir(stage.data().join("locked")).unwrap();
    stdfs::set_permissions(
        stage.data().join("locked"),
        stdfs::Permissions::from_mode(0o500),
    )
    .unwrap();
    let handle = stage.volume().handle.clone();
    std::mem::forget(stage);
    stdfs::remove_file(volumes.root.join("locks").join(&handle)).unwrap();
    let reopened = Volumes::open(dir.path().join("volumes")).unwrap();
    reopened.recover().unwrap();
    assert!(!reopened.root.join("init").join(&handle).exists());
}

#[test]
fn readers_share_a_volume_and_keep_it_from_destruction() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::write(source.path.join("a"), "a").unwrap();
    let reader = volumes.lock(&source.handle, true).unwrap();
    // another reader copies while the first holds its lock.
    let mut stage = staged(&volumes);
    copy(&mut stage, &volumes, &source.handle, "", "copy").unwrap();
    assert!(matches!(
        volumes.destroy(&source.handle),
        Err(Error::Conflict(_))
    ));
    drop(reader);
    volumes.destroy(&source.handle).unwrap();
    assert!(stage.data().join("copy/a").is_file());
}

#[test]
fn import_rejects_links_that_escape_through_other_links() {
    let (_dir, volumes) = store();
    let bytes = archive(|builder| {
        link(builder, "x", "d/l/..");
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        builder.append_data(&mut header, "d", io::empty()).unwrap();
        link(builder, "d/l", "..");
    });
    assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    assert_eq!(volumes.list().unwrap(), []);
}
