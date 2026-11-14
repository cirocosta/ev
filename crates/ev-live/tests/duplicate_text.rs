//! How many text bytes a follow holds twice: once in the transcript (the
//! fold's `String`s) and once in the rows (`Arc<str>`). The rich feed
//! model will want one copy; this puts a number on what that saves.
//! `cargo test -p ev-live --release --test duplicate_text -- --ignored
//! --nocapture` measures the 300,000-event firehose replay.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Firehose, Folder, Params, RowBody, Signal, Source, Tree};
use ev_protocol::{Entry, Item, Transcript};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// The text the rows hold: user and assistant messages, thinking, tool
/// output, the stream tail.
fn row_text_bytes(rows: &Tree<ev_live::Row>) -> usize {
    rows.iter()
        .map(|row| match &*row.body {
            RowBody::User { text }
            | RowBody::Assistant { text }
            | RowBody::Thinking { text }
            | RowBody::Stream { text } => text.len(),
            RowBody::Tool { output, .. } => output.as_ref().map_or(0, |o| o.len()),
            _ => 0,
        })
        .sum()
}

/// The same texts as the transcript holds them.
fn transcript_text_bytes(transcript: &Transcript) -> usize {
    transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Turn(turn) => Some(turn),
            _ => None,
        })
        .flat_map(|turn| &turn.items)
        .map(|item| match item {
            Item::User { text, .. }
            | Item::Assistant { text, .. }
            | Item::Thinking { text, .. } => text.len(),
            Item::Tool(tool) => tool.result.as_ref().map_or(0, |r| r.text.len()),
            _ => 0,
        })
        .sum()
}

fn report(name: &str, folder: &mut Folder) -> (usize, usize) {
    let snap = folder.snapshot(Duration::ZERO);
    let (rows, transcript) = (
        row_text_bytes(&snap.rows),
        transcript_text_bytes(folder.transcript()),
    );
    println!(
        "{name}: {} events, {} rows; text held in the transcript {transcript} B, in the rows {rows} B: {rows} B twice",
        snap.events,
        snap.rows.len()
    );
    (rows, transcript)
}

#[test]
fn fixtures_hold_their_text_twice() {
    let dir = format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    );
    let (mut rows_total, mut transcript_total) = (0, 0);
    for file in std::fs::read_dir(dir).expect("fixtures") {
        let path = file.expect("entry").path();
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        let mut folder = Folder::new(Arc::from("s"));
        folder.apply(
            std::fs::read_to_string(&path)
                .expect("read")
                .lines()
                .map(|line| Signal::Event(serde_json::from_str(line).expect("event"))),
        );
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let (rows, transcript) = report(&name, &mut folder);
        assert_eq!(rows, transcript, "{name}: the rows copy every text");
        rows_total += rows;
        transcript_total += transcript;
    }
    println!("all fixtures: {rows_total} B in the rows, {transcript_total} B in the transcripts");
    assert!(rows_total > 0);
}

#[ignore = "measures a 300,000-event replay"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_300k_firehose_replay_holds_its_text_twice() {
    let firehose = Firehose::new(Params {
        seed: 3,
        sessions: 1,
        replay_events: 300_000,
        ..Params::default()
    });
    let key = firehose.key(0).expect("key").clone();
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(firehose.follow(key, 0, cancel.clone(), tx));
    let mut folder = Folder::new(Arc::from("s"));
    'replay: while let Some(batch) = rx.recv().await {
        for signal in batch.signals {
            let live = matches!(&signal, Signal::Event(e) if e.kind == "live");
            folder.apply([signal]);
            if live {
                break 'replay;
            }
        }
    }
    cancel.cancel();
    task.await.expect("task");
    let (rows, transcript) = report("300,000-event replay", &mut folder);
    assert_eq!(rows, transcript);
}
