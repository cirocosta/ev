use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::time::Duration;

fn plain(_: Kind, text: &str) -> Vec<Leaf> {
    vec![Leaf {
        block: 0,
        text: Arc::from(text),
    }]
}

fn document(entry: usize, kind: Kind, source: &str) -> Document {
    Document {
        id: DocumentId {
            entry,
            item: 0,
            kind,
        },
        source: Arc::from(source),
    }
}

fn request(text: &str, query: &str) -> Request {
    Request {
        generation: 1,
        revision: 2,
        query: Query::new(query),
        documents: vec![document(0, Kind::Assistant, text)].into(),
    }
}

fn run(text: &str, query: &str) -> Results {
    scan(&request(text, query), plain, &mut Vec::new(), || false).unwrap()
}

#[test]
fn literals_are_case_sensitive_and_not_regex() {
    assert_eq!(
        run("a.b A.b aXb a.b", "a.b")
            .hits
            .iter()
            .map(|hit| hit.range.clone())
            .collect::<Vec<_>>(),
        vec![0..3, 12..15]
    );
    assert_eq!(run("nothing", "").hits, []);
}

#[test]
fn scan_chunks_do_not_lose_nonoverlapping_matches() {
    let text = "a".repeat(SCAN_BYTES * 2 + 17);
    let result = run(&text, "aaa");
    assert_eq!(result.hits.len(), text.len() / 3);
    for (index, hit) in result.hits.iter().enumerate() {
        assert_eq!(hit.range, index * 3..index * 3 + 3);
    }
}

#[test]
fn unicode_matches_cross_the_scan_boundary() {
    let text = format!("{}日本語🙂 suffix", "x".repeat(SCAN_BYTES - 2));
    let result = run(&text, "日本語🙂");
    assert_eq!(result.hits.len(), 1);
    assert_eq!(&text[result.hits[0].range.clone()], "日本語🙂");
}

#[test]
fn query_cap_is_utf8_safe_and_reported() {
    let input = "🙂".repeat(QUERY_BYTES);
    let query = Query::new(&input);
    assert_eq!(query.text.len(), QUERY_BYTES);
    assert!(query.capped);
    assert!(!Query::new(&query.text).capped);
}

#[test]
fn counts_only_claim_a_cap_after_finding_an_extra_hit() {
    let result = run(&"x".repeat(HIT_LIMIT), "x");
    assert_eq!(result.count_label(), "100000");
    let result = run(&"x".repeat(HIT_LIMIT + 1), "x");
    assert_eq!(result.count_label(), "100000+");
    assert_eq!(result.hits.len(), HIT_LIMIT);
}

#[test]
fn next_and_previous_wrap_without_a_phantom_empty_hit() {
    let result = run("one one", "one");
    assert_eq!(result.step(None, false), Some(0));
    assert_eq!(result.step(Some(0), true), Some(1));
    assert_eq!(result.step(Some(1), false), Some(0));
    assert_eq!(result.step(None, true), Some(1));
    assert_eq!(run("one", "absent").step(Some(0), false), None);
}

#[test]
fn excerpt_reveals_hidden_raw_output_with_a_bounded_utf8_window() {
    let source = format!("{}needle{}", "🙂".repeat(30_000), "日本語".repeat(30_000));
    let range = 120_000..120_006;
    let excerpt = excerpt(&source, &range).unwrap();
    assert!(excerpt.text.len() <= EXCERPT_BYTES);
    assert_eq!(&excerpt.text[excerpt.hit], "needle");
    assert_eq!(&source[excerpt.source], excerpt.text);
    assert!(excerpt.text.starts_with('🙂'));
    assert!(super::excerpt(&source, &(1..2)).is_none());
    assert!(super::excerpt(&source, &Range { start: 2, end: 1 }).is_none());
}

#[test]
fn excerpt_at_either_edge_keeps_the_whole_hit() {
    for (source, range) in [("🙂needle", 4..10), ("needle🙂", 0..6)] {
        let excerpt = excerpt(source, &range).unwrap();
        assert_eq!(&excerpt.text[excerpt.hit], "needle");
        assert_eq!(excerpt.text, source);
    }
}

#[test]
fn sources_keep_immutable_prefix_and_queries_share_the_document_array() {
    let mut sources = Sources::default();
    sources.replace_from(
        0,
        [
            document(0, Kind::User, "prefix"),
            document(1, Kind::Tool, "tail"),
        ],
    );
    let first = sources.request(1, Query::new("x"));
    let edited = sources.request(2, Query::new("xy"));
    assert!(Arc::ptr_eq(&first.documents, &edited.documents));
    sources.replace_from(1, [document(1, Kind::Tool, "replacement")]);
    let next = sources.request(3, Query::new("xy"));
    assert!(Arc::ptr_eq(
        &first.documents[0].source,
        &next.documents[0].source
    ));
    assert!(!Arc::ptr_eq(
        &first.documents[1].source,
        &next.documents[1].source
    ));
    assert_eq!(&*first.documents[1].source, "tail");
    assert_eq!(sources.revision(), 2);
}

#[test]
fn stale_generation_or_revision_is_rejected() {
    let result = run("word", "word");
    assert!(result.accepts(1, 2));
    assert!(!result.accepts(2, 2));
    assert!(!result.accepts(1, 3));
}

#[test]
fn cancellation_is_checked_between_bounded_scan_chunks() {
    let request = request(&"x".repeat(SCAN_BYTES * 10), "not present");
    let checks = AtomicUsize::new(0);
    let result = scan(&request, plain, &mut Vec::new(), || {
        checks.fetch_add(1, Ordering::Relaxed) >= 4
    });
    assert!(result.is_none());
    assert_eq!(checks.load(Ordering::Relaxed), 5);
}

#[test]
fn leaves_do_not_match_across_boundaries_and_preserve_block_identity() {
    fn leaves(_: Kind, _: &str) -> Vec<Leaf> {
        vec![
            Leaf {
                block: 3,
                text: Arc::from("one"),
            },
            Leaf {
                block: 7,
                text: Arc::from("two"),
            },
        ]
    }
    let result = scan(
        &request("unused", "onetwo"),
        leaves,
        &mut Vec::new(),
        || false,
    )
    .unwrap();
    assert_eq!(result.hits, []);
    let result = scan(&request("unused", "two"), leaves, &mut Vec::new(), || false).unwrap();
    assert_eq!(result.hits[0].leaf, 1);
    assert_eq!(result.hits[0].block, 7);
}

#[test]
fn raw_tools_never_invoke_display_parser() {
    fn forbidden(_: Kind, _: &str) -> Vec<Leaf> {
        panic!("raw output must not parse");
    }
    let mut request = request("**raw needle**", "**raw");
    Arc::make_mut(&mut request.documents)[0].id.kind = Kind::Tool;
    let result = scan(&request, forbidden, &mut Vec::new(), || false).unwrap();
    assert_eq!(result.hits.len(), 1);
}

#[test]
fn unchanged_documents_are_parsed_once_across_query_edits() {
    static PARSES: AtomicUsize = AtomicUsize::new(0);
    fn counted(kind: Kind, source: &str) -> Vec<Leaf> {
        PARSES.fetch_add(1, Ordering::Relaxed);
        plain(kind, source)
    }
    let mut request = request("word", "wo");
    let mut parsed = Vec::new();
    scan(&request, counted, &mut parsed, || false).unwrap();
    request.query = Query::new("word");
    scan(&request, counted, &mut parsed, || false).unwrap();
    assert_eq!(PARSES.load(Ordering::Relaxed), 1);
}

#[test]
fn newest_request_replaces_pending_work_while_active_work_is_cancelled() {
    static STARTED: std::sync::OnceLock<mpsc::Sender<()>> = std::sync::OnceLock::new();
    static RELEASE: std::sync::OnceLock<Mutex<mpsc::Receiver<()>>> = std::sync::OnceLock::new();
    fn paused(kind: Kind, source: &str) -> Vec<Leaf> {
        STARTED.get().unwrap().send(()).unwrap();
        RELEASE
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        plain(kind, source)
    }
    let (start_tx, start_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    STARTED.set(start_tx).unwrap();
    RELEASE.set(Mutex::new(release_rx)).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    let worker = Worker::new(paused, move |result| {
        done_tx.send(result).unwrap();
    });
    let first = request("one two three", "one");
    worker.submit(first.clone());
    start_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut second = first.clone();
    second.generation = 2;
    second.query = Query::new("two");
    worker.submit(second);
    let mut third = first;
    third.generation = 3;
    third.query = Query::new("three");
    worker.submit(third);
    release_tx.send(()).unwrap();
    let result = done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(result.generation, 3);
    assert_eq!(result.query.text, "three");
    assert_eq!(result.hits.len(), 1);
    assert!(done_rx.try_recv().is_err());
    assert!(
        start_rx.try_recv().is_err(),
        "same source must not parse twice"
    );
    worker.cancel(4);
}
