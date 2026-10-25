//! Publishes prebuilt portable workers before the local ev executable is built.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("ev-worker-bundle: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let Some(output) = args.next() else {
        return Err(
            "usage: ev-worker-bundle BIN_DIR TARGET=EXECUTABLE ... | --verify BIN_DIR BUNDLE_ID"
                .into(),
        );
    };
    if output == "--prune" {
        let (Some(directory), Some(kept), None) = (args.next(), args.next(), args.next()) else {
            return Err("usage: ev-worker-bundle --prune BIN_DIR BUNDLE_ID".into());
        };
        ev_remote::bundle::prune(&PathBuf::from(directory), &kept);
        return Ok(());
    }
    if output == "--check-target" {
        let target = args
            .next()
            .ok_or("usage: ev-worker-bundle --check-target TARGET EXECUTABLE")?;
        let path = PathBuf::from(
            args.next()
                .ok_or("usage: ev-worker-bundle --check-target TARGET EXECUTABLE")?,
        );
        if args.next().is_some() {
            return Err("usage: ev-worker-bundle --check-target TARGET EXECUTABLE".into());
        }
        ev_remote::bundle::verify_target(&path, &target)?;
        println!("verified target {target}");
        return Ok(());
    }
    if output == "--verify" {
        let directory = PathBuf::from(
            args.next()
                .ok_or("usage: ev-worker-bundle --verify BIN_DIR BUNDLE_ID")?,
        );
        let id = args
            .next()
            .ok_or("usage: ev-worker-bundle --verify BIN_DIR BUNDLE_ID")?;
        if args.next().is_some() {
            return Err("usage: ev-worker-bundle --verify BIN_DIR BUNDLE_ID".into());
        }
        for (os, arch) in [
            ("linux", "amd64"),
            ("linux", "arm64"),
            ("darwin", "amd64"),
            ("darwin", "arm64"),
        ] {
            let artifact = ev_remote::bundle::open_at(&directory, &id, os, arch)?;
            ev_remote::bundle::verify_target(&artifact.path, &format!("{os}-{arch}"))?;
            let metadata = std::fs::symlink_metadata(&artifact.path)?;
            if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
                return Err(format!("worker {os}-{arch} is not an executable regular file").into());
            }
        }
        println!("verified bundle {id}");
        return Ok(());
    }
    let mut artifacts: BTreeMap<String, PathBuf> = BTreeMap::new();
    for argument in args {
        let (target, path) = argument
            .split_once('=')
            .ok_or("worker arguments must be TARGET=EXECUTABLE")?;
        if artifacts
            .insert(target.into(), PathBuf::from(path))
            .is_some()
        {
            return Err(format!("duplicate worker target {target}").into());
        }
    }
    for (target, path) in &artifacts {
        ev_remote::bundle::verify_target(path, target)?;
    }
    let id = ev_remote::bundle::publish(&PathBuf::from(output), &artifacts)?;
    println!("{id}");
    Ok(())
}
