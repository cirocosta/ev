//! Golden output of `dump` over the protocol's fixture journals.
//!
//! Each `crates/ev-protocol/tests/fixtures/NAME.jsonl` has two goldens in
//! `tests/golden/`: `NAME.txt` (default) and `NAME.full.txt` (`--full`).
//! After an intended change of the rendering, regenerate them with
//! `EV_DESK_BLESS=1 cargo test -p ev-desk --test desk golden::` and review the
//! diff.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ev-protocol/tests/fixtures")
}

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn is_golden(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

fn journals() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(fixtures())
        .expect("fixtures directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    found.sort();
    found
}

#[test]
fn dump_matches_the_golden_files() {
    assert_ne!(journals().len(), 0, "the fixtures directory has journals");
    let bless = std::env::var_os("EV_DESK_BLESS").is_some();
    let mut expected_files = BTreeSet::new();
    let mut wrong = Vec::new();
    for journal in journals() {
        let stem = journal
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        for (suffix, full) in [("txt", false), ("full.txt", true)] {
            let name = format!("{stem}.{suffix}");
            let actual = ev_desk::dump::file(&journal, full)
                .unwrap_or_else(|error| panic!("{}: {error}", journal.display()));
            let path = golden().join(&name);
            expected_files.insert(name.clone());
            if bless {
                fs::create_dir_all(golden()).expect("golden directory");
                fs::write(&path, &actual).expect("write golden");
            } else if fs::read_to_string(&path).ok().as_deref() != Some(actual.as_str()) {
                wrong.push(name);
            }
        }
    }
    if bless {
        // a golden whose fixture is gone is removed.
        for entry in fs::read_dir(golden()).expect("golden directory") {
            let path = entry.expect("entry").path();
            let name = path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned();
            if is_golden(&name) && !expected_files.contains(&name) {
                fs::remove_file(path).expect("remove stale golden");
            }
        }
        return;
    }
    assert!(
        wrong.is_empty(),
        "dump output differs from tests/golden for {wrong:?}; if intended, run \
         EV_DESK_BLESS=1 cargo test -p ev-desk --test desk golden:: and review the diff"
    );
    let on_disk: BTreeSet<String> = fs::read_dir(golden())
        .expect("golden directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| is_golden(name))
        .collect();
    assert_eq!(on_disk, expected_files, "stale or missing golden files");
}

#[test]
fn every_fixture_dumps_deterministically() {
    assert_ne!(journals().len(), 0, "the fixtures directory has journals");
    for journal in journals() {
        let first = ev_desk::dump::file(&journal, true).expect("dump");
        let second = ev_desk::dump::file(&journal, true).expect("dump");
        assert_eq!(first, second, "{}", journal.display());
    }
}
