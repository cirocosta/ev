//! Golden dumps: for every fixture journal, `tests/golden/<fixture>.txt`
//! holds the plain-text dump of the final rows. A mismatch prints a diff;
//! `EV_LIVE_BLESS=1 cargo test -p ev-live --test golden` rewrites the
//! files, which a reviewer then reads against the journal.

#![allow(
    clippy::format_collect,
    clippy::format_push_string,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::needless_pass_by_value,
    clippy::assert_is_empty,
    clippy::similar_names
)] // test helpers build text by formatting, and a table of cases is long

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, Signal};
use ev_protocol::Event;

fn fixtures_dir() -> String {
    format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .expect("fixtures")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".jsonl").map(str::to_owned)
        })
        .collect();
    names.sort();
    names
}

/// The dump of a fixture's final rows, and how many rows there are.
fn dump_of(name: &str) -> (String, usize) {
    let path = format!("{}/{name}.jsonl", fixtures_dir());
    let events: Vec<Event> = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("a fixture line is an event"))
        .collect();
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(
        events
            .into_iter()
            .map(|event| Signal::Event(Box::new(event))),
    );
    let snap = folder.snapshot(Duration::ZERO);
    let mut out = String::new();
    ev_live::dump(&snap.rows, &mut out);
    (out, snap.rows.len())
}

/// A line diff: lines only in `old` start with `-`, only in `new` with
/// `+`, from the longest common subsequence.
fn diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = String::new();
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push_str(&format!("+ {}\n", b[j]));
            j += 1;
        } else {
            out.push_str(&format!("- {}\n", a[i]));
            i += 1;
        }
    }
    out
}

#[test]
fn every_fixture_matches_its_golden_dump() {
    let dir = format!("{}/tests/golden", env!("CARGO_MANIFEST_DIR"));
    let bless = std::env::var_os("EV_LIVE_BLESS").is_some_and(|v| v == "1");
    let mut failures = Vec::new();
    for name in names() {
        let (dump, rows) = dump_of(&name);
        // a row is one line: a text with a raw newline would shift the
        // golden's lines against the rows.
        assert_eq!(dump.lines().count(), rows, "{name}: a line is a row");
        let path = format!("{dir}/{name}.txt");
        if bless {
            std::fs::create_dir_all(&dir).expect("golden dir");
            std::fs::write(&path, &dump).expect("write golden");
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(golden) if golden == dump => {}
            Ok(golden) => failures.push(format!("{name}:\n{}", diff(&golden, &dump))),
            Err(e) => failures.push(format!("{name}: no golden file {path}: {e}")),
        }
    }
    assert!(
        failures.is_empty(),
        "dumps differ from tests/golden (EV_LIVE_BLESS=1 rewrites them):\n{}",
        failures.join("\n")
    );
}
