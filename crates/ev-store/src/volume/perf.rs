//! Reproduce with `cargo test -p ev-store --release volume_copy_benchmark -- --ignored --nocapture`.
use super::*;
use std::{os::unix::ffi::OsStrExt, time::Instant};

#[test]
#[ignore = "bounded filesystem performance experiment"]
fn volume_copy_benchmark() {
    let root = tempfile::tempdir().unwrap();
    let store = Volumes::open(root.path().join("volumes")).unwrap();
    for (case, files, size) in [
        ("tiny", 8, 1024),
        ("small", 1024, 8192),
        ("medium", 32, 1024 * 1024),
        ("large", 4, 16 * 1024 * 1024),
    ] {
        let source = root.path().join(case);
        stdfs::create_dir(&source).unwrap();
        let payload = vec![0x5a; size];
        for index in 0..files {
            stdfs::write(source.join(index.to_string()), &payload).unwrap();
        }
        for repetition in 0..3 {
            let mut configurations =
                vec![(1, true), (1, false), (2, false), (4, false), (8, false)];
            configurations.rotate_left(repetition);
            for (workers, force_byte_copy) in configurations {
                let Stage::Staged(mut stage) = store
                    .stage(&Spec {
                        handle: Volumes::new_handle().unwrap(),
                        labels: BTreeMap::new(),
                    })
                    .unwrap()
                else {
                    unreachable!()
                };
                stage.copier.copy_override = if force_byte_copy {
                    Copy::Copy
                } else {
                    Copy::None
                };
                let start = Instant::now();
                stage
                    .copier
                    .tree_with_workers(
                        &source,
                        &stage.data().join("input"),
                        &|_| false,
                        &|| false,
                        workers,
                    )
                    .unwrap();
                let copied = start.elapsed();
                let volume = stage.publish().unwrap();
                let ready = start.elapsed();
                for index in 0..files {
                    assert_eq!(
                        stdfs::read(volume.path.join("input").join(index.to_string())).unwrap(),
                        payload
                    );
                }
                eprintln!(
                    "volume-bench case={case} repetition={repetition} workers={workers} bytes_only={force_byte_copy} files={files} bytes={} copy_us={} ready_us={} method={:?}",
                    files * size,
                    copied.as_micros(),
                    ready.as_micros(),
                    volume.copy
                );
                store.destroy(&volume.handle).unwrap();
            }
        }
        stdfs::remove_dir_all(source).unwrap();
    }
}

#[test]
#[ignore = "bounded real repository performance experiment"]
fn volume_repository_benchmark() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("repository");
    stdfs::create_dir(&source).unwrap();
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let output = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(repository)
        .output()
        .unwrap();
    assert!(output.status.success());
    let mut expected = Vec::new();
    for raw in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|raw| !raw.is_empty())
    {
        let relative = PathBuf::from(std::ffi::OsStr::from_bytes(raw));
        let path = repository.join(&relative);
        if !stdfs::symlink_metadata(&path).unwrap().is_file() {
            continue;
        }
        let destination = source.join(&relative);
        stdfs::create_dir_all(destination.parent().unwrap()).unwrap();
        stdfs::copy(&path, &destination).unwrap();
        expected.push(relative);
    }
    let store = Volumes::open(root.path().join("volumes")).unwrap();
    for repetition in 0..3 {
        let mut configurations = [(1, true), (1, false), (2, false), (4, false), (8, false)];
        configurations.rotate_left(repetition);
        for (workers, force_byte_copy) in configurations {
            let Stage::Staged(mut stage) = store
                .stage(&Spec {
                    handle: Volumes::new_handle().unwrap(),
                    labels: BTreeMap::new(),
                })
                .unwrap()
            else {
                unreachable!()
            };
            stage.copier.copy_override = if force_byte_copy {
                Copy::Copy
            } else {
                Copy::None
            };
            let start = Instant::now();
            stage
                .copier
                .tree_with_workers(
                    &source,
                    &stage.data().join("repository"),
                    &|_| false,
                    &|| false,
                    workers,
                )
                .unwrap();
            let copied = start.elapsed();
            let volume = stage.publish().unwrap();
            let ready = start.elapsed();
            for path in &expected {
                assert_eq!(
                    stdfs::read(source.join(path)).unwrap(),
                    stdfs::read(volume.path.join("repository").join(path)).unwrap()
                );
            }
            eprintln!(
                "volume-bench case=repository repetition={repetition} workers={workers} bytes_only={force_byte_copy} files={} copy_us={} ready_us={} method={:?}",
                expected.len(),
                copied.as_micros(),
                ready.as_micros(),
                volume.copy
            );
            store.destroy(&volume.handle).unwrap();
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs an owned writable directory on a second filesystem"]
fn volume_cross_filesystem_copy() {
    let root = tempfile::tempdir().unwrap();
    let other = std::env::var_os("EV_VOLUME_OTHER_FS")
        .expect("set EV_VOLUME_OTHER_FS to an owned directory on another filesystem");
    let destination = tempfile::tempdir_in(other).unwrap();
    assert_ne!(
        stdfs::metadata(root.path()).unwrap().dev(),
        stdfs::metadata(destination.path()).unwrap().dev()
    );
    let sources = Volumes::open(root.path().join("volumes")).unwrap();
    let base = sources
        .create(&Spec {
            handle: Volumes::new_handle().unwrap(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    let payload = vec![7; 2 << 20];
    stdfs::write(base.path.join("file"), &payload).unwrap();
    let volumes = Volumes::open(destination.path().join("volumes")).unwrap();
    let Stage::Staged(mut stage) = volumes
        .stage(&Spec {
            handle: Volumes::new_handle().unwrap(),
            labels: BTreeMap::new(),
        })
        .unwrap()
    else {
        unreachable!()
    };
    let reader = sources.reader(&base.handle).unwrap();
    stage
        .copy_in(&reader, Path::new(""), Path::new("input"), &|| false)
        .unwrap();
    let copied = stage.publish().unwrap();
    assert_eq!(copied.copy, Copy::Copy);
    assert_eq!(
        stdfs::read(copied.path.join("input/file")).unwrap(),
        payload
    );
    drop(reader);
    sources.destroy(&base.handle).unwrap();
    assert_eq!(
        stdfs::read(copied.path.join("input/file")).unwrap(),
        payload
    );
}

/// Reproduce with `cargo test -p ev-store --release volume_publish_benchmark -- --ignored --nocapture`.
#[test]
#[ignore = "bounded filesystem performance experiment"]
fn volume_publish_benchmark() {
    const FILES: usize = 5000;
    let root = tempfile::tempdir().unwrap();
    let store = Volumes::open(root.path().join("volumes")).unwrap();
    for repetition in 0..5 {
        let Stage::Staged(stage) = store
            .stage(&Spec {
                handle: Volumes::new_handle().unwrap(),
                labels: BTreeMap::new(),
            })
            .unwrap()
        else {
            unreachable!()
        };
        for index in 0..FILES {
            let directory = stage.data().join((index / 50).to_string());
            stdfs::create_dir_all(&directory).unwrap();
            stdfs::write(directory.join(index.to_string()), [0x5a; 2048]).unwrap();
        }
        let start = Instant::now();
        let volume = stage.publish().unwrap();
        eprintln!(
            "publish-bench repetition={repetition} files={FILES} publish_ms={}",
            start.elapsed().as_millis()
        );
        store.destroy(&volume.handle).unwrap();
    }
}
